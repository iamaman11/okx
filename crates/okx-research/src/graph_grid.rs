//! Bounded Research-only batch of independently compiled causal hypotheses.
//!
//! The batch is not a strategy optimizer: all declared variants are evaluated
//! in caller order, and no holdout metric is consulted to select a winner.
//! Sources are loaded and pinned by Research Service before this pure engine
//! receives the bars. Each candidate reuses the normal next-open replay.
use crate::{
    canonical_sha256,
    graph_signal::{GraphSignalSpec, preflight_graph},
    strategy_registry::{self, Bar, GraphOosResult, GraphReplaySpec, ReplayExecution},
};
use okx_research_protocol::strategy_contract::{GraphVariant, MAX_GRAPH_GRID_VARIANTS};
use std::collections::BTreeSet;

/// Aggregate admission, in addition to the single-graph compiler's budget.
/// Two replay passes (train and full-prefix holdout) consume at most twice
/// these declared graph cells; accounting is deliberately conservative.
pub const MAX_GRAPH_GRID_DECLARED_CELLS: u64 = 8_000_000;
/// Bound materialized equity/trade rows before creating the batch job.
pub const MAX_GRAPH_GRID_RESULT_BAR_VARIANTS: u64 = 1_000_000;

#[derive(Debug, Clone)]
pub struct GraphGridCandidate {
    variant_id: String,
    graph: GraphSignalSpec,
    graph_hash: String,
    warmup_bars: usize,
}

impl GraphGridCandidate {
    pub fn variant_id(&self) -> &str {
        &self.variant_id
    }
    pub fn graph(&self) -> &GraphSignalSpec {
        &self.graph
    }
    pub fn graph_hash(&self) -> &str {
        &self.graph_hash
    }
    pub fn warmup_bars(&self) -> usize {
        self.warmup_bars
    }
}

/// Unforgeable in-memory admission: callers cannot change a candidate graph
/// or declared work after the same compiler has approved every variant.
#[derive(Debug, Clone)]
pub struct GraphGridAdmission {
    declared_bars: u64,
    declared_cells: u64,
    candidates: Vec<GraphGridCandidate>,
}

impl GraphGridAdmission {
    pub fn declared_bars(&self) -> u64 {
        self.declared_bars
    }
    pub fn declared_cells(&self) -> u64 {
        self.declared_cells
    }
    pub fn candidates(&self) -> &[GraphGridCandidate] {
        &self.candidates
    }
}

/// Compile every parameterized graph before Research reads a source manifest,
/// creates a job or acquires its execution lease. Only fields already present
/// in the template may be overridden (enforced by `GraphVariant::instantiate`).
pub fn preflight_graph_grid(
    template: &GraphSignalSpec,
    variants: &[GraphVariant],
    declared_bars: u64,
) -> Result<GraphGridAdmission, String> {
    if variants.is_empty() || variants.len() > MAX_GRAPH_GRID_VARIANTS {
        return Err("graph_grid.variants:INVALID_COUNT".into());
    }
    if declared_bars == 0 || declared_bars > 1_000_000 {
        return Err("graph_grid.range:INVALID_BARS".into());
    }
    template.validate_structure()?;
    let mut ids = BTreeSet::new();
    let mut graph_hashes = BTreeSet::new();
    let mut declared_cells = 0u64;
    let mut candidates = Vec::with_capacity(variants.len());
    for (index, variant) in variants.iter().enumerate() {
        if !ids.insert(variant.id.as_str()) {
            return Err(format!("graph_grid.variants[{index}].id:DUPLICATE"));
        }
        let graph = variant
            .instantiate(template)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        let warmup_bars = preflight_graph(&graph, declared_bars)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        strategy_registry::graph_oos_policy(declared_bars as usize, warmup_bars)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        // The same graph can occur only once per batch, so a result identity
        // cannot misleadingly represent two independently tested hypotheses.
        let graph_hash = canonical_sha256(&graph)
            .map_err(|_| "graph_grid:GRAPH_FINGERPRINT_FAILED".to_string())?;
        if !graph_hashes.insert(graph_hash.clone()) {
            return Err(format!("graph_grid.variants[{index}]:DUPLICATE_GRAPH"));
        }
        let cells = declared_bars
            .checked_mul(graph.graph.steps.len() as u64)
            .ok_or("graph_grid:WORK_OVERFLOW")?;
        declared_cells = declared_cells
            .checked_add(cells)
            .ok_or("graph_grid:WORK_OVERFLOW")?;
        if declared_cells > MAX_GRAPH_GRID_DECLARED_CELLS {
            return Err("graph_grid:AGGREGATE_WORK_BUDGET_EXCEEDED".into());
        }
        candidates.push(GraphGridCandidate {
            variant_id: variant.id.clone(),
            graph,
            graph_hash,
            warmup_bars,
        });
    }
    let materialized_bar_variants = declared_bars
        .checked_mul(variants.len() as u64)
        .ok_or("graph_grid:RESULT_ROWS_OVERFLOW")?;
    if materialized_bar_variants > MAX_GRAPH_GRID_RESULT_BAR_VARIANTS {
        return Err("graph_grid:RESULT_ROWS_BUDGET_EXCEEDED".into());
    }
    Ok(GraphGridAdmission {
        declared_bars,
        declared_cells,
        candidates,
    })
}

