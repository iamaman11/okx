//! SHA-verified GraphGrid v2 train-selection evidence.
//!
//! The structural verifier checks the immutable proof DAG and deterministic
//! rank. The optional bounded verifier also reruns train-only native replay;
//! the separate export proof covers all OOS leaves. Neither verifier can
//! establish historical venue publication time.
use super::{
    contracts::{GraphGridInputs, GraphGridTrainReport},
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    pinned_dataset,
    result::{graph_grid_row, read_bounded_evidence},
};
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    graph_grid::{preflight_graph_grid, select_graph_grid_train},
    strategy_registry::{self, Mechanics},
};
use serde_json::Value;
use std::{cmp::Ordering, collections::BTreeSet};

const GRID: &str = "okx.research.graph-grid/v2";
const POLICY: &str = "train_only_common_window_sharpe_v1";
// Match the bounded on-read replay policy in result_reexecution.rs. This
// synchronous proof must never turn a cheap export into a second full grid
// computation. An oversized but otherwise valid report remains readable with
// a truthful `not verified` status, rather than an invented semantic proof.
const MAX_REPLAY_BARS: u64 = 8_192;
const MAX_REPLAY_WORK_UNITS: u64 = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrainSelectionSemanticProof {
    Verified,
    NotPerformed(&'static str),
}

fn inside_replay_budget(bars: u64, variant_count: u64, graph_work: Option<u64>) -> bool {
    bars <= MAX_REPLAY_BARS
        && graph_work.is_some_and(|work| work <= MAX_REPLAY_WORK_UNITS)
        && bars
            .checked_mul(variant_count)
            .is_some_and(|work| work <= MAX_REPLAY_WORK_UNITS)
}

fn mismatch() -> String {
    "GRAPH_GRID_TRAIN_SELECTION_MISMATCH".into()
}

fn refs_match(value: &Value, ids: &[ArtifactId]) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() == ids.len()
            && items
                .iter()
                .zip(ids)
                .all(|(item, id)| item.as_str() == Some(id.as_str()))
    })
}

fn required_str<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    value[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(mismatch)
}

