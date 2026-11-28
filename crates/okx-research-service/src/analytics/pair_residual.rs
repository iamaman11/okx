//! Descriptive, dimensionless return residual of two immutable SPOT ports.
//!
//! Math and timestamp alignment live in Strategy Core. Research owns only
//! SHA-verified source admission, CPU/resource leases and immutable evidence.
//! This does not model a price spread, hedge trade or portfolio PnL.
use super::pair_sources::{self, PairStudyKind, VerifiedPinnedSpotPair};
use super::*;
use okx_analysis::query_plan::{ClosedSeries, PairResidualGap, paired_return_residual};
use okx_strategy_core::pair_models::{
    TrainPrefixOlsSegment, TrainPrefixReturnOls, paired_return_train_prefix_ols,
    paired_return_train_prefix_ols_with_applicability,
};
use okx_strategy_core::pair_walk_forward::paired_return_walk_forward_ols;
use okx_strategy_core::pair_lagged::paired_return_lagged_prefix_ols;
use okx_strategy_core::pair_sensitivity::paired_return_sensitivity_ols;
use std::sync::atomic::Ordering;

pub(super) const PAIR_RESIDUAL_RESULT_SCHEMA: &str = "okx.research.pair-return-residual-result/v1";
pub(super) const PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA: &str =
    "okx.research.pair-return-residual-result/v2";
pub(super) const PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA: &str =
    "okx.research.pair-return-residual-result/v3";

