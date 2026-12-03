//! Immutable, descriptive expanding-window return OLS diagnostics.
//!
//! Source admission, CPU/resource lease and cancellation are inherited from
//! `pair_residual`; this layer only serializes typed Strategy Core evidence.
//! Contemporaneous return explanation is not a before-close forecast, price
//! cointegration proof, portfolio valuation or trade execution permission.
use super::{
    pair_contracts::*,
    pair_sources::{PinnedPortEvidence, VerifiedPinnedSpotPair},
    *,
};
use okx_strategy_core::pair_walk_forward::ExpandingWalkForwardReturnOls;

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-return-walk-forward-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-return-walk-forward-export/v1";
pub(super) const CODE_VERSION: &str = "pair-walk-forward/1.expanding-return-ols";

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
        let fit_issue = fold.fit_issue.map(FitIssue::from);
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
            fit_status: FitStatus::from_issue(fit_issue),
            sample_rows: fold.sample.len(),
            applicability: FoldApplicability {
                train_r_squared: fold.applicability.train_r_squared,
                train_mean_primary_return: fold.applicability.train_mean_primary_return,
                holdout_baseline_rms: fold.applicability.holdout_baseline_rms,
                holdout_model_rms: fold.applicability.holdout_model_rms,
                holdout_r_squared_vs_train_mean: fold.applicability.holdout_r_squared_vs_train_mean,
                holdout_scored_pairs: scored,
                holdout_status: fold.applicability.holdout_status.into(),
                stationarity: None,
                price_cointegration: None,
                trading_profitability: None,
            },
        });
        for row in &fold.sample {
            sample.push(FoldSample {
                fold_index: fold.fold_index,
                source_index: row.source_index,
                segment: HoldoutSegment::Holdout,
                decision_closed_ms: row.closed_ms,
                primary_return: row.primary_return,
                secondary_return: row.secondary_return,
                residual_return: row.residual_return,
                unavailable_reason: row.unavailable.map(RowGap::try_from).transpose()?,
                secondary_source_gap: row
                    .unavailable
                    .and_then(|gap| gap.source_gap())
                    .map(super::joint_contracts::JointGap::from),
            });
        }
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let sample_id = store
        .publish_evidence(&sample)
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
        semantics:
            "contemporaneous_return_explanation_expanding_walk_forward_no_forecast_or_trades".into(),
        quality: quality.into(),
        availability_proven: false,
        forecast_verified: false,
        stationarity: "not_tested".into(),
        price_cointegration: "not_applicable_to_return_ols".into(),
        trading_profitability: "not_tested".into(),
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
        primary_return_unit: "ratio".into(),
        secondary_return_unit: "ratio".into(),
        residual_unit: "ratio".into(),
        alpha_unit: "ratio".into(),
        beta_unit: "coefficient".into(),
        strategy_signal: (),
        position_model: (),
        trade_count: (),
        portfolio_pnl: (),
    };
    let first = &sources.primary;
    let second = &sources.secondary;
    let root = WalkForwardRoot {
        kind: "pair_return_walk_forward".into(),
        schema: RESULT_SCHEMA.into(),
        code_version: CODE_VERSION.into(),
        quality: quality.into(),
        data_mode: "counterfactual".into(),
        join: "exact_closed".into(),
        model,
        summary,
        folds: fold_evidence,
        source_proof: "immutable_sha256_verified_not_publication_time".into(),
        publication_time_verified: false,
        semantic_reexecution_verified: false,
        primary: PinnedPortEvidence::new(primary, first)?,
        secondary: PinnedPortEvidence::new(secondary, second)?,
        row_pages: [ArtifactId::try_from(sample_id).map_err(|error| error.to_string())?],
        total_rows: sample.len(),
        sample_rows: sample.len(),
        sample_scope: "per_fold_head4_tail4".into(),
        side_effects: "none".into(),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    super::pair_walk_forward_result::validate(&root)?;
    Ok(store
        .publish_evidence(&root)
        .map_err(|error| error.to_string())?
        .0)
}

#[cfg(test)]
mod dto_tests {
    use super::{FoldSample, HoldoutSegment, RowGap};
    use crate::analytics::joint_contracts::JointGap;
    use serde_json::json;

    #[test]
    fn typed_sample_preserves_exact_v1_json_shape_and_canonical_bytes() {
        let sample = [FoldSample {
            fold_index: 1,
            source_index: 120,
            segment: HoldoutSegment::Holdout,
            decision_closed_ms: 7_260_000,
            primary_return: Some(0.125),
            secondary_return: None,
            residual_return: None,
            unavailable_reason: Some(RowGap::PreviousSourceUnavailable),
            secondary_source_gap: Some(JointGap::NoExactClose),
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
