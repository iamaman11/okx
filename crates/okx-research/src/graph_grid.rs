//! Bounded Research-only batch of independently compiled causal hypotheses.
//!
//! The batch freezes a deterministic, comparable *train-only* selection before
//! evaluating any holdout. All declared variants still retain their independent
//! OOS reports; their holdout results never enter the selection calculation.
//! Sources are loaded and pinned by Research Service before this pure engine
//! receives the bars. Each candidate reuses the normal next-open replay.
use crate::{
    canonical_sha256,
    graph_signal::{GraphSignalSpec, preflight_graph},
    strategy_registry::{self, Bar, GraphOosResult, GraphReplaySpec, ReplayExecution},
};
use okx_analysis::query_plan::{CheckedComposition, GraphVariant, MAX_GRAPH_GRID_VARIANTS};
use std::{cmp::Ordering, collections::BTreeSet};

/// Aggregate admission, in addition to the single-graph compiler's budget.
/// The v1 OOS replays plus a distinct, comparable train-only score replay
/// consume at most three times these declared graph cells.
pub const MAX_GRAPH_GRID_DECLARED_CELLS: u64 = 8_000_000;
/// CPU work across the entire batch, including non-constant-cost operators.
/// This uses Strategy Core's checked work estimator, not a Research-side
/// approximation of operator complexity.
pub const MAX_GRAPH_GRID_DECLARED_WORK_UNITS: u64 =
    okx_analysis::query_plan::MAX_COMPOSITION_WORK_UNITS;
/// Bound materialized equity/trade rows before creating the batch job.
pub const MAX_GRAPH_GRID_RESULT_BAR_VARIANTS: u64 = 1_000_000;
/// A very short train ledger can yield a numerically defined but scientifically
/// meaningless Sharpe. Such a grid still has its descriptive OOS rows, but no
/// automatic winner is declared.
pub const MIN_GRAPH_GRID_SELECTION_TRAIN_BARS: usize = 20;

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
    declared_work_units: u64,
    candidates: Vec<GraphGridCandidate>,
}

impl GraphGridAdmission {
    pub fn declared_bars(&self) -> u64 {
        self.declared_bars
    }
    pub fn declared_cells(&self) -> u64 {
        self.declared_cells
    }
    pub fn declared_work_units(&self) -> u64 {
        self.declared_work_units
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
    let mut declared_work_units = 0u64;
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
        let checked = CheckedComposition::compile(graph.graph.clone(), declared_bars)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        let work = checked
            .estimated_work_units(declared_bars)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        declared_work_units = declared_work_units
            .checked_add(work)
            .ok_or("graph_grid:WORK_OVERFLOW")?;
        if declared_work_units > MAX_GRAPH_GRID_DECLARED_WORK_UNITS {
            return Err("graph_grid:AGGREGATE_CPU_WORK_BUDGET_EXCEEDED".into());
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
        declared_work_units,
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

/// One score obtained by replaying the train prefix only. Candidates with no
/// observed execution remain visible but cannot win on a synthetic Sharpe=0.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GraphGridTrainCandidate {
    pub variant_id: String,
    pub graph_hash: String,
    pub sharpe: f64,
    pub turnover: f64,
    pub trades: usize,
    pub train_result_hash: String,
    pub eligible: bool,
    /// One-based among eligible variants; `None` means no training selection.
    pub rank: Option<usize>,
}

/// This value is calculated and frozen *before* any holdout replay. Every
/// candidate sees precisely the same train start, split, source and economics.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GraphGridTrainSelection {
    pub common_train_start: usize,
    pub split_index: usize,
    pub train_dataset_hash: String,
    /// Eligible candidates first (Sharpe descending, turnover ascending,
    /// variant ID ascending), then ineligible candidates by ID ascending.
    pub ranked: Vec<GraphGridTrainCandidate>,
    pub selected_variant_id: Option<String>,
    pub no_selection_reason: Option<String>,
}

pub struct GraphGridResult {
    pub declared_cells: u64,
    /// Each entry has the same immutable source, execution assumptions and
    /// 70/30 split; train warmup remains explicitly variant-dependent.
    pub candidates: Vec<GraphGridCandidateResult>,
    pub selection: GraphGridTrainSelection,
}

/// A descriptive comparison of a variant's *common selection-train* score
/// with its separately published holdout ledger. This is a transformation of
/// recorded, SHA-bound summaries, not a new backtest or statistical test.
/// The caller owns verification of the immutable inputs and their lineage.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct GraphGridOosComparison {
    pub schema: &'static str,
    pub evidence_scope: &'static str,
    pub basis: &'static str,
    pub common_train_scored_bars: usize,
    pub holdout_scored_bars: usize,
    pub train_sharpe: f64,
    pub holdout_sharpe: f64,
    pub sharpe_delta_holdout_minus_train: f64,
    pub train_trades_per_1000_bars: f64,
    pub holdout_trades_per_1000_bars: f64,
    pub train_turnover_per_bar: f64,
    pub holdout_turnover_per_bar: f64,
    pub holdout_max_drawdown: f64,
    pub train_rank: Option<usize>,
    pub train_eligible: bool,
    pub selection_uses_holdout: bool,
    pub semantic_reexecution_verified: bool,
    pub statistical_significance_verified: bool,
    pub historical_publication_verified: bool,
    pub trading_authority: bool,
}

