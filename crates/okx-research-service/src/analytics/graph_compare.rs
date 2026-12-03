//! Read-only comparison of independently persisted, pinned graph experiments.
//!
//! Comparison never executes a strategy or selects a winner. It checks the
//! common OOS/economic basis first and separates immutable provenance from
//! bounded semantic reexecution. A hash-verified artifact is not automatically
//! a semantically verified backtest.
use super::{
    AnalyticsService, graph_grid_lineage, jobs, pinned_dataset,
    result::{read_verified_result, verify_export_integrity},
};
use okx_analysis::query_plan::CheckedComposition;
use okx_research::graph_signal::GraphSignalSpec;
use okx_research_protocol::analytics::CompareResultRef;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SCHEMA: &str = "okx.research.graph-comparison/v1";
const MAX_RESULTS: usize = 8;
const MAX_RESPONSE_BYTES: usize = 10_240;
const MAX_PROOF_BARS: u64 = 8_192;
const MAX_TOTAL_PROOF_WORK: u64 = 65_536;

fn typed_graph_hash(signal: &Value) -> Result<String, String> {
    // Hash the contract's typed serialization, not a generic JSON Value map:
    // the latter has a different key order and a different SHA identity.
    let typed: okx_research::graph_signal::GraphSignalSpec =
        serde_json::from_value(signal.clone()).map_err(|_| "COMPARISON_PROVENANCE_INVALID")?;
    okx_research::canonical_sha256(&typed).map_err(|_| "COMPARISON_PROVENANCE_INVALID".into())
}

struct Candidate {
    reference: CompareResultRef,
    manifest: Value,
    inputs: Value,
    graph_hash: String,
    proof_work: Option<u64>,
}

fn required<'a>(value: &'a Value, pointer: &str) -> Result<&'a Value, String> {
    value
        .pointer(pointer)
        .filter(|value| !value.is_null())
        .ok_or_else(|| "COMPARISON_PROVENANCE_INVALID".to_owned())
}

fn required_str<'a>(value: &'a Value, pointer: &str) -> Result<&'a str, String> {
    required(value, pointer)?
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "COMPARISON_PROVENANCE_INVALID".to_owned())
}

fn common_value<'a>(candidate: &'a Candidate, key: &str) -> &'a Value {
    match key {
        "dataset_artifact" | "dataset_hash" | "code_version" => &candidate.manifest[key],
        "holdout_range" => &candidate.manifest["graph_oos"]["holdout_range"],
        "holdout_start_index" => &candidate.inputs["graph_oos_policy"]["test_score_start_index"],
        "train_end_ms" => &candidate.manifest["graph_oos"]["train_range"]["end_ms"],
        "costs" => &candidate.inputs["graph_spec"]["execution"]["costs"],
        "seed" => &candidate.inputs["graph_spec"]["execution"]["seed"],
        "execution" => &candidate.inputs["graph_spec"]["execution"],
        "economic_basis" => &candidate.inputs["economic_basis"],
        "instrument" | "bar_count" | "requested_range" | "effective_range" | "timeframe_ms" => {
            &candidate.inputs[key]
        }
        _ => unreachable!("finite comparison keys"),
    }
}

const COMMON_KEYS: &[&str] = &[
    "dataset_artifact",
    "dataset_hash",
    "instrument",
    "timeframe_ms",
    "bar_count",
    "requested_range",
    "effective_range",
    "holdout_start_index",
    "holdout_range",
    "train_end_ms",
    "code_version",
    "economic_basis",
    "costs",
    "seed",
    "execution",
];

fn mismatched(candidates: &[Candidate]) -> Vec<Value> {
    let mut reasons = Vec::new();
    for (index, candidate) in candidates.iter().enumerate().skip(1) {
        for key in COMMON_KEYS {
            if common_value(candidate, key) != common_value(&candidates[0], key) {
                reasons.push(json!({"candidate_index":index,"field":key}));
            }
        }
    }
    reasons
}

fn proof_work(inputs: &Value) -> Option<u64> {
    let bars = inputs["bar_count"].as_u64()?;
    if bars == 0 || bars > MAX_PROOF_BARS {
        return None;
    }
    let spec: GraphSignalSpec =
        serde_json::from_value(inputs["graph_spec"]["graph"].clone()).ok()?;
    let checked = CheckedComposition::compile(spec.graph, bars).ok()?;
    // graph_oos independently replays train and holdout; the same factor is
    // used by the installed bounded replay verifier. RollingQuantile costs
    // O(period) per bar, not the single cell counted by the old estimate.
    checked.estimated_work_units(bars).ok()?.checked_mul(2)
}

