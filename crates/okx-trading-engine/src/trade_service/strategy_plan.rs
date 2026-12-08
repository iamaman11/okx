//! Native Engine evaluation of the finite closed-price plan.
//! This is an independent, bounded evaluator, not a Research runtime.
use super::strategy_signal::{PositionTarget, StrategyDecision, require_full_history};
use okx_ipc_contracts::trading::{ClosedPricePlanV1, ClosedPriceStep, ClosedPriceTarget};

type NumericPair<'a> = (&'a [Option<f64>], &'a [Option<f64>]);

enum Series {
    Price(Vec<Option<f64>>),
    Ratio(Vec<Option<f64>>),
    Predicate(Vec<Option<bool>>),
}

impl Series {
    fn price(&self) -> Result<&[Option<f64>], &'static str> {
        match self {
            Self::Price(values) => Ok(values),
            Self::Ratio(_) | Self::Predicate(_) => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }

    fn predicate(&self) -> Result<&[Option<bool>], &'static str> {
        match self {
            Self::Predicate(values) => Ok(values),
            Self::Price(_) | Self::Ratio(_) => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }

    fn ratio(&self) -> Result<&[Option<f64>], &'static str> {
        match self {
            Self::Ratio(values) => Ok(values),
            _ => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }

    fn lag(&self, bars: usize) -> Self {
        fn delayed<T: Copy>(values: &[Option<T>], bars: usize) -> Vec<Option<T>> {
            (0..values.len())
                .map(|index| index.checked_sub(bars).and_then(|i| values[i]))
                .collect()
        }
        match self {
            Self::Price(values) => Self::Price(delayed(values, bars)),
            Self::Ratio(values) => Self::Ratio(delayed(values, bars)),
            Self::Predicate(values) => Self::Predicate(delayed(values, bars)),
        }
    }

    fn numeric_pair<'a>(&'a self, other: &'a Self) -> Result<NumericPair<'a>, &'static str> {
        match (self, other) {
            (Self::Price(left), Self::Price(right)) | (Self::Ratio(left), Self::Ratio(right)) => {
                Ok((left, right))
            }
            _ => Err("STRATEGY_PLAN_UNIT_MISMATCH"),
        }
    }
}

