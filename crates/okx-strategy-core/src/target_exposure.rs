//! Pure conversion of two causal Boolean/Event observations into one portfolio
//! intent. No prices, account state, execution timing or database enter here.
use okx_research_protocol::analytics::{PortfolioSignalWeights, TargetExposureV1};

/// `None` is missing evidence, never a zero target or a sell instruction.
/// The Research replay applies the resulting decision only at the next open.
pub fn exposure_from_signals(
    primary: Option<i8>,
    secondary: Option<i8>,
    primary_weights: PortfolioSignalWeights,
    secondary_weights: PortfolioSignalWeights,
) -> Result<TargetExposureV1, &'static str> {
    fn weight(signal: i8, weights: PortfolioSignalWeights) -> Result<u16, &'static str> {
        match signal {
            0 => Ok(weights.on_false_bps),
            1 => Ok(weights.on_true_bps),
            _ => Err("PORTFOLIO_SIGNAL_NOT_BOOLEAN"),
        }
    }

    let (Some(primary), Some(secondary)) = (primary, secondary) else {
        return Ok(TargetExposureV1::Unknown {
            reason: "SOURCE_SIGNAL_UNKNOWN".into(),
        });
    };
    let primary_bps = weight(primary, primary_weights)?;
    let secondary_bps = weight(secondary, secondary_weights)?;
    if u32::from(primary_bps) + u32::from(secondary_bps) > 10_000 {
        return Err("PORTFOLIO_EXPOSURE_LIMIT");
    }
    Ok(TargetExposureV1::SetWeights {
        primary_bps,
        secondary_bps,
    })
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
