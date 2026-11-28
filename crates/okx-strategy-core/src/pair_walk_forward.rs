//! Expanding-window, out-of-sample evidence for two SHA-pinned native SPOT
//! return series. Each fold fits exclusively on the preceding closed bars and
//! freezes coefficients before scoring its own non-overlapping holdout.
//!
//! The common Strategy Core evaluator owns every return, fit, residual and
//! baseline calculation. This module owns only deterministic fold boundaries
//! and bounded evidence. Earlier holdouts may become training observations
//! in a *later* fold, never within the same fold.

use crate::{
    joint_series::{ClosedJoinCoverage, ClosedSeries, PairResidualStats},
    pair_models::{
        MAX_TRAIN_FRACTION_BPS, MIN_TRAIN_FRACTION_BPS, MIN_TRAIN_RETURN_PAIRS,
        TrainPrefixOlsApplicability, TrainPrefixOlsFit, TrainPrefixOlsFitIssue, TrainPrefixOlsRow,
        TrainPrefixOlsSegment, paired_return_train_prefix_ols_at_split,
    },
    time_series::ClosedRange,
};

pub const MIN_WALK_FORWARD_FOLDS: u8 = 2;
pub const MAX_WALK_FORWARD_FOLDS: u8 = 4;
pub const MIN_WALK_FORWARD_HOLDOUT_BARS_PER_FOLD: usize = 30;
pub const MAX_FOLD_SAMPLE_ROWS: usize = 8;

/// One fold is an immutable training-prefix snapshot, followed by exactly one
/// holdout interval. The first holdout return may reference the final train
/// close as past context, but can never update the fit for that fold.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkForwardOlsFold {
    pub fold_index: u8,
    /// End-exclusive native index of the fitted prefix.
    pub train_end_index: usize,
    /// Start-inclusive native index of the scored holdout.
    pub holdout_start_index: usize,
    /// End-exclusive native index of the scored holdout.
    pub holdout_end_index: usize,
    pub train_valid_pairs: usize,
    pub fitted: Option<TrainPrefixOlsFit>,
    pub fit_issue: Option<TrainPrefixOlsFitIssue>,
    pub applicability: TrainPrefixOlsApplicability,
    pub holdout_stats: PairResidualStats,
    /// First four and last four actual holdout decisions, never training.
    pub sample: Vec<TrainPrefixOlsRow>,
}

/// Descriptive stability across chronological folds, not independent p-values
/// or proof of stationarity, price-level cointegration or trading PnL.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpandingWalkForwardReturnOls {
    pub initial_split_index: usize,
    pub total_bars: usize,
    pub coverage: ClosedJoinCoverage,
    pub folds: Vec<WalkForwardOlsFold>,
    /// Only folds with a fitted model, >=30 matched holdout pairs and a
    /// nondegenerate frozen train-mean baseline contribute to the range.
    pub available_folds: usize,
    pub negative_skill_folds: usize,
    pub min_oos_r_squared: Option<f64>,
    pub max_oos_r_squared: Option<f64>,
}

