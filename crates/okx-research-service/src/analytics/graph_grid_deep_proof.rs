//! Bounded, read-only semantic proof for an entire immutable GraphGrid v2.
//!
//! The train-only winner is proved separately. This module verifies *every*
//! published train/holdout leaf using the existing single-replay export proof,
//! including its native replay, trade/equity pages and economic cashflow audit.
//! It does not introduce another replay implementation or change any artifact.
use super::{
    contracts::{GraphGridInputs, GraphGridManifest},
    graph_grid_lineage::{reject_incompatible_grid_revisions, verify_graph_grid_variant_lineage},
    graph_grid_selection::TrainSelectionSemanticProof,
    result::{read_bounded_evidence, verify_replay_with_budget},
    result_reexecution::ReplayProofBudget,
};
use okx_research::{
    ResearchArtifactStore,
    graph_grid::{GraphGridAdmission, preflight_graph_grid},
    strategy_registry,
};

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

// Admission has already compiled each variant and accounted for weighted
// operation costs. Reuse that exact work estimate instead of recompiling.
// Fourfold reservation covers train, OOS replay and audit work.
fn proof_work(admission: &GraphGridAdmission, bars: u64) -> Option<u64> {
    if admission.declared_bars() != bars {
        return None;
    }
    admission.declared_work_units().checked_mul(4)
}

/// Structural integrity and train-selection semantics are checked by the
/// caller before this optional, relatively expensive batch-wide proof.
/// Budget and version admission precede *all* source-page reads in this stage.
pub(super) fn verify_grid_semantics(
    store: &ResearchArtifactStore,
    root: &GraphGridManifest,
    train_proof: TrainSelectionSemanticProof,
) -> Result<GridSemanticProof, String> {
    verify_grid_semantics_with_budget(
        store,
        root,
        train_proof,
        ReplayProofBudget::SYNCHRONOUS,
        MAX_VARIANTS,
        &|| false,
    )
}

