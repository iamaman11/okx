//! Future-outcome evaluation and fixed chronological validation.
//! Consume already checked causal conditions, not strategy positions or
//! price forecasts. The feature graph never receives these future labels.
pub use crate::statistics::sample::{HacContrastProfile, HorizonContrast, SampleDistribution};
use crate::{
    event_study::EventCondition,
    query_plan::MAX_COMPOSITION_WORK_UNITS,
    statistics::sample::{frequency, horizon_contrast_profile, summarize},
    stream::{ClosedBar, simple_return},
    time_series::ClosedRange,
};
pub use okx_research_protocol::strategy_contract::{
    FutureOutcome, HYPOTHESIS_OUTCOME_VERSION, HypothesisOutcomeSpec, ThresholdDirection,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeUnit {
    Ratio,
    Bars,
}

/// A crossing-time distribution uses bars, but its event/non-event
/// contrast compares hit probabilities, not censored durations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContrastEstimand {
    MeanOutcomeDifference,
    CrossingProbabilityDifference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionPartition {
    Train,
    Purged,
    Holdout,
    UnconfirmedTail,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutcomeValue {
    Observed { value: f64 },
    RightCensored,
    MissingPath,
    NonFinite,
    Purged,
    HorizonUnconfirmed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisObservation {
    pub decision_closed_ms: u64,
    pub horizon_closed_ms: Option<u64>,
    pub partition: DecisionPartition,
    pub condition: EventCondition,
    /// Fixed decision-grid stride, independent of observed condition or label.
    pub disjoint_horizon_sample: bool,
    pub outcome: OutcomeValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeDistribution {
    pub eligible: usize,
    pub missing_path: usize,
    pub nonfinite: usize,
    pub right_censored: usize,
    /// For first-crossing only. Confirmed crossings / (crossings + censored).
    /// Other metrics have no crossing probability.
    pub crossing_frequency: Option<f64>,
    /// Censored times are not samples and are never encoded as zero.
    pub observed: SampleDistribution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionCohorts {
    pub decisions: usize,
    pub unknown_conditions: usize,
    pub event_frequency: Option<f64>,
    pub events: OutcomeDistribution,
    pub non_events: OutcomeDistribution,
    pub baseline: OutcomeDistribution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartitionSummary {
    pub all: ConditionCohorts,
    pub disjoint_horizons: ConditionCohorts,
    /// Mean outcome (or crossing probability) event minus non-event, on all decisions.
    pub uncertainty: HacContrastProfile,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisSummary {
    pub range: ClosedRange,
    pub spec: HypothesisOutcomeSpec,
    pub unit: OutcomeUnit,
    pub contrast_estimand: ContrastEstimand,
    pub contrast_unit: OutcomeUnit,
    pub train: PartitionSummary,
    pub holdout: PartitionSummary,
    pub purged_decisions: usize,
    pub unconfirmed_tail_decisions: usize,
    pub disjoint_stride_bars: u16,
    /// Even non-overlapping intervals may be serially dependent.
    pub independent_samples_assumed: bool,
    pub statistical_significance_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisResult {
    pub summary: HypothesisSummary,
    pub rows: Vec<HypothesisObservation>,
}

#[derive(Default)]
struct Cohort {
    samples: Vec<f64>,
    missing_path: usize,
    nonfinite: usize,
    right_censored: usize,
}

impl Cohort {
    fn push(&mut self, value: OutcomeValue) {
        match value {
            OutcomeValue::Observed { value } => self.samples.push(value),
            OutcomeValue::RightCensored => self.right_censored += 1,
            OutcomeValue::MissingPath => self.missing_path += 1,
            OutcomeValue::NonFinite => self.nonfinite += 1,
            OutcomeValue::Purged | OutcomeValue::HorizonUnconfirmed => {
                unreachable!("only complete-horizon partitions enter cohorts")
            }
        }
    }

    fn finish(self, crossing: bool) -> OutcomeDistribution {
        let observed = summarize(self.samples);
        OutcomeDistribution {
            eligible: observed.count + self.missing_path + self.nonfinite + self.right_censored,
            missing_path: self.missing_path,
            nonfinite: self.nonfinite,
            right_censored: self.right_censored,
            crossing_frequency: if crossing {
                frequency(observed.count, observed.count + self.right_censored)
            } else {
                None
            },
            observed,
        }
    }
}

#[derive(Default)]
struct Cohorts {
    events: Cohort,
    non_events: Cohort,
    baseline: Cohort,
    unknown_conditions: usize,
}

impl Cohorts {
    fn push(&mut self, condition: EventCondition, value: OutcomeValue) {
        match condition {
            EventCondition::Triggered => self.events.push(value),
            EventCondition::NotTriggered => self.non_events.push(value),
            EventCondition::Unknown => {
                self.unknown_conditions += 1;
                return;
            }
        }
        self.baseline.push(value);
    }

    fn finish(self, crossing: bool) -> ConditionCohorts {
        let events = self.events.finish(crossing);
        let non_events = self.non_events.finish(crossing);
        let baseline = self.baseline.finish(crossing);
        ConditionCohorts {
            decisions: baseline.eligible + self.unknown_conditions,
            unknown_conditions: self.unknown_conditions,
            event_frequency: frequency(events.eligible, baseline.eligible),
            events,
            non_events,
            baseline,
        }
    }
}

#[derive(Default)]
struct Partition {
    all: Cohorts,
    disjoint: Cohorts,
}

impl Partition {
    fn push(&mut self, row: &HypothesisObservation) {
        self.all.push(row.condition, row.outcome);
        if row.disjoint_horizon_sample {
            self.disjoint.push(row.condition, row.outcome);
        }
    }

    fn finish(self, crossing: bool, uncertainty: HacContrastProfile) -> PartitionSummary {
        PartitionSummary {
            all: self.all.finish(crossing),
            disjoint_horizons: self.disjoint.finish(crossing),
            uncertainty,
        }
    }
}

/// A checked, immutable outcome recipe. The Research owner separately
/// compiles the condition graph and verifies the SHA-pinned source(s).
#[derive(Debug)]
pub struct CheckedOutcomeStudy {
    range: ClosedRange,
    spec: HypothesisOutcomeSpec,
    split: usize,
    work_units: u64,
}

impl CheckedOutcomeStudy {
    pub fn compile(spec: HypothesisOutcomeSpec, range: ClosedRange) -> Result<Self, String> {
        if spec.version != HYPOTHESIS_OUTCOME_VERSION {
            return Err("hypothesis.version:UNSUPPORTED".into());
        }
        if ClosedRange::strict(range.start_ms, range.end_ms, range.timeframe_ms).ok() != Some(range)
            || !(1..=10_000).contains(&range.expected_bars)
            || i64::try_from(range.end_ms).is_err()
        {
            return Err("hypothesis.range:INVALID_PINNED_GRID".into());
        }
        if !(1..=1000).contains(&spec.horizon_bars) {
            return Err("hypothesis.horizon_bars:INVALID".into());
        }
        if let FutureOutcome::FirstLevelCrossing {
            direction,
            threshold_bps,
        } = spec.outcome
            && (threshold_bps == 0
                || (direction == ThresholdDirection::Down && threshold_bps >= 10_000))
        {
            return Err("hypothesis.outcome:INVALID_THRESHOLD".into());
        }
        let split_ms = spec.train_end_closed_ms;
        if split_ms <= range.start_ms
            || split_ms >= range.end_ms
            || !split_ms.is_multiple_of(range.timeframe_ms)
        {
            return Err("hypothesis.split:INVALID_CLOSED_BOUNDARY".into());
        }
        let split = ((split_ms - range.start_ms) / range.timeframe_ms) as usize;
        let horizon = usize::from(spec.horizon_bars);
        if split <= horizon || range.expected_bars as usize - split <= horizon {
            return Err("hypothesis.split:INSUFFICIENT_COMPLETE_HORIZONS".into());
        }
        // Three bounded Bartlett windows share one influence-score pass.
        // Each eligible lag is shorter than its partition, hence each window
        // accumulation costs less than twice the decision count.
        let work_units = range.expected_bars
            * (16
                + match spec.outcome {
                    FutureOutcome::TerminalReturn => 1,
                    _ => u64::from(spec.horizon_bars),
                });
        if work_units > MAX_COMPOSITION_WORK_UNITS {
            return Err("hypothesis:WORK_LIMIT".into());
        }
        Ok(Self {
            range,
            spec,
            split,
            work_units,
        })
    }

    /// The caller adds these units to the condition graph's checked work.
    pub fn estimated_work_units(&self) -> u64 {
        self.work_units
    }

    /// Exact decision-grid condition roster; each value is produced by a
    /// checked causal graph on the same grid. Outcome bars may come from a
    /// different verified instrument but must share the exact grid.
    pub fn evaluate(
        self,
        conditions: &[EventCondition],
        bars: &[ClosedBar],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<HypothesisResult, String> {
        if conditions.len() != bars.len() || bars.len() as u64 != self.range.expected_bars {
            return Err("hypothesis.source:GRID_MISMATCH".into());
        }
        for (index, bar) in bars.iter().enumerate() {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            let open_ms = self.range.start_ms + index as u64 * self.range.timeframe_ms;
            if i64::try_from(open_ms).ok() != Some(bar.timestamp_ms) {
                return Err("hypothesis.source:GRID_MISMATCH".into());
            }
            if [bar.open, bar.high, bar.low, bar.close]
                .into_iter()
                .flatten()
                .any(|value| !value.is_finite() || value <= 0.0)
                || bar
                    .volume
                    .is_some_and(|value| !value.is_finite() || value < 0.0)
                || bar.high.zip(bar.low).is_some_and(|(high, low)| high < low)
                || [bar.open, bar.close].into_iter().flatten().any(|value| {
                    bar.high.is_some_and(|high| high < value)
                        || bar.low.is_some_and(|low| low > value)
                })
            {
                return Err("hypothesis.source:INVALID_OHLCV".into());
            }
        }
        let horizon = usize::from(self.spec.horizon_bars);
        let crossing = matches!(self.spec.outcome, FutureOutcome::FirstLevelCrossing { .. });
        let mut train = Partition::default();
        let mut holdout = Partition::default();
        let mut purged = 0;
        let mut tail = 0;
        let mut rows = Vec::with_capacity(bars.len());
        for (index, &condition) in conditions.iter().enumerate() {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            let end = index + horizon;
            let partition = if index < self.split {
                if end < self.split {
                    DecisionPartition::Train
                } else {
                    DecisionPartition::Purged
                }
            } else if end < bars.len() {
                DecisionPartition::Holdout
            } else {
                DecisionPartition::UnconfirmedTail
            };
            let (outcome, disjoint) = match partition {
                DecisionPartition::Train | DecisionPartition::Holdout => {
                    let origin = if partition == DecisionPartition::Train {
                        0
                    } else {
                        self.split
                    };
                    (
                        measure(self.spec.outcome, &bars[index..=end], &mut cancelled)?,
                        (index - origin).is_multiple_of(horizon),
                    )
                }
                DecisionPartition::Purged => {
                    purged += 1;
                    (OutcomeValue::Purged, false)
                }
                DecisionPartition::UnconfirmedTail => {
                    tail += 1;
                    (OutcomeValue::HorizonUnconfirmed, false)
                }
            };
            let row = HypothesisObservation {
                decision_closed_ms: self.range.start_ms
                    + (index as u64 + 1) * self.range.timeframe_ms,
                horizon_closed_ms: (end < bars.len())
                    .then(|| self.range.start_ms + (end as u64 + 1) * self.range.timeframe_ms),
                partition,
                condition,
                disjoint_horizon_sample: disjoint,
                outcome,
            };
            match partition {
                DecisionPartition::Train => train.push(&row),
                DecisionPartition::Holdout => holdout.push(&row),
                DecisionPartition::Purged | DecisionPartition::UnconfirmedTail => {}
            }
            rows.push(row);
        }
        let train_uncertainty = partition_contrast(
            &rows[..self.split - horizon],
            crossing,
            horizon,
            &mut cancelled,
        )?;
        let holdout_uncertainty = partition_contrast(
            &rows[self.split..bars.len() - horizon],
            crossing,
            horizon,
            &mut cancelled,
        )?;
        let train = train.finish(crossing, train_uncertainty);
        let holdout = holdout.finish(crossing, holdout_uncertainty);
        if cancelled() {
            return Err("CANCELLED".into());
        }
        Ok(HypothesisResult {
            summary: HypothesisSummary {
                range: self.range,
                unit: if crossing {
                    OutcomeUnit::Bars
                } else {
                    OutcomeUnit::Ratio
                },
                contrast_estimand: if crossing {
                    ContrastEstimand::CrossingProbabilityDifference
                } else {
                    ContrastEstimand::MeanOutcomeDifference
                },
                contrast_unit: OutcomeUnit::Ratio,
                train,
                holdout,
                purged_decisions: purged,
                unconfirmed_tail_decisions: tail,
                disjoint_stride_bars: self.spec.horizon_bars,
                independent_samples_assumed: false,
                statistical_significance_verified: false,
                spec: self.spec,
            },
            rows,
        })
    }
}

fn partition_contrast(
    rows: &[HypothesisObservation],
    crossing: bool,
    horizon: usize,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<HacContrastProfile, String> {
    let mut observed = Vec::with_capacity(rows.len());
    for row in rows {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let event = match row.condition {
            EventCondition::Triggered => Some(true),
            EventCondition::NotTriggered => Some(false),
            EventCondition::Unknown => None,
        };
        let value = match row.outcome {
            OutcomeValue::Observed { value } => Some(if crossing { 1.0 } else { value }),
            OutcomeValue::RightCensored if crossing => Some(0.0),
            _ => None,
        };
        observed.push(event.zip(value));
    }
    horizon_contrast_profile(&observed, horizon, cancelled)
}

/// The start close is an anchor, not an observed future high/low.
/// A level hit refers to a completed candle's reported extreme, not the
/// ordering of ticks or a hypothetical fill inside the candle.
fn measure(
    kind: FutureOutcome,
    bars: &[ClosedBar],
    cancelled: &mut impl FnMut() -> bool,
) -> Result<OutcomeValue, String> {
    let Some(anchor) = bars[0].close else {
        return Ok(OutcomeValue::MissingPath);
    };
    if kind == FutureOutcome::TerminalReturn {
        return Ok(match bars.last().and_then(|bar| bar.close) {
            Some(end) => observed(simple_return(anchor, end)),
            None => OutcomeValue::MissingPath,
        });
    }
    let mut extreme = 0.0_f64;
    let mut peak = anchor;
    let mut first_hit = None;
    for (offset, bar) in bars[1..].iter().enumerate() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let price = match kind {
            FutureOutcome::MaximumUpwardExcursion
            | FutureOutcome::FirstLevelCrossing {
                direction: ThresholdDirection::Up,
                ..
            } => bar.high,
            FutureOutcome::MaximumDownwardExcursion
            | FutureOutcome::FirstLevelCrossing {
                direction: ThresholdDirection::Down,
                ..
            } => bar.low,
            FutureOutcome::ClosePathDrawdown => bar.close,
            FutureOutcome::TerminalReturn => unreachable!(),
        };
        let Some(price) = price else {
            // Complete-horizon comparison: do not infer a hit/no-hit from
            // an incomplete path, even if an earlier reported bar hit.
            return Ok(OutcomeValue::MissingPath);
        };
        let Some(value) = simple_return(anchor, price) else {
            return Ok(OutcomeValue::NonFinite);
        };
        match kind {
            FutureOutcome::MaximumUpwardExcursion => extreme = extreme.max(value),
            FutureOutcome::MaximumDownwardExcursion => extreme = extreme.min(value),
            FutureOutcome::ClosePathDrawdown => {
                peak = peak.max(price);
                let Some(drawdown) = simple_return(peak, price) else {
                    return Ok(OutcomeValue::NonFinite);
                };
                extreme = extreme.max(-drawdown);
            }
            FutureOutcome::FirstLevelCrossing {
                direction,
                threshold_bps,
            } => {
                let threshold = f64::from(threshold_bps) / 10_000.0;
                let ratio = price / anchor;
                let reached = match direction {
                    ThresholdDirection::Up => ratio >= 1.0 + threshold,
                    ThresholdDirection::Down => ratio <= 1.0 - threshold,
                };
                if reached && first_hit.is_none() {
                    first_hit = Some((offset + 1) as f64);
                }
            }
            FutureOutcome::TerminalReturn => unreachable!(),
        }
    }
    Ok(
        if matches!(kind, FutureOutcome::FirstLevelCrossing { .. }) {
            first_hit.map_or(OutcomeValue::RightCensored, |value| {
                OutcomeValue::Observed { value }
            })
        } else {
            OutcomeValue::Observed { value: extreme }
        },
    )
}

fn observed(value: Option<f64>) -> OutcomeValue {
    value.map_or(OutcomeValue::NonFinite, |value| OutcomeValue::Observed {
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TF: u64 = 60_000;

    fn bars(prices: &[f64]) -> Vec<ClosedBar> {
        prices
            .iter()
            .enumerate()
            .map(|(index, &price)| ClosedBar {
                timestamp_ms: (index as u64 * TF) as i64,
                close: Some(price),
                high: Some(price + 1.0),
                low: Some(price - 1.0),
                ..Default::default()
            })
            .collect()
    }

    fn recipe(kind: FutureOutcome) -> HypothesisOutcomeSpec {
        HypothesisOutcomeSpec {
            version: HYPOTHESIS_OUTCOME_VERSION.into(),
            horizon_bars: 2,
            train_end_closed_ms: 5 * TF,
            outcome: kind,
        }
    }

    fn evaluate(kind: FutureOutcome, bars: &[ClosedBar]) -> HypothesisResult {
        let conditions = (0..bars.len())
            .map(|index| {
                if index % 2 == 0 {
                    EventCondition::Triggered
                } else {
                    EventCondition::NotTriggered
                }
            })
            .collect::<Vec<_>>();
        let range = ClosedRange::strict(0, bars.len() as u64 * TF, TF).unwrap();
        CheckedOutcomeStudy::compile(recipe(kind), range)
            .unwrap()
            .evaluate(&conditions, bars, || false)
            .unwrap()
    }

    fn assert_value(row: &HypothesisObservation, expected: f64) {
        let OutcomeValue::Observed { value } = row.outcome else {
            panic!("expected observed outcome: {:?}", row.outcome);
        };
        assert!((value - expected).abs() < 1e-12);
    }

    #[test]
    fn raw_price_outcomes_and_split_match_independent_oracle() {
        let bars = bars(&[
            100.0, 110.0, 99.0, 100.0, 101.0, 100.0, 102.0, 100.0, 99.0, 98.0,
        ]);
        for (kind, expected) in [
            (FutureOutcome::TerminalReturn, -0.01),
            (FutureOutcome::MaximumUpwardExcursion, 0.11),
            (FutureOutcome::MaximumDownwardExcursion, -0.02),
            (FutureOutcome::ClosePathDrawdown, 0.10),
        ] {
            let actual = evaluate(kind, &bars);
            assert_value(&actual.rows[0], expected);
            assert_eq!(actual.summary.train.all.decisions, 3);
            assert_eq!(actual.summary.train.uncertainty.event_observations, 2);
            assert_eq!(actual.summary.train.uncertainty.non_event_observations, 1);
            assert_eq!(actual.summary.train.uncertainty.omitted_observations, 0);
            assert_eq!(actual.summary.holdout.all.decisions, 3);
            assert_eq!(actual.summary.purged_decisions, 2);
            assert_eq!(actual.summary.unconfirmed_tail_decisions, 2);
            assert_eq!(actual.summary.train.disjoint_horizons.decisions, 2);
            assert_eq!(actual.summary.holdout.disjoint_horizons.decisions, 2);
            assert_eq!(actual.rows[2].horizon_closed_ms, Some(5 * TF));
            assert_eq!(actual.rows[3].outcome, OutcomeValue::Purged);
            assert_eq!(actual.rows[4].partition, DecisionPartition::Purged);
            assert_eq!(actual.rows[8].outcome, OutcomeValue::HorizonUnconfirmed);
            assert!(!actual.summary.independent_samples_assumed);
            assert!(!actual.summary.statistical_significance_verified);
        }
    }

    #[test]
    fn crossing_censoring_and_missing_path_are_distinct() {
        let mut bars = bars(&[
            100.0, 110.0, 99.0, 100.0, 101.0, 100.0, 102.0, 100.0, 99.0, 98.0,
        ]);
        let kind = FutureOutcome::FirstLevelCrossing {
            direction: ThresholdDirection::Up,
            threshold_bps: 500,
        };
        let result = evaluate(kind, &bars);
        assert_value(&result.rows[0], 1.0);
        assert_eq!(result.summary.unit, OutcomeUnit::Bars);
        assert_eq!(result.summary.contrast_unit, OutcomeUnit::Ratio);
        assert_eq!(
            result.summary.contrast_estimand,
            ContrastEstimand::CrossingProbabilityDifference
        );
        assert_eq!(result.rows[1].outcome, OutcomeValue::RightCensored);
        assert_eq!(result.summary.train.all.baseline.observed.count, 1);
        assert_eq!(result.summary.train.all.baseline.right_censored, 2);
        assert_eq!(
            result.summary.train.all.baseline.crossing_frequency,
            Some(1.0 / 3.0)
        );
        assert_eq!(result.summary.holdout.all.baseline.observed.count, 0);
        assert_eq!(result.summary.holdout.all.baseline.observed.mean, None);
        bars[2].high = None;
        let missing = evaluate(kind, &bars);
        assert_eq!(missing.rows[0].outcome, OutcomeValue::MissingPath);
        assert_eq!(missing.rows[1].outcome, OutcomeValue::MissingPath);
        assert_eq!(missing.summary.train.all.baseline.missing_path, 2);
        assert_eq!(
            missing.summary.train.all.baseline.crossing_frequency,
            Some(0.0)
        );
    }

    #[test]
    fn holdout_changes_cannot_change_training_and_purged_labels() {
        let original = bars(&[
            100.0, 110.0, 99.0, 100.0, 101.0, 100.0, 102.0, 100.0, 99.0, 98.0,
        ]);
        let changed = bars(&[
            100.0, 110.0, 99.0, 100.0, 101.0, 500.0, 200.0, 300.0, 600.0, 500.0,
        ]);
        let before = evaluate(FutureOutcome::TerminalReturn, &original);
        let after = evaluate(FutureOutcome::TerminalReturn, &changed);
        assert_eq!(before.summary.train, after.summary.train);
        assert_eq!(&before.rows[..5], &after.rows[..5]);
        assert_ne!(before.summary.holdout, after.summary.holdout);
    }

    #[test]
    fn crossing_contrast_includes_censored_times_as_non_hits() {
        let bars = bars(&[
            100.0, 110.0, 99.0, 100.0, 101.0, 100.0, 102.0, 100.0, 99.0, 98.0,
        ]);
        let actual = evaluate(
            FutureOutcome::FirstLevelCrossing {
                direction: ThresholdDirection::Up,
                threshold_bps: 500,
            },
            &bars,
        );
        assert_eq!(
            actual.summary.train.uncertainty.lags[0].estimate,
            HorizonContrast::InsufficientSample
        );
        let mut rows = actual.rows[..3].to_vec();
        let mut extra = rows[1].clone();
        extra.outcome = OutcomeValue::Observed { value: 2.0 };
        rows.push(extra);
        let HorizonContrast::Estimated { difference, .. } =
            partition_contrast(&rows, true, 2, &mut || false)
                .unwrap()
                .lags[0]
                .estimate
        else {
            panic!("expected crossing probability contrast");
        };
        assert_eq!(difference, 0.0);
    }

    #[test]
    fn invalid_grid_split_and_cancel_refuse_without_result() {
        let bars = bars(&[100.0; 10]);
        let range = ClosedRange::strict(0, 10 * TF, TF).unwrap();
        let spec = recipe(FutureOutcome::TerminalReturn);
        let mut invalid = spec.clone();
        invalid.train_end_closed_ms = 2 * TF;
        assert!(CheckedOutcomeStudy::compile(invalid, range).is_err());
        let invalid = recipe(FutureOutcome::FirstLevelCrossing {
            direction: ThresholdDirection::Down,
            threshold_bps: 10_000,
        });
        assert!(CheckedOutcomeStudy::compile(invalid, range).is_err());
        let conditions = [EventCondition::Unknown; 10];
        let checked = || CheckedOutcomeStudy::compile(spec.clone(), range).unwrap();
        assert_eq!(
            checked().evaluate(&conditions, &bars, || true).unwrap_err(),
            "CANCELLED"
        );
        assert_eq!(
            checked()
                .evaluate(&conditions[..9], &bars, || false)
                .unwrap_err(),
            "hypothesis.source:GRID_MISMATCH"
        );
        let unknown = checked().evaluate(&conditions, &bars, || false).unwrap();
        assert_eq!(unknown.summary.train.all.unknown_conditions, 3);
        assert_eq!(unknown.summary.train.all.baseline.observed.mean, None);
    }
}
