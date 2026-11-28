//! Immutable, descriptive expanding-window return OLS diagnostics.
//!
//! Source admission, CPU/resource lease and cancellation are inherited from
//! `pair_residual`; this layer only serializes typed Strategy Core evidence.
//! Contemporaneous return explanation is not a before-close forecast, price
//! cointegration proof, portfolio valuation or trade execution permission.
use super::{pair_sources::VerifiedPinnedSpotPair, *};
use okx_strategy_core::pair_walk_forward::ExpandingWalkForwardReturnOls;
use serde::Serialize;
use serde_json::Value;

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-return-walk-forward-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-return-walk-forward-export/v1";
pub(super) const CODE_VERSION: &str = "pair-walk-forward/1.expanding-return-ols";

// Preserve the original v1 JSON shape while making publication fields compiler
// checked. Convert these DTOs to serde_json::Value before hashing/publishing:
// the artifact store must continue receiving the same canonical JSON ordering
// as the previous json! representation, regardless of Rust field order.
#[derive(Serialize)]
struct FoldApplicability<'a> {
    train_r_squared: Option<f64>,
    train_mean_primary_return: Option<f64>,
    holdout_baseline_rms: Option<f64>,
    holdout_model_rms: Option<f64>,
    holdout_r_squared_vs_train_mean: Option<f64>,
    holdout_scored_pairs: usize,
    holdout_status: &'a str,
}

#[derive(Serialize)]
struct FoldEvidence<'a> {
    fold_index: u8,
    train_end_index: usize,
    holdout_start_index: usize,
    holdout_end_index: usize,
    train_valid_pairs: usize,
    holdout_paired_returns: usize,
    holdout_unavailable_returns: usize,
    mean_residual: Option<f64>,
    rms_residual: Option<f64>,
    max_abs_residual: Option<f64>,
    fitted_alpha: Option<f64>,
    fitted_beta: Option<f64>,
    fit_issue: Option<&'a str>,
    fit_status: &'a str,
    sample_rows: usize,
    applicability: FoldApplicability<'a>,
}

#[derive(Serialize)]
struct FoldSample<'a> {
    fold_index: u8,
    source_index: usize,
    segment: &'a str,
    decision_closed_ms: u64,
    primary_return: Option<f64>,
    secondary_return: Option<f64>,
    residual_return: Option<f64>,
    unavailable_reason: Option<&'a str>,
    secondary_source_gap: Option<&'a str>,
}

#[derive(Serialize)]
struct WalkForwardSummary<'a> {
    semantics: &'a str,
    quality: &'a str,
    availability_proven: bool,
    forecast_verified: bool,
    stationarity: &'a str,
    price_cointegration: &'a str,
    trading_profitability: &'a str,
    total_decisions: usize,
    total_bars: usize,
    exact_closed_observations: usize,
    missing_no_completed: usize,
    missing_no_exact: usize,
    missing_value: usize,
    stale: usize,
    first_unavailable_source_ms: Option<u64>,
    train_fraction_bps: u16,
    initial_split_index: usize,
    fold_count: u8,
    holdout_paired_returns: usize,
    holdout_unavailable_returns: usize,
    available_folds: usize,
    negative_skill_folds: usize,
    min_oos_r_squared: Option<f64>,
    max_oos_r_squared: Option<f64>,
    oos_r_squared_spread: Option<f64>,
    primary_return_unit: &'a str,
    secondary_return_unit: &'a str,
    residual_unit: &'a str,
    alpha_unit: &'a str,
    beta_unit: &'a str,
    strategy_signal: Option<()>,
    position_model: Option<()>,
    trade_count: Option<()>,
    portfolio_pnl: Option<()>,
}

#[derive(Serialize)]
struct PinnedPortEvidence<'a> {
    instrument: &'a str,
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
    dataset_artifact: &'a str,
    dataset_hash: &'a str,
    economic_basis: &'a Value,
}

#[derive(Serialize)]
struct WalkForwardRoot<'a> {
    kind: &'a str,
    schema: &'a str,
    code_version: &'a str,
    quality: &'a str,
    data_mode: &'a str,
    join: &'a str,
    model: PairResidualModel,
    summary: WalkForwardSummary<'a>,
    folds: Vec<FoldEvidence<'a>>,
    source_proof: &'a str,
    publication_time_verified: bool,
    semantic_reexecution_verified: bool,
    primary: PinnedPortEvidence<'a>,
    secondary: PinnedPortEvidence<'a>,
    row_pages: [&'a str; 1],
    total_rows: usize,
    sample_rows: usize,
    sample_scope: &'a str,
    side_effects: &'a str,
}