/// Partition the native grid *before* seeing missing values, in O(folds*N)
/// work with a hard bound of four folds. Truncating the primary series at each
/// fold's holdout end prevents later values from entering fitted or scored
/// moments. Source admission can still validate the full secondary dataset;
/// validity checks on future bytes are not model features or training data.
pub fn paired_return_walk_forward_ols(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    train_fraction_bps: u16,
    folds: u8,
) -> Result<ExpandingWalkForwardReturnOls, &'static str> {
    if !(MIN_TRAIN_FRACTION_BPS..=MAX_TRAIN_FRACTION_BPS).contains(&train_fraction_bps) {
        return Err("PAIR_RESIDUAL_TRAIN_INVALID_FRACTION");
    }
    if !(MIN_WALK_FORWARD_FOLDS..=MAX_WALK_FORWARD_FOLDS).contains(&folds) {
        return Err("PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS");
    }
    let total_bars = primary_closes.len();
    // Truncating the primary grid per fold must never hide a mismatch in the
    // caller's *original* pinned grid or its declared source length.
    let original_grid = ClosedRange::strict(primary.start_ms, primary.end_ms, primary.timeframe_ms)
        .map_err(|_| "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
    if original_grid != primary {
        return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID");
    }
    if primary.expected_bars != total_bars as u64 {
        return Err("PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH");
    }
    let split_index = total_bars
        .checked_mul(train_fraction_bps as usize)
        .map(|value| value / 10_000)
        .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
    let remaining = total_bars
        .checked_sub(split_index)
        .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
    if split_index <= MIN_TRAIN_RETURN_PAIRS
        || remaining < usize::from(folds) * MIN_WALK_FORWARD_HOLDOUT_BARS_PER_FOLD
    {
        return Err("PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID");
    }

    let mut summaries = Vec::with_capacity(folds as usize);
    let mut coverage = None;
    let mut available_folds = 0usize;
    let mut negative_skill_folds = 0usize;
    let mut min_oos_r_squared: Option<f64> = None;
    let mut max_oos_r_squared: Option<f64> = None;

    for fold_index in 0..folds {
        let boundary = |ordinal: usize| {
            remaining
                .checked_mul(ordinal)
                .map(|value| value / usize::from(folds))
                .and_then(|offset| split_index.checked_add(offset))
                .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")
        };
        let start = boundary(usize::from(fold_index))?;
        let end = boundary(usize::from(fold_index) + 1)?;
        if end <= start || end > total_bars {
            return Err("PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID");
        }
        let end_ms = (end as u64)
            .checked_mul(primary.timeframe_ms)
            .and_then(|span| primary.start_ms.checked_add(span))
            .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
        let truncated_range = ClosedRange::strict(primary.start_ms, end_ms, primary.timeframe_ms)
            .map_err(|_| "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
        let evaluated = paired_return_train_prefix_ols_at_split(
            truncated_range,
            &primary_closes[..end],
            secondary,
            start,
        )?;
        if fold_index + 1 == folds {
            coverage = Some(evaluated.coverage);
        }
        let holdout = evaluated
            .rows
            .get(start..end)
            .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
        if holdout
            .iter()
            .any(|row| row.segment != TrainPrefixOlsSegment::Holdout)
        {
            return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID");
        }
        let mut sample = Vec::with_capacity(MAX_FOLD_SAMPLE_ROWS);
        sample.extend(holdout.iter().take(4).copied());
        sample.extend(holdout.iter().skip(holdout.len() - 4).copied());
        let applicability = evaluated
            .applicability
            .ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        if let Some(skill) = applicability.holdout_r_squared_vs_train_mean {
            available_folds += 1;
            if skill < 0.0 {
                negative_skill_folds += 1;
            }
            min_oos_r_squared = Some(min_oos_r_squared.map_or(skill, |value| value.min(skill)));
            max_oos_r_squared = Some(max_oos_r_squared.map_or(skill, |value| value.max(skill)));
        }
        summaries.push(WalkForwardOlsFold {
            fold_index,
            train_end_index: start,
            holdout_start_index: start,
            holdout_end_index: end,
            train_valid_pairs: evaluated.train_valid_pairs,
            fitted: evaluated.fitted,
            fit_issue: evaluated.fit_issue,
            applicability,
            holdout_stats: evaluated.holdout_stats,
            sample,
        });
    }
    Ok(ExpandingWalkForwardReturnOls {
        initial_split_index: split_index,
        total_bars,
        coverage: coverage.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?,
        folds: summaries,
        available_folds,
        negative_skill_folds,
        min_oos_r_squared,
        max_oos_r_squared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair_models::TrainPrefixOlsApplicabilityStatus;

    const TF: u64 = 60_000;

    fn synthetic_closes(size: usize, regime_break: Option<usize>) -> (Vec<f64>, Vec<f64>) {
        let mut primary = vec![100.0];
        let mut secondary = vec![200.0];
        for index in 1..size {
            let x = ((index * 37 % 23) as f64 - 11.0) * 0.0001;
            let slope = if regime_break.is_some_and(|start| index >= start) {
                -1.75
            } else {
                1.75
            };
            primary.push(primary[index - 1] * (1.0 + 0.0002 + slope * x));
            secondary.push(secondary[index - 1] * (1.0 + x));
        }
        (primary, secondary)
    }

    fn evaluate(
        primary: &[f64],
        secondary: &[Option<f64>],
        train_fraction_bps: u16,
        folds: u8,
    ) -> Result<ExpandingWalkForwardReturnOls, &'static str> {
        let range = ClosedRange::strict(0, primary.len() as u64 * TF, TF).unwrap();
        paired_return_walk_forward_ols(
            range,
            primary,
            ClosedSeries {
                range,
                values: secondary,
            },
            train_fraction_bps,
            folds,
        )
    }

    fn some(values: &[f64]) -> Vec<Option<f64>> {
        values.iter().copied().map(Some).collect()
    }

    fn close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual={actual}, expected={expected}, tolerance={tolerance}"
        );
    }

    #[test]
    fn folds_cover_only_future_holdout_with_exact_bounded_samples() {
        let (primary, secondary) = synthetic_closes(401, None);
        let result = evaluate(&primary, &some(&secondary), 7_000, 3).unwrap();
        assert_eq!(result.initial_split_index, 280);
        assert_eq!(result.total_bars, 401);
        assert_eq!(result.coverage.decisions, 401);
        assert_eq!(result.available_folds, 3);
        assert_eq!(result.negative_skill_folds, 0);
        assert_eq!(result.folds.len(), 3);
        for (ordinal, fold) in result.folds.iter().enumerate() {
            let expected_start = 280 + 121 * ordinal / 3;
            let expected_end = 280 + 121 * (ordinal + 1) / 3;
            assert_eq!(usize::from(fold.fold_index), ordinal);
            assert_eq!(fold.train_end_index, expected_start);
            assert_eq!(fold.holdout_start_index, expected_start);
            assert_eq!(fold.holdout_end_index, expected_end);
            assert_eq!(
                fold.holdout_stats.paired_returns,
                expected_end - expected_start
            );
            assert_eq!(fold.holdout_stats.unavailable_returns, 0);
            assert_eq!(fold.train_valid_pairs, expected_start - 1);
            assert_eq!(
                fold.applicability.holdout_scored_pairs,
                expected_end - expected_start
            );
            assert_eq!(
                fold.applicability.holdout_status,
                TrainPrefixOlsApplicabilityStatus::Available
            );
            assert_eq!(fold.sample.len(), MAX_FOLD_SAMPLE_ROWS);
            let expected_indices = (expected_start..expected_start + 4)
                .chain(expected_end - 4..expected_end)
                .collect::<Vec<_>>();
            for (row, index) in fold.sample.iter().zip(expected_indices) {
                assert_eq!(row.source_index, index);
                assert_eq!(row.closed_ms, (index as u64 + 1) * TF);
                assert_eq!(row.segment, TrainPrefixOlsSegment::Holdout);
                assert!(row.unavailable.is_none());
                close(row.residual_return.unwrap(), 0.0, 1e-11);
            }
            close(fold.fitted.unwrap().alpha, 0.0002, 1e-12);
            close(fold.fitted.unwrap().beta, 1.75, 1e-10);
            close(fold.applicability.train_r_squared.unwrap(), 1.0, 1e-9);
            close(
                fold.applicability.holdout_r_squared_vs_train_mean.unwrap(),
                1.0,
                1e-8,
            );
        }
    }

    #[test]
    fn independent_oracle_uses_frozen_train_mean_on_each_holdout() {
        let (primary, secondary) = synthetic_closes(420, Some(330));
        let result = evaluate(&primary, &some(&secondary), 7_000, 3).unwrap();
        assert_eq!(result.initial_split_index, 294);
        assert_eq!(result.available_folds, 3);
        assert!(result.negative_skill_folds >= 1);
        for fold in &result.folds {
            let fitted = fold.fitted.unwrap();
            let benchmark = fold.applicability.train_mean_primary_return.unwrap();
            let (mut model_sse, mut benchmark_sse) = (0.0, 0.0);
            for index in fold.holdout_start_index..fold.holdout_end_index {
                let x = secondary[index] / secondary[index - 1] - 1.0;
                let y = primary[index] / primary[index - 1] - 1.0;
                model_sse += (y - (fitted.alpha + fitted.beta * x)).powi(2);
                benchmark_sse += (y - benchmark).powi(2);
            }
            let count = (fold.holdout_end_index - fold.holdout_start_index) as f64;
            close(
                fold.applicability.holdout_model_rms.unwrap(),
                (model_sse / count).sqrt(),
                1e-12,
            );
            close(
                fold.applicability.holdout_baseline_rms.unwrap(),
                (benchmark_sse / count).sqrt(),
                1e-12,
            );
            close(
                fold.applicability.holdout_r_squared_vs_train_mean.unwrap(),
                1.0 - model_sse / benchmark_sse,
                1e-8,
            );
        }
        assert!(result.min_oos_r_squared.unwrap() < 0.0);
        assert!(result.max_oos_r_squared.unwrap() > 0.0);
    }

    #[test]
    fn later_fold_may_retrain_on_prior_holdout_but_not_its_own_future() {
        let (primary, secondary) = synthetic_closes(400, None);
        let baseline = evaluate(&primary, &some(&secondary), 7_000, 3).unwrap();
        let mut edited = primary.clone();
        edited[335] *= 1.05; // second holdout, after its train end = 320
        let changed = evaluate(&edited, &some(&secondary), 7_000, 3).unwrap();
        assert_eq!(baseline.folds[0].fitted, changed.folds[0].fitted);
        assert_eq!(baseline.folds[1].fitted, changed.folds[1].fitted);
        assert_eq!(
            baseline.folds[1].applicability.train_mean_primary_return,
            changed.folds[1].applicability.train_mean_primary_return
        );
        assert_ne!(
            baseline.folds[1].applicability.holdout_model_rms,
            changed.folds[1].applicability.holdout_model_rms
        );
        assert_ne!(
            baseline.folds[2].fitted, changed.folds[2].fitted,
            "the second holdout has become historical training for fold three"
        );

        let mut last_only = primary.clone();
        last_only[390] *= 1.05;
        let changed_last = evaluate(&last_only, &some(&secondary), 7_000, 3).unwrap();
        assert_eq!(
            baseline
                .folds
                .iter()
                .map(|fold| fold.fitted)
                .collect::<Vec<_>>(),
            changed_last
                .folds
                .iter()
                .map(|fold| fold.fitted)
                .collect::<Vec<_>>(),
            "no fit may depend on the last fold's holdout suffix"
        );
    }

    #[test]
    fn source_gap_preserves_native_boundaries_and_nullable_skill() {
        let (primary, secondary) = synthetic_closes(400, None);
        let mut secondary = some(&secondary);
        // First holdout has 40 native rows (280..320). Removing twelve
        // consecutive secondary closes invalidates at least 13 returns.
        for value in &mut secondary[300..312] {
            *value = None;
        }
        let result = evaluate(&primary, &secondary, 7_000, 3).unwrap();
        let first = &result.folds[0];
        assert_eq!(first.holdout_start_index, 280);
        assert_eq!(first.holdout_end_index, 320);
        assert!(first.holdout_stats.paired_returns < 30);
        assert_eq!(
            first.applicability.holdout_status,
            TrainPrefixOlsApplicabilityStatus::InsufficientHoldoutPairs
        );
        assert!(
            first
                .applicability
                .holdout_r_squared_vs_train_mean
                .is_none()
        );
        assert_eq!(
            result.folds[1].holdout_start_index, 320,
            "missing prices must not shift future folds"
        );
        assert!(
            result.folds[1].train_valid_pairs < 319,
            "later training must account for the missing earlier holdout returns"
        );
    }

    #[test]
    fn invalid_folds_and_impossible_grids_fail_without_fitting() {
        let (primary, secondary) = synthetic_closes(100, None);
        assert_eq!(
            evaluate(&primary, &some(&secondary), 7_000, 1).unwrap_err(),
            "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS"
        );
        assert_eq!(
            evaluate(&primary, &some(&secondary), 7_000, 5).unwrap_err(),
            "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS"
        );
        assert_eq!(
            evaluate(&primary, &some(&secondary), 7_000, 3).unwrap_err(),
            "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID"
        );
        assert_eq!(
            evaluate(&primary, &some(&secondary), 4_999, 2).unwrap_err(),
            "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION"
        );
        let range = ClosedRange::strict(0, 100 * TF, TF).unwrap();
        assert_eq!(
            paired_return_walk_forward_ols(
                range,
                &primary[..99],
                ClosedSeries {
                    range,
                    values: &some(&secondary)
                },
                7_000,
                2,
            )
            .unwrap_err(),
            "PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH",
            "per-fold truncation must not silently shrink the original pinned grid",
        );
        let (primary, _secondary) = synthetic_closes(400, None);
        let flat = vec![Some(200.0); 400];
        let unavailable = evaluate(&primary, &flat, 7_000, 3).unwrap();
        assert_eq!(unavailable.available_folds, 0);
        assert_eq!(unavailable.negative_skill_folds, 0);
        assert!(unavailable.min_oos_r_squared.is_none());
        assert!(unavailable.max_oos_r_squared.is_none());
        for fold in unavailable.folds {
            assert_eq!(
                fold.applicability.holdout_status,
                TrainPrefixOlsApplicabilityStatus::ModelUnavailable
            );
            assert!(fold.fitted.is_none());
        }
        let (_primary, secondary) = synthetic_closes(400, None);
        let constant_target = evaluate(&vec![100.0; 400], &some(&secondary), 7_000, 3).unwrap();
        assert_eq!(constant_target.available_folds, 0);
        for fold in constant_target.folds {
            assert!(fold.fitted.is_some());
            assert_eq!(
                fold.applicability.holdout_status,
                TrainPrefixOlsApplicabilityStatus::DegenerateBaseline
            );
            assert!(fold.applicability.holdout_r_squared_vs_train_mean.is_none());
        }
    }
}
