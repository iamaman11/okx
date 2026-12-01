//! Two independent native-timeframe graphs composed at a closed-bar Boolean
//! boundary. This is descriptive Research, not a second signal evaluator,
//! a position ledger, multi-leg PnL or permission to trade.
//!
//! Every graph is compiled and streamed by the existing Strategy Core. The
//! secondary output is projected only *after* its native bar has closed.
//! The immutable captured OHLCV input does not prove historical publication
//! time; callers must retain the counterfactual provenance in their result.

use crate::graph_signal::{GraphSignalSpec, MissingSignalPolicy, compiled_graph_closed};
use okx_analysis::{
    query_plan::{
        ClosedBar, ClosedJoinCoverage, ClosedJoinGap, ClosedJoinPolicy, ClosedSeries, GraphAction,
        SeriesOp, boolean_gate, join_closed_series,
    },
    time_series::ClosedRange,
};

#[derive(Debug, Clone, PartialEq)]
pub struct JointGraphDecision {
    pub closed_ms: u64,
    /// Typed Boolean/Event projection from the primary native graph, 0/1/null.
    pub primary_signal: Option<f64>,
    /// Typed Boolean/Event projection from the secondary native graph, 0/1/null.
    pub secondary_signal: Option<f64>,
    /// Strict-null AND/OR of the two signal ports, never a position or trade.
    pub combined_signal: Option<f64>,
    /// Exact reason the secondary port was not available at this close.
    pub secondary_gap: Option<ClosedJoinGap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JointGraphResult {
    pub rows: Vec<JointGraphDecision>,
    pub coverage: ClosedJoinCoverage,
}

fn native_boolean_signals(
    range: ClosedRange,
    bars: &[ClosedBar],
    graph: &GraphSignalSpec,
) -> Result<Vec<Option<f64>>, String> {
    let valid_range = ClosedRange::strict(range.start_ms, range.end_ms, range.timeframe_ms)
        .map_err(|_| "JOINT_GRAPH_RANGE_INVALID")?;
    if valid_range != range || bars.len() as u64 != range.expected_bars {
        return Err("JOINT_GRAPH_NATIVE_GRID_MISMATCH".into());
    }
    if graph.target_if_true != 1
        || graph.target_if_false != 0
        || graph.missing != MissingSignalPolicy::Hold
    {
        return Err("JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED".into());
    }
    let (checked, mut stream) = compiled_graph_closed(graph, range.expected_bars)?;
    let mut signals = Vec::with_capacity(bars.len());
    for (index, bar) in bars.iter().enumerate() {
        let open_ms = range.start_ms + index as u64 * range.timeframe_ms;
        if i64::try_from(open_ms).ok() != Some(bar.timestamp_ms) {
            return Err("JOINT_GRAPH_NATIVE_GRID_MISMATCH".into());
        }
        let values = stream.on_closed_bar(*bar)?;
        // CheckedGraphSignal::warmup_bars is the first *next-open* score
        // index. The corresponding candle-close feature becomes meaningful
        // when that many native bars have already completed.
        let signal = if index + 1 < checked.warmup_bars() {
            None
        } else {
            match checked.target(&values)? {
                GraphAction::Hold => None,
                GraphAction::SetTarget(target) => Some(f64::from(i8::from(target))),
            }
        };
        signals.push(signal);
    }
    Ok(signals)
}

/// Compose two complete, immutable native closed-bar graphs. A late or absent
/// secondary observation remains unknown; last-completed never skips a
/// newer unknown hour in favor of an older known hour. Source values are
/// Boolean/Event, so cross-instrument Price + Price is not expressible here.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_joint_graph(
    primary_range: ClosedRange,
    primary_bars: &[ClosedBar],
    primary_graph: &GraphSignalSpec,
    secondary_range: ClosedRange,
    secondary_bars: &[ClosedBar],
    secondary_graph: &GraphSignalSpec,
    policy: ClosedJoinPolicy,
    gate: SeriesOp,
) -> Result<JointGraphResult, String> {
    if !matches!(gate, SeriesOp::And | SeriesOp::Or) {
        return Err("JOINT_GRAPH_GATE_UNSUPPORTED".into());
    }
    let total = primary_range
        .expected_bars
        .checked_add(secondary_range.expected_bars)
        .ok_or("JOINT_GRAPH_TOTAL_BARS_LIMIT")?;
    if total > 1_000_000 {
        return Err("JOINT_GRAPH_TOTAL_BARS_LIMIT".into());
    }
    // Both operations are the SAME versioned evaluator. No indicator is
    // recomputed over projected repeated prices on the primary grid.
    let primary = native_boolean_signals(primary_range, primary_bars, primary_graph)?;
    let secondary = native_boolean_signals(secondary_range, secondary_bars, secondary_graph)?;
    let projected = join_closed_series(
        primary_range,
        ClosedSeries {
            range: secondary_range,
            values: &secondary,
        },
        policy,
    )
    .map_err(str::to_owned)?;
    let mut rows = Vec::with_capacity(primary.len());
    for (index, (left, right)) in primary.iter().zip(&projected.values).enumerate() {
        let closed_ms = primary_range.start_ms + (index as u64 + 1) * primary_range.timeframe_ms;
        rows.push(JointGraphDecision {
            closed_ms,
            primary_signal: *left,
            secondary_signal: *right,
            combined_signal: boolean_gate(gate, *left, *right).map_err(str::to_owned)?,
            secondary_gap: projected.gaps[index],
        });
    }
    Ok(JointGraphResult {
        rows,
        coverage: projected.coverage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph_signal::GRAPH_SIGNAL_VERSION;
    use okx_analysis::query_plan::{
        COMPOSITION_VERSION, CausalGraphStream, CheckedComposition, CompositionRequest,
    };
    use serde_json::json;
    use std::num::NonZeroU64;

    const MINUTE: u64 = 60_000;

    fn range(bars: u64, minutes: u64) -> ClosedRange {
        ClosedRange::strict(0, bars * minutes * MINUTE, minutes * MINUTE).unwrap()
    }

    fn candles(closes: &[f64], tf: u64) -> Vec<ClosedBar> {
        closes
            .iter()
            .enumerate()
            .map(|(index, close)| ClosedBar {
                timestamp_ms: (index as u64 * tf) as i64,
                open: Some(*close),
                high: Some(*close + 1.0),
                low: Some(*close - 1.0),
                close: Some(*close),
                volume: Some(10.0),
            })
            .collect()
    }

    fn graph_with_signal(steps: serde_json::Value, signal_step: &str) -> GraphSignalSpec {
        GraphSignalSpec {
            version: GRAPH_SIGNAL_VERSION.into(),
            graph: serde_json::from_value(json!({
                "version": COMPOSITION_VERSION,
                "steps": steps,
                "result_steps": [signal_step],
            }))
            .unwrap(),
            signal_step: signal_step.into(),
            target_if_true: 1,
            target_if_false: 0,
            missing: MissingSignalPolicy::Hold,
        }
    }

    fn primary_graph() -> GraphSignalSpec {
        graph_with_signal(
            json!([{"id":"always","op":"greater_than","input":"close","threshold":0}]),
            "always",
        )
    }

    fn secondary_graph() -> GraphSignalSpec {
        graph_with_signal(
            json!([
                {"id":"hourly_ema","op":"ema_series","input":"close","period":2},
                {"id":"hourly_up","op":"greater_than_series","input":"close","other":"hourly_ema"}
            ]),
            "hourly_up",
        )
    }

    fn asof(minutes: u64) -> ClosedJoinPolicy {
        ClosedJoinPolicy::LastCompleted {
            max_age_ms: NonZeroU64::new(minutes * MINUTE).unwrap(),
        }
    }

    #[test]
    fn native_hourly_ema_is_not_an_ema_over_repeated_five_minute_prices() {
        let graph: CompositionRequest = serde_json::from_value(json!({
            "version":COMPOSITION_VERSION,
            "steps":[{"id":"hour_ema","op":"ema_series","input":"close","period":2}],
            "result_steps":["hour_ema"]
        }))
        .unwrap();
        let hourly = candles(&[100.0, 200.0, 100.0], 60 * MINUTE);
        let mut native =
            CausalGraphStream::new(&CheckedComposition::compile(graph.clone(), 3).unwrap())
                .unwrap();
        let hourly_ema = hourly
            .iter()
            .map(|bar| native.on_closed_bar(*bar).unwrap()["hour_ema"].0)
            .collect::<Vec<_>>();
        assert_eq!(hourly_ema[0], None);
        assert!((hourly_ema[1].unwrap() - 166.666_666_666_666_69).abs() < 1e-10);

        // This is the *incorrect* hypothetical implementation: source prices
        // copied to a 5m decision grid before applying EMA2, changing its
        // numerical meaning from 2 hours to 2 five-minute samples.
        let repeated = (0..24)
            .map(|index| if index < 12 { 100.0 } else { 200.0 })
            .collect::<Vec<_>>();
        let mut fake =
            CausalGraphStream::new(&CheckedComposition::compile(graph, 24).unwrap()).unwrap();
        let repeated_ema = candles(&repeated, 5 * MINUTE)
            .into_iter()
            .map(|bar| fake.on_closed_bar(bar).unwrap()["hour_ema"].0)
            .last()
            .flatten()
            .unwrap();
        assert!((repeated_ema - hourly_ema[1].unwrap()).abs() > 30.0);
    }

    #[test]
    fn higher_timeframe_ema_runs_once_per_native_closed_hour_and_never_before_close() {
        let primary = candles(&[101.0; 40], 5 * MINUTE);
        let secondary = candles(&[100.0, 200.0, 100.0], 60 * MINUTE);
        let result = evaluate_joint_graph(
            range(40, 5),
            &primary,
            &primary_graph(),
            range(3, 60),
            &secondary,
            &secondary_graph(),
            asof(10),
            SeriesOp::And,
        )
        .unwrap();
        assert_eq!(result.rows[10].closed_ms, 55 * MINUTE);
        assert_eq!(result.rows[10].secondary_signal, None);
        assert_eq!(result.rows[11].closed_ms, 60 * MINUTE);
        assert_eq!(result.rows[11].secondary_signal, None); // EMA warmup.
        assert_eq!(result.rows[22].closed_ms, 115 * MINUTE);
        assert_eq!(result.rows[22].secondary_signal, None);
        assert_eq!(result.rows[23].closed_ms, 120 * MINUTE);
        assert_eq!(result.rows[23].secondary_signal, Some(1.0));
        assert_eq!(result.rows[23].combined_signal, Some(1.0));
        assert_eq!(result.rows[24].secondary_signal, Some(1.0));
        assert_eq!(result.rows[25].secondary_signal, Some(1.0));
        assert_eq!(result.rows[26].secondary_signal, None); // 15m old, stale.
        assert_eq!(result.rows[35].closed_ms, 180 * MINUTE);
        assert_eq!(result.rows[35].secondary_signal, Some(0.0));
        assert_eq!(result.rows[35].combined_signal, Some(0.0));
    }

    #[test]
    fn final_closed_bar_is_eligible_with_exactly_two_ema_hours() {
        let primary = candles(&[101.0; 24], 5 * MINUTE);
        let secondary = candles(&[100.0, 200.0], 60 * MINUTE);
        let result = evaluate_joint_graph(
            range(24, 5),
            &primary,
            &primary_graph(),
            range(2, 60),
            &secondary,
            &secondary_graph(),
            ClosedJoinPolicy::ExactClosed,
            SeriesOp::And,
        )
        .unwrap();
        assert_eq!(result.rows[22].secondary_signal, None);
        assert_eq!(result.rows[23].closed_ms, 120 * MINUTE);
        assert_eq!(result.rows[23].secondary_signal, Some(1.0));
        assert_eq!(result.rows[23].combined_signal, Some(1.0));
    }

    #[test]
    fn one_closed_bar_is_enough_for_a_stateless_boolean_feature() {
        let primary = candles(&[101.0], 5 * MINUTE);
        let secondary = candles(&[100.0], 5 * MINUTE);
        let result = evaluate_joint_graph(
            range(1, 5),
            &primary,
            &primary_graph(),
            range(1, 5),
            &secondary,
            &primary_graph(),
            ClosedJoinPolicy::ExactClosed,
            SeriesOp::And,
        )
        .unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].combined_signal, Some(1.0));
    }

    #[test]
    fn future_hour_and_future_primary_suffix_cannot_change_past_projection() {
        let mut primary = candles(&[101.0; 40], 5 * MINUTE);
        let mut secondary = candles(&[100.0, 200.0, 100.0], 60 * MINUTE);
        let baseline = evaluate_joint_graph(
            range(40, 5),
            &primary,
            &primary_graph(),
            range(3, 60),
            &secondary,
            &secondary_graph(),
            asof(10),
            SeriesOp::And,
        )
        .unwrap();
        primary[25].close = Some(1_000_000.0);
        secondary[2].close = Some(1_000_000.0);
        let altered = evaluate_joint_graph(
            range(40, 5),
            &primary,
            &primary_graph(),
            range(3, 60),
            &secondary,
            &secondary_graph(),
            asof(10),
            SeriesOp::And,
        )
        .unwrap();
        assert_eq!(&baseline.rows[..23], &altered.rows[..23]);
        assert_ne!(baseline.rows[35], altered.rows[35]);
    }

    #[test]
    fn missing_latest_hour_blocks_the_older_known_signal_without_backtracking() {
        let primary = candles(&[101.0; 40], 5 * MINUTE);
        let mut secondary = candles(&[100.0, 200.0, 100.0], 60 * MINUTE);
        secondary[2].close = None;
        let result = evaluate_joint_graph(
            range(40, 5),
            &primary,
            &primary_graph(),
            range(3, 60),
            &secondary,
            &secondary_graph(),
            asof(10),
            SeriesOp::And,
        )
        .unwrap();
        assert_eq!(result.rows[24].secondary_signal, Some(1.0));
        assert_eq!(result.rows[35].secondary_signal, None);
        assert_eq!(result.rows[35].combined_signal, None);
        assert_eq!(
            result.rows[35].secondary_gap,
            Some(ClosedJoinGap::MissingSourceValue)
        );
    }

    #[test]
    fn rejects_non_boolean_targets_flat_on_missing_and_grid_mismatch() {
        let primary = candles(&[101.0; 40], 5 * MINUTE);
        let secondary = candles(&[100.0, 200.0, 100.0], 60 * MINUTE);
        let mut secondary_graph = secondary_graph();
        secondary_graph.target_if_true = -1;
        assert_eq!(
            evaluate_joint_graph(
                range(40, 5),
                &primary,
                &primary_graph(),
                range(3, 60),
                &secondary,
                &secondary_graph,
                asof(10),
                SeriesOp::And,
            )
            .unwrap_err(),
            "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED"
        );
        secondary_graph.target_if_true = 1;
        secondary_graph.missing = MissingSignalPolicy::Flat;
        assert_eq!(
            evaluate_joint_graph(
                range(40, 5),
                &primary,
                &primary_graph(),
                range(3, 60),
                &secondary,
                &secondary_graph,
                asof(10),
                SeriesOp::And,
            )
            .unwrap_err(),
            "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED"
        );
        secondary_graph.missing = MissingSignalPolicy::Hold;
        let mut forged_primary = primary;
        forged_primary[3].timestamp_ms += 1;
        assert_eq!(
            evaluate_joint_graph(
                range(40, 5),
                &forged_primary,
                &primary_graph(),
                range(3, 60),
                &secondary,
                &secondary_graph,
                asof(10),
                SeriesOp::And,
            )
            .unwrap_err(),
            "JOINT_GRAPH_NATIVE_GRID_MISMATCH"
        );
    }
}
