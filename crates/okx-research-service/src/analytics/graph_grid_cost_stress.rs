//! Derived, immutable GraphGrid cost stress over a completed v2 grid.
//!
//! The source job, grid input, common train selection and pinned candles must
//! all agree before an independent Research CPU lease can replay scenarios.
//! Neither the original winner nor its holdout data influence stress ranks.
use super::*;
use okx_research::graph_grid::{
    GraphGridAdmission, GraphGridCostStressResult, GraphGridTrainSelection, preflight_graph_grid,
    preflight_graph_grid_cost_stress, run_graph_grid_cost_stress,
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-cost-stress/v1";
const RESULT_PAGE_SIZE: usize = 8;
const RESULT_MAX_BYTES: usize = 10_240;

fn invalid() -> String {
    "GRAPH_GRID_COST_STRESS_SOURCE_INVALID".into()
}

fn sha256_field(value: &str) -> bool {
    ArtifactId::try_from(value).is_ok()
}

#[derive(serde::Serialize, serde::Deserialize)]
enum CostStressSchema {
    #[serde(rename = "okx.research.graph-grid-cost-stress/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum CostStressKind {
    #[serde(rename = "graph_grid_cost_stress")]
    CostStress,
}

/// One owner contract for new publication and immutable readback.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CostStressRoot {
    schema: CostStressSchema,
    kind: CostStressKind,
    producer: Option<crate::producer::Producer>,
    pub(super) source_job_id: String,
    pub(super) source_grid_artifact: ArtifactId,
    pub(super) grid_input_artifact: ArtifactId,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) selection_artifact: ArtifactId,
    pub(super) input_scenarios: Vec<GraphGridCostScenario>,
    pub(super) report: GraphGridCostStressResult,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
    selection_uses_holdout: bool,
    trading_authority: bool,
}

