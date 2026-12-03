//! Strict, bounded readback of immutable expanding return-OLS evidence.
//! Shape, arithmetic and sampled identity are checked, not full replay.
use super::{
    pair_contracts::*,
    pair_walk_forward::{CODE_VERSION, EXPORT_SCHEMA, RESULT_SCHEMA},
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
use okx_strategy_core::pair_models::MIN_HOLDOUT_APPLICABILITY_PAIRS;
use serde_json::{Value, json};

const INVALID: &str = "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID";
const BAD_SAMPLE: &str = "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID";

fn finite(value: Option<f64>) -> bool {
    value.is_none_or(f64::is_finite)
}

fn nonnegative(value: Option<f64>) -> bool {
    value.is_none_or(|n| n.is_finite() && n >= 0.0)
}

fn checked_applicability(fold: &FoldEvidence, fit_available: bool) -> bool {
    let a = &fold.applicability;
    let scored = a.holdout_scored_pairs;
    if ![
        a.train_r_squared,
        a.train_mean_primary_return,
        a.holdout_r_squared_vs_train_mean,
    ]
    .into_iter()
    .all(finite)
        || ![a.holdout_baseline_rms, a.holdout_model_rms]
            .into_iter()
            .all(nonnegative)
        || fold.holdout_paired_returns != scored
        || fold.rms_residual != a.holdout_model_rms
        || fit_available != a.train_mean_primary_return.is_some()
        || (!fit_available && a.train_r_squared.is_some())
        || a.train_r_squared
            .is_some_and(|n| !(0.0..=1.0 + 1e-9).contains(&n))
        || (scored == 0 && (a.holdout_baseline_rms.is_some() || a.holdout_model_rms.is_some()))
        || (scored > 0 && (a.holdout_baseline_rms.is_none() || a.holdout_model_rms.is_none()))
    {
        return false;
    }
    match a.holdout_status {
        HoldoutStatus::Available => {
            let baseline = a.holdout_baseline_rms.unwrap_or(0.0);
            let model = a.holdout_model_rms.unwrap_or(0.0);
            let expected = 1.0 - (model / baseline).powi(2);
            fit_available
                && scored >= MIN_HOLDOUT_APPLICABILITY_PAIRS
                && baseline > 1e-12
                && a.holdout_r_squared_vs_train_mean.is_some_and(|actual| {
                    actual.is_finite()
                        && actual <= 1.0 + 1e-9
                        && expected.is_finite()
                        && (actual - expected).abs() <= 1e-8 * (1.0 + expected.abs())
                })
        }
        HoldoutStatus::InsufficientHoldoutPairs => {
            fit_available
                && scored < MIN_HOLDOUT_APPLICABILITY_PAIRS
                && a.holdout_r_squared_vs_train_mean.is_none()
        }
        HoldoutStatus::DegenerateBaseline => {
            fit_available
                && scored >= MIN_HOLDOUT_APPLICABILITY_PAIRS
                && a.holdout_baseline_rms.is_some_and(|n| n <= 1e-12)
                && a.holdout_r_squared_vs_train_mean.is_none()
        }
        HoldoutStatus::ModelUnavailable => {
            !fit_available && scored == 0 && a.holdout_r_squared_vs_train_mean.is_none()
        }
    }
}

pub(super) fn validate(root: &WalkForwardRoot) -> Result<(), String> {
    let PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
        train_fraction_bps,
        folds,
    } = root.model
    else {
        return Err(INVALID.into());
    };
    root.model.validate().map_err(|_| INVALID)?;
    let summary = &root.summary;
    if root.kind != "pair_return_walk_forward"
        || root.schema != RESULT_SCHEMA
        || root.code_version != CODE_VERSION
        || root.quality != "counterfactual_exact_closed_pair_returns_publication_time_unverified"
        || root.data_mode != "counterfactual"
        || root.join != "exact_closed"
        || root.source_proof != "immutable_sha256_verified_not_publication_time"
        || root.publication_time_verified
        || root.semantic_reexecution_verified
        || root.side_effects != "none"
        || root.sample_scope != "per_fold_head4_tail4"
        || summary.semantics
            != "contemporaneous_return_explanation_expanding_walk_forward_no_forecast_or_trades"
        || summary.availability_proven
        || summary.forecast_verified
        || summary.stationarity != "not_tested"
        || summary.price_cointegration != "not_applicable_to_return_ols"
        || summary.trading_profitability != "not_tested"
        || summary.train_fraction_bps != train_fraction_bps
        || summary.fold_count != folds
        || summary.quality != root.quality
        || summary.primary_return_unit != "ratio"
        || summary.secondary_return_unit != "ratio"
        || summary.residual_unit != "ratio"
        || summary.alpha_unit != "ratio"
        || summary.beta_unit != "coefficient"
    {
        return Err(INVALID.into());
    }
    let first = &root.primary;
    let timeframe = first.timeframe_ms;
    if timeframe == 0 || root.secondary.timeframe_ms != timeframe {
        return Err(INVALID.into());
    }
    let total = first
        .end_ms
        .checked_sub(first.start_ms)
        .filter(|n| *n > 0 && *n % timeframe == 0)
        .ok_or(INVALID)?
        / timeframe;
    let total = usize::try_from(total).map_err(|_| INVALID)?;
    if summary.total_decisions != total
        || summary.total_bars != total
        || [
            summary.exact_closed_observations,
            summary.missing_no_completed,
            summary.missing_no_exact,
            summary.missing_value,
            summary.stale,
        ]
        .into_iter()
        .try_fold(0usize, usize::checked_add)
            != Some(total)
        || summary.first_unavailable_source_ms.is_none()
            != (summary.exact_closed_observations == total)
    {
        return Err(INVALID.into());
    }
    let folds = usize::from(folds);
    let split = total
        .checked_mul(usize::from(train_fraction_bps))
        .map(|n| n / 10_000)
        .ok_or(INVALID)?;
    let remaining = total.checked_sub(split).ok_or(INVALID)?;
    let minimum = PairResidualModel::MIN_TRAIN_PAIRS as usize;
    if split <= minimum
        || remaining < PairResidualModel::MIN_WALK_FORWARD_HOLDOUT_BARS as usize * folds
        || summary.initial_split_index != split
        || root.folds.len() != folds
    {
        return Err(INVALID.into());
    }
    let mut available = 0usize;
    let mut negative = 0usize;
    let mut min_skill: Option<f64> = None;
    let mut max_skill: Option<f64> = None;
    let mut scored_sum = 0usize;
    let mut unavailable_sum = 0usize;
    let mut previous_train_valid_pairs = 0usize;
    for (index, fold) in root.folds.iter().enumerate() {
        let start = split + remaining.checked_mul(index).ok_or(INVALID)? / folds;
        let end = split + remaining.checked_mul(index + 1).ok_or(INVALID)? / folds;
        let paired = fold.holdout_paired_returns;
        let missing = fold.holdout_unavailable_returns;
        let train_valid_pairs = fold.train_valid_pairs;
        let stats = [fold.mean_residual, fold.rms_residual, fold.max_abs_residual];
        let fit_available = fold.fit_issue.is_none();
        if usize::from(fold.fold_index) != index
            || fold.train_end_index != start
            || fold.holdout_start_index != start
            || fold.holdout_end_index != end
            || train_valid_pairs >= start
            || train_valid_pairs < previous_train_valid_pairs
            || paired.checked_add(missing) != Some(end - start)
            || fold.sample_rows != 8
            || !stats.into_iter().all(finite)
            || !nonnegative(fold.rms_residual)
            || !nonnegative(fold.max_abs_residual)
            || fold.fit_status != FitStatus::from_issue(fold.fit_issue)
            || (fit_available
                && (fold.fitted_alpha.is_none_or(|n| !n.is_finite())
                    || fold.fitted_beta.is_none_or(|n| {
                        !n.is_finite() || n.abs() > PairResidualModel::MAX_ABS_BETA
                    })
                    || train_valid_pairs < minimum))
            || (!fit_available
                && (fold.fitted_alpha.is_some() || fold.fitted_beta.is_some() || paired != 0))
            || (fold.fit_issue == Some(FitIssue::InsufficientTrainPairs)
                && train_valid_pairs >= minimum)
            || (fold.fit_issue == Some(FitIssue::DegenerateSecondaryVariance)
                && train_valid_pairs < minimum)
            || (paired == 0 && stats.into_iter().any(|n| n.is_some()))
            || (paired > 0 && stats.into_iter().any(|n| n.is_none()))
            || !checked_applicability(fold, fit_available)
        {
            return Err(INVALID.into());
        }
        previous_train_valid_pairs = train_valid_pairs;
        scored_sum = scored_sum.checked_add(paired).ok_or(INVALID)?;
        unavailable_sum = unavailable_sum.checked_add(missing).ok_or(INVALID)?;
        if let Some(score) = fold.applicability.holdout_r_squared_vs_train_mean {
            available += 1;
            negative += usize::from(score < 0.0);
            min_skill = Some(min_skill.map_or(score, |previous| previous.min(score)));
            max_skill = Some(max_skill.map_or(score, |previous| previous.max(score)));
        }
    }
    let expected_spread = match (min_skill, max_skill) {
        (Some(minimum), Some(maximum)) if available >= 2 => Some(maximum - minimum),
        _ => None,
    };
    if summary.holdout_paired_returns != scored_sum
        || summary.holdout_unavailable_returns != unavailable_sum
        || scored_sum.checked_add(unavailable_sum) != Some(remaining)
        || summary.available_folds != available
        || summary.negative_skill_folds != negative
        || summary.min_oos_r_squared != min_skill
        || summary.max_oos_r_squared != max_skill
        || !finite(expected_spread)
        || summary.oos_r_squared_spread != expected_spread
    {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn checked_sample(
    store: &ResearchArtifactStore,
    root: &WalkForwardRoot,
) -> Result<Vec<FoldSample>, String> {
    let count = root.sample_rows;
    if root.folds.len().checked_mul(8) != Some(count) || root.total_rows != count {
        return Err(BAD_SAMPLE.into());
    }
    let rows: Vec<FoldSample> =
        read_bounded_evidence(store, &root.row_pages[0]).map_err(|_| BAD_SAMPLE)?;
    if rows.len() != count {
        return Err(BAD_SAMPLE.into());
    }
    let first_ms = root.primary.start_ms;
    let timeframe = root.primary.timeframe_ms;
    for (index, row) in rows.iter().enumerate() {
        let fold_index = index / 8;
        let local_index = index % 8;
        let fold = &root.folds[fold_index];
        let expected_source = if local_index < 4 {
            fold.holdout_start_index.checked_add(local_index)
        } else {
            fold.holdout_end_index.checked_sub(8 - local_index)
        }
        .ok_or(BAD_SAMPLE)?;
        let expected_close = (expected_source as u64)
            .checked_add(1)
            .and_then(|n| n.checked_mul(timeframe))
            .and_then(|n| n.checked_add(first_ms))
            .ok_or(BAD_SAMPLE)?;
        let source_missing = matches!(
            row.unavailable_reason,
            Some(RowGap::PreviousSourceUnavailable | RowGap::CurrentSourceUnavailable)
        );
        if usize::from(row.fold_index) != fold_index
            || row.source_index != expected_source
            || row.decision_closed_ms != expected_close
            || ![
                row.primary_return,
                row.secondary_return,
                row.residual_return,
            ]
            .into_iter()
            .all(finite)
            || row
                .unavailable_reason
                .and_then(RowGap::fit_issue)
                .is_some_and(|issue| Some(issue) != fold.fit_issue)
            || source_missing != row.secondary_source_gap.is_some()
            || row.residual_return.is_none() == row.unavailable_reason.is_none()
            || (row.residual_return.is_some()
                && (row.primary_return.is_none()
                    || row.secondary_return.is_none()
                    || row.secondary_source_gap.is_some()))
        {
            return Err(BAD_SAMPLE.into());
        }
        if let Some(actual) = row.residual_return {
            let y = row.primary_return.ok_or(BAD_SAMPLE)?;
            let x = row.secondary_return.ok_or(BAD_SAMPLE)?;
            let alpha = fold.fitted_alpha.ok_or(BAD_SAMPLE)?;
            let beta = fold.fitted_beta.ok_or(BAD_SAMPLE)?;
            let expected = y - alpha - beta * x;
            if !expected.is_finite() || (actual - expected).abs() > 1e-9 * (1.0 + expected.abs()) {
                return Err(BAD_SAMPLE.into());
            }
        }
    }
    Ok(rows)
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &WalkForwardRoot,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    validate(root)?;
    match view {
        ResearchResultView::Summary => {
            let rows = checked_sample(store, root)?;
            Ok(json!({
                "view":"summary",
                "schema":root.schema,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root.summary,
                "model":root.model,
                "folds":root.folds,
                "join":"exact_closed",
                "primary":root.primary,
                "secondary":root.secondary,
                "quality":root.quality,
                "rows":rows,
                "sample_scope":"per_fold_head4_tail4",
                "total_rows":root.sample_rows,
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let first = result_integrity::checked_typed_port(store, &root.primary)?;
            let second = result_integrity::checked_typed_port(store, &root.secondary)?;
            let rows = checked_sample(store, root)?;
            Ok(json!({
                "view":"export",
                "schema":EXPORT_SCHEMA,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "integrity":{
                    "quality":"immutable_sources_verified_publication_unverified",
                    "source_artifacts":[first,second],
                    "sample_rows_checksum_verified":true,
                    "sample_rows":rows.len(),
                    "semantic_reexecution_verified":false,
                    "historical_publication_verified":false,
                    "semantics":"contemporaneous_return_explanation_no_trades_or_portfolio",
                },
                "summary":root.summary,
                "folds":root.folds,
                "model":root.model,
                "join":"exact_closed",
                "side_effects":"none",
            }))
        }
        _ => Err("PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
