//! Frozen train-prefix OLS with a strictly prior, closed-bar return predictor.
//! The value observed at bar t-1 is used to explain bar t. Exchange
//! publication time, trade execution and economic utility are unproven.
use super::{
    pair_contracts::*,
    pair_sources::{PinnedPortEvidence, VerifiedPinnedSpotPair},
    *,
};
use okx_strategy_core::{pair_lagged::LaggedReturnOls, pair_models::TrainPrefixOlsSegment};

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-lagged-return-ols-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-lagged-return-ols-export/v1";
pub(super) const CODE_VERSION: &str = "pair-lagged/1.one-prior-closed-return-ols";

pub(super) fn publish(
    store: &ResearchArtifactStore,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    sources: &VerifiedPinnedSpotPair,
    model: PairResidualModel,
    evaluated: LaggedReturnOls,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    let PairResidualModel::LaggedReturnOlsV1 { train_fraction_bps } = model else {
        return Err("PAIR_LAGGED_REQUEST_KIND_MISMATCH".into());
    };
    if evaluated.predictor_lag_bars != 1 {
        return Err("PAIR_LAGGED_RESULT_MANIFEST_INVALID".into());
    }
    let predictor_coverage = evaluated.predictor_coverage;
    let result = evaluated.result;
    if predictor_coverage.total_target_bars != result.rows.len()
        || predictor_coverage.warmup_bars != 2
        || predictor_coverage.matched_predictors
            + predictor_coverage.unavailable_predictors
            + predictor_coverage.warmup_bars
            != predictor_coverage.total_target_bars
    {
        return Err("PAIR_LAGGED_RESULT_MANIFEST_INVALID".into());
    }
    let holdout = result
        .rows
        .get(result.split_index..)
        .ok_or("PAIR_LAGGED_RESULT_MANIFEST_INVALID")?;
    if holdout.is_empty()
        || holdout
            .iter()
            .any(|row| row.segment != TrainPrefixOlsSegment::Holdout || row.source_index < 2)
        || result.coverage.decisions != result.rows.len()
    {
        return Err("PAIR_LAGGED_RESULT_MANIFEST_INVALID".into());
    }
    let applicability = result
        .applicability
        .ok_or("PAIR_LAGGED_RESULT_MANIFEST_INVALID")?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let sample_indices = if holdout.len() <= 50 {
        (0..holdout.len()).collect::<Vec<_>>()
    } else {
        (0..25).chain((holdout.len() - 25)..holdout.len()).collect()
    };
    let mut sample = Vec::with_capacity(sample_indices.len());
    for index in sample_indices {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let row = holdout[index];
        let predictor_closed_ms = row
            .closed_ms
            .checked_sub(primary.timeframe_ms)
            .ok_or("PAIR_LAGGED_RESULT_MANIFEST_INVALID")?;
        if predictor_closed_ms >= row.closed_ms {
            return Err("PAIR_LAGGED_RESULT_MANIFEST_INVALID".into());
        }
        sample.push(LaggedSample {
            source_index: row.source_index,
            segment: HoldoutSegment::Holdout,
            decision_closed_ms: row.closed_ms,
            predictor_closed_ms,
            primary_return: row.primary_return,
            lagged_secondary_return: row.secondary_return,
            residual_return: row.residual_return,
            unavailable_reason: row.unavailable.map(RowGap::try_from).transpose()?,
            secondary_source_gap: row
                .unavailable
                .and_then(|gap| gap.source_gap())
                .map(super::joint_contracts::JointGap::from),
        });
    }
    let page_id = store
        .publish_evidence(&sample)
        .map_err(|e| e.to_string())?
        .0;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let fitted_alpha = result.fitted.map(|fit| fit.alpha);
    let fitted_beta = result.fitted.map(|fit| fit.beta);
    let fit_issue = result.fit_issue.map(FitIssue::from);
    let summary = LaggedSummary {
        semantics: "one_prior_closed_bar_return_ols_oos_no_live_publication_proof_or_trades".into(),
        availability_basis: "closed_bar_order_assumption_not_venue_publication_time".into(),
        forecast_structure_causal: true,
        historical_publication_verified: false,
        live_forecast_verified: false,
        stationarity: "not_tested".into(),
        price_cointegration: "not_applicable_to_return_ols".into(),
        trading_profitability: "not_tested".into(),
        train_fraction_bps,
        predictor_lag_bars: 1,
        split_index: result.split_index,
        split_closed_ms: result.split_closed_ms,
        total_decisions: result.coverage.decisions,
        raw_source_exact_closed_observations: result.coverage.matched,
        predictor_coverage: LaggedPredictorCoverage {
            total_target_bars: predictor_coverage.total_target_bars,
            warmup_bars: predictor_coverage.warmup_bars,
            matched_predictors: predictor_coverage.matched_predictors,
            unavailable_predictors: predictor_coverage.unavailable_predictors,
            first_unavailable_target_ms: predictor_coverage.first_unavailable_target_ms,
        },
        train_valid_pairs: result.train_valid_pairs,
        holdout_decisions: holdout.len(),
        holdout_paired_returns: result.holdout_stats.paired_returns,
        holdout_unavailable_returns: result.holdout_stats.unavailable_returns,
        mean_residual: result.holdout_stats.mean_residual,
        rms_residual: result.holdout_stats.rms_residual,
        max_abs_residual: result.holdout_stats.max_abs_residual,
        fitted_alpha,
        fitted_beta,
        fit_issue,
        fit_status: FitStatus::from_issue(fit_issue),
        applicability: FoldApplicability {
            train_r_squared: applicability.train_r_squared,
            train_mean_primary_return: applicability.train_mean_primary_return,
            holdout_baseline_rms: applicability.holdout_baseline_rms,
            holdout_model_rms: applicability.holdout_model_rms,
            holdout_r_squared_vs_train_mean: applicability.holdout_r_squared_vs_train_mean,
            holdout_scored_pairs: applicability.holdout_scored_pairs,
            holdout_status: applicability.holdout_status.into(),
            stationarity: None,
            price_cointegration: None,
            trading_profitability: None,
        },
        primary_return_unit: "ratio".into(),
        lagged_secondary_return_unit: "ratio".into(),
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
    let root = LaggedRoot {
        kind: "pair_return_lagged_ols".into(),
        schema: RESULT_SCHEMA.into(),
        code_version: CODE_VERSION.into(),
        quality: "counterfactual_close_order_only_publication_time_unverified".into(),
        data_mode: "counterfactual".into(),
        join: "exact_closed".into(),
        model,
        summary,
        source_proof: "immutable_sha256_verified_not_publication_time".into(),
        publication_time_verified: false,
        semantic_reexecution_verified: false,
        primary: PinnedPortEvidence::new(primary, first)?,
        secondary: PinnedPortEvidence::new(secondary, second)?,
        row_pages: [ArtifactId::try_from(page_id).map_err(|error| error.to_string())?],
        sample_rows: sample.len(),
        total_rows: sample.len(),
        holdout_rows: holdout.len(),
        sample_scope: "holdout_head_25_tail_25_lagged_predictor".into(),
        side_effects: "none".into(),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    super::pair_lagged_result::validate(&root)?;
    Ok(store.publish_evidence(&root).map_err(|e| e.to_string())?.0)
}
