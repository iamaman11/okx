//! A bounded, incremental interpreter for a compiled, closed-candle causal graph.
//!
//! This module is pure: event-time admission, persistence, cancellation and
//! trading authority remain with the caller. Restoring means replaying closed
//! observations once, **without** replaying previously emitted orders.
use crate::query_plan::{
    BivariateStatistic, CheckedComposition, CompositionAdmissionError, CompositionFailure,
    CompositionFailureReason, CompositionField, CompositionValues, RollingBivariateWindow,
    RollingDispersionWindow, SeriesOp, SeriesSource,
};
use std::collections::{BTreeMap, VecDeque};

/// One finalised observation. The timestamp identifies the closed candle,
/// never the time at which a late external source happened to arrive.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ClosedBar {
    pub timestamp_ms: i64,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: Option<f64>,
    pub volume: Option<f64>,
}

impl ClosedBar {
    fn source(self, source: SeriesSource) -> Option<f64> {
        let value = match source {
            SeriesSource::Open => self.open,
            SeriesSource::High => self.high,
            SeriesSource::Low => self.low,
            SeriesSource::Close => self.close,
            SeriesSource::Volume => self.volume,
            // Sparse exchange events have no closed-candle input port.
            SeriesSource::OpenInterest | SeriesSource::FundingRate => None,
        };
        value.filter(|value| value.is_finite())
    }
}

#[derive(Debug, Clone, Copy)]
enum Input {
    Source(SeriesSource),
    Port(usize),
    Step(usize),
}

impl Input {
    fn value(self, bar: ClosedBar, ports: &[Option<f64>], columns: &[Option<f64>]) -> Option<f64> {
        match self {
            Self::Source(source) => bar.source(source),
            Self::Port(index) => ports[index],
            Self::Step(index) => columns[index],
        }
    }
}

#[derive(Debug)]
enum Memory {
    Stateless,
    Previous(Option<f64>),
    Mean(RollingMean),
    Frequency(RollingFrequency),
    Ema(RollingEma),
    Wilder(RollingWilder),
    Cooldown(CooldownGate),
    Extremum(MonotoneWindow),
    Range(MonotoneWindow, MonotoneWindow),
    Quantile(RollingQuantile),
    Dispersion(RollingDispersionWindow),
    Bivariate(RollingBivariateWindow),
    Lag(VecDeque<Option<f64>>),
}

#[derive(Debug)]
struct CompiledNode {
    input: Input,
    other: Option<Input>,
    when: Option<Input>,
    memory: Memory,
}

/// A deterministic, finite state machine: O(steps) work per bar for existing
/// incremental primitives; bounded quantiles additionally cost O(period).
/// State is O(sum of declared window lengths), with no unbounded price history.
/// Unsupported operators and non-candle sources fail at construction.
#[derive(Debug)]
pub struct CausalGraphStream {
    plan: CheckedComposition,
    nodes: Vec<CompiledNode>,
    projection: Vec<usize>,
    capacity: u64,
    requires_volume: bool,
    port_count: usize,
    seen: u64,
    last_timestamp_ms: Option<i64>,
    /// A deterministic operation counter for complexity regression tests.
    operations: u64,
}

impl CausalGraphStream {
    pub fn new(plan: &CheckedComposition) -> Result<Self, String> {
        Self::new_typed(plan).map_err(Into::into)
    }

    pub fn new_typed(plan: &CheckedComposition) -> Result<Self, CompositionAdmissionError> {
        Self::new_with_ports(plan, &[])
    }

    /// The multivariate compiler supplies the same ordered names used to
    /// infer the checked units. Only its aligned-row path can feed them.
    pub(crate) fn new_with_ports(
        plan: &CheckedComposition,
        port_names: &[&str],
    ) -> Result<Self, CompositionAdmissionError> {
        let ports = port_names
            .iter()
            .enumerate()
            .map(|(index, name)| (*name, index))
            .collect::<BTreeMap<_, _>>();
        if ports.len() != port_names.len() {
            return Err("composition.stream:DUPLICATE_PORT".into());
        }
        let mut bindings = BTreeMap::<&str, usize>::new();
        let mut nodes = Vec::with_capacity(plan.steps().len());
        for (index, checked) in plan.steps().iter().enumerate() {
            let step = &checked.step;
            let locate = |field, reason| CompositionFailure::step(index, field, reason);
            let input = resolve_input(&bindings, &ports, &step.input)
                .map_err(|reason| locate(CompositionField::Input, reason))?;
            let other = step
                .other
                .as_deref()
                .map(|name| {
                    resolve_input(&bindings, &ports, name)
                        .map_err(|reason| locate(CompositionField::Other, reason))
                })
                .transpose()?;
            // `when` is the Boolean selector of `if_else` (it remains the
            // Event selector of the non-streamable forward label elsewhere).
            let when = if step.op == SeriesOp::IfElse {
                Some(
                    resolve_input(
                        &bindings,
                        &ports,
                        step.when.as_deref().expect("checked if_else condition"),
                    )
                    .map_err(|reason| locate(CompositionField::When, reason))?,
                )
            } else {
                None
            };
            let memory = match step.op {
                SeriesOp::ForwardReturnLabel => {
                    return Err("composition.stream:NON_CAUSAL_OPERATOR".into());
                }
                SeriesOp::RollingPearson | SeriesOp::RollingBeta => {
                    Memory::Bivariate(RollingBivariateWindow::new(
                        step.period.expect("checked bivariate period") as usize,
                        BivariateStatistic::from_operation(step.op),
                    ))
                }
                SeriesOp::RollingStddev | SeriesOp::RollingZscore => {
                    Memory::Dispersion(RollingDispersionWindow::new(
                        step.period.expect("checked dispersion period") as usize,
                        step.op == SeriesOp::RollingZscore,
                    ))
                }
                SeriesOp::RollingMean | SeriesOp::RollingSum => Memory::Mean(RollingMean::new(
                    step.period.expect("checked period") as usize,
                )),
                SeriesOp::RollingFrequency => Memory::Frequency(RollingFrequency::new(
                    step.period.expect("checked frequency period") as usize,
                )),
                SeriesOp::EmaSeries => Memory::Ema(RollingEma::new(
                    step.period.expect("checked EMA period") as usize,
                )),
                SeriesOp::WilderSeries => Memory::Wilder(RollingWilder::new(
                    step.period.expect("checked Wilder period") as usize,
                )),
                SeriesOp::Cooldown => Memory::Cooldown(CooldownGate::new(
                    step.period.expect("checked cooldown period") as usize,
                )),
                SeriesOp::RollingMax | SeriesOp::RollingMin => {
                    Memory::Extremum(MonotoneWindow::new(
                        step.period.expect("checked period") as usize,
                        step.op == SeriesOp::RollingMax,
                    ))
                }
                SeriesOp::RollingRange => {
                    let period = step.period.expect("checked period") as usize;
                    Memory::Range(
                        MonotoneWindow::new(period, true),
                        MonotoneWindow::new(period, false),
                    )
                }
                SeriesOp::RollingQuantile => Memory::Quantile(RollingQuantile::new(
                    step.period.expect("checked quantile period") as usize,
                    step.quantile_bps.expect("checked quantile bps"),
                )),
                SeriesOp::Lag => Memory::Lag(VecDeque::with_capacity(
                    step.period.expect("checked period") as usize + 1,
                )),
                SeriesOp::ReturnsSeries
                | SeriesOp::LogReturnsSeries
                | SeriesOp::RisingEdge
                | SeriesOp::FallingEdge => Memory::Previous(None),
                _ => Memory::Stateless,
            };
            nodes.push(CompiledNode {
                input,
                other,
                when,
                memory,
            });
            bindings.insert(&step.id, index);
        }
        let projection = plan
            .result_steps()
            .iter()
            .map(|id| bindings.get(id.as_str()).copied().expect("checked result"))
            .collect();
        Ok(Self {
            plan: plan.clone(),
            nodes,
            projection,
            capacity: plan.estimated_cells() / plan.steps().len() as u64,
            requires_volume: port_names.is_empty() && plan.uses_source("volume"),
            port_count: port_names.len(),
            seen: 0,
            last_timestamp_ms: None,
            operations: 0,
        })
    }

