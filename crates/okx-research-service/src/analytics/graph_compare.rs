//! Read-only comparison of independently persisted, pinned graph experiments.
//!
//! Comparison never executes a strategy or selects a winner. It checks the
//! common OOS/economic basis first and separates immutable provenance from
//! bounded semantic reexecution. A hash-verified artifact is not automatically
//! a semantically verified backtest.
use super::{
    AnalyticsService,
    contracts::{EvidenceRange, ExperimentInputs, ReplayManifest},
    graph_grid_lineage, jobs, pinned_dataset,
    result::{
        ResultBody, read_batch_leaf, read_bounded_evidence, read_result_document,
        require_grid_lineage, require_replay_input_lineage, verify_replay_with_input,
    },
    result_reexecution::ReexecutionReason,
};
use okx_analysis::query_plan::CheckedComposition;
use okx_research_protocol::analytics::{CompareResultRef, GraphBacktestInput};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;

const SCHEMA: &str = "okx.research.graph-comparison/v1";
const MAX_RESULTS: usize = 8;
const MAX_RESPONSE_BYTES: usize = 10_240;
const MAX_PROOF_BARS: u64 = 8_192;
const MAX_TOTAL_PROOF_WORK: u64 = 65_536;

struct Candidate {
    reference: CompareResultRef,
    manifest: ReplayManifest,
    inputs: ExperimentInputs,
    graph_hash: String,
    proof_work: Option<u64>,
}

