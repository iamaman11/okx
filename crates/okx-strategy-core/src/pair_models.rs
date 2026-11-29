//! Causal, dimensionless two-asset return models for Research.
//!
//! A model is fitted on an explicit *past* prefix and frozen before any
//! holdout observation is scored. This is not a hedge portfolio, cointegration
//! test, venue trading signal, or proof of historical publication time.

use crate::{
    joint_series::{
        ClosedJoinCoverage, ClosedJoinGap, ClosedSeries, PairResidualGap, PairResidualStats,
        adjacent_return_pairs,
    },
    statistics::online_bivariate::OnlineBivariateMoments,
    time_series::ClosedRange,
};
use okx_research_protocol::analytics::PairResidualModel;

pub const MIN_TRAIN_RETURN_PAIRS: usize = PairResidualModel::MIN_TRAIN_PAIRS as usize;
/// An OOS comparison based on fewer points is presented only as an error
/// magnitude, not as an estimate of model applicability.
pub const MIN_HOLDOUT_APPLICABILITY_PAIRS: usize = 30;
pub const MIN_TRAIN_FRACTION_BPS: u16 = PairResidualModel::MIN_TRAIN_FRACTION_BPS;
pub const MAX_TRAIN_FRACTION_BPS: u16 = PairResidualModel::MAX_TRAIN_FRACTION_BPS;
const MAX_ABS_FITTED_BETA: f64 = PairResidualModel::MAX_ABS_BETA;

/// Explicit version-one single chronological split, measured on the *native
/// closed-bar grid*, not on an optimistically filtered count of valid pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainPrefixOlsSegment {
    Train,
    Holdout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainPrefixOlsFitIssue {
    InsufficientTrainPairs,
    DegenerateSecondaryVariance,
}

impl TrainPrefixOlsFitIssue {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::InsufficientTrainPairs => "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS",
            Self::DegenerateSecondaryVariance => "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE",
        }
    }
}

/// No row is silently scored during training. Source gaps always take
/// precedence over unavailable model coefficients in the affected row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainPrefixOlsRowGap {
    TrainingNotScored,
    Source(PairResidualGap),
    FitUnavailable(TrainPrefixOlsFitIssue),
}