    /// The first unseen closed bar is admitted exactly once; invalid or
    /// out-of-order bars leave all state unchanged. At the compiled budget
    /// boundary the caller must compile a new version/budget and restore.
    pub fn on_closed_bar(&mut self, bar: ClosedBar) -> Result<CompositionValues, String> {
        if self.port_count != 0 {
            return Err("composition.stream:ALIGNED_ROW_REQUIRED".into());
        }
        self.on_row(bar, &[])
    }

    pub(crate) fn on_aligned_row(
        &mut self,
        closed_ms: i64,
        values: &[Option<f64>],
    ) -> Result<CompositionValues, String> {
        if self.port_count == 0 || values.len() != self.port_count {
            return Err("composition.stream:PORT_COUNT_MISMATCH".into());
        }
        if values.iter().flatten().any(|value| !value.is_finite()) {
            return Err("composition.stream:NONFINITE_PORT_VALUE".into());
        }
        self.on_row(
            ClosedBar {
                timestamp_ms: closed_ms,
                ..Default::default()
            },
            values,
        )
    }

    fn on_row(
        &mut self,
        bar: ClosedBar,
        ports: &[Option<f64>],
    ) -> Result<CompositionValues, String> {
        if self.seen >= self.capacity {
            return Err("composition.stream:COMPILED_CAPACITY_EXCEEDED".into());
        }
        if self
            .last_timestamp_ms
            .is_some_and(|last| bar.timestamp_ms <= last)
        {
            return Err("composition.stream:CLOSED_BAR_NOT_MONOTONIC".into());
        }
        // Market's native-volume input is non-negative, but an absent/NaN
        // observation remains missing rather than being silently zero-filled.
        if self.requires_volume
            && bar
                .volume
                .is_some_and(|v| !v.is_nan() && (!v.is_finite() || v < 0.0))
        {
            return Err("composition.stream:INVALID_NON_NEGATIVE_VOLUME".into());
        }
        let mut columns = vec![None; self.nodes.len()];
        for (index, node) in self.nodes.iter_mut().enumerate() {
            let step = &self.plan.steps()[index].step;
            let input = node.input.value(bar, ports, &columns);
            let other = node
                .other
                .and_then(|binding| binding.value(bar, ports, &columns));
            let when = node
                .when
                .and_then(|binding| binding.value(bar, ports, &columns));
            columns[index] = match &mut node.memory {
                Memory::Mean(window) => {
                    let mean = window.push(input);
                    if step.op == SeriesOp::RollingSum {
                        scale_value(mean, window.period as f64)
                    } else {
                        mean
                    }
                }
                Memory::Frequency(window) => window.push(input),
                Memory::Ema(window) => window.push(input),
                Memory::Wilder(window) => window.push(input),
                Memory::Cooldown(gate) => gate.push(input),
                Memory::Dispersion(window) => window.push(input),
                Memory::Bivariate(window) => window.push(input, other),
                Memory::Quantile(window) => window.push(input),
                Memory::Extremum(window) => window.push(input),
                Memory::Range(maximum, minimum) => {
                    match (maximum.push(input), minimum.push(input)) {
                        (Some(max), Some(min)) => {
                            let width = max - min;
                            width.is_finite().then_some(width)
                        }
                        _ => None,
                    }
                }
                Memory::Lag(history) => {
                    history.push_back(input);
                    if history.len() > step.period.expect("checked lag") as usize {
                        history.pop_front().flatten()
                    } else {
                        None
                    }
                }
                Memory::Previous(previous) => {
                    let result = scalar_value(step.op, input, other, *previous, step.threshold);
                    *previous = input;
                    result
                }
                Memory::Stateless if step.op == SeriesOp::ScaleSeries => {
                    scale_value(input, step.factor.expect("checked scale factor"))
                }
                Memory::Stateless if step.op == SeriesOp::IfElse => {
                    if_else_value(when, input, other)
                }
                Memory::Stateless => scalar_value(step.op, input, other, None, step.threshold),
            };
        }
        self.seen += 1;
        self.last_timestamp_ms = Some(bar.timestamp_ms);
        self.operations += self.nodes.len() as u64;
        Ok(self
            .projection
            .iter()
            .map(|&index| {
                let checked = &self.plan.steps()[index];
                (checked.step.id.clone(), (columns[index], checked.unit))
            })
            .collect())
    }

