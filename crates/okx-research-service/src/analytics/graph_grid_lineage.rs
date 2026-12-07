//! Immutable, bounded GraphGrid provenance: declared typed template + finite
//! overrides -> actual executed replay, without running the replay again.
//!
//! This proves the *identity* of an experiment, not the historical publication
//! of its source or the mathematical truth of persisted result aggregates.
use super::{
    contracts::{
        EvidenceRange, ExperimentInputs, GraphGridInputs, GraphGridManifest, ReplayManifest,
    },
    pinned_dataset,
    result::{graph_grid_row, read_bounded_evidence},
};
use okx_research::{ResearchArtifactStore, strategy_registry};

/// A SHA-verified selected leaf with its complete immutable graph provenance.
/// Retain the native verified replay and experiment for all consumers.
pub(super) struct GraphGridVariantLineage {
    pub leaf: ReplayManifest,
    pub experiment: ExperimentInputs,
    pub leaf_id: String,
    pub variant_id: String,
    pub graph_hash: String,
}

impl std::fmt::Debug for GraphGridVariantLineage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GraphGridVariantLineage")
            .field("leaf_id", &self.leaf_id)
            .field("variant_id", &self.variant_id)
            .field("graph_hash", &self.graph_hash)
            .finish_non_exhaustive()
    }
}

/// Structural readers may inspect a missing historical revision only under
/// their existing checks; no such evidence grants semantic replay. A known
/// mismatch, unlike a missing record, must never reach current compilation.
fn reject_incompatible_graph_revisions(inputs: &ExperimentInputs) -> Result<(), String> {
    match inputs.require_graph_revisions() {
        Ok(()) | Err("COMPOSITION_REVISIONS_UNAVAILABLE") => Ok(()),
        Err(reason) => Err(reason.into()),
    }
}

/// Check the finite, SHA-bound leaf roster before any current graph admission.
/// This reads only existing evidence manifests, never market-data pages.
pub(super) fn reject_incompatible_grid_revisions(
    store: &ResearchArtifactStore,
    root: &GraphGridManifest,
) -> Result<(), String> {
    root.validate()?;
    for leaf_id in &root.variant_artifacts {
        let leaf: ReplayManifest = read_bounded_evidence(store, leaf_id)?;
        let experiment_id = leaf.experiment_artifact.as_ref().ok_or_else(mismatch)?;
        let experiment: ExperimentInputs = read_bounded_evidence(store, experiment_id)?;
        reject_incompatible_graph_revisions(&experiment)?;
    }
    Ok(())
}

fn mismatch() -> String {
    "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH".into()
}