impl CostStressRoot {
    pub(super) fn validate(&self) -> Result<usize, String> {
        const BAD: &str = "GRAPH_GRID_COST_STRESS_RESULT_INVALID";
        let report = &self.report;
        if self.trading_authority
            || self.selection_uses_holdout
            || self.historical_publication_verified
            || self.statistical_significance_verified
            || self.source_job_id.is_empty()
            || report.schema != ROOT_SCHEMA
            || report.evidence_scope != "native_common_train_replay"
            || report.replay_code_version.is_empty()
            || report.trading_authority
            || !report.no_holdout_inputs_used
            || report.selection_uses_holdout
            || report.semantic_reexecution_verified
            || report.historical_publication_verified
            || report.statistical_significance_verified
            || !(1..=4).contains(&report.scenarios.len())
            || self.input_scenarios.len() != report.scenarios.len()
            || report.common_train_start >= report.split_index
            || !sha256_field(&report.result_hash)
            || !sha256_field(&report.baseline_selection_hash)
            || !sha256_field(&report.train_dataset_hash)
        {
            return Err(BAD.into());
        }
        let mut total = 0usize;
        let mut expected_variants = None;
        let mut observed_ids = std::collections::BTreeSet::new();
        let mut observed_costs = std::collections::BTreeSet::new();
        for (input, case) in self.input_scenarios.iter().zip(&report.scenarios) {
            if !(1..=100).contains(&case.ranked.len())
                || case.id != input.id
                || case.taker_fee_delta_bps != input.taker_fee_delta_bps
                || case.slippage_delta_bps != input.slippage_delta_bps
                || input.id.is_empty()
                || input.taker_fee_delta_bps > 1000
                || input.slippage_delta_bps > 1000
                || (input.taker_fee_delta_bps == 0 && input.slippage_delta_bps == 0)
                || !observed_ids.insert(input.id.as_str())
                || !observed_costs.insert((input.taker_fee_delta_bps, input.slippage_delta_bps))
                || !(0.0..=10_000.0).contains(&case.effective_taker_fee_bps)
                || !(0.0..=10_000.0).contains(&case.effective_slippage_bps)
                || !sha256_field(&case.scenario_hash)
            {
                return Err(BAD.into());
            }
            total += case.ranked.len();
            let mut variant_keys = std::collections::BTreeSet::new();
            let mut variant_ids = std::collections::BTreeSet::new();
            let mut rank_count = 0usize;
            let mut ineligible_seen = false;
            for candidate in &case.ranked {
                if candidate.variant_id.is_empty()
                    || !variant_ids.insert(candidate.variant_id.as_str())
                    || !variant_keys
                        .insert((candidate.variant_id.as_str(), candidate.graph_hash.as_str()))
                    || !candidate.sharpe.is_finite()
                    || !candidate.turnover.is_finite()
                    || candidate.turnover < 0.0
                    || !sha256_field(&candidate.graph_hash)
                    || !sha256_field(&candidate.train_result_hash)
                    || candidate.rank.is_some() != candidate.eligible
                {
                    return Err(BAD.into());
                }
                if candidate.eligible {
                    rank_count += 1;
                    if ineligible_seen || candidate.rank != Some(rank_count) {
                        return Err(BAD.into());
                    }
                } else {
                    ineligible_seen = true;
                }
            }
            if expected_variants
                .as_ref()
                .is_some_and(|expected| expected != &variant_keys)
            {
                return Err(BAD.into());
            }
            expected_variants = Some(variant_keys);
            let top = case
                .ranked
                .first()
                .filter(|row| row.eligible)
                .map(|row| row.variant_id.as_str());
            let selected = report.baseline_selected_variant_id.as_deref();
            let expected_rank = selected.and_then(|id| {
                case.ranked
                    .iter()
                    .find(|row| row.variant_id == id)
                    .and_then(|row| row.rank)
            });
            if selected.is_some_and(|id| !variant_ids.contains(id))
                || case.scenario_top_ranked_variant_id.as_deref() != top
                || case.baseline_selected_rank != expected_rank
                || case.same_top_variant_as_baseline != selected.map(|id| top == Some(id))
            {
                return Err(BAD.into());
            }
        }
        Ok(total)
    }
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
    root: &CostStressRoot,
    expected_replay_version: &str,
) -> Result<(), String> {
    let job = service.jobs.get(&source.job_id)?;
    if job.state != jobs::State::Completed
        || job.artifact.as_deref() != Some(source.result_id.as_str())
    {
        return Err("GRAPH_GRID_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH".into());
    }
    let grid = result::read_graph_grid_manifest(&service.artifacts, &source.result_id)?;
    result::require_grid_lineage(&service.artifacts, &job, &grid)?;
    if root.selection_artifact != grid.selection_artifact
        || root.grid_input_artifact != grid.experiment_artifact
        || root.dataset_artifact != grid.dataset_artifact
    {
        return Err("GRAPH_GRID_COST_STRESS_SOURCE_MISMATCH".into());
    }
    let selection = graph_grid_selection::verify_grid_train_selection(&service.artifacts, &grid)?;
    let count = selection.candidates.len();
    for index in 0..count {
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &grid,
            index,
        )?;
        if lineage.leaf.code_version != expected_replay_version {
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
        let root = result::read_graph_grid_manifest(&self.artifacts, &source.result_id)?;
        result::require_grid_lineage(&self.artifacts, &job, &root)?;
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
        let ranked_leaves = &selection.candidates;
        for index in 0..ranked_leaves.len() {
            let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
                &self.artifacts,
                &root,
                index,
            )?;
            lineage.experiment.require_graph_revisions()?;
            if lineage.leaf.code_version != replay::CAUSAL_REPLAY_VERSION {
                return Err("GRAPH_GRID_COST_STRESS_REPLAY_VERSION_UNSUPPORTED".into());
            }
        }
        let selection_id = root.selection_artifact.as_str().to_owned();
        let grid_input_id = root.experiment_artifact.as_str().to_owned();
        let dataset_id = root.dataset_artifact.as_str().to_owned();
        let grid_input: GraphGridInputs =
            result::read_bounded_evidence(&self.artifacts, &root.experiment_artifact)?;
        let dataset: pinned_dataset::DatasetManifest =
            result::read_bounded_evidence(&self.artifacts, &root.dataset_artifact)?;
        if grid_input.dataset_artifact != root.dataset_artifact
            || grid_input.dataset_hash != root.dataset_hash.as_str()
            || selection.grid_input_artifact != root.experiment_artifact
            || selection.dataset_artifact != root.dataset_artifact
            || dataset.schema != pinned_dataset::DATASET_SCHEMA
            || dataset.dataset_hash != root.dataset_hash.as_str()
            || dataset.source.kind != pinned_dataset::SOURCE_KIND
            || grid_input.instrument != dataset.instrument
            || grid_input.timeframe_ms != dataset.timeframe_ms
            || grid_input.range.start_ms != dataset.start_ms
            || grid_input.range.end_ms != dataset.end_ms
            || grid_input.historical_publication_time_verified
            || grid_input.trading_authority
        {
            return Err(invalid());
        }
        let graph = grid_input.graph_signal;
        let variants = grid_input.variants;
        let execution = grid_input.execution;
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
        let instrument = grid_input.instrument;
        let timeframe_ms = dataset.timeframe_ms;
        let start_ms = dataset.start_ms;
        let end_ms = dataset.end_ms;
        let declared_bars = dataset.bar_count as u64;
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
        let frozen = selection.frozen_selection();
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
                let root = CostStressRoot {
                    schema: CostStressSchema::V1,
                    kind: CostStressKind::CostStress,
                    producer: service.producer.clone(),
                    source_job_id: source.source_job_id,
                    source_grid_artifact: ArtifactId::try_from(source.source_root_id.as_str())
                        .map_err(|_| invalid())?,
                    grid_input_artifact: ArtifactId::try_from(source.grid_input_id.as_str())
                        .map_err(|_| invalid())?,
                    dataset_artifact: ArtifactId::try_from(source.dataset_id.as_str())
                        .map_err(|_| invalid())?,
                    selection_artifact: ArtifactId::try_from(source.selection_id.as_str())
                        .map_err(|_| invalid())?,
                    input_scenarios: scenarios,
                    report,
                    historical_publication_verified: false,
                    statistical_significance_verified: false,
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

#[derive(serde::Serialize)]
struct StressMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    source_grid_artifact: &'a ArtifactId,
    selection_artifact: &'a ArtifactId,
    dataset_artifact: &'a ArtifactId,
    baseline_selected_variant_id: Option<&'a str>,
    result_hash: &'a str,
    common_train_start: usize,
    split_index: usize,
    trading_authority: bool,
    semantic_reexecution_verified: bool,
}

#[derive(serde::Serialize)]
struct StressScenarioSummary<'a> {
    scenario_id: &'a str,
    taker_fee_delta_bps: u16,
    slippage_delta_bps: u16,
    effective_taker_fee_bps: f64,
    effective_slippage_bps: f64,
    scenario_top_ranked_variant_id: Option<&'a str>,
    baseline_selected_rank: Option<usize>,
    same_top_variant_as_baseline: Option<bool>,
    no_selection_reason: Option<&'a str>,
    scenario_hash: &'a str,
}

