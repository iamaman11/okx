//! Research-only, typed bridge from a causal composition to position intent.
//! A projection is evidence, never financial authority or an exchange order.
use okx_analysis::query_plan::{
    CausalGraphStream, CheckedComposition, ClosedBar, CompositionAdmissionError, CompositionValues,
    SeriesOp, SeriesSource, Unit,
};
pub use okx_analysis::query_plan::{
    GRAPH_SIGNAL_VERSION, GraphAction, GraphPosition, GraphSignalSpec, MissingSignalPolicy,
};

pub struct CheckedGraphSignal {
    graph: CheckedComposition,
    signal_step: String,
    targets: [GraphPosition; 2],
    missing: MissingSignalPolicy,
    warmup_bars: usize,
}

/// A read-only Research observation at the last closed candle, not an order
/// or permission to place one. `signal_known` is false when a causal source
/// was missing: a configured `Hold` and an explicit `Flat` remain distinct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedGraphProjection {
    pub action: GraphAction,
    pub signal_known: bool,
    pub last_closed_ms: i64,
    pub observed_bars: usize,
    pub warmup_bars: usize,
}

/// A historical closed-bar prefix is either still warming up or has one
/// descriptive Research decision. `Warmup` must not be interpreted as an
/// observed Hold, a Flat target or permission to trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosedGraphReplayState {
    Warmup,
    Decision {
        action: GraphAction,
        signal_known: bool,
    },
}

/// Native timestamp from the immutable source bar. For pinned datasets this
/// denotes UTC candle *open*, not proven venue-publication or decision time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedGraphReplayRow {
    pub bar_time_ms: i64,
    pub observed_bars: usize,
    pub state: ClosedGraphReplayState,
}

/// A single, bounded Research-only interpretation of an immutable sequence
/// of finalised candles. One checked graph and one Strategy Core stream own
/// every action, independently of whether bars are supplied at once, one at
/// a time, or reconstructed from the same historical prefix after restart.
/// This object has no clock, source acquisition, database or trading effects.
pub struct ClosedGraphReplayStream {
    checked: CheckedGraphSignal,
    stream: CausalGraphStream,
    declared_bars: usize,
}

impl ClosedGraphReplayStream {
    pub fn new(spec: &GraphSignalSpec, declared_bars: usize) -> Result<Self, String> {
        Self::new_typed(spec, declared_bars).map_err(Into::into)
    }

    pub fn new_typed(
        spec: &GraphSignalSpec,
        declared_bars: usize,
    ) -> Result<Self, CompositionAdmissionError> {
        if !(1..=10_000).contains(&declared_bars) {
            return Err("graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE".into());
        }
        // The same versioned graph, causal-source and future-label checks as
        // batch replay are performed once, not for each incoming prefix.
        let checked = CheckedGraphSignal::compile_typed(spec.clone(), declared_bars as u64)?;
        let stream = CausalGraphStream::new_typed(checked.graph())?;
        Ok(Self {
            checked,
            stream,
            declared_bars,
        })
    }

    /// Validate before invoking Strategy Core so an invalid, duplicate or
    /// out-of-order input cannot consume a bar or advance any rolling window.
    pub fn on_closed_bar(&mut self, bar: ClosedBar) -> Result<ClosedGraphReplayRow, String> {
        let observed_bars = self.processed_bars();
        if observed_bars >= self.declared_bars {
            return Err("graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE".into());
        }
        validate_one_closed_bar(bar, self.stream.last_timestamp_ms())?;
        let values = self.stream.on_closed_bar(bar)?;
        let state = if observed_bars + 1 < self.checked.warmup_bars() {
            ClosedGraphReplayState::Warmup
        } else {
            let signal_known = values
                .get(&self.checked.signal_step)
                .and_then(|(signal, _)| *signal)
                .is_some();
            ClosedGraphReplayState::Decision {
                action: self.checked.target(&values)?,
                signal_known,
            }
        };
        Ok(ClosedGraphReplayRow {
            bar_time_ms: bar.timestamp_ms,
            observed_bars: observed_bars + 1,
            state,
        })
    }

    /// No serialized mutable graph state and no second durable owner: a
    /// verified, immutable prefix reconstructs the same bounded kernel in
    /// O(prefix length). Future bars then advance this instance normally.
    pub fn restore_from_history(
        spec: &GraphSignalSpec,
        declared_bars: usize,
        history: &[ClosedBar],
    ) -> Result<Self, String> {
        if history.len() > declared_bars {
            return Err("graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE".into());
        }
        if !history.is_empty() {
            validate_closed_bars(history)?;
        }
        let mut replay = Self::new(spec, declared_bars)?;
        for &bar in history {
            replay.on_closed_bar(bar)?;
        }
        Ok(replay)
    }

    pub fn processed_bars(&self) -> usize {
        usize::try_from(self.stream.processed_bars()).expect("validated replay bar bound")
    }

    pub fn operation_count(&self) -> u64 {
        self.stream.operation_count()
    }
}

/// Pure deterministic Research projection of a bounded, ordered closed-bar
/// snapshot. The same compiler and streaming evaluator drive full graph
/// replay; no financial engine, stateful job, exchange send or SQL is involved.
/// Missing physical values remain missing rather than being silently filled.
pub fn project_graph_closed(
    spec: &GraphSignalSpec,
    bars: &[ClosedBar],
) -> Result<ClosedGraphProjection, String> {
    project_graph_closed_typed(spec, bars).map_err(Into::into)
}

pub fn project_graph_closed_typed(
    spec: &GraphSignalSpec,
    bars: &[ClosedBar],
) -> Result<ClosedGraphProjection, CompositionAdmissionError> {
    validate_closed_bars(bars)?;
    let (checked, stream) = compiled_graph_closed_typed(spec, bars.len() as u64)?;
    Ok(project_graph_stream(&checked, stream, bars)?)
}

/// An admitted graph and its matched stream, prepared before acquiring bars.
pub struct ClosedGraphProjectionEvaluator {
    checked: CheckedGraphSignal,
    stream: CausalGraphStream,
    max_bars: u64,
}