/// Verify exactly one declared grid variant. All reads are address-verified
/// immutable *manifests*, not the potentially million-row source dataset.
/// Full source-page verification and semantic reexecution are separate,
/// explicit bounded proof stages.
pub(super) fn verify_graph_grid_variant_lineage(
    store: &ResearchArtifactStore,
    root: &GraphGridManifest,
    index: usize,
) -> Result<GraphGridVariantLineage, String> {
    let row = graph_grid_row(store, root, index)?;
    let grid_address = &root.experiment_artifact;
    let grid_input: GraphGridInputs =
        read_bounded_evidence(store, grid_address).map_err(|_| mismatch())?;
    if grid_input.trading_authority
        || grid_input.historical_publication_time_verified
        || root.dataset_artifact != grid_input.dataset_artifact
        || root.dataset_hash.as_str() != grid_input.dataset_hash
    {
        return Err(mismatch());
    }
    let variants = &grid_input.variants;
    let count = root.total_rows as u64;
    if variants.len() as u64 != count || variants.len() > 100 || index >= variants.len() {
        return Err(mismatch());
    }
    let template = &grid_input.graph_signal;
    template.validate_structure().map_err(|_| mismatch())?;
    if let Some(fragment) = &grid_input.fragment {
        fragment
            .validate_structure(template)
            .map_err(|_| mismatch())?;
        if fragment.content_sha256
            != okx_research::canonical_sha256(&fragment.steps).map_err(|_| mismatch())?
        {
            return Err(mismatch());
        }
    }
    let dataset_id = &root.dataset_artifact;
    let source_id = dataset_id.as_str();
    let dataset: pinned_dataset::DatasetManifest = read_bounded_evidence(store, dataset_id)?;
    let timeframe = grid_input.timeframe_ms;
    let start = grid_input.range.start_ms;
    let end = grid_input.range.end_ms;
    let bar_count = dataset.bar_count as u64;
    if timeframe == 0
        || end <= start
        || (end - start) / timeframe != bar_count
        || !(end - start).is_multiple_of(timeframe)
        || bar_count == 0
        || bar_count > 1_000_000
        || dataset.schema != pinned_dataset::DATASET_SCHEMA
        || root.dataset_hash.as_str() != dataset.dataset_hash
        || grid_input.instrument != dataset.instrument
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
    if root.declared_graph_cells != declared_cells
        || declared_cells > okx_research::graph_grid::MAX_GRAPH_GRID_DECLARED_CELLS
        || materialized_bar_variants > okx_research::graph_grid::MAX_GRAPH_GRID_RESULT_BAR_VARIANTS
    {
        return Err(mismatch());
    }
    // Apply the producer's *aggregate* admission bounds before compiling any
    // variant recovered from external immutable evidence.
    let declared_variant = &variants[index];
    let graph = declared_variant
        .instantiate(template)
        .map_err(|_| mismatch())?;
    let graph_hash = okx_research::canonical_sha256(&graph).map_err(|_| mismatch())?;
    if row.variant_id != declared_variant.id || row.graph_hash.as_str() != graph_hash {
        return Err(mismatch());
    }
    let leaf_id = row.result_id.as_str().to_owned();
    let typed_leaf: ReplayManifest =
        read_bounded_evidence(store, &row.result_id).map_err(|error| {
            if error == "ARTIFACT_CORRUPT" {
                mismatch()
            } else {
                error
            }
        })?;
    let experiment_id = typed_leaf
        .experiment_artifact
        .as_ref()
        .ok_or_else(mismatch)?;
    let typed: ExperimentInputs =
        read_bounded_evidence(store, experiment_id).map_err(|_| mismatch())?;
    // A known incompatible revision is not corrupt evidence and must be
    // diagnosed before the current compiler recomputes its warmup.
    reject_incompatible_graph_revisions(&typed)?;
    let graph_spec = typed.graph_spec.as_ref().ok_or_else(mismatch)?;
    let oos = typed_leaf.graph_oos.as_ref().ok_or_else(mismatch)?;
    super::named_graph::verify_grid_candidate_lineage(&grid_input, &typed, declared_variant)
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
    if typed.graph_grid_input.as_ref() != Some(grid_address)
        || typed.variant_id.as_deref() != Some(declared_variant.id.as_str())
        || typed.variant_graph_hash.as_deref() != Some(graph_hash.as_str())
        || graph_spec.graph != graph
        || graph_spec.execution != grid_input.execution
        || &typed.dataset_artifact != dataset_id
        || !matches!(&typed.graph_input, Some(okx_research_protocol::analytics::GraphBacktestInput::PinnedDataset { artifact_id }) if artifact_id.as_str() == source_id)
        || typed.requested_range != range
        || typed.effective_range != range
        || typed.instrument != dataset.instrument
        || typed.timeframe_ms != timeframe
        || typed.bar_count as u64 != bar_count
        || typed.economic_basis != dataset.economic_basis
        || typed_leaf.code_version != code_version
        || &typed_leaf.dataset_artifact != dataset_id
        || typed_leaf.dataset_hash != dataset.dataset_hash
        || typed_leaf.graph_signal.as_ref() != Some(&graph)
        || oos.schema != "okx.research.graph-oos/v1"
        || oos.policy != policy
        || typed_leaf.summary != oos.holdout.summary
        || typed_leaf.hash != oos.holdout.result_hash
        || typed_leaf.dataset_hash != oos.holdout.dataset_hash
        || typed_leaf.summary != row.holdout.summary
        || oos.train.summary != row.train.summary
        || typed_leaf.total_trades != typed_leaf.summary.trades
        || row.train.range != train_range
        || row.holdout.range != holdout_range
        || oos.train_range != row.train.range
        || oos.holdout_range != row.holdout.range
    {
        return Err(mismatch());
    }
    Ok(GraphGridVariantLineage {
        leaf: typed_leaf,
        experiment: typed,
        leaf_id,
        variant_id: declared_variant.id.clone(),
        graph_hash,
    })
}
