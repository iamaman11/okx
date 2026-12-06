//! Bounded Research-only batch of independently compiled causal hypotheses.
//!
//! The batch freezes a deterministic, comparable *train-only* selection before
//! evaluating any holdout. All declared variants still retain their independent
//! OOS reports; their holdout results never enter the selection calculation.
//! Sources are loaded and pinned by Research Service before this pure engine
//! receives the bars. Each candidate reuses the normal next-open replay.
use crate::{
    canonical_sha256,
    graph_signal::{GraphSignalSpec, preflight_graph_sources_typed},
    strategy_registry::{self, Bar, GraphOosResult, GraphReplaySpec, Mechanics, ReplayExecution},
};
use okx_analysis::query_plan::{
    CheckedComposition, CompositionAdmissionError, GraphVariant, MAX_GRAPH_GRID_VARIANTS,
};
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
    preflight_graph_grid_typed(template, variants, declared_bars).map_err(Into::into)
}

pub fn preflight_graph_grid_typed(
    template: &GraphSignalSpec,
    variants: &[GraphVariant],
    declared_bars: u64,
) -> Result<GraphGridAdmission, CompositionAdmissionError> {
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
            return Err(format!("graph_grid.variants[{index}].id:DUPLICATE").into());
        }
        let graph = variant
            .instantiate(template)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        let (warmup_bars, _) = preflight_graph_sources_typed(&graph, declared_bars)
            .map_err(|error| error.at_variant(index))?;
        strategy_registry::graph_oos_policy(declared_bars as usize, warmup_bars)
            .map_err(|reason| format!("graph_grid.variants[{index}]:{reason}"))?;
        // The same graph can occur only once per batch, so a result identity
        // cannot misleadingly represent two independently tested hypotheses.
        let graph_hash = canonical_sha256(&graph)
            .map_err(|_| "graph_grid:GRAPH_FINGERPRINT_FAILED".to_string())?;
        if !graph_hashes.insert(graph_hash.clone()) {
            return Err(format!("graph_grid.variants[{index}]:DUPLICATE_GRAPH").into());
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
        let checked = CheckedComposition::compile_typed(graph.graph.clone(), declared_bars)
            .map_err(|failure| CompositionAdmissionError::from(failure).at_variant(index))?;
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
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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

/// One explicitly requested counterfactual increase in the costs actually
/// charged by the shared next-open graph replay. Maker fees are deliberately
/// absent: graph fills currently execute at taker rates only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridCostScenario {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
}

/// A descriptive *train-only* cost counterfactual. `scenario_top_ranked` is
/// not a replacement for the frozen GraphGrid selection and never authorizes
/// any trade. Each scored candidate is the ordinary native causal replay.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridCostStressScenarioResult {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub effective_taker_fee_bps: f64,
    pub effective_slippage_bps: f64,
    pub scenario_top_ranked_variant_id: Option<String>,
    pub baseline_selected_rank: Option<usize>,
    pub same_top_variant_as_baseline: Option<bool>,
    pub no_selection_reason: Option<String>,
    pub ranked: Vec<GraphGridTrainCandidate>,
    pub scenario_hash: String,
}

/// Compact, versioned evidence over an unchanged baseline train selection.
/// The containing Research artifact must independently bind its own pinned
/// dataset, original GraphGrid root and frozen selection artifact identities.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridCostStressResult {
    pub schema: String,
    pub evidence_scope: String,
    pub replay_code_version: String,
    pub common_train_start: usize,
    pub split_index: usize,
    pub train_dataset_hash: String,
    pub baseline_selection_hash: String,
    pub baseline_selected_variant_id: Option<String>,
    pub scenarios: Vec<GraphGridCostStressScenarioResult>,
    pub result_hash: String,
    pub no_holdout_inputs_used: bool,
    pub selection_uses_holdout: bool,
    pub semantic_reexecution_verified: bool,
    pub statistical_significance_verified: bool,
    pub historical_publication_verified: bool,
    pub trading_authority: bool,
}

/// A bounded replay of *one* already-frozen train winner on the original
/// holdout. These are cost counterfactuals, never a new cross-variant OOS
/// ranking. The original winner's saved holdout hash is independently
/// reexecuted and checked before any adverse OOS scenario is described.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosCostStressScenarioResult {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub effective_taker_fee_bps: f64,
    pub effective_slippage_bps: f64,
    pub holdout_result_hash: String,
    pub holdout_dataset_hash: String,
    pub holdout_summary: strategy_registry::Summary,
    pub pnl_delta_from_baseline: f64,
    pub sharpe_delta_from_baseline: f64,
    pub max_drawdown_delta_from_baseline: f64,
    pub trades_delta_from_baseline: i64,
    pub scenario_hash: String,
}

/// Native SHA-bound evidence for sensitivity of the *selected* variant's OOS
/// ledger to the same adverse costs that have already been applied on train.
/// The containing Research artifact binds the prior completed cost-stress
/// result, original Grid v2 and source dataset; none can be overwritten.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosCostStressResult {
    pub schema: String,
    pub evidence_scope: String,
    pub replay_code_version: String,
    pub split_index: usize,
    pub baseline_selection_hash: String,
    pub frozen_selected_variant_id: String,
    pub frozen_selected_graph_hash: String,
    pub baseline_holdout_result_hash: String,
    pub baseline_holdout_dataset_hash: String,
    pub baseline_holdout_summary: strategy_registry::Summary,
    pub scenarios: Vec<GraphGridOosCostStressScenarioResult>,
    pub result_hash: String,
    pub original_grid_selection_unchanged: bool,
    pub oos_ranking_performed: bool,
    pub selection_uses_holdout: bool,
    pub selected_original_oos_semantic_reexecution_verified: bool,
    pub full_original_grid_oos_semantic_reexecution_verified: bool,
    pub semantic_reexecution_verified: bool,
    pub statistical_significance_verified: bool,
    pub historical_publication_verified: bool,
    pub trading_authority: bool,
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