#[derive(serde::Serialize)]
struct StressVariantRow<'a> {
    scenario_id: &'a str,
    variant_id: &'a str,
    graph_hash: &'a str,
    train_sharpe: f64,
    train_turnover: f64,
    train_trades: usize,
    train_result_hash: &'a str,
    eligible: bool,
    rank: Option<usize>,
}

#[derive(serde::Serialize)]
struct StressPagePayload<'a> {
    metadata: &'a StressMetadata<'a>,
    rows: &'a [StressVariantRow<'a>],
}

#[derive(serde::Serialize)]
struct StressSummaryPage<'a> {
    view: &'static str,
    metadata: &'a StressMetadata<'a>,
    scenarios: &'a [StressScenarioSummary<'a>],
    returned_rows: usize,
    total_rows: usize,
    next_cursor: (),
}

#[derive(serde::Serialize)]
struct StressVariantPage<'a> {
    view: &'static str,
    metadata: &'a StressMetadata<'a>,
    rows: &'a [StressVariantRow<'a>],
    returned_rows: usize,
    total_rows: usize,
    next_cursor: Option<String>,
}

#[derive(serde::Serialize)]
struct StressExportIntegrity {
    quality: result::DerivedExportQuality,
    checksums_verified: bool,
    source_manifest_verified: bool,
    original_train_selection_lineage_verified: bool,
    semantic_reexecution_verified: bool,
    semantic_reexecution_scope: &'static str,
    original_grid_oos_semantic_reexecution_verified: bool,
    reason_code: Option<result::DerivedExportReason>,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
}

#[derive(serde::Serialize)]
struct StressExport<'a> {
    schema: &'static str,
    view: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    source_grid_artifact: &'a ArtifactId,
    selection_artifact: &'a ArtifactId,
    dataset_artifact: &'a ArtifactId,
    result_hash: &'a str,
    total_rows: usize,
    cases: usize,
    integrity: StressExportIntegrity,
    side_effects: &'static str,
    trading_authority: bool,
}

