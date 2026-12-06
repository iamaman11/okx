//! Native-grid features and a common causal decision graph. This is a typed
//! binding of the existing compiler, stream and closed-series join, not a
//! second numerical engine or a trading signal/position interface.
use crate::{
    joint_series::{
        ClosedJoinPolicy, ClosedJoinResult, ClosedSeries, MAX_JOINT_SERIES_BARS,
        join_closed_series_with_cancel,
    },
    query_plan::{
        CheckedComposition, CompositionAdmissionError, CompositionFailure, CompositionFailureReason,
        CompositionLocation, CompositionRequest, DataAvailability, MAX_COMPOSITION_STEPS,
        MAX_COMPOSITION_WORK_UNITS, SeriesOp, SeriesSource, Unit,
    },
    stream::{CausalGraphStream, ClosedBar},
    time_series::ClosedRange,
};
use okx_research_protocol::named_graph::valid_identifier;
use std::collections::BTreeMap;

/// The caller binds each name to one verified immutable source grid. The
/// unit is inferred from its native graph, not asserted by the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeGraphPort {
    pub name: String,
    pub range: ClosedRange,
    pub graph: CompositionRequest,
    pub join: ClosedJoinPolicy,
}

#[derive(Debug)]
struct CheckedPort {
    range: ClosedRange,
    join: ClosedJoinPolicy,
    unit: Unit,
    output: String,
    stream: CausalGraphStream,
}