impl TrainPrefixOlsRowGap {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::TrainingNotScored => "PAIR_RESIDUAL_TRAIN_NOT_SCORED",
            Self::Source(reason) => reason.reason_code(),
            Self::FitUnavailable(reason) => reason.reason_code(),
        }
    }

    pub const fn source_gap(self) -> Option<ClosedJoinGap> {
        match self {
            Self::Source(reason) => reason.source_gap(),
            Self::TrainingNotScored | Self::FitUnavailable(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrainPrefixOlsFit {
    /// Fitted return intercept, in dimensionless `Ratio` units per bar.
    pub alpha: f64,
    /// Dimensionless return coefficient; *not* a spot-price hedge quantity.
    pub beta: f64,
}

/// Describes what could actually be established about frozen-model OOS
/// applicability. Neither a positive OOS score nor an in-sample R² tests
/// stationarity, cointegration, data publication time, or profitability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainPrefixOlsApplicabilityStatus {
    Available,
    ModelUnavailable,
    InsufficientHoldoutPairs,
    DegenerateBaseline,
}

impl TrainPrefixOlsApplicabilityStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::ModelUnavailable => "model_unavailable",
            Self::InsufficientHoldoutPairs => "insufficient_holdout_pairs",
            Self::DegenerateBaseline => "degenerate_baseline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrainPrefixOlsApplicability {
    /// Centered in-sample return R²; absent for a constant training target.
    pub train_r_squared: Option<f64>,
    /// Fixed historical naive benchmark, estimated from training only.
    pub train_mean_primary_return: Option<f64>,
    /// RMS of y_holdout - mean(y_train) on precisely the scored holdout rows.
    pub holdout_baseline_rms: Option<f64>,
    /// RMS of y_holdout - (alpha_train + beta_train*x_holdout), same rows.
    pub holdout_model_rms: Option<f64>,
    /// 1 - MSE_model/MSE_baseline; may be negative and must not be clipped.
    /// Requires at least 30 scored rows and a nondegenerate frozen benchmark.
    pub holdout_r_squared_vs_train_mean: Option<f64>,
    pub holdout_scored_pairs: usize,
    pub holdout_status: TrainPrefixOlsApplicabilityStatus,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrainPrefixOlsRow {
    /// Exact index on the primary pinned source's native closed grid.
    pub source_index: usize,
    pub closed_ms: u64,
    pub segment: TrainPrefixOlsSegment,
    pub primary_return: Option<f64>,
    pub secondary_return: Option<f64>,
    /// Defined only for causally eligible holdout observations.
    pub residual_return: Option<f64>,
    pub unavailable: Option<TrainPrefixOlsRowGap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrainPrefixReturnOls {
    pub rows: Vec<TrainPrefixOlsRow>,
    pub coverage: ClosedJoinCoverage,
    /// First row on the holdout side of the fixed chronological split.
    pub split_index: usize,
    /// Last training close; the fitted model can be used only *after* this.
    pub split_closed_ms: u64,
    pub train_valid_pairs: usize,
    /// Counts and statistics pertain **only** to holdout, never to training.
    pub holdout_stats: PairResidualStats,
    pub fitted: Option<TrainPrefixOlsFit>,
    pub fit_issue: Option<TrainPrefixOlsFitIssue>,
    /// None for the original v2 train-prefix result; v3 callers explicitly
    /// opt into extra applicability calculations.
    pub applicability: Option<TrainPrefixOlsApplicability>,
}

/// One-predictor fit from the *same* numerically centered moments used by
/// rolling Pearson and dispersion. The dimensionless predictor is x=secondary
/// returns and target y=primary returns.
fn fit_train(
    moments: &OnlineBivariateMoments,
) -> Result<Result<TrainPrefixOlsFit, TrainPrefixOlsFitIssue>, &'static str> {
    if moments.n < MIN_TRAIN_RETURN_PAIRS {
        return Ok(Err(TrainPrefixOlsFitIssue::InsufficientTrainPairs));
    }
    let predictor_variance = moments.m2_x / moments.n as f64;
    let numerical_floor = 1e-24_f64.max(1e-12 * moments.mean_x * moments.mean_x);
    if predictor_variance <= numerical_floor {
        return Ok(Err(TrainPrefixOlsFitIssue::DegenerateSecondaryVariance));
    }
    let beta = moments.covariance / moments.m2_x;
    let alpha = moments.mean_y - beta * moments.mean_x;
    if !beta.is_finite() || !alpha.is_finite() {
        return Err("PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW");
    }
    if beta.abs() > MAX_ABS_FITTED_BETA {
        return Err("PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT");
    }
    Ok(Ok(TrainPrefixOlsFit { alpha, beta }))
}

/// Evaluate a fully pinned pair on one native grid. The split is set from
/// the total number of source bars **before** inspecting missing values:
/// `split_index=floor(total_bars*train_fraction_bps/10000)`.
///
/// Training pairs are adjacent closes wholly in the prefix. Holdout's first
/// close may use the last training close as its historical return reference,
/// but that return never influences alpha or beta. Every scored result uses
/// the same frozen coefficients and is invariant under changes to the future
/// suffix. Insufficient/degenerate fits produce typed unavailable holdout.
pub fn paired_return_train_prefix_ols(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    train_fraction_bps: u16,
) -> Result<TrainPrefixReturnOls, &'static str> {
    paired_return_train_prefix_ols_inner(
        primary,
        primary_closes,
        secondary,
        train_fraction_bps,
        false,
    )
}

/// Evaluate the original frozen train-prefix model with additional bounded,
/// causally eligible OOS comparison. Old callers are intentionally unaffected.
pub fn paired_return_train_prefix_ols_with_applicability(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    train_fraction_bps: u16,
) -> Result<TrainPrefixReturnOls, &'static str> {
    paired_return_train_prefix_ols_inner(
        primary,
        primary_closes,
        secondary,
        train_fraction_bps,
        true,
    )
}

fn paired_return_train_prefix_ols_inner(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    train_fraction_bps: u16,
    with_applicability: bool,
) -> Result<TrainPrefixReturnOls, &'static str> {
    if !(MIN_TRAIN_FRACTION_BPS..=MAX_TRAIN_FRACTION_BPS).contains(&train_fraction_bps) {
        return Err("PAIR_RESIDUAL_TRAIN_INVALID_FRACTION");
    }
    let (pairs, coverage) = adjacent_return_pairs(primary, primary_closes, secondary)?;
    let total_bars = primary_closes.len();
    let split_index = ((total_bars as u64) * u64::from(train_fraction_bps) / 10_000) as usize;
    if split_index == 0 || split_index >= total_bars {
        return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID");
    }
    evaluate_train_prefix_split(
        primary,
        total_bars,
        pairs,
        coverage,
        split_index,
        with_applicability,
    )
}