    /// Rebuilds pure mathematical state from an exact closed-bar prefix in
    /// linear work. Callers must persist/restore their order emission cursor
    /// separately; this method never issues an order or repeats an effect.
    pub fn restore_from_history(
        plan: &CheckedComposition,
        bars: impl IntoIterator<Item = ClosedBar>,
    ) -> Result<Self, String> {
        let mut stream = Self::new(plan)?;
        for bar in bars {
            stream.on_closed_bar(bar)?;
        }
        Ok(stream)
    }

    pub fn processed_bars(&self) -> u64 {
        self.seen
    }

    pub fn last_timestamp_ms(&self) -> Option<i64> {
        self.last_timestamp_ms
    }

    pub fn operation_count(&self) -> u64 {
        self.operations
    }
}

fn resolve_input(
    bindings: &BTreeMap<&str, usize>,
    ports: &BTreeMap<&str, usize>,
    name: &str,
) -> Result<Input, CompositionFailureReason> {
    if let Some(&index) = ports.get(name) {
        return Ok(Input::Port(index));
    }
    if ports.is_empty()
        && let Some(source) = SeriesSource::parse(name)
    {
        // Physical closed-candle ports follow the canonical typed contract.
        // The presence of OI/funding in the catalog cannot enable them here.
        return source
            .contract()
            .graph_backtest_supported
            .then_some(Input::Source(source))
            .ok_or(CompositionFailureReason::SourceUnavailable);
    }
    bindings
        .get(name)
        .copied()
        .map(Input::Step)
        .ok_or(CompositionFailureReason::InvalidReference)
}

/// Multiplication by a dimensionless constant preserves the input unit.
pub(crate) fn scale_value(value: Option<f64>, factor: f64) -> Option<f64> {
    value.and_then(|number| {
        let product = number * factor;
        product.is_finite().then_some(product)
    })
}

/// Select exactly one already typed branch; the unselected branch may be
/// missing. An unknown selector never falls through to either branch.
pub(crate) fn if_else_value(
    when: Option<f64>,
    if_true: Option<f64>,
    if_false: Option<f64>,
) -> Option<f64> {
    let selected = match when {
        Some(1.0) => if_true,
        Some(0.0) => if_false,
        _ => None,
    };
    selected.filter(|value| value.is_finite())
}

/// A bounded gate for Event values: after an accepted event, the next N-1
/// closed observations suppress additional events. Missing is not false: it
/// remains unknown and resets the gate rather than bridging an absent bar.
#[derive(Debug)]
pub(crate) struct CooldownGate {
    period: usize,
    remaining: usize,
}

impl CooldownGate {
    pub(crate) fn new(period: usize) -> Self {
        debug_assert!(period > 0);
        Self {
            period,
            remaining: 0,
        }
    }

    pub(crate) fn push(&mut self, event: Option<f64>) -> Option<f64> {
        match event {
            Some(value) if value == 1.0 && self.remaining == 0 => {
                self.remaining = self.period - 1;
                Some(1.0)
            }
            Some(value) if value == 0.0 || value == 1.0 => {
                self.remaining = self.remaining.saturating_sub(1);
                Some(0.0)
            }
            _ => {
                self.remaining = 0;
                None
            }
        }
    }
}

/// Exact rolling order statistic over a bounded complete window. Values are
/// kept in both arrival order and sorted order; insertion/removal shifts at
/// most `period` values, accounted for in QueryPlan's preflight work budget.
/// No interpolation across missing/nonfinite observations is permitted.
#[derive(Debug)]
pub(crate) struct RollingQuantile {
    period: usize,
    bps: u16,
    history: VecDeque<Option<f64>>,
    sorted: Vec<f64>,
    missing: usize,
}

impl RollingQuantile {
    pub(crate) fn new(period: usize, bps: u16) -> Self {
        debug_assert!((2..=1000).contains(&period) && bps <= 10_000);
        Self {
            period,
            bps,
            history: VecDeque::with_capacity(period),
            sorted: Vec::with_capacity(period),
            missing: 0,
        }
    }

    pub(crate) fn push(&mut self, current: Option<f64>) -> Option<f64> {
        if self.history.len() == self.period {
            match self.history.pop_front().expect("full quantile window") {
                Some(previous) => {
                    let index = self
                        .sorted
                        .binary_search_by(|value| value.total_cmp(&previous))
                        .expect("previous quantile member retained");
                    self.sorted.remove(index);
                }
                None => self.missing -= 1,
            }
        }
        let current = current.filter(|value| value.is_finite());
        match current {
            Some(value) => {
                let index = self
                    .sorted
                    .binary_search_by(|candidate| candidate.total_cmp(&value))
                    .unwrap_or_else(|index| index);
                self.sorted.insert(index, value);
            }
            None => self.missing += 1,
        }
        self.history.push_back(current);
        if self.history.len() != self.period || self.missing != 0 {
            return None;
        }
        quantile_type7_sorted(&self.sorted, self.bps)
    }
}

/// Type-7 quantile over a finite, nondecreasing sample. Callers establish
/// sample completeness and order; the same interpolation serves rolling
/// windows and descriptive event-study distributions.
pub(crate) fn quantile_type7_sorted(sorted: &[f64], bps: u16) -> Option<f64> {
    if sorted.is_empty() || bps > 10_000 {
        return None;
    }
    let offset = (sorted.len() as u64 - 1) * u64::from(bps);
    let lower = (offset / 10_000) as usize;
    let fraction = (offset % 10_000) as f64 / 10_000.0;
    let left = sorted[lower];
    let right = sorted[(lower + 1).min(sorted.len() - 1)];
    // Weighted terms avoid overflowing the difference of opposite extremes.
    let result = if fraction == 0.0 {
        left
    } else {
        left * (1.0 - fraction) + right * fraction
    };
    result.is_finite().then_some(result)
}

