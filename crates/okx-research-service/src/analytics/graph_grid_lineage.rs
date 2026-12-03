//! Immutable, bounded GraphGrid provenance: declared typed template + finite
//! overrides -> actual executed replay, without running the replay again.
//!
//! This proves the *identity* of an experiment, not the historical publication
//! of its source or the mathematical truth of persisted result aggregates.
use super::{
    contracts::{EvidenceRange, ExperimentInputs, ReplayManifest},
    pinned_dataset,
    result::{graph_grid_row, read_bounded_evidence},
};
use okx_research::{
    ArtifactId, ResearchArtifactStore, graph_signal::GraphSignalSpec, strategy_registry,
};
use okx_research_protocol::strategy_contract::{GraphFragment, GraphVariant};
use serde_json::{Value, json};

const GRID_INPUT_V1: &str = "okx.research.graph-grid-input/v1";
const GRID_INPUT_V2: &str = "okx.research.graph-grid-input/v2";
const LEGACY_SELECTION: &str = "predeclared_unranked_variants_no_holdout_selection";
const TRAIN_SELECTION: &str = "train_only_common_window_sharpe_v1";

/// A SHA-verified selected leaf with its complete immutable graph provenance.
/// Returning the original values lets callers reuse this proof for Export,
/// comparison and decision annotations without a second verification path.
#[derive(Debug, Clone)]
pub(super) struct GraphGridVariantLineage {
    pub leaf: Value,
    pub leaf_id: String,
    pub variant_id: String,
    pub graph_hash: String,
}

fn mismatch() -> String {
    "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH".into()
}

fn require_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(mismatch)
}