impl ClosedGraphProjectionEvaluator {
    pub fn new(checked: CheckedGraphSignal) -> Result<Self, String> {
        Self::new_typed(checked).map_err(Into::into)
    }

    pub fn new_typed(checked: CheckedGraphSignal) -> Result<Self, CompositionAdmissionError> {
        let max_bars = checked.graph().estimated_cells() / checked.graph().steps().len() as u64;
        let stream = closed_projection_stream(&checked, max_bars)?;
        Ok(Self {
            checked,
            stream,
            max_bars,
        })
    }

    pub fn project(self, bars: &[ClosedBar]) -> Result<ClosedGraphProjection, String> {
        validate_closed_bars(bars)?;
        let count = bars.len() as u64;
        if count > self.max_bars {
            return Err("graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE".into());
        }
        check_projection_warmup(&self.checked, count)?;
        project_graph_stream(&self.checked, self.stream, bars)
    }
}

fn project_graph_stream(
    checked: &CheckedGraphSignal,
    mut stream: CausalGraphStream,
    bars: &[ClosedBar],
) -> Result<ClosedGraphProjection, String> {
    let mut latest = None;
    for bar in bars {
        latest = Some(stream.on_closed_bar(*bar)?);
    }
    let latest = latest.expect("nonempty closed-bar snapshot");
    let signal_known = latest
        .get(&checked.signal_step)
        .and_then(|(signal, _)| *signal)
        .is_some();
    Ok(ClosedGraphProjection {
        action: checked.target(&latest)?,
        signal_known,
        last_closed_ms: bars.last().expect("validated nonempty bars").timestamp_ms,
        observed_bars: bars.len(),
        warmup_bars: checked.warmup_bars(),
    })
}

/// Evaluate every historical prefix with one compilation and one streaming
/// pass. A prefix before the graph's causal warmup is typed Unknown/Warmup;
/// once eligible, an absent signal still preserves the declared Hold/Flat
/// policy with `signal_known=false`. No future bar is read for an earlier row.
pub fn replay_graph_closed(
    spec: &GraphSignalSpec,
    bars: &[ClosedBar],
) -> Result<Vec<ClosedGraphReplayRow>, String> {
    replay_graph_closed_typed(spec, bars).map_err(Into::into)
}

pub fn replay_graph_closed_typed(
    spec: &GraphSignalSpec,
    bars: &[ClosedBar],
) -> Result<Vec<ClosedGraphReplayRow>, CompositionAdmissionError> {
    validate_closed_bars(bars)?;
    // Both historical IPC batch replay and caller-owned incremental replay
    // use exactly one per-bar action interpreter, with no business JSON hop.
    let mut stream = ClosedGraphReplayStream::new_typed(spec, bars.len())?;
    let mut rows = Vec::with_capacity(bars.len());
    for &bar in bars {
        rows.push(stream.on_closed_bar(bar)?);
    }
    Ok(rows)
}

fn validate_closed_bars(bars: &[ClosedBar]) -> Result<(), String> {
    if bars.is_empty() || bars.len() > 10_000 {
        return Err("graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE".into());
    }
    let mut previous_ms = None;
    for bar in bars {
        validate_one_closed_bar(*bar, previous_ms)?;
        previous_ms = Some(bar.timestamp_ms);
    }
    Ok(())
}

fn validate_one_closed_bar(bar: ClosedBar, previous_ms: Option<i64>) -> Result<(), String> {
    if bar.timestamp_ms <= 0 {
        return Err("graph_signal:INVALID_CLOSED_TIMESTAMP".into());
    }
    if previous_ms.is_some_and(|previous| bar.timestamp_ms <= previous) {
        return Err("graph_signal:CLOSED_BAR_NOT_MONOTONIC".into());
    }
    if [bar.open, bar.high, bar.low, bar.close]
        .into_iter()
        .flatten()
        .any(|value| !value.is_finite() || value <= 0.0)
        || bar
            .volume
            .is_some_and(|volume| !volume.is_finite() || volume < 0.0)
    {
        return Err("graph_signal:INVALID_CLOSED_OHLCV".into());
    }
    Ok(())
}

impl CheckedGraphSignal {
    pub fn compile(spec: GraphSignalSpec, total_bars: u64) -> Result<Self, String> {
        Self::compile_typed(spec, total_bars).map_err(Into::into)
    }

    pub fn compile_typed(
        spec: GraphSignalSpec,
        total_bars: u64,
    ) -> Result<Self, CompositionAdmissionError> {
        if spec.version != GRAPH_SIGNAL_VERSION {
            return Err("graph_signal.version:UNSUPPORTED".into());
        }
        // Validate the legacy v1 numeric recipe once, then carry only closed
        // target variants through the streaming decision and replay owners.
        let targets = [
            GraphPosition::try_from(spec.target_if_false)
                .map_err(|_| "graph_signal:INVALID_TARGET_POSITION")?,
            GraphPosition::try_from(spec.target_if_true)
                .map_err(|_| "graph_signal:INVALID_TARGET_POSITION")?,
        ];
        // A future-return label is an outcome, not a causal decision input.
        // Reject even an unused label so a strategy cannot hide leakage in
        // its declared fingerprint or later change result_steps to activate it.
        if spec
            .graph
            .steps
            .iter()
            .any(|step| step.op == SeriesOp::ForwardReturnLabel)
        {
            return Err("graph_signal:FORWARD_LABEL_FORBIDDEN".into());
        }
        if !spec.graph.result_steps.contains(&spec.signal_step) {
            return Err("graph_signal:UNPROJECTED_SIGNAL".into());
        }
        let checked = CheckedComposition::compile_typed(spec.graph, total_bars)?;
        Ok(Self::from_checked_targets(
            checked,
            spec.signal_step,
            targets,
            spec.missing,
        )?)
    }

