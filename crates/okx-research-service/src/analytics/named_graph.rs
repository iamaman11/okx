//! Shared Research-only compilation and native historical replay for named
//! functions. All signal arithmetic and money accounting remain in the
//! original compiler, causal stream and next-open replay owners.
use okx_analysis::query_plan::COMPOSITION_VERSION;
use okx_research::{
    canonical_sha256,
    graph_signal::{CheckedGraphSignal, preflight_graph},
    strategy_registry::{
        self, Bar, GraphOosPolicy, GraphReplaySpec, ReplayExecution, ReplayResult,
    },
};
use okx_research_protocol::{
    named_graph::{NamedFunctionSnapshot, NamedGraphSignalSpec},
    research_ipc::ResearchSha256Ref,
    strategy_contract::{CompositionRequest, GRAPH_SIGNAL_VERSION, GraphSignalSpec},
};
use okx_strategy_core::named_series::{FunctionSnapshot, compile_named_composition};
use serde::{Deserialize, Serialize};

pub(crate) enum CompileFailure {
    SnapshotHash,
    Graph(String),
    FingerprintHash,
}

impl CompileFailure {
    fn detail(self) -> String {
        match self {
            Self::SnapshotHash => "snapshot.content_sha256:HASH_FAILED".into(),
            Self::Graph(detail) => detail,
            Self::FingerprintHash => "named_graph:GRAPH_FINGERPRINT_FAILED".into(),
        }
    }
}

/// Both views are derived from exactly the same checked expansion. The
/// captured route consumes the checked graph; the existing historical replay
/// consumes its ordinary v1 recipe and repeats its usual admission checks.
/// Neither view can be supplied as an externally trusted compiled graph.
pub(crate) struct CompiledNamedGraph {
    pub(crate) checked: CheckedGraphSignal,
    pub(crate) expanded: GraphSignalSpec,
    pub(crate) fingerprint: ResearchSha256Ref,
}

pub(crate) fn compile_named_graph(
    spec: &NamedGraphSignalSpec,
    snapshot: &NamedFunctionSnapshot,
    total_bars: u64,
) -> Result<CompiledNamedGraph, CompileFailure> {
    spec.validate_structure().map_err(CompileFailure::Graph)?;
    snapshot.validate_structure().map_err(CompileFailure::Graph)?;
    let snapshot_hash = canonical_sha256(&snapshot.sorted_definitions())
        .map_err(|_| CompileFailure::SnapshotHash)?;
    if snapshot_hash != snapshot.content_sha256.as_str() {
        return Err(CompileFailure::Graph(
            "snapshot.content_sha256:MISMATCH".into(),
        ));
    }
    let definitions =
        FunctionSnapshot::new(snapshot.definitions.clone()).map_err(CompileFailure::Graph)?;
    let compiled = compile_named_composition(spec.graph.clone(), &definitions, total_bars)
        .map_err(CompileFailure::Graph)?;
    let (graph, projections) = compiled.into_parts();
    let signal_step = projections
        .get(&spec.signal_step)
        .cloned()
        .ok_or_else(|| CompileFailure::Graph("spec.signal_step:UNPROJECTED".into()))?;

    // Keep the accepted captured fingerprint preimage byte-for-byte, including
    // its original domain. A graph identity must not depend on the bar count,
    // execution route or input definition declaration order.
    let steps: Vec<_> = graph.steps().iter().map(|step| &step.step).collect();
    let hash = canonical_sha256(&(
        "okx.research.captured-named-graph-fingerprint/v1",
        &snapshot.content_sha256,
        spec,
        COMPOSITION_VERSION,
        &steps,
        graph.result_steps(),
        &projections,
        &signal_step,
    ))
    .map_err(|_| CompileFailure::FingerprintHash)?;
    let fingerprint =
        ResearchSha256Ref::new(hash).map_err(|_| CompileFailure::FingerprintHash)?;
    let expanded = GraphSignalSpec {
        version: GRAPH_SIGNAL_VERSION.into(),
        graph: CompositionRequest {
            version: COMPOSITION_VERSION.into(),
            steps: steps.into_iter().cloned().collect(),
            result_steps: graph.result_steps().to_vec(),
        },
        signal_step: signal_step.clone(),
        target_if_true: spec.target_if_true,
        target_if_false: spec.target_if_false,
        missing: spec.missing,
    };
    let checked = CheckedGraphSignal::from_checked(
        graph,
        signal_step.clone(),
        spec.target_if_false,
        spec.target_if_true,
        spec.missing,
    )
    .map_err(|detail| {
        if detail == "graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT" {
            CompileFailure::Graph(format!(
                "spec.signal_step:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT:resolved={signal_step}"
            ))
        } else {
            CompileFailure::Graph(detail)
        }
    })?;
    Ok(CompiledNamedGraph {
        checked,
        expanded,
        fingerprint,
    })
}

/// The authored input, not a mutable expanded step list, is the reproducible
/// specification. This is a native Research library contract, not yet a new
/// public job action or a durable result artifact schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedGraphBacktestSpec {
    pub graph: NamedGraphSignalSpec,
    pub snapshot: NamedFunctionSnapshot,
    pub execution: ReplayExecution,
}

