//! Independent descriptive event research on an exact closed OHLCV grid.
//! A causal condition is compiled once with the existing QueryPlan and
//! stream. The future endpoint is attached separately and is never an input
//! to that stream. No position, execution simulator, I/O or trading policy.

use crate::{
    query_plan::{CheckedComposition, CompositionAdmissionError, Unit},
    statistics::sample::{frequency, summarize},
    stream::{CausalGraphStream, ClosedBar, simple_return},
    time_series::ClosedRange,
};
pub use okx_research_protocol::strategy_contract::{EVENT_STUDY_VERSION, EventStudySpec};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCondition {
    Triggered,
    NotTriggered,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EventOutcome {
    Confirmed {
        outcome_closed_ms: u64,
        return_ratio: f64,
    },
    HorizonUnconfirmed,
    MissingEndpoint,
    NonFiniteReturn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventObservation {
    pub decision_closed_ms: u64,
    pub condition: EventCondition,
    pub outcome: EventOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDistribution {
    pub eligible: usize,
    pub confirmed: usize,
    pub horizon_unconfirmed: usize,
    pub missing_endpoint: usize,
    pub nonfinite_return: usize,
    pub positive: usize,
    pub negative: usize,
    pub unchanged: usize,
    /// Empirical positive frequency with confirmed as denominator.
    pub positive_frequency: Option<f64>,
    pub mean_return_ratio: Option<f64>,
    pub min_return_ratio: Option<f64>,
    pub p05_return_ratio: Option<f64>,
    pub p25_return_ratio: Option<f64>,
    pub median_return_ratio: Option<f64>,
    pub p75_return_ratio: Option<f64>,
    pub p95_return_ratio: Option<f64>,
    pub max_return_ratio: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventStudySummary {
    pub range: ClosedRange,
    pub horizon_bars: u16,
    pub unknown_conditions: usize,
    pub event_frequency: Option<f64>,
    pub events: EventDistribution,
    pub non_events: EventDistribution,
    /// All known-condition observations, with the same endpoint horizon and
    /// availability rule as the event and non-event cohorts.
    pub baseline: EventDistribution,
    /// Overlapping return horizons are not independent samples. This
    /// descriptive study supplies no significance or confidence claim.
    pub independent_samples_assumed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventStudyResult {
    pub summary: EventStudySummary,
    pub rows: Vec<EventObservation>,
}

#[derive(Default)]
struct Cohort {
    samples: Vec<f64>,
    horizon_unconfirmed: usize,
    missing_endpoint: usize,
    nonfinite_return: usize,
}

impl Cohort {
    fn push(&mut self, outcome: EventOutcome) {
        match outcome {
            EventOutcome::Confirmed { return_ratio, .. } => self.samples.push(return_ratio),
            EventOutcome::HorizonUnconfirmed => self.horizon_unconfirmed += 1,
            EventOutcome::MissingEndpoint => self.missing_endpoint += 1,
            EventOutcome::NonFiniteReturn => self.nonfinite_return += 1,
        }
    }

    fn finish(self) -> EventDistribution {
        let distribution = summarize(self.samples);
        let confirmed = distribution.count;
        EventDistribution {
            eligible: confirmed
                + self.horizon_unconfirmed
                + self.missing_endpoint
                + self.nonfinite_return,
            confirmed,
            horizon_unconfirmed: self.horizon_unconfirmed,
            missing_endpoint: self.missing_endpoint,
            nonfinite_return: self.nonfinite_return,
            positive: distribution.positive,
            negative: distribution.negative,
            unchanged: distribution.unchanged,
            positive_frequency: frequency(distribution.positive, confirmed),
            mean_return_ratio: distribution.mean,
            min_return_ratio: distribution.min,
            p05_return_ratio: distribution.p05,
            p25_return_ratio: distribution.p25,
            median_return_ratio: distribution.median,
            p75_return_ratio: distribution.p75,
            p95_return_ratio: distribution.p95,
            max_return_ratio: distribution.max,
        }
    }
}

/// Prepared, single-use evaluation. Protocol admission precedes source I/O;
/// the existing checked composition owns units, causality and compute work.
#[derive(Debug)]
pub struct CheckedCausalCondition {
    column: CheckedCausalColumn,
}

/// One typed causal column on the same closed decision clock.
#[derive(Debug)]
pub struct CheckedCausalColumn {
    range: ClosedRange,
    step: String,
    unit: Unit,
    stream: CausalGraphStream,
    work_units: u64,
}

impl CheckedCausalCondition {
    pub fn compile(
        graph: &crate::query_plan::CompositionRequest,
        range: ClosedRange,
    ) -> Result<Self, String> {
        Self::compile_typed(graph, range).map_err(Into::into)
    }

    pub fn compile_typed(
        graph: &crate::query_plan::CompositionRequest,
        range: ClosedRange,
    ) -> Result<Self, CompositionAdmissionError> {
        let column = CheckedCausalColumn::compile_with_unit(graph, range, |unit| {
            if matches!(unit, Unit::Boolean | Unit::Event) {
                Ok(())
            } else {
                Err("event_study.graph:BOOLEAN_OR_EVENT_REQUIRED".into())
            }
        })?;
        Ok(Self { column })
    }

    pub fn estimated_work_units(&self) -> u64 {
        self.column.estimated_work_units()
    }

    pub fn evaluate(
        mut self,
        bars: &[ClosedBar],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Vec<EventCondition>, String> {
        validate_grid(self.column.range, bars, &mut cancelled)?;
        let mut conditions = Vec::with_capacity(bars.len());
        for &bar in bars {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            conditions.push(self.observe(bar)?);
        }
        Ok(conditions)
    }

    fn observe(&mut self, bar: ClosedBar) -> Result<EventCondition, String> {
        EventCondition::from_projection(self.column.observe(bar)?)
    }
}

impl CheckedCausalColumn {
    pub fn compile_typed(
        graph: &crate::query_plan::CompositionRequest,
        range: ClosedRange,
    ) -> Result<Self, CompositionAdmissionError> {
        Self::compile_with_unit(graph, range, |_| Ok(()))
    }

    fn compile_with_unit(
        graph: &crate::query_plan::CompositionRequest,
        range: ClosedRange,
        admit: impl FnOnce(Unit) -> Result<(), CompositionAdmissionError>,
    ) -> Result<Self, CompositionAdmissionError> {
        let checked_range = ClosedRange::strict(range.start_ms, range.end_ms, range.timeframe_ms)
            .map_err(|reason| format!("event_study.range:{reason}"))?;
        if checked_range != range
            || !(1..=10_000).contains(&range.expected_bars)
            || i64::try_from(range.end_ms).is_err()
        {
            return Err("event_study.range:INVALID_PINNED_GRID".into());
        }
        if graph.result_steps.len() != 1 {
            return Err("event_study.graph:SINGLE_CONDITION_REQUIRED".into());
        }
        let checked = CheckedComposition::compile_typed(graph.clone(), range.expected_bars)?;
        let condition_step = checked.result_steps()[0].clone();
        let unit = checked
            .steps()
            .iter()
            .find(|step| step.step.id == condition_step)
            .ok_or("event_study.graph:CONDITION_NOT_FOUND")?
            .unit;
        admit(unit)?;
        let work_units = checked.estimated_work_units(range.expected_bars)?;
        let stream = CausalGraphStream::new(&checked)?;
        Ok(Self {
            range,
            step: condition_step,
            unit,
            stream,
            work_units,
        })
    }

    pub fn estimated_work_units(&self) -> u64 {
        self.work_units
    }

    pub fn unit(&self) -> Unit {
        self.unit
    }

    pub fn evaluate(
        mut self,
        bars: &[ClosedBar],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Vec<Option<f64>>, String> {
        validate_grid(self.range, bars, &mut cancelled)?;
        let mut values = Vec::with_capacity(bars.len());
        for &bar in bars {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            values.push(self.observe(bar)?);
        }
        Ok(values)
    }

    fn observe(&mut self, bar: ClosedBar) -> Result<Option<f64>, String> {
        let values = self.stream.on_closed_bar(bar)?;
        Ok(values[&self.step].0)
    }
}

impl EventCondition {
    pub fn from_projection(value: Option<f64>) -> Result<Self, String> {
        match value {
            Some(1.0) => Ok(Self::Triggered),
            Some(0.0) => Ok(Self::NotTriggered),
            None => Ok(Self::Unknown),
            _ => Err("event_study.graph:INVALID_CONDITION_VALUE".into()),
        }
    }
}

#[derive(Debug)]
pub struct CheckedEventStudy {
    range: ClosedRange,
    horizon_bars: u16,
    condition: CheckedCausalCondition,
}

impl CheckedEventStudy {
    pub fn compile(spec: &EventStudySpec, range: ClosedRange) -> Result<Self, String> {
        Self::compile_typed(spec, range).map_err(Into::into)
    }

    pub fn compile_typed(
        spec: &EventStudySpec,
        range: ClosedRange,
    ) -> Result<Self, CompositionAdmissionError> {
        if spec.version != EVENT_STUDY_VERSION {
            return Err("event_study.version:UNSUPPORTED".into());
        }
        if !(1..=1000).contains(&spec.horizon_bars) {
            return Err("event_study.horizon_bars:INVALID".into());
        }
        Ok(Self {
            range,
            horizon_bars: spec.horizon_bars,
            condition: CheckedCausalCondition::compile_typed(&spec.graph, range)?,
        })
    }

    /// Source owner supplies the verified immutable grid. Missing fields are
    /// explicit None; omitted, duplicated or shifted timestamps are rejected.
    /// Endpoint returns do not assert continuity of intra-horizon prices.
    pub fn evaluate(
        mut self,
        bars: &[ClosedBar],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<EventStudyResult, String> {
        validate_grid(self.range, bars, &mut cancelled)?;
        let mut rows = Vec::with_capacity(bars.len());
        let mut events = Cohort::default();
        let mut non_events = Cohort::default();
        let mut baseline = Cohort::default();
        let mut unknown_conditions = 0;
        for (index, &bar) in bars.iter().enumerate() {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            let condition = self.condition.observe(bar)?;
            let decision_closed_ms =
                self.range.start_ms + (index as u64 + 1) * self.range.timeframe_ms;
            let outcome = match bars.get(index + usize::from(self.horizon_bars)) {
                None => EventOutcome::HorizonUnconfirmed,
                Some(future) => match (bar.close, future.close) {
                    (Some(start), Some(end)) => match simple_return(start, end) {
                        Some(return_ratio) => EventOutcome::Confirmed {
                            outcome_closed_ms: decision_closed_ms
                                + u64::from(self.horizon_bars) * self.range.timeframe_ms,
                            return_ratio,
                        },
                        None => EventOutcome::NonFiniteReturn,
                    },
                    _ => EventOutcome::MissingEndpoint,
                },
            };
            match condition {
                EventCondition::Triggered => {
                    events.push(outcome);
                    baseline.push(outcome);
                }
                EventCondition::NotTriggered => {
                    non_events.push(outcome);
                    baseline.push(outcome);
                }
                EventCondition::Unknown => unknown_conditions += 1,
            }
            rows.push(EventObservation {
                decision_closed_ms,
                condition,
                outcome,
            });
        }
        let events = events.finish();
        let non_events = non_events.finish();
        let baseline = baseline.finish();
        if cancelled() {
            return Err("CANCELLED".into());
        }
        Ok(EventStudyResult {
            summary: EventStudySummary {
                range: self.range,
                horizon_bars: self.horizon_bars,
                unknown_conditions,
                event_frequency: frequency(events.eligible, baseline.eligible),
                events,
                non_events,
                baseline,
                independent_samples_assumed: false,
            },
            rows,
        })
    }
}

fn validate_grid(
    range: ClosedRange,
    bars: &[ClosedBar],
    cancelled: &mut impl FnMut() -> bool,
) -> Result<(), String> {
    if bars.len() as u64 != range.expected_bars {
        return Err("event_study.source:GRID_MISMATCH".into());
    }
    for (index, bar) in bars.iter().enumerate() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let open_ms = range.start_ms + index as u64 * range.timeframe_ms;
        if i64::try_from(open_ms).ok() != Some(bar.timestamp_ms) {
            return Err("event_study.source:GRID_MISMATCH".into());
        }
        if [bar.open, bar.high, bar.low, bar.close]
            .into_iter()
            .flatten()
            .any(|value| !value.is_finite() || value <= 0.0)
            || bar
                .volume
                .is_some_and(|value| !value.is_finite() || value < 0.0)
        {
            return Err("event_study.source:INVALID_OHLCV".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TF: u64 = 60_000;

    fn spec() -> EventStudySpec {
        serde_json::from_value(json!({
            "version": EVENT_STUDY_VERSION,
            "graph": {
                "version": "okx.market.composition/v1",
                "steps": [
                    {"id":"previous","op":"lag","input":"close","period":1},
                    {"id":"ratio","op":"divide_series","input":"close","other":"previous"},
                    {"id":"above","op":"greater_than","input":"ratio","threshold":0.97},
                    {"id":"event","op":"not","input":"above"}
                ],
                "result_steps": ["event"]
            },
            "horizon_bars": 2
        }))
        .unwrap()
    }

    fn bars(prices: &[Option<f64>]) -> Vec<ClosedBar> {
        prices
            .iter()
            .enumerate()
            .map(|(index, &close)| ClosedBar {
                timestamp_ms: (index as u64 * TF) as i64,
                close,
                ..Default::default()
            })
            .collect()
    }

    fn range(bars: &[ClosedBar]) -> ClosedRange {
        ClosedRange::strict(0, bars.len() as u64 * TF, TF).unwrap()
    }

    fn evaluate(bars: &[ClosedBar]) -> EventStudyResult {
        CheckedEventStudy::compile(&spec(), range(bars))
            .unwrap()
            .evaluate(bars, || false)
            .unwrap()
    }

    #[test]
    fn raw_price_event_and_comparable_baseline_match_independent_oracle() {
        let bars = bars(&[
            Some(100.0),
            Some(96.0),
            Some(100.0),
            Some(94.0),
            Some(100.0),
            Some(99.0),
        ]);
        let actual = evaluate(&bars);
        assert_eq!(actual.summary.unknown_conditions, 1);
        assert_eq!(actual.summary.event_frequency, Some(2.0 / 5.0));
        assert_eq!(actual.summary.events.eligible, 2);
        assert_eq!(actual.summary.events.confirmed, 2);
        assert_eq!(actual.summary.events.positive, 1);
        assert_eq!(actual.summary.events.negative, 1);
        assert_eq!(actual.summary.events.positive_frequency, Some(0.5));
        assert_eq!(actual.summary.baseline.eligible, 5);
        assert_eq!(actual.summary.baseline.confirmed, 3);
        assert_eq!(actual.summary.baseline.horizon_unconfirmed, 2);
        assert_eq!(actual.summary.baseline.positive_frequency, Some(1.0 / 3.0));
        assert_eq!(actual.summary.non_events.confirmed, 1);
        assert_eq!(actual.summary.non_events.unchanged, 1);
        let negative = 94.0 / 96.0 - 1.0;
        let positive = 99.0 / 94.0 - 1.0;
        assert_eq!(actual.summary.events.min_return_ratio, Some(negative));
        assert_eq!(actual.summary.events.max_return_ratio, Some(positive));
        assert_eq!(
            actual.summary.events.median_return_ratio,
            Some((negative + positive) / 2.0)
        );
        assert_eq!(
            actual.rows[1].outcome,
            EventOutcome::Confirmed {
                outcome_closed_ms: 4 * TF,
                return_ratio: negative,
            }
        );
        assert_eq!(actual.rows[0].condition, EventCondition::Unknown);
        assert!(!actual.summary.independent_samples_assumed);
        assert_eq!(actual, evaluate(&bars));
    }

    #[test]
    fn six_bar_decline_and_twenty_four_bar_outcome_match_price_oracle() {
        let tf = 3_600_000;
        let prices: Vec<f64> = (0..96)
            .map(|index| 100.0 - 0.9 * (index % 12) as f64 + (index / 12) as f64)
            .collect();
        let bars: Vec<ClosedBar> = prices
            .iter()
            .enumerate()
            .map(|(index, &close)| ClosedBar {
                timestamp_ms: index as i64 * tf as i64,
                close: Some(close),
                ..Default::default()
            })
            .collect();
        let range = ClosedRange::strict(0, bars.len() as u64 * tf, tf).unwrap();
        let mut study = spec();
        study.graph.steps[0].period = Some(6);
        study.horizon_bars = 24;
        let actual = CheckedEventStudy::compile(&study, range)
            .unwrap()
            .evaluate(&bars, || false)
            .unwrap();
        let mut eligible = 0;
        let mut confirmed = 0;
        let mut positive = 0;
        for (index, row) in actual.rows.iter().enumerate() {
            if index < 6 {
                assert_eq!(row.condition, EventCondition::Unknown);
                continue;
            }
            let triggered = prices[index] / prices[index - 6] <= 0.97;
            assert_eq!(
                row.condition,
                if triggered {
                    EventCondition::Triggered
                } else {
                    EventCondition::NotTriggered
                }
            );
            if triggered {
                eligible += 1;
            }
            if index + 24 >= prices.len() {
                assert_eq!(row.outcome, EventOutcome::HorizonUnconfirmed);
            } else {
                let expected = prices[index + 24] / prices[index] - 1.0;
                assert_eq!(
                    row.outcome,
                    EventOutcome::Confirmed {
                        outcome_closed_ms: (index as u64 + 25) * tf,
                        return_ratio: expected,
                    }
                );
                if triggered {
                    confirmed += 1;
                    positive += usize::from(expected > 0.0);
                }
            }
        }
        assert!(eligible > confirmed && confirmed > 0);
        assert!(eligible < prices.len() - 6);
        assert_eq!(actual.summary.unknown_conditions, 6);
        assert_eq!(actual.summary.events.eligible, eligible);
        assert_eq!(actual.summary.events.confirmed, confirmed);
        assert_eq!(actual.summary.events.positive, positive);
        assert_eq!(
            actual.summary.events.positive_frequency,
            Some(positive as f64 / confirmed as f64)
        );
        assert_eq!(actual.summary.baseline.horizon_unconfirmed, 24);
    }

    #[test]
    fn missing_endpoints_tail_and_unknown_condition_are_not_zero_returns() {
        let bars = bars(&[Some(100.0), Some(96.0), Some(100.0), None, Some(100.0)]);
        let actual = evaluate(&bars);
        assert_eq!(actual.rows[1].condition, EventCondition::Triggered);
        assert_eq!(actual.rows[1].outcome, EventOutcome::MissingEndpoint);
        assert_eq!(actual.summary.events.confirmed, 0);
        assert_eq!(actual.summary.events.missing_endpoint, 1);
        assert_eq!(actual.summary.events.positive_frequency, None);
        assert_eq!(actual.summary.events.median_return_ratio, None);
        assert_eq!(actual.rows[3].condition, EventCondition::Unknown);
        assert_eq!(actual.rows[4].condition, EventCondition::Unknown);
        assert_eq!(actual.rows[4].outcome, EventOutcome::HorizonUnconfirmed);
        assert_eq!(actual.summary.baseline.eligible, 2);
        assert_eq!(actual.summary.baseline.confirmed, 1);
    }

    #[test]
    fn future_mutation_changes_outcomes_not_past_conditions() {
        let initial = bars(&[Some(100.0), Some(96.0), Some(100.0), Some(94.0)]);
        let mut changed = initial.clone();
        changed[3].close = Some(120.0);
        let original = evaluate(&initial);
        let revised = evaluate(&changed);
        for index in 0..3 {
            assert_eq!(
                original.rows[index].condition,
                revised.rows[index].condition
            );
        }
        assert_ne!(original.rows[1].outcome, revised.rows[1].outcome);
    }

    #[test]
    fn rejects_wrong_units_future_features_grid_mismatch_and_cancel() {
        let bars = bars(&[Some(100.0), Some(96.0), Some(100.0)]);
        let mut wrong = spec();
        wrong.graph.result_steps = vec!["ratio".into()];
        assert!(
            CheckedEventStudy::compile(&wrong, range(&bars))
                .unwrap_err()
                .contains("BOOLEAN_OR_EVENT_REQUIRED")
        );
        let mut leaked = spec();
        leaked.graph.steps.push(
            serde_json::from_value(json!({
                "id":"edge","op":"rising_edge","input":"event"
            }))
            .unwrap(),
        );
        leaked.graph.steps.push(
            serde_json::from_value(json!({
                "id":"label","op":"forward_return_label","input":"close",
                "when":"edge","period":1
            }))
            .unwrap(),
        );
        assert!(CheckedEventStudy::compile(&leaked, range(&bars)).is_err());
        let mut shifted = bars.clone();
        shifted[1].timestamp_ms += 1;
        assert_eq!(
            CheckedEventStudy::compile(&spec(), range(&bars))
                .unwrap()
                .evaluate(&shifted, || false)
                .unwrap_err(),
            "event_study.source:GRID_MISMATCH"
        );
        assert_eq!(
            CheckedEventStudy::compile(&spec(), range(&bars))
                .unwrap()
                .evaluate(&bars, || true)
                .unwrap_err(),
            "CANCELLED"
        );
    }
}