impl AnalyticsService {
    pub(super) async fn execute_pair_residual_study(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::PairResidualStudy {
            primary,
            secondary,
            model,
            data_mode,
            ..
        } = request
        else {
            return Err("PAIR_RESIDUAL_REQUEST_KIND_MISMATCH".into());
        };
        if data_mode != ResearchDataMode::Counterfactual {
            return Err("PAIR_RESIDUAL_HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                if primary.timeframe_ms != secondary.timeframe_ms {
                    return Err("PAIR_RESIDUAL_TIMEFRAME_MISMATCH".into());
                }
                let verified = pair_sources::load_pinned_spot_pair(
                    &store,
                    &primary,
                    &secondary,
                    cancelled,
                    PairStudyKind::PairResidual,
                )?;
                let first_range = verified.primary_range;
                let second_range = verified.secondary_range;
                let first = &verified.primary;
                let second = &verified.secondary;
                let first_basis = &first.metadata.economic_basis;
                let second_basis = &second.metadata.economic_basis;
                // The Strategy Core converts native positive Price observations
                // into dimensionless adjacent simple Returns *before* any
                // cross-asset subtraction. Missing exact closes break both
                // adjacent return pairs; there is no as-of or price FX step.
                let primary_closes = first.bars.iter().map(|bar| bar.close).collect::<Vec<_>>();
                let secondary_closes = second
                    .bars
                    .iter()
                    .map(|bar| Some(bar.close))
                    .collect::<Vec<_>>();
                if let PairResidualModel::SensitivityWalkForwardV1 {
                    fraction_start_bps,
                    fraction_step_bps,
                    fraction_count,
                    folds_start,
                    folds_count,
                } = model
                {
                    let evaluated = paired_return_sensitivity_ols(
                        first_range,
                        &primary_closes,
                        ClosedSeries {
                            range: second_range,
                            values: &secondary_closes,
                        },
                        fraction_start_bps,
                        fraction_step_bps,
                        fraction_count,
                        folds_start,
                        folds_count,
                    )
                    .map_err(str::to_owned)?;
                    return pair_sensitivity::publish(
                        &store, &primary, &secondary, &verified, model, evaluated, cancelled,
                    );
                }
                if let PairResidualModel::LaggedReturnOlsV1 { train_fraction_bps } = model {
                    let evaluated = paired_return_lagged_prefix_ols(
                        first_range,
                        &primary_closes,
                        ClosedSeries {
                            range: second_range,
                            values: &secondary_closes,
                        },
                        train_fraction_bps,
                    )
                    .map_err(str::to_owned)?;
                    return pair_lagged::publish(
                        &store, &primary, &secondary, &verified, model, evaluated, cancelled,
                    );
                }
                if let PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
                    train_fraction_bps,
                    folds,
                } = model
                {
                    let evaluated = paired_return_walk_forward_ols(
                        first_range,
                        &primary_closes,
                        ClosedSeries {
                            range: second_range,
                            values: &secondary_closes,
                        },
                        train_fraction_bps,
                        folds,
                    )
                    .map_err(str::to_owned)?;
                    return pair_walk_forward::publish(
                        &store, &primary, &secondary, &verified, model, evaluated, cancelled,
                    );
                }
                if let PairResidualModel::TrainPrefixReturnOlsV1 { train_fraction_bps }
                | PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps } =
                    model
                {
                    let source = ClosedSeries {
                        range: second_range,
                        values: &secondary_closes,
                    };
                    let evaluated = if matches!(
                        model,
                        PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { .. }
                    ) {
                        paired_return_train_prefix_ols_with_applicability(
                            first_range,
                            &primary_closes,
                            source,
                            train_fraction_bps,
                        )
                    } else {
                        paired_return_train_prefix_ols(
                            first_range,
                            &primary_closes,
                            source,
                            train_fraction_bps,
                        )
                    }
                    .map_err(str::to_owned)?;
                    return publish_train_prefix_result(
                        &store, &primary, &secondary, &verified, model, evaluated, cancelled,
                    );
                }
                let PairResidualModel::FixedReturnBeta { beta } = model else {
                    return Err("PAIR_RESIDUAL_REQUEST_KIND_MISMATCH".into());
                };
                let evaluated = paired_return_residual(
                    first_range,
                    &primary_closes,
                    ClosedSeries {
                        range: second_range,
                        values: &secondary_closes,
                    },
                    beta,
                )
                .map_err(str::to_owned)?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                // The typed per-row missing reason is preserved in the first
                // bounded sample and summarized over the complete decision
                // grid. Do not make absence look like a zero-valued return.
                let mut first_bar = 0usize;
                let mut previous_secondary_missing = 0usize;
                let mut current_secondary_missing = 0usize;
                let mut first_unavailable_residual_ms = None;
                let mut first_source_unavailable_residual_ms = None;
                for row in &evaluated.rows {
                    match row.unavailable {
                        Some(PairResidualGap::FirstBar) => {
                            first_bar += 1;
                            first_unavailable_residual_ms.get_or_insert(row.closed_ms);
                        }
                        Some(PairResidualGap::PreviousSecondary(_)) => {
                            previous_secondary_missing += 1;
                            first_unavailable_residual_ms.get_or_insert(row.closed_ms);
                            first_source_unavailable_residual_ms.get_or_insert(row.closed_ms);
                        }
                        Some(PairResidualGap::CurrentSecondary(_)) => {
                            current_secondary_missing += 1;
                            first_unavailable_residual_ms.get_or_insert(row.closed_ms);
                            first_source_unavailable_residual_ms.get_or_insert(row.closed_ms);
                        }
                        None => {}
                    }
                }
                if first_bar + previous_secondary_missing + current_secondary_missing
                    != evaluated.stats.unavailable_returns
                {
                    return Err("PAIR_RESIDUAL_INTERNAL_GAP".into());
                }
                let sample = evaluated
                    .rows
                    .iter()
                    .take(50)
                    .map(|row| {
                        json!({
                            "decision_closed_ms":row.closed_ms,
                            "primary_return":row.primary_return,
                            "secondary_return":row.secondary_return,
                            "residual_return":row.residual_return,
                            "unavailable_reason":row.unavailable.map(|gap|gap.reason_code()),
                            "secondary_source_gap":row.unavailable.and_then(|gap|gap.source_gap())
                                .map(|gap|gap.reason_code()),
                        })
                    })
                    .collect::<Vec<_>>();
                let page_id = store
                    .publish_evidence(&sample)
                    .map_err(|error| error.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let quality =
                    "counterfactual_exact_closed_pair_returns_publication_time_unverified";
                let summary = json!({
                    "semantics":"descriptive_fixed_beta_return_residual_no_positions_or_trades",
                    "quality":quality,
                    "availability_proven":false,
                    "total_decisions":evaluated.coverage.decisions,
                    "exact_closed_observations":evaluated.coverage.matched,
                    "missing_no_completed":evaluated.coverage.no_completed,
                    "missing_no_exact":evaluated.coverage.no_exact,
                    "missing_value":evaluated.coverage.missing_value,
                    "stale":evaluated.coverage.stale,
                    "first_unavailable_source_ms":evaluated.coverage.first_unavailable_ms,
                    "first_unavailable_residual_ms":first_unavailable_residual_ms,
                    "first_source_unavailable_residual_ms":first_source_unavailable_residual_ms,
                    "missing_first_bar":first_bar,
                    "missing_previous_secondary":previous_secondary_missing,
                    "missing_current_secondary":current_secondary_missing,
                    "paired_returns":evaluated.stats.paired_returns,
                    "unavailable_returns":evaluated.stats.unavailable_returns,
                    "mean_residual":evaluated.stats.mean_residual,
                    "rms_residual":evaluated.stats.rms_residual,
                    "max_abs_residual":evaluated.stats.max_abs_residual,
                    "beta":beta,
                    "beta_origin":"caller_assumption_unverified",
                    "primary_return_unit":"ratio",
                    "secondary_return_unit":"ratio",
                    "residual_unit":"ratio",
                    "beta_unit":"coefficient",
                    "strategy_signal":null,
                    "position_model":null,
                    "trade_count":null,
                    "portfolio_pnl":null,
                });
                let root = json!({
                    "kind":"pair_return_residual",
                    "schema":PAIR_RESIDUAL_RESULT_SCHEMA,
                    "code_version":"pair-residual/1.fixed-beta-exact-native-returns",
                    "quality":quality,
                    "data_mode":"counterfactual",
                    "join":"exact_closed",
                    "model":model,
                    "summary":summary,
                    "source_proof":"immutable_sha256_verified_not_publication_time",
                    "publication_time_verified":false,
                    "semantic_reexecution_verified":false,
                    "primary":{
                        "instrument":primary.instrument,
                        "timeframe_ms":primary.timeframe_ms,
                        "start_ms":primary.start_ms,
                        "end_ms":primary.end_ms,
                        "dataset_artifact":&first.metadata.dataset_id,
                        "dataset_hash":&first.metadata.dataset_hash,
                        "economic_basis":first_basis,
                    },
                    "secondary":{
                        "instrument":secondary.instrument,
                        "timeframe_ms":secondary.timeframe_ms,
                        "start_ms":secondary.start_ms,
                        "end_ms":secondary.end_ms,
                        "dataset_artifact":&second.metadata.dataset_id,
                        "dataset_hash":&second.metadata.dataset_hash,
                        "economic_basis":second_basis,
                    },
                    "row_pages":[page_id],
                    "total_rows":sample.len(),
                    "sample_rows":sample.len(),
                    "sample_scope":"first_50_decisions_only",
                    "side_effects":"none",
                });
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}

/// A separate versioned result: train observations are *never* scored with
/// coefficients fitted using later train observations. Only the untouched
/// holdout is projected; a missing or ill-conditioned fit remains explicit.
fn publish_train_prefix_result(
    store: &ResearchArtifactStore,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    sources: &VerifiedPinnedSpotPair,
    model: PairResidualModel,
    evaluated: TrainPrefixReturnOls,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    let first = &sources.primary;
    let second = &sources.secondary;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let holdout = evaluated
        .rows
        .get(evaluated.split_index..)
        .ok_or("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID")?;
    if holdout.is_empty()
        || holdout
            .iter()
            .any(|row| row.segment != TrainPrefixOlsSegment::Holdout)
    {
        return Err("PAIR_RESIDUAL_TRAIN_SPLIT_INVALID".into());
    }
    // The first 50 source rows would be entirely training-only for a long
    // experiment. Keep the first and last holdout observations, bounded at 50,
    // in their original order with explicit source indices and close times.
    let sample_indices = if holdout.len() <= 50 {
        (0..holdout.len()).collect::<Vec<_>>()
    } else {
        (0..25).chain((holdout.len() - 25)..holdout.len()).collect()
    };
    let sample = sample_indices
        .into_iter()
        .map(|index| {
            let row = holdout[index];
            json!({
                "source_index":row.source_index,
                "segment":"holdout",
                "decision_closed_ms":row.closed_ms,
                "primary_return":row.primary_return,
                "secondary_return":row.secondary_return,
                "residual_return":row.residual_return,
                "unavailable_reason":row.unavailable.map(|gap|gap.reason_code()),
                "secondary_source_gap":row.unavailable.and_then(|gap|gap.source_gap())
                    .map(|gap|gap.reason_code()),
            })
        })
        .collect::<Vec<_>>();
    let page_id = store
        .publish_evidence(&sample)
        .map_err(|error| error.to_string())?
        .0;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let quality = "counterfactual_exact_closed_pair_returns_publication_time_unverified";
    let fitted_alpha = evaluated.fitted.map(|fit| fit.alpha);
    let fitted_beta = evaluated.fitted.map(|fit| fit.beta);
    let fit_issue = evaluated.fit_issue.map(|issue| issue.reason_code());
    let train_fraction_bps = match model {
        PairResidualModel::TrainPrefixReturnOlsV1 { train_fraction_bps }
        | PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps } => {
            train_fraction_bps
        }
        _ => return Err("PAIR_RESIDUAL_REQUEST_KIND_MISMATCH".into()),
    };
    let extended = matches!(
        model,
        PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { .. }
    );
    let first_unavailable_holdout_ms = holdout
        .iter()
        .find(|row| row.unavailable.is_some())
        .map(|row| row.closed_ms);
    let mut summary = json!({
        "semantics":"descriptive_train_prefix_return_ols_holdout_residual_no_positions_or_trades",
        "quality":quality,
        "availability_proven":false,
        "total_decisions":evaluated.coverage.decisions,
        "exact_closed_observations":evaluated.coverage.matched,
        "missing_no_completed":evaluated.coverage.no_completed,
        "missing_no_exact":evaluated.coverage.no_exact,
        "missing_value":evaluated.coverage.missing_value,
        "stale":evaluated.coverage.stale,
        "first_unavailable_source_ms":evaluated.coverage.first_unavailable_ms,
        "first_unavailable_holdout_ms":first_unavailable_holdout_ms,
        "train_fraction_bps":train_fraction_bps,
        "split_index":evaluated.split_index,
        "split_closed_ms":evaluated.split_closed_ms,
        "train_valid_pairs":evaluated.train_valid_pairs,
        "holdout_decisions":holdout.len(),
        "holdout_paired_returns":evaluated.holdout_stats.paired_returns,
        "holdout_unavailable_returns":evaluated.holdout_stats.unavailable_returns,
        "mean_residual":evaluated.holdout_stats.mean_residual,
        "rms_residual":evaluated.holdout_stats.rms_residual,
        "max_abs_residual":evaluated.holdout_stats.max_abs_residual,
        "fitted_alpha":fitted_alpha,
        "fitted_beta":fitted_beta,
        "fit_issue":fit_issue,
        "fit_status":if fit_issue.is_some(){"unavailable"}else{"fitted"},
        "beta_origin":"causally_fitted_train_prefix_only",
        "primary_return_unit":"ratio",
        "secondary_return_unit":"ratio",
        "residual_unit":"ratio",
        "alpha_unit":"ratio",
        "beta_unit":"coefficient",
        "strategy_signal":null,
        "position_model":null,
        "trade_count":null,
        "portfolio_pnl":null,
    });
    if extended {
        // This evidence compares a *frozen* return predictor against the
        // train-only unconditional mean on identical scored holdout pairs.
        // It is not a price-level cointegration test, significance claim, or
        // evidence of executable two-leg profitability.
        let applicability = evaluated
            .applicability
            .as_ref()
            .ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        summary["applicability"] = json!({
            "train_r_squared":applicability.train_r_squared,
            "train_mean_primary_return":applicability.train_mean_primary_return,
            "holdout_baseline_rms":applicability.holdout_baseline_rms,
            "holdout_model_rms":applicability.holdout_model_rms,
            "holdout_r_squared_vs_train_mean":applicability.holdout_r_squared_vs_train_mean,
            "holdout_scored_pairs":applicability.holdout_scored_pairs,
            "holdout_status":applicability.holdout_status.as_str(),
            "stationarity":"not_tested",
            "price_cointegration":"not_applicable_to_return_ols",
            "trading_profitability":"not_tested",
        });
        summary["semantics"] =
            json!("descriptive_train_prefix_return_ols_oos_applicability_no_signals_or_trades");
    }
    let schema = if extended {
        PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA
    } else {
        PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA
    };
    let code_version = if extended {
        "pair-residual/3.train-prefix-oos-applicability"
    } else {
        "pair-residual/2.frozen-train-prefix-return-ols"
    };
    let root = json!({
        "kind":"pair_return_residual",
        "schema":schema,
        "code_version":code_version,
        "quality":quality,
        "data_mode":"counterfactual",
        "join":"exact_closed",
        "model":model,
        "summary":summary,
        "source_proof":"immutable_sha256_verified_not_publication_time",
        "publication_time_verified":false,
        "semantic_reexecution_verified":false,
        "primary":{
            "instrument":primary.instrument,
            "timeframe_ms":primary.timeframe_ms,
            "start_ms":primary.start_ms,
            "end_ms":primary.end_ms,
            "dataset_artifact":&first.metadata.dataset_id,
            "dataset_hash":&first.metadata.dataset_hash,
            "economic_basis":&first.metadata.economic_basis,
        },
        "secondary":{
            "instrument":secondary.instrument,
            "timeframe_ms":secondary.timeframe_ms,
            "start_ms":secondary.start_ms,
            "end_ms":secondary.end_ms,
            "dataset_artifact":&second.metadata.dataset_id,
            "dataset_hash":&second.metadata.dataset_hash,
            "economic_basis":&second.metadata.economic_basis,
        },
        "row_pages":[page_id],
        "total_rows":sample.len(),
        "sample_rows":sample.len(),
        "holdout_rows":holdout.len(),
        "sample_scope":"holdout_head_25_tail_25",
        "side_effects":"none",
    });
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(store
        .publish_evidence(&root)
        .map_err(|error| error.to_string())?
        .0)
}