fn extract_holdout(manifest: &Value) -> Result<Value, String> {
    let summary = required(manifest, "/summary")?;
    let required_fields = [
        "pnl_exact",
        "max_drawdown",
        "sharpe",
        "trades",
        "benchmark",
        "turnover",
    ];
    for field in required_fields {
        let value = summary
            .get(field)
            .filter(|value| !value.is_null())
            .ok_or("COMPARISON_SUMMARY_INVALID")?;
        if field == "trades" {
            value.as_u64().ok_or("COMPARISON_SUMMARY_INVALID")?;
        } else if field == "pnl_exact" {
            value.as_str().ok_or("COMPARISON_SUMMARY_INVALID")?;
        } else if !value.as_f64().is_some_and(f64::is_finite) {
            return Err("COMPARISON_SUMMARY_INVALID".into());
        }
    }
    Ok(json!({
        "pnl_exact":summary["pnl_exact"],
        "max_drawdown":summary["max_drawdown"],
        "sharpe":summary["sharpe"],
        "trades":summary["trades"],
        "benchmark":summary["benchmark"],
        "turnover":summary["turnover"]
    }))
}

fn attest_links(candidate: &Candidate, dataset: &Value) -> Result<(), String> {
    let inputs = &candidate.inputs;
    let manifest = &candidate.manifest;
    let fail = || "COMPARISON_PROVENANCE_MISMATCH".to_owned();
    if inputs["schema"] != "okx.research.experiment-inputs/v1"
        || inputs["graph_input"]["kind"] != "pinned_dataset"
        || !inputs["graph_spec"]["graph"].is_object()
        || !manifest["graph_signal"].is_object()
        || !manifest["graph_oos"].is_object()
        || manifest["grid"].is_object()
        || manifest["graph_signal"] != inputs["graph_spec"]["graph"]
        || manifest["graph_oos"]["policy"] != inputs["graph_oos_policy"]
        || manifest["summary"] != manifest["graph_oos"]["holdout"]["summary"]
        || manifest["hash"] != manifest["graph_oos"]["holdout"]["result_hash"]
        || manifest["dataset_hash"] != manifest["graph_oos"]["holdout"]["dataset_hash"]
        || manifest["code_version"] != inputs["code_version"]
        || manifest["dataset_artifact"] != inputs["dataset_artifact"]
        || inputs["graph_input"]["artifact_id"] != inputs["dataset_artifact"]
        || manifest["total_trades"] != manifest["summary"]["trades"]
        || dataset["schema"] != pinned_dataset::DATASET_SCHEMA
        || dataset["dataset_hash"] != manifest["dataset_hash"]
        || dataset["instrument"] != inputs["instrument"]
        || dataset["timeframe_ms"] != inputs["timeframe_ms"]
        || dataset["start_ms"] != inputs["requested_range"]["start_ms"]
        || dataset["end_ms"] != inputs["requested_range"]["end_ms"]
        || dataset["bar_count"] != inputs["bar_count"]
    {
        return Err(fail());
    }
    // A byte-identical graph is not necessary for comparing independent
    // hypotheses, but the provenance binding of each graph is mandatory.
    for pointer in [
        "/dataset_artifact",
        "/dataset_hash",
        "/code_version",
        "/graph_oos/holdout_range/start_ms",
        "/graph_oos/holdout_range/end_ms",
        "/graph_oos/train_range/end_ms",
    ] {
        required(manifest, pointer)?;
    }
    for pointer in [
        "/instrument",
        "/timeframe_ms",
        "/bar_count",
        "/graph_spec/execution",
        "/graph_oos_policy/test_score_start_index",
        "/economic_basis/quote_currency",
        "/economic_basis/product",
    ] {
        required(inputs, pointer)?;
    }
    let hash = typed_graph_hash(&manifest["graph_signal"]).map_err(|_| fail())?;
    if hash != candidate.graph_hash {
        return Err(fail());
    }
    Ok(())
}

