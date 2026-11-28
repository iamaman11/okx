//! Descriptive, dimensionless return residual of two immutable SPOT ports.
//!
//! Math and timestamp alignment live in Strategy Core. Research owns only
//! SHA-verified source admission, CPU/resource leases and immutable evidence.
//! This does not model a price spread, hedge trade or portfolio PnL.
use super::*;
use okx_analysis::{
    query_plan::{ClosedSeries, PairResidualGap, paired_return_residual},
    time_series::ClosedRange,
};
use std::sync::atomic::Ordering;

pub(super) const PAIR_RESIDUAL_RESULT_SCHEMA: &str = "okx.research.pair-return-residual-result/v1";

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
        let PairResidualModel::FixedReturnBeta { beta } = model;
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let first_range =
                    ClosedRange::strict(primary.start_ms, primary.end_ms, primary.timeframe_ms)
                        .map_err(|_| "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID")?;
                let second_range = ClosedRange::strict(
                    secondary.start_ms,
                    secondary.end_ms,
                    secondary.timeframe_ms,
                )
                .map_err(|_| "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID")?;
                if first_range.timeframe_ms != second_range.timeframe_ms {
                    return Err("PAIR_RESIDUAL_TIMEFRAME_MISMATCH".into());
                }
                let first = pinned_dataset::load_pinned_dataset(
                    &store,
                    &primary.artifact_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &primary.instrument,
                        timeframe_ms: primary.timeframe_ms,
                        start_ms: primary.start_ms,
                        end_ms: primary.end_ms,
                    },
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let second = pinned_dataset::load_pinned_dataset(
                    &store,
                    &secondary.artifact_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &secondary.instrument,
                        timeframe_ms: secondary.timeframe_ms,
                        start_ms: secondary.start_ms,
                        end_ms: secondary.end_ms,
                    },
                )?;
                if first.bars.len() as u64 != first_range.expected_bars
                    || second.bars.len() as u64 != second_range.expected_bars
                {
                    return Err("PAIR_RESIDUAL_DATASET_RANGE_MISMATCH".into());
                }
                let first_basis = &first.metadata.economic_basis;
                let second_basis = &second.metadata.economic_basis;
                if first_basis["product"] != "spot"
                    || second_basis["product"] != "spot"
                    || first_basis["quote_currency"].as_str().is_none()
                    || first_basis["quote_currency"] != second_basis["quote_currency"]
                    || first_basis["price_unit"] != "quote_currency_per_base_asset"
                    || second_basis["price_unit"] != "quote_currency_per_base_asset"
                {
                    return Err("PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH".into());
                }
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