    /// Admit a resolved projected step on a graph produced by the single
    /// Strategy Core compiler, without expanding or compiling it again.
    pub fn from_checked(
        graph: CheckedComposition,
        signal_step: String,
        target_if_false: i8,
        target_if_true: i8,
        missing: MissingSignalPolicy,
    ) -> Result<Self, String> {
        let targets = [
            GraphPosition::try_from(target_if_false)
                .map_err(|_| "graph_signal:INVALID_TARGET_POSITION")?,
            GraphPosition::try_from(target_if_true)
                .map_err(|_| "graph_signal:INVALID_TARGET_POSITION")?,
        ];
        if graph
            .steps()
            .iter()
            .any(|step| step.step.op == SeriesOp::ForwardReturnLabel)
        {
            return Err("graph_signal:FORWARD_LABEL_FORBIDDEN".into());
        }
        if !graph.result_steps().contains(&signal_step) {
            return Err("graph_signal:UNPROJECTED_SIGNAL".into());
        }
        Self::from_checked_targets(graph, signal_step, targets, missing)
    }

    fn from_checked_targets(
        checked: CheckedComposition,
        signal_step: String,
        targets: [GraphPosition; 2],
        missing: MissingSignalPolicy,
    ) -> Result<Self, String> {
        let output = checked
            .steps()
            .iter()
            .find(|step| step.step.id == signal_step)
            .ok_or("graph_signal:UNKNOWN_SIGNAL_STEP")?;
        if !matches!(output.unit, Unit::Boolean | Unit::Event) {
            return Err("graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT".into());
        }
        let warmup_bars = checked.causal_projection_warmup_bars(&signal_step)?;
        Ok(CheckedGraphSignal {
            graph: checked,
            signal_step,
            targets,
            missing,
            warmup_bars,
        })
    }
}

