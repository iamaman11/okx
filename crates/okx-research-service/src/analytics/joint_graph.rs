//! Two independently compiled native-timeframe graphs, one causal close join.
//!
//! This is a descriptive Research study, not a multi-leg backtest. It reuses
//! the existing checked graph stream, pinned dataset owner and CPU lease.
use super::{joint_contracts::*, pair_sources::PinnedPortEvidence, *};
use okx_strategy_core::{joint_series::ClosedJoinPolicy, stream::ClosedBar};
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
                let checked = pair_sources::load_pinned_spot_pair(
                    &store,
                    &primary,
                    &secondary,
                    cancelled,
                    pair_sources::PairStudyKind::JointGraph,
                )?;
                let first_range = checked.primary_range;
                let second_range = checked.secondary_range;
                let first = checked.primary;
                let second = checked.secondary;
                // Comparing native predicates is dimensionless. Even if both
                // prices use USDT, there is no permission to add BTC+ETH price,
                // convert cash, or infer a hedge ratio from this predicate.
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
                let sample = evaluated
                    .rows
                    .iter()
                    .take(SAMPLE_LIMIT)
                    .map(|row| JointGraphRow {
                        decision_closed_ms: row.closed_ms,
                        primary_signal: row.primary_signal,
                        secondary_signal: row.secondary_signal,
                        combined_signal: row.combined_signal,
                        secondary_unavailable_reason: row.secondary_gap.map(JointGap::from),
                    })
                    .collect::<Vec<_>>();
                let page_id = store
                    .publish_evidence(&sample)
                    .map_err(|error| error.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let summary = JointGraphSummary {
                    semantics: GRAPH_SEMANTICS.into(),
                    quality: GRAPH_QUALITY.into(),
                    availability_proven: false,
                    total_decisions,
                    paired_observations: evaluated.coverage.matched,
                    missing_no_completed: evaluated.coverage.no_completed,
                    missing_no_exact: evaluated.coverage.no_exact,
                    missing_value: evaluated.coverage.missing_value,
                    stale: evaluated.coverage.stale,
                    first_unavailable_ms: evaluated.coverage.first_unavailable_ms,
                    combined_true,
                    combined_false,
                    combined_unknown,
                    secondary_graph_native_timeframe_ms: secondary.timeframe_ms,
                    primary_graph_native_timeframe_ms: primary.timeframe_ms,
                    primary_graph_native_warmup_bars: primary_warmup_bars,
                    secondary_graph_native_warmup_bars: secondary_warmup_bars,
                    missing_policy: "hold_unknown_not_false".into(),
                    strategy_signal: (),
                    position_model: (),
                    trade_count: (),
                    portfolio_pnl: (),
                };
                let root = JointGraphManifest {
                    kind: "joint_graph".into(),
                    schema: JOINT_GRAPH_RESULT_SCHEMA.into(),
                    code_version: "joint-graph/1.two-native-streams-strict-null".into(),
                    quality: GRAPH_QUALITY.into(),
                    data_mode,
                    join,
                    gate,
                    summary,
                    source_proof: SOURCE_PROOF.into(),
                    publication_time_verified: false,
                    operation_revisions: Some(joint_graph_revisions(
                        &primary_graph,
                        &secondary_graph,
                        gate,
                    )),
                    primary_graph,
                    secondary_graph,
                    primary: PinnedPortEvidence::new(&primary, &first)?,
                    secondary: PinnedPortEvidence::new(&secondary, &second)?,
                    row_pages: [ArtifactId::try_from(page_id).map_err(|error| error.to_string())?],
                    total_rows: sample.len(),
                    sample_rows: sample.len(),
                    sample_scope: SAMPLE_SCOPE.into(),
                    side_effects: "none".into(),
                };
                root.validate()?;
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}