/// The registered strategy's first-value EMA seed, with strict graph warmup.
/// A missing observation resets state instead of bridging an unobserved gap.
#[derive(Debug)]
pub(crate) struct RollingEma {
    period: usize,
    consecutive: usize,
    previous: Option<f64>,
}

impl RollingEma {
    pub(crate) fn new(period: usize) -> Self {
        Self {
            period,
            consecutive: 0,
            previous: None,
        }
    }

    pub(crate) fn push(&mut self, value: Option<f64>) -> Option<f64> {
        let Some(value) = value.filter(|value| value.is_finite()) else {
            self.consecutive = 0;
            self.previous = None;
            return None;
        };
        let next = crate::operators::ema_update(self.previous, value, self.period);
        if !next.is_finite() {
            self.consecutive = 0;
            self.previous = None;
            return None;
        }
        self.previous = Some(next);
        self.consecutive = (self.consecutive + 1).min(self.period);
        (self.consecutive == self.period).then_some(next)
    }
}

/// Wilder smoothing seeds with a complete SMA, then uses alpha = 1/period.
/// Keep only the seed accumulator and last smoothed value. A missing or
/// nonfinite observation resets the seed rather than bridging a data gap.
#[derive(Debug)]
pub(crate) struct RollingWilder {
    period: usize,
    consecutive: usize,
    seed: f64,
    correction: f64,
    previous: Option<f64>,
}

impl RollingWilder {
    pub(crate) fn new(period: usize) -> Self {
        Self {
            period,
            consecutive: 0,
            seed: 0.0,
            correction: 0.0,
            previous: None,
        }
    }

    pub(crate) fn push(&mut self, input: Option<f64>) -> Option<f64> {
        let Some(value) = input.filter(|value| value.is_finite()) else {
            *self = Self::new(self.period);
            return None;
        };
        let divisor = self.period as f64;
        let next = if let Some(previous) = self.previous {
            // Convex weights avoid overflowing the subtraction of opposite
            // finite extremes in the usual recurrence.
            previous * (1.0 - 1.0 / divisor) + value / divisor
        } else {
            crate::query_plan::compensated_add(
                &mut self.seed,
                &mut self.correction,
                value / divisor,
            );
            self.consecutive += 1;
            if self.consecutive < self.period {
                return None;
            }
            self.seed + self.correction
        };
        if !next.is_finite() {
            *self = Self::new(self.period);
            return None;
        }
        self.previous = Some(next);
        Some(next)
    }
}

/// The same positive-endpoint return semantics apply to causal returns,
/// future labels and descriptive studies. Missingness is owned by callers.
pub(crate) fn simple_return(start: f64, end: f64) -> Option<f64> {
    if !start.is_finite() || !end.is_finite() || start <= 0.0 || end <= 0.0 {
        return None;
    }
    let result = end / start - 1.0;
    result.is_finite().then_some(result)
}

/// One pointwise oracle shared by the batch and streaming interpreters.
/// Windowed functions use the state machines below in both paths.
pub(crate) fn scalar_value(
    op: SeriesOp,
    input: Option<f64>,
    other: Option<f64>,
    previous: Option<f64>,
    threshold: Option<f64>,
) -> Option<f64> {
    match op {
        SeriesOp::ReturnsSeries => simple_return(previous?, input?),
        SeriesOp::LogReturnsSeries => match (previous, input) {
            (Some(a), Some(b)) if a > 0.0 && b > 0.0 && a.is_finite() && b.is_finite() => {
                // log1p preserves tiny adjacent changes; separate logarithms
                // avoid overflow/underflow of b/a at extreme positive levels.
                let relative_change = (b - a) / a;
                let result = if relative_change.abs() <= 0.5 {
                    relative_change.ln_1p()
                } else {
                    b.ln() - a.ln()
                };
                result.is_finite().then_some(result)
            }
            _ => None,
        },
        SeriesOp::RisingEdge | SeriesOp::FallingEdge => match (previous, input) {
            (Some(a), Some(b)) => Some(f64::from(if op == SeriesOp::RisingEdge {
                a == 0.0 && b == 1.0
            } else {
                a == 1.0 && b == 0.0
            })),
            _ => None,
        },
        SeriesOp::GreaterThan | SeriesOp::LessThan => input.map(|value| {
            f64::from(if op == SeriesOp::GreaterThan {
                value > threshold.expect("checked threshold")
            } else {
                value < threshold.expect("checked threshold")
            })
        }),
        SeriesOp::Not => match input {
            Some(1.0) => Some(0.0),
            Some(0.0) => Some(1.0),
            _ => None,
        },
        SeriesOp::AbsSeries
        | SeriesOp::SignSeries
        | SeriesOp::LogSeries
        | SeriesOp::ExpSeries
        | SeriesOp::SqrtSeries => {
            let input = input.filter(|value| value.is_finite())?;
            let result = match op {
                SeriesOp::AbsSeries => input.abs(),
                SeriesOp::SignSeries if input == 0.0 => 0.0,
                SeriesOp::SignSeries => input.signum(),
                SeriesOp::LogSeries if input > 0.0 => input.ln(),
                SeriesOp::SqrtSeries if input >= 0.0 => input.sqrt(),
                SeriesOp::ExpSeries => input.exp(),
                SeriesOp::LogSeries | SeriesOp::SqrtSeries => return None,
                _ => unreachable!("pointwise unary"),
            };
            result.is_finite().then_some(result)
        }
        SeriesOp::AddSeries
        | SeriesOp::SubtractSeries
        | SeriesOp::DivideSeries
        | SeriesOp::MultiplySeries
        | SeriesOp::GreaterThanSeries
        | SeriesOp::LessThanSeries
        | SeriesOp::And
        | SeriesOp::Or => match (input, other) {
            (Some(a), Some(b)) => {
                let result = match op {
                    SeriesOp::AddSeries => a + b,
                    SeriesOp::SubtractSeries => a - b,
                    SeriesOp::MultiplySeries => a * b,
                    SeriesOp::DivideSeries if b != 0.0 => a / b,
                    SeriesOp::DivideSeries => return None,
                    SeriesOp::GreaterThanSeries => f64::from(a > b),
                    SeriesOp::LessThanSeries => f64::from(a < b),
                    SeriesOp::And => f64::from(a == 1.0 && b == 1.0),
                    SeriesOp::Or => f64::from(a == 1.0 || b == 1.0),
                    _ => unreachable!("pointwise binary"),
                };
                result.is_finite().then_some(result)
            }
            _ => None,
        },
        _ => unreachable!("stream state or batch interpreter handles {op:?}"),
    }
}

