//! Descriptive *temporal attribution* of the original frozen GraphGrid OOS.
//!
//! This deliberately does not replay three independent portfolios. Each
//! adverse scenario is replayed ONCE over the original continuous holdout;
//! windows merely attribute changes in that one equity ledger. A reset at a
//! window boundary would change both positions and the economic result.
//! Research Service binds the immutable source OOS-cost-stress report and its
//! upstream Grid/dataset before invoking this pure native computation.
use crate::{
    canonical_sha256,
    graph_grid::{
        GraphGridAdmission, GraphGridCostScenario, GraphGridTrainSelection,
        MAX_GRAPH_GRID_DECLARED_WORK_UNITS, preflight_graph_grid_oos_cost_stress,
        select_graph_grid_train,
    },
    strategy_registry::{self, Bar, GraphReplaySpec, Mechanics, ReplayExecution, ReplayResult},
};
use okx_analysis::query_plan::CheckedComposition;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const SCOPE: &str = "graph_grid.oos_temporal";
pub const SCHEMA: &str = "okx.research.graph-grid-oos-temporal/v1";
pub const SEGMENT_COUNT: usize = 3;
const MIN_BARS_PER_SEGMENT: usize = 8;

/// The source OOS-cost-stress report fixes both costs and exact ledger hashes.
/// A new caller cannot supply a different variant, price range or optimizer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosTemporalSourceCase {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub expected_holdout_result_hash: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosTemporalMetrics {
    /// Equity immediately before this window; 10,000 for the first window.
    pub start_nav: f64,
    pub end_nav: f64,
    /// Continuous NAV contribution, not a separately restarted backtest.
    pub pnl: f64,
    pub trades: usize,
    /// Sum of this window's observed fill fees, descriptive f64 projection.
    pub fees: f64,
    /// Peak resets only for this *descriptive* window-local statistic. A
    /// nonpositive opening NAV has no meaningful ratio denominator.
    pub max_drawdown: Option<f64>,
    pub max_drawdown_reason_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosTemporalScenario {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub effective_taker_fee_bps: f64,
    pub effective_slippage_bps: f64,
    pub metrics: GraphGridOosTemporalMetrics,
    pub pnl_delta_from_baseline: f64,
    /// Prefix-local identity: never contains the full dataset/holdout hash.
    pub scenario_hash: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosTemporalSegment {
    pub segment_index: usize,
    pub start_bar_index: usize,
    /// Exclusive bar index into the original pinned dataset.
    pub end_bar_index: usize,
    pub bar_count: usize,
    pub start_time_ms: u64,
    pub end_time_ms_exclusive: u64,
    /// Content identity of bars up to this segment's END only. Future bars
    /// cannot affect this digest or the derived segment hash.
    pub prefix_dataset_hash: String,
    pub baseline: GraphGridOosTemporalMetrics,
    pub scenarios: Vec<GraphGridOosTemporalScenario>,
    /// Prefix-local identity; stable when only later OOS bars change.
    pub segment_hash: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosTemporalResult {
    pub schema: String,
    pub evidence_scope: String,
    pub replay_code_version: String,
    pub split_index: usize,
    pub baseline_selection_hash: String,
    pub baseline_execution_hash: String,
    pub frozen_selected_variant_id: String,
    pub frozen_selected_graph_hash: String,
    pub baseline_holdout_result_hash: String,
    pub baseline_holdout_dataset_hash: String,
    pub scenarios: Vec<GraphGridOosTemporalSourceCase>,
    pub windows: Vec<GraphGridOosTemporalSegment>,
    pub result_hash: String,
    pub original_grid_selection_unchanged: bool,
    pub oos_ranking_performed: bool,
    pub selection_uses_holdout: bool,
    pub temporal_attribution_reconciled: bool,
    pub selected_original_oos_semantic_reexecution_verified: bool,
    pub full_original_grid_oos_semantic_reexecution_verified: bool,
    pub semantic_reexecution_verified: bool,
    pub statistical_significance_verified: bool,
    pub historical_publication_verified: bool,
    pub trading_authority: bool,
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn native_cases(
    cases: &[GraphGridOosTemporalSourceCase],
) -> Result<Vec<GraphGridCostScenario>, String> {
    let mut ids = BTreeSet::new();
    let mut costs = BTreeSet::new();
    let mut native = Vec::with_capacity(cases.len());
    for case in cases {
        if !(1..=32).contains(&case.id.len())
            || !case
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || !valid_sha256(&case.expected_holdout_result_hash)
            || (case.taker_fee_delta_bps == 0 && case.slippage_delta_bps == 0)
            || case.taker_fee_delta_bps > 1000
            || case.slippage_delta_bps > 1000
            || !ids.insert(case.id.as_str())
            || !costs.insert((case.taker_fee_delta_bps, case.slippage_delta_bps))
        {
            return Err(format!("{SCOPE}:INVALID_SOURCE_SCENARIO"));
        }
        native.push(GraphGridCostScenario {
            id: case.id.clone(),
            taker_fee_delta_bps: case.taker_fee_delta_bps,
            slippage_delta_bps: case.slippage_delta_bps,
        });
    }
    Ok(native)
}

/// Charge the complete common-train verification, all full winner replays and
/// additional OOS equity/trade attribution before candle-page loading.
pub fn preflight_graph_grid_oos_temporal(
    admission: &GraphGridAdmission,
    frozen: &GraphGridTrainSelection,
    scenario_count: usize,
) -> Result<(), String> {
    preflight_graph_grid_oos_cost_stress(admission, frozen, scenario_count)?;
    let bars =
        usize::try_from(admission.declared_bars()).map_err(|_| format!("{SCOPE}:WORK_OVERFLOW"))?;
    let holdout = bars
        .checked_sub(frozen.split_index)
        .ok_or_else(|| format!("{SCOPE}:INVALID_FROZEN_SPLIT"))?;
    if holdout < SEGMENT_COUNT * MIN_BARS_PER_SEGMENT {
        return Err(format!("{SCOPE}:INSUFFICIENT_HOLDOUT_BARS"));
    }
    let selected = admission
        .candidates()
        .iter()
        .find(|candidate| Some(candidate.variant_id()) == frozen.selected_variant_id.as_deref())
        .ok_or_else(|| format!("{SCOPE}:SELECTED_VARIANT_MISMATCH"))?;
    let composition =
        CheckedComposition::compile(selected.graph().graph.clone(), admission.declared_bars())
            .map_err(|reason| format!("{SCOPE}:{reason}"))?;
    let per_replay = composition
        .estimated_work_units(admission.declared_bars())
        .map_err(|reason| format!("{SCOPE}:{reason}"))?;
    let factor = u64::try_from(scenario_count)
        .ok()
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?;
    // Replay work was admitted by preflight_graph_grid_oos_cost_stress; the
    // extra linear pass over each ledger is separately charged here. Three
    // prefix hashes also require up to three additional full-bar passes.
    let total = per_replay
        .checked_mul(factor)
        .and_then(|n| n.checked_add(admission.declared_work_units()))
        .and_then(|n| n.checked_add(admission.declared_bars().checked_mul(factor)?))
        .and_then(|n| n.checked_add(admission.declared_bars().checked_mul(3)?))
        .ok_or_else(|| format!("{SCOPE}:WORK_OVERFLOW"))?;
    if total > MAX_GRAPH_GRID_DECLARED_WORK_UNITS {
        return Err(format!("{SCOPE}:CPU_WORK_BUDGET_EXCEEDED"));
    }
    Ok(())
}

fn validate_execution(
    baseline: &ReplayExecution,
    cases: &[GraphGridOosTemporalSourceCase],
) -> Result<(), String> {
    if !matches!(baseline.mechanics, Mechanics::Spot)
        || baseline.historical_observed
        || baseline.historical_rules
        || baseline.historical_fees
        || baseline.costs.observed_funding
        || baseline.stop_fraction.is_some()
        || baseline.take_profit_fraction.is_some()
        || [
            baseline.costs.maker_fee_bps,
            baseline.costs.taker_fee_bps,
            baseline.costs.slippage_bps,
        ]
        .iter()
        .any(|value| !value.is_finite() || !(0.0..=10_000.0).contains(value))
        || cases.iter().any(|case| {
            baseline.costs.taker_fee_bps + f64::from(case.taker_fee_delta_bps) > 10_000.0
                || baseline.costs.slippage_bps + f64::from(case.slippage_delta_bps) > 10_000.0
        })
    {
        return Err(format!("{SCOPE}:INVALID_EXECUTION_COSTS"));
    }
    Ok(())
}

fn approx_eq(actual: f64, expected: f64) -> bool {
    actual.is_finite()
        && expected.is_finite()
        && (actual - expected).abs() <= 1e-5_f64.max(expected.abs() * 1e-10)
}

/// Derive one segment from an already continuous source ledger. The previous
/// NAV, rather than 10,000, is the opening equity for every later segment.
fn segment_metrics(
    replay: &ReplayResult,
    split_index: usize,
    start_bar_index: usize,
    end_bar_index: usize,
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridOosTemporalMetrics, String> {
    let start = start_bar_index
        .checked_sub(split_index)
        .ok_or_else(|| format!("{SCOPE}:INVALID_SEGMENT"))?;
    let end = end_bar_index
        .checked_sub(split_index)
        .ok_or_else(|| format!("{SCOPE}:INVALID_SEGMENT"))?;
    if start >= end || end > replay.equity.len() {
        return Err(format!("{SCOPE}:INVALID_SEGMENT"));
    }
    let start_nav = if start == 0 {
        10_000.0
    } else {
        replay.equity[start - 1].1
    };
    let end_nav = replay.equity[end - 1].1;
    if !start_nav.is_finite() || !end_nav.is_finite() {
        return Err(format!("{SCOPE}:NONFINITE_NAV"));
    }
    let mut peak = start_nav;
    let mut max_drawdown: Option<f64> = (start_nav > 0.0).then_some(0.0);
    for (i, (_, nav)) in replay.equity[start..end].iter().enumerate() {
        if i.is_multiple_of(4096) && cancel() {
            return Err("CANCELLED".into());
        }
        if !nav.is_finite() {
            return Err(format!("{SCOPE}:NONFINITE_NAV"));
        }
        peak = peak.max(*nav);
        if let Some(drawdown) = &mut max_drawdown {
            *drawdown = (*drawdown).max((peak - nav) / peak);
        }
    }
    let start_time = replay.equity[start].0;
    // An exclusive timestamp avoids assigning a boundary fill twice.
    let end_time = replay.equity[end - 1].0;
    let mut fees = 0.0;
    let mut trades = 0usize;
    // Native replay appends fills in nondecreasing bar-time order. Searching
    // the bounded interval avoids rescanning every trade for every segment.
    let first_trade = replay
        .trades
        .partition_point(|trade| trade.time < start_time);
    let past_last_trade = replay
        .trades
        .partition_point(|trade| trade.time <= end_time);
    for (i, trade) in replay.trades[first_trade..past_last_trade]
        .iter()
        .enumerate()
    {
        if i.is_multiple_of(4096) && cancel() {
            return Err("CANCELLED".into());
        }
        trades = trades
            .checked_add(1)
            .ok_or_else(|| format!("{SCOPE}:TRADES_OVERFLOW"))?;
        fees += trade.fee;
    }
    let pnl = end_nav - start_nav;
    if !pnl.is_finite()
        || !fees.is_finite()
        || fees < 0.0
        || max_drawdown.is_some_and(|value| !value.is_finite())
    {
        return Err(format!("{SCOPE}:NONFINITE_SEGMENT"));
    }
    Ok(GraphGridOosTemporalMetrics {
        start_nav,
        end_nav,
        pnl,
        trades,
        fees,
        max_drawdown,
        max_drawdown_reason_code: (start_nav <= 0.0)
            .then(|| "NONPOSITIVE_WINDOW_OPEN_NAV".to_owned()),
    })
}

fn reconcile(
    replay: &ReplayResult,
    segments: &[GraphGridOosTemporalMetrics],
) -> Result<(), String> {
    let total_pnl: f64 = segments.iter().map(|segment| segment.pnl).sum();
    let total_fees: f64 = segments.iter().map(|segment| segment.fees).sum();
    let total_trades: usize = segments
        .iter()
        .try_fold(0usize, |n, segment| n.checked_add(segment.trades))
        .ok_or_else(|| format!("{SCOPE}:TRADES_OVERFLOW"))?;
    if !approx_eq(total_pnl, replay.summary.pnl)
        || !approx_eq(total_fees, replay.summary.fees)
        || total_trades != replay.summary.trades
    {
        return Err(format!("{SCOPE}:ATTRIBUTION_RECONCILIATION_FAILED"));
    }
    Ok(())
}

/// Replay once per original ledger, require exact source hashes, and attribute
/// each continuous NAV/trade ledger into exactly three fixed chronological
/// windows. Never rank variants, retune costs or restart capital at boundaries.
#[allow(clippy::too_many_arguments)]
pub fn run_graph_grid_oos_temporal(
    bars: &[Bar],
    baseline_execution: &ReplayExecution,
    admission: &GraphGridAdmission,
    frozen: &GraphGridTrainSelection,
    expected_baseline_holdout_hash: &str,
    cases: &[GraphGridOosTemporalSourceCase],
    cancel: &impl Fn() -> bool,
) -> Result<GraphGridOosTemporalResult, String> {
    preflight_graph_grid_oos_temporal(admission, frozen, cases.len())?;
    native_cases(cases)?;
    validate_execution(baseline_execution, cases)?;
    if !valid_sha256(expected_baseline_holdout_hash) {
        return Err(format!("{SCOPE}:INVALID_BASELINE_HASH"));
    }
    if u64::try_from(bars.len()).ok() != Some(admission.declared_bars()) {
        return Err(format!("{SCOPE}:DECLARED_BARS_MISMATCH"));
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let selected_train = select_graph_grid_train(bars, baseline_execution, admission, cancel)?;
    let baseline_selection_hash =
        canonical_sha256(&selected_train).map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
    if baseline_selection_hash
        != canonical_sha256(frozen).map_err(|_| format!("{SCOPE}:HASH_FAILED"))?
    {
        return Err(format!("{SCOPE}:BASELINE_SELECTION_MISMATCH"));
    }
    let baseline_execution_hash =
        canonical_sha256(baseline_execution).map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
    let selected_id = frozen
        .selected_variant_id
        .as_deref()
        .ok_or_else(|| format!("{SCOPE}:NO_SELECTED_VARIANT"))?;
    let selected = admission
        .candidates()
        .iter()
        .find(|candidate| candidate.variant_id() == selected_id)
        .ok_or_else(|| format!("{SCOPE}:SELECTED_VARIANT_MISMATCH"))?;
    let graph = selected.graph().clone();
    let baseline = strategy_registry::replay_graph(
        bars,
        &GraphReplaySpec {
            graph: graph.clone(),
            execution: baseline_execution.clone(),
        },
        frozen.split_index,
        bars.len(),
        cancel,
    )?;
    if baseline.hash != expected_baseline_holdout_hash {
        return Err(format!("{SCOPE}:BASELINE_OOS_MISMATCH"));
    }
    let mut replays = Vec::with_capacity(cases.len());
    for case in cases {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let mut execution = baseline_execution.clone();
        execution.costs.taker_fee_bps += f64::from(case.taker_fee_delta_bps);
        execution.costs.slippage_bps += f64::from(case.slippage_delta_bps);
        let replay = strategy_registry::replay_graph(
            bars,
            &GraphReplaySpec {
                graph: graph.clone(),
                execution,
            },
            frozen.split_index,
            bars.len(),
            cancel,
        )?;
        if replay.hash != case.expected_holdout_result_hash {
            return Err(format!("{SCOPE}:SCENARIO_OOS_MISMATCH"));
        }
        if replay.dataset_hash != baseline.dataset_hash {
            return Err(format!("{SCOPE}:DATASET_HASH_MISMATCH"));
        }
        replays.push(replay);
    }
    let holdout_bars = bars.len() - frozen.split_index;
    let mut windows = Vec::with_capacity(SEGMENT_COUNT);
    let mut baseline_metrics = Vec::with_capacity(SEGMENT_COUNT);
    let mut case_metrics = vec![Vec::with_capacity(SEGMENT_COUNT); cases.len()];
    for index in 0..SEGMENT_COUNT {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let start = frozen.split_index + index * holdout_bars / SEGMENT_COUNT;
        let end = frozen.split_index + (index + 1) * holdout_bars / SEGMENT_COUNT;
        let b = segment_metrics(&baseline, frozen.split_index, start, end, cancel)?;
        if cancel() {
            return Err("CANCELLED".into());
        }
        let prefix_bars = &bars[..end];
        let prefix_dataset_hash =
            canonical_sha256(&prefix_bars).map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
        baseline_metrics.push(b);
        let baseline_metric = baseline_metrics
            .last()
            .ok_or_else(|| format!("{SCOPE}:INVALID_SEGMENT"))?;
        let mut scenarios = Vec::with_capacity(cases.len());
        for (case_index, case) in cases.iter().enumerate() {
            let metrics =
                segment_metrics(&replays[case_index], frozen.split_index, start, end, cancel)?;
            let pnl_delta = metrics.pnl - baseline_metric.pnl;
            if !pnl_delta.is_finite() {
                return Err(format!("{SCOPE}:NONFINITE_SEGMENT_DELTA"));
            }
            let scenario_hash = canonical_sha256(&(
                "okx.research.graph-grid-oos-temporal-segment-scenario/v1",
                strategy_registry::CAUSAL_REPLAY_VERSION,
                selected.variant_id(),
                selected.graph_hash(),
                &baseline_execution_hash,
                &prefix_dataset_hash,
                index,
                start,
                end,
                &case.id,
                case.taker_fee_delta_bps,
                case.slippage_delta_bps,
                &metrics,
                pnl_delta,
            ))
            .map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
            // Keep a parallel reconciliation copy without reexecuting.
            case_metrics[case_index].push(GraphGridOosTemporalMetrics {
                start_nav: metrics.start_nav,
                end_nav: metrics.end_nav,
                pnl: metrics.pnl,
                trades: metrics.trades,
                fees: metrics.fees,
                max_drawdown: metrics.max_drawdown,
                max_drawdown_reason_code: metrics.max_drawdown_reason_code.clone(),
            });
            scenarios.push(GraphGridOosTemporalScenario {
                id: case.id.clone(),
                taker_fee_delta_bps: case.taker_fee_delta_bps,
                slippage_delta_bps: case.slippage_delta_bps,
                effective_taker_fee_bps: baseline_execution.costs.taker_fee_bps
                    + f64::from(case.taker_fee_delta_bps),
                effective_slippage_bps: baseline_execution.costs.slippage_bps
                    + f64::from(case.slippage_delta_bps),
                metrics,
                pnl_delta_from_baseline: pnl_delta,
                scenario_hash,
            });
        }
        let start_time_ms = bars[start].time;
        let end_time_ms_exclusive = bars[end - 1]
            .time
            .checked_add(baseline_execution.timeframe_ms)
            .ok_or_else(|| format!("{SCOPE}:TIMESTAMP_OVERFLOW"))?;
        let segment_hash = canonical_sha256(&(
            "okx.research.graph-grid-oos-temporal-segment/v1",
            strategy_registry::CAUSAL_REPLAY_VERSION,
            selected.variant_id(),
            selected.graph_hash(),
            &baseline_execution_hash,
            &prefix_dataset_hash,
            index,
            start,
            end,
            start_time_ms,
            end_time_ms_exclusive,
            baseline_metric,
            &scenarios,
        ))
        .map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
        windows.push(GraphGridOosTemporalSegment {
            segment_index: index,
            start_bar_index: start,
            end_bar_index: end,
            bar_count: end - start,
            start_time_ms,
            end_time_ms_exclusive,
            prefix_dataset_hash,
            baseline: GraphGridOosTemporalMetrics {
                start_nav: baseline_metric.start_nav,
                end_nav: baseline_metric.end_nav,
                pnl: baseline_metric.pnl,
                trades: baseline_metric.trades,
                fees: baseline_metric.fees,
                max_drawdown: baseline_metric.max_drawdown,
                max_drawdown_reason_code: baseline_metric.max_drawdown_reason_code.clone(),
            },
            scenarios,
            segment_hash,
        });
    }
    reconcile(&baseline, &baseline_metrics)?;
    for (replay, metrics) in replays.iter().zip(&case_metrics) {
        reconcile(replay, metrics)?;
    }
    let result_hash = canonical_sha256(&(
        SCHEMA,
        strategy_registry::CAUSAL_REPLAY_VERSION,
        frozen.split_index,
        &baseline_selection_hash,
        &baseline_execution_hash,
        selected.variant_id(),
        selected.graph_hash(),
        &baseline.hash,
        &baseline.dataset_hash,
        cases,
        &windows,
    ))
    .map_err(|_| format!("{SCOPE}:HASH_FAILED"))?;
    Ok(GraphGridOosTemporalResult {
        schema: SCHEMA.into(),
        evidence_scope: "continuous_selected_winner_oos_equity_attribution".into(),
        replay_code_version: strategy_registry::CAUSAL_REPLAY_VERSION.into(),
        split_index: frozen.split_index,
        baseline_selection_hash,
        baseline_execution_hash,
        frozen_selected_variant_id: selected.variant_id().to_owned(),
        frozen_selected_graph_hash: selected.graph_hash().to_owned(),
        baseline_holdout_result_hash: baseline.hash,
        baseline_holdout_dataset_hash: baseline.dataset_hash,
        scenarios: cases.to_vec(),
        windows,
        result_hash,
        original_grid_selection_unchanged: true,
        oos_ranking_performed: false,
        selection_uses_holdout: false,
        temporal_attribution_reconciled: true,
        selected_original_oos_semantic_reexecution_verified: true,
        full_original_grid_oos_semantic_reexecution_verified: false,
        semantic_reexecution_verified: false,
        statistical_significance_verified: false,
        historical_publication_verified: false,
        trading_authority: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graph_grid::preflight_graph_grid,
        graph_signal::GraphSignalSpec,
        strategy_registry::{Costs, GraphReplaySpec, ReplayExecution},
    };
    use okx_analysis::query_plan::GraphVariant;
    use serde_json::json;

    fn template() -> GraphSignalSpec {
        serde_json::from_value(json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"returns","op":"returns_series","input":"close"},
                {"id":"buy","op":"greater_than","input":"returns","threshold":0.0}
            ],"result_steps":["buy"]},
            "signal_step":"buy","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap()
    }
    fn variant(id: &str, threshold: f64) -> GraphVariant {
        serde_json::from_value(json!({"id":id,"overrides":[{
            "step_id":"buy","parameter":{"kind":"threshold","value":threshold}
        }]}))
        .unwrap()
    }
    fn bars() -> Vec<Bar> {
        (0..120u64)
            .map(|i| {
                let price = 100.0 + i as f64 * 0.2 + (i % 7) as f64 * 0.1;
                Bar {
                    time: i * 3_600_000,
                    open: price,
                    high: price * 1.01,
                    low: price * 0.99,
                    close: price,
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
    fn fixture() -> (
        Vec<Bar>,
        ReplayExecution,
        GraphGridAdmission,
        GraphGridTrainSelection,
        String,
        Vec<GraphGridOosTemporalSourceCase>,
    ) {
        let source = bars();
        let execution = execution();
        let admission = preflight_graph_grid(
            &template(),
            &[variant("p2", -0.05), variant("p10", 0.01)],
            120,
        )
        .unwrap();
        let frozen = select_graph_grid_train(&source, &execution, &admission, &|| false).unwrap();
        let winner = admission
            .candidates()
            .iter()
            .find(|candidate| Some(candidate.variant_id()) == frozen.selected_variant_id.as_deref())
            .unwrap();
        let baseline = strategy_registry::replay_graph(
            &source,
            &GraphReplaySpec {
                graph: winner.graph().clone(),
                execution: execution.clone(),
            },
            frozen.split_index,
            source.len(),
            &|| false,
        )
        .unwrap();
        let cases = [(5u16, 0u16, "fee_plus_5"), (0, 5, "slip_plus_5")]
            .into_iter()
            .map(|(fee, slip, id)| {
                let mut scenario_execution = execution.clone();
                scenario_execution.costs.taker_fee_bps += f64::from(fee);
                scenario_execution.costs.slippage_bps += f64::from(slip);
                let replay = strategy_registry::replay_graph(
                    &source,
                    &GraphReplaySpec {
                        graph: winner.graph().clone(),
                        execution: scenario_execution,
                    },
                    frozen.split_index,
                    source.len(),
                    &|| false,
                )
                .unwrap();
                GraphGridOosTemporalSourceCase {
                    id: id.into(),
                    taker_fee_delta_bps: fee,
                    slippage_delta_bps: slip,
                    expected_holdout_result_hash: replay.hash,
                }
            })
            .collect();
        (source, execution, admission, frozen, baseline.hash, cases)
    }
    #[test]
    fn pure_continuous_nav_and_trade_boundary_oracle() {
        const TF: u64 = 60_000;
        let replay = ReplayResult {
            dataset_hash: "fixture-prefix".into(),
            code_version: strategy_registry::CAUSAL_REPLAY_VERSION.into(),
            summary: strategy_registry::Summary {
                pnl: 360.0,
                pnl_exact: "360".into(),
                fees_exact: "10".into(),
                funding_exact: "0".into(),
                max_drawdown: 0.0,
                sharpe: 0.0,
                trades: 4,
                turnover: 0.0,
                fees: 10.0,
                funding: 0.0,
                benchmark: 0.0,
                assumptions: vec![],
            },
            equity: (84u64..120)
                .enumerate()
                .map(|(i, bar)| (bar * TF, 10_000.0 + (i + 1) as f64 * 10.0))
                .collect(),
            trades: [(84, 1.0), (95, 2.0), (96, 3.0), (119, 4.0)]
                .into_iter()
                .map(|(bar, fee)| strategy_registry::Trade {
                    time: bar * TF,
                    side: 1,
                    price: 1.0,
                    quantity: 1.0,
                    fee,
                    reason: "fixture".into(),
                })
                .collect(),
            hash: "fixture-ledger".into(),
        };
        let windows = [(84, 96), (96, 108), (108, 120)]
            .map(|(start, end)| segment_metrics(&replay, 84, start, end, &|| false).unwrap());
        assert_eq!(
            windows.iter().map(|w| w.pnl).collect::<Vec<_>>(),
            vec![120.0; 3]
        );
        assert_eq!(
            windows.iter().map(|w| w.trades).collect::<Vec<_>>(),
            vec![2, 1, 1]
        );
        assert_eq!(
            windows.iter().map(|w| w.fees).collect::<Vec<_>>(),
            vec![3.0, 3.0, 4.0]
        );
        assert_eq!(windows[1].start_nav, windows[0].end_nav);
        assert_eq!(windows[2].start_nav, windows[1].end_nav);
        assert_eq!(windows[2].end_nav, 10_360.0);
        reconcile(&replay, &windows).unwrap();
    }
    #[test]
    fn continuous_equity_segments_reconcile_and_never_rank() {
        let (bars, execution, admission, frozen, baseline_hash, cases) = fixture();
        let report = run_graph_grid_oos_temporal(
            &bars,
            &execution,
            &admission,
            &frozen,
            &baseline_hash,
            &cases,
            &|| false,
        )
        .unwrap();
        assert_eq!(report.windows.len(), SEGMENT_COUNT);
        assert_eq!(report.scenarios, cases);
        assert!(report.temporal_attribution_reconciled);
        assert!(!report.oos_ranking_performed);
        assert!(!report.selection_uses_holdout);
        assert!(!report.trading_authority);
        assert_eq!(
            report.windows.iter().map(|w| w.bar_count).sum::<usize>(),
            36
        );
        let pnl = report.windows.iter().map(|w| w.baseline.pnl).sum::<f64>();
        let last = report.windows.last().unwrap().baseline.end_nav;
        assert!(approx_eq(pnl, last - 10_000.0));
        for window in &report.windows {
            assert_eq!(window.scenarios.len(), 2);
            assert!(window.segment_hash.starts_with("sha256:"));
            assert!(window.bar_count >= MIN_BARS_PER_SEGMENT);
        }
        assert!(approx_eq(
            report.windows[1].baseline.start_nav,
            report.windows[0].baseline.end_nav,
        ));
    }
    #[test]
    fn changing_only_later_holdout_preserves_earlier_segment_hashes() {
        let (source, execution, admission, frozen, baseline_hash, cases) = fixture();
        let original = run_graph_grid_oos_temporal(
            &source,
            &execution,
            &admission,
            &frozen,
            &baseline_hash,
            &cases,
            &|| false,
        )
        .unwrap();
        let mut changed = source.clone();
        // Segment boundaries are [84,96), [96,108), [108,120).
        // Only the final segment changes, after the earlier equity prefixes.
        for bar in changed.iter_mut().skip(111) {
            bar.open += 10.0;
            bar.high += 10.0;
            bar.low += 10.0;
            bar.close += 10.0;
        }
        let changed_frozen =
            select_graph_grid_train(&changed, &execution, &admission, &|| false).unwrap();
        assert_eq!(
            changed_frozen.selected_variant_id,
            frozen.selected_variant_id
        );
        let winner = admission
            .candidates()
            .iter()
            .find(|candidate| {
                Some(candidate.variant_id()) == changed_frozen.selected_variant_id.as_deref()
            })
            .unwrap();
        let replay = |fees: u16, slip: u16| {
            let mut costs = execution.clone();
            costs.costs.taker_fee_bps += f64::from(fees);
            costs.costs.slippage_bps += f64::from(slip);
            strategy_registry::replay_graph(
                &changed,
                &GraphReplaySpec {
                    graph: winner.graph().clone(),
                    execution: costs,
                },
                changed_frozen.split_index,
                changed.len(),
                &|| false,
            )
            .unwrap()
        };
        let baseline = replay(0, 0);
        let changed_cases = cases
            .iter()
            .map(|case| GraphGridOosTemporalSourceCase {
                id: case.id.clone(),
                taker_fee_delta_bps: case.taker_fee_delta_bps,
                slippage_delta_bps: case.slippage_delta_bps,
                expected_holdout_result_hash: replay(
                    case.taker_fee_delta_bps,
                    case.slippage_delta_bps,
                )
                .hash,
            })
            .collect::<Vec<_>>();
        let revised = run_graph_grid_oos_temporal(
            &changed,
            &execution,
            &admission,
            &changed_frozen,
            &baseline.hash,
            &changed_cases,
            &|| false,
        )
        .unwrap();
        for index in 0..2 {
            assert_eq!(
                original.windows[index].segment_hash,
                revised.windows[index].segment_hash
            );
            assert_eq!(
                original.windows[index].scenarios[0].scenario_hash,
                revised.windows[index].scenarios[0].scenario_hash
            );
        }
        assert_ne!(original.result_hash, revised.result_hash);
        assert_ne!(
            original.windows[2].segment_hash,
            revised.windows[2].segment_hash
        );
    }
    #[test]
    fn negative_open_nav_keeps_additive_pnl_but_refuses_ratio_drawdown() {
        let (source, execution, admission, frozen, _, _) = fixture();
        let winner = admission
            .candidates()
            .iter()
            .find(|candidate| Some(candidate.variant_id()) == frozen.selected_variant_id.as_deref())
            .unwrap();
        let mut replay = strategy_registry::replay_graph(
            &source,
            &GraphReplaySpec {
                graph: winner.graph().clone(),
                execution,
            },
            frozen.split_index,
            source.len(),
            &|| false,
        )
        .unwrap();
        for (index, (_, nav)) in replay.equity.iter_mut().enumerate() {
            *nav = -10.0 - index as f64;
        }
        let segment = segment_metrics(
            &replay,
            frozen.split_index,
            frozen.split_index + 12,
            frozen.split_index + 24,
            &|| false,
        )
        .unwrap();
        assert_eq!(segment.start_nav, -21.0);
        assert_eq!(segment.end_nav, -33.0);
        assert_eq!(segment.pnl, -12.0);
        assert_eq!(segment.max_drawdown, None);
        assert_eq!(
            segment.max_drawdown_reason_code.as_deref(),
            Some("NONPOSITIVE_WINDOW_OPEN_NAV")
        );
    }
    #[test]
    fn refuses_source_hash_mismatch_and_short_holdout() {
        let (bars, execution, admission, frozen, baseline_hash, mut cases) = fixture();
        cases[0].expected_holdout_result_hash = format!("sha256:{}", "a".repeat(64));
        assert_eq!(
            run_graph_grid_oos_temporal(
                &bars,
                &execution,
                &admission,
                &frozen,
                &baseline_hash,
                &cases,
                &|| false,
            )
            .unwrap_err(),
            "graph_grid.oos_temporal:SCENARIO_OOS_MISMATCH"
        );
        let short = preflight_graph_grid(&template(), &[variant("p2", -0.05)], 70).unwrap();
        let frozen_short =
            select_graph_grid_train(&bars[..70], &execution, &short, &|| false).unwrap();
        assert_eq!(
            preflight_graph_grid_oos_temporal(&short, &frozen_short, 1).unwrap_err(),
            "graph_grid.oos_temporal:INSUFFICIENT_HOLDOUT_BARS"
        );
    }
}