/// The ONE ranking rule shared by baseline selection and diagnostic cost
/// scenarios. Ineligible candidates cannot win, even when their synthetic
/// zero-trade Sharpe happens to exceed a genuinely executed train score.
fn rank_graph_grid_train(candidates: &mut [GraphGridTrainCandidate]) {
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
    for candidate in candidates {
        if candidate.eligible {
            next_rank += 1;
            candidate.rank = Some(next_rank);
        } else {
            candidate.rank = None;
        }
    }
}

fn replay_graph_grid_common_train(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    common_train_start: usize,
    split: usize,
    cancel: &impl Fn() -> bool,
    observe: &impl Fn(u64),
) -> Result<(String, Vec<GraphGridTrainCandidate>), String> {
    if split > bars.len() || split < common_train_start.saturating_add(2) {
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
        observe(candidates.len() as u64);
    }
    rank_graph_grid_train(&mut candidates);
    Ok((
        train_dataset_hash.ok_or("graph_grid:EMPTY_ADMISSION")?,
        candidates,
    ))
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
    select_graph_grid_train_observed(bars, execution, admission, cancel, &|_| {})
}

fn select_graph_grid_train_observed(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    cancel: &impl Fn() -> bool,
    observe: &impl Fn(u64),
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
    let (train_dataset_hash, candidates) = replay_graph_grid_common_train(
        bars,
        execution,
        admission,
        common_train_start,
        split,
        cancel,
        observe,
    )?;
    let meaningful_window = split - common_train_start >= MIN_GRAPH_GRID_SELECTION_TRAIN_BARS;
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
        train_dataset_hash,
        ranked: candidates,
        selected_variant_id,
        no_selection_reason,
    })
}

/// Admission for a *separate* cost-stress Research job, before reading any
/// source pages. Native baseline verification plus each diagnostic scenario
/// independently replay the same candidates. No one can bypass this gate by
/// directly calling the pure kernel after preflight.
pub fn preflight_graph_grid_cost_stress(
    admission: &GraphGridAdmission,
    scenario_count: usize,
) -> Result<(), String> {
    if !(1..=4).contains(&scenario_count) {
        return Err("graph_grid.cost_stress:INVALID_SCENARIO_COUNT".into());
    }
    let factor = u64::try_from(scenario_count)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or("graph_grid.cost_stress:WORK_OVERFLOW")?;
    let cells = admission
        .declared_cells
        .checked_mul(factor)
        .ok_or("graph_grid.cost_stress:WORK_OVERFLOW")?;
    if cells > MAX_GRAPH_GRID_DECLARED_CELLS {
        return Err("graph_grid.cost_stress:CELLS_BUDGET_EXCEEDED".into());
    }
    let work = admission
        .declared_work_units
        .checked_mul(factor)
        .ok_or("graph_grid.cost_stress:WORK_OVERFLOW")?;
    if work > MAX_GRAPH_GRID_DECLARED_WORK_UNITS {
        return Err("graph_grid.cost_stress:CPU_WORK_BUDGET_EXCEEDED".into());
    }
    let rows = admission
        .declared_bars
        .checked_mul(admission.candidates.len() as u64)
        .and_then(|n| n.checked_mul(factor))
        .ok_or("graph_grid.cost_stress:ROWS_OVERFLOW")?;
    if rows > MAX_GRAPH_GRID_RESULT_BAR_VARIANTS {
        return Err("graph_grid.cost_stress:RESULT_ROWS_BUDGET_EXCEEDED".into());
    }
    Ok(())
}

fn valid_cost_stress_scenarios(
    scenarios: &[GraphGridCostScenario],
    scope: &str,
) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    let mut unique_costs = BTreeSet::new();
    for scenario in scenarios {
        if !(1..=32).contains(&scenario.id.len())
            || !scenario
                .id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            || scenario.taker_fee_delta_bps > 1000
            || scenario.slippage_delta_bps > 1000
            || (scenario.taker_fee_delta_bps == 0 && scenario.slippage_delta_bps == 0)
            || !ids.insert(scenario.id.as_str())
            || !unique_costs.insert((scenario.taker_fee_delta_bps, scenario.slippage_delta_bps))
        {
            return Err(format!("{scope}:INVALID_SCENARIO"));
        }
    }
    Ok(())
}

fn valid_cost_stress_execution(
    baseline_execution: &ReplayExecution,
    scenarios: &[GraphGridCostScenario],
    scope: &str,
) -> Result<(), String> {
    if !matches!(&baseline_execution.mechanics, Mechanics::Spot)
        || baseline_execution.historical_observed
        || baseline_execution.historical_rules
        || baseline_execution.historical_fees
        || baseline_execution.costs.observed_funding
        || baseline_execution.stop_fraction.is_some()
        || baseline_execution.take_profit_fraction.is_some()
        || [
            baseline_execution.costs.maker_fee_bps,
            baseline_execution.costs.taker_fee_bps,
            baseline_execution.costs.slippage_bps,
        ]
        .iter()
        .any(|cost| !cost.is_finite() || !(0.0..=10_000.0).contains(cost))
        || scenarios.iter().any(|scenario| {
            baseline_execution.costs.taker_fee_bps + f64::from(scenario.taker_fee_delta_bps)
                > 10_000.0
                || baseline_execution.costs.slippage_bps + f64::from(scenario.slippage_delta_bps)
                    > 10_000.0
        })
    {
        return Err(format!("{scope}:INVALID_EXECUTION_COSTS"));
    }
    Ok(())
}

