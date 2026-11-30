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
pub(super) const TEMPORAL_SCHEMA: &str = "okx.research.graph-grid-oos-temporal/v1";
const MAX_RESPONSE_BYTES: usize = 14_336;

fn invalid() -> String {
    "GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_INVALID".into()
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    value[name]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(invalid)
}

fn unsigned(value: &Value, name: &str) -> Result<u64, String> {
    value[name].as_u64().ok_or_else(invalid)
}

fn finite(value: &Value, name: &str) -> Result<f64, String> {
    value[name]
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(invalid)
}

fn near(left: f64, right: f64) -> bool {
    left.is_finite()
        && right.is_finite()
        && (left - right).abs() <= 1e-5_f64.max(right.abs() * 1e-10)
}

/// Validate the accounting of three slices against the ORIGINAL single-ledger
/// OOS result, not just the temporal producer's 'reconciled' assertion.
fn verified_metrics(
    windows: &[Value],
    scenario: Option<usize>,
    expected: &Value,
) -> Result<GraphGridOosMultiPeriodMetrics, String> {
    let mut previous_end = 10_000.0;
    let mut pnl = 0.0;
    let mut fees = 0.0;
    let mut trades = 0usize;
    for window in windows {
        let source = if let Some(index) = scenario {
            &window["scenarios"][index]["metrics"]
        } else {
            &window["baseline"]
        };
        let start_nav = finite(source, "start_nav")?;
        let end_nav = finite(source, "end_nav")?;
        let change = finite(source, "pnl")?;
        let charge = finite(source, "fees")?;
        let fills = unsigned(source, "trades")?;
        if !near(start_nav, previous_end) || !near(change, end_nav - start_nav) || charge < 0.0 {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_LEDGER_MISMATCH".into());
        }
        pnl += change;
        fees += charge;
        trades = trades
            .checked_add(usize::try_from(fills).map_err(|_| invalid())?)
            .ok_or_else(invalid)?;
        previous_end = end_nav;
    }
    let expected_trades = usize::try_from(unsigned(expected, "trades")?).map_err(|_| invalid())?;
    if !near(pnl, finite(expected, "pnl")?)
        || !near(fees, finite(expected, "fees")?)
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
        let root: Value = result::read_verified_result(&self.artifacts, &reference.result_id)?;
        let report = &root["report"];
        if root["schema"] != TEMPORAL_SCHEMA
            || root["kind"] != "graph_grid_oos_temporal_attribution"
            || report["schema"] != TEMPORAL_SCHEMA
            || report["replay_code_version"] != replay::CAUSAL_REPLAY_VERSION
            || root["original_grid_selection_unchanged"] != true
            || root["selection_uses_holdout"] != false
            || root["oos_ranking_performed"] != false
            || root["trading_authority"] != false
            || report["temporal_attribution_reconciled"] != true
            || report["selected_original_oos_semantic_reexecution_verified"] != true
            || report["full_original_grid_oos_semantic_reexecution_verified"] != false
            || report["statistical_significance_verified"] != false
            || report["trading_authority"] != false
        {
            return Err(invalid());
        }
        graph_grid_oos_temporal_attribution::project(
            self,
            &reference.job_id,
            &reference.result_id,
            job.expires_at_ms,
            &root,
            None,
            3,
            ResearchResultView::Summary,
            &[],
        )?;
        // The existing strict source verifier walks the whole Grid → train
        // CostStress → OOS CostStress chain without a market read or replay.
        let oos_ref = CompareResultRef {
            job_id: field(&root, "source_oos_cost_stress_job_id")?.to_owned(),
            result_id: field(&root, "source_oos_cost_stress_artifact")?.to_owned(),
        };
        let checked = self.verified_graph_grid_oos_temporal_source(&oos_ref)?;
        let grid = &checked.oos.grid;
        let oos_root: Value = result::read_verified_result(&self.artifacts, &oos_ref.result_id)?;
        let original = &oos_root["report"];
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
        if root["source_oos_result_hash"] != checked.source_oos_result_hash
            || root["source_cost_stress_artifact"] != checked.oos.cost_stress_root_id
            || root["source_grid_artifact"] != grid.source_root_id
            || root["selection_artifact"] != grid.selection_id
            || root["dataset_artifact"] != grid.dataset_id
            || report["baseline_selection_hash"] != selection_hash
            || report["baseline_execution_hash"] != execution_hash
            || report["frozen_selected_variant_id"] != winner
            || report["frozen_selected_graph_hash"] != selected.graph_hash()
            || report["baseline_holdout_result_hash"] != checked.oos.original_selected_holdout_hash
            || report["baseline_holdout_dataset_hash"] != original["baseline_holdout_dataset_hash"]
            || report["split_index"] != original["split_index"]
            || report["scenarios"].as_array().map(Vec::len) != Some(checked.native_cases.len())
        {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_MISMATCH".into());
        }
        let windows = report["windows"]
            .as_array()
            .filter(|rows| rows.len() == 3)
            .ok_or_else(invalid)?;
        let split = usize::try_from(unsigned(report, "split_index")?).map_err(|_| invalid())?;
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
            let start =
                usize::try_from(unsigned(window, "start_bar_index")?).map_err(|_| invalid())?;
            let end = usize::try_from(unsigned(window, "end_bar_index")?).map_err(|_| invalid())?;
            if start != expected_index
                || end <= start
                || unsigned(window, "start_time_ms")? != expected_time
                || unsigned(window, "bar_count")? != (end - start) as u64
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
            if unsigned(window, "end_time_ms_exclusive")? != end_time {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_WINDOW_MISMATCH".into());
            }
            expected_index = end;
            expected_time = end_time;
        }
        if expected_index != total || expected_time != grid.end_ms {
            return Err("GRAPH_GRID_OOS_MULTI_PERIOD_WINDOW_MISMATCH".into());
        }
        let baseline = verified_metrics(windows, None, &original["baseline_holdout_summary"])?;
        let original_cases = original["scenarios"].as_array().ok_or_else(invalid)?;
        let mut scenarios = Vec::with_capacity(checked.native_cases.len());
        for (index, native) in checked.native_cases.iter().enumerate() {
            let row = &report["scenarios"][index];
            let source = &original_cases[index];
            if row["id"] != native.id
                || row["taker_fee_delta_bps"] != native.taker_fee_delta_bps
                || row["slippage_delta_bps"] != native.slippage_delta_bps
                || row["expected_holdout_result_hash"] != native.expected_holdout_result_hash
                || row["expected_holdout_result_hash"] != source["holdout_result_hash"]
            {
                return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SCENARIO_MISMATCH".into());
            }
            for window in windows {
                if window["scenarios"][index]["id"] != native.id
                    || window["scenarios"][index]["taker_fee_delta_bps"]
                        != native.taker_fee_delta_bps
                    || window["scenarios"][index]["slippage_delta_bps"] != native.slippage_delta_bps
                {
                    return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SCENARIO_MISMATCH".into());
                }
            }
            scenarios.push(GraphGridOosMultiPeriodCase {
                id: native.id.clone(),
                taker_fee_delta_bps: native.taker_fee_delta_bps,
                slippage_delta_bps: native.slippage_delta_bps,
                metrics: verified_metrics(windows, Some(index), &source["holdout_summary"])?,
            });
        }
        Ok(GraphGridOosMultiPeriodSource {
            source_job_id: reference.job_id.clone(),
            source_artifact: reference.result_id.clone(),
            source_result_hash: field(report, "result_hash")?.to_owned(),
            dataset_artifact: grid.dataset_id.clone(),
            selection_artifact: grid.selection_id.clone(),
            instrument: grid.instrument.clone(),
            timeframe_ms: grid.timeframe_ms,
            dataset_start_ms: grid.start_ms,
            dataset_end_ms: grid.end_ms,
            oos_start_ms: oos_start,
            oos_end_ms: grid.end_ms,
            holdout_bar_count: holdout_bars,
            replay_code_version: field(report, "replay_code_version")?.to_owned(),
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
                let refs = report
                    .periods
                    .iter()
                    .map(|period| {
                        json!({
                            "job_id":period.source_job_id,
                            "result_artifact":period.source_artifact,
                            "source_result_hash":period.source_result_hash,
                            "dataset_artifact":period.dataset_artifact,
                            "selection_artifact":period.selection_artifact,
                        })
                    })
                    .collect::<Vec<_>>();
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "schema":ROOT_SCHEMA,
                        "kind":"graph_grid_oos_multi_period_robustness",
                        "producer":service.producer,
                        "sources":refs,
                        "report":report,
                        "disjoint_dataset_ranges_verified":true,
                        "global_frozen_selection_verified":false,
                        "statistical_independence_verified":false,
                        "source_set_preregistration_verified":false,
                        "statistical_significance_verified":false,
                        "oos_ranking_performed":false,
                        "selection_uses_holdout":false,
                        "trading_authority":false,
                    }))
                    .map(|pair| pair.0)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

