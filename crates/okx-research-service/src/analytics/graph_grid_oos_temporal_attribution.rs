//! Explain where the original train-selected GraphGrid winner earned or lost
//! its continuous holdout PnL. Exactly three chronological, non-overlapping
//! slices of ONE original OOS ledger; no window-specific portfolio reset,
//! model selection, resampling, or new market source.
use super::*;
use okx_research::graph_grid_oos_temporal::{
    GraphGridOosTemporalSourceCase, preflight_graph_grid_oos_temporal, run_graph_grid_oos_temporal,
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-oos-temporal/v1";
pub(super) const OOS_SOURCE_SCHEMA: &str = "okx.research.graph-grid-oos-cost-stress/v1";
const MAX_WINDOWS: usize = 3;
const MAX_RESPONSE_BYTES: usize = 14_336;

fn invalid() -> String {
    "GRAPH_GRID_OOS_TEMPORAL_SOURCE_INVALID".into()
}

fn required<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|x| !x.is_empty())
        .ok_or_else(invalid)
}

pub(super) struct VerifiedTemporalSource {
    pub(super) source_job_id: String,
    pub(super) source_root_id: String,
    pub(super) oos: graph_grid_oos_cost_stress::VerifiedOosSource,
    pub(super) native_cases: Vec<GraphGridOosTemporalSourceCase>,
    pub(super) source_oos_result_hash: String,
}

