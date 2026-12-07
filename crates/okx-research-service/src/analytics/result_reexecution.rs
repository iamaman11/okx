//! T13: independently reproduce a small immutable replay on read, using the
//! original recorded inputs. This has no venue, catalog-write or trade path.
//! It must never turn export into an unbounded second grid computation.
use super::{
    contracts::{EvidenceRange, ExperimentInputs, ReplayManifest},
    result::read_bounded_evidence,
};
use okx_analysis::query_plan::CheckedComposition;
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    economic_audit::{REPLAY_ECONOMIC_AUDIT_VERSION, audit_graph_replay},
    graph_signal::GraphSignalSpec,
    strategy_registry::{self as replay, Bar, ReplayExecution},
};
#[cfg(test)]
use serde_json::json;

const MAX_BARS: u64 = 8_192;
const MAX_REPLAY_WORK_UNITS: u64 = 65_536;
#[derive(Clone, Copy)]
pub(super) struct ReplayProofBudget {
    pub(super) max_bars: u64,
    pub(super) max_work_units: u64,
}

impl ReplayProofBudget {
    pub(super) const SYNCHRONOUS: Self = Self {
        max_bars: MAX_BARS,
        max_work_units: MAX_REPLAY_WORK_UNITS,
    };
}

const PROOF_SCHEMA: &str = "okx.research.immutable-reexecution/v1";
const COMPOSITION_BUDGET_REASONS: &[&str] = &[
    "composition:WORK_LIMIT",
    "composition:CELLS_LIMIT",
    "composition:SOURCE_CELLS_LIMIT",
];

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum ReexecutionReason {
    LegacyExperimentInputsNotRetained,
    LegacyReplayAuditNotRetained,
    ReplayAuditVersionUnsupported,
    ReplayCodeVersionUnsupported,
    CompositionRevisionsUnavailable,
    ReexecutionBudgetExceeded,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct ReexecutionProof {
    schema: &'static str,
    #[serde(flatten)]
    outcome: ReexecutionOutcome,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "quality", rename_all = "snake_case")]
enum ReexecutionOutcome {
    NotVerified {
        reason_code: ReexecutionReason,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_bars: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_work_units: Option<u64>,
    },
    VerifiedReexecution {
        dataset_hash: String,
        result_hash: String,
        bars_rehydrated: usize,
        work_units_upper_bound: u64,
        strategy_and_grid_verified: bool,
        trades_and_equity_verified: bool,
        exact_cashflow_reaudited: bool,
        historical_rules_verified: bool,
        historical_fees_verified: bool,
        historical_publication_time_verified: bool,
    },
}

impl ReexecutionProof {
    pub(super) fn missing_inputs() -> Self {
        Self {
            schema: PROOF_SCHEMA,
            outcome: ReexecutionOutcome::NotVerified {
                reason_code: ReexecutionReason::LegacyExperimentInputsNotRetained,
                max_bars: None,
                max_work_units: None,
            },
        }
    }

    pub(super) fn reason_code(&self) -> Option<&ReexecutionReason> {
        match &self.outcome {
            ReexecutionOutcome::NotVerified { reason_code, .. } => Some(reason_code),
            ReexecutionOutcome::VerifiedReexecution { .. } => None,
        }
    }

    pub(super) fn verified(&self) -> bool {
        matches!(
            &self.outcome,
            ReexecutionOutcome::VerifiedReexecution { .. }
        )
    }
}

fn unverified(reason_code: ReexecutionReason, budget: ReplayProofBudget) -> ReexecutionProof {
    ReexecutionProof {
        schema: PROOF_SCHEMA,
        outcome: ReexecutionOutcome::NotVerified {
            reason_code,
            max_bars: Some(budget.max_bars),
            max_work_units: Some(budget.max_work_units),
        },
    }
}

fn mismatch() -> String {
    "EXPORT_REEXECUTION_MISMATCH".into()
}