/// A counterfactual result with an identity that binds the named recipe as
/// well as the original immutable replay identities. The underlying ledger
/// results retain their existing v1 schema and hashes.
pub struct NamedGraphBacktestResult {
    pub graph_sha256: ResearchSha256Ref,
    pub definition_snapshot_sha256: ResearchSha256Ref,
    pub policy: GraphOosPolicy,
    pub train: ReplayResult,
    pub test: ReplayResult,
    pub result_sha256: ResearchSha256Ref,
}

/// No source I/O, job creation or financial authority is available here.
/// Callers must supply the original verified closed bars; this function does
/// not attest to when the venue first published them.
pub fn named_graph_backtest(
    bars: &[Bar],
    spec: &NamedGraphBacktestSpec,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    if cancel() {
        return Err("CANCELLED".into());
    }
    if spec.execution.historical_observed {
        return Err("NAMED_GRAPH_BACKTEST_COUNTERFACTUAL_REQUIRED".into());
    }
    if bars.is_empty() || bars.len() > 1_000_000 {
        return Err("NAMED_GRAPH_BACKTEST_BAR_LIMIT".into());
    }
    let total_bars = bars.len() as u64;
    let compiled = compile_named_graph(&spec.graph, &spec.snapshot, total_bars)
        .map_err(CompileFailure::detail)?;
    let warmup = preflight_graph(&compiled.expanded, total_bars)?;
    let policy = strategy_registry::graph_oos_policy(bars.len(), warmup)?;
    // The usual historical job admission budgets the train prefix plus the
    // full holdout replay, not merely one pass over the expanded graph.
    let replay_bars = total_bars
        .checked_add(policy.split_index as u64)
        .ok_or("graph_oos.range:RESOURCE_LIMIT")?;
    preflight_graph(&compiled.expanded, replay_bars)?;
    let replay_spec = GraphReplaySpec {
        graph: compiled.expanded,
        execution: spec.execution.clone(),
    };
    let result = strategy_registry::graph_oos(bars, &replay_spec, cancel)?;
    let result_hash = canonical_sha256(&(
        "okx.research.named-graph-backtest-result/v1",
        &compiled.fingerprint,
        &spec.snapshot.content_sha256,
        result.policy,
        &result.train.hash,
        &result.test.hash,
    ))
    .map_err(|_| "NAMED_GRAPH_BACKTEST_FINGERPRINT_FAILED")?;
    let result_sha256 = ResearchSha256Ref::new(result_hash).map_err(str::to_owned)?;
    Ok(NamedGraphBacktestResult {
        graph_sha256: compiled.fingerprint,
        definition_snapshot_sha256: spec.snapshot.content_sha256.clone(),
        policy: result.policy,
        train: result.train,
        test: result.test,
        result_sha256,
    })
}