/// Reuse the exact Boolean pointwise semantics of the compiled graph when
/// composing two independently evaluated native-timeframe signals. Unknown
/// remains unknown, including `false AND unknown`: the existing interpreter
/// uses strict null propagation rather than a short-circuit truth table.
/// Neither a price nor an arbitrary nonzero scalar is a Boolean observation.
pub fn boolean_gate(
    op: SeriesOp,
    primary: Option<f64>,
    secondary: Option<f64>,
) -> Result<Option<f64>, &'static str> {
    if !matches!(op, SeriesOp::And | SeriesOp::Or) {
        return Err("JOINT_GRAPH_GATE_UNSUPPORTED");
    }
    if [primary, secondary]
        .iter()
        .flatten()
        .any(|value| *value != 0.0 && *value != 1.0)
    {
        return Err("JOINT_GRAPH_BOOLEAN_INVALID");
    }
    Ok(scalar_value(op, primary, secondary, None, None))
}

/// Empirical fraction of true observations in a complete closed window.
/// Boolean/Event inputs are not implicitly converted from arbitrary numbers.
/// Count with integers to avoid accumulation drift; unknown never means false.
#[derive(Debug)]
pub(crate) struct RollingFrequency {
    period: usize,
    history: VecDeque<Option<bool>>,
    hits: usize,
    missing: usize,
}

impl RollingFrequency {
    pub(crate) fn new(period: usize) -> Self {
        Self {
            period,
            history: VecDeque::with_capacity(period),
            hits: 0,
            missing: 0,
        }
    }

    pub(crate) fn push(&mut self, current: Option<f64>) -> Option<f64> {
        if self.history.len() == self.period {
            match self.history.pop_front().expect("full window") {
                Some(true) => self.hits -= 1,
                Some(false) => {}
                None => self.missing -= 1,
            }
        }
        let current = match current {
            Some(1.0) => Some(true),
            Some(0.0) => Some(false),
            _ => None,
        };
        match current {
            Some(true) => self.hits += 1,
            Some(false) => {}
            None => self.missing += 1,
        }
        self.history.push_back(current);
        (self.history.len() == self.period && self.missing == 0)
            .then(|| self.hits as f64 / self.period as f64)
    }
}

#[derive(Debug)]
pub(crate) struct RollingMean {
    period: usize,
    history: VecDeque<Option<f64>>,
    mean_sum: f64,
    correction: f64,
    missing: usize,
}

impl RollingMean {
    pub(crate) fn new(period: usize) -> Self {
        Self {
            period,
            history: VecDeque::with_capacity(period),
            mean_sum: 0.0,
            correction: 0.0,
            missing: 0,
        }
    }

