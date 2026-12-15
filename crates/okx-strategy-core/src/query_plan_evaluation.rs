//! Deterministic evaluation and null explanations for the original checked plan.
use super::*;

impl CheckedComposition {
    /// Returns only bounded scalar projections for the latest closed bar.
    /// Outcome labels cannot be confirmed at this index without future bars.
    pub fn evaluate(&self, close: &[f64]) -> BTreeMap<String, (Option<f64>, Unit)> {
        self.evaluate_at(close, close.len().saturating_sub(1))
    }

    /// Project at a historical closed index using one deterministic graph pass.
    /// Causal outputs at index `at` must be invariant under changes after `at`.
    /// Outcome labels are explicitly non-causal and may use later bars.
    pub fn evaluate_at(&self, close: &[f64], at: usize) -> BTreeMap<String, (Option<f64>, Unit)> {
        self.evaluate_at_sources(close, CandlePriceInputs::default(), None, None, at, false)
            .0
    }

    /// Preserve the legacy value projection; add precise explanations only
    /// for projected nulls, calculated once at the requested closed index.
    pub fn evaluate_with_diagnostics(&self, close: &[f64]) -> CompositionDiagnostics {
        self.evaluate_at_sources(
            close,
            CandlePriceInputs::default(),
            None,
            None,
            close.len().saturating_sub(1),
            true,
        )
    }

    pub fn evaluate_with_open_interest(
        &self,
        close: &[f64],
        open_interest: &[Option<f64>],
    ) -> Result<BTreeMap<String, (Option<f64>, Unit)>, String> {
        self.check_open_interest(close, open_interest)?;
        Ok(self
            .evaluate_at_sources(
                close,
                CandlePriceInputs::default(),
                Some(open_interest),
                None,
                close.len().saturating_sub(1),
                false,
            )
            .0)
    }

    pub fn evaluate_with_open_interest_diagnostics(
        &self,
        close: &[f64],
        open_interest: &[Option<f64>],
    ) -> Result<CompositionDiagnostics, String> {
        self.check_open_interest(close, open_interest)?;
        Ok(self.evaluate_at_sources(
            close,
            CandlePriceInputs::default(),
            Some(open_interest),
            None,
            close.len().saturating_sub(1),
            true,
        ))
    }

    /// Aligned source values must be event-time exact. A missing funding event
    /// stays `None` rather than becoming a zero-rate or forward-filled sample.
    /// The caller owns publication-time qualification of any derived output.
    pub fn evaluate_with_sources_diagnostics(
        &self,
        close: &[f64],
        open_interest: Option<&[Option<f64>]>,
        funding_rate: Option<&[Option<f64>]>,
    ) -> Result<CompositionDiagnostics, String> {
        self.evaluate_with_candle_sources_diagnostics(
            close,
            CandlePriceInputs::default(),
            open_interest,
            funding_rate,
        )
    }

    /// Evaluate exact timestamp-aligned OHLC and derivative source columns.
    /// The worker owns grid construction and source availability policy.
    pub fn evaluate_with_candle_sources_diagnostics(
        &self,
        close: &[f64],
        candles: CandlePriceInputs<'_>,
        open_interest: Option<&[Option<f64>]>,
        funding_rate: Option<&[Option<f64>]>,
    ) -> Result<CompositionDiagnostics, String> {
        self.evaluate_at_with_candle_sources_diagnostics(
            close,
            candles,
            open_interest,
            funding_rate,
            close.len().saturating_sub(1),
        )
    }

