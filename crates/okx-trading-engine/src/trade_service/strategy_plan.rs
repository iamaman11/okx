//! Native Engine evaluation of the finite closed-price plan.
//! This is an independent, bounded evaluator, not a Research runtime.
use super::strategy_signal::{PositionTarget, StrategyDecision, require_full_history};
use okx_ipc_contracts::trading::{ClosedPricePlanV1, ClosedPriceStep, ClosedPriceTarget};

enum Series {
    Price(Vec<Option<f64>>),
    Predicate(Vec<Option<bool>>),
}

impl Series {
    fn price(&self) -> Result<&[Option<f64>], &'static str> {
        match self {
            Self::Price(values) => Ok(values),
            Self::Predicate(_) => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }

    fn predicate(&self) -> Result<&[Option<bool>], &'static str> {
        match self {
            Self::Predicate(values) => Ok(values),
            Self::Price(_) => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }
}

// Compensated sum of scaled contributions: the mean does not first
// construct a potentially overflowing unscaled sum of positive prices.
fn add(sum: &mut f64, correction: &mut f64, value: f64) {
    let next = *sum + value;
    *correction += if sum.abs() >= value.abs() {
        (*sum - next) + value
    } else {
        (value - next) + *sum
    };
    *sum = next;
}

fn mean(values: &[Option<f64>], period: usize) -> Result<Vec<Option<f64>>, &'static str> {
    let mut output = Vec::with_capacity(values.len());
    let divisor = period as f64;
    let (mut sum, mut correction, mut missing) = (0.0, 0.0, 0_usize);
    for (index, &value) in values.iter().enumerate() {
        if index >= period {
            match values[index - period] {
                Some(old) => add(&mut sum, &mut correction, -old / divisor),
                None => missing -= 1,
            }
        }
        match value {
            Some(current) => add(&mut sum, &mut correction, current / divisor),
            None => missing += 1,
        }
        if index + 1 >= period && missing == 0 {
            let value = sum + correction;
            if !value.is_finite() || value <= 0.0 {
                return Err("STRATEGY_PLAN_NONFINITE_PRICE");
            }
            output.push(Some(value));
        } else {
            output.push(None);
        }
    }
    Ok(output)
}

