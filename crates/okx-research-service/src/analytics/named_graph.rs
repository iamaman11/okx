//! Shared Research-only compilation and native historical replay for named
//! functions. All signal arithmetic and money accounting remain in the
//! original compiler, causal stream and next-open replay owners.
use super::pinned_dataset::{PinnedExpected, PinnedMetadata, load_pinned_graph_dataset};
use okx_analysis::{query_plan::COMPOSITION_VERSION, time_series::ClosedRange};
use okx_research::{
    ResearchArtifactStore, canonical_sha256,
    graph_signal::{CheckedGraphSignal, preflight_graph_sources_typed},
    strategy_registry::{
        self, Bar, Costs, GraphOosPolicy, GraphOosResult, GraphReplaySpec, Mechanics,
        ReplayExecution, ReplayResult,
    },
};
use okx_research_protocol::{
    analytics::{
        FundingMode, GraphBacktestInput, ResearchCosts, ResearchDataMode, ResearchRequest,
    },
    named_graph::{NamedFunctionSnapshot, NamedGraphSignalSpec, SeriesNode},
    research_ipc::ResearchSha256Ref,
    strategy_contract::{CompositionRequest, GRAPH_SIGNAL_VERSION, GraphSignalSpec, GraphVariant},
};
use okx_strategy_core::named_series::{FunctionSnapshot, compile_named_composition_typed};
use okx_strategy_core::query_plan::{CompositionAdmissionError, CompositionRevisions};
use serde::{Deserialize, Serialize};

pub(crate) enum CompileFailure {
    SnapshotHash,
    Graph(String),
    Admission(CompositionAdmissionError),
    FingerprintHash,
}

impl From<CompileFailure> for CompositionAdmissionError {
    fn from(failure: CompileFailure) -> Self {
        match failure {
            CompileFailure::SnapshotHash => "snapshot.content_sha256:HASH_FAILED".into(),
            CompileFailure::Graph(detail) => detail.into(),
            CompileFailure::Admission(error) => error,
            CompileFailure::FingerprintHash => "named_graph:GRAPH_FINGERPRINT_FAILED".into(),
        }
    }
}

/// Both views are derived from exactly the same checked expansion. The
/// captured route consumes the checked graph; the existing historical replay
/// consumes its ordinary v1 recipe and repeats its usual admission checks.
/// Neither view can be supplied as an externally trusted compiled graph.
pub(crate) struct CompiledNamedGraph {
    pub(crate) checked: CheckedGraphSignal,
    pub(crate) expanded: GraphSignalSpec,
    pub(crate) fingerprint: ResearchSha256Ref,
}

pub(crate) fn compile_named_graph(
    spec: &NamedGraphSignalSpec,
    snapshot: &NamedFunctionSnapshot,
    total_bars: u64,
) -> Result<CompiledNamedGraph, CompileFailure> {
    spec.validate_structure().map_err(CompileFailure::Graph)?;
    snapshot
        .validate_structure()
        .map_err(CompileFailure::Graph)?;
    let snapshot_hash = canonical_sha256(&snapshot.sorted_definitions())
        .map_err(|_| CompileFailure::SnapshotHash)?;
    if snapshot_hash != snapshot.content_sha256.as_str() {
        return Err(CompileFailure::Graph(
            "snapshot.content_sha256:MISMATCH".into(),
        ));
    }
    let definitions =
        FunctionSnapshot::new(snapshot.definitions.clone()).map_err(CompileFailure::Graph)?;
    let compiled = compile_named_composition_typed(spec.graph.clone(), &definitions, total_bars)
        .map_err(CompileFailure::Admission)?;
    let (graph, projections) = compiled.into_parts();
    let signal_step = projections
        .get(&spec.signal_step)
        .cloned()
        .ok_or_else(|| CompileFailure::Graph("spec.signal_step:UNPROJECTED".into()))?;

    // Keep the accepted captured fingerprint preimage byte-for-byte, including
    // its original domain. A graph identity must not depend on the bar count,
    // execution route or input definition declaration order.
    let steps: Vec<_> = graph.steps().iter().map(|step| &step.step).collect();
    let hash = canonical_sha256(&(
        "okx.research.captured-named-graph-fingerprint/v1",
        &snapshot.content_sha256,
        spec,
        COMPOSITION_VERSION,
        &steps,
        graph.result_steps(),
        &projections,
        &signal_step,
    ))
    .map_err(|_| CompileFailure::FingerprintHash)?;
    let fingerprint = ResearchSha256Ref::new(hash).map_err(|_| CompileFailure::FingerprintHash)?;
    let expanded = GraphSignalSpec {
        version: GRAPH_SIGNAL_VERSION.into(),
        graph: CompositionRequest {
            version: COMPOSITION_VERSION.into(),
            steps: steps.into_iter().cloned().collect(),
            result_steps: graph.result_steps().to_vec(),
        },
        signal_step: signal_step.clone(),
        target_if_true: spec.target_if_true,
        target_if_false: spec.target_if_false,
        missing: spec.missing,
    };
    let checked = CheckedGraphSignal::from_checked(
        graph,
        signal_step.clone(),
        spec.target_if_false,
        spec.target_if_true,
        spec.missing,
    )
    .map_err(|detail| {
        if detail == "graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT" {
            CompileFailure::Graph(format!(
                "spec.signal_step:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT:resolved={signal_step}"
            ))
        } else {
            CompileFailure::Graph(detail)
        }
    })?;
    Ok(CompiledNamedGraph {
        checked,
        expanded,
        fingerprint,
    })
}