/// Recompile the pinned authored input and reexecute both ledgers. A matching
/// flat graph alone is insufficient: a different function revision also
/// changes the named identity even when its arithmetic is identical.
pub fn replay_named_graph_backtest(
    bars: &[Bar],
    spec: &NamedGraphBacktestSpec,
    expected: &ResearchSha256Ref,
    cancel: &impl Fn() -> bool,
) -> Result<NamedGraphBacktestResult, String> {
    let result = named_graph_backtest(bars, spec, cancel)?;
    if &result.result_sha256 != expected {
        return Err("NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research::strategy_registry::{Costs, Mechanics};
    use okx_research_protocol::named_graph::FunctionDefinition;
    use serde_json::json;

    fn recipe() -> NamedGraphBacktestSpec {
        let definitions: Vec<FunctionDefinition> = serde_json::from_value(json!([
            {
                "key": {"name": "rise", "revision": 1},
                "arguments": [{"name": "price", "unit": "price"}],
                "body": [
                    {"type":"step","id":"r","op":"returns_series","input":"price"},
                    {"type":"step","id":"positive","op":"greater_than","input":"r","threshold":0.0}
                ],
                "output": "positive",
                "output_unit": "boolean"
            },
            {
                "key": {"name": "alias", "revision": 1},
                "arguments": [{"name": "value", "unit": "boolean"}],
                "body": [],
                "output": "value",
                "output_unit": "boolean"
            }
        ]))
        .unwrap();
        let mut sorted = definitions.clone();
        sorted.sort_by(|left, right| left.key.cmp(&right.key));
        NamedGraphBacktestSpec {
            graph: serde_json::from_value(json!({
                "graph": {
                    "nodes": [
                        {"type":"call","id":"rising","function":{"name":"rise","revision":1},"arguments":["close"]},
                        {"type":"call","id":"signal","function":{"name":"alias","revision":1},"arguments":["rising"]}
                    ],
                    "result_steps": ["signal"]
                },
                "signal_step": "signal",
                "target_if_true": 1,
                "target_if_false": 0,
                "missing": "hold"
            }))
            .unwrap(),
            snapshot: NamedFunctionSnapshot {
                definitions,
                content_sha256: ResearchSha256Ref::new(canonical_sha256(&sorted).unwrap()).unwrap(),
            },
            execution: ReplayExecution {
                mechanics: Mechanics::Spot,
                costs: Costs {
                    maker_fee_bps: 2.0,
                    taker_fee_bps: 5.0,
                    slippage_bps: 2.0,
                    observed_funding: false,
                },
                timeframe_ms: 60_000,
                historical_observed: false,
                historical_rules: false,
                historical_fees: false,
                seed: 42,
                stop_fraction: None,
                take_profit_fraction: None,
            },
        }
    }

    fn bars() -> Vec<Bar> {
        (1..=100)
            .map(|index| {
                let open = 100.0 + index as f64;
                Bar {
                    time: index * 60_000,
                    open,
                    high: open + 2.0,
                    low: open - 1.0,
                    close: open + 1.0,
                    volume: 1.0,
                    funding_rate: None,
                }
            })
            .collect()
    }

    #[test]
    fn named_backtest_matches_flat_ledger_and_replays_serialized_recipe() {
        let recipe = recipe();
        let bars = bars();
        let named = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        let flat = GraphReplaySpec {
            graph: serde_json::from_value(json!({
                "version": GRAPH_SIGNAL_VERSION,
                "graph": {
                    "version": COMPOSITION_VERSION,
                    "steps": [
                        {"id":"r","op":"returns_series","input":"close"},
                        {"id":"positive","op":"greater_than","input":"r","threshold":0.0}
                    ],
                    "result_steps":["positive"]
                },
                "signal_step":"positive",
                "target_if_true":1,
                "target_if_false":0,
                "missing":"hold"
            }))
            .unwrap(),
            execution: recipe.execution.clone(),
        };
        let original = strategy_registry::graph_oos(&bars, &flat, &|| false).unwrap();
        assert_eq!(named.policy, original.policy);
        for (named, original) in [(&named.train, &original.train), (&named.test, &original.test)] {
            assert_eq!(named.equity, original.equity);
            assert_eq!(
                canonical_sha256(&named.trades).unwrap(),
                canonical_sha256(&original.trades).unwrap()
            );
            assert_eq!(named.summary.pnl_exact, original.summary.pnl_exact);
            assert_eq!(named.summary.fees_exact, original.summary.fees_exact);
            assert_eq!(named.summary.funding_exact, original.summary.funding_exact);
        }
        assert_eq!(named.train.trades[0].time, bars[2].time);
        let reopened: NamedGraphBacktestSpec =
            serde_json::from_slice(&serde_json::to_vec(&recipe).unwrap()).unwrap();
        let replayed =
            replay_named_graph_backtest(&bars, &reopened, &named.result_sha256, &|| false).unwrap();
        assert_eq!(replayed.result_sha256, named.result_sha256);
    }

    #[test]
    fn named_backtest_pins_revisions_and_rejects_tampering() {
        let mut recipe = recipe();
        let bars = bars();
        let original = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        recipe.snapshot.definitions.reverse();
        assert_eq!(
            named_graph_backtest(&bars, &recipe, &|| false)
                .unwrap()
                .result_sha256,
            original.result_sha256
        );
        let mut revised = recipe.clone();
        let definition = revised
            .snapshot
            .definitions
            .iter_mut()
            .find(|item| item.key.name == "rise")
            .unwrap();
        definition.key.revision = 2;
        let error = named_graph_backtest(&bars, &revised, &|| false).err().unwrap();
        assert_eq!(error, "snapshot.content_sha256:MISMATCH");
        let mut value = serde_json::to_value(&revised.graph).unwrap();
        value["graph"]["nodes"][0]["function"]["revision"] = json!(2);
        revised.graph = serde_json::from_value(value).unwrap();
        revised.snapshot.content_sha256 =
            ResearchSha256Ref::new(canonical_sha256(&revised.snapshot.sorted_definitions()).unwrap())
                .unwrap();
        let result = named_graph_backtest(&bars, &revised, &|| false).unwrap();
        assert_ne!(result.graph_sha256, original.graph_sha256);
        assert_eq!(result.train.equity, original.train.equity);
        assert_eq!(
            replay_named_graph_backtest(&bars, &revised, &original.result_sha256, &|| false)
                .err()
                .unwrap(),
            "NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH"
        );
        assert_eq!(
            named_graph_backtest(&bars, &recipe, &|| true).err().unwrap(),
            "CANCELLED"
        );
    }

    #[test]
    fn named_backtest_train_is_independent_of_holdout_bars() {
        let recipe = recipe();
        let mut bars = bars();
        let first = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        for bar in &mut bars[first.policy.split_index..] {
            bar.open *= 1.5;
            bar.high *= 1.5;
            bar.low *= 1.5;
            bar.close *= 1.5;
        }
        let second = named_graph_backtest(&bars, &recipe, &|| false).unwrap();
        assert_eq!(first.graph_sha256, second.graph_sha256);
        assert_eq!(first.train.hash, second.train.hash);
        assert_ne!(first.test.hash, second.test.hash);
        assert_ne!(first.result_sha256, second.result_sha256);
    }
}