pub(crate) fn compiled_graph(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(CheckedGraphSignal, CausalGraphStream), String> {
    compiled_graph_typed(spec, total_bars).map_err(Into::into)
}

fn compiled_graph_typed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(CheckedGraphSignal, CausalGraphStream), CompositionAdmissionError> {
    let (checked, stream) = compiled_graph_closed_typed(spec, total_bars)?;
    // A next-open backtest needs a *following* execution bar. A descriptive
    // closed-bar projection instead can inspect the final completed bar.
    if total_bars <= checked.warmup_bars() as u64 {
        return Err("graph_signal:INSUFFICIENT_BARS_FOR_WARMUP".into());
    }
    Ok((checked, stream))
}

/// Compile the same Strategy Core graph for a descriptive completed-bar
/// result. Unlike next-open replay, there is no need to reserve another bar
/// after the final eligible signal; all future-labels remain forbidden.
pub(crate) fn compiled_graph_closed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(CheckedGraphSignal, CausalGraphStream), String> {
    compiled_graph_closed_typed(spec, total_bars).map_err(Into::into)
}

fn compiled_graph_closed_typed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(CheckedGraphSignal, CausalGraphStream), CompositionAdmissionError> {
    let checked = CheckedGraphSignal::compile_typed(spec.clone(), total_bars)?;
    let stream = closed_projection_stream(&checked, total_bars)?;
    Ok((checked, stream))
}

fn closed_projection_stream(
    checked: &CheckedGraphSignal,
    total_bars: u64,
) -> Result<CausalGraphStream, CompositionAdmissionError> {
    // Admission-time proof that this graph has no unimplemented or unavailable
    // source/operator. Source acquisition is not allowed before this check.
    let stream = CausalGraphStream::new_typed(checked.graph())?;
    check_projection_warmup(checked, total_bars)?;
    Ok(stream)
}

fn check_projection_warmup(checked: &CheckedGraphSignal, total_bars: u64) -> Result<(), String> {
    if total_bars < checked.warmup_bars() as u64 {
        return Err("graph_signal:INSUFFICIENT_BARS_FOR_WARMUP".into());
    }
    Ok(())
}

/// Validate the complete causal graph without reading market data or creating
/// a research job. Returns the minimum valid score_start index.
pub fn preflight_graph(spec: &GraphSignalSpec, total_bars: u64) -> Result<usize, String> {
    Ok(preflight_graph_sources(spec, total_bars)?.0)
}

/// Return the projected physical candle ports alongside graph warmup. The
/// same checked graph that drives execution determines source admission; no
/// duplicated Research-only source registry or speculative venue read exists.
pub fn preflight_graph_sources(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(usize, Vec<SeriesSource>), String> {
    preflight_graph_sources_typed(spec, total_bars).map_err(Into::into)
}

pub fn preflight_graph_sources_typed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(usize, Vec<SeriesSource>), CompositionAdmissionError> {
    let (checked, _) = compiled_graph_typed(spec, total_bars)?;
    Ok((checked.warmup_bars(), physical_graph_sources(&checked)))
}

/// Same checked physical ports and graph compiler, but allow a valid signal
/// on the last closed bar in a descriptive Research study. This makes EMA2
/// on exactly two hours usable without pretending a third next-open exists.
pub fn preflight_graph_sources_closed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(usize, Vec<SeriesSource>), String> {
    preflight_graph_sources_closed_typed(spec, total_bars).map_err(Into::into)
}

pub fn preflight_graph_sources_closed_typed(
    spec: &GraphSignalSpec,
    total_bars: u64,
) -> Result<(usize, Vec<SeriesSource>), CompositionAdmissionError> {
    let (checked, _) = compiled_graph_closed_typed(spec, total_bars)?;
    Ok((checked.warmup_bars(), physical_graph_sources(&checked)))
}

fn physical_graph_sources(checked: &CheckedGraphSignal) -> Vec<SeriesSource> {
    okx_analysis::query_plan::SERIES_SOURCES
        .into_iter()
        .filter(|source| checked.graph().uses_source(source.as_str()))
        .collect()
}

impl CheckedGraphSignal {
    pub fn graph(&self) -> &CheckedComposition {
        &self.graph
    }

    pub fn warmup_bars(&self) -> usize {
        self.warmup_bars
    }

    /// Pure interpretation of a previously validated closed-bar projection.
    /// Hold is an explicit no-order decision: missing data must not fabricate
    /// an executable Flat target unless the recipe opts in to that policy.
    /// The replay executor still owns money, next-open fills, costs and risk.
    pub fn target(&self, values: &CompositionValues) -> Result<GraphAction, String> {
        let (signal, unit) = values
            .get(&self.signal_step)
            .ok_or("graph_signal:PROJECTION_MISSING")?;
        if !matches!(unit, Unit::Boolean | Unit::Event) {
            return Err("graph_signal:PROJECTION_UNIT_MISMATCH".into());
        }
        match signal {
            Some(0.0) => Ok(GraphAction::SetTarget(self.targets[0])),
            Some(1.0) => Ok(GraphAction::SetTarget(self.targets[1])),
            None => Ok(match self.missing {
                MissingSignalPolicy::Hold => GraphAction::Hold,
                MissingSignalPolicy::Flat => GraphAction::SetTarget(GraphPosition::Flat),
            }),
            _ => Err("graph_signal:INVALID_BOOLEAN_OBSERVATION".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_analysis::query_plan::COMPOSITION_VERSION;

    fn closed(time: i64, close: Option<f64>) -> ClosedBar {
        ClosedBar {
            timestamp_ms: time,
            open: close,
            high: close,
            low: close,
            close,
            volume: Some(1.0),
        }
    }

    fn spec() -> GraphSignalSpec {
        GraphSignalSpec {
            version: GRAPH_SIGNAL_VERSION.into(),
            graph: serde_json::from_value(serde_json::json!({
                "version":COMPOSITION_VERSION,
                "steps":[
                    {"id":"return","op":"returns_series","input":"close"},
                    {"id":"buy","op":"greater_than","input":"return","threshold":0.0}
                ],
                "result_steps":["buy"]
            }))
            .unwrap(),
            signal_step: "buy".into(),
            target_if_true: 1,
            target_if_false: 0,
            missing: MissingSignalPolicy::Hold,
        }
    }

    #[test]
    fn closed_projection_reuses_causal_stream_without_next_open_or_finance() {
        let bars = [
            closed(1_000, Some(100.0)),
            closed(2_000, Some(110.0)),
            closed(3_000, Some(90.0)),
        ];
        let first = project_graph_closed(&spec(), &bars[..2]).unwrap();
        assert_eq!(first.action, GraphAction::SetTarget(GraphPosition::Long));
        assert!(first.signal_known);
        assert_eq!(first.last_closed_ms, 2_000);
        assert_eq!(first.observed_bars, 2);
        assert_eq!(first.warmup_bars, 2);

        let all = project_graph_closed(&spec(), &bars).unwrap();
        assert_eq!(all.action, GraphAction::SetTarget(GraphPosition::Flat));
        assert!(all.signal_known);
        assert_eq!(all.last_closed_ms, 3_000);
        assert_eq!(first, project_graph_closed(&spec(), &bars[..2]).unwrap());
    }

    #[test]
    fn closed_replay_matches_each_eligible_prefix_projection() {
        let bars = [
            closed(1_000, Some(100.0)),
            closed(2_000, Some(110.0)),
            closed(3_000, Some(90.0)),
            closed(4_000, Some(120.0)),
            closed(5_000, Some(121.0)),
        ];
        let rows = replay_graph_closed(&spec(), &bars).unwrap();
        assert_eq!(rows.len(), bars.len());
        assert_eq!(rows[0].state, ClosedGraphReplayState::Warmup);
        assert_eq!(rows[0].bar_time_ms, 1_000);
        assert_eq!(rows[0].observed_bars, 1);
        assert_eq!(
            rows[1].state,
            ClosedGraphReplayState::Decision {
                action: GraphAction::SetTarget(GraphPosition::Long),
                signal_known: true,
            }
        );
        assert_eq!(
            rows[2].state,
            ClosedGraphReplayState::Decision {
                action: GraphAction::SetTarget(GraphPosition::Flat),
                signal_known: true,
            }
        );
        for observed in 2..=bars.len() {
            let prefix = project_graph_closed(&spec(), &bars[..observed]).unwrap();
            let row = rows[observed - 1];
            assert_eq!(row.bar_time_ms, prefix.last_closed_ms);
            assert_eq!(row.observed_bars, prefix.observed_bars);
            assert_eq!(
                row.state,
                ClosedGraphReplayState::Decision {
                    action: prefix.action,
                    signal_known: prefix.signal_known,
                },
                "prefix {observed}"
            );
        }
    }

    #[test]
    fn closed_stream_batch_prefix_and_restored_suffix_are_identical() {
        let bars = [
            closed(1_000, Some(100.0)),
            closed(2_000, Some(110.0)),
            closed(3_000, None),
            closed(4_000, Some(95.0)),
            closed(5_000, Some(105.0)),
            closed(6_000, None),
        ];
        for missing in [MissingSignalPolicy::Hold, MissingSignalPolicy::Flat] {
            let mut recipe = spec();
            recipe.missing = missing;
            let batch = replay_graph_closed(&recipe, &bars).unwrap();
            let mut stream = ClosedGraphReplayStream::new(&recipe, bars.len()).unwrap();
            let stepwise = bars
                .iter()
                .map(|&bar| stream.on_closed_bar(bar).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(stepwise, batch);
            assert_eq!(stream.processed_bars(), bars.len());
            assert_eq!(
                stream.operation_count(),
                bars.len() as u64 * recipe.graph.steps.len() as u64
            );

            let split = 3;
            let mut restarted =
                ClosedGraphReplayStream::restore_from_history(&recipe, bars.len(), &bars[..split])
                    .unwrap();
            assert_eq!(restarted.processed_bars(), split);
            let resumed = bars[split..]
                .iter()
                .map(|&bar| restarted.on_closed_bar(bar).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(resumed.as_slice(), &batch[split..]);
            assert_eq!(restarted.operation_count(), stream.operation_count());
            for index in 2..=bars.len() {
                let expected = project_graph_closed(&recipe, &bars[..index]).unwrap();
                let actual = batch[index - 1];
                assert_eq!(actual.observed_bars, expected.observed_bars);
                assert_eq!(actual.bar_time_ms, expected.last_closed_ms);
                assert_eq!(
                    actual.state,
                    ClosedGraphReplayState::Decision {
                        action: expected.action,
                        signal_known: expected.signal_known,
                    }
                );
            }
        }
    }

    #[test]
    fn closed_stream_rejected_bars_do_not_mutate_state_and_work_is_linear() {
        let recipe = spec();
        assert_eq!(
            ClosedGraphReplayStream::new(&recipe, 0).err().unwrap(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        assert_eq!(
            ClosedGraphReplayStream::new(&recipe, 10_001).err().unwrap(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        let first = closed(1_000, Some(100.0));
        let second = closed(2_000, Some(110.0));
        let mut stream = ClosedGraphReplayStream::new(&recipe, 2).unwrap();
        assert_eq!(
            stream.on_closed_bar(first).unwrap().state,
            ClosedGraphReplayState::Warmup
        );
        let checkpoint = stream.operation_count();
        assert_eq!(
            stream.on_closed_bar(first).unwrap_err(),
            "graph_signal:CLOSED_BAR_NOT_MONOTONIC"
        );
        assert_eq!(
            stream.on_closed_bar(closed(0, Some(100.0))).unwrap_err(),
            "graph_signal:INVALID_CLOSED_TIMESTAMP"
        );
        assert_eq!(
            stream
                .on_closed_bar(closed(2_000, Some(f64::NAN)))
                .unwrap_err(),
            "graph_signal:INVALID_CLOSED_OHLCV"
        );
        assert_eq!(stream.processed_bars(), 1);
        assert_eq!(stream.operation_count(), checkpoint);
        assert_eq!(
            stream.on_closed_bar(second).unwrap().state,
            ClosedGraphReplayState::Decision {
                action: GraphAction::SetTarget(GraphPosition::Long),
                signal_known: true,
            }
        );
        assert_eq!(
            stream
                .on_closed_bar(closed(3_000, Some(120.0)))
                .unwrap_err(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        assert_eq!(stream.processed_bars(), 2);
        assert_eq!(
            ClosedGraphReplayStream::restore_from_history(&recipe, 1, &[first, second])
                .err()
                .unwrap(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        assert_eq!(
            ClosedGraphReplayStream::restore_from_history(&recipe, 2, &[])
                .unwrap()
                .processed_bars(),
            0
        );

        let mut observed = Vec::new();
        for length in [1_000, 2_000, 4_000, 10_000] {
            let mut kernel = ClosedGraphReplayStream::new(&recipe, 10_000).unwrap();
            for index in 1..=length {
                kernel
                    .on_closed_bar(closed(i64::from(index), Some(100.0)))
                    .unwrap();
            }
            let operations = kernel.operation_count();
            assert_eq!(operations, length as u64 * recipe.graph.steps.len() as u64);
            observed.push(operations);
        }
        assert_eq!(observed[1], 2 * observed[0]);
        assert_eq!(observed[2], 2 * observed[1]);
        assert_eq!(observed[3], 10 * observed[0]);
    }

    #[test]
    fn closed_replay_is_causal_when_future_suffix_is_replaced() {
        let bars = [
            closed(1_000, Some(100.0)),
            closed(2_000, Some(120.0)),
            closed(3_000, Some(110.0)),
            closed(4_000, Some(105.0)),
            closed(5_000, Some(130.0)),
            closed(6_000, Some(90.0)),
        ];
        let first = replay_graph_closed(&spec(), &bars).unwrap();
        let mut changed_future = bars;
        changed_future[4] = closed(5_000, Some(1.0));
        changed_future[5] = closed(6_000, Some(1_000_000.0));
        let second = replay_graph_closed(&spec(), &changed_future).unwrap();
        assert_eq!(&first[..4], &second[..4]);
        // A replay of exactly that prefix must also agree, independently of
        // the longer invocation's total_bars compiler budget.
        assert_eq!(
            &first[..4],
            replay_graph_closed(&spec(), &bars[..4]).unwrap().as_slice()
        );
        assert_ne!(first[4].state, second[4].state);
    }

    #[test]
    fn closed_replay_distinguishes_warmup_and_missing_hold_from_explicit_flat() {
        let bars = [
            closed(1_000, Some(100.0)),
            closed(2_000, None),
            closed(3_000, Some(120.0)),
            closed(4_000, None),
        ];
        let held = replay_graph_closed(&spec(), &bars).unwrap();
        assert_eq!(held[0].state, ClosedGraphReplayState::Warmup);
        for row in &held[1..] {
            assert_eq!(
                row.state,
                ClosedGraphReplayState::Decision {
                    action: GraphAction::Hold,
                    signal_known: false,
                }
            );
        }
        let mut explicit_flat = spec();
        explicit_flat.missing = MissingSignalPolicy::Flat;
        let flattened = replay_graph_closed(&explicit_flat, &bars).unwrap();
        assert_eq!(flattened[0].state, ClosedGraphReplayState::Warmup);
        for row in &flattened[1..] {
            assert_eq!(
                row.state,
                ClosedGraphReplayState::Decision {
                    action: GraphAction::SetTarget(GraphPosition::Flat),
                    signal_known: false,
                }
            );
        }
    }

    #[test]
    fn closed_replay_accepts_only_bounded_valid_snapshots_and_valid_graphs() {
        assert_eq!(
            replay_graph_closed(&spec(), &[]).unwrap_err(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        let single = [closed(1_000, Some(100.0))];
        assert_eq!(
            replay_graph_closed(&spec(), &single).unwrap(),
            vec![ClosedGraphReplayRow {
                bar_time_ms: 1_000,
                observed_bars: 1,
                state: ClosedGraphReplayState::Warmup,
            }]
        );
        let bounded = (1..=10_000)
            .map(|index| closed(i64::from(index) * 1_000, Some(100.0)))
            .collect::<Vec<_>>();
        assert_eq!(
            replay_graph_closed(&spec(), &bounded).unwrap().len(),
            10_000
        );
        let mut too_many = bounded;
        too_many.push(closed(10_001_000, Some(100.0)));
        assert_eq!(
            replay_graph_closed(&spec(), &too_many).unwrap_err(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );

        let valid = [closed(1_000, Some(100.0)), closed(2_000, Some(110.0))];
        let mut duplicate = valid;
        duplicate[1].timestamp_ms = 1_000;
        assert_eq!(
            replay_graph_closed(&spec(), &duplicate).unwrap_err(),
            "graph_signal:CLOSED_BAR_NOT_MONOTONIC"
        );
        let mut invalid = valid;
        invalid[0].timestamp_ms = 0;
        assert_eq!(
            replay_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_TIMESTAMP"
        );
        invalid = valid;
        invalid[1].close = Some(f64::NAN);
        assert_eq!(
            replay_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_OHLCV"
        );
        invalid = valid;
        invalid[1].volume = Some(-1.0);
        assert_eq!(
            replay_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_OHLCV"
        );
        let mut future_label = spec();
        future_label.graph.steps.push(
            serde_json::from_value(serde_json::json!({
                "id":"leak", "op":"forward_return_label", "input":"close",
                "when":"buy", "period":2
            }))
            .unwrap(),
        );
        assert_eq!(
            replay_graph_closed(&future_label, &valid).unwrap_err(),
            "graph_signal:FORWARD_LABEL_FORBIDDEN"
        );
    }

    #[test]
    fn closed_projection_exposes_unknown_without_faking_an_observation() {
        let bars = [closed(1_000, Some(100.0)), closed(2_000, None)];
        let unknown = project_graph_closed(&spec(), &bars).unwrap();
        assert_eq!(unknown.action, GraphAction::Hold);
        assert!(!unknown.signal_known);

        let mut explicit_flat = spec();
        explicit_flat.missing = MissingSignalPolicy::Flat;
        let projected = project_graph_closed(&explicit_flat, &bars).unwrap();
        assert_eq!(
            projected.action,
            GraphAction::SetTarget(GraphPosition::Flat)
        );
        // The policy is explicit, but the last Boolean observation is still
        // missing. Diagnostic consumers may classify it as unknown.
        assert!(!projected.signal_known);
    }

    #[test]
    fn closed_projection_rejects_bad_snapshots_and_warmup() {
        let valid = [closed(1_000, Some(100.0)), closed(2_000, Some(110.0))];
        assert_eq!(
            project_graph_closed(&spec(), &[]).unwrap_err(),
            "graph_signal:CLOSED_BARS_COUNT_OUT_OF_RANGE"
        );
        assert_eq!(
            project_graph_closed(&spec(), &valid[..1]).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        let mut duplicate = valid;
        duplicate[1].timestamp_ms = duplicate[0].timestamp_ms;
        assert_eq!(
            project_graph_closed(&spec(), &duplicate).unwrap_err(),
            "graph_signal:CLOSED_BAR_NOT_MONOTONIC"
        );
        let mut invalid = valid;
        invalid[0].timestamp_ms = 0;
        assert_eq!(
            project_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_TIMESTAMP"
        );
        invalid = valid;
        invalid[1].close = Some(f64::NAN);
        assert_eq!(
            project_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_OHLCV"
        );
        invalid = valid;
        invalid[1].volume = Some(-1.0);
        assert_eq!(
            project_graph_closed(&spec(), &invalid).unwrap_err(),
            "graph_signal:INVALID_CLOSED_OHLCV"
        );
    }

    #[test]
    fn causal_graph_interprets_historical_closed_bars_without_future_leakage() {
        let graph = CheckedGraphSignal::compile(spec(), 6).unwrap();
        let mut prices = vec![100.0, 110.0, 90.0, 100.0, 90.0, 120.0];
        let past = graph.graph().evaluate_at(&prices, 2);
        assert_eq!(
            graph.target(&past).unwrap(),
            GraphAction::SetTarget(GraphPosition::Flat)
        );
        let latest = graph.graph().evaluate_at(&prices, 5);
        assert_eq!(
            graph.target(&latest).unwrap(),
            GraphAction::SetTarget(GraphPosition::Long)
        );
        prices[3..].fill(1_000_000.0);
        assert_eq!(past, graph.graph().evaluate_at(&prices, 2));
        assert_eq!(
            graph
                .target(&graph.graph().evaluate_at(&prices, 0))
                .unwrap(),
            GraphAction::Hold
        );
    }

    #[test]
    fn rejects_unsafe_targets_labels_and_non_boolean_results() {
        let mut target = spec();
        target.target_if_true = 2;
        assert_eq!(
            CheckedGraphSignal::compile(target, 6).err().as_deref(),
            Some("graph_signal:INVALID_TARGET_POSITION")
        );

        let mut label = spec();
        label.graph.steps.push(
            serde_json::from_value(serde_json::json!({
                "id":"lookahead","op":"forward_return_label", "input":"close",
                "when":"buy", "period":2
            }))
            .unwrap(),
        );
        assert_eq!(
            CheckedGraphSignal::compile(label, 6).err().as_deref(),
            Some("graph_signal:FORWARD_LABEL_FORBIDDEN")
        );

        let mut numeric = spec();
        numeric.signal_step = "return".into();
        numeric.graph.result_steps.push("return".into());
        assert_eq!(
            CheckedGraphSignal::compile(numeric, 6).err().as_deref(),
            Some("graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT")
        );
    }

    #[test]
    fn missing_is_not_a_trade_unless_explicit_flat_policy_is_recorded() {
        let hold = CheckedGraphSignal::compile(spec(), 3).unwrap();
        let unknown = hold.graph().evaluate_at(&[100.0, 101.0, 102.0], 0);
        assert_eq!(hold.target(&unknown).unwrap(), GraphAction::Hold);
        let mut flatten = spec();
        flatten.missing = MissingSignalPolicy::Flat;
        assert_eq!(
            CheckedGraphSignal::compile(flatten, 3)
                .unwrap()
                .target(&unknown)
                .unwrap(),
            GraphAction::SetTarget(GraphPosition::Flat)
        );
        let mut wrong = unknown.clone();
        wrong.insert("buy".into(), (Some(0.5), Unit::Boolean));
        assert_eq!(
            hold.target(&wrong).unwrap_err(),
            "graph_signal:INVALID_BOOLEAN_OBSERVATION"
        );

        // An unknown observation is a typed Hold (not a zero target);
        // unprojected and wrong-unit observations are errors, never Hold.
        let mut missing_projection = unknown.clone();
        missing_projection.remove("buy");
        assert_eq!(
            hold.target(&missing_projection).unwrap_err(),
            "graph_signal:PROJECTION_MISSING"
        );
        let mut wrong_unit = unknown;
        wrong_unit.insert("buy".into(), (Some(1.0), Unit::Price));
        assert_eq!(
            hold.target(&wrong_unit).unwrap_err(),
            "graph_signal:PROJECTION_UNIT_MISMATCH"
        );
    }

    #[test]
    fn graph_negative_target_is_closed_short_not_undocumented_number() {
        let mut short = spec();
        short.target_if_true = -1;
        let graph = CheckedGraphSignal::compile(short, 4).unwrap();
        let rising = graph.graph().evaluate_at(&[100.0, 110.0, 90.0, 100.0], 3);
        assert_eq!(
            graph.target(&rising).unwrap(),
            GraphAction::SetTarget(GraphPosition::Short)
        );
    }

    #[test]
    fn nested_signal_warmup_is_longest_dependency_path_plus_next_open() {
        let mut nested = spec();
        nested.graph = serde_json::from_value(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[
                {"id":"r", "op":"returns_series", "input":"close"},
                {"id":"smooth", "op":"rolling_mean", "input":"r", "period":3},
                {"id":"delayed", "op":"lag", "input":"smooth", "period":2},
                {"id":"positive", "op":"greater_than", "input":"delayed", "threshold":0.0},
                {"id":"entry", "op":"rising_edge", "input":"positive"}
            ],
            "result_steps":["entry"]
        }))
        .unwrap();
        nested.signal_step = "entry".into();
        // returns:1 + rolling(3):2 + lag(2):2 + rising_edge:1
        // + next_open:1 == score_start=7
        assert_eq!(preflight_graph(&nested, 8).unwrap(), 7);
        assert_eq!(
            CheckedGraphSignal::compile(nested.clone(), 8)
                .unwrap()
                .warmup_bars(),
            7
        );
        assert_eq!(
            preflight_graph(&nested, 7).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
    }

    #[test]
    fn corrected_warmup_matches_native_closed_replay_and_next_open() {
        let mut nested = spec();
        nested.graph = serde_json::from_value(serde_json::json!({
            "version": COMPOSITION_VERSION,
            "steps":[
                {"id":"r","op":"log_returns_series","input":"close"},
                {"id":"sum","op":"rolling_sum","input":"r","period":3},
                {"id":"smooth","op":"wilder_series","input":"sum","period":4},
                {"id":"beta","op":"rolling_beta","input":"smooth","other":"r","period":30},
                {"id":"delayed","op":"lag","input":"beta","period":2},
                {"id":"signal","op":"greater_than","input":"delayed","threshold":0.0}
            ],
            "result_steps":["signal"]
        }))
        .unwrap();
        nested.signal_step = "signal".into();
        // 1 + (3-1) + (4-1) + (30-1) + 2 = 37 prior indices.
        // The 38th closed observation is eligible; replay needs a 39th bar.
        let bars = (0..39)
            .map(|index| {
                closed(
                    i64::from(index + 1) * 1_000,
                    Some(100.0 + f64::from(index % 7) * 3.0 + f64::from(index) * 0.1),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            preflight_graph_sources_closed(&nested, 37).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        assert_eq!(preflight_graph_sources_closed(&nested, 38).unwrap().0, 38);
        assert_eq!(
            preflight_graph(&nested, 38).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        assert_eq!(preflight_graph(&nested, 39).unwrap(), 38);
        let rows = replay_graph_closed(&nested, &bars).unwrap();
        assert!(
            rows[..37]
                .iter()
                .all(|row| row.state == ClosedGraphReplayState::Warmup)
        );
        assert!(matches!(
            rows[37].state,
            ClosedGraphReplayState::Decision {
                signal_known: true,
                ..
            }
        ));
        assert!(
            project_graph_closed(&nested, &bars[..38])
                .unwrap()
                .signal_known
        );
    }

    #[test]
    fn frequency_warmup_distinguishes_closed_projection_from_next_open() {
        let mut frequency = spec();
        frequency.graph = serde_json::from_value(serde_json::json!({
            "version": COMPOSITION_VERSION,
            "steps":[
                {"id":"up","op":"greater_than","input":"close","threshold":10.0},
                {"id":"frequency","op":"rolling_frequency","input":"up","period":3},
                {"id":"signal","op":"greater_than","input":"frequency","threshold":0.5}
            ],
            "result_steps":["signal"]
        }))
        .unwrap();
        frequency.signal_step = "signal".into();
        assert_eq!(
            preflight_graph_sources_closed(&frequency, 2).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        assert_eq!(preflight_graph_sources_closed(&frequency, 3).unwrap().0, 3);
        assert_eq!(
            preflight_graph(&frequency, 3).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        assert_eq!(preflight_graph(&frequency, 4).unwrap(), 3);
    }

    #[test]
    fn multiple_inputs_use_slower_warmup_and_1000_bars_cannot_score_1000_window() {
        let mut branch = spec();
        branch.graph = serde_json::from_value(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[
                {"id":"r", "op":"returns_series", "input":"close"},
                {"id":"early", "op":"greater_than", "input":"r", "threshold":0.0},
                {"id":"slow", "op":"rolling_mean", "input":"close", "period":5},
                {"id":"late", "op":"greater_than", "input":"slow", "threshold":0.0},
                {"id":"both", "op":"and", "input":"early", "other":"late"},
                {"id":"edge", "op":"rising_edge", "input":"both"}
            ],
            "result_steps":["edge"]
        }))
        .unwrap();
        branch.signal_step = "edge".into();
        assert_eq!(preflight_graph(&branch, 7).unwrap(), 6);

        let mut long = spec();
        long.graph = serde_json::from_value(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[
                {"id":"slow", "op":"rolling_mean", "input":"close", "period":1000},
                {"id":"signal", "op":"greater_than", "input":"slow", "threshold":0.0}
            ],
            "result_steps":["signal"]
        }))
        .unwrap();
        long.signal_step = "signal".into();
        assert_eq!(
            preflight_graph(&long, 1000).unwrap_err(),
            "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP"
        );
        assert_eq!(preflight_graph(&long, 1001).unwrap(), 1000);
    }

    #[test]
    fn preflight_rejects_unavailable_source_and_accepts_incremental_dispersion() {
        let mut unavailable = spec();
        for source in okx_analysis::query_plan::SERIES_SOURCES {
            if source.contract().graph_backtest_supported || source == SeriesSource::FundingRate {
                continue;
            }
            unavailable.graph.steps[0].input = source.as_str().into();
            assert_eq!(
                preflight_graph(&unavailable, 100).unwrap_err(),
                "composition.steps[0].input:SOURCE_UNAVAILABLE",
                "{}",
                source.as_str()
            );
        }
        unavailable.graph = serde_json::from_value(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[{"id":"buy","op":"greater_than","input":"funding_rate","threshold":0.0}],
            "result_steps":["buy"]
        }))
        .unwrap();
        unavailable.signal_step = "buy".into();
        assert_eq!(
            preflight_graph(&unavailable, 100).unwrap_err(),
            "composition.steps[0].input:SOURCE_UNAVAILABLE"
        );
        unavailable.graph = serde_json::from_value(serde_json::json!({
            "version":COMPOSITION_VERSION,
            "steps":[
                {"id":"return","op":"returns_series","input":"close"},
                {"id":"difference","op":"subtract_series","input":"return","other":"funding_rate"},
                {"id":"buy","op":"greater_than","input":"difference","threshold":0.0}
            ],
            "result_steps":["buy"]
        }))
        .unwrap();
        unavailable.signal_step = "buy".into();
        assert_eq!(
            preflight_graph(&unavailable, 100).unwrap_err(),
            "composition.steps[1].other:SOURCE_UNAVAILABLE"
        );
        let mut unavailable = spec();
        unavailable.graph.steps[0].input = "close".into();
        unavailable.graph.steps[0].op = SeriesOp::RollingStddev;
        unavailable.graph.steps[0].period = Some(2);
        assert_eq!(preflight_graph(&unavailable, 100).unwrap(), 2);
    }

    #[test]
    fn preflight_accepts_each_existing_causal_statistical_operator() {
        for operator in [
            SeriesOp::RollingPearson,
            SeriesOp::RollingStddev,
            SeriesOp::RollingZscore,
        ] {
            let mut graph = spec();
            // Pearson requires two ratio inputs and period >=30; the same
            // valid causal shape also exercises stddev and zscore.
            graph.graph.steps.insert(
                1,
                serde_json::from_value(serde_json::json!({
                    "id":"risk_1", "op":"rolling_mean", "input":"return", "period":30
                }))
                .unwrap(),
            );
            graph.graph.steps[1].op = operator;
            graph.graph.steps[1].other =
                (operator == SeriesOp::RollingPearson).then(|| "return".into());
            graph.graph.steps[2].input = "risk_1".into();
            assert!(preflight_graph(&graph, 100).is_ok(), "{operator:?}");
        }
    }

    #[test]
    fn native_preflight_retains_exact_unit_failure() {
        let mut graph = spec();
        graph.graph = serde_json::from_value(serde_json::json!({
            "version": COMPOSITION_VERSION,
            "steps": [{"id":"signal","op":"and","input":"close","other":"volume"}],
            "result_steps": ["signal"]
        }))
        .unwrap();
        graph.signal_step = "signal".into();
        for error in [
            preflight_graph_sources_typed(&graph, 100).unwrap_err(),
            preflight_graph_sources_closed_typed(&graph, 100).unwrap_err(),
        ] {
            let diagnostic = error.at_port(1).diagnostic().unwrap();
            let value = serde_json::to_value(diagnostic).unwrap();
            assert_eq!(value["location"]["index"], 0);
            assert_eq!(value["location"]["field"], "input");
            assert_eq!(value["reason"]["reason_code"], "UNIT_MISMATCH");
            assert_eq!(value["reason"]["expected_rule"], "boolean");
            assert_eq!(value["reason"]["actual_unit"], "price");
            assert_eq!(value["port_index"], 1);
        }
    }

    #[test]
    fn preflight_binds_only_projected_closed_candle_sources() {
        let mut spec = spec();
        spec.graph = serde_json::from_value(serde_json::json!({
            "version": COMPOSITION_VERSION,
            "steps": [
                {"id":"wide", "op":"greater_than_series", "input":"high", "other":"low"},
                {"id":"busy", "op":"greater_than", "input":"volume", "threshold":0.0},
                {"id":"signal", "op":"and", "input":"wide", "other":"busy"},
                {"id":"unused", "op":"rolling_mean", "input":"close", "period":5}
            ],
            "result_steps": ["signal"]
        }))
        .unwrap();
        spec.signal_step = "signal".into();
        let (warmup, sources) = preflight_graph_sources(&spec, 100).unwrap();
        assert_eq!(warmup, 1);
        assert_eq!(
            sources,
            vec![SeriesSource::High, SeriesSource::Low, SeriesSource::Volume]
        );
    }
}
