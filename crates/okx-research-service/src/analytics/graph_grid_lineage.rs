//! Immutable, bounded GraphGrid provenance: declared typed template + finite
//! overrides -> actual executed replay, without running the replay again.
//!
//! This proves the *identity* of an experiment, not the historical publication
//! of its source or the mathematical truth of persisted result aggregates.
use super::{
    pinned_dataset,
    result::{graph_grid_row, read_verified_result},
};
use okx_research::{ResearchArtifactStore, graph_signal::GraphSignalSpec, strategy_registry};
use okx_research_protocol::strategy_contract::{GraphFragment, GraphVariant};
use serde_json::{Value, json};

const GRID_INPUT_V1: &str = "okx.research.graph-grid-input/v1";
const GRID_INPUT_V2: &str = "okx.research.graph-grid-input/v2";
const LEGACY_SELECTION: &str = "predeclared_unranked_variants_no_holdout_selection";
const TRAIN_SELECTION: &str = "train_only_common_window_sharpe_v1";
const LEAF_INPUT_SCHEMA: &str = "okx.research.experiment-inputs/v1";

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
    let grid_input: Value = read_verified_result(store, grid_input_id)?;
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
    let dataset: Value = read_verified_result(store, source_id)?;
    let timeframe = grid_input["timeframe_ms"].as_u64().ok_or_else(mismatch)?;
    let start = grid_input["range"]["start_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let end = grid_input["range"]["end_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let bar_count = dataset["bar_count"].as_u64().ok_or_else(mismatch)?;
    if timeframe == 0
        || end <= start
        || (end - start) / timeframe != bar_count
        || (end - start) % timeframe != 0
        || bar_count == 0
        || bar_count > 1_000_000
        || dataset["schema"] != pinned_dataset::DATASET_SCHEMA
        || dataset["dataset_hash"] != root["dataset_hash"]
        || dataset["instrument"] != grid_input["instrument"]
        || dataset["timeframe_ms"] != grid_input["timeframe_ms"]
        || dataset["start_ms"] != grid_input["range"]["start_ms"]
        || dataset["end_ms"] != grid_input["range"]["end_ms"]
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
    let leaf: Value = read_verified_result(store, &leaf_id)?;
    let experiment_artifact = require_str(&leaf, "experiment_artifact")?.to_owned();
    let experiment: Value = read_verified_result(store, &experiment_artifact)?;
    super::named_graph::verify_grid_candidate_lineage(
        &grid_input,
        &experiment,
        &template,
        declared_variant,
    )
    .map_err(|_| mismatch())?;
    let code_version = require_str(&experiment, "code_version")?;
    let warmup = experiment["graph_warmup_bars"]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(mismatch)?;
    let policy: strategy_registry::GraphOosPolicy =
        serde_json::from_value(experiment["graph_oos_policy"].clone()).map_err(|_| mismatch())?;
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
    if experiment["schema"] != LEAF_INPUT_SCHEMA
        || experiment["graph_grid_input"] != grid_input_id
        || experiment["variant_id"] != declared_variant.id
        || experiment["variant_graph_hash"] != graph_hash
        || experiment["graph_spec"]["graph"] != json!(graph)
        || experiment["graph_spec"]["execution"] != grid_input["execution"]
        || experiment["graph_warmup_bars"] != json!(warmup)
        || experiment["graph_oos_policy"] != json!(policy)
        || experiment["dataset_artifact"] != root["dataset_artifact"]
        || experiment["graph_input"]["kind"] != "pinned_dataset"
        || experiment["graph_input"]["artifact_id"] != root["dataset_artifact"]
        || experiment["requested_range"] != grid_input["range"]
        || experiment["effective_range"] != grid_input["range"]
        || experiment["instrument"] != grid_input["instrument"]
        || experiment["timeframe_ms"] != grid_input["timeframe_ms"]
        || experiment["bar_count"] != json!(bar_count)
        || experiment["economic_basis"] != dataset["economic_basis"]
        || leaf["code_version"] != code_version
        || leaf["experiment_artifact"] != experiment_artifact
        || leaf["dataset_artifact"] != root["dataset_artifact"]
        || leaf["dataset_hash"] != root["dataset_hash"]
        || leaf["graph_signal"] != json!(graph)
        || leaf["graph_oos"]["schema"] != "okx.research.graph-oos/v1"
        || leaf["graph_oos"]["policy"] != json!(policy)
        || leaf["summary"] != leaf["graph_oos"]["holdout"]["summary"]
        || leaf["hash"] != leaf["graph_oos"]["holdout"]["result_hash"]
        || leaf["dataset_hash"] != leaf["graph_oos"]["holdout"]["dataset_hash"]
        || leaf["summary"] != row["holdout"]["summary"]
        || leaf["graph_oos"]["train"]["summary"] != row["train"]["summary"]
        || leaf["total_trades"] != leaf["summary"]["trades"]
        || row["train"]["range"] != json!({"start_ms":train_start,"end_ms":holdout_start})
        || row["holdout"]["range"] != json!({"start_ms":holdout_start,"end_ms":end})
        || leaf["graph_oos"]["train_range"] != row["train"]["range"]
        || leaf["graph_oos"]["holdout_range"] != row["holdout"]["range"]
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
