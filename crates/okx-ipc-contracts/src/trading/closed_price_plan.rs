//! Engine-only closed-price composition wire contract.
//! No Research operator, external series, financial action or executable code.
use serde::{Deserialize, Serialize};

pub const CLOSED_PRICE_PLAN_ID: &str = "closed_price_plan_v1";
pub const MAX_PLAN_STEPS: usize = 32;
pub const MAX_PLAN_HISTORY: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClosedPriceStep {
    Close,
    Lag { input: usize, bars: usize },
    RollingMean { input: usize, period: usize },
    Greater { left: usize, right: usize },
    Less { left: usize, right: usize },
    And { left: usize, right: usize },
    Or { left: usize, right: usize },
    Not { input: usize },
}

impl ClosedPriceStep {
    fn inputs(self) -> [Option<usize>; 2] {
        match self {
            Self::Close => [None, None],
            Self::Lag { input, .. }
            | Self::RollingMean { input, .. }
            | Self::Not { input } => [Some(input), None],
            Self::Greater { left, right }
            | Self::Less { left, right }
            | Self::And { left, right }
            | Self::Or { left, right } => [Some(left), Some(right)],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedPriceTarget {
    Hold,
    Flat,
    Long,
    Short,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedPriceDecision {
    pub condition: usize,
    pub when_true: ClosedPriceTarget,
    pub when_false: ClosedPriceTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedPricePlanV1 {
    pub steps: Vec<ClosedPriceStep>,
    pub decision: ClosedPriceDecision,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    // All prices refer to the SAME instrument and closed-bar timeframe.
    Price,
    Predicate,
}

impl ClosedPricePlanV1 {
    /// Validate topological order, units and exact causal history before
    /// any source request. At most 32 * 1000 aligned cells per instrument.
    pub fn required_history(&self) -> Result<usize, &'static str> {
        use ClosedPriceStep::*;
        use Unit::*;
        if self.steps.is_empty() || self.steps.len() > MAX_PLAN_STEPS {
            return Err("STRATEGY_PLAN_STEP_LIMIT");
        }
        let mut types: Vec<(Unit, usize)> = Vec::with_capacity(self.steps.len());
        for &step in &self.steps {
            let history = |index: usize, expected: Unit| {
                let (unit, bars) = *types.get(index).ok_or("STRATEGY_PLAN_FORWARD_REFERENCE")?;
                if unit != expected {
                    return Err("STRATEGY_PLAN_UNIT_MISMATCH");
                }
                Ok(bars)
            };
            let (unit, bars) = match step {
                Close => (Price, 1),
                Lag { input, bars } => {
                    if !(1..MAX_PLAN_HISTORY).contains(&bars) {
                        return Err("STRATEGY_PLAN_PERIOD_INVALID");
                    }
                    (Price, history(input, Price)? + bars)
                }
                RollingMean { input, period } => {
                    if !(1..=MAX_PLAN_HISTORY).contains(&period) {
                        return Err("STRATEGY_PLAN_PERIOD_INVALID");
                    }
                    (Price, history(input, Price)? + period - 1)
                }
                Greater { left, right } | Less { left, right } => (
                    Predicate,
                    history(left, Price)?.max(history(right, Price)?),
                ),
                And { left, right } | Or { left, right } => (
                    Predicate,
                    history(left, Predicate)?.max(history(right, Predicate)?),
                ),
                Not { input } => (Predicate, history(input, Predicate)?),
            };
            if bars > MAX_PLAN_HISTORY {
                return Err("STRATEGY_PLAN_HISTORY_LIMIT");
            }
            types.push((unit, bars));
        }
        let (unit, bars) = *types
            .get(self.decision.condition)
            .ok_or("STRATEGY_PLAN_DECISION_REFERENCE")?;
        if unit != Predicate {
            return Err("STRATEGY_PLAN_DECISION_UNIT");
        }
        // Every operation must contribute to the decision; no hidden or
        // unreachable computation is retained in an executable definition.
        let mut used = vec![false; self.steps.len()];
        used[self.decision.condition] = true;
        for (index, step) in self.steps.iter().enumerate().rev() {
            if used[index] {
                for input in step.inputs().into_iter().flatten() {
                    used[input] = true;
                }
            }
        }
        if used.iter().any(|used| !used) {
            return Err("STRATEGY_PLAN_UNUSED_STEP");
        }
        Ok(bars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> ClosedPricePlanV1 {
        serde_json::from_value(json!({
            "steps":[
                {"op":"close"},
                {"op":"rolling_mean","input":0,"period":3},
                {"op":"lag","input":1,"bars":2},
                {"op":"greater","left":1,"right":2}
            ],
            "decision":{"condition":3,"when_true":"long","when_false":"flat"}
        }))
        .unwrap()
    }

    #[test]
    fn exact_causal_history_and_strict_units() {
        let plan = sample();
        assert_eq!(plan.required_history(), Ok(5));
        let mut bad = plan.clone();
        bad.steps[1] = ClosedPriceStep::Lag { input: 1, bars: 2 };
        assert_eq!(
            bad.required_history(),
            Err("STRATEGY_PLAN_FORWARD_REFERENCE")
        );
        let mut bad = plan.clone();
        bad.steps[3] = ClosedPriceStep::And { left: 1, right: 2 };
        assert_eq!(bad.required_history(), Err("STRATEGY_PLAN_UNIT_MISMATCH"));
        let mut bad = plan.clone();
        bad.steps[2] = ClosedPriceStep::Lag {
            input: 1,
            bars: 999,
        };
        assert_eq!(bad.required_history(), Err("STRATEGY_PLAN_HISTORY_LIMIT"));
        let mut bad = plan.clone();
        bad.decision.condition = 1;
        assert_eq!(bad.required_history(), Err("STRATEGY_PLAN_DECISION_UNIT"));
        let mut bad = plan;
        bad.steps.push(ClosedPriceStep::Close);
        assert_eq!(bad.required_history(), Err("STRATEGY_PLAN_UNUSED_STEP"));
    }

    #[test]
    fn wire_rejects_future_data_untyped_fields_and_arbitrary_actions() {
        let mut value = serde_json::to_value(sample()).unwrap();
        value["steps"][1]["op"] = json!("forward_return_label");
        assert!(serde_json::from_value::<ClosedPricePlanV1>(value).is_err());
        let mut value = serde_json::to_value(sample()).unwrap();
        value["steps"][0]["source"] = json!("research");
        assert!(serde_json::from_value::<ClosedPricePlanV1>(value).is_err());
        let mut value = serde_json::to_value(sample()).unwrap();
        value["decision"]["when_true"] = json!("execute");
        assert!(serde_json::from_value::<ClosedPricePlanV1>(value).is_err());
    }
}