pub struct GraphGridCandidateResult {
    pub id: String,
    pub graph_hash: String,
    pub graph: GraphSignalSpec,
    pub warmup: usize,
    pub oos: GraphOosResult,
}

pub struct GraphGridResult {
    pub declared_cells: u64,
    /// Each entry has the same immutable source, execution assumptions and
    /// 70/30 split; train warmup remains explicitly variant-dependent.
    pub candidates: Vec<GraphGridCandidateResult>,
}

/// Execute a previously admitted batch against one immutable pinned dataset.
/// No source fetch, catalog write, model selection or financial operation.
pub fn run_graph_grid(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridResult, String> {
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars) {
        return Err("graph_grid:DECLARED_BARS_MISMATCH".into());
    }
    let mut results = Vec::with_capacity(admission.candidates.len());
    for candidate in admission.candidates() {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let replay = strategy_registry::graph_oos(
            bars,
            &GraphReplaySpec {
                graph: candidate.graph.clone(),
                execution: execution.clone(),
            },
            cancel,
        )?;
        if replay.policy.train_score_start_index != candidate.warmup_bars {
            return Err("graph_grid:WARMUP_CHANGED_AFTER_ADMISSION".into());
        }
        results.push(GraphGridCandidateResult {
            id: candidate.variant_id.clone(),
            graph_hash: candidate.graph_hash.clone(),
            graph: candidate.graph.clone(),
            warmup: candidate.warmup_bars,
            oos: replay,
        });
    }
    Ok(GraphGridResult {
        declared_cells: admission.declared_cells,
        candidates: results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy_registry::{Costs, Mechanics};
    use okx_research_protocol::strategy_contract::GRAPH_SIGNAL_VERSION;
    use serde_json::json;

    fn template() -> GraphSignalSpec {
        serde_json::from_value(json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph": {
                "version":"okx.market.composition/v1",
                "steps":[
                    {"id":"return","op":"returns_series","input":"close"},
                    {"id":"buy","op":"greater_than","input":"return","threshold":0.0}
                ],
                "result_steps":["buy"]
            },
            "signal_step":"buy","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }

    fn variant(id: usize, threshold: f64) -> GraphVariant {
        serde_json::from_value(json!({
            "id":format!("v{id}"),
            "overrides":[{
                "step_id":"buy",
                "parameter":{"kind":"threshold","value":threshold}
            }]
        }))
        .unwrap()
    }

    fn bars() -> Vec<Bar> {
        (0..120)
            .map(|index| {
                let close = 100.0 + index as f64 * 0.2 + (index % 7) as f64 * 0.1;
                Bar {
                    time: index * 3_600_000,
                    open: close,
                    high: close * 1.01,
                    low: close * 0.99,
                    close,
                    volume: 100.0,
                    funding_rate: None,
                }
            })
            .collect()
    }

    fn execution() -> ReplayExecution {
        ReplayExecution {
            mechanics: Mechanics::Spot,
            costs: Costs {
                maker_fee_bps: 0.0,
                taker_fee_bps: 1.0,
                slippage_bps: 0.0,
                observed_funding: false,
            },
            timeframe_ms: 3_600_000,
            historical_observed: false,
            historical_rules: false,
            historical_fees: false,
            seed: 42,
            stop_fraction: None,
            take_profit_fraction: None,
        }
    }

    #[test]
    fn one_hundred_graphs_share_pinned_inputs_without_holdout_selection() {
        let variants: Vec<_> = (0..100)
            .map(|index| variant(index, -0.5 + index as f64 / 100.0))
            .collect();
        let admission = preflight_graph_grid(&template(), &variants, 120).unwrap();
        assert_eq!(admission.candidates().len(), 100);
        assert_eq!(admission.declared_cells(), 120 * 2 * 100);
        let original = bars();
        let result = run_graph_grid(&original, &execution(), &admission, &|| false).unwrap();
        assert_eq!(result.candidates.len(), 100);
        assert_eq!(result.candidates[0].id, "v0");
        assert_eq!(result.candidates[99].id, "v99");
        assert!(result.candidates.iter().all(|entry| {
            entry.oos.policy.split_index == 84
                && entry.oos.policy.test_score_start_index == 84
                && entry.oos.policy.selection
                    == strategy_registry::GraphOosSelection::FixedGraphNoModelFitting
        }));

        // Mutating every holdout close cannot affect the train-prefix hash.
        let mut mutated = original;
        for bar in &mut mutated[84..] {
            bar.close *= 1.05;
            bar.open *= 1.05;
            bar.high *= 1.05;
            bar.low *= 1.05;
        }
        let second = run_graph_grid(&mutated, &execution(), &admission, &|| false).unwrap();
        for (left, right) in result.candidates.iter().zip(second.candidates.iter()) {
            assert_eq!(left.oos.train.hash, right.oos.train.hash);
            assert_eq!(left.oos.train.dataset_hash, right.oos.train.dataset_hash);
        }
    }

    #[test]
    fn aggregate_budget_and_duplicates_fail_before_source_read() {
        let template = template();
        let variants: Vec<_> = (0..100)
            .map(|index| variant(index, index as f64 * 0.0001))
            .collect();
        let err = preflight_graph_grid(&template, &variants, 40_001).unwrap_err();
        assert_eq!(err, "graph_grid:AGGREGATE_WORK_BUDGET_EXCEEDED");
        let err = preflight_graph_grid(&template, &[variant(0, 0.1), variant(0, 0.2)], 120)
            .unwrap_err();
        assert_eq!(err, "graph_grid.variants[1].id:DUPLICATE");
        let err = preflight_graph_grid(&template, &[variant(0, 0.1), variant(1, 0.1)], 120)
            .unwrap_err();
        assert_eq!(err, "graph_grid.variants[1]:DUPLICATE_GRAPH");
    }

    #[test]
    fn cancellation_and_bar_count_never_publish_partial_batch() {
        let admission = preflight_graph_grid(&template(), &[variant(0, 0.1)], 120).unwrap();
        assert_eq!(
            run_graph_grid(&bars()[..119], &execution(), &admission, &|| false)
                .err()
                .unwrap(),
            "graph_grid:DECLARED_BARS_MISMATCH"
        );
        assert_eq!(
            run_graph_grid(&bars(), &execution(), &admission, &|| true)
                .err()
                .unwrap(),
            "CANCELLED"
        );
    }
}
