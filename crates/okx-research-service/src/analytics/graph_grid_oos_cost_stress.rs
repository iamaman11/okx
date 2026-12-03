//! Derived OOS cost stress of the ORIGINAL train-selected GraphGrid variant.
//!
//! The source is one completed immutable train-only cost-stress job: its
//! scenarios, selected graph and dataset are never accepted from new mutable
//! request fields. OOS is replayed for diagnosis, NEVER for selection.
use super::*;
use okx_research::{
    canonical_sha256,
    graph_grid::{preflight_graph_grid_oos_cost_stress, run_graph_grid_oos_cost_stress},
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-oos-cost-stress/v1";
pub(super) const TRAIN_STRESS_SCHEMA: &str = "okx.research.graph-grid-cost-stress/v1";
const MAX_PAGE: usize = 4;
const MAX_RESPONSE_BYTES: usize = 10_240;

fn invalid() -> String {
    "GRAPH_GRID_OOS_COST_STRESS_SOURCE_INVALID".into()
}

fn required<'a>(data: &'a Value, key: &str) -> Result<&'a str, String> {
    data[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

pub(super) struct VerifiedOosSource {
    pub(super) cost_stress_job_id: String,
    pub(super) cost_stress_root_id: String,
    pub(super) grid: graph_grid_cost_stress::VerifiedSource,
    pub(super) input_scenarios: Vec<GraphGridCostScenario>,
    pub(super) original_selected_holdout_hash: String,
}

/// Historical OOS evidence remains structurally readable after the native
/// replay version advances. All referenced manifests and variant leaves are
/// address-verified, but *none* of the archived scores is replayed with a
/// different kernel or advertised as a current-version semantic proof.
pub(super) fn verify_archived_oos_source(
    service: &AnalyticsService,
    root: &Value,
    report: &Value,
    recorded_version: &str,
) -> Result<(), String> {
    let source = CompareResultRef {
        job_id: required(root, "source_cost_stress_job_id")?.to_owned(),
        result_id: required(root, "source_cost_stress_artifact")?.to_owned(),
    };
    let job = service.jobs.get(&source.job_id)?;
    if job.state != jobs::State::Completed
        || job.artifact.as_deref() != Some(source.result_id.as_str())
    {
        return Err("GRAPH_GRID_OOS_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH".into());
    }
    let stress: Value = result::read_verified_result(&service.artifacts, &source.result_id)?;
    if stress["schema"] != TRAIN_STRESS_SCHEMA
        || stress["kind"] != "graph_grid_cost_stress"
        || stress["trading_authority"] != false
        || stress["selection_uses_holdout"] != false
        || stress["report"]["schema"] != TRAIN_STRESS_SCHEMA
        || stress["report"]["replay_code_version"] != recorded_version
        || stress["report"]["no_holdout_inputs_used"] != true
        || stress["report"]["baseline_selection_hash"] != report["baseline_selection_hash"]
        || stress["report"]["split_index"] != report["split_index"]
        || stress["report"]["baseline_selected_variant_id"] != report["frozen_selected_variant_id"]
        || stress["input_scenarios"] != root["input_scenarios"]
        || stress["source_grid_artifact"] != root["source_grid_artifact"]
        || stress["selection_artifact"] != root["selection_artifact"]
        || stress["dataset_artifact"] != root["dataset_artifact"]
    {
        return Err(invalid());
    }
    graph_grid_cost_stress::project(
        service,
        &source.job_id,
        &source.result_id,
        job.expires_at_ms,
        &stress,
        None,
        4,
        ResearchResultView::Summary,
        &[],
    )?;
    let grid_ref = CompareResultRef {
        job_id: required(&stress, "source_job_id")?.to_owned(),
        result_id: required(&stress, "source_grid_artifact")?.to_owned(),
    };
    let grid_job = service.jobs.get(&grid_ref.job_id)?;
    if grid_job.state != jobs::State::Completed
        || grid_job.artifact.as_deref() != Some(grid_ref.result_id.as_str())
    {
        return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
    }
    let grid = result::read_graph_grid_manifest(&service.artifacts, &grid_ref.result_id)?;
    result::require_grid_lineage(&service.artifacts, &grid_job, &grid)?;
    if Some(grid.selection_artifact.as_str()) != root["selection_artifact"].as_str()
        || Some(grid.experiment_artifact.as_str()) != stress["grid_input_artifact"].as_str()
        || Some(grid.dataset_artifact.as_str()) != root["dataset_artifact"].as_str()
        || Some(grid.dataset_hash.as_str()) != report["baseline_holdout_dataset_hash"].as_str()
    {
        return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
    }
    let selection = graph_grid_selection::verify_grid_train_selection(&service.artifacts, &grid)?;
    if selection
        .selected
        .as_ref()
        .map(|selected| selected.variant_id.as_str())
        != report["frozen_selected_variant_id"].as_str()
        || Some(selection.common_train.split_index as u64) != report["split_index"].as_u64()
        || Some(selection.common_train.train_dataset_hash.as_str())
            != stress["report"]["train_dataset_hash"].as_str()
    {
        return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
    }
    let count = selection.candidates.len();
    let mut found_selected = false;
    for index in 0..count {
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &grid,
            index,
        )?;
        if lineage.leaf.code_version != recorded_version {
            return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
        }
        if report["frozen_selected_variant_id"].as_str() == Some(lineage.variant_id.as_str()) {
            if found_selected
                || selection
                    .selected
                    .as_ref()
                    .map(|selected| selected.leaf_result.as_str())
                    != Some(lineage.leaf_id.as_str())
                || report["frozen_selected_graph_hash"].as_str()
                    != Some(lineage.graph_hash.as_str())
                || Some(lineage.leaf.hash.as_str())
                    != report["baseline_holdout_result_hash"].as_str()
                || lineage
                    .leaf
                    .graph_oos
                    .as_ref()
                    .map(|oos| oos.holdout.result_hash.as_str())
                    != report["baseline_holdout_result_hash"].as_str()
            {
                return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
            }
            found_selected = true;
        }
    }
    if !found_selected {
        return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
    }
    Ok(())
}