/// Validate every reported identity, common horizon, rank, no-selection
/// condition and selected leaf against the exact SHA-verified grid root.
/// Returns the immutable report for decision and export callers.  The report
/// deliberately contains no test/OOS metric usable by the selection rule.
pub(super) fn verify_grid_train_selection(
    store: &ResearchArtifactStore,
    root: &Value,
) -> Result<GraphGridTrainReport, String> {
    if root["schema"] != GRID
        || root["kind"] != "graph_grid"
        || root["trading_authority"] != false
        || root["summary"]["selection"] != POLICY
    {
        return Err(mismatch());
    }
    let artifact = required_str(root, "selection_artifact")?;
    let address = ArtifactId::try_from(artifact).map_err(|_| mismatch())?;
    // The strict decoder rejects fields at every nesting level, including
    // attempts to smuggle a holdout metric into the train-only envelope.
    let report: GraphGridTrainReport = read_bounded_evidence(store, &address).map_err(|error| {
        if error == "ARTIFACT_CORRUPT" {
            mismatch()
        } else {
            error
        }
    })?;
    if root["experiment_artifact"].as_str() != Some(report.grid_input_artifact.as_str())
        || root["dataset_artifact"].as_str() != Some(report.dataset_artifact.as_str())
        || root["dataset_hash"].as_str() != Some(report.dataset_hash.as_str())
        || !refs_match(&root["row_pages"], &report.row_pages)
        || !refs_match(&root["variant_artifacts"], &report.variant_artifacts)
        || root["total_rows"].as_u64() != Some(report.total_rows as u64)
        || root["declared_graph_cells"].as_u64() != Some(report.declared_graph_cells)
        || !report.no_holdout_inputs_used
        || report.semantic_reexecution_verified
        || report.trading_authority
    {
        return Err(mismatch());
    }
    let input_id =
        ArtifactId::try_from(required_str(root, "experiment_artifact")?).map_err(|_| mismatch())?;
    let input: GraphGridInputs = read_bounded_evidence(store, &input_id).map_err(|_| mismatch())?;
    if root["dataset_artifact"].as_str() != Some(input.dataset_artifact.as_str())
        || root["dataset_hash"].as_str() != Some(input.dataset_hash.as_str())
        || input.trading_authority
        || input.historical_publication_time_verified
    {
        return Err(mismatch());
    }
    let count = report.total_rows;
    let times = &report.common_train;
    let first = times.start_index as u64;
    let split = times.split_index as u64;
    let elapsed = input
        .range
        .end_ms
        .checked_sub(input.range.start_ms)
        .ok_or_else(mismatch)?;
    let start_ms = input.range.start_ms;
    let step = input.timeframe_ms;
    if step == 0 {
        return Err(mismatch());
    }
    let total = elapsed / step;
    let dataset: pinned_dataset::DatasetManifest =
        read_bounded_evidence(store, &input.dataset_artifact)?;
    let expected_first_ms = first
        .checked_mul(step)
        .and_then(|ms| ms.checked_add(start_ms));
    let expected_split_ms = split
        .checked_mul(step)
        .and_then(|ms| ms.checked_add(start_ms));
    if count == 0
        || count > 100
        || total == 0
        || total > 1_000_000
        || elapsed % step != 0
        || dataset.schema != pinned_dataset::DATASET_SCHEMA
        || dataset.dataset_hash != input.dataset_hash
        || dataset.bar_count as u64 != total
        || dataset.start_ms != start_ms
        || dataset.end_ms != input.range.end_ms
        || dataset.timeframe_ms != step
        || dataset.instrument != input.instrument
        || first >= split
        || split != total * 7 / 10
        || split >= total
        || Some(times.start_ms) != expected_first_ms
        || Some(times.end_ms) != expected_split_ms
    {
        return Err(mismatch());
    }
    // Reconstruct *admitted* warmups from the typed grid declaration, not from
    // the self-reported common-start or scored rows. A self-consistent forged
    // row page must not be able to move the common train horizon earlier.
    let admission = preflight_graph_grid(&input.graph_signal, &input.variants, total)
        .map_err(|_| mismatch())?;
    let actual_max_warmup = admission
        .candidates()
        .iter()
        .map(|candidate| candidate.warmup_bars() as u64)
        .max()
        .ok_or_else(mismatch)?;
    if actual_max_warmup != first
        || count != admission.candidates().len()
        || report.declared_graph_cells != admission.declared_cells()
    {
        return Err(mismatch());
    }
    let candidates = &report.candidates;
    if candidates.len() != count {
        return Err(mismatch());
    }
    let mut rows = Vec::with_capacity(count);
    let mut ids = BTreeSet::new();
    for index in 0..count {
        rows.push(graph_grid_row(store, root, index)?);
    }
    for (index, row) in rows.iter().enumerate() {
        let row_start = row.train.range.start_ms;
        let row_end = row.train.range.end_ms;
        let offset = row_start.checked_sub(start_ms).ok_or_else(mismatch)?;
        if offset % step != 0
            || row_end != expected_split_ms.ok_or_else(mismatch)?
            || offset / step != admission.candidates()[index].warmup_bars() as u64
            || row.variant_id != admission.candidates()[index].variant_id()
            || row.graph_hash.as_str() != admission.candidates()[index].graph_hash()
        {
            return Err(mismatch());
        }
    }
    let enough = split - first >= 20;
    for candidate in candidates {
        if candidate.variant_id.is_empty()
            || !ids.insert(candidate.variant_id.as_str())
            || !rows.iter().any(|row| {
                row.variant_id == candidate.variant_id
                    && row.graph_hash == candidate.graph_hash
                    && row.result_id == candidate.leaf_result
            })
            || !candidate.sharpe.is_finite()
            || !candidate.turnover.is_finite()
            || candidate.turnover < 0.0
            || candidate.eligible != (enough && candidate.trades > 0)
        {
            return Err(mismatch());
        }
    }
    let mut expected = candidates.iter().collect::<Vec<_>>();
    expected.sort_by(|a, b| match (a.eligible, b.eligible) {
        (true, true) => b
            .sharpe
            .total_cmp(&a.sharpe)
            .then_with(|| a.turnover.total_cmp(&b.turnover))
            .then_with(|| a.variant_id.cmp(&b.variant_id)),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.variant_id.cmp(&b.variant_id),
    });
    let mut eligible_count = 0usize;
    for (candidate, score) in candidates.iter().zip(expected) {
        let rank = if score.eligible {
            eligible_count += 1;
            Some(eligible_count)
        } else {
            None
        };
        if candidate.variant_id != score.variant_id || candidate.rank != rank {
            return Err(mismatch());
        }
    }
    let root_selected = &root["summary"]["selected_variant_id"];
    if let Some(first_eligible) = candidates.iter().find(|candidate| candidate.eligible) {
        if report.selected.as_ref() != Some(&first_eligible.identity())
            || report.no_selection_reason.is_some()
            || root_selected.as_str() != Some(first_eligible.variant_id.as_str())
        {
            return Err(mismatch());
        }
    } else if report.selected.is_some()
        || !root_selected.is_null()
        || report.no_selection_reason.as_deref()
            != Some(if enough {
                "NO_ELIGIBLE_EXECUTED_TRADES"
            } else {
                "INSUFFICIENT_COMMON_TRAIN_BARS"
            })
    {
        return Err(mismatch());
    }
    Ok(report)
}