pub(super) fn publish(
    store: &ResearchArtifactStore,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    sources: &VerifiedPinnedSpotPair,
    model: PairResidualModel,
    evaluated: ExpandingWalkForwardReturnOls,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    let PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
        train_fraction_bps,
        folds,
    } = model
    else {
        return Err("PAIR_RESIDUAL_REQUEST_KIND_MISMATCH".into());
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    if evaluated.folds.len() != usize::from(folds) || evaluated.total_bars == 0 {
        return Err("PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID".into());
    }
    let mut sample = Vec::with_capacity(usize::from(folds) * 8);
    let mut fold_evidence = Vec::with_capacity(usize::from(folds));
    let mut holdout_paired_returns = 0usize;
    let mut holdout_unavailable_returns = 0usize;
    for fold in &evaluated.folds {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let scored = fold.applicability.holdout_scored_pairs;
        holdout_paired_returns = holdout_paired_returns
            .checked_add(scored)
            .ok_or("PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID")?;
        holdout_unavailable_returns = holdout_unavailable_returns
            .checked_add(fold.holdout_stats.unavailable_returns)
            .ok_or("PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID")?;
        let model_alpha = fold.fitted.map(|fit| fit.alpha);
        let model_beta = fold.fitted.map(|fit| fit.beta);
        let fit_issue = fold.fit_issue.map(|issue| issue.reason_code());
        fold_evidence.push(FoldEvidence {
            fold_index: fold.fold_index,
            train_end_index: fold.train_end_index,
            holdout_start_index: fold.holdout_start_index,
            holdout_end_index: fold.holdout_end_index,
            train_valid_pairs: fold.train_valid_pairs,
            holdout_paired_returns: fold.holdout_stats.paired_returns,
            holdout_unavailable_returns: fold.holdout_stats.unavailable_returns,
            mean_residual: fold.holdout_stats.mean_residual,
            rms_residual: fold.holdout_stats.rms_residual,
            max_abs_residual: fold.holdout_stats.max_abs_residual,
            fitted_alpha: model_alpha,
            fitted_beta: model_beta,
            fit_issue,
            fit_status: if fit_issue.is_some() {
                "unavailable"
            } else {
                "fitted"
            },
            sample_rows: fold.sample.len(),
            applicability: FoldApplicability {
                train_r_squared: fold.applicability.train_r_squared,
                train_mean_primary_return: fold.applicability.train_mean_primary_return,
                holdout_baseline_rms: fold.applicability.holdout_baseline_rms,
                holdout_model_rms: fold.applicability.holdout_model_rms,
                holdout_r_squared_vs_train_mean: fold.applicability.holdout_r_squared_vs_train_mean,
                holdout_scored_pairs: scored,
                holdout_status: fold.applicability.holdout_status.as_str(),
            },
        });
        for row in &fold.sample {
            sample.push(FoldSample {
                fold_index: fold.fold_index,
                source_index: row.source_index,
                segment: "holdout",
                decision_closed_ms: row.closed_ms,
                primary_return: row.primary_return,
                secondary_return: row.secondary_return,
                residual_return: row.residual_return,
                unavailable_reason: row.unavailable.map(|gap| gap.reason_code()),
                secondary_source_gap: row
                    .unavailable
                    .and_then(|gap| gap.source_gap())
                    .map(|gap| gap.reason_code()),
            });
        }
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let sample_value = serde_json::to_value(&sample)
        .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID")?;
    let sample_id = store
        .publish_evidence(&sample_value)
        .map_err(|error| error.to_string())?
        .0;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let quality = "counterfactual_exact_closed_pair_returns_publication_time_unverified";
    let spread = match (evaluated.min_oos_r_squared, evaluated.max_oos_r_squared) {
        (Some(minimum), Some(maximum)) if evaluated.available_folds >= 2 => Some(maximum - minimum),
        _ => None,
    };
    let summary = WalkForwardSummary {
        semantics: "contemporaneous_return_explanation_expanding_walk_forward_no_forecast_or_trades",
        quality,
        availability_proven: false,
        forecast_verified: false,
        stationarity: "not_tested",
        price_cointegration: "not_applicable_to_return_ols",
        trading_profitability: "not_tested",
        total_decisions: evaluated.coverage.decisions,
        total_bars: evaluated.total_bars,
        exact_closed_observations: evaluated.coverage.matched,
        missing_no_completed: evaluated.coverage.no_completed,
        missing_no_exact: evaluated.coverage.no_exact,
        missing_value: evaluated.coverage.missing_value,
        stale: evaluated.coverage.stale,
        first_unavailable_source_ms: evaluated.coverage.first_unavailable_ms,
        train_fraction_bps,
        initial_split_index: evaluated.initial_split_index,
        fold_count: folds,
        holdout_paired_returns,
        holdout_unavailable_returns,
        available_folds: evaluated.available_folds,
        negative_skill_folds: evaluated.negative_skill_folds,
        min_oos_r_squared: evaluated.min_oos_r_squared,
        max_oos_r_squared: evaluated.max_oos_r_squared,
        oos_r_squared_spread: spread,
        primary_return_unit: "ratio",
        secondary_return_unit: "ratio",
        residual_unit: "ratio",
        alpha_unit: "ratio",
        beta_unit: "coefficient",
        strategy_signal: None,
        position_model: None,
        trade_count: None,
        portfolio_pnl: None,
    };
    let first = &sources.primary;
    let second = &sources.secondary;
    let root = WalkForwardRoot {
        kind: "pair_return_walk_forward",
        schema: RESULT_SCHEMA,
        code_version: CODE_VERSION,
        quality,
        data_mode: "counterfactual",
        join: "exact_closed",
        model,
        summary,
        folds: fold_evidence,
        source_proof: "immutable_sha256_verified_not_publication_time",
        publication_time_verified: false,
        semantic_reexecution_verified: false,
        primary: PinnedPortEvidence {
            instrument: &primary.instrument,
            timeframe_ms: primary.timeframe_ms,
            start_ms: primary.start_ms,
            end_ms: primary.end_ms,
            dataset_artifact: &first.metadata.dataset_id,
            dataset_hash: &first.metadata.dataset_hash,
            economic_basis: &first.metadata.economic_basis,
        },
        secondary: PinnedPortEvidence {
            instrument: &secondary.instrument,
            timeframe_ms: secondary.timeframe_ms,
            start_ms: secondary.start_ms,
            end_ms: secondary.end_ms,
            dataset_artifact: &second.metadata.dataset_id,
            dataset_hash: &second.metadata.dataset_hash,
            economic_basis: &second.metadata.economic_basis,
        },
        row_pages: [&sample_id],
        total_rows: sample.len(),
        sample_rows: sample.len(),
        sample_scope: "per_fold_head4_tail4",
        side_effects: "none",
    };
    let root_value = serde_json::to_value(&root)
        .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID")?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(store
        .publish_evidence(&root_value)
        .map_err(|error| error.to_string())?
        .0)
}

#[cfg(test)]
mod dto_tests {
    use super::FoldSample;
    use serde_json::json;

    #[test]
    fn typed_sample_preserves_exact_v1_json_shape_and_canonical_bytes() {
        let sample = [FoldSample {
            fold_index: 1,
            source_index: 120,
            segment: "holdout",
            decision_closed_ms: 7_260_000,
            primary_return: Some(0.125),
            secondary_return: None,
            residual_return: None,
            unavailable_reason: Some("PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"),
            secondary_source_gap: Some("JOINT_NO_EXACT_CLOSE"),
        }];
        let typed = serde_json::to_value(&sample).expect("serializable typed sample");
        let previous = json!([{
            "fold_index": 1,
            "source_index": 120,
            "segment": "holdout",
            "decision_closed_ms": 7260000,
            "primary_return": 0.125,
            "secondary_return": null,
            "residual_return": null,
            "unavailable_reason": "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE",
            "secondary_source_gap": "JOINT_NO_EXACT_CLOSE",
        }]);
        assert_eq!(typed, previous);
        assert_eq!(
            serde_json::to_vec(&typed).expect("typed canonical JSON"),
            serde_json::to_vec(&previous).expect("v1 canonical JSON")
        );
    }
}