fn export_page(
    job_id: &str,
    root_id: &str,
    root: &CostStressRoot,
    total: usize,
    verified: bool,
    reason: Option<result::DerivedExportReason>,
) -> Result<Value, String> {
    serde_json::to_value(StressExport {
        schema: "okx.research.graph-grid-cost-stress-export/v1",
        view: "export",
        job_id,
        result_id: root_id,
        source_grid_artifact: &root.source_grid_artifact,
        selection_artifact: &root.selection_artifact,
        dataset_artifact: &root.dataset_artifact,
        result_hash: &root.report.result_hash,
        total_rows: total,
        cases: root.report.scenarios.len(),
        integrity: StressExportIntegrity {
            quality: if verified {
                result::DerivedExportQuality::Partial
            } else {
                result::DerivedExportQuality::NotVerified
            },
            checksums_verified: true,
            source_manifest_verified: true,
            original_train_selection_lineage_verified: true,
            semantic_reexecution_verified: verified,
            semantic_reexecution_scope: "cost_stress_common_train_only",
            original_grid_oos_semantic_reexecution_verified: false,
            reason_code: reason,
            historical_publication_verified: false,
            statistical_significance_verified: false,
        },
        side_effects: "none",
        trading_authority: false,
    })
    .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID".into())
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
    root: &CostStressRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let total = root.validate()?;
    let report = &root.report;
    let cases = &report.scenarios;
    let metadata = StressMetadata {
        job_id,
        artifact: root_id,
        expires_at_ms,
        source_grid_artifact: &root.source_grid_artifact,
        selection_artifact: &root.selection_artifact,
        dataset_artifact: &root.dataset_artifact,
        baseline_selected_variant_id: report.baseline_selected_variant_id.as_deref(),
        result_hash: &report.result_hash,
        common_train_start: report.common_train_start,
        split_index: report.split_index,
        trading_authority: false,
        semantic_reexecution_verified: false,
    };
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let scenarios = &root.input_scenarios;
        let source = CompareResultRef {
            job_id: root.source_job_id.clone(),
            result_id: root.source_grid_artifact.as_str().to_owned(),
        };
        let recorded_version = report.replay_code_version.as_str();
        if recorded_version != replay::CAUSAL_REPLAY_VERSION {
            verify_archived_stress_source(service, &source, root, recorded_version)?;
            return export_page(
                job_id,
                root_id,
                root,
                total,
                false,
                Some(result::DerivedExportReason::ReplayVersionUnsupported),
            );
        }
        let checked = service.verified_grid_stress_source(&source, scenarios)?;
        if root.selection_artifact.as_str() != checked.selection_id
            || root.grid_input_artifact.as_str() != checked.grid_input_id
            || root.dataset_artifact.as_str() != checked.dataset_id
        {
            return Err("GRAPH_GRID_COST_STRESS_SOURCE_MISMATCH".into());
        }
        const PROOF_WORK_LIMIT: u64 = 65_536;
        const PROOF_BARS_LIMIT: u64 = 8_192;
        let factor = 1 + scenarios.len() as u64;
        let proof_work = checked.admission.declared_work_units().checked_mul(factor);
        let proof_ready = checked.admission.declared_bars() <= PROOF_BARS_LIMIT
            && proof_work.is_some_and(|work| work <= PROOF_WORK_LIMIT)
            && report.replay_code_version == replay::CAUSAL_REPLAY_VERSION;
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
            if recomputed != *report {
                return Err("GRAPH_GRID_COST_STRESS_SEMANTIC_MISMATCH".into());
            }
            true
        } else {
            false
        };
        return export_page(
            job_id,
            root_id,
            root,
            total,
            semantic_reexecution_verified,
            (!semantic_reexecution_verified)
                .then_some(result::DerivedExportReason::ReexecutionBudgetExceeded),
        );
    }
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let summaries = cases
            .iter()
            .map(|case| StressScenarioSummary {
                scenario_id: &case.id,
                taker_fee_delta_bps: case.taker_fee_delta_bps,
                slippage_delta_bps: case.slippage_delta_bps,
                effective_taker_fee_bps: case.effective_taker_fee_bps,
                effective_slippage_bps: case.effective_slippage_bps,
                scenario_top_ranked_variant_id: case.scenario_top_ranked_variant_id.as_deref(),
                baseline_selected_rank: case.baseline_selected_rank,
                same_top_variant_as_baseline: case.same_top_variant_as_baseline,
                no_selection_reason: case.no_selection_reason.as_deref(),
                scenario_hash: &case.scenario_hash,
            })
            .collect::<Vec<_>>();
        return serde_json::to_value(StressSummaryPage {
            view: "summary",
            metadata: &metadata,
            scenarios: &summaries,
            total_rows: total,
            returned_rows: summaries.len(),
            next_cursor: (),
        })
        .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID".into());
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
        for candidate in &case.ranked {
            if seen >= offset && rows.len() < usize::from(limit).min(RESULT_PAGE_SIZE) {
                rows.push(StressVariantRow {
                    scenario_id: &case.id,
                    variant_id: &candidate.variant_id,
                    graph_hash: &candidate.graph_hash,
                    train_sharpe: candidate.sharpe,
                    train_turnover: candidate.turnover,
                    train_trades: candidate.trades,
                    train_result_hash: &candidate.train_result_hash,
                    eligible: candidate.eligible,
                    rank: candidate.rank,
                });
            }
            seen += 1;
        }
    }
    while rows.len() > 1
        && serde_json::to_vec(&StressPagePayload {
            metadata: &metadata,
            rows: &rows,
        })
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
    let response = serde_json::to_value(StressVariantPage {
        view: "variants",
        metadata: &metadata,
        rows: &rows,
        returned_rows: rows.len(),
        total_rows: total,
        next_cursor,
    })
    .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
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