/// Pure, versioned arithmetic over independently verified evidence. Holdout
/// metrics may be compared descriptively, but never participate in selecting
/// or ranking a strategy. The train score comes from the common selection
/// window, NOT the variant-specific warmup interval of the OOS train ledger.
pub fn describe_graph_grid_oos(
    train: &GraphGridTrainCandidate,
    holdout: &strategy_registry::Summary,
    common_train_scored_bars: usize,
    holdout_scored_bars: usize,
) -> Result<GraphGridOosComparison, String> {
    const INVALID: &str = "graph_grid.oos_comparison:INVALID_METRICS";
    if !(2..=1_000_000).contains(&common_train_scored_bars)
        || !(2..=1_000_000).contains(&holdout_scored_bars)
    {
        return Err("graph_grid.oos_comparison:INVALID_HORIZON".into());
    }
    let expected_eligible =
        common_train_scored_bars >= MIN_GRAPH_GRID_SELECTION_TRAIN_BARS && train.trades > 0;
    // The replay has a fixed initial NAV but no funding constraint. High
    // counterfactual costs can make NAV negative and drawdown exceed 100%.
    if train.eligible != expected_eligible
        || train.rank.is_some() != train.eligible
        || train
            .rank
            .is_some_and(|rank| rank == 0 || rank > MAX_GRAPH_GRID_VARIANTS)
        || !train.sharpe.is_finite()
        || !holdout.sharpe.is_finite()
        || !train.turnover.is_finite()
        || train.turnover < 0.0
        || !holdout.turnover.is_finite()
        || holdout.turnover < 0.0
        || !holdout.max_drawdown.is_finite()
        || holdout.max_drawdown < 0.0
    {
        return Err(INVALID.into());
    }
    let train_trade_units = train
        .trades
        .checked_mul(1_000)
        .ok_or("graph_grid.oos_comparison:RATE_OVERFLOW")?;
    let holdout_trade_units = holdout
        .trades
        .checked_mul(1_000)
        .ok_or("graph_grid.oos_comparison:RATE_OVERFLOW")?;
    let sharpe_delta = holdout.sharpe - train.sharpe;
    let train_turnover_per_bar = train.turnover / common_train_scored_bars as f64;
    let holdout_turnover_per_bar = holdout.turnover / holdout_scored_bars as f64;
    if !sharpe_delta.is_finite()
        || !train_turnover_per_bar.is_finite()
        || !holdout_turnover_per_bar.is_finite()
    {
        return Err("graph_grid.oos_comparison:RATE_OVERFLOW".into());
    }
    Ok(GraphGridOosComparison {
        schema: "okx.research.graph-grid-oos-comparison/v1",
        evidence_scope: "sha_bound_recorded_summary",
        basis: "common_selection_train_vs_holdout",
        common_train_scored_bars,
        holdout_scored_bars,
        train_sharpe: train.sharpe,
        holdout_sharpe: holdout.sharpe,
        sharpe_delta_holdout_minus_train: sharpe_delta,
        train_trades_per_1000_bars: train_trade_units as f64 / common_train_scored_bars as f64,
        holdout_trades_per_1000_bars: holdout_trade_units as f64 / holdout_scored_bars as f64,
        train_turnover_per_bar,
        holdout_turnover_per_bar,
        holdout_max_drawdown: holdout.max_drawdown,
        train_rank: train.rank,
        train_eligible: train.eligible,
        selection_uses_holdout: false,
        semantic_reexecution_verified: false,
        statistical_significance_verified: false,
        historical_publication_verified: false,
        trading_authority: false,
    })
}

