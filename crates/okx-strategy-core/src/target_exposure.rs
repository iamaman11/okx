//! Pure conversion of causal Boolean/Event observations into one portfolio
//! intent. No prices, account state, execution or database enter this policy.
use crate::{
    event_study::{CheckedCausalCondition, EventCondition},
    query_plan::MAX_COMPOSITION_WORK_UNITS,
    stream::ClosedBar,
    time_series::ClosedRange,
};
use okx_research_protocol::analytics::{
    BasketStudySpec, BasketTargetExposureV1, MAX_MULTIVARIATE_PORTS, PortfolioSignalWeights,
    TargetExposureV1,
};

/// All selected asset weights refer to one shared capital pool. Unknown
/// holds the whole existing allocation; it is not a zero or false signal.
pub fn basket_exposure_from_signals(
    signals: &[Option<i8>],
    weights: &[PortfolioSignalWeights],
) -> Result<BasketTargetExposureV1, &'static str> {
    if !(1..=MAX_MULTIVARIATE_PORTS).contains(&signals.len()) || signals.len() != weights.len() {
        return Err("PORTFOLIO_ROSTER_INVALID");
    }
    if signals.iter().any(Option::is_none) {
        return Ok(BasketTargetExposureV1::Unknown {
            reason: "SOURCE_SIGNAL_UNKNOWN".into(),
        });
    }
    let weights_bps = signals
        .iter()
        .zip(weights)
        .map(|(signal, weights)| match signal {
            Some(0) => Ok(weights.on_false_bps),
            Some(1) => Ok(weights.on_true_bps),
            _ => Err("PORTFOLIO_SIGNAL_NOT_BOOLEAN"),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if weights_bps
        .iter()
        .map(|&weight| u32::from(weight))
        .sum::<u32>()
        > 10_000
    {
        return Err("PORTFOLIO_EXPOSURE_LIMIT");
    }
    Ok(BasketTargetExposureV1::SetWeights { weights_bps })
}

/// Existing two-asset intent projects the same checked allocation policy.
pub fn exposure_from_signals(
    primary: Option<i8>,
    secondary: Option<i8>,
    primary_weights: PortfolioSignalWeights,
    secondary_weights: PortfolioSignalWeights,
) -> Result<TargetExposureV1, &'static str> {
    match basket_exposure_from_signals(
        &[primary, secondary],
        &[primary_weights, secondary_weights],
    )? {
        BasketTargetExposureV1::SetWeights { weights_bps } => Ok(TargetExposureV1::SetWeights {
            primary_bps: weights_bps[0],
            secondary_bps: weights_bps[1],
        }),
        BasketTargetExposureV1::Unknown { reason } => Ok(TargetExposureV1::Unknown { reason }),
    }
}

/// Compile all native condition graphs using the existing causal stream.
/// Compilation and combined work admission precede source materialization.
pub struct CheckedBasketAllocation {
    range: ClosedRange,
    conditions: Vec<CheckedCausalCondition>,
    weights: Vec<PortfolioSignalWeights>,
    work_units: u64,
}

impl CheckedBasketAllocation {
    pub fn compile(study: &BasketStudySpec) -> Result<Self, String> {
        let count = study.validate()?;
        let dataset = &study.assets[0].dataset;
        let range = ClosedRange::strict(dataset.start_ms, dataset.end_ms, dataset.timeframe_ms)
            .map_err(str::to_owned)?;
        let mut conditions = Vec::with_capacity(study.assets.len());
        let mut weights = Vec::with_capacity(study.assets.len());
        // Reserve traversal/target projection and economic replay work for
        // both scored partitions and their cash/buy-hold comparisons.
        let mut work_units = count * study.assets.len() as u64 * 32;
        for (index, asset) in study.assets.iter().enumerate() {
            let checked = CheckedCausalCondition::compile(&asset.graph, range)
                .map_err(|reason| format!("basket.assets[{index}].graph:{reason}"))?;
            work_units = work_units
                .checked_add(checked.estimated_work_units())
                .filter(|&work| work <= MAX_COMPOSITION_WORK_UNITS)
                .ok_or("basket:COMBINED_WORK_LIMIT")?;
            conditions.push(checked);
            weights.push(asset.weights);
        }
        Ok(Self {
            range,
            conditions,
            weights,
            work_units,
        })
    }

    pub fn estimated_work_units(&self) -> u64 {
        self.work_units
    }

