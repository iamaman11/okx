//! Cross-period, source-only GraphGrid robustness: descriptive comparison of
//! identical graphs independently selected on separate, disjoint train data.
//! No source candles are read, no OOS ranks are computed and separate initial
//! account balances are never presented as one compounded portfolio.
use super::*;
use okx_research::graph_grid_oos_multi_period::{
    GraphGridOosMultiPeriodCase, GraphGridOosMultiPeriodMetrics, GraphGridOosMultiPeriodResult,
    GraphGridOosMultiPeriodSource, aggregate_graph_grid_oos_multi_period,
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-oos-multi-period/v1";
const MAX_RESPONSE_BYTES: usize = 14_336;

fn invalid() -> String {
    "GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_INVALID".into()
}

#[derive(serde::Serialize, serde::Deserialize)]
enum MultiPeriodSchema {
    #[serde(rename = "okx.research.graph-grid-oos-multi-period/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum MultiPeriodKind {
    #[serde(rename = "graph_grid_oos_multi_period_robustness")]
    Robustness,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PeriodRef {
    job_id: String,
    result_artifact: String,
    source_result_hash: String,
    dataset_artifact: String,
    selection_artifact: String,
}

impl From<&GraphGridOosMultiPeriodSource> for PeriodRef {
    fn from(period: &GraphGridOosMultiPeriodSource) -> Self {
        Self {
            job_id: period.source_job_id.clone(),
            result_artifact: period.source_artifact.clone(),
            source_result_hash: period.source_result_hash.clone(),
            dataset_artifact: period.dataset_artifact.clone(),
            selection_artifact: period.selection_artifact.clone(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MultiPeriodRoot {
    schema: MultiPeriodSchema,
    kind: MultiPeriodKind,
    producer: Option<crate::producer::Producer>,
    sources: Vec<PeriodRef>,
    report: GraphGridOosMultiPeriodResult,
    disjoint_dataset_ranges_verified: bool,
    global_frozen_selection_verified: bool,
    statistical_independence_verified: bool,
    source_set_preregistration_verified: bool,
    statistical_significance_verified: bool,
    oos_ranking_performed: bool,
    selection_uses_holdout: bool,
    trading_authority: bool,
}

impl MultiPeriodRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        const BAD: &str = "GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_INVALID";
        let report = &self.report;
        if !self.disjoint_dataset_ranges_verified
            || self.global_frozen_selection_verified
            || self.statistical_independence_verified
            || self.source_set_preregistration_verified
            || self.statistical_significance_verified
            || self.oos_ranking_performed
            || self.selection_uses_holdout
            || self.trading_authority
            || report.schema != ROOT_SCHEMA
            || report.evidence_scope
                != "descriptive_equal_horizon_independently_train_selected_graph"
            || !report.disjoint_dataset_ranges_verified
            || report.global_frozen_selection_verified
            || report.statistical_independence_verified
            || report.source_set_preregistration_verified
            || report.statistical_significance_verified
            || report.full_grid_semantic_reexecution_verified
            || !report.original_grid_selection_unchanged
            || report.selection_uses_holdout
            || report.oos_ranking_performed
            || report.trading_authority
            || !(2..=8).contains(&report.periods.len())
            || self.sources.len() != report.periods.len()
            || report.period_count != report.periods.len()
            || report.selected_variant_id.is_empty()
            || report.replay_code_version.is_empty()
            || ArtifactId::try_from(report.result_hash.as_str()).is_err()
        {
            return Err(BAD.into());
        }
        for (entry, period) in self.sources.iter().zip(&report.periods) {
            if entry.job_id.is_empty()
                || entry.job_id != period.source_job_id
                || entry.result_artifact != period.source_artifact
                || entry.source_result_hash != period.source_result_hash
                || entry.dataset_artifact != period.dataset_artifact
                || entry.selection_artifact != period.selection_artifact
                || [
                    &entry.result_artifact,
                    &entry.source_result_hash,
                    &entry.dataset_artifact,
                    &entry.selection_artifact,
                ]
                .iter()
                .any(|id| ArtifactId::try_from(id.as_str()).is_err())
            {
                return Err(BAD.into());
            }
        }
        Ok(())
    }
}

fn near(left: f64, right: f64) -> bool {
    left.is_finite()
        && right.is_finite()
        && (left - right).abs() <= 1e-5_f64.max(right.abs() * 1e-10)
}

/// Validate the accounting of three slices against the ORIGINAL single-ledger
/// OOS result, not just the temporal producer's 'reconciled' assertion.
fn verified_metrics(
    windows: &[okx_research::graph_grid_oos_temporal::GraphGridOosTemporalSegment],
    scenario: Option<usize>,
    expected: &replay::Summary,
) -> Result<GraphGridOosMultiPeriodMetrics, String> {
    let mut previous_end = 10_000.0;
    let mut pnl = 0.0;
    let mut fees = 0.0;
    let mut trades = 0usize;
    for window in windows {
        let source = if let Some(index) = scenario {
            &window.scenarios.get(index).ok_or_else(invalid)?.metrics
        } else {
            &window.baseline
        };
        let start_nav = source.start_nav;
        let end_nav = source.end_nav;
        let change = source.pnl;
        let charge = source.fees;
        let fills = source.trades;
        if !near(start_nav, previous_end) || !near(change, end_nav - start_nav) || charge < 0.0 {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_LEDGER_MISMATCH".into());
        }
        pnl += change;
        fees += charge;
        trades = trades.checked_add(fills).ok_or_else(invalid)?;
        previous_end = end_nav;
    }
    let expected_trades = expected.trades;
    if !near(pnl, expected.pnl)
        || !near(fees, expected.fees)
        || !near(previous_end - 10_000.0, pnl)
        || trades != expected_trades
    {
        return Err("GRAPH_GRID_OOS_MULTI_PERIOD_OOS_RECONCILIATION_FAILED".into());
    }
    Ok(GraphGridOosMultiPeriodMetrics { pnl, fees, trades })
}

impl AnalyticsService {
    fn verified_graph_grid_oos_multi_period_source(
        &self,
        reference: &CompareResultRef,
    ) -> Result<GraphGridOosMultiPeriodSource, String> {
        let job = self.jobs.get(&reference.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(reference.result_id.as_str())
        {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root: graph_grid_oos_temporal_attribution::TemporalRoot =
            result::read_verified_result(&self.artifacts, &reference.result_id)?;
        root.validate()?;
        let report = &root.report;
        if report.replay_code_version != replay::CAUSAL_REPLAY_VERSION {
            return Err(invalid());
        }
        // Walk the original typed Grid → train stress → OOS stress chain.
        let oos_ref = CompareResultRef {
            job_id: root.source_oos_cost_stress_job_id.clone(),
            result_id: root.source_oos_cost_stress_artifact.clone(),
        };
        let checked = self.verified_graph_grid_oos_temporal_source(&oos_ref)?;
        let grid = &checked.oos.grid;
        let oos_root: graph_grid_oos_cost_stress::OosStressRoot =
            result::read_verified_result(&self.artifacts, &oos_ref.result_id)?;
        oos_root.validate()?;
        let original = &oos_root.report;
        let selection_hash = okx_research::canonical_sha256(&grid.frozen).map_err(|_| invalid())?;
        let execution_hash =
            okx_research::canonical_sha256(&grid.execution).map_err(|_| invalid())?;
        let winner = grid
            .frozen
            .selected_variant_id
            .as_deref()
            .ok_or_else(invalid)?;
        let selected = grid
            .admission
            .candidates()
            .iter()
            .find(|candidate| candidate.variant_id() == winner)
            .ok_or_else(invalid)?;
        if root.source_oos_result_hash != checked.source_oos_result_hash
            || root.source_cost_stress_artifact != checked.oos.cost_stress_root_id
            || root.source_grid_artifact != grid.source_root_id
            || root.selection_artifact != grid.selection_id
            || root.dataset_artifact != grid.dataset_id
            || report.baseline_selection_hash != selection_hash
            || report.baseline_execution_hash != execution_hash
            || report.frozen_selected_variant_id != winner
            || report.frozen_selected_graph_hash != selected.graph_hash()
            || report.baseline_holdout_result_hash != checked.oos.original_selected_holdout_hash
            || report.baseline_holdout_dataset_hash != original.baseline_holdout_dataset_hash
            || report.split_index != original.split_index
            || report.scenarios.len() != checked.native_cases.len()
        {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_MISMATCH".into());
        }
        let windows = &report.windows;
        let split = report.split_index;
        let total = usize::try_from(grid.admission.declared_bars()).map_err(|_| invalid())?;
        let holdout_bars = total.checked_sub(split).ok_or_else(invalid)?;
        let oos_start = grid
            .start_ms
            .checked_add(
                u64::try_from(split)
                    .map_err(|_| invalid())?
                    .checked_mul(grid.timeframe_ms)
                    .ok_or_else(invalid)?,
            )
            .ok_or_else(invalid)?;
        let mut expected_index = split;
        let mut expected_time = oos_start;
        for window in windows {
            let start = window.start_bar_index;
            let end = window.end_bar_index;
            if start != expected_index
                || end <= start
                || window.start_time_ms != expected_time
                || window.bar_count != end - start
            {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_WINDOW_MISMATCH".into());
            }
            let end_time = grid
                .start_ms
                .checked_add(
                    u64::try_from(end)
                        .map_err(|_| invalid())?
                        .checked_mul(grid.timeframe_ms)
                        .ok_or_else(invalid)?,
                )
                .ok_or_else(invalid)?;
            if window.end_time_ms_exclusive != end_time {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_WINDOW_MISMATCH".into());
            }
            expected_index = end;
            expected_time = end_time;
        }
        if expected_index != total || expected_time != grid.end_ms {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_WINDOW_MISMATCH".into());
        }
        let baseline = verified_metrics(windows, None, &original.baseline_holdout_summary)?;
        let original_cases = &original.scenarios;
        let mut scenarios = Vec::with_capacity(checked.native_cases.len());
        for (index, native) in checked.native_cases.iter().enumerate() {
            let row = &report.scenarios[index];
            let source = &original_cases[index];
            if row.id != native.id
                || row.taker_fee_delta_bps != native.taker_fee_delta_bps
                || row.slippage_delta_bps != native.slippage_delta_bps
                || row.expected_holdout_result_hash != native.expected_holdout_result_hash
                || row.expected_holdout_result_hash != source.holdout_result_hash
            {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SCENARIO_MISMATCH".into());
            }
            for window in windows {
                if window.scenarios[index].id != native.id
                    || window.scenarios[index].taker_fee_delta_bps != native.taker_fee_delta_bps
                    || window.scenarios[index].slippage_delta_bps != native.slippage_delta_bps
                {
                    return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SCENARIO_MISMATCH".into());
                }
            }
            scenarios.push(GraphGridOosMultiPeriodCase {
                id: native.id.clone(),
                taker_fee_delta_bps: native.taker_fee_delta_bps,
                slippage_delta_bps: native.slippage_delta_bps,
                metrics: verified_metrics(windows, Some(index), &source.holdout_summary)?,
            });
        }
        Ok(GraphGridOosMultiPeriodSource {
            source_job_id: reference.job_id.clone(),
            source_artifact: reference.result_id.clone(),
            source_result_hash: report.result_hash.clone(),
            dataset_artifact: grid.dataset_id.clone(),
            selection_artifact: grid.selection_id.clone(),
            instrument: grid.instrument.clone(),
            timeframe_ms: grid.timeframe_ms,
            dataset_start_ms: grid.start_ms,
            dataset_end_ms: grid.end_ms,
            oos_start_ms: oos_start,
            oos_end_ms: grid.end_ms,
            holdout_bar_count: holdout_bars,
            replay_code_version: report.replay_code_version.clone(),
            selected_variant_id: winner.to_owned(),
            selected_graph_hash: selected.graph_hash().to_owned(),
            baseline_execution_hash: execution_hash,
            baseline,
            scenarios,
        })
    }

    fn verified_graph_grid_oos_multi_period_sources(
        &self,
        refs: &[CompareResultRef],
    ) -> Result<GraphGridOosMultiPeriodResult, String> {
        if !(2..=8).contains(&refs.len()) {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_INVALID_COUNT".into());
        }
        let mut sources = Vec::with_capacity(refs.len());
        for reference in refs {
            sources.push(self.verified_graph_grid_oos_multi_period_source(reference)?);
        }
        aggregate_graph_grid_oos_multi_period(sources)
    }

    pub(super) fn preflight_graph_grid_oos_multi_period_robustness(
        &self,
        refs: &[CompareResultRef],
    ) -> Result<(), String> {
        self.verified_graph_grid_oos_multi_period_sources(refs)
            .map(|_| ())
    }

    pub(super) async fn execute_graph_grid_oos_multi_period_robustness(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridOosMultiPeriodRobustness { sources, .. } = request else {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel.clone(), move |token| {
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                let report = service.verified_graph_grid_oos_multi_period_sources(&sources)?;
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                let root = MultiPeriodRoot {
                    schema: MultiPeriodSchema::V1,
                    kind: MultiPeriodKind::Robustness,
                    producer: service.producer.clone(),
                    sources: report.periods.iter().map(PeriodRef::from).collect(),
                    report,
                    disjoint_dataset_ranges_verified: true,
                    global_frozen_selection_verified: false,
                    statistical_independence_verified: false,
                    source_set_preregistration_verified: false,
                    statistical_significance_verified: false,
                    oos_ranking_performed: false,
                    selection_uses_holdout: false,
                    trading_authority: false,
                };
                root.validate()?;
                service
                    .artifacts
                    .publish_evidence(&root)
                    .map(|pair| pair.0)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

/// Signed result paging is solely an immutable view over the small verified
/// report; no statistics are selected, refitted, or ranked on the holdouts.
#[derive(serde::Serialize)]
struct Metadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    result_hash: &'a str,
    instrument: &'a str,
    timeframe_ms: u64,
    holdout_bar_count: usize,
    selected_variant_id: &'a str,
    selected_graph_hash: &'a str,
    period_count: usize,
    disjoint_dataset_ranges_verified: bool,
    global_frozen_selection_verified: bool,
    statistical_independence_verified: bool,
    statistical_significance_verified: bool,
    trading_authority: bool,
    portfolio_compounding: &'static str,
}

#[derive(serde::Serialize)]
struct SummaryPage<'a> {
    view: &'static str,
    metadata: Metadata<'a>,
    baseline_summary:
        &'a okx_research::graph_grid_oos_multi_period::GraphGridOosMultiPeriodDistribution,
    scenario_summaries:
        &'a [okx_research::graph_grid_oos_multi_period::GraphGridOosMultiPeriodCaseAggregate],
    returned_rows: usize,
    total_rows: usize,
    next_cursor: (),
}

#[derive(serde::Serialize)]
struct DerivedIntegrity {
    quality: result::DerivedExportQuality,
    root_checksum_verified: bool,
    source_manifest_verified: bool,
    descriptive_aggregation_recomputed: bool,
    semantic_reexecution_verified: bool,
    full_original_grid_semantic_reexecution_verified: bool,
    global_frozen_selection_verified: bool,
    statistical_independence_verified: bool,
    statistical_significance_verified: bool,
    reason_code: Option<result::DerivedExportReason>,
}

#[derive(serde::Serialize)]
struct DerivedExport<'a> {
    schema: &'static str,
    view: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    result_hash: &'a str,
    period_count: usize,
    integrity: DerivedIntegrity,
    side_effects: &'static str,
    trading_authority: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &MultiPeriodRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    const BAD: &str = "GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_INVALID";
    root.validate()?;
    let report = &root.report;
    let periods = &report.periods;
    let source_refs = root
        .sources
        .iter()
        .map(|entry| CompareResultRef {
            job_id: entry.job_id.clone(),
            result_id: entry.result_artifact.clone(),
        })
        .collect::<Vec<_>>();
    let metadata = Metadata {
        job_id,
        artifact: root_id,
        expires_at_ms,
        result_hash: report.result_hash.as_str(),
        instrument: report.instrument.as_str(),
        timeframe_ms: report.timeframe_ms,
        holdout_bar_count: report.holdout_bar_count,
        selected_variant_id: report.selected_variant_id.as_str(),
        selected_graph_hash: report.selected_graph_hash.as_str(),
        period_count: periods.len(),
        disjoint_dataset_ranges_verified: true,
        global_frozen_selection_verified: false,
        statistical_independence_verified: false,
        statistical_significance_verified: false,
        trading_authority: false,
        portfolio_compounding: "not_performed",
    };
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return serde_json::to_value(SummaryPage {
            view: "summary",
            metadata,
            baseline_summary: &report.baseline_summary,
            scenario_summaries: &report.scenario_summaries,
            returned_rows: 0,
            total_rows: periods.len(),
            next_cursor: (),
        })
        .map_err(|_| BAD.into());
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let current_version = report.replay_code_version == replay::CAUSAL_REPLAY_VERSION;
        let recomputed = if current_version {
            let latest = service.verified_graph_grid_oos_multi_period_sources(&source_refs)?;
            if latest != *report {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_AGGREGATION_MISMATCH".into());
            }
            true
        } else {
            // Historical report remains readable with its verified root SHA.
            // No current-kernel proof is asserted for archived source reports.
            for reference in &source_refs {
                let job = service.jobs.get(&reference.job_id)?;
                if job.state != jobs::State::Completed
                    || job.artifact.as_deref() != Some(reference.result_id.as_str())
                {
                    return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_MISMATCH".into());
                }
                let source: graph_grid_oos_temporal_attribution::TemporalRoot =
                    result::read_verified_result(&service.artifacts, &reference.result_id)?;
                source.validate()?;
                if source.report.replay_code_version != report.replay_code_version
                    || source.report.result_hash
                        != periods
                            .iter()
                            .find(|p| p.source_artifact == reference.result_id)
                            .ok_or(BAD)?
                            .source_result_hash
                {
                    return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_MISMATCH".into());
                }
            }
            false
        };
        return serde_json::to_value(DerivedExport {
            schema: "okx.research.graph-grid-oos-multi-period-export/v1",
            view: "export",
            job_id,
            result_id: root_id,
            result_hash: report.result_hash.as_str(),
            period_count: periods.len(),
            integrity: DerivedIntegrity {
                quality: if recomputed {
                    result::DerivedExportQuality::Partial
                } else {
                    result::DerivedExportQuality::NotVerified
                },
                root_checksum_verified: true,
                source_manifest_verified: recomputed,
                descriptive_aggregation_recomputed: recomputed,
                semantic_reexecution_verified: false,
                full_original_grid_semantic_reexecution_verified: false,
                global_frozen_selection_verified: false,
                statistical_independence_verified: false,
                statistical_significance_verified: false,
                reason_code: (!recomputed)
                    .then_some(result::DerivedExportReason::ReplayVersionUnsupported),
            },
            side_effects: "none",
            trading_authority: false,
        })
        .map_err(|_| BAD.into());
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_OOS_MULTI_PERIOD_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= periods.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit).min(2).min(periods.len() - offset);
    let rows = &periods[offset..offset + count];
    let next_cursor = if offset + count < periods.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = serde_json::to_value(result::ResultPage {
        view: "variants",
        metadata,
        rows,
        returned_rows: rows.len(),
        total_rows: periods.len(),
        next_cursor,
    })
    .map_err(|_| BAD)?;
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_OOS_MULTI_PERIOD_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
