//! SHA-verified GraphGrid v2 train-selection evidence.
//!
//! The structural verifier checks the immutable proof DAG and deterministic
//! rank. The optional bounded verifier also reruns train-only native replay;
//! the separate export proof covers all OOS leaves. Neither verifier can
//! establish historical venue publication time.
use super::{
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    pinned_dataset,
    result::{graph_grid_row, read_verified_result},
};
use okx_research::{
    ResearchArtifactStore,
    graph_grid::{preflight_graph_grid, select_graph_grid_train},
    graph_signal::GraphSignalSpec,
    strategy_registry::{self, Mechanics, ReplayExecution},
};
use okx_research_protocol::strategy_contract::GraphVariant;
use serde_json::{Value, json};
use std::{cmp::Ordering, collections::BTreeSet};

const GRID: &str = "okx.research.graph-grid/v2";
const INPUT: &str = "okx.research.graph-grid-input/v2";
const SELECTION: &str = "okx.research.graph-grid-train-selection/v1";
const POLICY: &str = "train_only_common_window_sharpe_v1";
const SCORE: &str = "sharpe_desc_turnover_asc_variant_id_asc";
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

fn digest(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        id.len() == 71
            && id.starts_with("sha256:")
            && id[7..].bytes().all(|c| c.is_ascii_hexdigit())
    })
}

fn required_str<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    value[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(mismatch)
}

#[derive(Clone)]
struct Score<'a> {
    id: &'a str,
    sharpe: f64,
    turnover: f64,
    eligible: bool,
}