    /// Historical projection over aligned sources with bounded per-step
    /// prefixes. Event-time OI/funding columns are retrospective unless the
    /// caller separately attests their *publication* times; this method does
    /// not silently certify those observations for live decision-making.
    pub fn evaluate_at_with_candle_sources_diagnostics(
        &self,
        close: &[f64],
        candles: CandlePriceInputs<'_>,
        open_interest: Option<&[Option<f64>]>,
        funding_rate: Option<&[Option<f64>]>,
        at: usize,
    ) -> Result<CompositionDiagnostics, String> {
        let required = self.required_prefixes(close.len(), at);
        // Preserve the full legacy validation for a latest-bar projection.
        // Historical feature checks must not inspect a future source value:
        // a malformed observation recorded after `at` cannot retroactively
        // change whether an earlier closed-bar decision was computable.
        let inspected = |name: &str| {
            if at >= close.len().saturating_sub(1) {
                close.len()
            } else {
                required.get(name).copied().unwrap_or(0)
            }
        };
        for (name, series) in [
            ("open", candles.open),
            ("high", candles.high),
            ("low", candles.low),
            ("volume", candles.volume),
        ] {
            if self.uses_source(name) && series.is_none() {
                return Err(format!("composition.sources.{name}:REQUIRED"));
            }
            if series.is_some_and(|values| values.len() != close.len()) {
                return Err(format!(
                    "composition.sources.{name}:ALIGNMENT_LENGTH_MISMATCH"
                ));
            }
        }
        if candles.volume.is_some_and(|values| {
            values[..inspected("volume")]
                .iter()
                .any(|value| !value.is_nan() && (!value.is_finite() || *value < 0.0))
        }) {
            return Err("composition.sources.volume:INVALID_NON_NEGATIVE_VOLUME".into());
        }
        if let Some(oi) = open_interest {
            self.check_open_interest_prefix(close, oi, inspected("open_interest"))?;
        }
        if let Some(rates) = funding_rate {
            if rates.len() != close.len() {
                return Err("composition.sources:ALIGNMENT_LENGTH_MISMATCH".into());
            }
            if rates[..inspected("funding_rate")]
                .iter()
                .flatten()
                .any(|rate| !rate.is_finite())
            {
                return Err("composition.sources.funding_rate:NONFINITE_RATE".into());
            }
        }
        Ok(self.evaluate_at_sources(close, candles, open_interest, funding_rate, at, true))
    }

    fn check_open_interest(
        &self,
        close: &[f64],
        open_interest: &[Option<f64>],
    ) -> Result<(), String> {
        self.check_open_interest_prefix(close, open_interest, close.len())
    }