/// Reuses the *same* fitted-return arithmetic for every chronological
/// walk-forward window. The caller must truncate the primary range at the
/// current fold's holdout end and choose a past split index on that native
/// closed-bar grid; no future close can enter the fitted moments.
pub(crate) fn paired_return_train_prefix_ols_at_split(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    split_index: usize,
) -> Result<TrainPrefixReturnOls, &'static str> {
    let (pairs, coverage) = adjacent_return_pairs(primary, primary_closes, secondary)?;
    let total_bars = primary_closes.len();
    if split_index == 0 || split_index >= total_bars {
        return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID");
    }
    evaluate_train_prefix_split(primary, total_bars, pairs, coverage, split_index, true)
}

/// Shared frozen-fit and OOS arithmetic for both contemporaneous and
/// previously closed lagged predictor rows. Each caller must form its own
/// causal, typed source pairs before reaching this evaluator.
pub(crate) fn evaluate_train_prefix_split(
    primary: ClosedRange,
    total_bars: usize,
    pairs: impl Iterator<Item = Result<crate::joint_series::AdjacentReturnPair, &'static str>>,
    coverage: ClosedJoinCoverage,
    split_index: usize,
    with_applicability: bool,
) -> Result<TrainPrefixReturnOls, &'static str> {
    let split_closed_ms = primary.start_ms + split_index as u64 * primary.timeframe_ms;

    let mut moments = OnlineBivariateMoments::default();
    let mut rows = Vec::with_capacity(total_bars);
    for (source_index, entry) in pairs.enumerate() {
        let entry = entry?;
        let segment = if source_index < split_index {
            TrainPrefixOlsSegment::Train
        } else {
            TrainPrefixOlsSegment::Holdout
        };
        if segment == TrainPrefixOlsSegment::Train
            && let (Some(primary_return), Some(secondary_return)) =
                (entry.primary_return, entry.secondary_return)
        {
            moments.add(secondary_return, primary_return);
            if !moments.is_finite() {
                return Err("PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW");
            }
        }
        rows.push(TrainPrefixOlsRow {
            source_index,
            closed_ms: entry.closed_ms,
            segment,
            primary_return: entry.primary_return,
            secondary_return: entry.secondary_return,
            residual_return: None,
            unavailable: entry
                .unavailable
                .map(TrainPrefixOlsRowGap::Source)
                .or_else(|| {
                    (segment == TrainPrefixOlsSegment::Train)
                        .then_some(TrainPrefixOlsRowGap::TrainingNotScored)
                }),
        });
    }
    let train_valid_pairs = moments.n;
    let (fitted, fit_issue) = match fit_train(&moments)? {
        Ok(model) => (Some(model), None),
        Err(reason) => (None, Some(reason)),
    };

    let mut scored = 0usize;
    let mut mean_residual = 0.0_f64;
    let mut squared_deviations = 0.0_f64;
    let mut rms_residual = 0.0_f64;
    let mut max_abs_residual = 0.0_f64;
    let mut baseline_mean_error = 0.0_f64;
    let mut baseline_squared_deviations = 0.0_f64;
    let mut baseline_rms = 0.0_f64;
    for row in &mut rows[split_index..] {
        if row.unavailable.is_some() {
            continue;
        }
        let Some(model) = fitted else {
            row.unavailable = Some(TrainPrefixOlsRowGap::FitUnavailable(
                fit_issue.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?,
            ));
            continue;
        };
        let primary_return = row.primary_return.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        let secondary_return = row.secondary_return.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        let fitted_primary = model.beta.mul_add(secondary_return, model.alpha);
        let residual = primary_return - fitted_primary;
        if !fitted_primary.is_finite() || !residual.is_finite() {
            return Err("PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW");
        }
        row.residual_return = Some(residual);
        scored += 1;
        let count = scored as f64;
        let delta = residual - mean_residual;
        mean_residual += delta / count;
        squared_deviations += delta * (residual - mean_residual);
        let variance = (squared_deviations / count).max(0.0);
        rms_residual = (variance + mean_residual * mean_residual).sqrt();
        max_abs_residual = max_abs_residual.max(residual.abs());
        // The benchmark remains immutable throughout the holdout: never
        // estimate its level from the scored future suffix.
        if with_applicability {
            let naive_error = primary_return - moments.mean_y;
            let naive_delta = naive_error - baseline_mean_error;
            baseline_mean_error += naive_delta / count;
            baseline_squared_deviations += naive_delta * (naive_error - baseline_mean_error);
            baseline_rms = ((baseline_squared_deviations / count).max(0.0)
                + baseline_mean_error * baseline_mean_error)
                .sqrt();
            if ![
                baseline_mean_error,
                baseline_squared_deviations,
                baseline_rms,
            ]
            .into_iter()
            .all(f64::is_finite)
            {
                return Err("PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW");
            }
        }
        if ![
            mean_residual,
            squared_deviations,
            rms_residual,
            max_abs_residual,
        ]
        .into_iter()
        .all(f64::is_finite)
        {
            return Err("PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW");
        }
    }
    let applicability = if with_applicability {
        let train_mean_primary_return = fitted.map(|_| moments.mean_y);
        let target_variance = moments.m2_y / moments.n.max(1) as f64;
        let target_variance_floor = 1e-24_f64.max(1e-12 * moments.mean_y * moments.mean_y);
        let train_r_squared = (fitted.is_some() && target_variance > target_variance_floor)
            .then(|| {
                moments
                    .coefficient()
                    .map(|coefficient| coefficient * coefficient)
            })
            .flatten();
        let holdout_status = if fitted.is_none() {
            TrainPrefixOlsApplicabilityStatus::ModelUnavailable
        } else if scored < MIN_HOLDOUT_APPLICABILITY_PAIRS {
            TrainPrefixOlsApplicabilityStatus::InsufficientHoldoutPairs
        } else if baseline_rms <= 1e-12 {
            TrainPrefixOlsApplicabilityStatus::DegenerateBaseline
        } else {
            TrainPrefixOlsApplicabilityStatus::Available
        };
        let holdout_r_squared_vs_train_mean =
            if holdout_status == TrainPrefixOlsApplicabilityStatus::Available {
                let error_ratio = rms_residual / baseline_rms;
                let score = 1.0 - error_ratio * error_ratio;
                if !score.is_finite() {
                    return Err("PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW");
                }
                Some(score)
            } else {
                None
            };
        Some(TrainPrefixOlsApplicability {
            train_r_squared,
            train_mean_primary_return,
            holdout_baseline_rms: (scored > 0).then_some(baseline_rms),
            holdout_model_rms: (scored > 0).then_some(rms_residual),
            holdout_r_squared_vs_train_mean,
            holdout_scored_pairs: scored,
            holdout_status,
        })
    } else {
        None
    };
    Ok(TrainPrefixReturnOls {
        rows,
        coverage,
        split_index,
        split_closed_ms,
        train_valid_pairs,
        holdout_stats: PairResidualStats {
            paired_returns: scored,
            unavailable_returns: total_bars - split_index - scored,
            mean_residual: (scored > 0).then_some(mean_residual),
            rms_residual: (scored > 0).then_some(rms_residual),
            max_abs_residual: (scored > 0).then_some(max_abs_residual),
        },
        fitted,
        fit_issue,
        applicability,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TF: u64 = 60_000;

    fn synthetic_closes(size: usize, intercept: f64, slope: f64) -> (Vec<f64>, Vec<f64>) {
        let mut primary = vec![100.0];
        let mut secondary = vec![200.0];
        for t in 1..size {
            // Deterministic, reasonably varied pair returns, well within
            // positive-price and fitted-beta contract limits.
            let x = ((t * 37 % 23) as f64 - 11.0) * 0.0001;
            let y = intercept + slope * x;
            primary.push(primary[t - 1] * (1.0 + y));
            secondary.push(secondary[t - 1] * (1.0 + x));
        }
        (primary, secondary)
    }

    fn evaluate(
        primary: &[f64],
        secondary: &[Option<f64>],
        split_bps: u16,
    ) -> Result<TrainPrefixReturnOls, &'static str> {
        let range = ClosedRange::strict(0, primary.len() as u64 * TF, TF).unwrap();
        paired_return_train_prefix_ols(
            range,
            primary,
            ClosedSeries {
                range,
                values: secondary,
            },
            split_bps,
        )
    }

    fn evaluate_applicability(
        primary: &[f64],
        secondary: &[Option<f64>],
        split_bps: u16,
    ) -> Result<TrainPrefixReturnOls, &'static str> {
        let range = ClosedRange::strict(0, primary.len() as u64 * TF, TF).unwrap();
        paired_return_train_prefix_ols_with_applicability(
            range,
            primary,
            ClosedSeries {
                range,
                values: secondary,
            },
            split_bps,
        )
    }

    fn some(values: &[f64]) -> Vec<Option<f64>> {
        values.iter().copied().map(Some).collect()
    }

    #[test]
    fn independent_linear_oracle_fits_intercept_and_frozen_beta() {
        let (primary, secondary) = synthetic_closes(100, 0.00015, 1.75);
        let result = evaluate(&primary, &some(&secondary), 7_000).unwrap();
        assert_eq!(result.split_index, 70);
        assert_eq!(result.split_closed_ms, 70 * TF);
        assert_eq!(result.train_valid_pairs, 69);
        assert_eq!(result.holdout_stats.paired_returns, 30);
        assert_eq!(result.holdout_stats.unavailable_returns, 0);
        assert_eq!(result.fit_issue, None);
        assert!(result.applicability.is_none(), "v2 has no new semantics");
        let fitted = result.fitted.unwrap();
        assert!((fitted.alpha - 0.00015).abs() < 1e-12);
        assert!((fitted.beta - 1.75).abs() < 1e-10);
        for row in &result.rows[..70] {
            assert!(row.residual_return.is_none());
        }
        for row in &result.rows[70..] {
            assert_eq!(row.segment, TrainPrefixOlsSegment::Holdout);
            assert!(row.residual_return.unwrap().abs() < 1e-11);
            assert_eq!(row.unavailable, None);
        }
        // First holdout return legitimately uses the last training close,
        // but not as an OLS training sample.
        assert_eq!(result.rows[70].source_index, 70);
    }

    #[test]
    fn changed_future_suffix_cannot_change_fit_or_earlier_holdout() {
        let (primary, secondary) = synthetic_closes(100, 0.00008, 0.9);
        let baseline = evaluate(&primary, &some(&secondary), 7_000).unwrap();
        let mut changed = primary.clone();
        changed[90] *= 1.02;
        changed[91] *= 0.98;
        changed[99] *= 1.04;
        let future = evaluate(&changed, &some(&secondary), 7_000).unwrap();
        assert_eq!(baseline.fitted, future.fitted);
        assert_eq!(baseline.train_valid_pairs, future.train_valid_pairs);
        assert_eq!(&baseline.rows[..90], &future.rows[..90]);
        assert_ne!(
            baseline.rows[90].residual_return,
            future.rows[90].residual_return
        );
    }

    #[test]
    fn secondary_gap_severs_both_adjacent_returns_without_skipback() {
        let (primary, secondary) = synthetic_closes(100, 0.0001, 1.3);
        let mut secondary = some(&secondary);
        secondary[10] = None;
        let result = evaluate(&primary, &secondary, 7_000).unwrap();
        assert_eq!(result.train_valid_pairs, 67);
        assert_eq!(result.rows[10].primary_return, None);
        assert_eq!(result.rows[11].secondary_return, None);
        assert_eq!(
            result.rows[10].unavailable,
            Some(TrainPrefixOlsRowGap::Source(
                PairResidualGap::CurrentSecondary(ClosedJoinGap::MissingSourceValue)
            ))
        );
        assert_eq!(
            result.rows[11].unavailable,
            Some(TrainPrefixOlsRowGap::Source(
                PairResidualGap::PreviousSecondary(ClosedJoinGap::MissingSourceValue)
            ))
        );
        assert!(result.fitted.is_some());
    }

    #[test]
    fn insufficient_train_pairs_and_constant_predictor_are_typed_null() {
        let (primary, secondary) = synthetic_closes(40, 0.0001, 2.0);
        let insufficient = evaluate(&primary, &some(&secondary), 7_000).unwrap();
        assert_eq!(insufficient.train_valid_pairs, 27);
        assert_eq!(
            insufficient.fit_issue,
            Some(TrainPrefixOlsFitIssue::InsufficientTrainPairs)
        );
        assert_eq!(insufficient.fitted, None);
        assert_eq!(
            insufficient.rows[28].unavailable,
            Some(TrainPrefixOlsRowGap::FitUnavailable(
                TrainPrefixOlsFitIssue::InsufficientTrainPairs
            ))
        );
        assert_eq!(insufficient.holdout_stats.paired_returns, 0);

        let flat_predictor = vec![Some(200.0); 100];
        let (primary, _) = synthetic_closes(100, 0.0001, 0.5);
        let degenerate = evaluate(&primary, &flat_predictor, 7_000).unwrap();
        assert_eq!(degenerate.train_valid_pairs, 69);
        assert_eq!(
            degenerate.fit_issue,
            Some(TrainPrefixOlsFitIssue::DegenerateSecondaryVariance)
        );
        assert!(degenerate.rows[70].residual_return.is_none());

        let mut almost_constant = vec![200.0_f64];
        for t in 1..100 {
            let microscopic_return = ((t * 13 % 7) as f64 - 3.0) * 1e-14;
            almost_constant.push(almost_constant[t - 1] * (1.0 + microscopic_return));
        }
        let near_zero = evaluate(&primary, &some(&almost_constant), 7_000).unwrap();
        assert_eq!(
            near_zero.fit_issue,
            Some(TrainPrefixOlsFitIssue::DegenerateSecondaryVariance)
        );
    }

    #[test]
    fn fitted_beta_outside_contract_is_rejected_without_clipping() {
        let mut primary = vec![100.0_f64];
        let mut secondary = vec![200.0_f64];
        for t in 1..100 {
            let x = ((t * 37 % 23) as f64 - 11.0) * 1e-6;
            primary.push(primary[t - 1] * (1.0 + 1_200.0 * x));
            secondary.push(secondary[t - 1] * (1.0 + x));
        }
        assert_eq!(
            evaluate(&primary, &some(&secondary), 7_000).unwrap_err(),
            "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT"
        );
    }

    #[test]
    fn invalid_fraction_rejected_without_fitting_and_old_fixed_beta_still_works() {
        let (primary, secondary) = synthetic_closes(100, 0.0001, 1.4);
        assert_eq!(
            evaluate(&primary, &some(&secondary), 4_999).unwrap_err(),
            "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION"
        );
        let range = ClosedRange::strict(0, 100 * TF, TF).unwrap();
        let fixed = crate::joint_series::paired_return_residual(
            range,
            &primary,
            ClosedSeries {
                range,
                values: &some(&secondary),
            },
            1.4,
        )
        .unwrap();
        assert_eq!(fixed.rows.len(), 100);
        assert_eq!(fixed.stats.paired_returns, 99);
    }

    #[test]
    fn applicability_perfect_train_and_oos_against_frozen_training_mean() {
        let (primary, secondary) = synthetic_closes(100, 0.00015, 1.75);
        let result = evaluate_applicability(&primary, &some(&secondary), 7_000).unwrap();
        let evidence = result.applicability.unwrap();
        assert_eq!(evidence.holdout_scored_pairs, 30);
        assert_eq!(
            evidence.holdout_status,
            TrainPrefixOlsApplicabilityStatus::Available
        );
        let independent_train_mean = (1..70)
            .map(|t| primary[t] / primary[t - 1] - 1.0)
            .sum::<f64>()
            / 69.0;
        assert!(
            (evidence.train_mean_primary_return.unwrap() - independent_train_mean).abs() < 1e-14
        );
        assert!((evidence.train_r_squared.unwrap() - 1.0).abs() < 1e-9);
        assert!(evidence.holdout_baseline_rms.unwrap() > 1e-6);
        assert!(evidence.holdout_model_rms.unwrap() < 1e-11);
        assert!((evidence.holdout_r_squared_vs_train_mean.unwrap() - 1.0).abs() < 1e-8);
        assert_eq!(
            result.holdout_stats.rms_residual,
            evidence.holdout_model_rms
        );
    }

    #[test]
    fn applicability_is_causal_and_negative_oos_skill_is_not_clipped() {
        let mut primary = vec![100.0_f64];
        let mut secondary = vec![200.0_f64];
        for t in 1..100 {
            let x = ((t * 37 % 23) as f64 - 11.0) * 0.001;
            let y = if t < 70 { x } else { -x };
            primary.push(primary[t - 1] * (1.0 + y));
            secondary.push(secondary[t - 1] * (1.0 + x));
        }
        let evidence = evaluate_applicability(&primary, &some(&secondary), 7_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(
            evidence.holdout_status,
            TrainPrefixOlsApplicabilityStatus::Available
        );
        assert!(evidence.holdout_r_squared_vs_train_mean.unwrap() < -1.0);
        assert!(evidence.holdout_model_rms.unwrap() > evidence.holdout_baseline_rms.unwrap());

        // A suffix edit changes only OOS evaluation: fitted moments and the
        // frozen naive benchmark cannot depend on later closing prices.
        let mut changed = primary.clone();
        changed[95] *= 1.05;
        let future = evaluate_applicability(&changed, &some(&secondary), 7_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(evidence.train_r_squared, future.train_r_squared);
        assert_eq!(
            evidence.train_mean_primary_return,
            future.train_mean_primary_return
        );
        assert_ne!(
            evidence.holdout_r_squared_vs_train_mean,
            future.holdout_r_squared_vs_train_mean
        );
    }

    #[test]
    fn applicability_null_reasons_distinguish_no_fit_small_oos_and_constant_baseline() {
        let (primary, secondary) = synthetic_closes(50, 0.0001, 1.2);
        let small = evaluate_applicability(&primary, &some(&secondary), 9_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(small.holdout_scored_pairs, 5);
        assert_eq!(small.holdout_status.as_str(), "insufficient_holdout_pairs");
        assert!(small.holdout_r_squared_vs_train_mean.is_none());
        assert!(small.holdout_baseline_rms.is_some());
        assert!(small.holdout_model_rms.is_some());

        let (primary, _secondary) = synthetic_closes(100, 0.0001, 1.2);
        let no_fit = evaluate_applicability(&primary, &vec![Some(100.0); 100], 7_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(no_fit.holdout_status.as_str(), "model_unavailable");
        assert!(no_fit.train_r_squared.is_none());
        assert!(no_fit.train_mean_primary_return.is_none());
        assert!(no_fit.holdout_baseline_rms.is_none());
        assert!(no_fit.holdout_model_rms.is_none());
        assert!(no_fit.holdout_r_squared_vs_train_mean.is_none());

        let (_primary, secondary) = synthetic_closes(100, 0.0001, 1.2);
        let flat = vec![100.0; 100];
        let constant = evaluate_applicability(&flat, &some(&secondary), 7_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(constant.holdout_status.as_str(), "degenerate_baseline");
        assert!(constant.train_r_squared.is_none());
        assert_eq!(constant.holdout_baseline_rms, Some(0.0));
        assert_eq!(constant.holdout_model_rms, Some(0.0));
        assert!(constant.holdout_r_squared_vs_train_mean.is_none());

        let mut missing = some(&secondary);
        for entry in &mut missing[70..] {
            *entry = None;
        }
        let none_scored = evaluate_applicability(&primary, &missing, 7_000)
            .unwrap()
            .applicability
            .unwrap();
        assert_eq!(
            none_scored.holdout_status.as_str(),
            "insufficient_holdout_pairs"
        );
        assert_eq!(none_scored.holdout_scored_pairs, 0);
        assert!(none_scored.holdout_baseline_rms.is_none());
        assert!(none_scored.holdout_model_rms.is_none());
    }

    #[test]
    fn applicability_baseline_uses_only_matched_holdout_pairs_across_source_gaps() {
        let (primary, secondary) = synthetic_closes(100, 0.0001, 1.3);
        let mut secondary = some(&secondary);
        secondary[95] = None;
        let result = evaluate_applicability(&primary, &secondary, 7_000).unwrap();
        let diagnostics = result.applicability.unwrap();
        assert_eq!(diagnostics.holdout_scored_pairs, 28);
        assert_eq!(
            diagnostics.holdout_status.as_str(),
            "insufficient_holdout_pairs"
        );
        assert!(diagnostics.holdout_r_squared_vs_train_mean.is_none());
        assert!(result.rows[95].unavailable.is_some());
        assert!(result.rows[96].unavailable.is_some());
        let train_mean = diagnostics.train_mean_primary_return.unwrap();
        let oracle_mean_square = (70..100)
            .filter(|&t| t != 95 && t != 96)
            .map(|t| {
                let error = primary[t] / primary[t - 1] - 1.0 - train_mean;
                error * error
            })
            .sum::<f64>()
            / 28.0;
        assert!(
            (diagnostics.holdout_baseline_rms.unwrap() - oracle_mean_square.sqrt()).abs() < 1e-13
        );
    }
}