// Compensated sum of scaled contributions: the mean does not first
// construct a potentially overflowing unscaled sum of prices or returns.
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
            if !value.is_finite() {
                return Err("STRATEGY_PLAN_NONFINITE_VALUE");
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
            Lag { input, bars } => series[input].lag(bars),
            Return { input, bars } => {
                let prices = series[input].price()?;
                let mut values = Vec::with_capacity(prices.len());
                for (index, &current) in prices.iter().enumerate() {
                    let prior = index.checked_sub(bars).and_then(|i| prices[i]);
                    let value = match current.zip(prior) {
                        Some((current, prior)) => {
                            let ratio = current / prior - 1.0;
                            if !ratio.is_finite() || current <= 0.0 || prior <= 0.0 {
                                return Err("STRATEGY_PLAN_NONFINITE_VALUE");
                            }
                            Some(ratio)
                        }
                        None => None,
                    };
                    values.push(value);
                }
                Series::Ratio(values)
            }
            GreaterBps {
                input,
                threshold_bps,
            }
            | LessBps {
                input,
                threshold_bps,
            } => {
                let threshold = f64::from(threshold_bps) / 10_000.0;
                Series::Predicate(
                    series[input]
                        .ratio()?
                        .iter()
                        .map(|value| {
                            value.map(|ratio| match step {
                                GreaterBps { .. } => ratio > threshold,
                                _ => ratio < threshold,
                            })
                        })
                        .collect(),
                )
            }
            RisingEdge { input } | FallingEdge { input } => {
                let values = series[input].predicate()?;
                Series::Predicate(
                    std::iter::once(None)
                        .chain(values.windows(2).map(|pair| {
                            pair[0].zip(pair[1]).map(|(prior, current)| match step {
                                RisingEdge { .. } => !prior && current,
                                _ => prior && !current,
                            })
                        }))
                        .collect(),
                )
            }
            RollingMean { input, period } => match &series[input] {
                Series::Price(values) => {
                    let means = mean(values, period)?;
                    if means.iter().flatten().any(|value| *value <= 0.0) {
                        return Err("STRATEGY_PLAN_NONFINITE_PRICE");
                    }
                    Series::Price(means)
                }
                Series::Ratio(values) => Series::Ratio(mean(values, period)?),
                Series::Predicate(_) => return Err("STRATEGY_PLAN_UNIT_MISMATCH"),
            },
            Greater { left, right } | Less { left, right } => {
                let (left, right) = series[left].numeric_pair(&series[right])?;
                Series::Predicate(
                    left.iter()
                        .zip(right)
                        .map(|(&left, &right)| {
                            left.zip(right).map(|(a, b)| match step {
                                Greater { .. } => a > b,
                                _ => a < b,
                            })
                        })
                        .collect(),
                )
            }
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
    let target = plan.decision.resolve(|reference| {
        series[reference]
            .predicate()?
            .last()
            .copied()
            .flatten()
            .ok_or("STRATEGY_PLAN_RESULT_MISSING")
    })?;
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
    use okx_ipc_contracts::trading::ClosedPriceDecision;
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
    fn return_events_cross_owner_golden() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../contracts/closed-price-events-golden.json"
        ))
        .unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let prices: Vec<f64> = serde_json::from_value(case["close"].clone()).unwrap();
            let bars = prices
                .iter()
                .enumerate()
                .map(|(index, &price)| ((index as u64 + 1) * 60_000, price))
                .collect::<Vec<_>>();
            for (name, threshold, event) in [
                ("below", "less_bps", None),
                ("above", "greater_bps", None),
                ("rising", "less_bps", Some("rising_edge")),
                ("falling", "less_bps", Some("falling_edge")),
            ] {
                let bps = if name == "above" { 300 } else { -300 };
                let mut steps = vec![
                    json!({"op":"close"}),
                    json!({"op":"return","input":0,"bars":1}),
                    json!({"op":threshold,"input":1,"threshold_bps":bps}),
                ];
                if let Some(event) = event {
                    steps.push(json!({"op":event,"input":2}));
                }
                let plan: ClosedPricePlanV1 = serde_json::from_value(json!({
                    "decision":{"condition":steps.len()-1,"when_true":"long","when_false":"hold"},
                    "steps":steps
                }))
                .unwrap();
                let history = plan.required_history().unwrap();
                let expected = if case[name].as_bool().unwrap() {
                    StrategyDecision::SetTarget(PositionTarget::Long)
                } else {
                    StrategyDecision::Hold
                };
                assert_eq!(evaluate(&plan, &bars[bars.len() - history..]), Ok(expected));
            }
        }
    }

    #[test]
    fn exclusive_targets_are_independent_and_conflicts_never_choose_a_side() {
        let plan: ClosedPricePlanV1 = serde_json::from_value(json!({
            "steps":[
                {"op":"close"},
                {"op":"return","input":0,"bars":1},
                {"op":"greater_bps","input":1,"threshold_bps":300},
                {"op":"less_bps","input":1,"threshold_bps":-300},
                {"op":"greater_bps","input":1,"threshold_bps":-100},
                {"op":"less_bps","input":1,"threshold_bps":100},
                {"op":"and","left":4,"right":5}
            ],
            "decision":{"long_if":2,"short_if":3,"flat_if":6}
        }))
        .unwrap();
        assert_eq!(plan.required_history(), Ok(2));
        for (price, expected) in [
            (104.0, StrategyDecision::SetTarget(PositionTarget::Long)),
            (96.0, StrategyDecision::SetTarget(PositionTarget::Short)),
            (100.0, StrategyDecision::SetTarget(PositionTarget::Flat)),
            (102.0, StrategyDecision::Hold),
        ] {
            assert_eq!(
                evaluate(&plan, &[(60_000, 100.0), (120_000, price)]),
                Ok(expected)
            );
        }
        let mut conflict = plan;
        conflict.steps[3] = ClosedPriceStep::GreaterBps {
            input: 1,
            threshold_bps: 200,
        };
        assert_eq!(
            evaluate(&conflict, &[(60_000, 100.0), (120_000, 104.0)]),
            Err("STRATEGY_PLAN_CONFLICTING_TARGETS")
        );
    }

    #[test]
    fn percentage_event_and_neutral_state_use_exact_closed_history() {
        let plan: ClosedPricePlanV1 = serde_json::from_value(json!({
            "steps":[
                {"op":"close"},
                {"op":"return","input":0,"bars":2},
                {"op":"less_bps","input":1,"threshold_bps":-300},
                {"op":"rising_edge","input":2}
            ],
            "decision":{"condition":3,"when_true":"long","when_false":"hold"}
        }))
        .unwrap();
        assert_eq!(plan.required_history(), Ok(4));
        let bars = |prices: [f64; 4]| {
            prices
                .into_iter()
                .enumerate()
                .map(|(i, p)| ((i as u64 + 1) * 60_000, p))
                .collect::<Vec<_>>()
        };
        let entering = bars([100.0, 100.0, 99.0, 96.0]);
        let already_below = bars([100.0, 100.0, 96.0, 95.0]);
        let leaving = bars([100.0, 100.0, 96.0, 100.0]);
        assert_eq!(
            evaluate(&plan, &entering),
            Ok(StrategyDecision::SetTarget(PositionTarget::Long))
        );
        assert_eq!(evaluate(&plan, &already_below), Ok(StrategyDecision::Hold));
        assert_eq!(evaluate(&plan, &leaving), Ok(StrategyDecision::Hold));
        let mut exit = plan.clone();
        exit.steps[3] = ClosedPriceStep::FallingEdge { input: 2 };
        exit.decision = ClosedPriceDecision::Binary {
            condition: 3,
            when_true: ClosedPriceTarget::Flat,
            when_false: ClosedPriceTarget::Hold,
        };
        assert_eq!(
            evaluate(&exit, &leaving),
            Ok(StrategyDecision::SetTarget(PositionTarget::Flat))
        );
        assert_eq!(
            evaluate(&plan, &entering[..3]),
            Err("STRATEGY_HISTORY_WARMUP_INCOMPLETE")
        );
        let mut lagged = plan;
        lagged
            .steps
            .push(ClosedPriceStep::Lag { input: 3, bars: 1 });
        lagged.decision = ClosedPriceDecision::Binary {
            condition: 4,
            when_true: ClosedPriceTarget::Long,
            when_false: ClosedPriceTarget::Hold,
        };
        assert_eq!(lagged.required_history(), Ok(5));
        assert_eq!(
            evaluate(&lagged, &entering),
            Err("STRATEGY_HISTORY_WARMUP_INCOMPLETE")
        );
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
        other.decision = ClosedPriceDecision::Binary {
            condition: 6,
            when_true: ClosedPriceTarget::Long,
            when_false: ClosedPriceTarget::Hold,
        };
        assert_eq!(evaluate(&other, &falling), Ok(StrategyDecision::Hold));
        other.decision = ClosedPriceDecision::Binary {
            condition: 6,
            when_true: ClosedPriceTarget::Long,
            when_false: ClosedPriceTarget::Flat,
        };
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
