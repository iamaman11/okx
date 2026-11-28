//! Two independently compiled native-timeframe graphs, one causal close join.
//!
//! This is a descriptive Research study, not a multi-leg backtest. It reuses
//! the existing checked graph stream, pinned dataset owner and CPU lease.
use super::*;
use okx_strategy_core::{
    joint_series::ClosedJoinPolicy, stream::ClosedBar, time_series::ClosedRange,
};
use std::{num::NonZeroU64, sync::atomic::Ordering};

pub(super) const JOINT_GRAPH_RESULT_SCHEMA: &str = "okx.research.joint-graph-result/v1";

fn native_bars(bars: &[replay::Bar]) -> Result<Vec<ClosedBar>, String> {
    bars.iter()
        .map(|bar| {
            Ok(ClosedBar {
                timestamp_ms: i64::try_from(bar.time)
                    .map_err(|_| "JOINT_GRAPH_TIMESTAMP_OVERFLOW")?,
                open: Some(bar.open),
                high: Some(bar.high),
                low: Some(bar.low),
                close: Some(bar.close),
                volume: Some(bar.volume),
            })
        })
        .collect()
}

impl AnalyticsService {
    /// Only called after durable job admission and the existing Research
    /// resource lease. The two immutable inputs are reverified after admission.
    pub(super) async fn execute_joint_graph_study(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::JointGraphStudy {
            primary,
            secondary,
            join,
            primary_graph,
            secondary_graph,
            gate,
            data_mode,
            ..
        } = request
        else {
            return Err("JOINT_GRAPH_REQUEST_KIND_MISMATCH".into());
        };
        if data_mode != ResearchDataMode::Counterfactual {
            return Err("JOINT_GRAPH_HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let first_range =
                    ClosedRange::strict(primary.start_ms, primary.end_ms, primary.timeframe_ms)
                        .map_err(|_| "JOINT_GRAPH_PRIMARY_RANGE_INVALID")?;
                let second_range = ClosedRange::strict(
                    secondary.start_ms,
                    secondary.end_ms,
                    secondary.timeframe_ms,
                )
                .map_err(|_| "JOINT_GRAPH_SECONDARY_RANGE_INVALID")?;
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
                    return Err("JOINT_GRAPH_DATASET_RANGE_MISMATCH".into());
                }
                let first_basis = &first.metadata.economic_basis;
                let second_basis = &second.metadata.economic_basis;
                // Comparing native predicates is dimensionless. Even if both
                // prices use USDT, there is no permission to add BTC+ETH price,
                // convert cash, or infer a hedge ratio from this predicate.
                if first_basis["product"] != "spot"
                    || second_basis["product"] != "spot"
                    || first_basis["quote_currency"].as_str().is_none()
                    || first_basis["quote_currency"] != second_basis["quote_currency"]
                    || first_basis["price_unit"] != "quote_currency_per_base_asset"
                    || second_basis["price_unit"] != "quote_currency_per_base_asset"
                {
                    return Err("JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH".into());
                }
                let policy = match join {
                    JointJoinPolicy::ExactClosed => ClosedJoinPolicy::ExactClosed,
                    JointJoinPolicy::LastCompleted { max_age_ms } => {
                        ClosedJoinPolicy::LastCompleted {
                            max_age_ms: NonZeroU64::new(max_age_ms)
                                .ok_or("JOINT_GRAPH_INVALID_MAX_AGE")?,
                        }
                    }
                };
                let op = match gate {
                    JointBooleanGate::And => okx_analysis::query_plan::SeriesOp::And,
                    JointBooleanGate::Or => okx_analysis::query_plan::SeriesOp::Or,
                };
                let (primary_warmup_bars, _) =
                    okx_research::graph_signal::preflight_graph_sources_closed(
                        &primary_graph,
                        first_range.expected_bars,
                    )?;
                let (secondary_warmup_bars, _) =
                    okx_research::graph_signal::preflight_graph_sources_closed(
                        &secondary_graph,
                        second_range.expected_bars,
                    )?;
                let first_bars = native_bars(&first.bars)?;
                let second_bars = native_bars(&second.bars)?;
                let evaluated = okx_research::joint_graph::evaluate_joint_graph(
                    first_range,
                    &first_bars,
                    &primary_graph,
                    second_range,
                    &second_bars,
                    &secondary_graph,
                    policy,
                    op,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let total_decisions = evaluated.rows.len();
                let mut combined_true = 0usize;
                let mut combined_false = 0usize;
                let mut combined_unknown = 0usize;
                for row in &evaluated.rows {
                    match row.combined_signal {
                        Some(1.0) => combined_true += 1,
                        Some(0.0) => combined_false += 1,
                        None => combined_unknown += 1,
                        _ => return Err("JOINT_GRAPH_INVALID_BOOLEAN_SIGNAL".into()),
                    }
                }
                let sample = evaluated.rows.iter().take(50).map(|row| json!({
                    "decision_closed_ms":row.closed_ms,
                    "primary_signal":row.primary_signal,
                    "secondary_signal":row.secondary_signal,
                    "combined_signal":row.combined_signal,
                    "secondary_unavailable_reason":row.secondary_gap.map(|gap|gap.reason_code()),
                })).collect::<Vec<_>>();
                let page_id = store
                    .publish_evidence(&sample)
                    .map_err(|error| error.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let quality = "counterfactual_native_closed_graphs_publication_time_unverified";
                let summary = json!({
                    "semantics":"descriptive_two_native_graphs_boolean_gate_no_positions_or_trades",
                    "quality":quality,
                    "availability_proven":false,
                    "total_decisions":total_decisions,
                    "paired_observations":evaluated.coverage.matched,
                    "missing_no_completed":evaluated.coverage.no_completed,
                    "missing_no_exact":evaluated.coverage.no_exact,
                    "missing_value":evaluated.coverage.missing_value,
                    "stale":evaluated.coverage.stale,
                    "first_unavailable_ms":evaluated.coverage.first_unavailable_ms,
                    "combined_true":combined_true,
                    "combined_false":combined_false,
                    "combined_unknown":combined_unknown,
                    "secondary_graph_native_timeframe_ms":secondary.timeframe_ms,
                    "primary_graph_native_timeframe_ms":primary.timeframe_ms,
                    "primary_graph_native_warmup_bars":primary_warmup_bars,
                    "secondary_graph_native_warmup_bars":secondary_warmup_bars,
                    "missing_policy":"hold_unknown_not_false",
                    "strategy_signal":null,
                    "position_model":null,
                    "trade_count":null,
                    "portfolio_pnl":null,
                });
                let root = json!({
                    "kind":"joint_graph",
                    "schema":JOINT_GRAPH_RESULT_SCHEMA,
                    "code_version":"joint-graph/1.two-native-streams-strict-null",
                    "quality":quality,
                    "data_mode":"counterfactual",
                    "join":join,
                    "gate":gate,
                    "summary":summary,
                    "source_proof":"immutable_sha256_verified_not_publication_time",
                    "publication_time_verified":false,
                    "primary_graph":primary_graph,
                    "secondary_graph":secondary_graph,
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