/// Reevaluate a bounded matrix of explicit higher execution costs on the
/// *same, common train prefix* as the immutable original GraphGrid selection.
/// First independently reexecute that baseline with the original economics;
/// a SHA-valid but semantically inconsistent frozen score is rejected. Neither
/// baseline nor scenario replay reads a holdout candle, and the baseline
/// selected variant is never replaced by a hypothetical scenario winner.
pub fn run_graph_grid_cost_stress(
    bars: &[Bar],
    baseline_execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    frozen_baseline: &GraphGridTrainSelection,
    scenarios: &[GraphGridCostScenario],
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridCostStressResult, String> {
    preflight_graph_grid_cost_stress(admission, scenarios.len())?;
    valid_cost_stress_scenarios(scenarios, "graph_grid.cost_stress")?;
    valid_cost_stress_execution(baseline_execution, scenarios, "graph_grid.cost_stress")?;
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars) {
        return Err("graph_grid:DECLARED_BARS_MISMATCH".into());
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let baseline = select_graph_grid_train(bars, baseline_execution, admission, cancel)?;
    let baseline_selection_hash =
        canonical_sha256(&baseline).map_err(|_| "graph_grid.cost_stress:HASH_FAILED")?;
    if baseline_selection_hash
        != canonical_sha256(frozen_baseline).map_err(|_| "graph_grid.cost_stress:HASH_FAILED")?
    {
        return Err("graph_grid.cost_stress:BASELINE_SELECTION_MISMATCH".into());
    }
    let mut results = Vec::with_capacity(scenarios.len());
    for scenario in scenarios {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let mut execution = baseline_execution.clone();
        execution.costs.taker_fee_bps += f64::from(scenario.taker_fee_delta_bps);
        execution.costs.slippage_bps += f64::from(scenario.slippage_delta_bps);
        let (train_dataset_hash, ranked) = replay_graph_grid_common_train(
            bars,
            &execution,
            admission,
            baseline.common_train_start,
            baseline.split_index,
            cancel,
            &|_| {},
        )?;
        if train_dataset_hash != baseline.train_dataset_hash {
            return Err("graph_grid.cost_stress:TRAIN_DATASET_HASH_MISMATCH".into());
        }
        let top = ranked
            .first()
            .filter(|candidate| candidate.eligible)
            .map(|candidate| candidate.variant_id.clone());
        let baseline_selected_rank = baseline.selected_variant_id.as_ref().and_then(|selected| {
            ranked
                .iter()
                .find(|candidate| &candidate.variant_id == selected)
                .and_then(|candidate| candidate.rank)
        });
        let same_top_variant_as_baseline = baseline
            .selected_variant_id
            .as_ref()
            .map(|selected| top.as_ref() == Some(selected));
        let no_selection_reason = if baseline.split_index - baseline.common_train_start
            < MIN_GRAPH_GRID_SELECTION_TRAIN_BARS
        {
            Some("INSUFFICIENT_COMMON_TRAIN_BARS".into())
        } else if top.is_none() {
            Some("NO_ELIGIBLE_EXECUTED_TRADES".into())
        } else {
            None
        };
        let scenario_hash = canonical_sha256(&(
            "okx.research.graph-grid-cost-stress-scenario/v1",
            strategy_registry::CAUSAL_REPLAY_VERSION,
            &baseline_selection_hash,
            &scenario.id,
            scenario.taker_fee_delta_bps,
            scenario.slippage_delta_bps,
            execution.costs.taker_fee_bps,
            execution.costs.slippage_bps,
            &train_dataset_hash,
            &top,
            baseline_selected_rank,
            same_top_variant_as_baseline,
            &no_selection_reason,
            &ranked,
        ))
        .map_err(|_| "graph_grid.cost_stress:HASH_FAILED")?;
        results.push(GraphGridCostStressScenarioResult {
            id: scenario.id.clone(),
            taker_fee_delta_bps: scenario.taker_fee_delta_bps,
            slippage_delta_bps: scenario.slippage_delta_bps,
            effective_taker_fee_bps: execution.costs.taker_fee_bps,
            effective_slippage_bps: execution.costs.slippage_bps,
            scenario_top_ranked_variant_id: top,
            baseline_selected_rank,
            same_top_variant_as_baseline,
            no_selection_reason,
            ranked,
            scenario_hash,
        });
    }
    let result_hash = canonical_sha256(&(
        "okx.research.graph-grid-cost-stress/v1",
        strategy_registry::CAUSAL_REPLAY_VERSION,
        &baseline_selection_hash,
        baseline.common_train_start,
        baseline.split_index,
        &baseline.train_dataset_hash,
        &baseline.selected_variant_id,
        &results,
    ))
    .map_err(|_| "graph_grid.cost_stress:HASH_FAILED")?;
    Ok(GraphGridCostStressResult {
        schema: "okx.research.graph-grid-cost-stress/v1".into(),
        evidence_scope: "native_common_train_replay".into(),
        replay_code_version: strategy_registry::CAUSAL_REPLAY_VERSION.into(),
        common_train_start: baseline.common_train_start,
        split_index: baseline.split_index,
        train_dataset_hash: baseline.train_dataset_hash,
        baseline_selection_hash,
        baseline_selected_variant_id: baseline.selected_variant_id,
        scenarios: results,
        result_hash,
        no_holdout_inputs_used: true,
        selection_uses_holdout: false,
        semantic_reexecution_verified: false,
        statistical_significance_verified: false,
        historical_publication_verified: false,
        trading_authority: false,
    })
}

fn frozen_graph_grid_winner<'a>(
    admission: &'a GraphGridAdmission,
    frozen: &GraphGridTrainSelection,
) -> Result<&'a GraphGridCandidate, String> {
    let selected_id = frozen
        .selected_variant_id
        .as_deref()
        .ok_or("graph_grid.oos_cost_stress:NO_SELECTED_VARIANT")?;
    let candidate = admission
        .candidates()
        .iter()
        .find(|candidate| candidate.variant_id == selected_id)
        .ok_or("graph_grid.oos_cost_stress:SELECTED_VARIANT_MISMATCH")?;
    if frozen.ranked.first().is_none_or(|ranked| {
        ranked.variant_id != selected_id
            || ranked.graph_hash != candidate.graph_hash
            || !ranked.eligible
            || ranked.rank != Some(1)
    }) {
        return Err("graph_grid.oos_cost_stress:SELECTED_VARIANT_MISMATCH".into());
    }
    Ok(candidate)
}