/// The authored input, not a mutable expanded step list, is the reproducible
/// specification. This is a native Research library contract, not yet a new
/// public job action or a durable result artifact schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedGraphBacktestSpec {
    pub graph: NamedGraphSignalSpec,
    pub snapshot: NamedFunctionSnapshot,
    pub execution: ReplayExecution,
}

/// A counterfactual result with an identity that binds the named recipe as
/// well as the original immutable replay identities. The underlying ledger
/// results retain their existing v1 schema and hashes.
#[derive(Debug)]
pub struct NamedGraphBacktestResult {
    pub graph_sha256: ResearchSha256Ref,
    pub definition_snapshot_sha256: ResearchSha256Ref,
    pub policy: GraphOosPolicy,
    pub train: ReplayResult,
    pub test: ReplayResult,
    pub result_sha256: ResearchSha256Ref,
}

/// No source I/O, job creation or financial authority is available here.
/// Callers must supply the original verified closed bars; this function does
/// not attest to when the venue first published them.
pub fn named_graph_backtest(
    bars: &[Bar],
    spec: &NamedGraphBacktestSpec,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    if cancel() {
        return Err("CANCELLED".into());
    }
    if spec.execution.historical_observed {
        return Err("NAMED_GRAPH_BACKTEST_COUNTERFACTUAL_REQUIRED".into());
    }
    let compiled = prepare_backtest(&spec.graph, &spec.snapshot, bars.len() as u64)?;
    execute_prepared_backtest(bars, spec, compiled, cancel)
}

fn prepare_backtest(
    graph: &NamedGraphSignalSpec,
    snapshot: &NamedFunctionSnapshot,
    total_bars: u64,
) -> Result<CompiledNamedGraph, CompositionAdmissionError> {
    if !(1..=1_000_000).contains(&total_bars) {
        return Err("NAMED_GRAPH_BACKTEST_BAR_LIMIT".into());
    }
    let compiled = compile_named_graph(graph, snapshot, total_bars)?;
    let (warmup, _) = preflight_graph_sources_typed(&compiled.expanded, total_bars)?;
    let policy = strategy_registry::graph_oos_policy(total_bars as usize, warmup)?;
    // The usual historical job admission budgets the train prefix plus the
    // full holdout replay, not merely one pass over the expanded graph.
    let replay_bars = total_bars
        .checked_add(policy.split_index as u64)
        .ok_or("graph_oos.range:RESOURCE_LIMIT")?;
    preflight_graph_sources_typed(&compiled.expanded, replay_bars)?;
    Ok(compiled)
}