/// Validate every reported identity, common horizon, rank, no-selection
/// condition and selected leaf against the exact SHA-verified grid root.
/// Returns the immutable report for decision and export callers.  The report
/// deliberately contains no test/OOS metric usable by the selection rule.
pub(super) fn verify_grid_train_selection(
    store: &ResearchArtifactStore,
    root: &Value,
) -> Result<Value, String> {
    if root["schema"] != GRID
        || root["kind"] != "graph_grid"
        || root["trading_authority"] != false
        || root["summary"]["selection"] != POLICY
    {
        return Err(mismatch());
    }
    let artifact = required_str(root, "selection_artifact")?;
    if !digest(&json!(artifact)) {
        return Err(mismatch());
    }
    let report: Value = read_verified_result(store, artifact)?;
    // A future field must get a new schema, otherwise an OOS metric could be
    // smuggled into what is advertised as a train-only selection report.
    let report_fields = [
        "schema",
        "grid_input_artifact",
        "dataset_artifact",
        "dataset_hash",
        "row_pages",
        "variant_artifacts",
        "total_rows",
        "declared_graph_cells",
        "common_train",
        "candidates",
        "selected",
        "no_selection_reason",
        "no_holdout_inputs_used",
        "semantic_reexecution_verified",
        "trading_authority",
    ];
    if report.as_object().is_none_or(|fields| {
        fields.len() != report_fields.len()
            || report_fields
                .iter()
                .any(|field| !fields.contains_key(*field))
    }) || report["schema"] != SELECTION
        || report["grid_input_artifact"] != root["experiment_artifact"]
        || report["dataset_artifact"] != root["dataset_artifact"]
        || report["dataset_hash"] != root["dataset_hash"]
        || report["row_pages"] != root["row_pages"]
        || report["variant_artifacts"] != root["variant_artifacts"]
        || report["total_rows"] != root["total_rows"]
        || report["declared_graph_cells"] != root["declared_graph_cells"]
        || report["no_holdout_inputs_used"] != true
        || report["semantic_reexecution_verified"] != false
        || report["trading_authority"] != false
    {
        return Err(mismatch());
    }
    let input: Value = read_verified_result(store, required_str(root, "experiment_artifact")?)?;
    if input["schema"] != INPUT
        || input["selection"] != POLICY
        || input["dataset_artifact"] != root["dataset_artifact"]
        || input["dataset_hash"] != root["dataset_hash"]
        || input["trading_authority"] != false
    {
        return Err(mismatch());
    }
    let count = root["total_rows"].as_u64().ok_or_else(mismatch)? as usize;
    let times = &report["common_train"];
    let first = times["start_index"].as_u64().ok_or_else(mismatch)?;
    let split = times["split_index"].as_u64().ok_or_else(mismatch)?;
    let elapsed = input["range"]["end_ms"]
        .as_u64()
        .ok_or_else(mismatch)?
        .checked_sub(input["range"]["start_ms"].as_u64().ok_or_else(mismatch)?)
        .ok_or_else(mismatch)?;
    let start_ms = input["range"]["start_ms"].as_u64().ok_or_else(mismatch)?;
    let step = input["timeframe_ms"]
        .as_u64()
        .filter(|step| *step > 0)
        .ok_or_else(mismatch)?;
    let total = elapsed / step;
    let dataset: Value = read_verified_result(store, required_str(root, "dataset_artifact")?)?;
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
        || dataset["schema"] != pinned_dataset::DATASET_SCHEMA
        || dataset["dataset_hash"] != root["dataset_hash"]
        || dataset["bar_count"] != json!(total)
        || dataset["start_ms"] != json!(start_ms)
        || dataset["end_ms"] != input["range"]["end_ms"]
        || dataset["timeframe_ms"] != json!(step)
        || dataset["instrument"] != input["instrument"]
        || first >= split
        || split != total * 7 / 10
        || split >= total
        || times["start_ms"].as_u64() != expected_first_ms
        || times["end_ms"].as_u64() != expected_split_ms
        || times["score_policy"] != SCORE
        || !digest(&times["train_dataset_hash"])
    {
        return Err(mismatch());
    }
    // Reconstruct *admitted* warmups from the typed grid declaration, not from
    // the self-reported common-start or scored rows. A self-consistent forged
    // row page must not be able to move the common train horizon earlier.
    let template: GraphSignalSpec =
        serde_json::from_value(input["graph_signal"].clone()).map_err(|_| mismatch())?;
    let variants: Vec<GraphVariant> =
        serde_json::from_value(input["variants"].clone()).map_err(|_| mismatch())?;
    let admission = preflight_graph_grid(&template, &variants, total).map_err(|_| mismatch())?;
    let actual_max_warmup = admission
        .candidates()
        .iter()
        .map(|candidate| candidate.warmup_bars() as u64)
        .max()
        .ok_or_else(mismatch)?;
    if actual_max_warmup != first
        || count != admission.candidates().len()
        || root["declared_graph_cells"] != json!(admission.declared_cells())
    {
        return Err(mismatch());
    }
    let candidates = report["candidates"].as_array().ok_or_else(mismatch)?;
    if candidates.len() != count {
        return Err(mismatch());
    }
    let mut rows = Vec::with_capacity(count);
    let mut ids = BTreeSet::new();
    for index in 0..count {
        rows.push(graph_grid_row(store, root, index)?);
    }
    for (index, row) in rows.iter().enumerate() {
        let row_start = row["train"]["range"]["start_ms"]
            .as_u64()
            .ok_or_else(mismatch)?;
        let row_end = row["train"]["range"]["end_ms"]
            .as_u64()
            .ok_or_else(mismatch)?;
        let offset = row_start.checked_sub(start_ms).ok_or_else(mismatch)?;
        if offset % step != 0
            || row_end != expected_split_ms.ok_or_else(mismatch)?
            || offset / step != admission.candidates()[index].warmup_bars() as u64
            || row["variant_id"] != admission.candidates()[index].variant_id()
            || row["graph_hash"] != admission.candidates()[index].graph_hash()
        {
            return Err(mismatch());
        }
    }
    let mut scores = Vec::with_capacity(count);
    let enough = split - first >= 20;
    for candidate in candidates {
        // No silently embedded holdout metric or other new score dimension.
        let keys = candidate.as_object().ok_or_else(mismatch)?;
        if keys.len() != 9
            || ![
                "variant_id",
                "graph_hash",
                "leaf_result",
                "sharpe",
                "turnover",
                "trades",
                "train_result_hash",
                "eligible",
                "rank",
            ]
            .iter()
            .all(|key| keys.contains_key(*key))
        {
            return Err(mismatch());
        }
        let id = required_str(candidate, "variant_id")?;
        let hash = required_str(candidate, "graph_hash")?;
        let leaf = required_str(candidate, "leaf_result")?;
        if !ids.insert(id)
            || !digest(&candidate["graph_hash"])
            || !digest(&candidate["leaf_result"])
            || !digest(&candidate["train_result_hash"])
            || !rows.iter().any(|row| {
                row["variant_id"] == id && row["graph_hash"] == hash && row["result_id"] == leaf
            })
        {
            return Err(mismatch());
        }
        let sharpe = candidate["sharpe"]
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(mismatch)?;
        let turnover = candidate["turnover"]
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(mismatch)?;
        let trades = candidate["trades"].as_u64().ok_or_else(mismatch)?;
        let eligible = candidate["eligible"].as_bool().ok_or_else(mismatch)?;
        if turnover < 0.0 || eligible != (enough && trades > 0) {
            return Err(mismatch());
        }
        scores.push(Score {
            id,
            sharpe,
            turnover,
            eligible,
        });
    }
    let mut expected = scores.clone();
    expected.sort_by(|a, b| match (a.eligible, b.eligible) {
        (true, true) => b
            .sharpe
            .total_cmp(&a.sharpe)
            .then_with(|| a.turnover.total_cmp(&b.turnover))
            .then_with(|| a.id.cmp(b.id)),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.id.cmp(b.id),
    });
    let mut eligible_count = 0usize;
    for (index, candidate) in candidates.iter().enumerate() {
        let score = &expected[index];
        let rank = if score.eligible {
            eligible_count += 1;
            Some(eligible_count as u64)
        } else {
            None
        };
        if candidate["variant_id"] != score.id
            || candidate["rank"].as_u64() != rank
            || (rank.is_none() && !candidate["rank"].is_null())
        {
            return Err(mismatch());
        }
    }
    let selected = &report["selected"];
    let reason = &report["no_selection_reason"];
    if let Some(first_eligible) = candidates.iter().find(|c| c["eligible"] == true) {
        if selected.as_object().is_none_or(|fields| {
            fields.len() != 3
                || !["variant_id", "graph_hash", "leaf_result"]
                    .iter()
                    .all(|key| fields.contains_key(*key))
        }) || selected["variant_id"] != first_eligible["variant_id"]
            || selected["graph_hash"] != first_eligible["graph_hash"]
            || selected["leaf_result"] != first_eligible["leaf_result"]
            || !reason.is_null()
            || root["summary"]["selected_variant_id"] != first_eligible["variant_id"]
        {
            return Err(mismatch());
        }
    } else if !selected.is_null()
        || root["summary"]["selected_variant_id"] != Value::Null
        || reason
            != if enough {
                "NO_ELIGIBLE_EXECUTED_TRADES"
            } else {
                "INSUFFICIENT_COMMON_TRAIN_BARS"
            }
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
    let input: Value = read_verified_result(store, required_str(root, "experiment_artifact")?)?;
    let range = &input["range"];
    let start_ms = range["start_ms"].as_u64().ok_or_else(mismatch)?;
    let end_ms = range["end_ms"].as_u64().ok_or_else(mismatch)?;
    let timeframe_ms = input["timeframe_ms"].as_u64().ok_or_else(mismatch)?;
    let instrument = required_str(&input, "instrument")?;
    let bars = end_ms
        .checked_sub(start_ms)
        .and_then(|span| span.checked_div(timeframe_ms))
        .ok_or_else(mismatch)?;
    if timeframe_ms == 0 || bars == 0 {
        return Err(mismatch());
    }
    let template: GraphSignalSpec =
        serde_json::from_value(input["graph_signal"].clone()).map_err(|_| mismatch())?;
    let variants: Vec<GraphVariant> =
        serde_json::from_value(input["variants"].clone()).map_err(|_| mismatch())?;
    let admission = preflight_graph_grid(&template, &variants, bars).map_err(|_| mismatch())?;
    let execution: ReplayExecution =
        serde_json::from_value(input["execution"].clone()).map_err(|_| mismatch())?;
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
    let replayed = select_graph_grid_train(&pinned.bars, &execution, &admission, &|| false)
        .map_err(|_| mismatch())?;
    let train = &report["common_train"];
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
    if train["start_index"] != json!(replayed.common_train_start)
        || train["start_ms"] != json!(first_time)
        || train["split_index"] != json!(replayed.split_index)
        || train["end_ms"] != json!(split_time)
        || train["train_dataset_hash"] != replayed.train_dataset_hash
        || report["no_selection_reason"] != json!(replayed.no_selection_reason)
        || report["selected"]["variant_id"] != json!(replayed.selected_variant_id)
        || root["summary"]["selected_variant_id"] != json!(replayed.selected_variant_id)
    {
        return Err(mismatch());
    }
    let stored = report["candidates"].as_array().ok_or_else(mismatch)?;
    if stored.len() != replayed.ranked.len() {
        return Err(mismatch());
    }
    for (published, actual) in stored.iter().zip(replayed.ranked.iter()) {
        // Same binary/f64 replay is serialized back to the documented DTO.
        // Comparing the whole score payload (not just winner ID) rejects a
        // self-consistent, SHA-valid forgery with altered train scores/hashes.
        if published["variant_id"] != actual.variant_id
            || published["graph_hash"] != actual.graph_hash
            || published["sharpe"].as_f64().map(f64::to_bits) != Some(actual.sharpe.to_bits())
            || published["turnover"].as_f64().map(f64::to_bits) != Some(actual.turnover.to_bits())
            || published["trades"] != json!(actual.trades)
            || published["train_result_hash"] != actual.train_result_hash
            || published["eligible"] != actual.eligible
            || published["rank"] != json!(actual.rank)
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