/// Verify exactly one declared grid variant. All reads are address-verified
/// immutable *manifests*, not the potentially million-row source dataset.
/// Full source-page verification and semantic reexecution are separate,
/// explicit bounded proof stages.
pub(super) fn verify_graph_grid_variant_lineage(
    store: &ResearchArtifactStore,
    root: &Value,
    index: usize,
) -> Result<GraphGridVariantLineage, String> {
    let row = graph_grid_row(store, root, index)?;
    let grid_input_id = require_str(root, "experiment_artifact")?;
    let grid_address = ArtifactId::try_from(grid_input_id).map_err(|_| mismatch())?;
    let grid_input: Value = read_bounded_evidence(store, &grid_address)?;
    let selection_contract = match root["schema"].as_str() {
        Some("okx.research.graph-grid/v1") => (GRID_INPUT_V1, LEGACY_SELECTION),
        Some("okx.research.graph-grid/v2") => (GRID_INPUT_V2, TRAIN_SELECTION),
        _ => return Err(mismatch()),
    };
    if grid_input["schema"] != selection_contract.0
        || grid_input["selection"] != selection_contract.1
        || grid_input["trading_authority"] != false
        || grid_input["historical_publication_time_verified"] != false
        || grid_input["dataset_artifact"] != root["dataset_artifact"]
        || grid_input["dataset_hash"] != root["dataset_hash"]
    {
        return Err(mismatch());
    }
    let variants: Vec<GraphVariant> =
        serde_json::from_value(grid_input["variants"].clone()).map_err(|_| mismatch())?;
    let count = root["total_rows"].as_u64().ok_or_else(mismatch)?;
    if variants.len() as u64 != count || variants.len() > 100 || index >= variants.len() {
        return Err(mismatch());
    }
    let template: GraphSignalSpec =
        serde_json::from_value(grid_input["graph_signal"].clone()).map_err(|_| mismatch())?;
    template.validate_structure().map_err(|_| mismatch())?;
    if !grid_input["fragment"].is_null() {
        let fragment: GraphFragment =
            serde_json::from_value(grid_input["fragment"].clone()).map_err(|_| mismatch())?;
        fragment
            .validate_structure(&template)
            .map_err(|_| mismatch())?;
        if fragment.content_sha256
            != okx_research::canonical_sha256(&fragment.steps).map_err(|_| mismatch())?
        {
            return Err(mismatch());
        }
    }
    let source_id = require_str(root, "dataset_artifact")?;
    let dataset_id = ArtifactId::try_from(source_id).map_err(|_| mismatch())?;
    let dataset: pinned_dataset::DatasetManifest = read_bounded_evidence(store, &dataset_id)?;
    let timeframe = grid_input["timeframe_ms"].as_u64().ok_or_else(mismatch)?;
    let start = grid_input["range"]["start_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let end = grid_input["range"]["end_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let bar_count = dataset.bar_count as u64;
    if timeframe == 0
        || end <= start
        || (end - start) / timeframe != bar_count
        || (end - start) % timeframe != 0
        || bar_count == 0
        || bar_count > 1_000_000
        || dataset.schema != pinned_dataset::DATASET_SCHEMA
        || root["dataset_hash"].as_str() != Some(dataset.dataset_hash.as_str())
        || grid_input["instrument"].as_str() != Some(dataset.instrument.as_str())
        || dataset.timeframe_ms != timeframe
        || dataset.start_ms != start
        || dataset.end_ms != end
    {
        return Err(mismatch());
    }
    let declared_cells = bar_count
        .checked_mul(template.graph.steps.len() as u64)
        .and_then(|value| value.checked_mul(count))
        .ok_or_else(mismatch)?;
    let materialized_bar_variants = bar_count.checked_mul(count).ok_or_else(mismatch)?;
    if root["declared_graph_cells"] != json!(declared_cells)
        || declared_cells > okx_research::graph_grid::MAX_GRAPH_GRID_DECLARED_CELLS
        || materialized_bar_variants > okx_research::graph_grid::MAX_GRAPH_GRID_RESULT_BAR_VARIANTS
        || root["summary"]["variants_completed"] != json!(count)
        || root["summary"]["selection"] != selection_contract.1
    {
        return Err(mismatch());
    }
    // Apply the producer's *aggregate* admission bounds before compiling any
    // variant recovered from external immutable evidence.
    let declared_variant = &variants[index];
    let graph = declared_variant
        .instantiate(&template)
        .map_err(|_| mismatch())?;
    let graph_hash = okx_research::canonical_sha256(&graph).map_err(|_| mismatch())?;
    if row["variant_id"] != declared_variant.id || row["graph_hash"] != graph_hash {
        return Err(mismatch());
    }
    let leaf_id = require_str(&row, "result_id")?.to_owned();
    let leaf_address = ArtifactId::try_from(leaf_id.as_str()).map_err(|_| mismatch())?;
    let leaf: Value = read_bounded_evidence(store, &leaf_address)?;
    let typed_leaf: ReplayManifest =
        serde_json::from_value(leaf.clone()).map_err(|_| mismatch())?;
    let experiment_artifact = require_str(&leaf, "experiment_artifact")?.to_owned();
    let experiment_id =
        ArtifactId::try_from(experiment_artifact.as_str()).map_err(|_| mismatch())?;
    let experiment: Value = read_bounded_evidence(store, &experiment_id)?;
    let typed: ExperimentInputs =
        serde_json::from_value(experiment.clone()).map_err(|_| mismatch())?;
    let graph_spec = typed.graph_spec.as_ref().ok_or_else(mismatch)?;
    let grid_execution: strategy_registry::ReplayExecution =
        serde_json::from_value(grid_input["execution"].clone()).map_err(|_| mismatch())?;
    let oos = typed_leaf.graph_oos.as_ref().ok_or_else(mismatch)?;
    super::named_graph::verify_grid_candidate_lineage(
        &grid_input,
        &experiment,
        &template,
        declared_variant,
    )
    .map_err(|_| mismatch())?;
    let code_version = typed.code_version.as_str();
    let warmup = typed.graph_warmup_bars.ok_or_else(mismatch)?;
    let policy = typed.graph_oos_policy.ok_or_else(mismatch)?;
    // The frozen v1 contract is always exactly 70/30, regardless of how a
    // later native compiler may compute its own OOS policy.
    if policy.version != 1
        || policy.split != strategy_registry::GraphOosSplit::Train70Holdout30
        || policy.selection != strategy_registry::GraphOosSelection::FixedGraphNoModelFitting
        || policy.split_index != (bar_count as usize * 7 / 10)
        || policy.train_score_start_index != warmup
        || policy.test_score_start_index != policy.split_index
        || policy.split_index >= bar_count as usize
        || policy.split_index < warmup.saturating_add(2)
        || (bar_count as usize).saturating_sub(policy.split_index) < 2
    {
        return Err(mismatch());
    }
    // Structural lineage is intentionally version-tolerant. A future native
    // replay or OOS-policy implementation may differ from the one that created
    // an already-pinned decision. Current-version artifacts receive the extra
    // compiler/policy consistency check; older code versions retain their
    // SHA-bound recorded policy, with semantic reexecution remaining *unproven*.
    if code_version == strategy_registry::CAUSAL_REPLAY_VERSION {
        let checked_warmup = okx_research::graph_signal::preflight_graph(&graph, bar_count)
            .map_err(|_| mismatch())?;
        let checked_policy =
            strategy_registry::graph_oos_policy(bar_count as usize, checked_warmup)
                .map_err(|_| mismatch())?;
        if warmup != checked_warmup || policy != checked_policy {
            return Err(mismatch());
        }
    }
    let holdout_start = start
        .checked_add(
            (policy.split_index as u64)
                .checked_mul(timeframe)
                .ok_or_else(mismatch)?,
        )
        .ok_or_else(mismatch)?;
    let train_start = start
        .checked_add(
            (warmup as u64)
                .checked_mul(timeframe)
                .ok_or_else(mismatch)?,
        )
        .ok_or_else(mismatch)?;
    let range = EvidenceRange {
        start_ms: start,
        end_ms: end,
    };
    let train_range = EvidenceRange {
        start_ms: train_start,
        end_ms: holdout_start,
    };
    let holdout_range = EvidenceRange {
        start_ms: holdout_start,
        end_ms: end,
    };
    let train_summary: strategy_registry::Summary =
        serde_json::from_value(row["train"]["summary"].clone()).map_err(|_| mismatch())?;
    let holdout_summary: strategy_registry::Summary =
        serde_json::from_value(row["holdout"]["summary"].clone()).map_err(|_| mismatch())?;
    let row_train_range: EvidenceRange =
        serde_json::from_value(row["train"]["range"].clone()).map_err(|_| mismatch())?;
    let row_holdout_range: EvidenceRange =
        serde_json::from_value(row["holdout"]["range"].clone()).map_err(|_| mismatch())?;
    if typed.graph_grid_input.as_ref() != Some(&grid_address)
        || typed.variant_id.as_deref() != Some(declared_variant.id.as_str())
        || typed.variant_graph_hash.as_deref() != Some(graph_hash.as_str())
        || graph_spec.graph != graph
        || graph_spec.execution != grid_execution
        || typed.dataset_artifact != dataset_id
        || !matches!(&typed.graph_input, Some(okx_research_protocol::analytics::GraphBacktestInput::PinnedDataset { artifact_id }) if artifact_id.as_str() == source_id)
        || typed.requested_range != range
        || typed.effective_range != range
        || typed.instrument != dataset.instrument
        || typed.timeframe_ms != timeframe
        || typed.bar_count as u64 != bar_count
        || typed.economic_basis != dataset.economic_basis
        || typed_leaf.code_version != code_version
        || typed_leaf.experiment_artifact.as_ref() != Some(&experiment_id)
        || typed_leaf.dataset_artifact != dataset_id
        || typed_leaf.dataset_hash != dataset.dataset_hash
        || typed_leaf.graph_signal.as_ref() != Some(&graph)
        || oos.schema != "okx.research.graph-oos/v1"
        || oos.policy != policy
        || typed_leaf.summary != oos.holdout.summary
        || typed_leaf.hash != oos.holdout.result_hash
        || typed_leaf.dataset_hash != oos.holdout.dataset_hash
        || typed_leaf.summary != holdout_summary
        || oos.train.summary != train_summary
        || typed_leaf.total_trades != typed_leaf.summary.trades
        || row_train_range != train_range
        || row_holdout_range != holdout_range
        || oos.train_range != row_train_range
        || oos.holdout_range != row_holdout_range
    {
        return Err(mismatch());
    }
    Ok(GraphGridVariantLineage {
        leaf,
        leaf_id,
        variant_id: declared_variant.id.clone(),
        graph_hash,
    })
}