fn execute_prepared_backtest(
    bars: &[Bar],
    spec: &NamedGraphBacktestSpec,
    compiled: CompiledNamedGraph,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    let replay_spec = GraphReplaySpec {
        graph: compiled.expanded,
        execution: spec.execution.clone(),
    };
    let result = strategy_registry::graph_oos(bars, &replay_spec, cancel)?;
    let result_sha256 = named_result_hash(&compiled.fingerprint, &spec.snapshot, &result)?;
    Ok(NamedGraphBacktestResult {
        graph_sha256: compiled.fingerprint,
        definition_snapshot_sha256: spec.snapshot.content_sha256.clone(),
        policy: result.policy,
        train: result.train,
        test: result.test,
        result_sha256,
    })
}

fn named_result_hash(
    graph_sha256: &ResearchSha256Ref,
    snapshot: &NamedFunctionSnapshot,
    result: &GraphOosResult,
) -> Result<ResearchSha256Ref, String> {
    let hash = canonical_sha256(&(
        "okx.research.named-graph-backtest-result/v1",
        graph_sha256,
        &snapshot.content_sha256,
        result.policy,
        &result.train.hash,
        &result.test.hash,
    ))
    .map_err(|_| "NAMED_GRAPH_BACKTEST_FINGERPRINT_FAILED")?;
    ResearchSha256Ref::new(hash).map_err(str::to_owned)
}

/// Recompile the pinned authored input and reexecute both ledgers. A matching
/// flat graph alone is insufficient: a different function revision also
/// changes the named identity even when its arithmetic is identical.
pub fn replay_named_graph_backtest(
    bars: &[Bar],
    spec: &NamedGraphBacktestSpec,
    expected: &ResearchSha256Ref,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    let result = named_graph_backtest(bars, spec, cancel)?;
    if &result.result_sha256 != expected {
        return Err("NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH".into());
    }
    Ok(result)
}

pub use okx_research_protocol::named_historical::PinnedNamedGraphBacktestSpec;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedGraphBacktestReceipt {
    pub input_sha256: ResearchSha256Ref,
    pub dataset_hash: ResearchSha256Ref,
    pub graph_sha256: ResearchSha256Ref,
    pub definition_snapshot_sha256: ResearchSha256Ref,
    pub result_sha256: ResearchSha256Ref,
}

/// A serializable native replay envelope; callers must retain and authenticate
/// this evidence. It does not create a durable Research job or retention root.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedGraphBacktestEvidence {
    pub schema: String,
    pub request: PinnedNamedGraphBacktestSpec,
    pub receipt: PinnedNamedGraphBacktestReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_revisions: Option<CompositionRevisions>,
}

impl PinnedNamedGraphBacktestEvidence {
    pub const SCHEMA: &'static str = "okx.research.pinned-named-graph-backtest/v1";
}