    pub(crate) fn push(&mut self, current: Option<f64>) -> Option<f64> {
        let divisor = self.period as f64;
        if self.history.len() == self.period {
            match self.history.pop_front().expect("full window") {
                Some(old) => crate::query_plan::compensated_add(
                    &mut self.mean_sum,
                    &mut self.correction,
                    -old / divisor,
                ),
                None => self.missing -= 1,
            }
        }
        match current {
            Some(value) => crate::query_plan::compensated_add(
                &mut self.mean_sum,
                &mut self.correction,
                value / divisor,
            ),
            None => self.missing += 1,
        }
        self.history.push_back(current);
        if self.history.len() == self.period && self.missing == 0 {
            let mean = self.mean_sum + self.correction;
            mean.is_finite().then_some(mean)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub(crate) struct MonotoneWindow {
    period: usize,
    maximum: bool,
    deque: VecDeque<(usize, f64)>,
    gaps: VecDeque<bool>,
    missing: usize,
    next_index: usize,
}

impl MonotoneWindow {
    pub(crate) fn new(period: usize, maximum: bool) -> Self {
        Self {
            period,
            maximum,
            deque: VecDeque::with_capacity(period),
            gaps: VecDeque::with_capacity(period),
            missing: 0,
            next_index: 0,
        }
    }

    pub(crate) fn push(&mut self, input: Option<f64>) -> Option<f64> {
        let index = self.next_index;
        self.next_index += 1;
        if self.gaps.len() == self.period && self.gaps.pop_front().expect("full gap window") {
            self.missing -= 1;
        }
        let value = input.filter(|value| value.is_finite());
        self.gaps.push_back(value.is_none());
        if let Some(value) = value {
            while self.deque.back().is_some_and(|(_, prior)| {
                if self.maximum {
                    *prior <= value
                } else {
                    *prior >= value
                }
            }) {
                self.deque.pop_back();
            }
            self.deque.push_back((index, value));
        } else {
            self.missing += 1;
        }
        while self
            .deque
            .front()
            .is_some_and(|(old, _)| old.saturating_add(self.period) <= index)
        {
            self.deque.pop_front();
        }
        if self.gaps.len() == self.period && self.missing == 0 {
            self.deque.front().map(|(_, value)| *value)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query_plan::{COMPOSITION_VERSION, CompositionRequest};
    use serde_json::json;

    #[test]
    fn rolling_quantile_has_exact_sorted_linear_interpolation() {
        let values = [4.0, 1.0, 9.0, 2.0];
        for (bps, expected) in [
            (0, 1.0),
            (2_500, 1.75),
            (5_000, 3.0),
            (7_500, 5.25),
            (10_000, 9.0),
        ] {
            let mut quantile = RollingQuantile::new(4, bps);
            for value in &values[..3] {
                assert_eq!(quantile.push(Some(*value)), None);
            }
            assert_eq!(quantile.push(Some(values[3])), Some(expected), "bps={bps}");
        }
        let mut quantile = RollingQuantile::new(2, 5_000);
        assert_eq!(quantile.push(Some(-f64::MAX)), None);
        assert_eq!(quantile.push(Some(f64::MAX)), Some(0.0));
    }

    #[test]
    fn rolling_quantile_resets_on_missing_and_keeps_only_bounded_closed_history() {
        let mut quantile = RollingQuantile::new(4, 5_000);
        for value in [1.0, 2.0, 3.0] {
            assert_eq!(quantile.push(Some(value)), None);
        }
        assert_eq!(quantile.push(Some(4.0)), Some(2.5));
        assert_eq!(quantile.push(Some(f64::NAN)), None);
        for value in [5.0, 6.0, 7.0] {
            assert_eq!(quantile.push(Some(value)), None);
        }
        assert_eq!(quantile.push(Some(8.0)), Some(6.5));
        assert_eq!(quantile.push(Some(9.0)), Some(7.5));
        for index in 0..4_096 {
            let current = if index % 31 == 0 {
                None
            } else {
                Some((index % 17) as f64)
            };
            quantile.push(current);
            assert!(quantile.history.len() <= 4);
            assert!(quantile.sorted.len() <= 4);
            assert_eq!(
                quantile.sorted.len() + quantile.missing,
                quantile.history.len()
            );
            assert!(
                quantile
                    .sorted
                    .windows(2)
                    .all(|w| w[0].total_cmp(&w[1]).is_le())
            );
        }
    }

    #[test]
    fn joint_boolean_gate_reuses_the_single_strict_graph_oracle() {
        assert_eq!(
            boolean_gate(SeriesOp::And, Some(1.0), Some(1.0)),
            Ok(Some(1.0))
        );
        assert_eq!(
            boolean_gate(SeriesOp::Or, Some(0.0), Some(1.0)),
            Ok(Some(1.0))
        );
        assert_eq!(boolean_gate(SeriesOp::And, Some(0.0), None), Ok(None));
        assert_eq!(boolean_gate(SeriesOp::Or, None, Some(1.0)), Ok(None));
        assert_eq!(
            boolean_gate(SeriesOp::And, Some(2.0), Some(1.0)),
            Err("JOINT_GRAPH_BOOLEAN_INVALID")
        );
        assert_eq!(
            boolean_gate(SeriesOp::AddSeries, Some(1.0), Some(1.0)),
            Err("JOINT_GRAPH_GATE_UNSUPPORTED")
        );
    }

    #[test]
    fn strict_boolean_negation_and_conditional_do_not_impute_unknown() {
        assert_eq!(
            scalar_value(SeriesOp::Not, Some(0.0), None, None, None),
            Some(1.0)
        );
        assert_eq!(
            scalar_value(SeriesOp::Not, Some(1.0), None, None, None),
            Some(0.0)
        );
        assert_eq!(scalar_value(SeriesOp::Not, None, None, None, None), None);
        assert_eq!(if_else_value(Some(1.0), Some(42.0), None), Some(42.0));
        assert_eq!(if_else_value(Some(0.0), None, Some(-42.0)), Some(-42.0));
        assert_eq!(if_else_value(None, Some(1.0), Some(2.0)), None);
        assert_eq!(if_else_value(Some(1.0), None, Some(2.0)), None);
        assert_eq!(if_else_value(Some(0.0), Some(1.0), None), None);
    }

    #[test]
    fn cooldown_suppresses_only_known_events_and_resets_on_unknown() {
        let mut gate = CooldownGate::new(3);
        let inputs = [
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(0.0),
            None,
            Some(1.0),
            Some(1.0),
            Some(1.0),
            Some(1.0),
        ];
        let actual = inputs.map(|value| gate.push(value));
        assert_eq!(
            actual,
            [
                Some(1.0),
                Some(0.0),
                Some(0.0),
                Some(1.0),
                Some(0.0),
                None,
                Some(1.0),
                Some(0.0),
                Some(0.0),
                Some(1.0),
            ]
        );
        let mut every_event = CooldownGate::new(1);
        assert_eq!(every_event.push(Some(1.0)), Some(1.0));
        assert_eq!(every_event.push(Some(1.0)), Some(1.0));
    }

    fn graph(bars: u64) -> CheckedComposition {
        let request: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": [
                {"id":"returns", "op":"returns_series", "input":"close"},
                {"id":"average", "op":"rolling_mean", "input":"close", "period":13},
                {"id":"maximum", "op":"rolling_max", "input":"close", "period":7},
                {"id":"minimum", "op":"rolling_min", "input":"close", "period":7},
                {"id":"range", "op":"rolling_range", "input":"close", "period":9},
                {"id":"previous", "op":"lag", "input":"close", "period":3},
                {"id":"positive", "op":"greater_than", "input":"returns", "threshold":0.0},
                {"id":"negative", "op":"less_than", "input":"returns", "threshold":0.0},
                {"id":"and_both", "op":"and", "input":"positive", "other":"negative"},
                {"id":"or_either", "op":"or", "input":"positive", "other":"negative"},
                {"id":"edge_up", "op":"rising_edge", "input":"positive"},
                {"id":"edge_down", "op":"falling_edge", "input":"negative"},
                {"id":"return_lag", "op":"lag", "input":"returns", "period":2},
                {"id":"add", "op":"add_series", "input":"returns", "other":"return_lag"},
                {"id":"sub", "op":"subtract_series", "input":"returns", "other":"return_lag"},
                {"id":"divide", "op":"divide_series", "input":"returns", "other":"return_lag"},
                {"id":"above_average", "op":"greater_than_series", "input":"close", "other":"average"},
                {"id":"below_previous", "op":"less_than_series", "input":"close", "other":"previous"}
            ],
            "result_steps": [
                "average", "maximum", "minimum", "range", "previous", "and_both",
                "or_either", "edge_up", "edge_down", "add", "sub", "divide",
                "above_average", "below_previous"
            ]
        }))
        .unwrap();
        CheckedComposition::compile(request, bars).unwrap()
    }

    fn prices(length: usize) -> Vec<f64> {
        (0..length)
            .map(|index| match index % 37 {
                0 => f64::NAN,
                1 => 0.0,
                2 => -5.0,
                3 => f64::MAX,
                _ => 100.0 + ((index * 31) % 47) as f64,
            })
            .collect()
    }

    #[test]
    fn streaming_replay_and_future_changes_match_exact_batch_projections() {
        let plan = graph(512);
        let closes = prices(257);
        let mut runtime = CausalGraphStream::new(&plan).unwrap();
        let mut historical = Vec::new();
        for (index, &price) in closes.iter().enumerate() {
            let bar = ClosedBar {
                timestamp_ms: 1000 + index as i64 * 60_000,
                close: Some(price),
                ..ClosedBar::default()
            };
            let result = runtime.on_closed_bar(bar).unwrap();
            assert_eq!(
                result,
                plan.evaluate_at(&closes[..=index], index),
                "bar={index}"
            );
            historical.push(bar);
        }
        assert_eq!(runtime.processed_bars(), 257);
        assert_eq!(runtime.operation_count(), 257 * plan.steps().len() as u64);
        let restored = CausalGraphStream::restore_from_history(&plan, historical).unwrap();
        assert_eq!(restored.processed_bars(), runtime.processed_bars());
        assert_eq!(restored.operation_count(), runtime.operation_count());
        assert_eq!(restored.last_timestamp_ms(), runtime.last_timestamp_ms());

        let mut altered = closes.clone();
        altered[130..].fill(1_000_000.0);
        let mut altered_stream = CausalGraphStream::new(&plan).unwrap();
        for (index, &price) in altered.iter().enumerate() {
            let current = altered_stream
                .on_closed_bar(ClosedBar {
                    timestamp_ms: index as i64,
                    close: Some(price),
                    ..ClosedBar::default()
                })
                .unwrap();
            if index < 130 {
                assert_eq!(current, plan.evaluate_at(&closes, index));
            }
        }
    }

    #[test]
    fn operation_count_scales_linearly_and_windows_remain_bounded() {
        let plan = graph(2048);
        let mut counts = Vec::new();
        for length in [512, 1024, 2048] {
            let mut runner = CausalGraphStream::new(&plan).unwrap();
            for index in 0..length {
                runner
                    .on_closed_bar(ClosedBar {
                        timestamp_ms: index as i64,
                        close: Some(100.0 + (index % 11) as f64),
                        ..ClosedBar::default()
                    })
                    .unwrap();
                for node in &runner.nodes {
                    match &node.memory {
                        Memory::Mean(window) => assert!(window.history.len() <= window.period),
                        Memory::Dispersion(window) => assert!(window.buffered() <= 1000),
                        Memory::Bivariate(window) => assert!(window.buffered() <= 1000),
                        Memory::Extremum(window) => {
                            assert!(window.deque.len() <= window.period);
                            assert!(window.gaps.len() <= window.period);
                        }
                        Memory::Range(maximum, minimum) => {
                            for window in [maximum, minimum] {
                                assert!(window.deque.len() <= window.period);
                                assert!(window.gaps.len() <= window.period);
                            }
                        }
                        Memory::Lag(history) => assert!(history.len() <= 1001),
                        _ => {}
                    }
                }
            }
            counts.push(runner.operation_count());
        }
        assert_eq!(counts[1], 2 * counts[0]);
        assert_eq!(counts[2], 2 * counts[1]);
    }

    #[test]
    fn three_causal_statistics_match_batch_across_gaps_rebases_and_restoration() {
        let request: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": [
                {"id":"returns","op":"returns_series","input":"close"},
                {"id":"delayed","op":"lag","input":"returns","period":1},
                {"id":"correlation","op":"rolling_pearson","input":"returns","other":"delayed","period":30},
                {"id":"deviation","op":"rolling_stddev","input":"close","period":20},
                {"id":"normalized","op":"rolling_zscore","input":"close","period":20},
                {"id":"positive","op":"greater_than","input":"correlation","threshold":0.0}
            ],
            "result_steps":["correlation","deviation","normalized","positive"]
        }))
        .unwrap();
        let plan = CheckedComposition::compile(request, 4300).unwrap();
        let closes = (0..4300)
            .map(|index| match index {
                0 | 38 | 2000 | 4095 => f64::NAN,
                128..=160 => 100.0,
                _ => 100.0 + ((index * 31) % 47) as f64 / 10.0,
            })
            .collect::<Vec<_>>();
        let mut stream = CausalGraphStream::new(&plan).unwrap();
        let mut history = Vec::new();
        for (index, &close) in closes.iter().enumerate() {
            let bar = ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                close: Some(close),
                ..ClosedBar::default()
            };
            let observed = stream.on_closed_bar(bar).unwrap();
            if index < 50
                || [100, 128, 160, 161, 2000, 2029, 4095, 4096, 4097, 4299].contains(&index)
            {
                assert_eq!(observed, plan.evaluate_at(&closes, index), "bar={index}");
            }
            history.push(bar);
        }
        let restored = CausalGraphStream::restore_from_history(&plan, history).unwrap();
        assert_eq!(restored.processed_bars(), stream.processed_bars());
        assert_eq!(restored.operation_count(), stream.operation_count());
        for node in &stream.nodes {
            match &node.memory {
                Memory::Dispersion(window) => assert!(window.buffered() <= 20),
                Memory::Bivariate(window) => assert!(window.buffered() <= 30),
                _ => {}
            }
        }
    }

    #[test]
    fn duplicate_out_of_order_and_over_capacity_bars_do_not_advance_state() {
        let plan = graph(2);
        let mut runner = CausalGraphStream::new(&plan).unwrap();
        let first = ClosedBar {
            timestamp_ms: 10,
            close: None,
            ..ClosedBar::default()
        };
        runner.on_closed_bar(first).unwrap();
        let duplicate = runner.on_closed_bar(first).unwrap_err();
        assert_eq!(duplicate, "composition.stream:CLOSED_BAR_NOT_MONOTONIC");
        assert_eq!(runner.processed_bars(), 1);
        runner
            .on_closed_bar(ClosedBar {
                timestamp_ms: 11,
                close: Some(20.0),
                ..ClosedBar::default()
            })
            .unwrap();
        assert_eq!(
            runner
                .on_closed_bar(ClosedBar {
                    timestamp_ms: 12,
                    close: Some(30.0),
                    ..ClosedBar::default()
                })
                .unwrap_err(),
            "composition.stream:COMPILED_CAPACITY_EXCEEDED"
        );
        assert_eq!(runner.processed_bars(), 2);
    }

    #[test]
    fn closed_ohlcv_graph_matches_batch_oracle_and_rejects_invalid_volume_atomically() {
        use crate::query_plan::CandlePriceInputs;

        let request: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": [
                {"id":"green", "op":"greater_than_series", "input":"close", "other":"open"},
                {"id":"mean_high", "op":"rolling_mean", "input":"high", "period":3},
                {"id":"high_breakout", "op":"greater_than_series", "input":"high", "other":"mean_high"},
                {"id":"mean_low", "op":"rolling_mean", "input":"low", "period":3},
                {"id":"low_breakout", "op":"less_than_series", "input":"low", "other":"mean_low"},
                {"id":"mean_volume", "op":"rolling_mean", "input":"volume", "period":3},
                {"id":"active", "op":"greater_than_series", "input":"volume", "other":"mean_volume"},
                {"id":"range_signal", "op":"or", "input":"high_breakout", "other":"low_breakout"},
                {"id":"price_signal", "op":"and", "input":"green", "other":"range_signal"},
                {"id":"signal", "op":"and", "input":"price_signal", "other":"active"}
            ],
            "result_steps": ["high_breakout", "active", "signal"]
        }))
        .unwrap();
        let plan = CheckedComposition::compile(request, 128).unwrap();
        let mut runner = CausalGraphStream::new(&plan).unwrap();
        let mut history = Vec::new();
        let (mut opens, mut highs, mut lows, mut closes, mut volumes) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for index in 0..80 {
            let open = 100.0 + (index % 7) as f64;
            let close = open + if index % 2 == 0 { 1.5 } else { -0.7 };
            let high = open.max(close) + 0.8;
            let low = open.min(close) - 0.9;
            let volume = if index % 13 == 0 {
                f64::NAN
            } else {
                10.0 + (index % 9) as f64 * 2.0
            };
            opens.push(open);
            highs.push(high);
            lows.push(low);
            closes.push(close);
            volumes.push(volume);
            let bar = ClosedBar {
                timestamp_ms: index as i64 * 60_000,
                open: Some(open),
                high: Some(high),
                low: Some(low),
                close: Some(close),
                volume: Some(volume),
            };
            let actual = runner.on_closed_bar(bar).unwrap();
            let (expected, _) = plan
                .evaluate_at_with_candle_sources_diagnostics(
                    &closes,
                    CandlePriceInputs {
                        open: Some(&opens),
                        high: Some(&highs),
                        low: Some(&lows),
                        volume: Some(&volumes),
                    },
                    None,
                    None,
                    index,
                )
                .unwrap();
            assert_eq!(actual, expected, "OHLCV bar {index}");
            history.push(bar);
        }
        let restored = CausalGraphStream::restore_from_history(&plan, history).unwrap();
        assert_eq!(restored.processed_bars(), runner.processed_bars());
        assert_eq!(restored.operation_count(), runner.operation_count());

        let invalid = ClosedBar {
            timestamp_ms: 80 * 60_000,
            volume: Some(-1.0),
            ..ClosedBar::default()
        };
        assert_eq!(
            runner.on_closed_bar(invalid).unwrap_err(),
            "composition.stream:INVALID_NON_NEGATIVE_VOLUME"
        );
        assert_eq!(runner.processed_bars(), 80);
        runner
            .on_closed_bar(ClosedBar {
                volume: Some(10.0),
                ..invalid
            })
            .unwrap();
        assert_eq!(runner.processed_bars(), 81);
    }

    #[test]
    fn rejects_external_sources_and_lookahead_before_running() {
        let request = |op: &str, input: &str| {
            serde_json::from_value::<CompositionRequest>(json!({
                "version": COMPOSITION_VERSION,
                "steps": [{"id":"result", "op":op, "input":input, "period":2}],
                "result_steps": ["result"]
            }))
            .unwrap()
        };
        for source in crate::query_plan::SERIES_SOURCES {
            let name = source.as_str();
            let compiled = CheckedComposition::compile(request("rolling_mean", name), 10).unwrap();
            let supported = CausalGraphStream::new(&compiled).is_ok();
            assert_eq!(
                supported,
                source.contract().graph_backtest_supported,
                "catalog/physical stream source drift: {name}"
            );
            if !supported {
                assert_eq!(
                    CausalGraphStream::new(&compiled).unwrap_err(),
                    "composition.steps[0].input:SOURCE_UNAVAILABLE"
                );
            }
        }
        let incremental =
            CheckedComposition::compile(request("rolling_stddev", "close"), 10).unwrap();
        assert!(CausalGraphStream::new(&incremental).is_ok());
        let lookahead: CompositionRequest = serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": [
                {"id":"condition", "op":"greater_than", "input":"close", "threshold":0.0},
                {"id":"event", "op":"rising_edge", "input":"condition"},
                {"id":"label", "op":"forward_return_label", "input":"close", "when":"event", "period":2}
            ],
            "result_steps": ["label"]
        }))
        .unwrap();
        let plan = CheckedComposition::compile(lookahead, 10).unwrap();
        assert_eq!(
            CausalGraphStream::new(&plan).unwrap_err(),
            "composition.stream:NON_CAUSAL_OPERATOR"
        );
    }
}