pub(super) fn verify_grid_semantics_with_budget(
    store: &ResearchArtifactStore,
    root: &GraphGridManifest,
    train_proof: TrainSelectionSemanticProof,
    budget: ReplayProofBudget,
    max_variants: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<GridSemanticProof, String> {
    if cancelled() {
        return Err("CANCELLED".into());
    }
    root.validate().map_err(|_| mismatch())?;
    let input: GraphGridInputs = read_bounded_evidence(store, &root.experiment_artifact)?;
    let start = input.range.start_ms;
    let end = input.range.end_ms;
    let step = input.timeframe_ms;
    if step == 0 {
        return Err(mismatch());
    }
    let bars = end
        .checked_sub(start)
        .filter(|n| *n > 0)
        .filter(|n| n % step == 0)
        .map(|n| n / step)
        .ok_or_else(mismatch)?;
    let variants = &input.variants;
    reject_incompatible_grid_revisions(store, root)?;
    let admission =
        preflight_graph_grid(&input.graph_signal, variants, bars).map_err(|_| mismatch())?;
    if root.total_rows != variants.len() || root.declared_graph_cells != admission.declared_cells()
    {
        return Err(mismatch());
    }
    // A train score, OOS train and OOS holdout each evaluate the graph; the
    // fourth unit reserves work for audits, validation and source-page reads.
    // Checked arithmetic prevents a forged input from evading admission.
    let work = proof_work(&admission, bars);
    if bars > budget.max_bars
        || variants.len() > max_variants
        || work.is_none_or(|n| n > budget.max_work_units)
    {
        return Ok(GridSemanticProof::NotPerformed(
            "GRAPH_GRID_REEXECUTION_BUDGET_EXCEEDED",
        ));
    }

    // Verify the whole immutable provenance DAG and all code versions before
    // performing even one expensive leaf replay. A historical calculation
    // with another kernel is unreadably *unproven*, not necessarily corrupt.
    let mut leaves = Vec::with_capacity(variants.len());
    for index in 0..variants.len() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let lineage = verify_graph_grid_variant_lineage(store, root, index)?;
        if lineage.leaf.code_version != strategy_registry::CAUSAL_REPLAY_VERSION
            || lineage.experiment.code_version != strategy_registry::CAUSAL_REPLAY_VERSION
        {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_REPLAY_CODE_VERSION_UNSUPPORTED",
            ));
        }
        leaves.push(lineage);
    }
    if !matches!(train_proof, TrainSelectionSemanticProof::Verified) {
        return Ok(GridSemanticProof::NotPerformed(
            "GRAPH_GRID_TRAIN_SELECTION_REEXECUTION_NOT_PERFORMED",
        ));
    }
    for lineage in &leaves {
        // This established verifier checks complete source pages, both OOS
        // segments, all recorded trades/equity and exact economic cashflows.
        // A SHA-valid but semantically forged leaf is an error, never a
        // successful proof or a budget-related NotPerformed.
        let proof = verify_replay_with_budget(
            store,
            &lineage.leaf,
            Some(&lineage.experiment),
            budget,
            cancelled,
        )
        .map_err(|reason| {
            if reason == "CANCELLED" {
                reason
            } else {
                mismatch()
            }
        })?;
        if !proof.semantic_reexecution_verified {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_LEAF_REEXECUTION_UNAVAILABLE",
            ));
        }
        if !proof.sources_verified
            || !proof.counts_verified
            || !proof.summary_trades_reconciled
            || !proof.complete()
        {
            return Ok(GridSemanticProof::NotPerformed(
                "GRAPH_GRID_LEAF_SOURCE_PROOF_UNAVAILABLE",
            ));
        }
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(GridSemanticProof::Verified {
        variants_reexecuted: leaves.len(),
    })
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    use okx_research::graph_signal::GraphSignalSpec;
    use okx_research_protocol::strategy_contract::GraphVariant;
    use serde_json::json;

    fn graph(op: &str, period: u16, quantile: Option<u16>) -> GraphSignalSpec {
        let mut window = json!({"id":"window","op":op,"input":"close","period":period});
        if let Some(bps) = quantile {
            window["quantile_bps"] = json!(bps);
        }
        serde_json::from_value(json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                window,
                {"id":"above","op":"greater_than_series","input":"close","other":"window"}
            ],"result_steps":["above"]},
            "signal_step":"above","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }

    #[test]
    fn proof_has_stricter_aggregate_bounds_than_batch_admission() {
        let low_cost: GraphVariant = serde_json::from_value(json!({
            "id":"mean3","overrides":[{"step_id":"window",
                "parameter":{"kind":"period","value":3}}]
        }))
        .unwrap();
        let mean = preflight_graph_grid(&graph("rolling_mean", 2, None), &[low_cost], 240).unwrap();
        // rolling_mean=3 and greater_than_series=2 declared CPU units/bar.
        assert_eq!(proof_work(&mean, 240), Some(240 * 5 * 4));
        assert!(proof_work(&mean, 240).unwrap() <= ReplayProofBudget::SYNCHRONOUS.max_work_units);

        let quantile_variant: GraphVariant = serde_json::from_value(json!({
            "id":"q25","overrides":[{"step_id":"window",
                "parameter":{"kind":"quantile_bps","value":2500}}]
        }))
        .unwrap();
        // This valid batch costs only 16,384 declared cells, but repeating a
        // 1,000-point sort across 8,192 bars is far above the export CPU cap.
        let quantile = preflight_graph_grid(
            &graph("rolling_quantile", 1000, Some(5000)),
            &[quantile_variant],
            8192,
        )
        .unwrap();
        assert_eq!(quantile.declared_cells(), 8192 * 2);
        // rolling_quantile=period (1000); greater_than_series=2.
        assert_eq!(proof_work(&quantile, 8192), Some(8192 * 1002 * 4));
        assert!(
            proof_work(&quantile, 8192).unwrap() > ReplayProofBudget::SYNCHRONOUS.max_work_units
        );
        assert_eq!(MAX_VARIANTS, 16);
    }
}