// Reuse the checked graph compiler's per-operation CPU model for a bounded
// export proof. An O(period) quantile must never be costed as one cell/bar.
// A malformed declared graph is a mismatch; excessive, otherwise valid work
// is an explicit NotPerformed before opening persisted source pages.
fn replay_proof_work(
    bars: u64,
    candidates: u64,
    is_grid: bool,
    graph: Option<&GraphSignalSpec>,
    has_oos: bool,
) -> Result<Option<u64>, String> {
    let base = if let Some(graph) = graph {
        if is_grid {
            return Err(mismatch());
        }
        let checked = match CheckedComposition::compile(graph.graph.clone(), bars) {
            Ok(checked) => checked,
            Err(reason) if COMPOSITION_BUDGET_REASONS.contains(&reason.as_str()) => {
                return Ok(None);
            }
            Err(_) => return Err(mismatch()),
        };
        checked.estimated_work_units(bars).ok()
    } else {
        bars.checked_mul(candidates)
            .and_then(|work| work.checked_mul(if is_grid { 4 } else { 1 }))
    };
    Ok(base.and_then(|work| work.checked_mul(if has_oos { 2 } else { 1 })))
}

fn recorded_pages<T: serde::de::DeserializeOwned>(
    store: &ResearchArtifactStore,
    references: &[ArtifactId],
    expected: usize,
    capacity: usize,
) -> Result<Vec<T>, String> {
    if references.len() != expected.div_ceil(capacity) {
        return Err(mismatch());
    }
    let mut rows = Vec::new();
    for (index, id) in references.iter().enumerate() {
        let mut chunk: Vec<T> = read_bounded_evidence(store, id)?;
        if chunk.is_empty()
            || chunk.len() > capacity
            || (index + 1 < references.len() && chunk.len() != capacity)
            || chunk.len() > expected.saturating_sub(rows.len())
        {
            return Err(mismatch());
        }
        rows.append(&mut chunk);
    }
    if rows.len() != expected {
        return Err(mismatch());
    }
    Ok(rows)
}

/// Determine work before materializing any dataset. A large but valid
/// experiment still receives streamed source verification, not a second run.
pub(super) enum ReexecutionPlan {
    Skip(ReexecutionProof),
    Run { work: u64 },
}

pub(super) fn plan(
    inputs: &ExperimentInputs,
    manifest: &ReplayManifest,
    budget: ReplayProofBudget,
) -> Result<ReexecutionPlan, String> {
    let Some(audit) = &manifest.economic_audit else {
        return Ok(ReexecutionPlan::Skip(unverified(
            ReexecutionReason::LegacyReplayAuditNotRetained,
            budget,
        )));
    };
    if audit.schema != REPLAY_ECONOMIC_AUDIT_VERSION {
        return Ok(ReexecutionPlan::Skip(unverified(
            ReexecutionReason::ReplayAuditVersionUnsupported,
            budget,
        )));
    }
    if inputs.code_version != replay::CAUSAL_REPLAY_VERSION
        || manifest.code_version != replay::CAUSAL_REPLAY_VERSION
    {
        return Ok(ReexecutionPlan::Skip(unverified(
            ReexecutionReason::ReplayCodeVersionUnsupported,
            budget,
        )));
    }
    match inputs.require_graph_revisions() {
        Ok(()) => {}
        Err("COMPOSITION_REVISIONS_UNAVAILABLE") => {
            return Ok(ReexecutionPlan::Skip(unverified(
                ReexecutionReason::CompositionRevisionsUnavailable,
                budget,
            )));
        }
        Err(reason) => return Err(reason.into()),
    }
    let count = inputs.bar_count as u64;
    let is_grid = manifest.grid.is_some();
    let candidates = if is_grid {
        inputs.variants.len() as u64
    } else {
        1
    };
    if count > budget.max_bars || candidates > 64 {
        return Ok(ReexecutionPlan::Skip(unverified(
            ReexecutionReason::ReexecutionBudgetExceeded,
            budget,
        )));
    }
    if is_grid != inputs.selection_policy.is_some() {
        return Err(mismatch());
    }
    let work = replay_proof_work(
        count,
        candidates,
        is_grid,
        inputs.graph_spec.as_ref().map(|spec| &spec.graph),
        inputs.graph_oos_policy.is_some(),
    )?;
    match work.filter(|n| *n <= budget.max_work_units) {
        Some(work) => Ok(ReexecutionPlan::Run { work }),
        None => Ok(ReexecutionPlan::Skip(unverified(
            ReexecutionReason::ReexecutionBudgetExceeded,
            budget,
        ))),
    }
}