impl AnalyticsService {
    /// Inspect completed immutable single-instrument graph jobs. No new job,
    /// SQL write, venue access, or trading authority is created by comparison.
    pub(super) fn compare_graph_results(
        &self,
        references: Vec<CompareResultRef>,
    ) -> Result<Value, String> {
        if !(2..=MAX_RESULTS).contains(&references.len()) {
            return Err("COMPARISON_RESULTS_LIMIT:2..8".into());
        }
        let mut seen = BTreeSet::new();
        let mut candidates = Vec::with_capacity(references.len());
        for reference in references {
            if !seen.insert((reference.job_id.clone(), reference.result_id.clone()))
                || reference.job_id.is_empty()
                || reference.job_id.len() > 128
            {
                return Err("COMPARISON_DUPLICATE_OR_INVALID_JOB".into());
            }
            let job = self.jobs.get(&reference.job_id)?;
            if job.error.as_deref() == Some("RESULT_EXPIRED_BY_7_DAY_RETENTION") {
                return Err("RESULT_EXPIRED".into());
            }
            if job.state != jobs::State::Completed {
                return Err("RESULT_NOT_READY".into());
            }
            let root_id = job.artifact.as_deref().ok_or("RESULT_NOT_READY")?;
            // Ordinary research jobs publish a batch root even when there is
            // exactly one instrument. Resolve its *unique* completed leaf by
            // verified artifact identity; never let a caller supply an
            // unrelated leaf or silently choose from a multi-asset batch.
            let root: Value = read_verified_result(&self.artifacts, root_id)?;
            super::result::require_named_lineage(&self.artifacts, &job, &root)?;
            let manifest: Value = if root["kind"] == "graph_grid" {
                // Grid variants are independently published replay artifacts.
                // Authorize their IDs through the owning job's immutable
                // root, never by trusting a standalone artifact supplied by
                // an untrusted caller. Two variants of one job are allowed.
                let variants = root["variant_artifacts"]
                    .as_array()
                    .ok_or("COMPARISON_GRAPH_GRID_INVALID")?;
                let index = variants
                    .iter()
                    .position(|id| id.as_str() == Some(reference.result_id.as_str()))
                    .ok_or("COMPARISON_RESULT_ID_MISMATCH")?;
                let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
                    &self.artifacts,
                    &root,
                    index,
                )?;
                if lineage.leaf_id != reference.result_id {
                    return Err("COMPARISON_GRAPH_GRID_INVALID".into());
                }
                lineage.leaf
            } else if root["kind"] == "research_batch" {
                if reference.result_id != root_id {
                    return Err("COMPARISON_RESULT_ID_MISMATCH".into());
                }
                let rows = root["instruments"]
                    .as_array()
                    .ok_or("COMPARISON_BATCH_INVALID")?;
                let refs = root["instrument_artifacts"]
                    .as_array()
                    .ok_or("COMPARISON_BATCH_INVALID")?;
                if rows.len() != 1
                    || refs.len() != 1
                    || rows[0]["index"] != 0
                    || rows[0]["state"] != "completed"
                    || rows[0]["artifact"] != refs[0]
                    || root["summary"]["completed"] != 1
                    || root["summary"]["failed"] != 0
                {
                    return Err("COMPARISON_SINGLE_INSTRUMENT_REQUIRED".into());
                }
                let leaf = refs[0].as_str().ok_or("COMPARISON_BATCH_INVALID")?;
                let manifest: Value = read_verified_result(&self.artifacts, leaf)?;
                if manifest["summary"] != rows[0]["summary"]
                    || manifest["dataset_hash"] != rows[0]["dataset_hash"]
                {
                    return Err("COMPARISON_BATCH_INVALID".into());
                }
                manifest
            } else {
                if reference.result_id != root_id {
                    return Err("COMPARISON_RESULT_ID_MISMATCH".into());
                }
                root
            };
            if !manifest["graph_signal"].is_object() || manifest["instruments"].is_array() {
                return Err("COMPARISON_GRAPH_RESULT_REQUIRED".into());
            }
            let experiment = required_str(&manifest, "/experiment_artifact")?;
            let inputs: Value = read_verified_result(&self.artifacts, experiment)?;
            let dataset_id = required_str(&manifest, "/dataset_artifact")?;
            let dataset: Value = read_verified_result(&self.artifacts, dataset_id)?;
            let graph_hash = typed_graph_hash(&manifest["graph_signal"])?;
            let candidate = Candidate {
                reference,
                manifest,
                graph_hash,
                proof_work: proof_work(&inputs),
                inputs,
            };
            attest_links(&candidate, &dataset)?;
            extract_holdout(&candidate.manifest)?;
            candidates.push(candidate);
        }
        let reasons = mismatched(&candidates);
        if !reasons.is_empty() {
            return Ok(json!({
                "schema":SCHEMA,"status":"not_comparable","reasons":reasons,
                "results":[],"trading_authority":false,"side_effects":"none"
            }));
        }
        let total_work = candidates.iter().try_fold(0u64, |work, candidate| {
            work.checked_add(candidate.proof_work?)
        });
        let can_reexecute = total_work.is_some_and(|work| work <= MAX_TOTAL_PROOF_WORK);
        let mut rows = Vec::with_capacity(candidates.len());
        let mut all_verified = true;
        for candidate in &candidates {
            let evidence = if can_reexecute {
                let integrity = verify_export_integrity(&self.artifacts, &candidate.manifest)?;
                let verified =
                    integrity.semantic_reexecution_verified && integrity.sources_verified;
                if verified {
                    json!({"quality":"verified_reexecution"})
                } else {
                    all_verified = false;
                    json!({"quality":"not_verified",
                        "reason_code":integrity.reexecution.reason_code()
                            .map(|reason| json!(reason))
                            .unwrap_or_else(|| json!("SEMANTIC_PROOF_INCOMPLETE"))})
                }
            } else {
                all_verified = false;
                json!({"quality":"not_verified",
                    "reason_code":"COMPARISON_REEXECUTION_BUDGET_EXCEEDED"})
            };
            rows.push(json!({
                "job_id":candidate.reference.job_id,
                "result_id":candidate.reference.result_id,
                "graph_hash":candidate.graph_hash,
                "holdout":extract_holdout(&candidate.manifest)?,
                "proof":evidence
            }));
        }
        let response = json!({
            "schema":SCHEMA,"status":"comparable","reasons":[],
            "results":rows,"proof_quality":if all_verified {"verified_reexecution"} else {"not_verified"},
            "dataset_hash":candidates[0].manifest["dataset_hash"],
            "holdout_range":candidates[0].manifest["graph_oos"]["holdout_range"],
            "historical_publication_verified":false,
            "selection":"descriptive_oos_comparison_no_winner_selection",
            "trading_authority":false,"side_effects":"none"
        });
        if serde_json::to_vec(&response)
            .map_err(|_| "COMPARISON_RESPONSE_INVALID")?
            .len()
            > MAX_RESPONSE_BYTES
        {
            return Err("COMPARISON_RESPONSE_LIMIT".into());
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(source: &str, execution: Value) -> Candidate {
        let graph = json!({"graph":{"steps":[{"id":"signal"}]}});
        Candidate {
            reference: CompareResultRef {
                job_id: "job".into(),
                result_id: "result".into(),
            },
            graph_hash: "digest".into(),
            manifest: json!({
                "dataset_artifact":source,"dataset_hash":"dataset-sha",
                "graph_oos":{"holdout_range":{"start_ms":700,"end_ms":1000},
                    "train_range":{"end_ms":700}},"code_version":"v1"
            }),
            inputs: json!({
                "instrument":"BTC-USDT","timeframe_ms":100,
                "bar_count":10,"requested_range":{"start_ms":0,"end_ms":1000},
                "effective_range":{"start_ms":0,"end_ms":1000},
                "graph_oos_policy":{"test_score_start_index":7},
                "graph_spec":{"graph":graph,"execution":execution},
                "economic_basis":{"quote_currency":"USDT","product":"spot"}
            }),
            proof_work: Some(20),
        }
    }

    #[test]
    fn mismatched_pinned_source_never_yields_a_false_leaderboard() {
        let a = fixture("artifact-one", json!({"costs":{"fee_bps":2},"seed":7}));
        let b = fixture("artifact-two", json!({"costs":{"fee_bps":2},"seed":7}));
        assert_eq!(
            mismatched(&[a, b]),
            vec![json!({
                "candidate_index":1,"field":"dataset_artifact"
            })]
        );
    }

    #[test]
    fn mismatched_costs_and_holdout_are_explicitly_not_comparable() {
        let a = fixture("source", json!({"costs":{"fee_bps":2},"seed":7}));
        let mut b = fixture("source", json!({"costs":{"fee_bps":10},"seed":7}));
        b.manifest["graph_oos"]["holdout_range"]["start_ms"] = json!(800);
        let fields = mismatched(&[a, b]);
        assert!(
            fields
                .iter()
                .any(|reason| reason["field"] == "holdout_range")
        );
        assert!(fields.iter().any(|reason| reason["field"] == "costs"));
    }

    #[test]
    fn reexecution_budget_is_aggregate_and_checked() {
        let mut input = fixture("source", json!({"costs":{},"seed":7})).inputs;
        input["bar_count"] = json!(8192);
        input["graph_spec"]["graph"] = json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"median","op":"rolling_quantile","input":"close",
                    "period":1000,"quantile_bps":5000},
                {"id":"above","op":"greater_than_series","input":"close","other":"median"}
            ],"result_steps":["above"]},
            "signal_step":"above","target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        assert_eq!(proof_work(&input), Some(8192 * 1002 * 2));
        assert!(proof_work(&input).unwrap() > MAX_TOTAL_PROOF_WORK);
        input["graph_spec"]["graph"]["graph"]["steps"][0] = json!({
            "id":"median","op":"rolling_mean","input":"close","period":2
        });
        input["bar_count"] = json!(4096);
        assert_eq!(proof_work(&input), Some(4096 * 5 * 2));
        assert!(proof_work(&input).unwrap() <= MAX_TOTAL_PROOF_WORK);
        input["bar_count"] = json!(8193);
        assert_eq!(proof_work(&input), None);
    }
}