/// Reserve the original all-variant train-selection verification plus the
/// baseline and each counterfactual *selected graph* OOS replay. The causal
/// graph evaluator sees the entire pinned bar sequence for warmup, so budget
/// estimates conservatively charge the full declared bar count per replay.
/// Neither this admission nor the runner creates an OOS variant ranking.
pub fn preflight_graph_grid_oos_cost_stress(
    admission: &GraphGridAdmission,
    frozen: &GraphGridTrainSelection,
    scenario_count: usize,
) -> Result<(), String> {
    const SCOPE: &str = "graph_grid.oos_cost_stress";
    if !(1..=4).contains(&scenario_count) {
        return Err(format!("{SCOPE}:INVALID_SCENARIO_COUNT"));
    }
    let winner = frozen_graph_grid_winner(admission, frozen)?;
    let count =
        usize::try_from(admission.declared_bars).map_err(|_| format!("{SCOPE}:WORK_OVERFLOW"))?;
    let expected_split = count
        .checked_mul(7)
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?
        / 10;
    if frozen.split_index != expected_split
        || frozen.common_train_start >= frozen.split_index
        || winner.warmup_bars > frozen.common_train_start
    {
        return Err(format!("{SCOPE}:INVALID_FROZEN_TRAIN_HORIZON"));
    }
    let factor = u64::try_from(scenario_count)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?;
    let selected_composition =
        CheckedComposition::compile(winner.graph.graph.clone(), admission.declared_bars)
            .map_err(|reason| format!("{SCOPE}:{reason}"))?;
    let per_replay_work = selected_composition
        .estimated_work_units(admission.declared_bars)
        .map_err(|reason| format!("{SCOPE}:{reason}"))?;
    let aggregate_work = per_replay_work
        .checked_mul(factor)
        .and_then(|n| n.checked_add(admission.declared_work_units))
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?;
    if aggregate_work > MAX_GRAPH_GRID_DECLARED_WORK_UNITS {
        return Err(format!("{SCOPE}:CPU_WORK_BUDGET_EXCEEDED"));
    }
    let aggregate_cells = admission
        .declared_bars
        .checked_mul(winner.graph.graph.steps.len() as u64)
        .and_then(|n| n.checked_mul(factor))
        .and_then(|n| n.checked_add(admission.declared_cells))
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?;
    if aggregate_cells > MAX_GRAPH_GRID_DECLARED_CELLS {
        return Err(format!("{SCOPE}:CELLS_BUDGET_EXCEEDED"));
    }
    let result_rows = u64::try_from(admission.candidates.len())
        .ok()
        .and_then(|n| n.checked_add(factor))
        .and_then(|n| n.checked_mul(admission.declared_bars))
        .ok_or_else(|| format!("{SCOPE}:ROWS_OVERFLOW"))?;
    if result_rows > MAX_GRAPH_GRID_RESULT_BAR_VARIANTS {
        return Err(format!("{SCOPE}:RESULT_ROWS_BUDGET_EXCEEDED"));
    }
    Ok(())
}