/// Consume the same bounded, verified bars used by the source proof.
/// No second read or decode of the experiment, dataset manifest, or bars.
pub(super) fn verify(
    store: &ResearchArtifactStore,
    inputs: &ExperimentInputs,
    manifest: &ReplayManifest,
    bars: &[Bar],
    pinned: Option<&super::pinned_dataset::PinnedMetadata>,
    work: u64,
    cancelled: &impl Fn() -> bool,
) -> Result<ReexecutionProof, String> {
    if cancelled() {
        return Err("CANCELLED".into());
    }
    inputs.require_graph_revisions()?;
    let audit = manifest.economic_audit.as_ref().ok_or_else(mismatch)?;
    if bars.len() != inputs.bar_count
        || EvidenceRange::from_bars(bars, inputs.timeframe_ms).map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?
            != inputs.effective_range
    {
        return Err(mismatch());
    }
    let graph = inputs.graph_spec.as_ref();
    let is_grid = manifest.grid.is_some();
    let (result, score_start, execution) = if let Some(spec) = graph {
        if manifest.graph_signal.as_ref() != Some(&spec.graph) {
            return Err(mismatch());
        }
        let start = okx_research::graph_signal::preflight_graph(&spec.graph, bars.len() as u64)
            .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
        if inputs.graph_warmup_bars != Some(start) {
            return Err(mismatch());
        }
        if let Some(recorded_policy) = inputs.graph_oos_policy {
            let oos = replay::graph_oos(bars, spec, cancelled).map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            if let Some(evidence) = &inputs.named_graph_evidence {
                super::named_graph::verify_job_evidence(
                    evidence,
                    inputs,
                    pinned.ok_or_else(mismatch)?,
                    spec,
                    &oos,
                )
                .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            }
            let split = oos.policy.split_index;
            let stored = manifest.graph_oos.as_ref().ok_or_else(mismatch)?;
            let currency = inputs.economic_basis.quote_currency();
            let train_audit = audit_graph_replay(
                &bars[..split],
                &spec.execution,
                &oos.train,
                currency,
                start,
                split,
                cancelled,
            )
            .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            let requested_end = inputs.requested_range.end_ms;
            if recorded_policy != oos.policy
                || stored.schema != "okx.research.graph-oos/v1"
                || stored.policy != oos.policy
                || stored.train.summary != oos.train.summary
                || stored.train.result_hash != oos.train.hash
                || stored.train.dataset_hash != oos.train.dataset_hash
                || stored.train.economic_audit != train_audit
                || stored.holdout.summary != oos.test.summary
                || stored.holdout.result_hash != oos.test.hash
                || stored.holdout.dataset_hash != oos.test.dataset_hash
                || stored.train_range
                    != (EvidenceRange {
                        start_ms: bars[start].time,
                        end_ms: bars[split].time,
                    })
                || stored.holdout_range
                    != (EvidenceRange {
                        start_ms: bars[split].time,
                        end_ms: requested_end,
                    })
                || stored.selection != "predeclared_graph_no_optimization"
                || stored.historical_observed
            {
                return Err(mismatch());
            }
            (oos.test, split, spec.execution.clone())
        } else {
            if manifest.graph_oos.is_some() {
                return Err(mismatch());
            }
            let result = replay::replay_graph(bars, spec, start, bars.len(), cancelled)
                .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            (result, start, spec.execution.clone())
        }
    } else {
        let spec = inputs.spec.as_ref().ok_or_else(mismatch)?;
        let parameters = &inputs.variants;
        let execution = ReplayExecution::from(spec);
        if is_grid {
            let grid = replay::grid_with_observer(bars, spec, parameters, cancelled, &|_| {})
                .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            let stored = manifest.grid.as_ref().ok_or_else(mismatch)?;
            if stored.selected != grid.selected
                || stored.split_index != grid.split_index
                || stored.train_dataset_hash != grid.train_dataset_hash
                || stored.train != grid.train
                || stored.variants != grid.variants
                || stored.warmup_bars != grid.train_score_start_index
                || stored.seed != spec.seed
                || stored.strategy_id != spec.strategy_id
                || stored.selection_warning != grid.selection_warning
                || stored.train_range
                    != (EvidenceRange {
                        start_ms: bars[grid.train_score_start_index].time,
                        end_ms: bars[grid.split_index].time,
                    })
                || stored.test_range
                    != (EvidenceRange {
                        start_ms: bars[grid.split_index].time,
                        end_ms: inputs.requested_range.end_ms,
                    })
            {
                return Err(mismatch());
            }
            (grid.test, grid.split_index, execution)
        } else {
            if parameters.len() != 1 || manifest.grid.is_some() {
                return Err(mismatch());
            }
            let start = spec
                .parameters
                .warmup_for(&spec.strategy_id)
                .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            let result =
                replay::replay(bars, spec, start, bars.len(), cancelled).map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
            (result, start, execution)
        }
    };
    if manifest.hash != result.hash
        || manifest.dataset_hash != result.dataset_hash
        || manifest.summary != result.summary
        || manifest.total_trades != result.trades.len()
        || manifest.total_equity_points != result.equity.len()
        || recorded_pages::<replay::Trade>(store, &manifest.trade_pages, manifest.total_trades, 50)?
            != result.trades
        || recorded_pages::<(u64, f64)>(
            store,
            &manifest.equity_curve_pages,
            manifest.total_equity_points,
            4096,
        )? != result.equity
    {
        return Err(mismatch());
    }
    let currency = inputs.economic_basis.quote_currency();
    let recalculated = audit_graph_replay(
        bars,
        &execution,
        &result,
        currency,
        score_start,
        bars.len(),
        cancelled,
    )
    .map_err(|_| if cancelled() { "CANCELLED".into() } else { mismatch() })?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    if recalculated != *audit {
        return Err(mismatch());
    }
    Ok(ReexecutionProof {
        schema: PROOF_SCHEMA,
        outcome: ReexecutionOutcome::VerifiedReexecution {
            dataset_hash: result.dataset_hash,
            result_hash: result.hash,
            bars_rehydrated: bars.len(),
            work_units_upper_bound: work,
            strategy_and_grid_verified: true,
            trades_and_equity_verified: true,
            exact_cashflow_reaudited: true,
            historical_rules_verified: false,
            historical_fees_verified: false,
            historical_publication_time_verified: false,
        },
    })
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn immutable_graph_proof_charges_quantile_period_without_replaying_source() {
        let mut graph = json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"q50","op":"rolling_quantile","input":"close",
                    "period":1000,"quantile_bps":5000},
                {"id":"above","op":"greater_than_series","input":"close","other":"q50"}
            ],"result_steps":["above"]},
            "signal_step":"above","target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        let signal: GraphSignalSpec = serde_json::from_value(graph.clone()).unwrap();
        let expensive = replay_proof_work(8192, 1, false, Some(&signal), true)
            .unwrap()
            .unwrap();
        assert_eq!(expensive, 8192 * 1002 * 2);
        assert!(expensive > MAX_REPLAY_WORK_UNITS);

        graph["graph"]["steps"][0] = json!({
            "id":"q50","op":"rolling_mean","input":"close","period":2
        });
        let signal: GraphSignalSpec = serde_json::from_value(graph.clone()).unwrap();
        let cheap = replay_proof_work(4096, 1, false, Some(&signal), true)
            .unwrap()
            .unwrap();
        assert_eq!(cheap, 4096 * 5 * 2);
        assert!(cheap <= MAX_REPLAY_WORK_UNITS);

        graph["graph"]["steps"][0]["period"] = json!(0);
        let signal: GraphSignalSpec = serde_json::from_value(graph).unwrap();
        assert_eq!(
            replay_proof_work(8192, 1, false, Some(&signal), true).unwrap_err(),
            "EXPORT_REEXECUTION_MISMATCH"
        );
        assert_eq!(
            replay_proof_work(120, 2, true, None, false).unwrap(),
            Some(960)
        );
    }
}
