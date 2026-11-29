//! Frozen train-prefix OLS with a strictly prior, closed-bar return predictor.
//! The value observed at bar t-1 is used to explain bar t. Exchange
//! publication time, trade execution and economic utility are unproven.
use super::{pair_sources::VerifiedPinnedSpotPair, *};
use okx_strategy_core::{pair_lagged::LaggedReturnOls, pair_models::TrainPrefixOlsSegment};
use serde::Serialize;
use serde_json::Value;

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-lagged-return-ols-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-lagged-return-ols-export/v1";
pub(super) const CODE_VERSION: &str = "pair-lagged/1.one-prior-closed-return-ols";

#[derive(Serialize)]
struct LaggedSample<'a> {
    source_index: usize,
    segment: &'a str,
    decision_closed_ms: u64,
    predictor_closed_ms: u64,
    primary_return: Option<f64>,
    lagged_secondary_return: Option<f64>,
    residual_return: Option<f64>,
    unavailable_reason: Option<&'a str>,
    secondary_source_gap: Option<&'a str>,
}

#[derive(Serialize)]
struct LaggedPredictorCoverage {
    total_target_bars: usize,
    warmup_bars: usize,
    matched_predictors: usize,
    unavailable_predictors: usize,
    first_unavailable_target_ms: Option<u64>,
}

#[derive(Serialize)]
struct LaggedApplicability<'a> {
    train_r_squared: Option<f64>,
    train_mean_primary_return: Option<f64>,
    holdout_baseline_rms: Option<f64>,
    holdout_model_rms: Option<f64>,
    holdout_r_squared_vs_train_mean: Option<f64>,
    holdout_scored_pairs: usize,
    holdout_status: &'a str,
}

#[derive(Serialize)]
struct LaggedSummary<'a> {
    semantics: &'a str,
    availability_basis: &'a str,
    forecast_structure_causal: bool,
    historical_publication_verified: bool,
    live_forecast_verified: bool,
    stationarity: &'a str,
    price_cointegration: &'a str,
    trading_profitability: &'a str,
    train_fraction_bps: u16,
    predictor_lag_bars: u8,
    split_index: usize,
    split_closed_ms: u64,
    total_decisions: usize,
    raw_source_exact_closed_observations: usize,
    predictor_coverage: LaggedPredictorCoverage,
    train_valid_pairs: usize,
    holdout_decisions: usize,
    holdout_paired_returns: usize,
    holdout_unavailable_returns: usize,
    mean_residual: Option<f64>,
    rms_residual: Option<f64>,
    max_abs_residual: Option<f64>,
    fitted_alpha: Option<f64>,
    fitted_beta: Option<f64>,
    fit_issue: Option<&'a str>,
    fit_status: &'a str,
    applicability: LaggedApplicability<'a>,
    primary_return_unit: &'a str,
    lagged_secondary_return_unit: &'a str,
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
struct LaggedRoot<'a> {
    kind: &'a str,
    schema: &'a str,
    code_version: &'a str,
    quality: &'a str,
    data_mode: &'a str,
    join: &'a str,
    model: PairResidualModel,
    summary: LaggedSummary<'a>,
    source_proof: &'a str,
    publication_time_verified: bool,
    semantic_reexecution_verified: bool,
    primary: PinnedPortEvidence<'a>,
    secondary: PinnedPortEvidence<'a>,
    row_pages: [&'a str; 1],
    sample_rows: usize,
    total_rows: usize,
    holdout_rows: usize,
    sample_scope: &'a str,
    side_effects: &'a str,
}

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
            segment: "holdout",
            decision_closed_ms: row.closed_ms,
            predictor_closed_ms,
            primary_return: row.primary_return,
            lagged_secondary_return: row.secondary_return,
            residual_return: row.residual_return,
            unavailable_reason: row.unavailable.map(|gap| gap.reason_code()),
            secondary_source_gap: row
                .unavailable
                .and_then(|gap| gap.source_gap())
                .map(|gap| gap.reason_code()),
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
    let fit_issue = result.fit_issue.map(|issue| issue.reason_code());
    let summary = LaggedSummary {
        semantics: "one_prior_closed_bar_return_ols_oos_no_live_publication_proof_or_trades",
        availability_basis: "closed_bar_order_assumption_not_venue_publication_time",
        forecast_structure_causal: true,
        historical_publication_verified: false,
        live_forecast_verified: false,
        stationarity: "not_tested",
        price_cointegration: "not_applicable_to_return_ols",
        trading_profitability: "not_tested",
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
        fit_status: if fit_issue.is_some() {
            "unavailable"
        } else {
            "fitted"
        },
        applicability: LaggedApplicability {
            train_r_squared: applicability.train_r_squared,
            train_mean_primary_return: applicability.train_mean_primary_return,
            holdout_baseline_rms: applicability.holdout_baseline_rms,
            holdout_model_rms: applicability.holdout_model_rms,
            holdout_r_squared_vs_train_mean: applicability.holdout_r_squared_vs_train_mean,
            holdout_scored_pairs: applicability.holdout_scored_pairs,
            holdout_status: applicability.holdout_status.as_str(),
        },
        primary_return_unit: "ratio",
        lagged_secondary_return_unit: "ratio",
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
    let root = LaggedRoot {
        kind: "pair_return_lagged_ols",
        schema: RESULT_SCHEMA,
        code_version: CODE_VERSION,
        quality: "counterfactual_close_order_only_publication_time_unverified",
        data_mode: "counterfactual",
        join: "exact_closed",
        model,
        summary,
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
        row_pages: [&page_id],
        sample_rows: sample.len(),
        total_rows: sample.len(),
        holdout_rows: holdout.len(),
        sample_scope: "holdout_head_25_tail_25_lagged_predictor",
        side_effects: "none",
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let root = serde_json::to_value(root).map_err(|_| "PAIR_LAGGED_RESULT_MANIFEST_INVALID")?;
    Ok(store.publish_evidence(&root).map_err(|e| e.to_string())?.0)
}