impl AnalyticsService {
    pub(super) fn verified_graph_grid_oos_temporal_source(
        &self,
        reference: &CompareResultRef,
    ) -> Result<VerifiedTemporalSource, String> {
        let job = self.jobs.get(&reference.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(reference.result_id.as_str())
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root: Value = result::read_verified_result(&self.artifacts, &reference.result_id)?;
        let report = &root["report"];
        if root["schema"] != OOS_SOURCE_SCHEMA
            || root["kind"] != "graph_grid_oos_cost_stress"
            || root["original_grid_selection_unchanged"] != true
            || root["selection_uses_holdout"] != false
            || root["oos_ranking_performed"] != false
            || root["trading_authority"] != false
            || report["schema"] != OOS_SOURCE_SCHEMA
            || report["replay_code_version"] != replay::CAUSAL_REPLAY_VERSION
            || report["original_grid_selection_unchanged"] != true
            || report["selected_original_oos_semantic_reexecution_verified"] != true
            || report["full_original_grid_oos_semantic_reexecution_verified"] != false
            || report["oos_ranking_performed"] != false
            || report["selection_uses_holdout"] != false
            || report["trading_authority"] != false
        {
            return Err(invalid());
        }
        // Read-only, bounded source projection checks every inherited case
        // and its immutable typed scenario without replaying candle pages.
        graph_grid_oos_cost_stress::project(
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
        let cost_ref = CompareResultRef {
            job_id: required(&root, "source_cost_stress_job_id")?.to_owned(),
            result_id: required(&root, "source_cost_stress_artifact")?.to_owned(),
        };
        let oos = self.verified_oos_cost_stress_source(&cost_ref)?;
        let original_train_hash =
            okx_research::canonical_sha256(&oos.grid.frozen).map_err(|_| invalid())?;
        if root["source_grid_artifact"] != oos.grid.source_root_id
            || root["dataset_artifact"] != oos.grid.dataset_id
            || root["grid_input_artifact"] != oos.grid.grid_input_id
            || root["selection_artifact"] != oos.grid.selection_id
            || root["input_scenarios"] != serde_json::json!(oos.input_scenarios)
            || report["baseline_selection_hash"] != original_train_hash
            || report["baseline_holdout_result_hash"] != oos.original_selected_holdout_hash
            || report["frozen_selected_variant_id"]
                != serde_json::json!(oos.grid.frozen.selected_variant_id.as_deref())
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
        }
        let source_cases = report["scenarios"].as_array().ok_or_else(invalid)?;
        if source_cases.len() != oos.input_scenarios.len() {
            return Err(invalid());
        }
        let mut native_cases = Vec::with_capacity(source_cases.len());
        for (source, scenario) in source_cases.iter().zip(oos.input_scenarios.iter()) {
            if source["id"] != scenario.id
                || source["taker_fee_delta_bps"] != scenario.taker_fee_delta_bps
                || source["slippage_delta_bps"] != scenario.slippage_delta_bps
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            native_cases.push(GraphGridOosTemporalSourceCase {
                id: scenario.id.clone(),
                taker_fee_delta_bps: scenario.taker_fee_delta_bps,
                slippage_delta_bps: scenario.slippage_delta_bps,
                expected_holdout_result_hash: required(source, "holdout_result_hash")?.to_owned(),
            });
        }
        preflight_graph_grid_oos_temporal(
            &oos.grid.admission,
            &oos.grid.frozen,
            native_cases.len(),
        )?;
        Ok(VerifiedTemporalSource {
            source_job_id: reference.job_id.clone(),
            source_root_id: reference.result_id.clone(),
            oos,
            native_cases,
            source_oos_result_hash: required(report, "result_hash")?.to_owned(),
        })
    }

    pub(super) fn preflight_graph_grid_oos_temporal_attribution(
        &self,
        reference: &CompareResultRef,
    ) -> Result<(), String> {
        self.verified_graph_grid_oos_temporal_source(reference)
            .map(|_| ())
    }

    pub(super) async fn execute_graph_grid_oos_temporal_attribution(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridOosTemporalAttribution { source, .. } = request else {
            return Err("GRAPH_GRID_OOS_TEMPORAL_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel.clone(), move |token| {
                let verified = service.verified_graph_grid_oos_temporal_source(&source)?;
                let cancelled = || token.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let grid = &verified.oos.grid;
                let pinned = pinned_dataset::load_pinned_dataset(
                    &service.artifacts,
                    &grid.dataset_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &grid.instrument,
                        timeframe_ms: grid.timeframe_ms,
                        start_ms: grid.start_ms,
                        end_ms: grid.end_ms,
                    },
                )?;
                if !matches!(pinned.metadata.mechanics, replay::Mechanics::Spot)
                    || pinned.metadata.dataset_id != grid.dataset_id
                {
                    return Err(invalid());
                }
                let report = run_graph_grid_oos_temporal(
                    &pinned.bars,
                    &grid.execution,
                    &grid.admission,
                    &grid.frozen,
                    &verified.oos.original_selected_holdout_hash,
                    &verified.native_cases,
                    &cancelled,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "schema": ROOT_SCHEMA,
                        "kind": "graph_grid_oos_temporal_attribution",
                        "producer": service.producer,
                        "source_oos_cost_stress_job_id": verified.source_job_id,
                        "source_oos_cost_stress_artifact": verified.source_root_id,
                        "source_oos_result_hash": verified.source_oos_result_hash,
                        "source_cost_stress_artifact": verified.oos.cost_stress_root_id,
                        "source_grid_artifact": grid.source_root_id,
                        "selection_artifact": grid.selection_id,
                        "dataset_artifact": grid.dataset_id,
                        "report": report,
                        "original_grid_selection_unchanged": true,
                        "oos_ranking_performed": false,
                        "selection_uses_holdout": false,
                        "trading_authority": false,
                        "historical_publication_verified": false,
                        "statistical_significance_verified": false,
                    }))
                    .map(|pair| pair.0)
                    .map_err(|err| err.to_string())
            })
            .await
    }
}