    /// The caller binds the exact pinned source roster in this same order.
    /// No future labels or economic execution state enter a condition graph.
    pub fn evaluate(
        self,
        bars: &[&[ClosedBar]],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Vec<BasketTargetExposureV1>, String> {
        if bars.len() != self.conditions.len()
            || bars
                .iter()
                .any(|source| source.len() as u64 != self.range.expected_bars)
        {
            return Err("basket:GRID_OR_ROSTER_MISMATCH".into());
        }
        let signals = self
            .conditions
            .into_iter()
            .zip(bars)
            .map(|(condition, source)| condition.evaluate(source, &mut cancelled))
            .collect::<Result<Vec<_>, _>>()?;
        let mut result = Vec::with_capacity(self.range.expected_bars as usize);
        let mut row = vec![None; signals.len()];
        for index in 0..self.range.expected_bars as usize {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            for (slot, signal) in row.iter_mut().zip(&signals) {
                *slot = match signal[index] {
                    EventCondition::Triggered => Some(1),
                    EventCondition::NotTriggered => Some(0),
                    EventCondition::Unknown => None,
                };
            }
            result.push(basket_exposure_from_signals(&row, &self.weights)?);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_boolean_signals_and_keeps_unknown_distinct_from_flat() {
        let first = PortfolioSignalWeights {
            on_true_bps: 4_000,
            on_false_bps: 0,
        };
        let second = PortfolioSignalWeights {
            on_true_bps: 3_000,
            on_false_bps: 1_000,
        };
        assert_eq!(
            exposure_from_signals(Some(1), Some(0), first, second),
            Ok(TargetExposureV1::SetWeights {
                primary_bps: 4_000,
                secondary_bps: 1_000,
            })
        );
        assert_eq!(
            exposure_from_signals(Some(0), Some(0), first, second),
            Ok(TargetExposureV1::SetWeights {
                primary_bps: 0,
                secondary_bps: 1_000,
            })
        );
        assert_eq!(
            exposure_from_signals(None, Some(0), first, second),
            Ok(TargetExposureV1::Unknown {
                reason: "SOURCE_SIGNAL_UNKNOWN".into(),
            })
        );
        assert_eq!(
            exposure_from_signals(Some(-1), Some(0), first, second),
            Err("PORTFOLIO_SIGNAL_NOT_BOOLEAN")
        );
    }

    #[test]
    fn basket_condition_composition_matches_raw_price_oracle() {
        use serde_json::json;

        let graph = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"},
                {"id":"event","op":"greater_than","input":"ret","threshold":0.0}],
            "result_steps":["event"]
        });
        let assets = ["BTC-USDT", "ETH-USDT", "SOL-USDT"]
            .iter()
            .enumerate()
            .map(|(index, instrument)| {
                json!({
                    "dataset":{"instrument":instrument,"timeframe_ms":60000,
                        "start_ms":0,"end_ms":600000,
                        "artifact_id":format!("sha256:{}",(index+1).to_string().repeat(64))},
                    "graph":graph,"weights":{"on_true_bps":3000,"on_false_bps":1000},
                    "lot_size":"1","min_notional_quote":"1"
                })
            })
            .collect::<Vec<_>>();
        let study: BasketStudySpec = serde_json::from_value(json!({
            "version":"okx.research.basket/v1","capital":{"currency":"USDT","amount":"12000"},
            "assets":assets,"train_end_closed_ms":420000,
            "costs":{"maker_fee_bps":0,"taker_fee_bps":5,"slippage_bps":2,
                "funding_mode":"zero_assumption"}
        }))
        .unwrap();
        let make_bars = |rising: bool| {
            (0..10)
                .map(|index| ClosedBar {
                    timestamp_ms: index * 60000,
                    close: Some(if rising {
                        100.0 + index as f64
                    } else {
                        100.0 - index as f64
                    }),
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let rising = make_bars(true);
        let falling = make_bars(false);
        let mut missing = make_bars(true);
        missing[4].close = None;
        let checked = || CheckedBasketAllocation::compile(&study).unwrap();
        let rows = checked()
            .evaluate(&[&rising, &falling, &missing], || false)
            .unwrap();
        let expected = BasketTargetExposureV1::SetWeights {
            weights_bps: vec![3000, 1000, 3000],
        };
        assert_eq!(rows[1], expected);
        assert!(matches!(rows[0], BasketTargetExposureV1::Unknown { .. }));
        assert!(matches!(rows[4], BasketTargetExposureV1::Unknown { .. }));
        assert!(matches!(rows[5], BasketTargetExposureV1::Unknown { .. }));
        assert_eq!(rows[6], expected);
        let mut future = rising.clone();
        future[8].close = Some(1.0);
        let changed = checked()
            .evaluate(&[&future, &falling, &missing], || false)
            .unwrap();
        assert_eq!(&rows[..8], &changed[..8]);
        assert_ne!(rows[8], changed[8]);
        assert!(checked().evaluate(&[&rising], || false).is_err());
        assert_eq!(
            checked()
                .evaluate(&[&rising, &falling, &missing], || true)
                .unwrap_err(),
            "CANCELLED"
        );
        let mut invalid = study;
        invalid.assets[0].graph.result_steps = vec!["ret".into()];
        assert!(CheckedBasketAllocation::compile(&invalid).is_err());
    }

    #[test]
    fn rejects_levered_or_invalid_targets_without_changing_state() {
        let first = PortfolioSignalWeights {
            on_true_bps: 8_000,
            on_false_bps: 0,
        };
        let second = PortfolioSignalWeights {
            on_true_bps: 3_000,
            on_false_bps: 0,
        };
        assert_eq!(
            exposure_from_signals(Some(1), Some(1), first, second),
            Err("PORTFOLIO_EXPOSURE_LIMIT")
        );
    }
}