/// Descriptive OOS sensitivity of the original common-train winner. First
/// repeat the *entire* original train selection and compare frozen semantic
/// SHA; then independently replay that winner's original OOS ledger against
/// the exact result hash bound into the immutable source Grid leaf. Only
/// after both baselines agree, replay higher-cost scenarios on the same OOS
/// window. No scenario changes the selected variant, and no OOS ranking or
/// model fitting is performed.
#[allow(clippy::too_many_arguments)]
pub fn run_graph_grid_oos_cost_stress(
    bars: &[Bar],
    baseline_execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    frozen: &GraphGridTrainSelection,
    recorded_baseline_oos_hash: &str,
    scenarios: &[GraphGridCostScenario],
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridOosCostStressResult, String> {
    const SCOPE: &str = "graph_grid.oos_cost_stress";
    preflight_graph_grid_oos_cost_stress(admission, frozen, scenarios.len())?;
    valid_cost_stress_scenarios(scenarios, SCOPE)?;
    valid_cost_stress_execution(baseline_execution, scenarios, SCOPE)?;
    if recorded_baseline_oos_hash.len() != 71
        || !recorded_baseline_oos_hash.starts_with("sha256:")
        || !recorded_baseline_oos_hash[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!("{SCOPE}:INVALID_BASELINE_OOS_HASH"));
    }
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars) {
        return Err("graph_grid:DECLARED_BARS_MISMATCH".into());
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let selection = select_graph_grid_train(bars, baseline_execution, admission, cancel)?;
    let selection_hash =
        canonical_sha256(&selection).map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
    if selection_hash != canonical_sha256(frozen).map_err(|_| format!("{SCOPE}:HASH_FAILED"))? {
        return Err(format!("{SCOPE}:BASELINE_SELECTION_MISMATCH"));
    }
    let winner = frozen_graph_grid_winner(admission, &selection)?;
    let graph = winner.graph.clone();
    let baseline = strategy_registry::replay_graph(
        bars,
        &GraphReplaySpec {
            graph: graph.clone(),
            execution: baseline_execution.clone(),
        },
        selection.split_index,
        bars.len(),
        cancel,
    )?;
    if baseline.hash != recorded_baseline_oos_hash {
        return Err(format!("{SCOPE}:BASELINE_OOS_MISMATCH"));
    }
    fn finite_summary(summary: &strategy_registry::Summary) -> bool {
        [
            summary.pnl,
            summary.sharpe,
            summary.max_drawdown,
            summary.turnover,
            summary.fees,
            summary.funding,
            summary.benchmark,
        ]
        .iter()
        .all(|number| number.is_finite())
            && summary.max_drawdown >= 0.0
            && summary.turnover >= 0.0
            && summary.fees >= 0.0
    }
    if !finite_summary(&baseline.summary) {
        return Err(format!("{SCOPE}:NONFINITE_OOS_SUMMARY"));
    }
    let mut outputs = Vec::with_capacity(scenarios.len());
    for scenario in scenarios {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let mut execution = baseline_execution.clone();
        execution.costs.taker_fee_bps += f64::from(scenario.taker_fee_delta_bps);
        execution.costs.slippage_bps += f64::from(scenario.slippage_delta_bps);
        let holdout = strategy_registry::replay_graph(
            bars,
            &GraphReplaySpec {
                graph: graph.clone(),
                execution: execution.clone(),
            },
            selection.split_index,
            bars.len(),
            cancel,
        )?;
        if holdout.dataset_hash != baseline.dataset_hash {
            return Err(format!("{SCOPE}:OOS_DATASET_HASH_MISMATCH"));
        }
        if !finite_summary(&holdout.summary) {
            return Err(format!("{SCOPE}:NONFINITE_OOS_SUMMARY"));
        }
        let pnl_delta = holdout.summary.pnl - baseline.summary.pnl;
        let sharpe_delta = holdout.summary.sharpe - baseline.summary.sharpe;
        let max_drawdown_delta = holdout.summary.max_drawdown - baseline.summary.max_drawdown;
        let trades_delta = i64::try_from(holdout.summary.trades)
            .ok()
            .zip(i64::try_from(baseline.summary.trades).ok())
            .and_then(|(test, original)| test.checked_sub(original))
            .ok_or_else(|| format!("{SCOPE}:TRADES_OVERFLOW"))?;
        if !pnl_delta.is_finite() || !sharpe_delta.is_finite() || !max_drawdown_delta.is_finite() {
            return Err(format!("{SCOPE}:NONFINITE_OOS_DELTA"));
        }
        let scenario_hash = canonical_sha256(&(
            "okx.research.graph-grid-oos-cost-stress-scenario/v1",
            strategy_registry::CAUSAL_REPLAY_VERSION,
            &selection_hash,
            &winner.variant_id,
            recorded_baseline_oos_hash,
            &scenario.id,
            scenario.taker_fee_delta_bps,
            scenario.slippage_delta_bps,
            execution.costs.taker_fee_bps,
            execution.costs.slippage_bps,
            (
                &holdout.dataset_hash,
                &holdout.hash,
                &holdout.summary,
                pnl_delta,
                sharpe_delta,
                max_drawdown_delta,
                trades_delta,
            ),
        ))
        .map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
        outputs.push(GraphGridOosCostStressScenarioResult {
            id: scenario.id.clone(),
            taker_fee_delta_bps: scenario.taker_fee_delta_bps,
            slippage_delta_bps: scenario.slippage_delta_bps,
            effective_taker_fee_bps: execution.costs.taker_fee_bps,
            effective_slippage_bps: execution.costs.slippage_bps,
            holdout_result_hash: holdout.hash,
            holdout_dataset_hash: holdout.dataset_hash,
            holdout_summary: holdout.summary,
            pnl_delta_from_baseline: pnl_delta,
            sharpe_delta_from_baseline: sharpe_delta,
            max_drawdown_delta_from_baseline: max_drawdown_delta,
            trades_delta_from_baseline: trades_delta,
            scenario_hash,
        });
    }
    let result_hash = canonical_sha256(&(
        "okx.research.graph-grid-oos-cost-stress/v1",
        strategy_registry::CAUSAL_REPLAY_VERSION,
        &selection_hash,
        &winner.variant_id,
        &winner.graph_hash,
        selection.split_index,
        recorded_baseline_oos_hash,
        &baseline.dataset_hash,
        &baseline.summary,
        &outputs,
    ))
    .map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
    Ok(GraphGridOosCostStressResult {
        schema: "okx.research.graph-grid-oos-cost-stress/v1".into(),
        evidence_scope: "frozen_train_winner_holdout_replay".into(),
        replay_code_version: strategy_registry::CAUSAL_REPLAY_VERSION.into(),
        split_index: selection.split_index,
        baseline_selection_hash: selection_hash,
        frozen_selected_variant_id: winner.variant_id.clone(),
        frozen_selected_graph_hash: winner.graph_hash.clone(),
        baseline_holdout_result_hash: baseline.hash,
        baseline_holdout_dataset_hash: baseline.dataset_hash,
        baseline_holdout_summary: baseline.summary,
        scenarios: outputs,
        result_hash,
        original_grid_selection_unchanged: true,
        oos_ranking_performed: false,
        selection_uses_holdout: false,
        selected_original_oos_semantic_reexecution_verified: true,
        full_original_grid_oos_semantic_reexecution_verified: false,
        semantic_reexecution_verified: false,
        statistical_significance_verified: false,
        historical_publication_verified: false,
        trading_authority: false,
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
    run_graph_grid_with_observer(bars, execution, admission, cancel, &|_| {})
}

/// Same calculation and result identities; report only completed native work.
/// Each candidate uses one common-train replay and two OOS ledger replays.
/// Freezing the train-only ranking is one additional batch work unit.
pub fn run_graph_grid_with_observer(
    bars: &[Bar],
    execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    cancel: &impl Fn() -> bool,
    observe: &impl Fn(strategy_registry::GridProgress),
) -> Result<GraphGridResult, String> {
    let count = admission.candidates.len() as u64;
    let selection =
        select_graph_grid_train_observed(bars, execution, admission, cancel, &|work| {
            observe(strategy_registry::GridProgress {
                completed_work_units: work,
                completed_candidates: 0,
            });
        })?;
    observe(strategy_registry::GridProgress {
        completed_work_units: count + 1,
        completed_candidates: 0,
    });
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
        let completed = results.len() as u64;
        observe(strategy_registry::GridProgress {
            completed_work_units: count + 1 + 2 * completed,
            completed_candidates: completed,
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

    fn stress(id: &str, taker: u16, slippage: u16) -> GraphGridCostScenario {
        GraphGridCostScenario {
            id: id.into(),
            taker_fee_delta_bps: taker,
            slippage_delta_bps: slippage,
        }
    }

    #[test]
    fn cost_stress_replays_only_common_train_with_stable_sha_and_frozen_winner() {
        let variants = vec![variant(0, -0.05), variant(1, 0.01)];
        let admission = preflight_graph_grid(&template(), &variants, 120).unwrap();
        let original = bars();
        let original_execution = execution();
        let frozen =
            select_graph_grid_train(&original, &original_execution, &admission, &|| false).unwrap();
        assert!(frozen.selected_variant_id.is_some());
        let scenarios = [
            stress("fee_plus_5", 5, 0),
            stress("slippage_plus_5", 0, 5),
            stress("joint_plus_5", 5, 5),
        ];
        let result = run_graph_grid_cost_stress(
            &original,
            &original_execution,
            &admission,
            &frozen,
            &scenarios,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.schema, "okx.research.graph-grid-cost-stress/v1");
        assert_eq!(result.evidence_scope, "native_common_train_replay");
        assert_eq!(
            result.replay_code_version,
            strategy_registry::CAUSAL_REPLAY_VERSION
        );
        assert_eq!(result.common_train_start, frozen.common_train_start);
        assert_eq!(result.split_index, frozen.split_index);
        assert_eq!(result.train_dataset_hash, frozen.train_dataset_hash);
        assert_eq!(
            result.baseline_selected_variant_id,
            frozen.selected_variant_id
        );
        assert_eq!(result.scenarios.len(), scenarios.len());
        assert!(!result.selection_uses_holdout);
        assert!(result.no_holdout_inputs_used);
        assert!(!result.semantic_reexecution_verified);
        assert!(!result.statistical_significance_verified);
        assert!(!result.historical_publication_verified);
        assert!(!result.trading_authority);
        assert!(result.result_hash.starts_with("sha256:"));
        assert_eq!(result.result_hash.len(), 71);
        assert_eq!(result.scenarios[0].effective_taker_fee_bps, 6.0);
        assert_eq!(result.scenarios[0].effective_slippage_bps, 0.0);
        assert_eq!(result.scenarios[1].effective_taker_fee_bps, 1.0);
        assert_eq!(result.scenarios[1].effective_slippage_bps, 5.0);
        // This is an economic reexecution, not a summary-only fee penalty:
        // adverse buy slippage increases actual turnover at the fill price.
        assert!(result.scenarios[1].ranked[0].turnover > result.scenarios[0].ranked[0].turnover);
        for case in &result.scenarios {
            assert_eq!(case.ranked.len(), variants.len());
            assert_eq!(case.scenario_hash.len(), 71);
            assert!(case.scenario_hash.starts_with("sha256:"));
            assert_eq!(case.ranked[0].rank, Some(1));
            assert!(
                case.ranked
                    .iter()
                    .all(|scored| scored.train_result_hash.starts_with("sha256:"))
            );
            assert!(
                case.ranked
                    .iter()
                    .all(|scored| frozen.ranked.iter().any(|base| {
                        base.variant_id == scored.variant_id && base.graph_hash == scored.graph_hash
                    }))
            );
        }
        assert_ne!(
            result.scenarios[0].scenario_hash,
            result.scenarios[1].scenario_hash
        );

        // Mutate the entire holdout suffix; not even a result hash or a
        // diagnostic rank may change because only bars[..split] were read.
        let mut amended = original.clone();
        for bar in &mut amended[frozen.split_index..] {
            bar.open *= 1.4;
            bar.high *= 1.4;
            bar.low *= 1.4;
            bar.close *= 1.4;
        }
        let again = run_graph_grid_cost_stress(
            &amended,
            &original_execution,
            &admission,
            &frozen,
            &scenarios,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            serde_json::to_value(&again).unwrap()
        );
        assert_eq!(
            result.result_hash,
            run_graph_grid_cost_stress(
                &original,
                &original_execution,
                &admission,
                &frozen,
                &scenarios,
                &|| false,
            )
            .unwrap()
            .result_hash
        );
    }

    #[test]
    fn cost_stress_rejects_forged_baseline_and_invalid_economics() {
        let admission = preflight_graph_grid(&template(), &[variant(0, -0.1)], 120).unwrap();
        let source = bars();
        let execution = execution();
        let mut frozen =
            select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        frozen.ranked[0].sharpe += 1.0;
        assert_eq!(
            run_graph_grid_cost_stress(
                &source,
                &execution,
                &admission,
                &frozen,
                &[stress("fee", 5, 0)],
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.cost_stress:BASELINE_SELECTION_MISMATCH"
        );
        let frozen = select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        for invalid in [
            stress("Bad", 5, 0),
            stress("", 5, 0),
            stress("baseline", 0, 0),
            stress("too_expensive", 1001, 0),
        ] {
            assert_eq!(
                run_graph_grid_cost_stress(
                    &source,
                    &execution,
                    &admission,
                    &frozen,
                    &[invalid],
                    &|| false,
                )
                .unwrap_err(),
                "graph_grid.cost_stress:INVALID_SCENARIO"
            );
        }
        for duplicate in [
            [stress("one", 5, 0), stress("one", 0, 5)],
            [stress("one", 5, 0), stress("two", 5, 0)],
        ] {
            assert_eq!(
                run_graph_grid_cost_stress(
                    &source,
                    &execution,
                    &admission,
                    &frozen,
                    &duplicate,
                    &|| false,
                )
                .unwrap_err(),
                "graph_grid.cost_stress:INVALID_SCENARIO"
            );
        }
        let mut extreme = execution.clone();
        extreme.costs.taker_fee_bps = 9999.0;
        assert_eq!(
            run_graph_grid_cost_stress(
                &source,
                &extreme,
                &admission,
                &frozen,
                &[stress("fee", 5, 0)],
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.cost_stress:INVALID_EXECUTION_COSTS"
        );
        assert_eq!(
            run_graph_grid_cost_stress(
                &source,
                &execution,
                &admission,
                &frozen,
                &[stress("fee", 5, 0)],
                &|| true,
            )
            .unwrap_err(),
            "CANCELLED"
        );
    }

    #[test]
    fn cost_stress_uses_native_tiebreak_and_reports_no_winner_on_short_train() {
        let candidate =
            |id: &str, sharpe: f64, turnover: f64, eligible: bool| GraphGridTrainCandidate {
                variant_id: id.into(),
                graph_hash: id.into(),
                sharpe,
                turnover,
                trades: if eligible { 1 } else { 0 },
                train_result_hash: id.into(),
                eligible,
                rank: None,
            };
        let mut scored = vec![
            candidate("ineligible", 100.0, 0.0, false),
            candidate("slow", 1.0, 10.0, true),
            candidate("a", 1.0, 1.0, true),
            candidate("b", 1.0, 1.0, true),
            candidate("best", 2.0, 20.0, true),
        ];
        rank_graph_grid_train(&mut scored);
        assert_eq!(
            scored
                .iter()
                .map(|row| row.variant_id.as_str())
                .collect::<Vec<_>>(),
            ["best", "a", "b", "slow", "ineligible"]
        );
        assert_eq!(
            scored.iter().map(|row| row.rank).collect::<Vec<_>>(),
            [Some(1), Some(2), Some(3), Some(4), None]
        );
        let admission = preflight_graph_grid(&template(), &[variant(0, -0.1)], 30).unwrap();
        let source_bars = bars();
        let source = &source_bars[..30];
        let frozen = select_graph_grid_train(source, &execution(), &admission, &|| false).unwrap();
        assert_eq!(
            frozen.no_selection_reason.as_deref(),
            Some("INSUFFICIENT_COMMON_TRAIN_BARS")
        );
        assert!(frozen.selected_variant_id.is_none());
        let report = run_graph_grid_cost_stress(
            source,
            &execution(),
            &admission,
            &frozen,
            &[stress("cost_plus_5", 5, 5)],
            &|| false,
        )
        .unwrap();
        let case = &report.scenarios[0];
        assert!(case.scenario_top_ranked_variant_id.is_none());
        assert!(case.baseline_selected_rank.is_none());
        assert_eq!(case.same_top_variant_as_baseline, None);
        assert_eq!(case.ranked[0].rank, None);
        assert_eq!(case.no_selection_reason, frozen.no_selection_reason);
    }

    #[test]
    fn cost_stress_preflight_checks_aggregate_cells_cpu_rows_and_overflow() {
        let mut admission = preflight_graph_grid(&template(), &[variant(0, -0.1)], 120).unwrap();
        assert!(preflight_graph_grid_cost_stress(&admission, 1).is_ok());
        for count in [0, 5] {
            assert_eq!(
                preflight_graph_grid_cost_stress(&admission, count).unwrap_err(),
                "graph_grid.cost_stress:INVALID_SCENARIO_COUNT"
            );
        }
        admission.declared_cells = MAX_GRAPH_GRID_DECLARED_CELLS / 2 + 1;
        assert_eq!(
            preflight_graph_grid_cost_stress(&admission, 1).unwrap_err(),
            "graph_grid.cost_stress:CELLS_BUDGET_EXCEEDED"
        );
        admission.declared_cells = 120;
        admission.declared_work_units = MAX_GRAPH_GRID_DECLARED_WORK_UNITS / 2 + 1;
        assert_eq!(
            preflight_graph_grid_cost_stress(&admission, 1).unwrap_err(),
            "graph_grid.cost_stress:CPU_WORK_BUDGET_EXCEEDED"
        );
        admission.declared_work_units = 120;
        admission.declared_bars = MAX_GRAPH_GRID_RESULT_BAR_VARIANTS / 2 + 1;
        assert_eq!(
            preflight_graph_grid_cost_stress(&admission, 1).unwrap_err(),
            "graph_grid.cost_stress:RESULT_ROWS_BUDGET_EXCEEDED"
        );
        admission.declared_cells = u64::MAX;
        assert_eq!(
            preflight_graph_grid_cost_stress(&admission, 1).unwrap_err(),
            "graph_grid.cost_stress:WORK_OVERFLOW"
        );
    }

    fn recorded_selected_oos_hash(
        source: &[Bar],
        execution: &ReplayExecution,
        admission: &GraphGridAdmission,
        frozen: &GraphGridTrainSelection,
    ) -> String {
        let winner = frozen_graph_grid_winner(admission, frozen).unwrap();
        strategy_registry::replay_graph(
            source,
            &GraphReplaySpec {
                graph: winner.graph.clone(),
                execution: execution.clone(),
            },
            frozen.split_index,
            source.len(),
            &|| false,
        )
        .unwrap()
        .hash
    }

    #[test]
    fn oos_cost_stress_replays_only_frozen_train_winner_with_native_economics() {
        let variants = [variant(0, -0.05), variant(1, 0.01)];
        let admission = preflight_graph_grid(&template(), &variants, 120).unwrap();
        let source = bars();
        let execution = execution();
        let frozen = select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        assert!(frozen.selected_variant_id.is_some());
        let original_hash = recorded_selected_oos_hash(&source, &execution, &admission, &frozen);
        let scenarios = [
            stress("fee_plus_5", 5, 0),
            stress("slippage_plus_5", 0, 5),
            stress("joint_plus_5", 5, 5),
        ];
        let result = run_graph_grid_oos_cost_stress(
            &source,
            &execution,
            &admission,
            &frozen,
            &original_hash,
            &scenarios,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.schema, "okx.research.graph-grid-oos-cost-stress/v1");
        assert_eq!(result.evidence_scope, "frozen_train_winner_holdout_replay");
        assert_eq!(
            Some(result.frozen_selected_variant_id.as_str()),
            frozen.selected_variant_id.as_deref()
        );
        assert_eq!(result.baseline_holdout_result_hash, original_hash);
        assert_eq!(result.scenarios.len(), 3);
        assert!(result.original_grid_selection_unchanged);
        assert!(result.selected_original_oos_semantic_reexecution_verified);
        assert!(!result.full_original_grid_oos_semantic_reexecution_verified);
        assert!(!result.oos_ranking_performed);
        assert!(!result.selection_uses_holdout);
        assert!(!result.semantic_reexecution_verified);
        assert!(!result.statistical_significance_verified);
        assert!(!result.historical_publication_verified);
        assert!(!result.trading_authority);
        assert_eq!(result.scenarios[0].effective_taker_fee_bps, 6.0);
        assert_eq!(result.scenarios[1].effective_slippage_bps, 5.0);
        assert_eq!(result.result_hash.len(), 71);
        assert!(
            result
                .scenarios
                .iter()
                .all(|case| case.scenario_hash.len() == 71)
        );
        assert!(result.scenarios.iter().all(|case| {
            case.holdout_dataset_hash == result.baseline_holdout_dataset_hash
                && case.holdout_result_hash != result.baseline_holdout_result_hash
        }));
        // The exact next-open economics are reexecuted; no PnL penalty is
        // inferred by subtracting a theoretical fee from the saved summary.
        assert!(result.scenarios[0].holdout_summary.fees > result.baseline_holdout_summary.fees);
        assert_ne!(result.scenarios[0].pnl_delta_from_baseline, 0.0);
        let again = run_graph_grid_oos_cost_stress(
            &source,
            &execution,
            &admission,
            &frozen,
            &original_hash,
            &scenarios,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::to_value(again).unwrap()
        );
    }

    #[test]
    fn oos_cost_stress_responds_to_holdout_only_changes_without_reselecting_winner() {
        let variants = [variant(0, -0.05), variant(1, 0.01)];
        let admission = preflight_graph_grid(&template(), &variants, 120).unwrap();
        let source = bars();
        let execution = execution();
        let frozen = select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        let original_hash = recorded_selected_oos_hash(&source, &execution, &admission, &frozen);
        let scenario = [stress("fee_plus_5", 5, 0)];
        let original = run_graph_grid_oos_cost_stress(
            &source,
            &execution,
            &admission,
            &frozen,
            &original_hash,
            &scenario,
            &|| false,
        )
        .unwrap();
        let mut altered = source.clone();
        for bar in &mut altered[frozen.split_index..] {
            bar.open *= 1.4;
            bar.high *= 1.4;
            bar.low *= 1.4;
            bar.close *= 1.4;
        }
        let changed_hash = recorded_selected_oos_hash(&altered, &execution, &admission, &frozen);
        let changed = run_graph_grid_oos_cost_stress(
            &altered,
            &execution,
            &admission,
            &frozen,
            &changed_hash,
            &scenario,
            &|| false,
        )
        .unwrap();
        assert_eq!(
            original.frozen_selected_variant_id,
            changed.frozen_selected_variant_id
        );
        assert_eq!(
            original.baseline_selection_hash,
            changed.baseline_selection_hash
        );
        assert_ne!(
            original.baseline_holdout_result_hash,
            changed.baseline_holdout_result_hash
        );
        assert_ne!(original.result_hash, changed.result_hash);
        assert!(!changed.oos_ranking_performed);
    }

    #[test]
    fn oos_cost_stress_rejects_sha_valid_forged_baseline_and_cancellation() {
        let variants = [variant(0, -0.05), variant(1, 0.01)];
        let admission = preflight_graph_grid(&template(), &variants, 120).unwrap();
        let source = bars();
        let execution = execution();
        let frozen = select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        let original_hash = recorded_selected_oos_hash(&source, &execution, &admission, &frozen);
        let scenario = [stress("fee_plus_5", 5, 0)];
        assert_eq!(
            run_graph_grid_oos_cost_stress(
                &source,
                &execution,
                &admission,
                &frozen,
                &format!("sha256:{}", "a".repeat(64)),
                &scenario,
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.oos_cost_stress:BASELINE_OOS_MISMATCH"
        );
        let mut forged =
            select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        forged.ranked[0].sharpe += 1.0;
        assert_eq!(
            run_graph_grid_oos_cost_stress(
                &source,
                &execution,
                &admission,
                &forged,
                &original_hash,
                &scenario,
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.oos_cost_stress:BASELINE_SELECTION_MISMATCH"
        );
        assert_eq!(
            run_graph_grid_oos_cost_stress(
                &source,
                &execution,
                &admission,
                &frozen,
                &original_hash,
                &scenario,
                &|| true,
            )
            .unwrap_err(),
            "CANCELLED"
        );
        assert_eq!(
            run_graph_grid_oos_cost_stress(
                &source,
                &execution,
                &admission,
                &frozen,
                &original_hash,
                &[stress("zero", 0, 0)],
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.oos_cost_stress:INVALID_SCENARIO"
        );
    }

    #[test]
    fn oos_cost_stress_denies_no_winner_and_aggregate_budget_abuse() {
        let admission = preflight_graph_grid(&template(), &[variant(0, -0.1)], 30).unwrap();
        let source = bars();
        let frozen =
            select_graph_grid_train(&source[..30], &execution(), &admission, &|| false).unwrap();
        assert!(frozen.selected_variant_id.is_none());
        assert_eq!(
            preflight_graph_grid_oos_cost_stress(&admission, &frozen, 1).unwrap_err(),
            "graph_grid.oos_cost_stress:NO_SELECTED_VARIANT"
        );
        let admission = preflight_graph_grid(&template(), &[variant(0, -0.1)], 120).unwrap();
        let frozen = select_graph_grid_train(&source, &execution(), &admission, &|| false).unwrap();
        assert!(preflight_graph_grid_oos_cost_stress(&admission, &frozen, 1).is_ok());
        for invalid in [0, 5] {
            assert_eq!(
                preflight_graph_grid_oos_cost_stress(&admission, &frozen, invalid).unwrap_err(),
                "graph_grid.oos_cost_stress:INVALID_SCENARIO_COUNT"
            );
        }
        let mut large = admission.clone();
        large.declared_cells = MAX_GRAPH_GRID_DECLARED_CELLS;
        assert_eq!(
            preflight_graph_grid_oos_cost_stress(&large, &frozen, 1).unwrap_err(),
            "graph_grid.oos_cost_stress:CELLS_BUDGET_EXCEEDED"
        );
        let mut large = admission.clone();
        large.declared_work_units = MAX_GRAPH_GRID_DECLARED_WORK_UNITS;
        assert_eq!(
            preflight_graph_grid_oos_cost_stress(&large, &frozen, 1).unwrap_err(),
            "graph_grid.oos_cost_stress:CPU_WORK_BUDGET_EXCEEDED"
        );
        let mut large = admission.clone();
        large.declared_bars = u64::MAX;
        assert!(preflight_graph_grid_oos_cost_stress(&large, &frozen, 1).is_err());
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
    fn variant_admission_preserves_typed_location() {
        let mut graph = template();
        graph.graph.steps[0].input = "funding_rate".into();
        let error = preflight_graph_grid_typed(&graph, &[variant(0, 0.1)], 120).unwrap_err();
        let diagnostic = error.diagnostic().unwrap();
        assert_eq!(diagnostic.variant_index, Some(0));
        assert_eq!(diagnostic.port_index, None);
        assert_eq!(diagnostic.reason.reason_code(), "UNIT_MISMATCH");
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
        let selected =
            select_graph_grid_train(&original, &execution(), &admission, &|| false).unwrap();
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
        let failure =
            preflight_graph_grid(&quantile_template(1000), &variants, 10_000).unwrap_err();
        assert_eq!(failure, "graph_grid:AGGREGATE_CPU_WORK_BUDGET_EXCEEDED");
    }
}