fn invalid() -> String {
    "COMPARISON_PROVENANCE_INVALID".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ComparisonField {
    DatasetArtifact,
    DatasetHash,
    Instrument,
    TimeframeMs,
    BarCount,
    RequestedRange,
    EffectiveRange,
    HoldoutStartIndex,
    HoldoutRange,
    TrainEndMs,
    CodeVersion,
    EconomicBasis,
    Costs,
    Seed,
    Execution,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct Mismatch {
    candidate_index: usize,
    field: ComparisonField,
}

fn mismatched(candidates: &[Candidate]) -> Vec<Mismatch> {
    let baseline = &candidates[0];
    let mut reasons = Vec::new();
    for (index, candidate) in candidates.iter().enumerate().skip(1) {
        let a = &baseline.manifest;
        let b = &candidate.manifest;
        let ai = &baseline.inputs;
        let bi = &candidate.inputs;
        let ao = a.graph_oos.as_ref();
        let bo = b.graph_oos.as_ref();
        let ae = ai.graph_spec.as_ref().map(|spec| &spec.execution);
        let be = bi.graph_spec.as_ref().map(|spec| &spec.execution);
        for (field, differs) in [
            (
                ComparisonField::DatasetArtifact,
                a.dataset_artifact != b.dataset_artifact,
            ),
            (
                ComparisonField::DatasetHash,
                a.dataset_hash != b.dataset_hash,
            ),
            (ComparisonField::Instrument, ai.instrument != bi.instrument),
            (
                ComparisonField::TimeframeMs,
                ai.timeframe_ms != bi.timeframe_ms,
            ),
            (ComparisonField::BarCount, ai.bar_count != bi.bar_count),
            (
                ComparisonField::RequestedRange,
                ai.requested_range != bi.requested_range,
            ),
            (
                ComparisonField::EffectiveRange,
                ai.effective_range != bi.effective_range,
            ),
            (
                ComparisonField::HoldoutStartIndex,
                ai.graph_oos_policy
                    .map(|policy| policy.test_score_start_index)
                    != bi
                        .graph_oos_policy
                        .map(|policy| policy.test_score_start_index),
            ),
            (
                ComparisonField::HoldoutRange,
                ao.map(|oos| &oos.holdout_range) != bo.map(|oos| &oos.holdout_range),
            ),
            (
                ComparisonField::TrainEndMs,
                ao.map(|oos| oos.train_range.end_ms) != bo.map(|oos| oos.train_range.end_ms),
            ),
            (
                ComparisonField::CodeVersion,
                a.code_version != b.code_version,
            ),
            (
                ComparisonField::EconomicBasis,
                ai.economic_basis != bi.economic_basis,
            ),
            (
                ComparisonField::Costs,
                ae.map(|execution| &execution.costs) != be.map(|execution| &execution.costs),
            ),
            (
                ComparisonField::Seed,
                ae.map(|execution| execution.seed) != be.map(|execution| execution.seed),
            ),
            (ComparisonField::Execution, ae != be),
        ] {
            if differs {
                reasons.push(Mismatch {
                    candidate_index: index,
                    field,
                });
            }
        }
    }
    reasons
}

fn proof_work(inputs: &ExperimentInputs) -> Option<u64> {
    let bars = u64::try_from(inputs.bar_count).ok()?;
    if bars == 0 || bars > MAX_PROOF_BARS {
        return None;
    }
    let spec = inputs.graph_spec.as_ref()?;
    let checked = CheckedComposition::compile(spec.graph.graph.clone(), bars).ok()?;
    checked.estimated_work_units(bars).ok()?.checked_mul(2)
}

#[derive(Serialize)]
struct Holdout<'a> {
    pnl_exact: &'a str,
    max_drawdown: f64,
    sharpe: f64,
    trades: usize,
    benchmark: f64,
    turnover: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ComparisonReason {
    SemanticProofIncomplete,
    ComparisonReexecutionBudgetExceeded,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ProofReason {
    Reexecution(ReexecutionReason),
    Comparison(ComparisonReason),
}

#[derive(Serialize)]
#[serde(tag = "quality", rename_all = "snake_case")]
enum Proof {
    VerifiedReexecution,
    NotVerified { reason_code: ProofReason },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ProofQuality {
    VerifiedReexecution,
    NotVerified,
}

#[derive(Serialize)]
struct ComparisonRow<'a> {
    #[serde(flatten)]
    reference: &'a CompareResultRef,
    graph_hash: &'a str,
    holdout: Holdout<'a>,
    proof: Proof,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Comparison<'a> {
    NotComparable {
        reasons: Vec<Mismatch>,
        results: [ComparisonRow<'a>; 0],
    },
    Comparable {
        reasons: [Mismatch; 0],
        results: Vec<ComparisonRow<'a>>,
        proof_quality: ProofQuality,
        dataset_hash: &'a str,
        holdout_range: Option<&'a EvidenceRange>,
        historical_publication_verified: bool,
        selection: &'static str,
    },
}

#[derive(Serialize)]
struct ComparisonResponse<'a> {
    schema: &'static str,
    #[serde(flatten)]
    comparison: Comparison<'a>,
    trading_authority: bool,
    side_effects: &'static str,
}

fn serialize_comparison(comparison: Comparison<'_>) -> Result<Value, String> {
    let response = ComparisonResponse {
        schema: SCHEMA,
        comparison,
        trading_authority: false,
        side_effects: "none",
    };
    if serde_json::to_vec(&response)
        .map_err(|_| "COMPARISON_RESPONSE_INVALID")?
        .len()
        > MAX_RESPONSE_BYTES
    {
        return Err("COMPARISON_RESPONSE_LIMIT".into());
    }
    serde_json::to_value(response).map_err(|_| "COMPARISON_RESPONSE_INVALID".into())
}

fn extract_holdout(manifest: &ReplayManifest) -> Result<Holdout<'_>, String> {
    let summary = &manifest.summary;
    if [
        summary.max_drawdown,
        summary.sharpe,
        summary.benchmark,
        summary.turnover,
    ]
    .iter()
    .any(|value| !value.is_finite())
    {
        return Err("COMPARISON_SUMMARY_INVALID".into());
    }
    Ok(Holdout {
        pnl_exact: &summary.pnl_exact,
        max_drawdown: summary.max_drawdown,
        sharpe: summary.sharpe,
        trades: summary.trades,
        benchmark: summary.benchmark,
        turnover: summary.turnover,
    })
}

fn attest_links(
    candidate: &Candidate,
    dataset: &pinned_dataset::DatasetManifest,
) -> Result<(), String> {
    let inputs = &candidate.inputs;
    let manifest = &candidate.manifest;
    let fail = || "COMPARISON_PROVENANCE_MISMATCH".to_owned();
    let spec = inputs.graph_spec.as_ref().ok_or_else(fail)?;
    let oos = manifest.graph_oos.as_ref().ok_or_else(fail)?;
    if !matches!(&inputs.graph_input, Some(GraphBacktestInput::PinnedDataset { artifact_id }) if artifact_id.as_str() == inputs.dataset_artifact.as_str())
        || manifest.graph_signal.as_ref() != Some(&spec.graph)
        || manifest.grid.is_some()
        || inputs.graph_oos_policy != Some(oos.policy)
        || manifest.summary != oos.holdout.summary
        || manifest.hash != oos.holdout.result_hash
        || manifest.dataset_hash != oos.holdout.dataset_hash
        || manifest.code_version != inputs.code_version
        || manifest.dataset_artifact != inputs.dataset_artifact
        || manifest.total_trades != manifest.summary.trades
        || dataset.schema != pinned_dataset::DATASET_SCHEMA
        || dataset.dataset_hash != manifest.dataset_hash
        || dataset.instrument != inputs.instrument
        || dataset.timeframe_ms != inputs.timeframe_ms
        || dataset.start_ms != inputs.requested_range.start_ms
        || dataset.end_ms != inputs.requested_range.end_ms
        || dataset.bar_count != inputs.bar_count
        || dataset.economic_basis != inputs.economic_basis.dataset_basis()
    {
        return Err(fail());
    }
    let hash = okx_research::canonical_sha256(&spec.graph).map_err(|_| fail())?;
    if hash != candidate.graph_hash {
        return Err(fail());
    }
    Ok(())
}

fn read_inputs(
    store: &okx_research::ResearchArtifactStore,
    replay: &ReplayManifest,
) -> Result<ExperimentInputs, String> {
    let id = replay.experiment_artifact.as_ref().ok_or_else(invalid)?;
    read_bounded_evidence(store, id)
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
            let body = read_result_document(&self.artifacts, root_id)?;
            let (manifest, inputs) = match body {
                ResultBody::GraphGrid(grid) => {
                    require_grid_lineage(&self.artifacts, &job, &grid)?;
                    let index = grid
                        .variant_artifacts
                        .iter()
                        .position(|id| id.as_str() == reference.result_id)
                        .ok_or("COMPARISON_RESULT_ID_MISMATCH")?;
                    let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
                        &self.artifacts,
                        &grid,
                        index,
                    )?;
                    if lineage.leaf_id != reference.result_id {
                        return Err("COMPARISON_GRAPH_GRID_INVALID".into());
                    }
                    (lineage.leaf, lineage.experiment)
                }
                ResultBody::Batch(batch) => {
                    if reference.result_id != root_id {
                        return Err("COMPARISON_RESULT_ID_MISMATCH".into());
                    }
                    if job.named_lineage.is_some() {
                        return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                    }
                    if batch.instruments.len() != 1
                        || batch.instrument_artifacts.len() != 1
                        || batch.instruments[0].index() != 0
                        || batch.summary.completed != 1
                        || batch.summary.failed != 0
                    {
                        return Err("COMPARISON_SINGLE_INSTRUMENT_REQUIRED".into());
                    }
                    let (_, manifest) = read_batch_leaf(&self.artifacts, &batch, 0)
                        .map_err(|_| "COMPARISON_BATCH_INVALID")?;
                    let inputs = read_inputs(&self.artifacts, &manifest)?;
                    (*manifest, inputs)
                }
                ResultBody::Replay(manifest) => {
                    if reference.result_id != root_id {
                        return Err("COMPARISON_RESULT_ID_MISMATCH".into());
                    }
                    let inputs = read_inputs(&self.artifacts, &manifest)?;
                    require_replay_input_lineage(&job, &manifest, &inputs)?;
                    (*manifest, inputs)
                }
                _ => return Err("COMPARISON_GRAPH_RESULT_REQUIRED".into()),
            };
            let graph = manifest
                .graph_signal
                .as_ref()
                .ok_or("COMPARISON_GRAPH_RESULT_REQUIRED")?;
            let dataset: pinned_dataset::DatasetManifest =
                read_bounded_evidence(&self.artifacts, &manifest.dataset_artifact)?;
            let graph_hash = okx_research::canonical_sha256(graph).map_err(|_| invalid())?;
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
            return serialize_comparison(Comparison::NotComparable {
                reasons,
                results: [],
            });
        }
        let total_work = candidates.iter().try_fold(0u64, |work, candidate| {
            work.checked_add(candidate.proof_work?)
        });
        let can_reexecute = total_work.is_some_and(|work| work <= MAX_TOTAL_PROOF_WORK);
        let mut rows = Vec::with_capacity(candidates.len());
        let mut all_verified = true;
        for candidate in &candidates {
            let evidence = if can_reexecute {
                let integrity = verify_replay_with_input(
                    &self.artifacts,
                    &candidate.manifest,
                    Some(&candidate.inputs),
                )?;
                let verified =
                    integrity.semantic_reexecution_verified && integrity.sources_verified;
                if verified {
                    Proof::VerifiedReexecution
                } else {
                    all_verified = false;
                    Proof::NotVerified {
                        reason_code: integrity.reexecution.reason_code().copied().map_or(
                            ProofReason::Comparison(ComparisonReason::SemanticProofIncomplete),
                            ProofReason::Reexecution,
                        ),
                    }
                }
            } else {
                all_verified = false;
                Proof::NotVerified {
                    reason_code: ProofReason::Comparison(
                        ComparisonReason::ComparisonReexecutionBudgetExceeded,
                    ),
                }
            };
            rows.push(ComparisonRow {
                reference: &candidate.reference,
                graph_hash: &candidate.graph_hash,
                holdout: extract_holdout(&candidate.manifest)?,
                proof: evidence,
            });
        }
        serialize_comparison(Comparison::Comparable {
            reasons: [],
            results: rows,
            proof_quality: if all_verified {
                ProofQuality::VerifiedReexecution
            } else {
                ProofQuality::NotVerified
            },
            dataset_hash: &candidates[0].manifest.dataset_hash,
            holdout_range: candidates[0]
                .manifest
                .graph_oos
                .as_ref()
                .map(|oos| &oos.holdout_range),
            historical_publication_verified: false,
            selection: "descriptive_oos_comparison_no_winner_selection",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        artifact_job_fixtures::{
            audited_batch_row, proof_experiment, proof_manifest, proof_spot_basis,
        },
        contracts::{GraphOosEvidence, OosHoldoutEvidence, OosTrainEvidence},
    };
    use super::*;
    use okx_research::strategy_registry as replay;
    use serde_json::json;

    fn signal(period: u16, quantile: bool) -> okx_research::graph_signal::GraphSignalSpec {
        let window = if quantile {
            json!({"id":"median","op":"rolling_quantile","input":"close","period":period,"quantile_bps":5000})
        } else {
            json!({"id":"median","op":"rolling_mean","input":"close","period":period})
        };
        serde_json::from_value(json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[window,
                {"id":"above","op":"greater_than_series","input":"close","other":"median"}
            ],"result_steps":["above"]},
            "signal_step":"above","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }

    fn fixture(source: u8, fee_bps: f64) -> Candidate {
        let source = format!("sha256:{source:064x}");
        let mut inputs = proof_experiment(&source, proof_spot_basis(), 10, false);
        let mut execution = replay::ReplayExecution::from(inputs.spec.as_ref().unwrap());
        execution.costs.taker_fee_bps = fee_bps;
        execution.seed = 7;
        inputs.graph_spec = Some(replay::GraphReplaySpec {
            graph: signal(2, false),
            execution,
        });
        inputs.spec = None;
        inputs.variants.clear();
        let policy = replay::graph_oos_policy(10, 2).unwrap();
        inputs.graph_oos_policy = Some(policy);
        let mut manifest: ReplayManifest = serde_json::from_value(proof_manifest(
            &source,
            "dataset-sha",
            &format!("sha256:{:064x}", 99),
        ))
        .unwrap();
        let row = audited_batch_row(0, "USDT", "0", "0", "0", "0", "0");
        let audit = row.completed().unwrap().economic_audit.clone();
        manifest.graph_oos = Some(GraphOosEvidence {
            schema: "okx.research.graph-oos/v1".into(),
            policy,
            train: OosTrainEvidence {
                summary: manifest.summary.clone(),
                result_hash: "train".into(),
                dataset_hash: manifest.dataset_hash.clone(),
                economic_audit: audit,
            },
            holdout: OosHoldoutEvidence {
                summary: manifest.summary.clone(),
                result_hash: manifest.hash.clone(),
                dataset_hash: manifest.dataset_hash.clone(),
            },
            train_range: EvidenceRange {
                start_ms: 120_000,
                end_ms: 420_000,
            },
            holdout_range: EvidenceRange {
                start_ms: 420_000,
                end_ms: 600_000,
            },
            selection: "fixture".into(),
            historical_observed: false,
        });
        Candidate {
            reference: CompareResultRef {
                job_id: "job".into(),
                result_id: "result".into(),
            },
            graph_hash: "digest".into(),
            manifest,
            inputs,
            proof_work: Some(20),
        }
    }

    #[test]
    fn mismatched_pinned_source_never_yields_a_false_leaderboard() {
        let a = fixture(1, 2.0);
        let b = fixture(2, 2.0);
        assert_eq!(
            mismatched(&[a, b]),
            vec![Mismatch {
                candidate_index: 1,
                field: ComparisonField::DatasetArtifact,
            }]
        );
    }

    #[test]
    fn mismatched_costs_and_holdout_are_explicitly_not_comparable() {
        let a = fixture(1, 2.0);
        let mut b = fixture(1, 10.0);
        b.manifest
            .graph_oos
            .as_mut()
            .unwrap()
            .holdout_range
            .start_ms = 480_000;
        let fields = mismatched(&[a, b]);
        assert!(
            fields
                .iter()
                .any(|reason| reason.field == ComparisonField::HoldoutRange)
        );
        assert!(
            fields
                .iter()
                .any(|reason| reason.field == ComparisonField::Costs)
        );
    }

    #[test]
    fn comparison_response_preserves_exact_wire_and_rejects_oversize() {
        let response = serialize_comparison(Comparison::NotComparable {
            reasons: vec![Mismatch {
                candidate_index: 1,
                field: ComparisonField::DatasetArtifact,
            }],
            results: [],
        })
        .unwrap();
        assert_eq!(
            response,
            json!({
                "schema": SCHEMA, "status": "not_comparable",
                "reasons": [{"candidate_index": 1, "field": "dataset_artifact"}],
                "results": [], "trading_authority": false, "side_effects": "none"
            })
        );
        let candidate = fixture(1, 2.0);
        let row = || ComparisonRow {
            reference: &candidate.reference,
            graph_hash: &candidate.graph_hash,
            holdout: extract_holdout(&candidate.manifest).unwrap(),
            proof: Proof::NotVerified {
                reason_code: ProofReason::Reexecution(ReexecutionReason::ReexecutionBudgetExceeded),
            },
        };
        let response = serialize_comparison(Comparison::Comparable {
            reasons: [],
            results: vec![row()],
            proof_quality: ProofQuality::NotVerified,
            dataset_hash: &candidate.manifest.dataset_hash,
            holdout_range: None,
            historical_publication_verified: false,
            selection: "descriptive_oos_comparison_no_winner_selection",
        })
        .unwrap();
        assert_eq!(response["status"], "comparable");
        assert_eq!(response["results"][0]["job_id"], "job");
        assert_eq!(
            response["results"][0]["proof"],
            json!({"quality": "not_verified", "reason_code": "REEXECUTION_BUDGET_EXCEEDED"})
        );
        assert_eq!(response["proof_quality"], "not_verified");
        assert_eq!(response["holdout_range"], Value::Null);
        let oversized = Comparison::NotComparable {
            reasons: (0..1000)
                .map(|candidate_index| Mismatch {
                    candidate_index,
                    field: ComparisonField::DatasetArtifact,
                })
                .collect(),
            results: [],
        };
        assert_eq!(
            serialize_comparison(oversized).unwrap_err(),
            "COMPARISON_RESPONSE_LIMIT"
        );
    }

    #[test]
    fn reexecution_budget_is_aggregate_and_checked() {
        let mut input = fixture(1, 2.0).inputs;
        input.bar_count = 8192;
        input.graph_spec.as_mut().unwrap().graph = signal(1000, true);
        assert_eq!(proof_work(&input), Some(8192 * 1002 * 2));
        assert!(proof_work(&input).unwrap() > MAX_TOTAL_PROOF_WORK);
        input.graph_spec.as_mut().unwrap().graph = signal(2, false);
        input.bar_count = 4096;
        assert_eq!(proof_work(&input), Some(4096 * 5 * 2));
        assert!(proof_work(&input).unwrap() <= MAX_TOTAL_PROOF_WORK);
        input.bar_count = 8193;
        assert_eq!(proof_work(&input), None);
    }
}