    fn check_open_interest_prefix(
        &self,
        close: &[f64],
        open_interest: &[Option<f64>],
        inspected: usize,
    ) -> Result<(), String> {
        if close.len() != open_interest.len() {
            return Err("composition.sources:ALIGNMENT_LENGTH_MISMATCH".into());
        }
        if open_interest[..inspected]
            .iter()
            .flatten()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err("composition.sources.open_interest:INVALID_CONTRACT_COUNT".into());
        }
        Ok(())
    }

    pub(super) fn evaluate_at_sources(
        &self,
        close: &[f64],
        candles: CandlePriceInputs<'_>,
        open_interest: Option<&[Option<f64>]>,
        funding_rate: Option<&[Option<f64>]>,
        at: usize,
        explain_nulls: bool,
    ) -> CompositionDiagnostics {
        let required = self.required_prefixes(close.len(), at);
        let mut values = BTreeMap::<String, Vec<Option<f64>>>::new();
        let close_end = required.get("close").copied().unwrap_or(0);
        values.insert(
            "close".into(),
            close[..close_end]
                .iter()
                .map(|v| v.is_finite().then_some(*v))
                .collect(),
        );
        for (name, source) in [
            ("open", candles.open),
            ("high", candles.high),
            ("low", candles.low),
            ("volume", candles.volume),
        ] {
            if let Some(&end) = required.get(name) {
                values.insert(
                    name.into(),
                    source
                        .map(|values| {
                            values[..end]
                                .iter()
                                .map(|v| v.is_finite().then_some(*v))
                                .collect()
                        })
                        .unwrap_or_else(|| vec![None; end]),
                );
            }
        }
        if let Some(&end) = required.get("open_interest") {
            values.insert(
                "open_interest".into(),
                open_interest
                    .map(|source| source[..end].to_vec())
                    .unwrap_or_else(|| vec![None; end]),
            );
        }
        if let Some(&end) = required.get("funding_rate") {
            values.insert(
                "funding_rate".into(),
                funding_rate
                    .map(|source| source[..end].to_vec())
                    .unwrap_or_else(|| vec![None; end]),
            );
        }
        for checked in &self.steps {
            let Some(&end) = required.get(checked.step.id.as_str()) else {
                continue;
            };
            // A shared upstream series is read by reference for all branches;
            // cloning it here multiplied peak memory and source work.
            let full_input = &values[&checked.step.input];
            let input = if checked.step.op == SeriesOp::ForwardReturnLabel {
                full_input.as_slice()
            } else {
                &full_input[..end]
            };
            let output = match checked.step.op {
                SeriesOp::RollingZscore => rolling_zscore(
                    input,
                    checked.step.period.expect("validated zscore period") as usize,
                ),
                SeriesOp::RollingStddev => rolling_stddev(
                    input,
                    checked.step.period.expect("validated stddev period") as usize,
                ),
                SeriesOp::EmaSeries => {
                    let mut ema = RollingEma::new(
                        checked.step.period.expect("validated EMA period") as usize,
                    );
                    input.iter().copied().map(|value| ema.push(value)).collect()
                }
                SeriesOp::WilderSeries => {
                    let mut wilder = RollingWilder::new(
                        checked.step.period.expect("validated Wilder period") as usize,
                    );
                    input
                        .iter()
                        .copied()
                        .map(|value| wilder.push(value))
                        .collect()
                }
                SeriesOp::AbsSeries
                | SeriesOp::SignSeries
                | SeriesOp::LogSeries
                | SeriesOp::ExpSeries
                | SeriesOp::SqrtSeries => input
                    .iter()
                    .map(|&value| scalar_value(checked.step.op, value, None, None, None))
                    .collect(),
                SeriesOp::ScaleSeries => input
                    .iter()
                    .copied()
                    .map(|value| scale_value(value, checked.step.factor.expect("validated factor")))
                    .collect(),
                SeriesOp::RollingRange => rolling_range(
                    input,
                    checked.step.period.expect("validated range period") as usize,
                ),
                SeriesOp::RollingQuantile => {
                    let mut window = RollingQuantile::new(
                        checked.step.period.expect("validated quantile period") as usize,
                        checked
                            .step
                            .quantile_bps
                            .expect("validated quantile basis points"),
                    );
                    input
                        .iter()
                        .copied()
                        .map(|value| window.push(value))
                        .collect()
                }
                SeriesOp::RollingPearson | SeriesOp::RollingBeta => {
                    let other =
                        &values[checked.step.other.as_ref().expect("validated second input")];
                    rolling_bivariate(
                        input,
                        other,
                        checked.step.period.expect("validated period") as usize,
                        BivariateStatistic::from_operation(checked.step.op),
                    )
                }
                SeriesOp::AddSeries
                | SeriesOp::SubtractSeries
                | SeriesOp::DivideSeries
                | SeriesOp::MultiplySeries => {
                    let other =
                        &values[checked.step.other.as_ref().expect("validated second input")];
                    input
                        .iter()
                        .zip(other)
                        .map(|(&left, &right)| {
                            scalar_value(checked.step.op, left, right, None, None)
                        })
                        .collect()
                }
                SeriesOp::And | SeriesOp::Or => {
                    let other = &values[checked
                        .step
                        .other
                        .as_ref()
                        .expect("validated second condition")];
                    input
                        .iter()
                        .zip(other)
                        .map(|(&left, &right)| {
                            scalar_value(checked.step.op, left, right, None, None)
                        })
                        .collect()
                }
                SeriesOp::Not => input
                    .iter()
                    .map(|&value| scalar_value(SeriesOp::Not, value, None, None, None))
                    .collect(),
                SeriesOp::IfElse => {
                    let other = &values[checked.step.other.as_ref().expect("validated false arm")];
                    let condition =
                        &values[checked.step.when.as_ref().expect("validated condition")];
                    input
                        .iter()
                        .zip(other)
                        .zip(condition)
                        .map(|((&true_value, &false_value), &when)| {
                            if_else_value(when, true_value, false_value)
                        })
                        .collect()
                }
                SeriesOp::Cooldown => {
                    let mut gate = CooldownGate::new(
                        checked.step.period.expect("validated cooldown period") as usize,
                    );
                    input
                        .iter()
                        .copied()
                        .map(|event| gate.push(event))
                        .collect()
                }
                SeriesOp::ReturnsSeries | SeriesOp::LogReturnsSeries => {
                    let mut result = vec![None; input.len()];
                    for i in 1..input.len() {
                        result[i] =
                            scalar_value(checked.step.op, input[i], None, input[i - 1], None);
                    }
                    result
                }
                SeriesOp::RollingFrequency => {
                    let mut window = RollingFrequency::new(
                        checked.step.period.expect("validated frequency period") as usize,
                    );
                    input
                        .iter()
                        .copied()
                        .map(|value| window.push(value))
                        .collect()
                }
                SeriesOp::RollingMean | SeriesOp::RollingSum => {
                    let period = checked.step.period.expect("validated window") as usize;
                    let mut window = RollingMean::new(period);
                    input
                        .iter()
                        .copied()
                        .map(|value| {
                            let mean = window.push(value);
                            if checked.step.op == SeriesOp::RollingSum {
                                scale_value(mean, period as f64)
                            } else {
                                mean
                            }
                        })
                        .collect()
                }
                SeriesOp::RollingMax | SeriesOp::RollingMin => rolling_extremum(
                    input,
                    checked.step.period.expect("validated extrema period") as usize,
                    checked.step.op == SeriesOp::RollingMax,
                ),
                SeriesOp::Lag => {
                    let period = checked.step.period.expect("validated lag") as usize;
                    let mut result = vec![None; input.len()];
                    if period < input.len() {
                        result[period..].copy_from_slice(&input[..input.len() - period]);
                    }
                    result
                }
                SeriesOp::GreaterThan | SeriesOp::LessThan => {
                    let threshold = checked.step.threshold.expect("validated threshold");
                    input
                        .iter()
                        .map(|&v| scalar_value(checked.step.op, v, None, None, Some(threshold)))
                        .collect()
                }
                SeriesOp::GreaterThanSeries | SeriesOp::LessThanSeries => {
                    let other = &values[checked
                        .step
                        .other
                        .as_ref()
                        .expect("validated comparison input")];
                    input
                        .iter()
                        .zip(other)
                        .map(|(&a, &b)| scalar_value(checked.step.op, a, b, None, None))
                        .collect()
                }
                SeriesOp::RisingEdge | SeriesOp::FallingEdge => {
                    let mut result = vec![None; input.len()];
                    for i in 1..input.len() {
                        result[i] =
                            scalar_value(checked.step.op, input[i], None, input[i - 1], None);
                    }
                    result
                }
                SeriesOp::ForwardReturnLabel => {
                    let horizon = checked.step.period.expect("validated horizon") as usize;
                    let condition = &values[checked.step.when.as_ref().expect("validated event")];
                    let mut result = vec![None; end];
                    for i in 0..end.min(input.len().saturating_sub(horizon)) {
                        if condition[i] == Some(1.0)
                            && let (Some(start), Some(end)) = (input[i], input[i + horizon])
                        {
                            result[i] = simple_return(start, end);
                        }
                    }
                    result
                }
            };
            values.insert(checked.step.id.clone(), output);
        }
        let diagnostics = if explain_nulls {
            self.result_steps
                .iter()
                .filter(|id| values[id.as_str()].get(at).copied().flatten().is_none())
                .map(|id| (id.clone(), self.null_cause_at(&values, id, at)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let results = self
            .result_steps
            .iter()
            .map(|id| {
                let checked = self
                    .steps
                    .iter()
                    .find(|s| &s.step.id == id)
                    .expect("checked projection");
                (
                    id.clone(),
                    (values[id].get(at).copied().flatten(), checked.unit),
                )
            })
            .collect();
        (results, diagnostics)
    }

    /// Only the projected nulls are traced. Graph depth <=8, windows <=1000,
    /// and projected results <=14 bound diagnostics independently of bar count.
    fn null_cause_at(
        &self,
        values: &BTreeMap<String, Vec<Option<f64>>>,
        id: &str,
        at: usize,
    ) -> CompositionNullCause {
        let cause = |reason| CompositionNullCause {
            reason,
            origin_step: id.to_owned(),
            origin_index: at,
        };
        let Some(checked) = self.steps.iter().find(|item| item.step.id == id) else {
            return cause("SOURCE_OBSERVATION_MISSING");
        };
        let step = &checked.step;
        let value = |name: &str, index: usize| {
            values
                .get(name)
                .and_then(|series| series.get(index))
                .copied()
                .flatten()
        };
        let trace = |name: &str, index: usize| -> Option<CompositionNullCause> {
            value(name, index)
                .is_none()
                .then(|| self.null_cause_at(values, name, index))
        };
        match step.op {
            SeriesOp::Not | SeriesOp::Cooldown => {
                trace(&step.input, at).unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::IfElse => {
                let condition = step.when.as_deref().expect("validated Boolean condition");
                if let Some(upstream) = trace(condition, at) {
                    return upstream;
                }
                let selected = if value(condition, at) == Some(1.0) {
                    &step.input
                } else {
                    step.other.as_ref().expect("validated false arm")
                };
                trace(selected, at).unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::ScaleSeries
            | SeriesOp::AbsSeries
            | SeriesOp::SignSeries
            | SeriesOp::ExpSeries => {
                trace(&step.input, at).unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::LogSeries | SeriesOp::SqrtSeries => {
                if let Some(upstream) = trace(&step.input, at) {
                    return upstream;
                }
                let input = value(&step.input, at).expect("present after trace");
                if step.op == SeriesOp::LogSeries && input <= 0.0 {
                    return cause("LOG_NON_POSITIVE_INPUT");
                }
                if step.op == SeriesOp::SqrtSeries && input < 0.0 {
                    return cause("SQRT_NEGATIVE_INPUT");
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::EmaSeries | SeriesOp::WilderSeries => {
                let period = step.period.expect("validated smoothing period") as usize;
                if at + 1 < period {
                    return cause("WARMUP");
                }
                for index in (at + 1 - period)..=at {
                    if let Some(upstream) = trace(&step.input, index) {
                        return upstream;
                    }
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::RollingZscore | SeriesOp::RollingStddev => {
                let period = step.period.expect("validated dispersion window") as usize;
                if at + 1 < period {
                    return cause("WARMUP");
                }
                let mut stats = SlidingPearson::default();
                for index in (at + 1 - period)..=at {
                    if let Some(upstream) = trace(&step.input, index) {
                        return upstream;
                    }
                    let value = value(&step.input, index).expect("present after trace");
                    stats.add(value, value);
                }
                if stats.m2_x <= 0.0 && step.op == SeriesOp::RollingZscore {
                    return cause("ZERO_VARIANCE");
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::AddSeries
            | SeriesOp::SubtractSeries
            | SeriesOp::DivideSeries
            | SeriesOp::MultiplySeries
            | SeriesOp::GreaterThanSeries
            | SeriesOp::LessThanSeries
            | SeriesOp::And
            | SeriesOp::Or => {
                let other = step.other.as_deref().expect("validated second operand");
                if let Some(upstream) = trace(&step.input, at).or_else(|| trace(other, at)) {
                    return upstream;
                }
                if step.op == SeriesOp::DivideSeries && value(other, at) == Some(0.0) {
                    return cause("DIVISION_BY_ZERO");
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::RollingPearson | SeriesOp::RollingBeta => {
                let period = step.period.expect("validated correlation window") as usize;
                if at + 1 < period {
                    return cause("WARMUP");
                }
                let other = step.other.as_deref().expect("validated second input");
                for index in (at + 1 - period)..=at {
                    if let Some(upstream) =
                        trace(&step.input, index).or_else(|| trace(other, index))
                    {
                        return upstream;
                    }
                }
                let mut stats = SlidingPearson::default();
                for index in (at + 1 - period)..=at {
                    stats.add(
                        value(&step.input, index).unwrap(),
                        value(other, index).unwrap(),
                    );
                }
                let constant_predictor = step.op == SeriesOp::RollingBeta
                    && (at + 1 - period..=at).all(|index| value(other, index) == value(other, at));
                if constant_predictor
                    || stats.m2_y <= 0.0
                    || (step.op == SeriesOp::RollingPearson && stats.m2_x <= 0.0)
                {
                    return cause("ZERO_VARIANCE");
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::ReturnsSeries | SeriesOp::LogReturnsSeries => {
                if at == 0 {
                    return cause("WARMUP");
                }
                if let Some(upstream) =
                    trace(&step.input, at - 1).or_else(|| trace(&step.input, at))
                {
                    return upstream;
                }
                if value(&step.input, at - 1).is_some_and(|v| v <= 0.0)
                    || value(&step.input, at).is_some_and(|v| v <= 0.0)
                {
                    return cause("NON_POSITIVE_RETURN_INPUT");
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::RollingMean
            | SeriesOp::RollingSum
            | SeriesOp::RollingMax
            | SeriesOp::RollingMin
            | SeriesOp::RollingRange
            | SeriesOp::RollingQuantile
            | SeriesOp::RollingFrequency => {
                let period = step.period.expect("validated window") as usize;
                if at + 1 < period {
                    return cause("WARMUP");
                }
                for index in (at + 1 - period)..=at {
                    if let Some(upstream) = trace(&step.input, index) {
                        return upstream;
                    }
                }
                cause("NON_FINITE_RESULT")
            }
            SeriesOp::Lag => {
                let period = step.period.expect("validated lag") as usize;
                if at < period {
                    return cause("WARMUP");
                }
                trace(&step.input, at - period).unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::GreaterThan | SeriesOp::LessThan => {
                trace(&step.input, at).unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::RisingEdge | SeriesOp::FallingEdge => {
                if at == 0 {
                    return cause("WARMUP");
                }
                trace(&step.input, at - 1)
                    .or_else(|| trace(&step.input, at))
                    .unwrap_or_else(|| cause("NON_FINITE_RESULT"))
            }
            SeriesOp::ForwardReturnLabel => {
                let horizon = step.period.expect("validated horizon") as usize;
                let Some(end) = at
                    .checked_add(horizon)
                    .filter(|end| *end < values[&step.input].len())
                else {
                    return cause("OUTCOME_UNCONFIRMED");
                };
                let condition = step.when.as_deref().expect("validated event");
                if let Some(upstream) = trace(condition, at) {
                    return upstream;
                }
                if value(condition, at) != Some(1.0) {
                    return cause("EVENT_NOT_TRIGGERED");
                }
                if let Some(upstream) = trace(&step.input, at).or_else(|| trace(&step.input, end)) {
                    return upstream;
                }
                if value(&step.input, at).is_some_and(|v| v <= 0.0)
                    || value(&step.input, end).is_some_and(|v| v <= 0.0)
                {
                    return cause("NON_POSITIVE_RETURN_INPUT");
                }
                cause("NON_FINITE_RESULT")
            }
        }
    }
}