/// Pure, bounded selection over *only* the training slice. The caller cannot
/// inject a holdout summary, and perturbing bars at/after the split cannot
/// change this result. Only the existing checked causal graph replay is used.
pub fn select_graph_grid_train(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridTrainSelection, String> {
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars) {
        return Err("graph_grid:DECLARED_BARS_MISMATCH".into());
    }
    let split = bars.len() * 7 / 10;
    let common_train_start = admission
        .candidates
        .iter()
        .map(|candidate| candidate.warmup_bars)
        .max()
        .ok_or("graph_grid:EMPTY_ADMISSION")?;
    if split < common_train_start.saturating_add(2) || bars.len() - split < 2 {
        return Err("graph_grid:INSUFFICIENT_COMMON_TRAIN_BARS".into());
    }
    let meaningful_window = split - common_train_start >= MIN_GRAPH_GRID_SELECTION_TRAIN_BARS;
    let mut candidates = Vec::with_capacity(admission.candidates.len());
    let mut train_dataset_hash: Option<String> = None;
    for candidate in admission.candidates() {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let replay = strategy_registry::replay_graph(
            &bars[..split],
            &GraphReplaySpec {
                graph: candidate.graph.clone(),
                execution: execution.clone(),
            },
            common_train_start,
            split,
            cancel,
        )?;
        if !replay.summary.sharpe.is_finite()
            || !replay.summary.turnover.is_finite()
            || replay.summary.turnover < 0.0
        {
            return Err("graph_grid:NONFINITE_TRAIN_SCORE".into());
        }
        if train_dataset_hash
            .as_ref()
            .is_some_and(|previous| previous != &replay.dataset_hash)
        {
            return Err("graph_grid:TRAIN_DATASET_HASH_MISMATCH".into());
        }
        train_dataset_hash = Some(replay.dataset_hash);
        candidates.push(GraphGridTrainCandidate {
            variant_id: candidate.variant_id.clone(),
            graph_hash: candidate.graph_hash.clone(),
            sharpe: replay.summary.sharpe,
            turnover: replay.summary.turnover,
            trades: replay.summary.trades,
            train_result_hash: replay.hash,
            eligible: meaningful_window && replay.summary.trades > 0,
            rank: None,
        });
    }
    candidates.sort_by(|left, right| {
        right
            .eligible
            .cmp(&left.eligible)
            .then_with(|| {
                if left.eligible {
                    right
                        .sharpe
                        .total_cmp(&left.sharpe)
                        .then_with(|| left.turnover.total_cmp(&right.turnover))
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| left.variant_id.cmp(&right.variant_id))
    });
    let mut next_rank = 0;
    for candidate in &mut candidates {
        if candidate.eligible {
            next_rank += 1;
            candidate.rank = Some(next_rank);
        }
    }
    let selected_variant_id = candidates
        .first()
        .filter(|candidate| candidate.eligible)
        .map(|candidate| candidate.variant_id.clone());
    let no_selection_reason = if !meaningful_window {
        Some("INSUFFICIENT_COMMON_TRAIN_BARS".into())
    } else if selected_variant_id.is_none() {
        Some("NO_ELIGIBLE_EXECUTED_TRADES".into())
    } else {
        None
    };
    Ok(GraphGridTrainSelection {
        common_train_start,
        split_index: split,
        train_dataset_hash: train_dataset_hash.ok_or("graph_grid:EMPTY_ADMISSION")?,
        ranked: candidates,
        selected_variant_id,
        no_selection_reason,
    })
}

/// Execute a previously admitted batch against one immutable pinned dataset.
/// No source fetch, catalog write or financial operation. Selection consumes
/// only train bars and is frozen before executing the OOS reports.
pub fn run_graph_grid(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridResult, String> {
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars) {
        return Err("graph_grid:DECLARED_BARS_MISMATCH".into());
    }
    let selection = select_graph_grid_train(bars, execution, admission, cancel)?;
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
        selection,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy_registry::{Costs, Mechanics};
    use okx_analysis::query_plan::GRAPH_SIGNAL_VERSION;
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

    fn comparison_train() -> GraphGridTrainCandidate {
        GraphGridTrainCandidate {
            variant_id: "ema_20".into(),
            graph_hash: "sha256:recorded_graph".into(),
            sharpe: 2.5,
            turnover: 160.0,
            trades: 8,
            train_result_hash: "sha256:recorded_train".into(),
            eligible: true,
            rank: Some(1),
        }
    }

    fn comparison_holdout() -> strategy_registry::Summary {
        serde_json::from_value(json!({
            "pnl": 125.0,
            "pnl_exact": "125",
            "fees_exact": "5",
            "funding_exact": "0",
            "max_drawdown": 0.2,
            "sharpe": 1.2,
            "trades": 4,
            "turnover": 240.0,
            "fees": 5.0,
            "funding": 0.0,
            "benchmark": 0.1,
            "assumptions": []
        }))
        .unwrap()
    }

    #[test]
    fn oos_comparison_is_pure_descriptive_common_train_arithmetic() {
        let train = comparison_train();
        let holdout = comparison_holdout();
        let compared = describe_graph_grid_oos(&train, &holdout, 80, 40).unwrap();
        assert_eq!(compared.schema, "okx.research.graph-grid-oos-comparison/v1");
        assert_eq!(compared.evidence_scope, "sha_bound_recorded_summary");
        assert_eq!(compared.basis, "common_selection_train_vs_holdout");
        assert_eq!(compared.common_train_scored_bars, 80);
        assert_eq!(compared.holdout_scored_bars, 40);
        assert_eq!(compared.train_sharpe, 2.5);
        assert_eq!(compared.holdout_sharpe, 1.2);
        assert!((compared.sharpe_delta_holdout_minus_train + 1.3).abs() < 1e-12);
        assert_eq!(compared.train_trades_per_1000_bars, 100.0);
        assert_eq!(compared.holdout_trades_per_1000_bars, 100.0);
        assert_eq!(compared.train_turnover_per_bar, 2.0);
        assert_eq!(compared.holdout_turnover_per_bar, 6.0);
        assert_eq!(compared.holdout_max_drawdown, 0.2);
        assert_eq!(compared.train_rank, Some(1));
        assert!(compared.train_eligible);
        assert!(!compared.selection_uses_holdout);
        assert!(!compared.semantic_reexecution_verified);
        assert!(!compared.statistical_significance_verified);
        assert!(!compared.historical_publication_verified);
        assert!(!compared.trading_authority);

        // Holdout is descriptive only: even a dramatic revision cannot
        // silently alter the already-frozen training rank or eligibility.
        let mut worse = holdout;
        worse.sharpe = -20.0;
        let updated = describe_graph_grid_oos(&train, &worse, 80, 40).unwrap();
        assert_eq!(updated.train_sharpe, compared.train_sharpe);
        assert_eq!(updated.train_rank, compared.train_rank);
        assert_eq!(updated.train_eligible, compared.train_eligible);
        assert_eq!(updated.holdout_sharpe, -20.0);
    }

    #[test]
    fn oos_comparison_accepts_unselected_and_rejects_invalid_horizons_or_scores() {
        let mut train = comparison_train();
        let mut holdout = comparison_holdout();
        train.trades = 0;
        train.eligible = false;
        train.rank = None;
        let compared = describe_graph_grid_oos(&train, &holdout, 19, 20).unwrap();
        assert_eq!(compared.train_trades_per_1000_bars, 0.0);
        assert!(!compared.train_eligible);
        assert_eq!(compared.train_rank, None);
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 0, 20).unwrap_err(),
            "graph_grid.oos_comparison:INVALID_HORIZON"
        );
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 19, 1).unwrap_err(),
            "graph_grid.oos_comparison:INVALID_HORIZON"
        );
        train.sharpe = f64::NAN;
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 19, 20).unwrap_err(),
            "graph_grid.oos_comparison:INVALID_METRICS"
        );
        train.sharpe = 2.5;
        train.eligible = true; // No recorded trades, hence no eligible rank.
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 19, 20).unwrap_err(),
            "graph_grid.oos_comparison:INVALID_METRICS"
        );
        train.eligible = false;
        holdout.max_drawdown = 1.1;
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 19, 20)
                .unwrap()
                .holdout_max_drawdown,
            1.1
        );
        holdout.max_drawdown = -0.1;
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 19, 20).unwrap_err(),
            "graph_grid.oos_comparison:INVALID_METRICS"
        );
    }

    #[test]
    fn oos_comparison_rejects_rate_and_delta_overflow() {
        let mut train = comparison_train();
        let mut holdout = comparison_holdout();
        holdout.trades = usize::MAX;
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 80, 40).unwrap_err(),
            "graph_grid.oos_comparison:RATE_OVERFLOW"
        );
        holdout.trades = 4;
        train.sharpe = -f64::MAX;
        holdout.sharpe = f64::MAX;
        assert_eq!(
            describe_graph_grid_oos(&train, &holdout, 80, 40).unwrap_err(),
            "graph_grid.oos_comparison:RATE_OVERFLOW"
        );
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
        assert_eq!(result.selection.common_train_start, 2);
        assert_eq!(result.selection.split_index, 84);
        assert!(result.selection.no_selection_reason.is_none());
        assert_eq!(result.selection.ranked.len(), 100);
        assert_eq!(result.selection.ranked[0].rank, Some(1));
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
        assert_eq!(
            serde_json::to_value(&result.selection).unwrap(),
            serde_json::to_value(&second.selection).unwrap(),
            "a changed OOS suffix must not influence the train-only ranking"
        );
        for (left, right) in result.candidates.iter().zip(second.candidates.iter()) {
            assert_eq!(left.oos.train.hash, right.oos.train.hash);
            assert_eq!(left.oos.train.dataset_hash, right.oos.train.dataset_hash);
        }
    }

    fn rolling_template() -> GraphSignalSpec {
        serde_json::from_value(json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph": {
                "version":"okx.market.composition/v1",
                "steps":[
                    {"id":"smooth","op":"rolling_mean","input":"close","period":3},
                    {"id":"buy","op":"greater_than","input":"smooth","threshold":50.0}
                ],
                "result_steps":["buy"]
            },
            "signal_step":"buy","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }

    fn rolling_variant(id: &str, period: u16) -> GraphVariant {
        serde_json::from_value(json!({
            "id":id,
            "overrides":[{"step_id":"smooth","parameter":{"kind":"period","value":period}}]
        }))
        .unwrap()
    }

    #[test]
    fn different_warmups_share_one_train_horizon_and_tie_break_ignores_request_order() {
        let fast = rolling_variant("zzz_fast", 3);
        let slow = rolling_variant("aaa_slow", 9);
        let admission =
            preflight_graph_grid(&rolling_template(), &[fast.clone(), slow.clone()], 120).unwrap();
        let selected =
            select_graph_grid_train(&bars(), &execution(), &admission, &|| false).unwrap();
        assert_eq!(selected.common_train_start, 9);
        assert_eq!(selected.split_index, 84);
        assert_eq!(
            selected
                .ranked
                .iter()
                .map(|row| row.rank)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(2)]
        );
        assert_eq!(selected.selected_variant_id.as_deref(), Some("aaa_slow"));
        assert_eq!(selected.ranked[0].variant_id, "aaa_slow");
        assert_eq!(selected.ranked[1].variant_id, "zzz_fast");

        let reverse = preflight_graph_grid(&rolling_template(), &[slow, fast], 120).unwrap();
        let reordered =
            select_graph_grid_train(&bars(), &execution(), &reverse, &|| false).unwrap();
        assert_eq!(
            serde_json::to_value(selected).unwrap(),
            serde_json::to_value(reordered).unwrap(),
            "the selection proof is not sensitive to caller order"
        );
    }

    #[test]
    fn no_trades_and_short_common_train_never_manufacture_a_winner() {
        let no_trade =
            preflight_graph_grid(&template(), &[variant(1, 1.0), variant(2, 2.0)], 120).unwrap();
        let no_trade_result =
            select_graph_grid_train(&bars(), &execution(), &no_trade, &|| false).unwrap();
        assert_eq!(no_trade_result.selected_variant_id, None);
        assert_eq!(
            no_trade_result.no_selection_reason.as_deref(),
            Some("NO_ELIGIBLE_EXECUTED_TRADES")
        );
        assert!(
            no_trade_result
                .ranked
                .iter()
                .all(|candidate| !candidate.eligible && candidate.rank.is_none())
        );

        let short = preflight_graph_grid(
            &rolling_template(),
            &[rolling_variant("small", 3), rolling_variant("long", 65)],
            120,
        )
        .unwrap();
        let short_result =
            select_graph_grid_train(&bars(), &execution(), &short, &|| false).unwrap();
        assert_eq!(short_result.common_train_start, 65);
        assert_eq!(
            short_result.split_index - short_result.common_train_start,
            19
        );
        assert!(
            short_result
                .ranked
                .iter()
                .all(|candidate| !candidate.eligible)
        );
        assert_eq!(short_result.selected_variant_id, None);
        assert_eq!(
            short_result.no_selection_reason.as_deref(),
            Some("INSUFFICIENT_COMMON_TRAIN_BARS")
        );
    }

    #[test]
    fn aggregate_budget_and_duplicates_fail_before_source_read() {
        let template = template();
        let variants: Vec<_> = (0..100)
            .map(|index| variant(index, index as f64 * 0.0001))
            .collect();
        let err = preflight_graph_grid(&template, &variants, 40_001).unwrap_err();
        assert_eq!(err, "graph_grid:AGGREGATE_WORK_BUDGET_EXCEEDED");
        let err =
            preflight_graph_grid(&template, &[variant(0, 0.1), variant(0, 0.2)], 120).unwrap_err();
        assert_eq!(err, "graph_grid.variants[1].id:DUPLICATE");
        let err =
            preflight_graph_grid(&template, &[variant(0, 0.1), variant(1, 0.1)], 120).unwrap_err();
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

    fn quantile_template(period: u16) -> GraphSignalSpec {
        serde_json::from_value(json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph":{
                "version":"okx.market.composition/v1",
                "steps":[
                    {"id":"quantile","op":"rolling_quantile","input":"close",
                     "period":period,"quantile_bps":5000},
                    {"id":"buy","op":"greater_than_series","input":"close","other":"quantile"}
                ],
                "result_steps":["buy"]
            },
            "signal_step":"buy","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }

    fn quantile_variant(id: usize, quantile_bps: u16) -> GraphVariant {
        serde_json::from_value(json!({
            "id":format!("quantile_{id}"),
            "overrides":[{"step_id":"quantile",
                "parameter":{"kind":"quantile_bps","value":quantile_bps}}]
        }))
        .unwrap()
    }

    #[test]
    fn quantile_grid_has_immutable_train_selection_and_causal_holdout() {
        let admission = preflight_graph_grid(
            &quantile_template(5),
            &[quantile_variant(0, 2500), quantile_variant(1, 7500)],
            120,
        )
        .unwrap();
        assert_eq!(admission.declared_cells(), 480);
        assert!(admission.declared_work_units() > admission.declared_cells());
        let original = bars();
        let selected = select_graph_grid_train(&original, &execution(), &admission, &|| false)
            .unwrap();
        let mut mutated = original;
        for bar in &mut mutated[84..] {
            bar.open *= 0.91;
            bar.close *= 0.91;
            bar.high *= 0.91;
            bar.low *= 0.91;
        }
        let selected_after_holdout_change =
            select_graph_grid_train(&mutated, &execution(), &admission, &|| false).unwrap();
        assert_eq!(
            serde_json::to_value(selected).unwrap(),
            serde_json::to_value(selected_after_holdout_change).unwrap(),
            "a changed holdout cannot revise quantile train selection"
        );
        assert_eq!(
            run_graph_grid(&mutated, &execution(), &admission, &|| false)
                .unwrap()
                .candidates
                .len(),
            2
        );
    }

    #[test]
    fn quantile_grid_enforces_aggregate_cpu_work_beyond_cell_count() {
        // Seven variants each do a thousand-slot quantile update per bar.
        // 140k declared graph cells fit the historical materialization budget,
        // but >64m value comparisons/shifts must fail before candle IO.
        let variants = (0..7)
            .map(|index| quantile_variant(index, 1000 + index as u16 * 1000))
            .collect::<Vec<_>>();
        let failure = preflight_graph_grid(&quantile_template(1000), &variants, 10_000)
            .unwrap_err();
        assert_eq!(failure, "graph_grid:AGGREGATE_CPU_WORK_BUDGET_EXCEEDED");
    }
}
