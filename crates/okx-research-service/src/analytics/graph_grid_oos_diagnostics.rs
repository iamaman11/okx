//! Bounded, descriptive GraphGrid v2 train/OOS comparison on an existing row.
//!
//! The comparison is a read-only projection of immutable published summaries.
//! It checks SHA-bound lineage and the train-only selection report, but does
//! not rerun a strategy or make a trading or statistical-significance claim.

use super::{
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    result::read_verified_result,
};
use okx_research::{
    ResearchArtifactStore,
    graph_grid::{GraphGridTrainCandidate, describe_graph_grid_oos},
    strategy_registry::Summary,
};
use serde_json::Value;

fn mismatch() -> String {
    "GRAPH_GRID_OOS_DIAGNOSTICS_MISMATCH".into()
}

/// Produce one strictly checked comparison. The caller pages variant rows and
/// invokes this only for GraphGrid v2, whose common-train selection evidence
/// is mandatory. Neither the pinned candle pages nor trade/equity pages are
/// loaded, and no new artifact or Research job is published.
pub(super) fn describe_grid_row(
    store: &ResearchArtifactStore,
    root: &Value,
    index: usize,
    row: &Value,
    verified_selection: &Value,
) -> Result<Value, String> {
    if root["schema"] != "okx.research.graph-grid/v2" {
        return Err(mismatch());
    }
    let lineage = verify_graph_grid_variant_lineage(store, root, index).map_err(|_| mismatch())?;
    if row["variant_id"].as_str() != Some(lineage.variant_id.as_str())
        || row["graph_hash"].as_str() != Some(lineage.graph_hash.as_str())
        || row["result_id"].as_str() != Some(lineage.leaf_id.as_str())
        || row["holdout"]["summary"] != lineage.leaf["summary"]
    {
        return Err(mismatch());
    }

    // Candidates in this immutable report are ordered by train rank, whereas
    // GraphGrid row pages preserve declared variant order. Never zip by index.
    // The caller verified this selection report exactly once for the whole
    // result page. Rechecking all variants for every row would be quadratic.
    let candidates = verified_selection["candidates"]
        .as_array()
        .ok_or_else(mismatch)?;
    let scored = candidates
        .iter()
        .find(|candidate| candidate["variant_id"] == row["variant_id"])
        .ok_or_else(mismatch)?;
    if scored["graph_hash"] != row["graph_hash"]
        || scored["leaf_result"] != row["result_id"]
    {
        return Err(mismatch());
    }
    let train: GraphGridTrainCandidate =
        serde_json::from_value(scored.clone()).map_err(|_| mismatch())?;
    let holdout: Summary =
        serde_json::from_value(row["holdout"]["summary"].clone()).map_err(|_| mismatch())?;

    let start_index = verified_selection["common_train"]["start_index"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let split_index = verified_selection["common_train"]["split_index"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let common_train_bars = split_index
        .checked_sub(start_index)
        .and_then(|count| usize::try_from(count).ok())
        .filter(|count| *count > 0)
        .ok_or_else(mismatch)?;

    // Lineage has already checked that this row's holdout window matches the
    // leaf's original typed experiment and its fixed 70/30 OOS policy.
    let experiment_id = root["experiment_artifact"]
        .as_str()
        .ok_or_else(mismatch)?;
    let input: Value = read_verified_result(store, experiment_id).map_err(|_| mismatch())?;
    let timeframe_ms = input["timeframe_ms"]
        .as_u64()
        .filter(|timeframe| *timeframe > 0)
        .ok_or_else(mismatch)?;
    let start_ms = row["holdout"]["range"]["start_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let end_ms = row["holdout"]["range"]["end_ms"]
        .as_u64()
        .ok_or_else(mismatch)?;
    let span = end_ms.checked_sub(start_ms).ok_or_else(mismatch)?;
    if span == 0 || span % timeframe_ms != 0 {
        return Err(mismatch());
    }
    let holdout_bars = usize::try_from(span / timeframe_ms).map_err(|_| mismatch())?;
    if holdout_bars == 0 {
        return Err(mismatch());
    }

    let comparison =
        describe_graph_grid_oos(&train, &holdout, common_train_bars, holdout_bars)
            .map_err(|_| mismatch())?;
    serde_json::to_value(comparison).map_err(|_| mismatch())
}