/// Signed result paging is solely an immutable view over the small verified
/// report; no statistics are selected, refitted, or ranked on the holdouts.
#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    const BAD: &str = "GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_INVALID";
    let report = &root["report"];
    if root["schema"] != ROOT_SCHEMA
        || root["kind"] != "graph_grid_oos_multi_period_robustness"
        || root["disjoint_dataset_ranges_verified"] != true
        || root["global_frozen_selection_verified"] != false
        || root["statistical_independence_verified"] != false
        || root["source_set_preregistration_verified"] != false
        || root["statistical_significance_verified"] != false
        || root["oos_ranking_performed"] != false
        || root["selection_uses_holdout"] != false
        || root["trading_authority"] != false
        || report["schema"] != ROOT_SCHEMA
        || report["disjoint_dataset_ranges_verified"] != true
        || report["global_frozen_selection_verified"] != false
        || report["statistical_independence_verified"] != false
        || report["source_set_preregistration_verified"] != false
        || report["statistical_significance_verified"] != false
        || report["full_grid_semantic_reexecution_verified"] != false
        || report["original_grid_selection_unchanged"] != true
        || report["selection_uses_holdout"] != false
        || report["oos_ranking_performed"] != false
        || report["trading_authority"] != false
    {
        return Err(BAD.into());
    }
    let periods = report["periods"]
        .as_array()
        .filter(|v| (2..=8).contains(&v.len()))
        .ok_or(BAD)?;
    let refs = root["sources"]
        .as_array()
        .filter(|v| v.len() == periods.len())
        .ok_or(BAD)?;
    if report["period_count"].as_u64() != Some(periods.len() as u64)
        || report["result_hash"].as_str().is_none()
        || report["selected_variant_id"].as_str().is_none()
        || report["baseline_summary"].is_null()
        || report["scenario_summaries"].as_array().is_none()
    {
        return Err(BAD.into());
    }
    let mut source_refs = Vec::with_capacity(refs.len());
    for (entry, period) in refs.iter().zip(periods) {
        if entry["job_id"] != period["source_job_id"]
            || entry["result_artifact"] != period["source_artifact"]
            || entry["source_result_hash"] != period["source_result_hash"]
            || entry["dataset_artifact"] != period["dataset_artifact"]
            || entry["selection_artifact"] != period["selection_artifact"]
        {
            return Err(BAD.into());
        }
        source_refs.push(CompareResultRef {
            job_id: field(entry, "job_id")?.to_owned(),
            result_id: field(entry, "result_artifact")?.to_owned(),
        });
    }
    let metadata = json!({
        "job_id":job_id,
        "artifact":root_id,
        "expires_at_ms":expires_at_ms,
        "result_hash":report["result_hash"],
        "instrument":report["instrument"],
        "timeframe_ms":report["timeframe_ms"],
        "holdout_bar_count":report["holdout_bar_count"],
        "selected_variant_id":report["selected_variant_id"],
        "selected_graph_hash":report["selected_graph_hash"],
        "period_count":periods.len(),
        "disjoint_dataset_ranges_verified":true,
        "global_frozen_selection_verified":false,
        "statistical_independence_verified":false,
        "statistical_significance_verified":false,
        "trading_authority":false,
        "portfolio_compounding":"not_performed",
    });
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return Ok(json!({
            "view":"summary","metadata":metadata,
            "baseline_summary":report["baseline_summary"],
            "scenario_summaries":report["scenario_summaries"],
            "returned_rows":0,
            "total_rows":periods.len(),"next_cursor":null,
        }));
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let current_version = report["replay_code_version"] == replay::CAUSAL_REPLAY_VERSION;
        let recomputed = if current_version {
            let latest = service.verified_graph_grid_oos_multi_period_sources(&source_refs)?;
            if serde_json::to_value(latest).map_err(|_| BAD)? != *report {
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
                let source: Value =
                    result::read_verified_result(&service.artifacts, &reference.result_id)?;
                if source["schema"] != TEMPORAL_SCHEMA
                    || source["kind"] != "graph_grid_oos_temporal_attribution"
                    || source["report"]["replay_code_version"] != report["replay_code_version"]
                    || source["report"]["result_hash"]
                        != report["periods"]
                            .as_array()
                            .ok_or(BAD)?
                            .iter()
                            .find(|p| p["source_artifact"] == reference.result_id)
                            .ok_or(BAD)?["source_result_hash"]
                {
                    return Err("GRAPH_GRID_OOS_MULTI_PERIOD_SOURCE_MISMATCH".into());
                }
            }
            false
        };
        return Ok(json!({
            "schema":"okx.research.graph-grid-oos-multi-period-export/v1",
            "view":"export","job_id":job_id,"result_id":root_id,
            "result_hash":report["result_hash"],"period_count":periods.len(),
            "integrity":{
                "quality":if recomputed {"partial"} else {"not_verified"},
                "root_checksum_verified":true,
                "source_manifest_verified":recomputed,
                "descriptive_aggregation_recomputed":recomputed,
                "semantic_reexecution_verified":false,
                "full_original_grid_semantic_reexecution_verified":false,
                "global_frozen_selection_verified":false,
                "statistical_independence_verified":false,
                "statistical_significance_verified":false,
                "reason_code":if recomputed {Value::Null} else {json!("REPLAY_VERSION_UNSUPPORTED")},
            },
            "side_effects":"none","trading_authority":false,
        }));
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_OOS_MULTI_PERIOD_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= periods.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit).min(2).min(periods.len() - offset);
    let rows = periods[offset..offset + count].to_vec();
    let next_cursor = if offset + count < periods.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = json!({
        "view":"variants","metadata":metadata,
        "rows":rows,"returned_rows":rows.len(),
        "total_rows":periods.len(),"next_cursor":next_cursor,
    });
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_OOS_MULTI_PERIOD_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