/// Only this owner may hold a graph compiled against external port names.
/// It never exposes that checked plan to the ordinary candle/batch evaluator.
#[derive(Debug)]
pub struct CheckedMultivariate {
    decision_range: ClosedRange,
    ports: BTreeMap<String, CheckedPort>,
    stream: CausalGraphStream,
    output_units: BTreeMap<String, Unit>,
    work_units: u64,
    cells: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultivariatePortEvidence {
    pub native_range: ClosedRange,
    pub unit: Unit,
    pub join: ClosedJoinPolicy,
    pub projection: ClosedJoinResult,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultivariateColumn {
    pub unit: Unit,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MultivariateResult {
    pub decision_range: ClosedRange,
    pub availability: DataAvailability,
    pub ports: BTreeMap<String, MultivariatePortEvidence>,
    pub columns: BTreeMap<String, MultivariateColumn>,
}

fn check_range(range: ClosedRange) -> Result<(), String> {
    if ClosedRange::strict(range.start_ms, range.end_ms, range.timeframe_ms).ok() != Some(range)
        || range.expected_bars > MAX_JOINT_SERIES_BARS
        || i64::try_from(range.end_ms).is_err()
    {
        return Err("multivariate:INVALID_CLOSED_RANGE".into());
    }
    Ok(())
}

fn add_budget(total: &mut u64, increment: u64, maximum: u64, error: &str) -> Result<(), String> {
    *total = total
        .checked_add(increment)
        .filter(|sum| *sum <= maximum)
        .ok_or_else(|| error.to_owned())?;
    Ok(())
}

impl CheckedMultivariate {
    /// Compile every native feature and the dependent decision graph before
    /// the source owner loads any data. Only dimensionless or logical native
    /// projections can cross instruments. Raw price/quantity arithmetic
    /// requires explicit instrument/currency semantics, not just equal Unit.
    pub fn compile(
        decision_range: ClosedRange,
        inputs: Vec<NativeGraphPort>,
        graph: CompositionRequest,
    ) -> Result<Self, String> {
        Self::compile_typed(decision_range, inputs, graph).map_err(Into::into)
    }

    pub fn compile_typed(
        decision_range: ClosedRange,
        inputs: Vec<NativeGraphPort>,
        graph: CompositionRequest,
    ) -> Result<Self, CompositionAdmissionError> {
        check_range(decision_range)?;
        // Three input references per existing atomic step (input/other/when).
        // A larger input roster cannot contribute to this bounded graph.
        if inputs.is_empty() || inputs.len() > MAX_COMPOSITION_STEPS * 3 {
            return Err("multivariate:PORT_COUNT".into());
        }
        let mut native_bars = 0u64;
        let mut work = 0u64;
        let mut cells = 0u64;
        let mut ports = BTreeMap::new();
        let mut units = BTreeMap::new();
        // Keep authored order for diagnostics; the evaluator's sorted map is
        // not an index into the submitted port roster.
        let port_names = inputs
            .iter()
            .map(|port| port.name.clone())
            .collect::<Vec<_>>();
        for (port_index, input) in inputs.into_iter().enumerate() {
            check_range(input.range)?;
            if !valid_identifier(&input.name)
                || SeriesSource::parse(&input.name).is_some()
                || ports.contains_key(&input.name)
            {
                return Err(
                    format!("multivariate:INVALID_OR_DUPLICATE_PORT:{}", input.name).into(),
                );
            }
            add_budget(
                &mut native_bars,
                input.range.expected_bars,
                MAX_JOINT_SERIES_BARS,
                "multivariate:TOTAL_NATIVE_BARS_LIMIT",
            )?;
            let checked = CheckedComposition::compile_typed(input.graph, input.range.expected_bars)
                .map_err(|failure| CompositionAdmissionError::from(failure).at_port(port_index))?;
            if checked.result_steps().len() != 1 {
                return Err(format!("multivariate:SINGLE_NATIVE_PROJECTION:{}", input.name).into());
            }
            let output = checked.result_steps()[0].clone();
            let unit = checked
                .steps()
                .iter()
                .find(|step| step.step.id == output)
                .expect("checked native projection")
                .unit;
            if !matches!(
                unit,
                Unit::Ratio | Unit::Coefficient | Unit::Boolean | Unit::Event
            ) {
                return Err(CompositionAdmissionError::from(CompositionFailure::at(
                    CompositionLocation::Result { index: 0 },
                    CompositionFailureReason::UnboundDimensionalPort { actual_unit: unit },
                ))
                .at_port(port_index));
            }
            // An event is an occurrence at one instant, not state to hold.
            if unit == Unit::Event && input.join != ClosedJoinPolicy::ExactClosed {
                return Err(
                    format!("multivariate:EVENT_REQUIRES_EXACT_CLOSE:{}", input.name).into(),
                );
            }
            add_budget(
                &mut work,
                checked.estimated_work_units(input.range.expected_bars)?,
                MAX_COMPOSITION_WORK_UNITS,
                "multivariate:WORK_LIMIT",
            )?;
            add_budget(
                &mut work,
                input.range.expected_bars + decision_range.expected_bars,
                MAX_COMPOSITION_WORK_UNITS,
                "multivariate:WORK_LIMIT",
            )?;
            add_budget(
                &mut cells,
                checked.estimated_cells()
                    + input.range.expected_bars
                    + 2 * decision_range.expected_bars,
                8_000_000,
                "multivariate:CELLS_LIMIT",
            )?;
            let stream = CausalGraphStream::new(&checked)?;
            units.insert(input.name.clone(), unit);
            ports.insert(
                input.name,
                CheckedPort {
                    range: input.range,
                    join: input.join,
                    unit,
                    output,
                    stream,
                },
            );
        }
        let checked =
            CheckedComposition::compile_bound(graph, decision_range.expected_bars, Some(&units))?;
        for (port_index, name) in port_names.iter().enumerate() {
            if !checked.uses_source(name) {
                return Err(CompositionAdmissionError::from(CompositionFailure::at(
                    CompositionLocation::Graph,
                    CompositionFailureReason::UnusedPort,
                ))
                .at_port(port_index));
            }
        }
        // A repeated/as-of return is not another statistical sample. Until
        // per-node independent sample provenance is available, a decision
        // graph with bivariate windows must use the same exact native grid
        // for every declared port. Other graphs explicitly use decision time.
        if checked.steps().iter().any(|step| {
            matches!(
                step.step.op,
                SeriesOp::RollingPearson | SeriesOp::RollingBeta
            )
        }) && ports.values().any(|port| {
            port.join != ClosedJoinPolicy::ExactClosed
                || port.range.timeframe_ms != decision_range.timeframe_ms
        }) {
            return Err("multivariate:BIVARIATE_REQUIRES_EXACT_NATIVE_TIMEFRAME".into());
        }
        add_budget(
            &mut work,
            checked.estimated_work_units(decision_range.expected_bars)?,
            MAX_COMPOSITION_WORK_UNITS,
            "multivariate:WORK_LIMIT",
        )?;
        add_budget(
            &mut cells,
            checked.estimated_cells()
                + decision_range.expected_bars * checked.result_steps().len() as u64,
            8_000_000,
            "multivariate:CELLS_LIMIT",
        )?;
        let output_units = checked
            .steps()
            .iter()
            .filter(|step| checked.result_steps().contains(&step.step.id))
            .map(|step| (step.step.id.clone(), step.unit))
            .collect();
        let names = ports.keys().map(String::as_str).collect::<Vec<_>>();
        let stream = CausalGraphStream::new_with_ports(&checked, &names)?;
        Ok(Self {
            decision_range,
            ports,
            stream,
            output_units,
            work_units: work,
            cells,
        })
    }

    /// Reserve the original closed bars and derived output before a source
    /// transform. The ordinary graph budget already accounts for evaluation.
    pub fn reserve_source_transform(
        &mut self,
        native_bars: u64,
        derived_bars: u64,
    ) -> Result<(), String> {
        let extra = native_bars
            .checked_add(derived_bars)
            .ok_or("multivariate:WORK_LIMIT")?;
        let mut work = self.work_units;
        let mut cells = self.cells;
        add_budget(
            &mut work,
            extra,
            MAX_COMPOSITION_WORK_UNITS,
            "multivariate:WORK_LIMIT",
        )?;
        add_budget(&mut cells, extra, 8_000_000, "multivariate:CELLS_LIMIT")?;
        self.work_units = work;
        self.cells = cells;
        Ok(())
    }

    pub fn estimated_work_units(&self) -> u64 {
        self.work_units
    }

    pub fn port_units(&self) -> BTreeMap<String, Unit> {
        self.ports
            .iter()
            .map(|(name, port)| (name.clone(), port.unit))
            .collect()
    }

    pub fn output_units(&self) -> &BTreeMap<String, Unit> {
        &self.output_units
    }

    /// Bind by exact port name, not positional caller order. The service must
    /// verify artifact SHA, instrument, range and source evidence first.
    /// A closed-candle timestamp is not historic publication evidence.
    pub fn evaluate(
        mut self,
        sources: &BTreeMap<String, &[ClosedBar]>,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<MultivariateResult, String> {
        if sources.len() != self.ports.len()
            || self.ports.keys().any(|name| !sources.contains_key(name))
        {
            return Err("multivariate:SOURCE_ROSTER_MISMATCH".into());
        }
        let mut evidence = BTreeMap::new();
        for (name, port) in &mut self.ports {
            let bars = sources[name];
            if bars.len() as u64 != port.range.expected_bars {
                return Err(format!("multivariate:NATIVE_GRID_MISMATCH:{name}"));
            }
            let mut values = Vec::with_capacity(bars.len());
            for (index, bar) in bars.iter().enumerate() {
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let open_ms = port.range.start_ms + index as u64 * port.range.timeframe_ms;
                if i64::try_from(open_ms).ok() != Some(bar.timestamp_ms) {
                    return Err(format!("multivariate:NATIVE_GRID_MISMATCH:{name}"));
                }
                if [bar.open, bar.high, bar.low, bar.close]
                    .into_iter()
                    .flatten()
                    .any(|value| !value.is_finite() || value <= 0.0)
                    || bar
                        .volume
                        .is_some_and(|value| !value.is_finite() || value < 0.0)
                {
                    return Err(format!("multivariate:INVALID_CANDLE:{name}"));
                }
                let projected = port.stream.on_closed_bar(*bar)?;
                values.push(projected[&port.output].0);
            }
            let projection = join_closed_series_with_cancel(
                self.decision_range,
                ClosedSeries {
                    range: port.range,
                    values: &values,
                },
                port.join,
                &mut cancelled,
            )
            .map_err(str::to_owned)?;
            evidence.insert(
                name.clone(),
                MultivariatePortEvidence {
                    native_range: port.range,
                    unit: port.unit,
                    join: port.join,
                    projection,
                },
            );
        }
        let count = self.decision_range.expected_bars as usize;
        let mut columns = self
            .output_units
            .into_iter()
            .map(|(name, unit)| {
                (
                    name,
                    MultivariateColumn {
                        unit,
                        values: Vec::with_capacity(count),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut row = vec![None; evidence.len()];
        for index in 0..count {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            let close_ms = self.decision_range.start_ms
                + (index as u64 + 1) * self.decision_range.timeframe_ms;
            for (value, port) in row.iter_mut().zip(evidence.values()) {
                *value = port.projection.values[index];
            }
            let projected = self.stream.on_aligned_row(close_ms as i64, &row)?;
            for (name, (value, unit)) in projected {
                let column = columns.get_mut(&name).expect("checked output");
                debug_assert_eq!(column.unit, unit);
                column.values.push(value);
            }
        }
        Ok(MultivariateResult {
            decision_range: self.decision_range,
            availability: DataAvailability::HistoricalPublicationTimeUnverified,
            ports: evidence,
            columns,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{joint_series::ClosedJoinGap, query_plan::COMPOSITION_VERSION};
    use serde_json::{Value, json};
    use std::num::NonZeroU64;

    fn graph(steps: Value, result: &str) -> CompositionRequest {
        serde_json::from_value(json!({
            "version": COMPOSITION_VERSION,
            "steps": steps,
            "result_steps": [result]
        }))
        .unwrap()
    }

    fn grid(timeframe: u64) -> ClosedRange {
        ClosedRange::strict(0, 6_000, timeframe).unwrap()
    }

    fn bars(timeframe: u64, prices: &[f64]) -> Vec<ClosedBar> {
        prices
            .iter()
            .enumerate()
            .map(|(index, price)| ClosedBar {
                timestamp_ms: (index as u64 * timeframe) as i64,
                close: Some(*price),
                ..Default::default()
            })
            .collect()
    }

    fn port(name: &str, timeframe: u64, join: ClosedJoinPolicy) -> NativeGraphPort {
        NativeGraphPort {
            name: name.into(),
            range: grid(timeframe),
            graph: graph(
                json!([{"id":"ret","op":"returns_series","input":"close"}]),
                "ret",
            ),
            join,
        }
    }

    fn inputs() -> Vec<NativeGraphPort> {
        vec![
            port("btc", 1_000, ClosedJoinPolicy::ExactClosed),
            port(
                "eth",
                2_000,
                ClosedJoinPolicy::LastCompleted {
                    max_age_ms: NonZeroU64::new(1_000).unwrap(),
                },
            ),
            port("sol", 1_000, ClosedJoinPolicy::ExactClosed),
        ]
    }

    fn expression() -> CompositionRequest {
        graph(
            json!([
                {"id":"sum","op":"add_series","input":"btc","other":"eth"},
                {"id":"spread","op":"subtract_series","input":"sum","other":"sol"}
            ]),
            "spread",
        )
    }

    #[test]
    fn three_native_grids_match_independent_price_oracle_and_future_prefix() {
        let a = [100.0, 110.0, 120.0, 126.0, 131.0, 145.0];
        let b = [50.0, 55.0, 60.0];
        let c = [20.0, 21.0, 22.0, 23.0, 24.0, 25.0];
        let evaluate = |a: &[f64], b: &[f64], c: &[f64]| {
            let a = bars(1_000, a);
            let b = bars(2_000, b);
            let c = bars(1_000, c);
            let sources = BTreeMap::from([
                ("sol".into(), c.as_slice()),
                ("btc".into(), a.as_slice()),
                ("eth".into(), b.as_slice()),
            ]);
            CheckedMultivariate::compile(grid(1_000), inputs(), expression())
                .unwrap()
                .evaluate(&sources, || false)
                .unwrap()
        };
        let result = evaluate(&a, &b, &c);
        let column = &result.columns["spread"];
        assert_eq!(column.unit, Unit::Ratio);
        assert_eq!(&column.values[..3], &[None, None, None]);
        for i in 3usize..6 {
            let j = i.div_ceil(2) - 1;
            let expected = a[i] / a[i - 1] - 1.0 + b[j] / b[j - 1] - 1.0 - (c[i] / c[i - 1] - 1.0);
            assert!((column.values[i].unwrap() - expected).abs() < 1e-12);
        }
        assert_eq!(result.ports["eth"].projection.coverage.matched, 3);
        assert_eq!(
            result.ports["eth"].projection.gaps[0],
            Some(ClosedJoinGap::NoCompletedSourceBar)
        );
        assert_eq!(
            result.availability,
            DataAvailability::HistoricalPublicationTimeUnverified
        );
        let changed = evaluate(
            &[100.0, 110.0, 120.0, 126.0, 500.0, 400.0],
            &[50.0, 55.0, 1000.0],
            &c,
        );
        assert_eq!(&column.values[..4], &changed.columns["spread"].values[..4]);
    }

    #[test]
    fn compiler_rejects_unbound_price_repeat_samples_and_undeclared_sources() {
        let mut bad = inputs();
        bad[0].graph = graph(
            json!([{"id":"p","op":"scale_series","input":"close","factor":1.0}]),
            "p",
        );
        assert!(
            CheckedMultivariate::compile(grid(1_000), bad, expression())
                .unwrap_err()
                .contains("UNBOUND_DIMENSIONAL_PORT")
        );
        let pearson = graph(
            json!([
                {"id":"corr","op":"rolling_pearson","input":"btc","other":"eth","period":30},
                {"id":"corr2","op":"rolling_pearson","input":"sol","other":"eth","period":30},
                {"id":"total","op":"add_series","input":"corr","other":"corr2"}
            ]),
            "total",
        );
        assert!(
            CheckedMultivariate::compile(grid(1_000), inputs(), pearson)
                .unwrap_err()
                .contains("BIVARIATE_REQUIRES_EXACT_NATIVE_TIMEFRAME")
        );
        let unknown = graph(
            json!([{"id":"p","op":"returns_series","input":"close"}]),
            "p",
        );
        assert!(
            CheckedMultivariate::compile(grid(1_000), inputs(), unknown)
                .unwrap_err()
                .contains("UNKNOWN_OR_FORWARD_STEP")
        );
        let mut duplicate = inputs();
        duplicate[1].name = "btc".into();
        assert!(
            CheckedMultivariate::compile(grid(1_000), duplicate, expression())
                .unwrap_err()
                .contains("INVALID_OR_DUPLICATE_PORT")
        );
    }

    #[test]
    fn port_admission_reports_authored_index_and_actual_unit() {
        let mut dimensional = inputs();
        dimensional[1].graph = graph(
            json!([{"id":"p","op":"scale_series","input":"close","factor":1.0}]),
            "p",
        );
        let diagnostic = CheckedMultivariate::compile_typed(grid(1_000), dimensional, expression())
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(diagnostic.port_index, Some(1));
        assert_eq!(
            diagnostic.location,
            CompositionLocation::Result { index: 0 }
        );
        assert_eq!(
            diagnostic.reason,
            CompositionFailureReason::UnboundDimensionalPort {
                actual_unit: Unit::Price
            }
        );

        let mut unused = inputs();
        unused.swap(0, 2);
        let decision = graph(
            json!([{"id":"sum","op":"add_series","input":"btc","other":"eth"}]),
            "sum",
        );
        let diagnostic = CheckedMultivariate::compile_typed(grid(1_000), unused, decision)
            .unwrap_err()
            .diagnostic()
            .unwrap();
        assert_eq!(diagnostic.port_index, Some(0));
        assert_eq!(diagnostic.location, CompositionLocation::Graph);
        assert_eq!(diagnostic.reason, CompositionFailureReason::UnusedPort);
        assert_eq!(diagnostic.variant_index, None);
    }

    #[test]
    fn missing_grid_and_cancellation_never_return_partial_success() {
        let a = bars(1_000, &[100.0; 6]);
        let b = bars(2_000, &[50.0; 3]);
        let c = bars(1_000, &[20.0; 6]);
        let sources = BTreeMap::from([
            ("btc".into(), a.as_slice()),
            ("eth".into(), b.as_slice()),
            ("sol".into(), c.as_slice()),
        ]);
        let checked = || CheckedMultivariate::compile(grid(1_000), inputs(), expression()).unwrap();
        assert_eq!(
            checked().evaluate(&sources, || true).unwrap_err(),
            "CANCELLED"
        );
        let mut short = sources.clone();
        short.insert("sol".into(), &c[..5]);
        assert_eq!(
            checked().evaluate(&short, || false).unwrap_err(),
            "multivariate:NATIVE_GRID_MISMATCH:sol"
        );
        let mut missing = sources;
        missing.remove("eth");
        assert_eq!(
            checked().evaluate(&missing, || false).unwrap_err(),
            "multivariate:SOURCE_ROSTER_MISMATCH"
        );
    }
}