pub(super) fn evaluate(
    plan: &ClosedPricePlanV1,
    bars: &[(u64, f64)],
) -> Result<StrategyDecision, &'static str> {
    use ClosedPriceStep::*;
    require_full_history(bars, plan.required_history()?)?;
    if bars
        .iter()
        .any(|&(time, close)| time == 0 || !close.is_finite() || close <= 0.0)
        || bars.windows(2).any(|pair| pair[0].0 >= pair[1].0)
    {
        return Err("INVALID_STRATEGY_CLOSED_BARS");
    }
    // Topological validation happened before allocation. Each operation
    // visits the bounded source window once, including rolling mean.
    let mut series: Vec<Series> = Vec::with_capacity(plan.steps.len());
    for &step in &plan.steps {
        let result = match step {
            Close {} => Series::Price(bars.iter().map(|&(_, close)| Some(close)).collect()),
            Lag { input, bars } => {
                let values = series[input].price()?;
                Series::Price(
                    (0..values.len())
                        .map(|index| index.checked_sub(bars).and_then(|i| values[i]))
                        .collect(),
                )
            }
            RollingMean { input, period } => Series::Price(mean(series[input].price()?, period)?),
            Greater { left, right } | Less { left, right } => Series::Predicate(
                series[left]
                    .price()?
                    .iter()
                    .zip(series[right].price()?)
                    .map(|(&left, &right)| {
                        left.zip(right).map(|(a, b)| match step {
                            Greater { .. } => a > b,
                            _ => a < b,
                        })
                    })
                    .collect(),
            ),
            And { left, right } | Or { left, right } => Series::Predicate(
                series[left]
                    .predicate()?
                    .iter()
                    .zip(series[right].predicate()?)
                    .map(|(&left, &right)| {
                        left.zip(right).map(|(a, b)| match step {
                            And { .. } => a && b,
                            _ => a || b,
                        })
                    })
                    .collect(),
            ),
            Not { input } => Series::Predicate(
                series[input]
                    .predicate()?
                    .iter()
                    .map(|value| value.map(|value| !value))
                    .collect(),
            ),
        };
        series.push(result);
    }
    let condition = series[plan.decision.condition]
        .predicate()?
        .last()
        .copied()
        .flatten()
        .ok_or("STRATEGY_PLAN_RESULT_MISSING")?;
    let target = if condition {
        plan.decision.when_true
    } else {
        plan.decision.when_false
    };
    Ok(match target {
        ClosedPriceTarget::Hold => StrategyDecision::Hold,
        ClosedPriceTarget::Flat => StrategyDecision::SetTarget(PositionTarget::Flat),
        ClosedPriceTarget::Long => StrategyDecision::SetTarget(PositionTarget::Long),
        ClosedPriceTarget::Short => StrategyDecision::SetTarget(PositionTarget::Short),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn closed_price_composition_cross_owner_golden() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../contracts/closed-price-composition-golden.json"
        ))
        .unwrap();
        let plan: ClosedPricePlanV1 = serde_json::from_value(fixture["engine"].clone()).unwrap();
        assert_eq!(plan.required_history(), Ok(5));
        for case in fixture["cases"].as_array().unwrap() {
            let prices: Vec<f64> = serde_json::from_value(case["close"].clone()).unwrap();
            let bars = prices
                .iter()
                .enumerate()
                .map(|(index, &price)| ((index as u64 + 1) * 60_000, price))
                .collect::<Vec<_>>();
            let values = prices.into_iter().map(Some).collect::<Vec<_>>();
            let means = mean(&values, 3).unwrap();
            assert!((means[4].unwrap() - case["mean"].as_f64().unwrap()).abs() < 1e-12);
            assert!((means[2].unwrap() - case["previous"].as_f64().unwrap()).abs() < 1e-12);
            let target = if case["signal"].as_bool().unwrap() {
                PositionTarget::Long
            } else {
                PositionTarget::Flat
            };
            assert_eq!(
                evaluate(&plan, &bars),
                Ok(StrategyDecision::SetTarget(target))
            );
        }
    }

    #[test]
    fn composed_price_and_logic_match_independent_numeric_oracles() {
        let plan: ClosedPricePlanV1 = serde_json::from_value(json!({
            "steps":[
                {"op":"close"},
                {"op":"rolling_mean","input":0,"period":3},
                {"op":"lag","input":1,"bars":2},
                {"op":"greater","left":1,"right":2},
                {"op":"less","left":0,"right":1},
                {"op":"not","input":4},
                {"op":"and","left":3,"right":5}
            ],
            "decision":{"condition":6,"when_true":"long","when_false":"short"}
        }))
        .unwrap();
        assert_eq!(plan.required_history(), Ok(5));
        let bars = |prices: [f64; 5]| {
            prices
                .into_iter()
                .enumerate()
                .map(|(i, p)| ((i as u64 + 1) * 60_000, p))
                .collect::<Vec<_>>()
        };
        // Means are 2 and 4; last close 5 >= 4. In the declining
        // window means are 4 and 2, so the opposite target is selected.
        let rising = bars([1.0, 2.0, 3.0, 4.0, 5.0]);
        let falling = bars([5.0, 4.0, 3.0, 2.0, 1.0]);
        assert_eq!(
            evaluate(&plan, &rising),
            Ok(StrategyDecision::SetTarget(PositionTarget::Long))
        );
        assert_eq!(
            evaluate(&plan, &falling),
            Ok(StrategyDecision::SetTarget(PositionTarget::Short))
        );
        assert_eq!(
            evaluate(&plan, &rising[..4]),
            Err("STRATEGY_HISTORY_WARMUP_INCOMPLETE")
        );
        let mut other = plan.clone();
        other.decision.when_false = ClosedPriceTarget::Hold;
        assert_eq!(evaluate(&other, &falling), Ok(StrategyDecision::Hold));
        other.decision.when_false = ClosedPriceTarget::Flat;
        assert_eq!(
            evaluate(&other, &falling),
            Ok(StrategyDecision::SetTarget(PositionTarget::Flat))
        );
        let mut invalid = rising;
        invalid[4].1 = f64::NAN;
        assert_eq!(
            evaluate(&plan, &invalid),
            Err("INVALID_STRATEGY_CLOSED_BARS")
        );
    }
}
