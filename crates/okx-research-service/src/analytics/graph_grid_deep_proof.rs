//! Bounded, read-only semantic proof for an entire immutable GraphGrid v2.
//!
//! The train-only winner is proved separately. This module verifies *every*
//! published train/holdout leaf using the existing single-replay export proof,
//! including its native replay, trade/equity pages and economic cashflow audit.
//! It does not introduce another replay implementation or change any artifact.
use super::{
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    graph_grid_selection::TrainSelectionSemanticProof,
    result::{read_verified_result, verify_export_manifest},
};
use okx_research::{
    ResearchArtifactStore, graph_grid::preflight_graph_grid, graph_signal::GraphSignalSpec,
    strategy_registry,
};
use okx_research_protocol::strategy_contract::GraphVariant;
use serde_json::Value;

const MAX_BARS: u64 = 8_192;
const MAX_WORK_UNITS: u64 = 65_536;
// Each leaf proof reads and hashes the original dataset as well as performing
// native train/holdout replay. Keep synchronous MCP export predictable even
// when a grid was legally admitted with one hundred very short variants.
const MAX_VARIANTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GridSemanticProof {
    Verified { variants_reexecuted: usize },
    NotPerformed(&'static str),
}

fn mismatch() -> String {
    "GRAPH_GRID_SEMANTIC_REEXECUTION_MISMATCH".into()
}

/// Structural integrity and train-selection semantics are checked by the
/// caller before this optional, relatively expensive batch-wide proof.
/// Budget and version admission precede *all* source-page reads in this stage.
pub(super) fn verify_grid_semantics(
    store: &ResearchArtifactStore,
    root: &Value,
    train_proof: TrainSelectionSemanticProof,
) -> Result<GridSemanticProof, String> {
    if root["schema"] != "okx.research.graph-grid/v2" {
        return Ok(GridSemanticProof::NotPerformed("GRAPH_GRID_V2_REQUIRED"));
    }
    let grid_input_id = root["experiment_artifact"].as_str().ok_or_else(mismatch)?;
    let input: Value = read_verified_result(store, grid_input_id)?;
    let start = input["range"]["start_ms"].as_u64().ok_or_else(mismatch)?;
    let end = input["range"]["end_ms"].as_u64().ok_or_else(mismatch)?;
    let step = input["timeframe_ms"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(mismatch)?;
    let bars = end
        .checked_sub(start)
        .filter(|n| *n > 0)
        .filter(|n| n % step == 0)
        .map(|n| n / step)
        .ok_or_else(mismatch)?;
    let template: GraphSignalSpec =
        serde_json::from_value(input["graph_signal"].clone()).map_err(|_| mismatch())?;
    let variants: Vec<GraphVariant> =
        serde_json::from_value(input["variants"].clone()).map_err(|_| mismatch())?;
    let admission = preflight_graph_grid(&template, &variants, bars).map_err(|_| mismatch())?;
    if input["schema"] != "okx.research.graph-grid-input/v2"
        || root["total_rows"].as_u64() != Some(variants.len() as u64)
        || root["declared_graph_cells"].as_u64() != Some(admission.declared_cells())
    {
        return Err(mismatch());
    }
    // A train score, OOS train and OOS holdout each evaluate the graph; the
    // fourth unit reserves work for audits, validation and source-page reads.
    // Checked arithmetic prevents a forged input from evading admission.
    let work = admission.declared_cells().checked_mul(4);
    if bars > MAX_BARS || variants.len() > MAX_VARIANTS || work.is_none_or(|n| n > MAX_WORK_UNITS) {
        return Ok(GridSemanticProof::NotPerformed(
            "GRAPH_GRID_REEXECUTION_BUDGET_EXCEEDED",
        ));
    }

    // Verify the whole immutable provenance DAG and all code versions before
    // performing even one expensive leaf replay. A historical calculation
    // with another kernel is unreadably *unproven*, not necessarily corrupt.
    let mut leaves = Vec::with_capacity(variants.len());
    for index in 0..variants.len() {
        let lineage = verify_graph_grid_variant_lineage(store, root, index)?;
        let experiment_id = lineage.leaf["experiment_artifact"]
            .as_str()
            .ok_or_else(mismatch)?;
        let experiment: Value = read_verified_result(store, experiment_id)?;
        if lineage.leaf["code_version"] != strategy_registry::CAUSAL_REPLAY_VERSION
            || experiment["code_version"] != strategy_registry::CAUSAL_REPLAY_VERSION
        {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_REPLAY_CODE_VERSION_UNSUPPORTED",
            ));
        }
        leaves.push(lineage.leaf);
    }
    if !matches!(train_proof, TrainSelectionSemanticProof::Verified) {
        return Ok(GridSemanticProof::NotPerformed(
            "GRAPH_GRID_TRAIN_SELECTION_REEXECUTION_NOT_PERFORMED",
        ));
    }
    for leaf in &leaves {
        // This established verifier checks complete source pages, both OOS
        // segments, all recorded trades/equity and exact economic cashflows.
        // A SHA-valid but semantically forged leaf is an error, never a
        // successful proof or a budget-related NotPerformed.
        let proof = verify_export_manifest(store, leaf).map_err(|_| mismatch())?;
        if proof["semantic_reexecution_verified"] != true {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_LEAF_REEXECUTION_UNAVAILABLE",
            ));
        }
        if proof["sources_verified"] != true
            || proof["counts_verified"] != true
            || proof["summary_trades_reconciled"] != true
            || proof["quality"] != "complete"
        {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_LEAF_SOURCE_PROOF_UNAVAILABLE",
            ));
        }
    }
    Ok(GridSemanticProof::Verified {
        variants_reexecuted: leaves.len(),
    })
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn proof_has_stricter_aggregate_bounds_than_batch_admission() {
        assert!(
            240_u64
                .checked_mul(2)
                .and_then(|n| n.checked_mul(2))
                .and_then(|n| n.checked_mul(4))
                .is_some_and(|n| n <= MAX_WORK_UNITS)
        );
        assert!(
            8192_u64
                .checked_mul(3)
                .and_then(|n| n.checked_mul(4))
                .is_none_or(|n| n > MAX_WORK_UNITS)
        );
        assert_eq!(MAX_VARIANTS, 16);
    }
}