fn prepare_pinned_graph(
    request: &PinnedNamedGraphBacktestSpec,
) -> Result<(CompiledNamedGraph, ClosedRange), CompositionAdmissionError> {
    let range = ClosedRange::strict(request.start_ms, request.end_ms, request.timeframe_ms)
        .map_err(|reason| format!("named_graph.range:{reason}"))?;
    if !(1..=10_000).contains(&range.expected_bars) {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    request.costs.validate()?;
    let compiled = prepare_backtest(&request.graph, &request.snapshot, range.expected_bars)?;
    let (_, sources) = preflight_graph_sources_typed(&compiled.expanded, range.expected_bars)?;
    for source in sources {
        source.bind(&request.instrument, range, 0)?;
    }
    Ok((compiled, range))
}

fn normalized_request(request: &PinnedNamedGraphBacktestSpec) -> PinnedNamedGraphBacktestSpec {
    let mut authored = request.clone();
    authored
        .snapshot
        .definitions
        .sort_by(|left, right| left.key.cmp(&right.key));
    authored
}

fn pinned_evidence(
    request: &PinnedNamedGraphBacktestSpec,
    graph_sha256: ResearchSha256Ref,
    result_sha256: ResearchSha256Ref,
    dataset_hash: &str,
    operation_revisions: CompositionRevisions,
) -> Result<PinnedNamedGraphBacktestEvidence, String> {
    let authored = normalized_request(request);
    let input_sha256 = canonical_sha256(&(
        "okx.research.pinned-named-graph-backtest-input/v1",
        &authored,
    ))
    .map_err(|_| "NAMED_GRAPH_BACKTEST_FINGERPRINT_FAILED")?;
    let receipt = PinnedNamedGraphBacktestReceipt {
        input_sha256: ResearchSha256Ref::new(input_sha256).map_err(str::to_owned)?,
        dataset_hash: ResearchSha256Ref::new(dataset_hash.to_owned()).map_err(str::to_owned)?,
        graph_sha256,
        definition_snapshot_sha256: authored.snapshot.content_sha256.clone(),
        result_sha256,
    };
    Ok(PinnedNamedGraphBacktestEvidence {
        schema: PinnedNamedGraphBacktestEvidence::SCHEMA.into(),
        request: authored,
        receipt,
        operation_revisions: Some(operation_revisions),
    })
}

fn pinned_execution(
    request: &PinnedNamedGraphBacktestSpec,
    mechanics: Mechanics,
) -> ReplayExecution {
    ReplayExecution {
        mechanics,
        costs: Costs {
            maker_fee_bps: request.costs.maker_fee_bps,
            taker_fee_bps: request.costs.taker_fee_bps,
            slippage_bps: request.costs.slippage_bps,
            observed_funding: false,
        },
        timeframe_ms: request.timeframe_ms,
        historical_observed: false,
        historical_rules: false,
        historical_fees: false,
        seed: request.seed,
        stop_fraction: None,
        take_profit_fraction: None,
    }
}

/// Prepared by the Research owner, never supplied as a trusted caller graph.
/// Retain the authored input through the ordinary job and immutable experiment.
pub(super) struct NamedJobInput {
    pub(super) request: PinnedNamedGraphBacktestSpec,
    fingerprint: ResearchSha256Ref,
    operation_revisions: CompositionRevisions,
}

impl NamedJobInput {
    pub(super) fn evidence(
        &self,
        result: &GraphOosResult,
    ) -> Result<PinnedNamedGraphBacktestEvidence, String> {
        let result_hash = named_result_hash(&self.fingerprint, &self.request.snapshot, result)?;
        pinned_evidence(
            &self.request,
            self.fingerprint.clone(),
            result_hash,
            &result.test.dataset_hash,
            self.operation_revisions.clone(),
        )
    }
}

pub(super) fn prepare_job_input(
    idempotency_key: String,
    request: PinnedNamedGraphBacktestSpec,
) -> Result<(ResearchRequest, NamedJobInput), CompositionAdmissionError> {
    let (compiled, _) = prepare_pinned_graph(&request)?;
    let operation_revisions = CompositionRevisions::capture([&compiled.expanded.graph]);
    let execution = ResearchRequest::GraphBacktest {
        idempotency_key,
        instruments: vec![request.instrument.clone()],
        timeframe_ms: request.timeframe_ms,
        start_ms: request.start_ms,
        end_ms: request.end_ms,
        input: GraphBacktestInput::PinnedDataset {
            artifact_id: request.dataset_artifact_id.as_str().to_owned(),
        },
        graph_signal: compiled.expanded,
        costs: ResearchCosts {
            maker_fee_bps: request.costs.maker_fee_bps,
            taker_fee_bps: request.costs.taker_fee_bps,
            slippage_bps: request.costs.slippage_bps,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: request.seed,
    };
    execution.validate_graph_backtest()?;
    Ok((
        execution,
        NamedJobInput {
            request: normalized_request(&request),
            fingerprint: compiled.fingerprint,
            operation_revisions,
        },
    ))
}

pub use okx_research_protocol::named_historical::PinnedNamedGraphGridSpec;

pub(super) struct NamedGridJobInput {
    pub(super) request: PinnedNamedGraphGridSpec,
}

/// The existing parameter instantiator owns all scalar rules. Copy back
/// only its scalar changes to the authored steps; never copy generated
/// references or operations into the named recipe.
fn candidate(
    recipe: &PinnedNamedGraphGridSpec,
    variant: &GraphVariant,
    template: &GraphSignalSpec,
) -> Result<NamedJobInput, CompositionAdmissionError> {
    recipe.validate_overrides(variant)?;
    let expanded = variant.instantiate(template)?;
    let mut request = recipe.template.clone();
    for parameter in &variant.overrides {
        let source = expanded
            .graph
            .steps
            .iter()
            .find(|step| step.id == parameter.step_id)
            .ok_or("NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP")?;
        let target = request
            .graph
            .graph
            .nodes
            .iter_mut()
            .find_map(|node| match node {
                SeriesNode::Step(step) if step.id == parameter.step_id => Some(step),
                _ => None,
            })
            .ok_or("NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP")?;
        target.period = source.period;
        target.quantile_bps = source.quantile_bps;
        target.threshold = source.threshold;
        target.factor = source.factor;
    }
    let (compiled, _) = prepare_pinned_graph(&request)?;
    if serde_json::to_value(&compiled.expanded).map_err(|e| e.to_string())?
        != serde_json::to_value(expanded).map_err(|e| e.to_string())?
    {
        return Err("NAMED_GRID_EXPANSION_MISMATCH".into());
    }
    Ok(NamedJobInput {
        request: normalized_request(&request),
        operation_revisions: CompositionRevisions::capture([&compiled.expanded.graph]),
        fingerprint: compiled.fingerprint,
    })
}

impl NamedGridJobInput {
    pub(super) fn candidate_evidence(
        &self,
        variant_id: &str,
        template: &GraphSignalSpec,
        result: &GraphOosResult,
    ) -> Result<PinnedNamedGraphBacktestEvidence, String> {
        let variant = self
            .request
            .variants
            .iter()
            .find(|variant| variant.id == variant_id)
            .ok_or("NAMED_GRID_VARIANT_MISSING")?;
        candidate(&self.request, variant, template)?.evidence(result)
    }
}

pub(super) fn prepare_grid_job_input(
    idempotency_key: String,
    mut request: PinnedNamedGraphGridSpec,
) -> Result<(ResearchRequest, NamedGridJobInput), CompositionAdmissionError> {
    let (compiled, range) = prepare_pinned_graph(&request.template)?;
    let template = &request.template;
    let execution = ResearchRequest::GraphGrid {
        idempotency_key,
        instruments: vec![template.instrument.clone()],
        timeframe_ms: template.timeframe_ms,
        start_ms: template.start_ms,
        end_ms: template.end_ms,
        input: GraphBacktestInput::PinnedDataset {
            artifact_id: template.dataset_artifact_id.as_str().to_owned(),
        },
        graph_signal: compiled.expanded.clone(),
        fragment: None,
        variants: request.variants.clone(),
        costs: ResearchCosts {
            maker_fee_bps: template.costs.maker_fee_bps,
            taker_fee_bps: template.costs.taker_fee_bps,
            slippage_bps: template.costs.slippage_bps,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: template.seed,
    };
    execution.validate_graph_grid()?;
    // Check the ordinary aggregate CPU/cell limits before compiling candidate
    // named recipes. The same core admission also drives the actual replay.
    okx_research::graph_grid::preflight_graph_grid_typed(
        &compiled.expanded,
        &request.variants,
        range.expected_bars,
    )?;
    for (index, variant) in request.variants.iter().enumerate() {
        candidate(&request, variant, &compiled.expanded)
            .map_err(|error| error.at_variant(index))?;
    }
    request.template = normalized_request(&request.template);
    Ok((execution, NamedGridJobInput { request }))
}

/// Bind the retained authored grid to its ordinary flat lineage and the
/// exact candidate receipt. Full economic verification stays in export.
pub(super) fn verify_grid_candidate_lineage(
    grid_input: &super::contracts::GraphGridInputs,
    experiment: &super::contracts::ExperimentInputs,
    variant: &GraphVariant,
) -> Result<(), String> {
    let mismatch = || "NAMED_GRID_LINEAGE_MISMATCH".to_owned();
    match (
        &grid_input.named_grid_recipe,
        &experiment.named_graph_evidence,
    ) {
        (None, None) => Ok(()),
        (Some(recipe), Some(evidence)) => {
            let (compiled, _) = prepare_pinned_graph(&recipe.template)?;
            if compiled.expanded != grid_input.graph_signal
                || grid_input.variants != recipe.variants
                || grid_input.dataset_artifact.as_str()
                    != recipe.template.dataset_artifact_id.as_str()
                || grid_input.execution != pinned_execution(&recipe.template, Mechanics::Spot)
                || grid_input.instrument != recipe.template.instrument
                || grid_input.timeframe_ms != recipe.template.timeframe_ms
                || grid_input.range.start_ms != recipe.template.start_ms
                || grid_input.range.end_ms != recipe.template.end_ms
                || grid_input.fragment.is_some()
            {
                return Err(mismatch());
            }
            let candidate = candidate(recipe, variant, &grid_input.graph_signal)?;
            let expected = pinned_evidence(
                &candidate.request,
                candidate.fingerprint,
                evidence.receipt.result_sha256.clone(),
                &grid_input.dataset_hash,
                candidate.operation_revisions,
            )?;
            if expected.schema != evidence.schema
                || expected.request != evidence.request
                || expected.receipt != evidence.receipt
                || (evidence.operation_revisions.is_some()
                    && expected.operation_revisions != evidence.operation_revisions)
            {
                return Err(mismatch());
            }
            Ok(())
        }
        _ => Err(mismatch()),
    }
}

/// Verify the original authored recipe against the very same replay performed
/// by ordinary immutable export; do not execute a second historical ledger.
pub(super) fn verify_job_evidence(
    evidence: &PinnedNamedGraphBacktestEvidence,
    inputs: &super::contracts::ExperimentInputs,
    metadata: &PinnedMetadata,
    spec: &GraphReplaySpec,
    result: &GraphOosResult,
) -> Result<(), String> {
    let request = &evidence.request;
    let (compiled, range) = prepare_pinned_graph(request)?;
    CompositionRevisions::require(
        evidence.operation_revisions.as_ref(),
        [&compiled.expanded.graph],
    )?;
    let input = NamedJobInput {
        request: normalized_request(request),
        operation_revisions: CompositionRevisions::capture([&compiled.expanded.graph]),
        fingerprint: compiled.fingerprint,
    };
    if evidence.schema != PinnedNamedGraphBacktestEvidence::SCHEMA
        || request.dataset_artifact_id.as_str() != inputs.dataset_artifact.as_str()
        || metadata.dataset_id != inputs.dataset_artifact.as_str()
        || request.instrument != inputs.instrument
        || request.timeframe_ms != inputs.timeframe_ms
        || request.start_ms != inputs.requested_range.start_ms
        || request.end_ms != inputs.requested_range.end_ms
        || metadata.bar_count != inputs.bar_count
        || metadata.bar_count as u64 != range.expected_bars
        || metadata.dataset_hash != result.test.dataset_hash
        || compiled.expanded != spec.graph
        || pinned_execution(request, metadata.mechanics.clone()) != spec.execution
        || input.evidence(result)?.receipt != evidence.receipt
    {
        return Err("PINNED_NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH".into());
    }
    Ok(())
}

/// Validate the complete graph and its projected source contracts before
/// loading existing immutable SPOT pages. There is no live source fallback.
pub fn pinned_named_graph_backtest(
    store: &ResearchArtifactStore,
    request: &PinnedNamedGraphBacktestSpec,
    cancel: &impl Fn() -> bool,
) -> Result<(NamedGraphBacktestResult, PinnedNamedGraphBacktestEvidence), String> {
    if cancel() {
        return Err("CANCELLED".into());
    }
    let (compiled, range) = prepare_pinned_graph(request)?;
    execute_pinned_prepared(store, request, compiled, range, cancel)
}

fn execute_pinned_prepared(
    store: &ResearchArtifactStore,
    request: &PinnedNamedGraphBacktestSpec,
    compiled: CompiledNamedGraph,
    range: ClosedRange,
    cancel: &impl Fn() -> bool,
) -> Result<(NamedGraphBacktestResult, PinnedNamedGraphBacktestEvidence), String> {
    if cancel() {
        return Err("CANCELLED".into());
    }
    let pinned = load_pinned_graph_dataset(
        store,
        request.dataset_artifact_id.as_str(),
        &PinnedExpected {
            instrument: &request.instrument,
            timeframe_ms: request.timeframe_ms,
            start_ms: request.start_ms,
            end_ms: request.end_ms,
        },
        10_000,
    )?;
    if pinned.metadata.bar_count as u64 != range.expected_bars
        || pinned.bars.len() != pinned.metadata.bar_count
    {
        return Err("PINNED_DATASET_MISMATCH".into());
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let spec = NamedGraphBacktestSpec {
        graph: request.graph.clone(),
        snapshot: request.snapshot.clone(),
        execution: pinned_execution(request, pinned.metadata.mechanics),
    };
    let operation_revisions = CompositionRevisions::capture([&compiled.expanded.graph]);
    let result = execute_prepared_backtest(pinned.bars.as_slice(), &spec, compiled, cancel)?;
    let evidence = pinned_evidence(
        request,
        result.graph_sha256.clone(),
        result.result_sha256.clone(),
        &pinned.metadata.dataset_hash,
        operation_revisions,
    )?;
    Ok((result, evidence))
}

/// Reopen immutable source pages and verify every identity against the
/// retained evidence. An absent, corrupt or incompatible dataset is an error.
pub fn replay_pinned_named_graph_backtest(
    store: &ResearchArtifactStore,
    evidence: &PinnedNamedGraphBacktestEvidence,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    if evidence.schema != PinnedNamedGraphBacktestEvidence::SCHEMA {
        return Err("PINNED_NAMED_GRAPH_BACKTEST_SCHEMA_UNSUPPORTED".into());
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let (compiled, range) = prepare_pinned_graph(&evidence.request)?;
    CompositionRevisions::require(
        evidence.operation_revisions.as_ref(),
        [&compiled.expanded.graph],
    )?;
    let (result, actual) =
        execute_pinned_prepared(store, &evidence.request, compiled, range, cancel)?;
    if actual.receipt != evidence.receipt {
        return Err("PINNED_NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research::strategy_registry::{Costs, Mechanics};
    use okx_research_protocol::named_graph::FunctionDefinition;
    use serde_json::json;

    fn recipe() -> NamedGraphBacktestSpec {
        let definitions: Vec<FunctionDefinition> = serde_json::from_value(json!([
            {
                "key": {"name": "rise", "revision": 1},
                "arguments": [{"name": "price", "unit": "price"}],
                "body": [
                    {"type":"step","id":"r","op":"returns_series","input":"price"},
                    {"type":"step","id":"positive","op":"greater_than","input":"r","threshold":0.0}
                ],
                "output": "positive",
                "output_unit": "boolean"
            },
            {
                "key": {"name": "alias", "revision": 1},
                "arguments": [{"name": "value", "unit": "boolean"}],
                "body": [],
                "output": "value",
                "output_unit": "boolean"
            }
        ]))
        .unwrap();
        let mut sorted = definitions.clone();
        sorted.sort_by(|left, right| left.key.cmp(&right.key));
        NamedGraphBacktestSpec {
            graph: serde_json::from_value(json!({
                "graph": {
                    "nodes": [
                        {"type":"call","id":"rising","function":{"name":"rise","revision":1},"arguments":["close"]},
                        {"type":"call","id":"signal","function":{"name":"alias","revision":1},"arguments":["rising"]}
                    ],
                    "result_steps": ["signal"]
                },
                "signal_step": "signal",
                "target_if_true": 1,
                "target_if_false": 0,
                "missing": "hold"
            }))
            .unwrap(),
            snapshot: NamedFunctionSnapshot {
                definitions,
                content_sha256: ResearchSha256Ref::new(canonical_sha256(&sorted).unwrap()).unwrap(),
            },
            execution: ReplayExecution {
                mechanics: Mechanics::Spot,
                costs: Costs {
                    maker_fee_bps: 2.0,
                    taker_fee_bps: 5.0,
                    slippage_bps: 2.0,
                    observed_funding: false,
                },
                timeframe_ms: 60_000,
                historical_observed: false,
                historical_rules: false,
                historical_fees: false,
                seed: 42,
                stop_fraction: None,
                take_profit_fraction: None,
            },
        }
    }

    fn bars() -> Vec<Bar> {
        (1..=100)
            .map(|index| {
                let open = 100.0 + index as f64;
                Bar {
                    time: index * 60_000,
                    open,
                    high: open + 2.0,
                    low: open - 1.0,
                    close: open + 1.0,
                    volume: 1.0,
                    funding_rate: None,
                }
            })
            .collect()
    }

    #[test]
    fn named_backtest_matches_flat_ledger_and_replays_serialized_recipe() {
        let recipe = recipe();
        let bars = bars();
        let named = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        let flat = GraphReplaySpec {
            graph: serde_json::from_value(json!({
                "version": GRAPH_SIGNAL_VERSION,
                "graph": {
                    "version": COMPOSITION_VERSION,
                    "steps": [
                        {"id":"r","op":"returns_series","input":"close"},
                        {"id":"positive","op":"greater_than","input":"r","threshold":0.0}
                    ],
                    "result_steps":["positive"]
                },
                "signal_step":"positive",
                "target_if_true":1,
                "target_if_false":0,
                "missing":"hold"
            }))
            .unwrap(),
            execution: recipe.execution.clone(),
        };
        let original = strategy_registry::graph_oos(&bars, &flat, &|| false).unwrap();
        assert_eq!(named.policy, original.policy);
        for (named, original) in [
            (&named.train, &original.train),
            (&named.test, &original.test),
        ] {
            assert_eq!(named.equity, original.equity);
            assert_eq!(
                canonical_sha256(&named.trades).unwrap(),
                canonical_sha256(&original.trades).unwrap()
            );
            assert_eq!(named.summary.pnl_exact, original.summary.pnl_exact);
            assert_eq!(named.summary.fees_exact, original.summary.fees_exact);
            assert_eq!(named.summary.funding_exact, original.summary.funding_exact);
        }
        assert_eq!(named.train.trades[0].time, bars[2].time);
        let reopened: NamedGraphBacktestSpec =
            serde_json::from_slice(&serde_json::to_vec(&recipe).unwrap()).unwrap();
        let replayed =
            replay_named_graph_backtest(&bars, &reopened, &named.result_sha256, &|| false).unwrap();
        assert_eq!(replayed.result_sha256, named.result_sha256);
    }

    #[test]
    fn named_backtest_pins_revisions_and_rejects_tampering() {
        let mut recipe = recipe();
        let bars = bars();
        let original = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        recipe.snapshot.definitions.reverse();
        assert_eq!(
            named_graph_backtest(&bars, &recipe, &|| false)
                .unwrap()
                .result_sha256,
            original.result_sha256
        );
        let mut revised = recipe.clone();
        let definition = revised
            .snapshot
            .definitions
            .iter_mut()
            .find(|item| item.key.name == "rise")
            .unwrap();
        definition.key.revision = 2;
        let error = named_graph_backtest(&bars, &revised, &|| false)
            .err()
            .unwrap();
        assert_eq!(error, "snapshot.content_sha256:MISMATCH");
        let mut value = serde_json::to_value(&revised.graph).unwrap();
        value["graph"]["nodes"][0]["function"]["revision"] = json!(2);
        revised.graph = serde_json::from_value(value).unwrap();
        revised.snapshot.content_sha256 = ResearchSha256Ref::new(
            canonical_sha256(&revised.snapshot.sorted_definitions()).unwrap(),
        )
        .unwrap();
        let result = named_graph_backtest(&bars, &revised, &|| false).unwrap();
        assert_ne!(result.graph_sha256, original.graph_sha256);
        assert_eq!(result.train.equity, original.train.equity);
        assert_eq!(
            replay_named_graph_backtest(&bars, &revised, &original.result_sha256, &|| false)
                .err()
                .unwrap(),
            "NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH"
        );
        assert_eq!(
            named_graph_backtest(&bars, &recipe, &|| true)
                .err()
                .unwrap(),
            "CANCELLED"
        );
    }

    #[test]
    fn named_backtest_train_is_independent_of_holdout_bars() {
        let recipe = recipe();
        let mut bars = bars();
        let first = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        for bar in &mut bars[first.policy.split_index..] {
            bar.open *= 1.5;
            bar.high *= 1.5;
            bar.low *= 1.5;
            bar.close *= 1.5;
        }
        let second = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        assert_eq!(first.graph_sha256, second.graph_sha256);
        assert_eq!(first.train.hash, second.train.hash);
        assert_ne!(first.test.hash, second.test.hash);
        assert_ne!(first.result_sha256, second.result_sha256);
    }
}
