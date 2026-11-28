//! Explicit one-closed-bar lagged return model for Research.
//!
//! The predictor at target close t is the secondary instrument's *previous*
//! adjacent return, known on the closed-bar grid by t-1. Full source SHA
//! verification does not prove historical venue publication latency. This
//! is diagnostic out-of-sample prediction, not a trading permission.

use crate::{
    joint_series::{
        AdjacentReturnPair, ClosedSeries, PairResidualGap, adjacent_return_pairs,
        checked_simple_return,
    },
    pair_models::{
        MAX_TRAIN_FRACTION_BPS, MIN_TRAIN_FRACTION_BPS, TrainPrefixReturnOls,
        evaluate_train_prefix_split,
    },
    time_series::ClosedRange,
};

/// The first predictor is `secondary_return(t-1)`, so t=0 and t=1 cannot
/// be scored. This is a one-bar model; there is no implicit lag search.
pub const LAGGED_PREDICTOR_BARS: u8 = 1;

/// Availability on the *target* grid after the one-bar causal shift. The
/// existing `result.coverage` separately records the raw exact-close source
/// admission; it must not be mistaken for predictor coverage at target t.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaggedPredictorCoverage {
    pub total_target_bars: usize,
    /// t=0 has no target return; t=1 has no prior secondary return.
    pub warmup_bars: usize,
    pub matched_predictors: usize,
    pub unavailable_predictors: usize,
    pub first_unavailable_target_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaggedReturnOls {
    /// A standard frozen train-prefix fit and comparable holdout diagnostics.
    /// In its rows, `secondary_return` means predictor rB(t-1), never rB(t).
    pub result: TrainPrefixReturnOls,
    pub predictor_lag_bars: u8,
    pub predictor_coverage: LaggedPredictorCoverage,
}