/// The report is descriptive attribution of one continuous ledger, not an
/// independently fitted or reset portfolio for each window.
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
    const BAD: &str = "GRAPH_GRID_OOS_TEMPORAL_RESULT_INVALID";
    let report = &root["report"];
    if root["schema"] != ROOT_SCHEMA
        || root["kind"] != "graph_grid_oos_temporal_attribution"
        || root["original_grid_selection_unchanged"] != true
        || root["oos_ranking_performed"] != false
        || root["selection_uses_holdout"] != false
        || root["trading_authority"] != false
        || root["historical_publication_verified"] != false
        || root["statistical_significance_verified"] != false
        || report["schema"] != ROOT_SCHEMA
        || report["original_grid_selection_unchanged"] != true
        || report["oos_ranking_performed"] != false
        || report["selection_uses_holdout"] != false
        || report["temporal_attribution_reconciled"] != true
        || report["selected_original_oos_semantic_reexecution_verified"] != true
        || report["full_original_grid_oos_semantic_reexecution_verified"] != false
        || report["semantic_reexecution_verified"] != false
        || report["trading_authority"] != false
    {
        return Err(BAD.into());
    }
    let windows = report["windows"]
        .as_array()
        .filter(|rows| rows.len() == MAX_WINDOWS)
        .ok_or(BAD)?;
    let cases = report["scenarios"]
        .as_array()
        .filter(|rows| (1..=4).contains(&rows.len()))
        .ok_or(BAD)?;
    let mut expected = report["split_index"].as_u64().ok_or(BAD)?;
    for (index, window) in windows.iter().enumerate() {
        let start = window["start_bar_index"].as_u64().ok_or(BAD)?;
        let end = window["end_bar_index"].as_u64().ok_or(BAD)?;
        let rows = window["scenarios"].as_array().ok_or(BAD)?;
        if start != expected
            || end <= start
            || window["segment_index"].as_u64() != Some(index as u64)
            || window["bar_count"].as_u64() != Some(end - start)
            || rows.len() != cases.len()
            || window["baseline"]["pnl"]
                .as_f64()
                .is_none_or(|v| !v.is_finite())
            || window["baseline"]["trades"].as_u64().is_none()
            || window["baseline"]["fees"]
                .as_f64()
                .is_none_or(|v| !v.is_finite() || v < 0.0)
            || window["prefix_dataset_hash"].as_str().is_none()
            || window["segment_hash"].as_str().is_none()
        {
            return Err(BAD.into());
        }
        for (recorded, source) in rows.iter().zip(cases) {
            if recorded["id"] != source["id"]
                || recorded["pnl_delta_from_baseline"]
                    .as_f64()
                    .is_none_or(|v| !v.is_finite())
                || recorded["metrics"]["pnl"]
                    .as_f64()
                    .is_none_or(|v| !v.is_finite())
                || recorded["metrics"]["fees"]
                    .as_f64()
                    .is_none_or(|v| !v.is_finite() || v < 0.0)
                || recorded["metrics"]["trades"].as_u64().is_none()
            {
                return Err(BAD.into());
            }
        }
        expected = end;
    }
    if report["result_hash"].as_str().is_none()
        || report["baseline_execution_hash"].as_str().is_none()
        || report["baseline_holdout_result_hash"].as_str().is_none()
        || report["frozen_selected_variant_id"].as_str().is_none()
        || root["source_oos_cost_stress_artifact"].as_str().is_none()
        || root["source_oos_cost_stress_job_id"].as_str().is_none()
        || root["source_oos_result_hash"].as_str().is_none()
        || root["dataset_artifact"].as_str().is_none()
        || root["selection_artifact"].as_str().is_none()
    {
        return Err(BAD.into());
    }
    let metadata = json!({
        "job_id":job_id,
        "artifact":root_id,
        "expires_at_ms":expires_at_ms,
        "source_oos_cost_stress_artifact":root["source_oos_cost_stress_artifact"],
        "source_oos_result_hash":root["source_oos_result_hash"],
        "selection_artifact":root["selection_artifact"],
        "dataset_artifact":root["dataset_artifact"],
        "frozen_selected_variant_id":report["frozen_selected_variant_id"],
        "split_index":report["split_index"],
        "result_hash":report["result_hash"],
        "baseline_execution_hash":report["baseline_execution_hash"],
        "temporal_attribution_reconciled":true,
        "window_ledger_mode":"partition_continuous_holdout_equity_and_trades",
        "oos_ranking_performed":false,
        "selection_uses_holdout":false,
        "trading_authority":false,
    });
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return Ok(json!({
            "view":"summary","metadata":metadata,"windows":windows,
            "returned_rows":windows.len(),"total_rows":windows.len(),"next_cursor":null,
        }));
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        // Archived reports remain readable without running an old ledger
        // through a different numerical kernel. Verify the content-addressed
        // source chain, but explicitly decline today's semantic proof.
        let recorded_version = required(report, "replay_code_version")?;
        if recorded_version != replay::CAUSAL_REPLAY_VERSION {
            let source_id = required(root, "source_oos_cost_stress_artifact")?;
            let source_job_id = required(root, "source_oos_cost_stress_job_id")?;
            let source_job = service.jobs.get(source_job_id)?;
            if source_job.state != jobs::State::Completed
                || source_job.artifact.as_deref() != Some(source_id)
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            let source: Value = result::read_verified_result(&service.artifacts, source_id)?;
            if source["schema"] != OOS_SOURCE_SCHEMA
                || source["kind"] != "graph_grid_oos_cost_stress"
                || source["report"]["replay_code_version"] != recorded_version
                || source["report"]["result_hash"] != root["source_oos_result_hash"]
                || source["report"]["baseline_holdout_result_hash"]
                    != report["baseline_holdout_result_hash"]
                || source["report"]["frozen_selected_variant_id"]
                    != report["frozen_selected_variant_id"]
                || source["report"]["frozen_selected_graph_hash"]
                    != report["frozen_selected_graph_hash"]
                || source["report"]["split_index"] != report["split_index"]
                || source["source_cost_stress_artifact"] != root["source_cost_stress_artifact"]
                || source["selection_artifact"] != root["selection_artifact"]
                || source["dataset_artifact"] != root["dataset_artifact"]
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            graph_grid_oos_cost_stress::project(
                service,
                source_job_id,
                source_id,
                source_job.expires_at_ms,
                &source,
                None,
                3,
                ResearchResultView::Summary,
                &[],
            )?;
            graph_grid_oos_cost_stress::verify_archived_oos_source(
                service,
                &source,
                &source["report"],
                recorded_version,
            )?;
            let source_cases = source["report"]["scenarios"].as_array().ok_or(BAD)?;
            if source_cases.len() != cases.len() {
                return Err(BAD.into());
            }
            for (derived, original) in cases.iter().zip(source_cases) {
                if derived["id"] != original["id"]
                    || derived["taker_fee_delta_bps"] != original["taker_fee_delta_bps"]
                    || derived["slippage_delta_bps"] != original["slippage_delta_bps"]
                    || derived["expected_holdout_result_hash"] != original["holdout_result_hash"]
                {
                    return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
                }
            }
            return Ok(json!({
                "schema":"okx.research.graph-grid-oos-temporal-export/v1",
                "view":"export","job_id":job_id,"result_id":root_id,
                "source_oos_cost_stress_artifact":source_id,
                "source_oos_result_hash":root["source_oos_result_hash"],
                "selection_artifact":root["selection_artifact"],
                "dataset_artifact":root["dataset_artifact"],
                "frozen_selected_variant_id":report["frozen_selected_variant_id"],
                "result_hash":report["result_hash"],"total_rows":windows.len(),
                "integrity":{
                    "quality":"not_verified","checksums_verified":true,
                    "source_manifest_verified":true,
                    "frozen_train_selection_verified":false,
                    "original_train_selection_lineage_verified":true,
                    "continuous_holdout_attribution_reconciled":false,
                    "selected_original_oos_semantic_reexecution_verified":false,
                    "full_original_grid_oos_semantic_reexecution_verified":false,
                    "semantic_reexecution_verified":false,
                    "semantic_reexecution_scope":"frozen_winner_continuous_oos_temporal_attribution_only",
                    "reason_code":"REPLAY_VERSION_UNSUPPORTED",
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                },
                "side_effects":"none","trading_authority":false,
            }));
        }
        let reference = CompareResultRef {
            job_id: required(root, "source_oos_cost_stress_job_id")?.to_owned(),
            result_id: required(root, "source_oos_cost_stress_artifact")?.to_owned(),
        };
        let checked = service.verified_graph_grid_oos_temporal_source(&reference)?;
        if root["source_oos_result_hash"] != checked.source_oos_result_hash
            || root["dataset_artifact"] != checked.oos.grid.dataset_id
            || root["selection_artifact"] != checked.oos.grid.selection_id
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
        }
        const PROOF_BARS: u64 = 8192;
        const PROOF_WORK: u64 = 65536;
        let grid = &checked.oos.grid;
        let winner = grid.frozen.selected_variant_id.as_deref().ok_or(BAD)?;
        let selected = grid
            .admission
            .candidates()
            .iter()
            .find(|candidate| candidate.variant_id() == winner)
            .ok_or(BAD)?;
        let bars = grid.admission.declared_bars();
        let compiled = okx_analysis::query_plan::CheckedComposition::compile(
            selected.graph().graph.clone(),
            bars,
        )
        .map_err(|_| BAD)?;
        let selected_work = compiled.estimated_work_units(bars).map_err(|_| BAD)?;
        let factor = (checked.native_cases.len() as u64).checked_add(1);
        // Match native preflight: one ledger-attribution pass per replay and
        // three fixed prefix-hash passes beyond full replay and train work.
        let total_work = factor.and_then(|count| {
            let attribution_work = bars.checked_mul(count)?;
            let prefix_work = bars.checked_mul(3)?;
            selected_work
                .checked_mul(count)?
                .checked_add(grid.admission.declared_work_units())?
                .checked_add(attribution_work)?
                .checked_add(prefix_work)
        });
        let proof_ready = bars <= PROOF_BARS
            && total_work.is_some_and(|work| work <= PROOF_WORK)
            && report["replay_code_version"] == replay::CAUSAL_REPLAY_VERSION;
        let semantic = if proof_ready {
            let pinned = pinned_dataset::load_pinned_dataset(
                &service.artifacts,
                &grid.dataset_id,
                &pinned_dataset::PinnedExpected {
                    instrument: &grid.instrument,
                    timeframe_ms: grid.timeframe_ms,
                    start_ms: grid.start_ms,
                    end_ms: grid.end_ms,
                },
            )?;
            let rerun = run_graph_grid_oos_temporal(
                &pinned.bars,
                &grid.execution,
                &grid.admission,
                &grid.frozen,
                &checked.oos.original_selected_holdout_hash,
                &checked.native_cases,
                &|| false,
            )?;
            if serde_json::to_value(rerun).map_err(|_| BAD)? != *report {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SEMANTIC_MISMATCH".into());
            }
            true
        } else {
            false
        };
        return Ok(json!({
            "schema":"okx.research.graph-grid-oos-temporal-export/v1",
            "view":"export","job_id":job_id,"result_id":root_id,
            "source_oos_cost_stress_artifact":checked.source_root_id,
            "source_oos_result_hash":checked.source_oos_result_hash,
            "selection_artifact":grid.selection_id,
            "dataset_artifact":grid.dataset_id,
            "frozen_selected_variant_id":report["frozen_selected_variant_id"],
            "result_hash":report["result_hash"],
            "total_rows":windows.len(),
            "integrity":{
                "quality":if semantic {"partial"} else {"not_verified"},
                "checksums_verified":true,
                "source_manifest_verified":true,
                "frozen_train_selection_verified":true,
                "continuous_holdout_attribution_reconciled":true,
                "selected_original_oos_semantic_reexecution_verified":semantic,
                "full_original_grid_oos_semantic_reexecution_verified":false,
                "semantic_reexecution_verified":semantic,
                "semantic_reexecution_scope":"frozen_winner_continuous_oos_temporal_attribution_only",
                "reason_code":if semantic {Value::Null} else if report["replay_code_version"]!=replay::CAUSAL_REPLAY_VERSION {
                    json!("REPLAY_VERSION_UNSUPPORTED")
                } else {json!("REEXECUTION_BUDGET_EXCEEDED")},
                "historical_publication_verified":false,
                "statistical_significance_verified":false,
            },
            "side_effects":"none","trading_authority":false,
        }));
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_OOS_TEMPORAL_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |c| c.offset);
    if offset >= windows.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit)
        .min(MAX_WINDOWS)
        .min(windows.len() - offset);
    let rows = windows[offset..offset + count].to_vec();
    let next_cursor = if offset + count < windows.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = json!({
        "view":"variants","metadata":metadata,"rows":rows,
        "returned_rows":rows.len(),"total_rows":windows.len(),"next_cursor":next_cursor,
    });
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_OOS_TEMPORAL_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
