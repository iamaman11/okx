//! Derived, immutable GraphGrid cost stress over a completed v2 grid.
//!
//! The source job, grid input, common train selection and pinned candles must
//! all agree before an independent Research CPU lease can replay scenarios.
//! Neither the original winner nor its holdout data influence stress ranks.
use super::*;
use okx_research::{
    graph_grid::{
        GraphGridAdmission, GraphGridTrainCandidate, GraphGridTrainSelection, preflight_graph_grid,
        preflight_graph_grid_cost_stress, run_graph_grid_cost_stress,
    },
    graph_signal::GraphSignalSpec,
};
use okx_research_protocol::strategy_contract::GraphVariant;

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-cost-stress/v1";
pub(super) const SOURCE_SCHEMA: &str = "okx.research.graph-grid/v2";
const INPUT_SCHEMA: &str = "okx.research.graph-grid-input/v2";
const RESULT_PAGE_SIZE: usize = 8;
const RESULT_MAX_BYTES: usize = 10_240;

fn invalid() -> String {
    "GRAPH_GRID_COST_STRESS_SOURCE_INVALID".into()
}

fn sha256_field(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        id.len() == 71
            && id.starts_with("sha256:")
            && id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn field_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

fn field_usize(value: &Value, field: &str) -> Result<usize, String> {
    value[field]
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .ok_or_else(invalid)
}

fn frozen_selection(report: &Value) -> Result<GraphGridTrainSelection, String> {
    let common = &report["common_train"];
    let ranked = report["candidates"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|candidate| {
            let rank = candidate["rank"]
                .as_u64()
                .map(|rank| usize::try_from(rank).map_err(|_| invalid()))
                .transpose()?;
            Ok(GraphGridTrainCandidate {
                variant_id: field_str(candidate, "variant_id")?.to_owned(),
                graph_hash: field_str(candidate, "graph_hash")?.to_owned(),
                sharpe: candidate["sharpe"]
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(invalid)?,
                turnover: candidate["turnover"]
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(invalid)?,
                trades: field_usize(candidate, "trades")?,
                train_result_hash: field_str(candidate, "train_result_hash")?.to_owned(),
                eligible: candidate["eligible"].as_bool().ok_or_else(invalid)?,
                rank,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(GraphGridTrainSelection {
        common_train_start: field_usize(common, "start_index")?,
        split_index: field_usize(common, "split_index")?,
        train_dataset_hash: field_str(common, "train_dataset_hash")?.to_owned(),
        ranked,
        selected_variant_id: report["selected"]["variant_id"].as_str().map(str::to_owned),
        no_selection_reason: report["no_selection_reason"].as_str().map(str::to_owned),
    })
}

pub(super) struct VerifiedSource {
    pub(super) source_job_id: String,
    pub(super) source_root_id: String,
    pub(super) grid_input_id: String,
    pub(super) dataset_id: String,
    pub(super) selection_id: String,
    pub(super) execution: replay::ReplayExecution,
    pub(super) frozen: GraphGridTrainSelection,
    pub(super) admission: GraphGridAdmission,
    pub(super) instrument: String,
    pub(super) timeframe_ms: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
}

/// Historical stress evidence stays readable after a future native replay
/// version bump. This is *structural* SHA-bound lineage verification only:
/// never attempt a current-kernel semantic replay of an old baseline.
fn verify_archived_stress_source(
    service: &AnalyticsService,
    source: &CompareResultRef,
    root: &Value,
    expected_replay_version: &str,
) -> Result<(), String> {
    let job = service.jobs.get(&source.job_id)?;
    if job.state != jobs::State::Completed
        || job.artifact.as_deref() != Some(source.result_id.as_str())
    {
        return Err("GRAPH_GRID_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH".into());
    }
    let grid: Value = result::read_verified_result(&service.artifacts, &source.result_id)?;
    result::require_named_lineage(&service.artifacts, &job, &grid)?;
    if grid["schema"] != SOURCE_SCHEMA
        || grid["kind"] != "graph_grid"
        || grid["trading_authority"] != false
        || root["selection_artifact"] != grid["selection_artifact"]
        || root["grid_input_artifact"] != grid["experiment_artifact"]
        || root["dataset_artifact"] != grid["dataset_artifact"]
    {
        return Err("GRAPH_GRID_COST_STRESS_SOURCE_MISMATCH".into());
    }
    let selection = graph_grid_selection::verify_grid_train_selection(&service.artifacts, &grid)?;
    let count = selection["candidates"]
        .as_array()
        .ok_or_else(invalid)?
        .len();
    for index in 0..count {
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &grid,
            index,
        )?;
        if lineage.leaf["code_version"] != expected_replay_version {
            return Err("GRAPH_GRID_COST_STRESS_SOURCE_MISMATCH".into());
        }
    }
    Ok(())
}

impl AnalyticsService {
    pub(super) fn verified_grid_stress_source(
        &self,
        source: &CompareResultRef,
        scenarios: &[GraphGridCostScenario],
    ) -> Result<VerifiedSource, String> {
        let job = self.jobs.get(&source.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(source.result_id.as_str())
        {
            return Err("GRAPH_GRID_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root: Value = result::read_verified_result(&self.artifacts, &source.result_id)?;
        result::require_named_lineage(&self.artifacts, &job, &root)?;
        if root["schema"] != SOURCE_SCHEMA
            || root["kind"] != "graph_grid"
            || root["trading_authority"] != false
        {
            return Err(invalid());
        }
        // Existing structural verifier binds the original train-only ranking
        // to every variant leaf and source identity without using holdout PnL.
        let selection = graph_grid_selection::verify_grid_train_selection(&self.artifacts, &root)?;
        // The structural verifier intentionally accepts historical v2 grids.
        // Native cost replay, however, is defined only against the *same*
        // causal replay version that produced their frozen train selection.
        // Refuse an older kernel before reading pages of pinned candles; its
        // expected score drift must never be mislabeled evidence corruption.
        // Verify every original variant's experiment/input lineage before we
        // advertise source-manifest integrity, including in a large stress
        // report whose optional second semantic replay is out of budget.
        let ranked_leaves = selection["candidates"].as_array().ok_or_else(invalid)?;
        for index in 0..ranked_leaves.len() {
            let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
                &self.artifacts,
                &root,
                index,
            )?;
            if lineage.leaf["code_version"] != replay::CAUSAL_REPLAY_VERSION {
                return Err("GRAPH_GRID_COST_STRESS_REPLAY_VERSION_UNSUPPORTED".into());
            }
        }
        let selection_id = field_str(&root, "selection_artifact")?.to_owned();
        let grid_input_id = field_str(&root, "experiment_artifact")?.to_owned();
        let grid_input: Value = result::read_verified_result(&self.artifacts, &grid_input_id)?;
        let dataset_id = field_str(&root, "dataset_artifact")?.to_owned();
        let dataset: Value = result::read_verified_result(&self.artifacts, &dataset_id)?;
        if grid_input["schema"] != INPUT_SCHEMA
            || grid_input["dataset_artifact"] != dataset_id
            || grid_input["dataset_hash"] != root["dataset_hash"]
            || selection["grid_input_artifact"] != grid_input_id
            || selection["dataset_artifact"] != dataset_id
            || dataset["schema"] != pinned_dataset::DATASET_SCHEMA
            || dataset["dataset_hash"] != root["dataset_hash"]
            || dataset["source"]["kind"] != pinned_dataset::SOURCE_KIND
            || grid_input["instrument"] != dataset["instrument"]
            || grid_input["timeframe_ms"] != dataset["timeframe_ms"]
            || grid_input["range"]["start_ms"] != dataset["start_ms"]
            || grid_input["range"]["end_ms"] != dataset["end_ms"]
            || grid_input["historical_publication_time_verified"] != false
            || grid_input["trading_authority"] != false
        {
            return Err(invalid());
        }
        let graph: GraphSignalSpec =
            serde_json::from_value(grid_input["graph_signal"].clone()).map_err(|_| invalid())?;
        let variants: Vec<GraphVariant> =
            serde_json::from_value(grid_input["variants"].clone()).map_err(|_| invalid())?;
        let execution: replay::ReplayExecution =
            serde_json::from_value(grid_input["execution"].clone()).map_err(|_| invalid())?;
        if !matches!(execution.mechanics, replay::Mechanics::Spot)
            || execution.historical_observed
            || execution.historical_rules
            || execution.historical_fees
            || execution.costs.observed_funding
            || !execution.costs.taker_fee_bps.is_finite()
            || !execution.costs.slippage_bps.is_finite()
            || execution.costs.taker_fee_bps < 0.0
            || execution.costs.slippage_bps < 0.0
        {
            return Err("GRAPH_GRID_COST_STRESS_EXECUTION_UNSUPPORTED".into());
        }
        for scenario in scenarios {
            if execution.costs.taker_fee_bps + f64::from(scenario.taker_fee_delta_bps) > 10_000.0
                || execution.costs.slippage_bps + f64::from(scenario.slippage_delta_bps) > 10_000.0
            {
                return Err("GRAPH_GRID_COST_STRESS_COST_LIMIT".into());
            }
        }
        let instrument = field_str(&grid_input, "instrument")?.to_owned();
        let timeframe_ms = dataset["timeframe_ms"].as_u64().ok_or_else(invalid)?;
        let start_ms = dataset["start_ms"].as_u64().ok_or_else(invalid)?;
        let end_ms = dataset["end_ms"].as_u64().ok_or_else(invalid)?;
        let declared_bars = dataset["bar_count"].as_u64().ok_or_else(invalid)?;
        if timeframe_ms == 0
            || end_ms <= start_ms
            || end_ms
                .checked_sub(start_ms)
                .and_then(|d| d.checked_div(timeframe_ms))
                != Some(declared_bars)
        {
            return Err(invalid());
        }
        let admission = preflight_graph_grid(&graph, &variants, declared_bars)?;
        preflight_graph_grid_cost_stress(&admission, scenarios.len())?;
        let frozen = frozen_selection(&selection)?;
        if frozen.ranked.len() != admission.candidates().len()
            || frozen.split_index >= declared_bars as usize
        {
            return Err(invalid());
        }
        Ok(VerifiedSource {
            source_job_id: source.job_id.clone(),
            source_root_id: source.result_id.clone(),
            grid_input_id,
            dataset_id,
            selection_id,
            execution,
            frozen,
            admission,
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
        })
    }

    pub(super) fn preflight_graph_grid_cost_stress(
        &self,
        source: &CompareResultRef,
        scenarios: &[GraphGridCostScenario],
    ) -> Result<(), String> {
        self.verified_grid_stress_source(source, scenarios)
            .map(|_| ())
    }

    pub(super) async fn execute_graph_grid_cost_stress(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridCostStress {
            source, scenarios, ..
        } = request
        else {
            return Err("GRAPH_GRID_COST_STRESS_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel.clone(), move |token| {
                let source = service.verified_grid_stress_source(&source, &scenarios)?;
                let cancelled = || token.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                // This exact immutable source is the only data input to the job.
                // No public venue adapter, catalog mutation or Engine call exists.
                let pinned = pinned_dataset::load_pinned_dataset(
                    &service.artifacts,
                    &source.dataset_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &source.instrument,
                        timeframe_ms: source.timeframe_ms,
                        start_ms: source.start_ms,
                        end_ms: source.end_ms,
                    },
                )?;
                if !matches!(pinned.metadata.mechanics, replay::Mechanics::Spot)
                    || pinned.metadata.dataset_id != source.dataset_id
                {
                    return Err(invalid());
                }
                let native_scenarios = scenarios
                    .iter()
                    .map(|case| okx_research::graph_grid::GraphGridCostScenario {
                        id: case.id.clone(),
                        taker_fee_delta_bps: case.taker_fee_delta_bps,
                        slippage_delta_bps: case.slippage_delta_bps,
                    })
                    .collect::<Vec<_>>();
                let report = run_graph_grid_cost_stress(
                    &pinned.bars,
                    &source.execution,
                    &source.admission,
                    &source.frozen,
                    &native_scenarios,
                    &cancelled,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "schema":ROOT_SCHEMA,
                        "kind":"graph_grid_cost_stress",
                        "producer":service.producer,
                        "source_job_id":source.source_job_id,
                        "source_grid_artifact":source.source_root_id,
                        "grid_input_artifact":source.grid_input_id,
                        "dataset_artifact":source.dataset_id,
                        "selection_artifact":source.selection_id,
                        "input_scenarios":scenarios,
                        "report":report,
                        "historical_publication_verified":false,
                        "statistical_significance_verified":false,
                        "selection_uses_holdout":false,
                        "trading_authority":false,
                    }))
                    .map(|pair| pair.0)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

/// A paged, SHA-bound description of native train-only scenario replays.
/// Large or future-code reports remain readable without pretending that a
/// second, synchronous semantic replay was completed during this read.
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
    if root["schema"] != ROOT_SCHEMA
        || root["kind"] != "graph_grid_cost_stress"
        || root["trading_authority"] != false
        || root["selection_uses_holdout"] != false
        || root["historical_publication_verified"] != false
        || root["statistical_significance_verified"] != false
    {
        return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
    }
    let report = &root["report"];
    if report["schema"] != ROOT_SCHEMA
        || report["trading_authority"] != false
        || report["no_holdout_inputs_used"] != true
        || report["selection_uses_holdout"] != false
        || report["semantic_reexecution_verified"] != false
        || report["historical_publication_verified"] != false
        || report["statistical_significance_verified"] != false
    {
        return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
    }
    let cases = report["scenarios"]
        .as_array()
        .filter(|cases| (1..=4).contains(&cases.len()))
        .ok_or("GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
    let total = cases
        .iter()
        .try_fold(0usize, |n, case| {
            let rows = case["ranked"].as_array()?;
            if rows.is_empty() || rows.len() > 100 {
                return None;
            }
            n.checked_add(rows.len())
        })
        .filter(|total| *total <= 400)
        .ok_or("GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
    if root["source_job_id"].as_str().is_none()
        || root["source_grid_artifact"].as_str().is_none()
        || root["selection_artifact"].as_str().is_none()
        || root["grid_input_artifact"].as_str().is_none()
        || root["dataset_artifact"].as_str().is_none()
        || root["input_scenarios"]
            .as_array()
            .is_none_or(|rows| rows.len() != cases.len())
    {
        return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
    }
    // Shape and cross-scenario identity are cheap to validate on *every*
    // read, including when full semantic reexecution exceeds its budget.
    let raw_scenarios = root["input_scenarios"].clone();
    let declared: Vec<GraphGridCostScenario> = serde_json::from_value(raw_scenarios)
        .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
    let mut expected_variants = None;
    let mut observed_ids = std::collections::BTreeSet::new();
    let mut observed_costs = std::collections::BTreeSet::new();
    for (input, case) in declared.iter().zip(cases) {
        let fee = case["effective_taker_fee_bps"].as_f64();
        let slip = case["effective_slippage_bps"].as_f64();
        if case["id"].as_str() != Some(input.id.as_str())
            || case["taker_fee_delta_bps"].as_u64() != Some(u64::from(input.taker_fee_delta_bps))
            || case["slippage_delta_bps"].as_u64() != Some(u64::from(input.slippage_delta_bps))
            || input.id.is_empty()
            || input.taker_fee_delta_bps > 1000
            || input.slippage_delta_bps > 1000
            || (input.taker_fee_delta_bps == 0 && input.slippage_delta_bps == 0)
            || !observed_ids.insert(input.id.as_str())
            || !observed_costs.insert((input.taker_fee_delta_bps, input.slippage_delta_bps))
            || !fee.is_some_and(|x| x.is_finite() && (0.0..=10_000.0).contains(&x))
            || !slip.is_some_and(|x| x.is_finite() && (0.0..=10_000.0).contains(&x))
            || !sha256_field(&case["scenario_hash"])
        {
            return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
        }
        let ranked: Vec<GraphGridTrainCandidate> =
            serde_json::from_value(case["ranked"].clone())
                .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
        let mut variant_keys = std::collections::BTreeSet::new();
        let mut rank_count = 0usize;
        for candidate in &ranked {
            if candidate.variant_id.is_empty()
                || !variant_keys
                    .insert((candidate.variant_id.clone(), candidate.graph_hash.clone()))
                || !candidate.sharpe.is_finite()
                || !candidate.turnover.is_finite()
                || candidate.turnover < 0.0
                || !sha256_field(&json!(candidate.graph_hash))
                || !sha256_field(&json!(candidate.train_result_hash))
                || candidate.rank.is_some() != candidate.eligible
            {
                return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
            }
            if candidate.eligible {
                rank_count += 1;
                if candidate.rank != Some(rank_count) {
                    return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
                }
            }
        }
        if expected_variants
            .as_ref()
            .is_some_and(|expected| expected != &variant_keys)
        {
            return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
        }
        expected_variants = Some(variant_keys);
        let top = ranked
            .first()
            .filter(|candidate| candidate.eligible)
            .map(|candidate| candidate.variant_id.as_str());
        let selected = report["baseline_selected_variant_id"].as_str();
        let expected_rank = selected.and_then(|id| {
            ranked
                .iter()
                .find(|candidate| candidate.variant_id == id)
                .and_then(|candidate| candidate.rank)
        });
        if case["scenario_top_ranked_variant_id"] != json!(top)
            || case["baseline_selected_rank"] != json!(expected_rank)
            || case["same_top_variant_as_baseline"] != json!(selected.map(|id| top == Some(id)))
        {
            return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
        }
    }
    if !sha256_field(&report["result_hash"])
        || !sha256_field(&report["baseline_selection_hash"])
        || !sha256_field(&report["train_dataset_hash"])
    {
        return Err("GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
    }
    let metadata = json!({
        "job_id":job_id,
        "artifact":root_id,
        "expires_at_ms":expires_at_ms,
        "source_grid_artifact":root["source_grid_artifact"],
        "selection_artifact":root["selection_artifact"],
        "dataset_artifact":root["dataset_artifact"],
        "baseline_selected_variant_id":report["baseline_selected_variant_id"],
        "result_hash":report["result_hash"],
        "common_train_start":report["common_train_start"],
        "split_index":report["split_index"],
        "trading_authority":false,
        "semantic_reexecution_verified":false,
    });
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let scenarios: Vec<GraphGridCostScenario> =
            serde_json::from_value(root["input_scenarios"].clone())
                .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
        let source = CompareResultRef {
            job_id: field_str(root, "source_job_id")?.to_owned(),
            result_id: field_str(root, "source_grid_artifact")?.to_owned(),
        };
        let recorded_version = field_str(report, "replay_code_version")?;
        if recorded_version != replay::CAUSAL_REPLAY_VERSION {
            verify_archived_stress_source(service, &source, root, recorded_version)?;
            return Ok(json!({
                "schema":"okx.research.graph-grid-cost-stress-export/v1",
                "view":"export",
                "job_id":job_id,
                "result_id":root_id,
                "source_grid_artifact":source.result_id,
                "selection_artifact":root["selection_artifact"],
                "dataset_artifact":root["dataset_artifact"],
                "result_hash":report["result_hash"],
                "total_rows":total,
                "cases":cases.len(),
                "integrity":{
                    "quality":"not_verified",
                    "checksums_verified":true,
                    "source_manifest_verified":true,
                    "original_train_selection_lineage_verified":true,
                    "semantic_reexecution_verified":false,
                    "semantic_reexecution_scope":"cost_stress_common_train_only",
                    "original_grid_oos_semantic_reexecution_verified":false,
                    "reason_code":"REPLAY_VERSION_UNSUPPORTED",
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                },
                "side_effects":"none",
                "trading_authority":false,
            }));
        }
        let checked = service.verified_grid_stress_source(&source, &scenarios)?;
        if root["selection_artifact"].as_str() != Some(checked.selection_id.as_str())
            || root["grid_input_artifact"].as_str() != Some(checked.grid_input_id.as_str())
            || root["dataset_artifact"].as_str() != Some(checked.dataset_id.as_str())
        {
            return Err("GRAPH_GRID_COST_STRESS_SOURCE_MISMATCH".into());
        }
        const PROOF_WORK_LIMIT: u64 = 65_536;
        const PROOF_BARS_LIMIT: u64 = 8_192;
        let factor = 1 + scenarios.len() as u64;
        let proof_work = checked.admission.declared_work_units().checked_mul(factor);
        let proof_ready = checked.admission.declared_bars() <= PROOF_BARS_LIMIT
            && proof_work.is_some_and(|work| work <= PROOF_WORK_LIMIT)
            && report["replay_code_version"] == replay::CAUSAL_REPLAY_VERSION;
        let semantic_reexecution_verified = if proof_ready {
            let pinned = pinned_dataset::load_pinned_dataset(
                &service.artifacts,
                &checked.dataset_id,
                &pinned_dataset::PinnedExpected {
                    instrument: &checked.instrument,
                    timeframe_ms: checked.timeframe_ms,
                    start_ms: checked.start_ms,
                    end_ms: checked.end_ms,
                },
            )?;
            let native_scenarios = scenarios
                .iter()
                .map(|case| okx_research::graph_grid::GraphGridCostScenario {
                    id: case.id.clone(),
                    taker_fee_delta_bps: case.taker_fee_delta_bps,
                    slippage_delta_bps: case.slippage_delta_bps,
                })
                .collect::<Vec<_>>();
            let recomputed = run_graph_grid_cost_stress(
                &pinned.bars,
                &checked.execution,
                &checked.admission,
                &checked.frozen,
                &native_scenarios,
                &|| false,
            )?;
            if serde_json::to_value(recomputed)
                .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?
                != *report
            {
                return Err("GRAPH_GRID_COST_STRESS_SEMANTIC_MISMATCH".into());
            }
            true
        } else {
            false
        };
        return Ok(json!({
            "schema":"okx.research.graph-grid-cost-stress-export/v1",
            "view":"export",
            "job_id":job_id,
            "result_id":root_id,
            "source_grid_artifact":source.result_id,
            "selection_artifact":checked.selection_id,
            "dataset_artifact":checked.dataset_id,
            "result_hash":report["result_hash"],
            "total_rows":total,
            "cases":cases.len(),
            "integrity":{
                "quality":if semantic_reexecution_verified {"partial"} else {"not_verified"},
                "checksums_verified":true,
                "source_manifest_verified":true,
                "original_train_selection_lineage_verified":true,
                "semantic_reexecution_verified":semantic_reexecution_verified,
                "semantic_reexecution_scope":"cost_stress_common_train_only",
                "original_grid_oos_semantic_reexecution_verified":false,
                "reason_code":if semantic_reexecution_verified {Value::Null}
                    else if report["replay_code_version"] != replay::CAUSAL_REPLAY_VERSION {
                        json!("REPLAY_VERSION_UNSUPPORTED")
                    } else {json!("REEXECUTION_BUDGET_EXCEEDED")},
                "historical_publication_verified":false,
                "statistical_significance_verified":false,
            },
            "side_effects":"none",
            "trading_authority":false
        }));
    }
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let summaries = cases
            .iter()
            .map(|case| {
                json!({
                    "scenario_id":case["id"],
                    "taker_fee_delta_bps":case["taker_fee_delta_bps"],
                    "slippage_delta_bps":case["slippage_delta_bps"],
                    "effective_taker_fee_bps":case["effective_taker_fee_bps"],
                    "effective_slippage_bps":case["effective_slippage_bps"],
                    "scenario_top_ranked_variant_id":case["scenario_top_ranked_variant_id"],
                    "baseline_selected_rank":case["baseline_selected_rank"],
                    "same_top_variant_as_baseline":case["same_top_variant_as_baseline"],
                    "no_selection_reason":case["no_selection_reason"],
                    "scenario_hash":case["scenario_hash"],
                })
            })
            .collect::<Vec<_>>();
        return Ok(json!({
            "view":"summary","metadata":metadata,"scenarios":summaries,
            "total_rows":total,"returned_rows":summaries.len(),
            "next_cursor":null
        }));
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_COST_STRESS_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |cursor| cursor.offset);
    if offset >= total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let mut rows = Vec::new();
    let mut seen = 0usize;
    for case in cases {
        for candidate in case["ranked"]
            .as_array()
            .ok_or("GRAPH_GRID_COST_STRESS_RESULT_INVALID")?
        {
            if seen >= offset && rows.len() < usize::from(limit).min(RESULT_PAGE_SIZE) {
                rows.push(json!({
                    "scenario_id":case["id"],
                    "variant_id":candidate["variant_id"],
                    "graph_hash":candidate["graph_hash"],
                    "train_sharpe":candidate["sharpe"],
                    "train_turnover":candidate["turnover"],
                    "train_trades":candidate["trades"],
                    "train_result_hash":candidate["train_result_hash"],
                    "eligible":candidate["eligible"],
                    "rank":candidate["rank"],
                }));
            }
            seen += 1;
        }
    }
    while rows.len() > 1
        && serde_json::to_vec(&json!({"metadata":metadata,"rows":rows}))
            .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?
            .len()
            > 7_500
    {
        rows.pop();
    }
    let next_cursor = if offset + rows.len() < total {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + rows.len(), None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = json!({
        "view":"variants","metadata":metadata,"rows":rows,
        "returned_rows":rows.len(),"total_rows":total,"next_cursor":next_cursor
    });
    if rows.is_empty()
        || serde_json::to_vec(&response)
            .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?
            .len()
            > RESULT_MAX_BYTES
    {
        return Err("GRAPH_GRID_COST_STRESS_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