/// Fit y(t)=alpha+beta*x(t-1) on *training* closes, then score the untouched
/// holdout. The actual secondary source may be absent at t without invalidating
/// x(t-1). A gap at t-2 or t-1 invalidates that predictor; it never skips back.
pub fn paired_return_lagged_prefix_ols(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    train_fraction_bps: u16,
) -> Result<LaggedReturnOls, &'static str> {
    if !(MIN_TRAIN_FRACTION_BPS..=MAX_TRAIN_FRACTION_BPS).contains(&train_fraction_bps) {
        return Err("PAIR_RESIDUAL_TRAIN_INVALID_FRACTION");
    }
    // The original immutable pair is admitted and validated exactly once;
    // its adjacent returns are then shifted by one past bar for the predictor.
    let (source, source_coverage) = adjacent_return_pairs(primary, primary_closes, secondary)?;
    let source_rows = source.collect::<Result<Vec<_>, _>>()?;

    let total_bars = primary_closes.len();
    if source_rows.len() != total_bars {
        return Err("PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH");
    }
    let mut lagged = Vec::with_capacity(total_bars);
    for index in 0..total_bars {
        let predictor = index
            .checked_sub(1)
            .and_then(|previous| source_rows.get(previous));
        let predictor_return = predictor.and_then(|row| row.secondary_return);
        let gap = if index < 2 {
            Some(PairResidualGap::FirstBar)
        } else {
            predictor.and_then(|row| row.unavailable)
        };
        if index >= 2 && predictor_return.is_none() && gap.is_none() {
            return Err("PAIR_RESIDUAL_INTERNAL_GAP");
        }
        // Use the one shared return kernel, not a synthetic second source. A
        // real secondary source can be shorter than primary; enforcing a
        // fabricated 2*primary budget would reject otherwise admissible data.
        let primary_return = if index == 0 {
            None
        } else {
            Some(
                checked_simple_return(primary_closes[index], primary_closes[index - 1])
                    .ok_or("PAIR_RESIDUAL_RETURN_OVERFLOW")?,
            )
        };
        lagged.push(AdjacentReturnPair {
            closed_ms: source_rows[index].closed_ms,
            primary_return,
            secondary_return: predictor_return,
            unavailable: gap,
        });
    }
    let warmup_bars = total_bars.min(2);
    let matched_predictors = lagged[warmup_bars..]
        .iter()
        .filter(|row| row.secondary_return.is_some())
        .count();
    let unavailable_predictors = total_bars - warmup_bars - matched_predictors;
    let first_unavailable_target_ms = lagged[warmup_bars..]
        .iter()
        .find(|row| row.secondary_return.is_none())
        .map(|row| row.closed_ms);
    let predictor_coverage = LaggedPredictorCoverage {
        total_target_bars: total_bars,
        warmup_bars,
        matched_predictors,
        unavailable_predictors,
        first_unavailable_target_ms,
    };
    let split_index = ((total_bars as u64) * u64::from(train_fraction_bps) / 10_000) as usize;
    if split_index == 0 || split_index >= total_bars {
        return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID");
    }
    let result = evaluate_train_prefix_split(
        primary,
        total_bars,
        lagged.into_iter().map(Ok),
        source_coverage,
        split_index,
        true,
    )?;
    Ok(LaggedReturnOls {
        result,
        predictor_lag_bars: LAGGED_PREDICTOR_BARS,
        predictor_coverage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair_models::{TrainPrefixOlsApplicabilityStatus, TrainPrefixOlsRowGap};

    const TF: u64 = 60_000;

    fn synthetic_closes(n: usize, alpha: f64, beta: f64) -> (Vec<f64>, Vec<f64>) {
        let mut primary = vec![100.0_f64];
        let mut secondary = vec![200.0_f64];
        let mut previous_x = 0.0_f64;
        for t in 1..n {
            let x = ((t * 37 % 43) as f64 - 21.0) * 0.0002;
            let y = alpha + beta * previous_x;
            primary.push(primary[t - 1] * (1.0 + y));
            secondary.push(secondary[t - 1] * (1.0 + x));
            previous_x = x;
        }
        (primary, secondary)
    }

    fn fit(primary: &[f64], secondary: &[Option<f64>]) -> LaggedReturnOls {
        let range = ClosedRange::strict(0, primary.len() as u64 * TF, TF).unwrap();
        paired_return_lagged_prefix_ols(
            range,
            primary,
            ClosedSeries {
                range,
                values: secondary,
            },
            7_000,
        )
        .unwrap()
    }

    fn some(values: &[f64]) -> Vec<Option<f64>> {
        values.iter().copied().map(Some).collect()
    }

    #[test]
    fn lagged_independent_oracle_fits_prior_predictor_not_current_return() {
        let (primary, secondary) = synthetic_closes(300, 0.00017, 1.45);
        let model = fit(&primary, &some(&secondary));
        let fit = model.result.fitted.unwrap();
        assert_eq!(model.predictor_lag_bars, 1);
        assert_eq!(model.predictor_coverage.total_target_bars, 300);
        assert_eq!(model.predictor_coverage.warmup_bars, 2);
        assert_eq!(model.predictor_coverage.matched_predictors, 298);
        assert_eq!(model.predictor_coverage.unavailable_predictors, 0);
        assert_eq!(model.result.train_valid_pairs, 208);
        assert!((fit.alpha - 0.00017).abs() < 1e-12);
        assert!((fit.beta - 1.45).abs() < 1e-10);
        assert!(model.result.holdout_stats.rms_residual.unwrap() < 1e-11);
        let status = model.result.applicability.unwrap();
        assert_eq!(
            status.holdout_status,
            TrainPrefixOlsApplicabilityStatus::Available
        );
        assert!((status.holdout_r_squared_vs_train_mean.unwrap() - 1.0).abs() < 1e-8);
        assert!(model.result.rows[0].secondary_return.is_none());
        assert!(model.result.rows[1].secondary_return.is_none());
        for t in 2..300 {
            let expected_x = secondary[t - 1] / secondary[t - 2] - 1.0;
            assert!((model.result.rows[t].secondary_return.unwrap() - expected_x).abs() < 1e-12);
            assert!(model.result.rows[t].closed_ms - TF < model.result.rows[t].closed_ms);
        }
    }

    #[test]
    fn future_changes_cannot_rewrite_earlier_lagged_score_or_training_fit() {
        let (primary, secondary) = synthetic_closes(300, 0.00017, 1.45);
        let baseline = fit(&primary, &some(&secondary));
        let mut future_secondary = secondary.clone();
        future_secondary[260] *= 1.05;
        future_secondary[261] *= 0.97;
        let future = fit(&primary, &some(&future_secondary));
        assert_eq!(baseline.result.fitted, future.result.fitted);
        assert_eq!(&baseline.result.rows[..260], &future.result.rows[..260]);
        // Predictor for target t=260 is known from t=259, not t=260.
        assert_eq!(baseline.result.rows[260], future.result.rows[260]);
        assert_ne!(baseline.result.rows[261], future.result.rows[261]);
    }

    #[test]
    fn source_gap_breaks_two_lagged_targets_without_recovering_older_data() {
        let (primary, secondary) = synthetic_closes(300, 0.00017, 1.45);
        let mut missing = some(&secondary);
        missing[250] = None;
        let result = fit(&primary, &missing);
        // r_secondary(250) and r_secondary(251) both require close 250,
        // making target predictions 251 and 252 unavailable.
        assert!(matches!(
            result.result.rows[251].unavailable,
            Some(TrainPrefixOlsRowGap::Source(_))
        ));
        assert!(matches!(
            result.result.rows[252].unavailable,
            Some(TrainPrefixOlsRowGap::Source(_))
        ));
        assert!(result.result.rows[250].unavailable.is_none());
        assert!(result.result.rows[253].unavailable.is_none());
        assert_eq!(result.result.holdout_stats.paired_returns, 88);
        assert_eq!(result.predictor_coverage.matched_predictors, 296);
        assert_eq!(result.predictor_coverage.unavailable_predictors, 2);
        assert_eq!(
            result.predictor_coverage.first_unavailable_target_ms,
            Some(252 * TF)
        );
    }

    #[test]
    fn constant_predictor_is_typed_unavailable_not_false_success() {
        let (primary, _) = synthetic_closes(300, 0.00017, 1.45);
        let flat = vec![Some(200.0); 300];
        let result = fit(&primary, &flat);
        assert!(result.result.fitted.is_none());
        assert!(result.result.fit_issue.is_some());
        assert_eq!(
            result.result.applicability.unwrap().holdout_status,
            TrainPrefixOlsApplicabilityStatus::ModelUnavailable
        );
    }

    #[test]
    fn shorter_valid_secondary_does_not_create_fabricated_double_primary_limit() {
        // The source admission ceiling applies to primary+actual-secondary
        // lengths, not primary+an artificial primary-as-secondary mirror.
        let bars = 500_001_usize;
        let primary_range = ClosedRange::strict(0, bars as u64 * TF, TF).unwrap();
        let secondary_range = ClosedRange::strict(0, TF, TF).unwrap();
        let output = paired_return_lagged_prefix_ols(
            primary_range,
            &vec![100.0; bars],
            ClosedSeries {
                range: secondary_range,
                values: &[Some(200.0)],
            },
            7_000,
        )
        .unwrap();
        assert_eq!(output.result.rows.len(), bars);
        assert!(output.result.fitted.is_none());
        assert_eq!(output.predictor_coverage.matched_predictors, 0);
    }
}