/// Independently read the pinned source and reexecute ONLY the common train
/// prefix using the normal causal replay kernel, comparing the recomputed
/// score, ledger result hash and rank with the immutable published report.
///
/// `Verified` proves these train-selection semantics for this bounded source;
/// `NotPerformed` retains an exact reason without making a false proof claim.
/// Neither result upgrades the historical report's immutable
/// `semantic_reexecution_verified:false` field, nor verifies the descriptive
/// OOS leaf replays. The caller must display that distinction explicitly.
pub(super) fn verify_grid_train_selection_semantics(
    store: &ResearchArtifactStore,
    root: &Value,
) -> Result<TrainSelectionSemanticProof, String> {
    // Structural verification is mandatory even when the source is too large
    // to replay. It proves the identity and strict shape of every score row.
    let report = verify_grid_train_selection(store, root)?;
    let input_id =
        ArtifactId::try_from(required_str(root, "experiment_artifact")?).map_err(|_| mismatch())?;
    let input: GraphGridInputs = read_bounded_evidence(store, &input_id).map_err(|_| mismatch())?;
    let start_ms = input.range.start_ms;
    let end_ms = input.range.end_ms;
    let timeframe_ms = input.timeframe_ms;
    let instrument = input.instrument.as_str();
    let bars = end_ms
        .checked_sub(start_ms)
        .and_then(|span| span.checked_div(timeframe_ms))
        .ok_or_else(mismatch)?;
    if timeframe_ms == 0 || bars == 0 {
        return Err(mismatch());
    }
    let admission =
        preflight_graph_grid(&input.graph_signal, &input.variants, bars).map_err(|_| mismatch())?;
    let execution = &input.execution;
    if !matches!(&execution.mechanics, Mechanics::Spot)
        || execution.timeframe_ms != timeframe_ms
        || execution.historical_observed
        || execution.historical_rules
        || execution.historical_fees
        || execution.costs.observed_funding
        || execution.stop_fraction.is_some()
        || execution.take_profit_fraction.is_some()
    {
        return Err(mismatch());
    }
    // Count graph evaluation units before opening a single dataset page.
    // The initial admission already bounds these identities and source sizes,
    // but its 8M-cell batch limit is intentionally NOT an export-time budget.
    let work = admission
        .candidates()
        .iter()
        .try_fold(0u64, |used, candidate| {
            bars.checked_mul(candidate.graph().graph.steps.len() as u64)
                .and_then(|amount| used.checked_add(amount))
        });
    if !inside_replay_budget(bars, admission.candidates().len() as u64, work) {
        return Ok(TrainSelectionSemanticProof::NotPerformed(
            "TRAIN_SELECTION_REEXECUTION_BUDGET_EXCEEDED",
        ));
    }
    // Persisted grid input v2 has no replay code-version field; the SHA-bound
    // leaf experiments own that identity. Never compare an archival result
    // against a newer kernel and call it corrupt merely because the replay
    // implementation has changed since the original job was run.
    for index in 0..admission.candidates().len() {
        let lineage =
            verify_graph_grid_variant_lineage(store, root, index).map_err(|_| mismatch())?;
        if lineage.leaf["code_version"] != strategy_registry::CAUSAL_REPLAY_VERSION {
            return Ok(TrainSelectionSemanticProof::NotPerformed(
                "TRAIN_SELECTION_REPLAY_CODE_VERSION_UNSUPPORTED",
            ));
        }
    }
    let pinned = pinned_dataset::load_pinned_dataset(
        store,
        required_str(root, "dataset_artifact")?,
        &pinned_dataset::PinnedExpected {
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
        },
    )
    .map_err(|_| mismatch())?;
    if pinned.metadata.dataset_hash != root["dataset_hash"]
        || pinned.metadata.bar_count as u64 != bars
    {
        return Err(mismatch());
    }
    let replayed = select_graph_grid_train(&pinned.bars, execution, &admission, &|| false)
        .map_err(|_| mismatch())?;
    let train = &report.common_train;
    let first_time = pinned
        .bars
        .get(replayed.common_train_start)
        .map(|bar| bar.time)
        .ok_or_else(mismatch)?;
    let split_time = pinned
        .bars
        .get(replayed.split_index)
        .map(|bar| bar.time)
        .ok_or_else(mismatch)?;
    if train.start_index != replayed.common_train_start
        || train.start_ms != first_time
        || train.split_index != replayed.split_index
        || train.end_ms != split_time
        || train.train_dataset_hash.as_str() != replayed.train_dataset_hash
        || report.no_selection_reason != replayed.no_selection_reason
        || report
            .selected
            .as_ref()
            .map(|selected| &selected.variant_id)
            != replayed.selected_variant_id.as_ref()
    {
        return Err(mismatch());
    }
    let stored = &report.candidates;
    if stored.len() != replayed.ranked.len() {
        return Err(mismatch());
    }
    for (published, actual) in stored.iter().zip(replayed.ranked.iter()) {
        // Same binary/f64 replay is serialized back to the documented DTO.
        // Comparing the whole score payload (not just winner ID) rejects a
        // self-consistent, SHA-valid forgery with altered train scores/hashes.
        if published.variant_id != actual.variant_id
            || published.graph_hash.as_str() != actual.graph_hash
            || published.sharpe.to_bits() != actual.sharpe.to_bits()
            || published.turnover.to_bits() != actual.turnover.to_bits()
            || published.trades != actual.trades
            || published.train_result_hash.as_str() != actual.train_result_hash
            || published.eligible != actual.eligible
            || published.rank != actual.rank
        {
            return Err(mismatch());
        }
    }
    Ok(TrainSelectionSemanticProof::Verified)
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn bounds_replay_work_before_any_dataset_page_read() {
        assert!(inside_replay_budget(240, 2, Some(960)));
        assert!(inside_replay_budget(8192, 1, Some(8192)));
        assert!(!inside_replay_budget(8193, 1, Some(8193)));
        assert!(!inside_replay_budget(8192, 9, Some(8192)));
        assert!(!inside_replay_budget(4096, 2, Some(65537)));
        assert!(!inside_replay_budget(1, 1, None));
        assert!(!inside_replay_budget(u64::MAX, 2, Some(1)));
    }
}