impl AnalyticsService {
    pub(super) fn verified_oos_cost_stress_source(
        &self,
        reference: &CompareResultRef,
    ) -> Result<VerifiedOosSource, String> {
        let job = self.jobs.get(&reference.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(reference.result_id.as_str())
        {
            return Err("GRAPH_GRID_OOS_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root: Value = result::read_verified_result(&self.artifacts, &reference.result_id)?;
        if root["schema"] != TRAIN_STRESS_SCHEMA
            || root["kind"] != "graph_grid_cost_stress"
            || root["trading_authority"] != false
            || root["selection_uses_holdout"] != false
            || root["historical_publication_verified"] != false
            || root["statistical_significance_verified"] != false
            || root["report"]["schema"] != TRAIN_STRESS_SCHEMA
            || root["report"]["no_holdout_inputs_used"] != true
            || root["report"]["replay_code_version"] != replay::CAUSAL_REPLAY_VERSION
        {
            return Err(invalid());
        }
        let input_scenarios: Vec<GraphGridCostScenario> =
            serde_json::from_value(root["input_scenarios"].clone()).map_err(|_| invalid())?;
        // Reuse the existing bounded shape/candidate/ID validation for every
        // train scenario; this read never invokes an expensive native replay.
        graph_grid_cost_stress::project(
            self,
            &reference.job_id,
            &reference.result_id,
            job.expires_at_ms,
            &root,
            None,
            4,
            ResearchResultView::Summary,
            &[],
        )?;
        let grid_ref = CompareResultRef {
            job_id: required(&root, "source_job_id")?.to_owned(),
            result_id: required(&root, "source_grid_artifact")?.to_owned(),
        };
        let grid = self.verified_grid_stress_source(&grid_ref, &input_scenarios)?;
        let frozen_sha = canonical_sha256(&grid.frozen).map_err(|_| invalid())?;
        if root["selection_artifact"] != grid.selection_id
            || root["grid_input_artifact"] != grid.grid_input_id
            || root["dataset_artifact"] != grid.dataset_id
            || root["report"]["baseline_selection_hash"] != frozen_sha
            || root["report"]["baseline_selected_variant_id"]
                != serde_json::json!(grid.frozen.selected_variant_id.as_deref())
            || root["report"]["train_dataset_hash"] != grid.frozen.train_dataset_hash
        {
            return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
        }
        // Refuse no-selection before data pages, job admission or OOS replay.
        let selected_id = grid
            .frozen
            .selected_variant_id
            .as_deref()
            .ok_or("GRAPH_GRID_OOS_COST_STRESS_NO_SELECTED_VARIANT")?;
        let selected_index = grid
            .admission
            .candidates()
            .iter()
            .position(|candidate| candidate.variant_id() == selected_id)
            .ok_or_else(invalid)?;
        preflight_graph_grid_oos_cost_stress(&grid.admission, &grid.frozen, input_scenarios.len())?;
        let grid_root = result::read_graph_grid_manifest(&self.artifacts, &grid.source_root_id)?;
        let selected_leaf = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &self.artifacts,
            &grid_root,
            selected_index,
        )?;
        let original_selected_holdout_hash = selected_leaf
            .leaf
            .graph_oos
            .as_ref()
            .ok_or_else(invalid)?
            .holdout
            .result_hash
            .clone();
        if selected_leaf.variant_id != selected_id
            || selected_leaf.graph_hash != grid.admission.candidates()[selected_index].graph_hash()
            || selected_leaf.leaf.hash != original_selected_holdout_hash
        {
            return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
        }
        Ok(VerifiedOosSource {
            cost_stress_job_id: reference.job_id.clone(),
            cost_stress_root_id: reference.result_id.clone(),
            grid,
            input_scenarios,
            original_selected_holdout_hash,
        })
    }

    pub(super) fn preflight_graph_grid_oos_cost_stress(
        &self,
        source: &CompareResultRef,
    ) -> Result<(), String> {
        self.verified_oos_cost_stress_source(source).map(|_| ())
    }

    pub(super) async fn execute_graph_grid_oos_cost_stress(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridOosCostStress { source, .. } = request else {
            return Err("GRAPH_GRID_OOS_COST_STRESS_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel.clone(), move |token| {
                let source = service.verified_oos_cost_stress_source(&source)?;
                let cancelled = || token.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let pinned = pinned_dataset::load_pinned_dataset(
                    &service.artifacts,
                    &source.grid.dataset_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &source.grid.instrument,
                        timeframe_ms: source.grid.timeframe_ms,
                        start_ms: source.grid.start_ms,
                        end_ms: source.grid.end_ms,
                    },
                )?;
                if !matches!(pinned.metadata.mechanics, replay::Mechanics::Spot)
                    || pinned.metadata.dataset_id != source.grid.dataset_id
                {
                    return Err(invalid());
                }
                let native_cases = source
                    .input_scenarios
                    .iter()
                    .map(|scenario| okx_research::graph_grid::GraphGridCostScenario {
                        id: scenario.id.clone(),
                        taker_fee_delta_bps: scenario.taker_fee_delta_bps,
                        slippage_delta_bps: scenario.slippage_delta_bps,
                    })
                    .collect::<Vec<_>>();
                let report = run_graph_grid_oos_cost_stress(
                    &pinned.bars,
                    &source.grid.execution,
                    &source.grid.admission,
                    &source.grid.frozen,
                    &source.original_selected_holdout_hash,
                    &native_cases,
                    &cancelled,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "schema":ROOT_SCHEMA,
                        "kind":"graph_grid_oos_cost_stress",
                        "producer":service.producer,
                        "source_cost_stress_job_id":source.cost_stress_job_id,
                        "source_cost_stress_artifact":source.cost_stress_root_id,
                        "source_grid_artifact":source.grid.source_root_id,
                        "grid_input_artifact":source.grid.grid_input_id,
                        "dataset_artifact":source.grid.dataset_id,
                        "selection_artifact":source.grid.selection_id,
                        "input_scenarios":source.input_scenarios,
                        "report":report,
                        "original_grid_selection_unchanged":true,
                        "selection_uses_holdout":false,
                        "oos_ranking_performed":false,
                        "historical_publication_verified":false,
                        "statistical_significance_verified":false,
                        "trading_authority":false,
                    }))
                    .map(|pair| pair.0)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

/// Bounded, signed readback of one frozen winner under OOS cost scenarios.
/// A successful semantic export reruns precisely this winner and its original
/// baseline; it never ranks competing variants by their holdout scores.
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
    const BAD: &str = "GRAPH_GRID_OOS_COST_STRESS_RESULT_INVALID";
    let report = &root["report"];
    if root["schema"] != ROOT_SCHEMA
        || root["kind"] != "graph_grid_oos_cost_stress"
        || root["original_grid_selection_unchanged"] != true
        || root["selection_uses_holdout"] != false
        || root["oos_ranking_performed"] != false
        || root["trading_authority"] != false
        || root["historical_publication_verified"] != false
        || root["statistical_significance_verified"] != false
        || report["schema"] != ROOT_SCHEMA
        || report["original_grid_selection_unchanged"] != true
        || report["selection_uses_holdout"] != false
        || report["oos_ranking_performed"] != false
        || report["selected_original_oos_semantic_reexecution_verified"] != true
        || report["full_original_grid_oos_semantic_reexecution_verified"] != false
        || report["semantic_reexecution_verified"] != false
        || report["trading_authority"] != false
        || report["historical_publication_verified"] != false
        || report["statistical_significance_verified"] != false
    {
        return Err(BAD.into());
    }
    let cases = report["scenarios"]
        .as_array()
        .filter(|cases| (1..=4).contains(&cases.len()))
        .ok_or(BAD)?;
    let inputs: Vec<GraphGridCostScenario> =
        serde_json::from_value(root["input_scenarios"].clone()).map_err(|_| BAD)?;
    if inputs.len() != cases.len()
        || report["frozen_selected_variant_id"].as_str().is_none()
        || report["frozen_selected_graph_hash"].as_str().is_none()
        || report["baseline_holdout_result_hash"].as_str().is_none()
        || report["baseline_holdout_dataset_hash"].as_str().is_none()
        || report["baseline_selection_hash"].as_str().is_none()
        || report["result_hash"].as_str().is_none()
        || root["source_cost_stress_job_id"].as_str().is_none()
        || root["source_cost_stress_artifact"].as_str().is_none()
        || root["source_grid_artifact"].as_str().is_none()
        || root["selection_artifact"].as_str().is_none()
        || root["dataset_artifact"].as_str().is_none()
    {
        return Err(BAD.into());
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut pairs = std::collections::BTreeSet::new();
    for (input, case) in inputs.iter().zip(cases) {
        if case["id"].as_str() != Some(input.id.as_str())
            || case["taker_fee_delta_bps"].as_u64() != Some(u64::from(input.taker_fee_delta_bps))
            || case["slippage_delta_bps"].as_u64() != Some(u64::from(input.slippage_delta_bps))
            || (input.taker_fee_delta_bps == 0 && input.slippage_delta_bps == 0)
            || input.taker_fee_delta_bps > 1000
            || input.slippage_delta_bps > 1000
            || !ids.insert(&input.id)
            || !pairs.insert((input.taker_fee_delta_bps, input.slippage_delta_bps))
            || case["effective_taker_fee_bps"]
                .as_f64()
                .is_none_or(|x| !x.is_finite())
            || case["effective_slippage_bps"]
                .as_f64()
                .is_none_or(|x| !x.is_finite())
            || case["holdout_result_hash"].as_str().is_none()
            || case["holdout_dataset_hash"].as_str().is_none()
            || case["scenario_hash"].as_str().is_none()
            || case["holdout_summary"].as_object().is_none()
        {
            return Err(BAD.into());
        }
    }
    let metadata = json!({
        "job_id":job_id,
        "artifact":root_id,
        "expires_at_ms":expires_at_ms,
        "source_cost_stress_artifact":root["source_cost_stress_artifact"],
        "source_grid_artifact":root["source_grid_artifact"],
        "dataset_artifact":root["dataset_artifact"],
        "selection_artifact":root["selection_artifact"],
        "frozen_selected_variant_id":report["frozen_selected_variant_id"],
        "frozen_selected_graph_hash":report["frozen_selected_graph_hash"],
        "split_index":report["split_index"],
        "result_hash":report["result_hash"],
        "selection_uses_holdout":false,
        "oos_ranking_performed":false,
        "trading_authority":false,
    });
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let recorded_version = required(report, "replay_code_version")?;
        if recorded_version != replay::CAUSAL_REPLAY_VERSION {
            verify_archived_oos_source(service, root, report, recorded_version)?;
            return Ok(json!({
                "schema":"okx.research.graph-grid-oos-cost-stress-export/v1",
                "view":"export",
                "job_id":job_id,
                "result_id":root_id,
                "source_cost_stress_artifact":root["source_cost_stress_artifact"],
                "source_grid_artifact":root["source_grid_artifact"],
                "selection_artifact":root["selection_artifact"],
                "dataset_artifact":root["dataset_artifact"],
                "frozen_selected_variant_id":report["frozen_selected_variant_id"],
                "baseline_holdout_result_hash":report["baseline_holdout_result_hash"],
                "result_hash":report["result_hash"],
                "total_rows":cases.len(),
                "integrity":{
                    "quality":"not_verified",
                    "checksums_verified":true,
                    "source_manifest_verified":true,
                    "frozen_train_selection_verified":false,
                    "original_train_selection_lineage_verified":true,
                    "selected_original_oos_semantic_reexecution_verified":false,
                    "full_original_grid_oos_semantic_reexecution_verified":false,
                    "semantic_reexecution_verified":false,
                    "semantic_reexecution_scope":"frozen_selected_graph_oos_cost_scenarios_only",
                    "reason_code":"REPLAY_VERSION_UNSUPPORTED",
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                },
                "side_effects":"none",
                "trading_authority":false,
            }));
        }
        let reference = CompareResultRef {
            job_id: required(root, "source_cost_stress_job_id")?.to_owned(),
            result_id: required(root, "source_cost_stress_artifact")?.to_owned(),
        };
        let checked = service.verified_oos_cost_stress_source(&reference)?;
        if root["source_grid_artifact"] != checked.grid.source_root_id
            || root["selection_artifact"] != checked.grid.selection_id
            || root["dataset_artifact"] != checked.grid.dataset_id
        {
            return Err("GRAPH_GRID_OOS_COST_STRESS_SOURCE_MISMATCH".into());
        }
        const PROOF_BARS_LIMIT: u64 = 8_192;
        const PROOF_WORK_LIMIT: u64 = 65_536;
        let winner = checked
            .grid
            .frozen
            .selected_variant_id
            .as_deref()
            .ok_or(BAD)?;
        let selected = checked
            .grid
            .admission
            .candidates()
            .iter()
            .find(|candidate| candidate.variant_id() == winner)
            .ok_or(BAD)?;
        let declaration = checked.grid.admission.declared_bars();
        let checked_graph = okx_analysis::query_plan::CheckedComposition::compile(
            selected.graph().graph.clone(),
            declaration,
        )
        .map_err(|_| BAD)?;
        let selected_work = checked_graph
            .estimated_work_units(declaration)
            .map_err(|_| BAD)?;
        let work = selected_work
            .checked_mul(1 + inputs.len() as u64)
            .and_then(|cost| cost.checked_add(checked.grid.admission.declared_work_units()));
        let proof_ready = declaration <= PROOF_BARS_LIMIT
            && work.is_some_and(|work| work <= PROOF_WORK_LIMIT)
            && report["replay_code_version"] == replay::CAUSAL_REPLAY_VERSION;
        let semantic_reexecution_verified = if proof_ready {
            let pinned = pinned_dataset::load_pinned_dataset(
                &service.artifacts,
                &checked.grid.dataset_id,
                &pinned_dataset::PinnedExpected {
                    instrument: &checked.grid.instrument,
                    timeframe_ms: checked.grid.timeframe_ms,
                    start_ms: checked.grid.start_ms,
                    end_ms: checked.grid.end_ms,
                },
            )?;
            let native_cases = checked
                .input_scenarios
                .iter()
                .map(|case| okx_research::graph_grid::GraphGridCostScenario {
                    id: case.id.clone(),
                    taker_fee_delta_bps: case.taker_fee_delta_bps,
                    slippage_delta_bps: case.slippage_delta_bps,
                })
                .collect::<Vec<_>>();
            let recomputed = run_graph_grid_oos_cost_stress(
                &pinned.bars,
                &checked.grid.execution,
                &checked.grid.admission,
                &checked.grid.frozen,
                &checked.original_selected_holdout_hash,
                &native_cases,
                &|| false,
            )?;
            if serde_json::to_value(recomputed).map_err(|_| BAD)? != *report {
                return Err("GRAPH_GRID_OOS_COST_STRESS_SEMANTIC_MISMATCH".into());
            }
            true
        } else {
            false
        };
        return Ok(json!({
            "schema":"okx.research.graph-grid-oos-cost-stress-export/v1",
            "view":"export",
            "job_id":job_id,
            "result_id":root_id,
            "source_cost_stress_artifact":checked.cost_stress_root_id,
            "source_grid_artifact":checked.grid.source_root_id,
            "selection_artifact":checked.grid.selection_id,
            "dataset_artifact":checked.grid.dataset_id,
            "frozen_selected_variant_id":report["frozen_selected_variant_id"],
            "baseline_holdout_result_hash":report["baseline_holdout_result_hash"],
            "result_hash":report["result_hash"],
            "total_rows":cases.len(),
            "integrity":{
                "quality":if semantic_reexecution_verified {"partial"} else {"not_verified"},
                "checksums_verified":true,
                "source_manifest_verified":true,
                "frozen_train_selection_verified":true,
                "selected_original_oos_semantic_reexecution_verified":true,
                "full_original_grid_oos_semantic_reexecution_verified":false,
                "semantic_reexecution_verified":semantic_reexecution_verified,
                "semantic_reexecution_scope":"frozen_selected_graph_oos_cost_scenarios_only",
                "reason_code":if semantic_reexecution_verified {Value::Null}
                    else if report["replay_code_version"] != replay::CAUSAL_REPLAY_VERSION {
                        json!("REPLAY_VERSION_UNSUPPORTED")
                    } else {json!("REEXECUTION_BUDGET_EXCEEDED")},
                "historical_publication_verified":false,
                "statistical_significance_verified":false,
            },
            "side_effects":"none",
            "trading_authority":false,
        }));
    }
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return Ok(json!({
            "view":"summary",
            "metadata":metadata,
            "baseline":{
                "holdout_result_hash":report["baseline_holdout_result_hash"],
                "holdout_dataset_hash":report["baseline_holdout_dataset_hash"],
                "holdout_summary":report["baseline_holdout_summary"],
            },
            "scenarios":cases,
            "returned_rows":cases.len(),
            "total_rows":cases.len(),
            "next_cursor":null,
        }));
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_OOS_COST_STRESS_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= cases.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit).min(MAX_PAGE).min(cases.len() - offset);
    let rows = cases[offset..offset + count]
        .iter()
        .map(|case| {
            json!({
                "scenario_id":case["id"],
                "frozen_selected_variant_id":report["frozen_selected_variant_id"],
                "holdout_result_hash":case["holdout_result_hash"],
                "holdout_dataset_hash":case["holdout_dataset_hash"],
                "holdout_summary":case["holdout_summary"],
                "pnl_delta_from_baseline":case["pnl_delta_from_baseline"],
                "sharpe_delta_from_baseline":case["sharpe_delta_from_baseline"],
                "max_drawdown_delta_from_baseline":case["max_drawdown_delta_from_baseline"],
                "trades_delta_from_baseline":case["trades_delta_from_baseline"],
                "scenario_hash":case["scenario_hash"],
            })
        })
        .collect::<Vec<_>>();
    let next_cursor = if offset + count < cases.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = json!({
        "view":"variants","metadata":metadata,"rows":rows,
        "returned_rows":rows.len(),"total_rows":cases.len(),
        "next_cursor":next_cursor,
    });
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_OOS_COST_STRESS_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
