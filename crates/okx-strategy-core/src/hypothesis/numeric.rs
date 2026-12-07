//! Descriptive numeric predictor study on the existing purged outcome grid.
//! The caller supplies one causally checked column with its original unit.
//! No condition coercion, p-value, model selection or trading authority.

use super::{CheckedOutcomeStudy, DecisionPartition, FutureOutcome, OutcomeValue, contrast_target};
use crate::{
    query_plan::Unit, statistics::online_bivariate::OnlineBivariateMoments, stream::ClosedBar,
};
use serde::{Deserialize, Serialize};

/// Descriptive fit admission, not a significance or effective-sample claim.
pub const MIN_NUMERIC_TRAIN_PAIRS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumericFitStatus {
    Available,
    InsufficientPairs,
    ConstantPredictor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericAssociation {
    pub eligible: usize,
    pub paired: usize,
    pub missing_predictor: usize,
    pub missing_outcome: usize,
    pub missing_both: usize,
    pub pearson: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericFit {
    pub intercept: f64,
    pub slope: f64,
    pub train_mean_outcome: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericScore {
    pub paired: usize,
    pub model_rmse: Option<f64>,
    pub train_mean_rmse: Option<f64>,
    pub r_squared_vs_train_mean: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericObservation {
    pub decision_closed_ms: u64,
    pub horizon_closed_ms: Option<u64>,
    pub partition: DecisionPartition,
    pub predictor: Option<f64>,
    pub outcome: OutcomeValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericPeriod {
    pub start_ms: u64,
    pub end_ms: u64,
    pub purged_tail_decisions: usize,
    pub association: NumericAssociation,
    pub score: NumericScore,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericHypothesisSummary {
    pub predictor_unit: Unit,
    /// True for a binary crossing indicator, not crossing duration.
    pub crossing_indicator: bool,
    pub train: NumericAssociation,
    pub holdout: NumericAssociation,
    pub fit_status: NumericFitStatus,
    pub fit: Option<NumericFit>,
    pub holdout_score: NumericScore,
    pub holdout_periods: Vec<NumericPeriod>,
    pub independent_samples_assumed: bool,
    pub statistical_significance_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NumericHypothesisResult {
    pub summary: NumericHypothesisSummary,
    pub rows: Vec<NumericObservation>,
}

pub fn validate_numeric_predictor_unit(unit: Unit) -> Result<(), String> {
    if matches!(unit, Unit::Boolean | Unit::Event | Unit::OutcomeRatio) {
        return Err("hypothesis.numeric:CAUSAL_NUMERIC_UNIT_REQUIRED".into());
    }
    Ok(())
}

fn association(
    rows: &[NumericObservation],
    crossing: bool,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<(NumericAssociation, OnlineBivariateMoments), String> {
    let mut moments = OnlineBivariateMoments::default();
    let mut missing_predictor = 0;
    let mut missing_outcome = 0;
    let mut missing_both = 0;
    for row in rows {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        match (row.predictor, contrast_target(row.outcome, crossing)) {
            (Some(x), Some(y)) => {
                moments.add(x, y);
                if !moments.is_finite() {
                    return Err("hypothesis.numeric:STATISTICS_OVERFLOW".into());
                }
            }
            (None, Some(_)) => missing_predictor += 1,
            (Some(_), None) => missing_outcome += 1,
            (None, None) => missing_both += 1,
        }
    }
    let summary = NumericAssociation {
        eligible: rows.len(),
        paired: moments.n,
        missing_predictor,
        missing_outcome,
        missing_both,
        pearson: if moments.n >= 3 {
            moments.coefficient()
        } else {
            None
        },
    };
    Ok((summary, moments))
}

fn fit(moments: &OnlineBivariateMoments) -> Result<(NumericFitStatus, Option<NumericFit>), String> {
    if moments.n < MIN_NUMERIC_TRAIN_PAIRS {
        return Ok((NumericFitStatus::InsufficientPairs, None));
    }
    if moments.m2_x <= 0.0 {
        return Ok((NumericFitStatus::ConstantPredictor, None));
    }
    let (intercept, slope) = moments.linear_coefficients();
    if !intercept.is_finite() || !slope.is_finite() {
        return Err("hypothesis.numeric:FIT_OVERFLOW".into());
    }
    Ok((
        NumericFitStatus::Available,
        Some(NumericFit {
            intercept,
            slope,
            train_mean_outcome: moments.mean_y,
        }),
    ))
}

fn score(
    rows: &[NumericObservation],
    crossing: bool,
    model: Option<NumericFit>,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<NumericScore, String> {
    let mut errors = OnlineBivariateMoments::default();
    if let Some(model) = model {
        for row in rows {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            if let (Some(x), Some(y)) = (row.predictor, contrast_target(row.outcome, crossing)) {
                let residual = y - model.slope.mul_add(x, model.intercept);
                let baseline = y - model.train_mean_outcome;
                errors.add(residual, baseline);
                if !errors.is_finite() {
                    return Err("hypothesis.numeric:SCORE_OVERFLOW".into());
                }
            }
        }
    }
    let rmse = |m2: f64, mean: f64| ((m2 / errors.n as f64).max(0.0) + mean * mean).sqrt();
    let (model_rmse, train_mean_rmse, r_squared_vs_train_mean) = if errors.n == 0 {
        (None, None, None)
    } else {
        let model_rmse = rmse(errors.m2_x, errors.mean_x);
        let baseline = rmse(errors.m2_y, errors.mean_y);
        let r_squared = if baseline > 0.0 {
            let ratio = model_rmse / baseline;
            Some(1.0 - ratio * ratio)
        } else {
            None
        };
        if !model_rmse.is_finite()
            || !baseline.is_finite()
            || r_squared.is_some_and(|value| !value.is_finite())
        {
            return Err("hypothesis.numeric:SCORE_OVERFLOW".into());
        }
        (Some(model_rmse), Some(baseline), r_squared)
    };
    Ok(NumericScore {
        paired: errors.n,
        model_rmse,
        train_mean_rmse,
        r_squared_vs_train_mean,
    })
}

impl CheckedOutcomeStudy {
    /// Descriptive association and train-only one-predictor OLS. The holdout
    /// uses the frozen fit and training mean, never a holdout-fitted model.
    /// The existing outcome validation, exact label clock and work cap apply.
    pub fn evaluate_numeric(
        self,
        predictor_unit: Unit,
        predictors: &[Option<f64>],
        bars: &[ClosedBar],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<NumericHypothesisResult, String> {
        validate_numeric_predictor_unit(predictor_unit)?;
        if self.spec.minimum_effect_bps.is_some() {
            return Err("hypothesis.numeric:CONTRAST_EFFECT_NOT_APPLICABLE".into());
        }
        if predictors.len() != bars.len() {
            return Err("hypothesis.source:GRID_MISMATCH".into());
        }
        self.validate_outcome_bars(bars, &mut cancelled)?;
        let horizon = usize::from(self.spec.horizon_bars);
        let crossing = matches!(self.spec.outcome, FutureOutcome::FirstLevelCrossing { .. });
        let mut rows = Vec::with_capacity(bars.len());
        for (index, &predictor) in predictors.iter().enumerate() {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            if predictor.is_some_and(|value| !value.is_finite()) {
                return Err("hypothesis.numeric:NONFINITE_PREDICTOR".into());
            }
            let label = self.label_at(index, bars, &mut cancelled)?;
            rows.push(NumericObservation {
                decision_closed_ms: label.decision_closed_ms,
                horizon_closed_ms: label.horizon_closed_ms,
                partition: label.partition,
                predictor,
                outcome: label.outcome,
            });
        }
        let train_rows = &rows[..self.split - horizon];
        let holdout_rows = &rows[self.split..bars.len() - horizon];
        let (train, train_moments) = association(train_rows, crossing, &mut cancelled)?;
        let (holdout, _) = association(holdout_rows, crossing, &mut cancelled)?;
        let (fit_status, fit) = fit(&train_moments)?;
        let holdout_score = score(holdout_rows, crossing, fit, &mut cancelled)?;
        let mut holdout_periods = Vec::with_capacity(self.holdout_windows.len());
        for (start_ms, end_ms) in self.holdout_windows {
            let start =
                ((start_ms - self.spec.train_end_closed_ms) / self.range.timeframe_ms) as usize;
            let end = ((end_ms - self.spec.train_end_closed_ms) / self.range.timeframe_ms) as usize
                - horizon;
            let period = &holdout_rows[start..end];
            let (association, _) = association(period, crossing, &mut cancelled)?;
            holdout_periods.push(NumericPeriod {
                start_ms,
                end_ms,
                purged_tail_decisions: horizon,
                association,
                score: score(period, crossing, fit, &mut cancelled)?,
            });
        }
        if cancelled() {
            return Err("CANCELLED".into());
        }
        Ok(NumericHypothesisResult {
            summary: NumericHypothesisSummary {
                predictor_unit,
                crossing_indicator: crossing,
                train,
                holdout,
                fit_status,
                fit,
                holdout_score,
                holdout_periods,
                independent_samples_assumed: false,
                statistical_significance_verified: false,
            },
            rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        hypothesis::{HYPOTHESIS_OUTCOME_VERSION, HypothesisOutcomeSpec},
        time_series::ClosedRange,
    };

    const TF: u64 = 60_000;

    fn fixture() -> (Vec<Option<f64>>, Vec<ClosedBar>) {
        let mut close = 100.0;
        let mut predictors = Vec::new();
        let mut bars = Vec::new();
        for index in 0..100 {
            let x = f64::from(index % 7) - 3.0;
            predictors.push(Some(x));
            bars.push(ClosedBar {
                timestamp_ms: i64::from(index) * TF as i64,
                close: Some(close),
                ..Default::default()
            });
            close *= 1.0 + 0.001 + 0.002 * x;
        }
        (predictors, bars)
    }

    fn checked() -> CheckedOutcomeStudy {
        CheckedOutcomeStudy::compile(
            HypothesisOutcomeSpec {
                version: HYPOTHESIS_OUTCOME_VERSION.into(),
                horizon_bars: 1,
                train_end_closed_ms: 50 * TF,
                outcome: FutureOutcome::TerminalReturn,
                holdout_periods: Some(2),
                minimum_effect_bps: None,
            },
            ClosedRange::strict(0, 100 * TF, TF).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn known_linear_relation_and_purged_train_only_fit() {
        let (predictors, mut bars) = fixture();
        let result = checked()
            .evaluate_numeric(Unit::Ratio, &predictors, &bars, || false)
            .unwrap();
        let fit = result.summary.fit.unwrap();
        assert!((fit.intercept - 0.001).abs() < 1e-12);
        assert!((fit.slope - 0.002).abs() < 1e-12);
        assert_eq!(result.summary.train.paired, 49);
        assert_eq!(result.summary.holdout.paired, 49);
        assert_eq!(result.rows[49].partition, DecisionPartition::Purged);
        assert_eq!(
            result.rows[99].partition,
            DecisionPartition::UnconfirmedTail
        );
        assert_eq!(result.summary.holdout_periods.len(), 2);
        assert_eq!(result.summary.holdout_periods[0].association.paired, 24);
        assert_eq!(result.summary.holdout_periods[1].association.paired, 24);
        assert!(result.summary.holdout_score.model_rmse.unwrap() < 1e-12);
        assert!(!result.summary.statistical_significance_verified);

        bars[50].close = Some(999.0);
        let changed = checked()
            .evaluate_numeric(Unit::Ratio, &predictors, &bars, || false)
            .unwrap();
        assert_eq!(changed.summary.fit, result.summary.fit);
        assert_eq!(changed.summary.train, result.summary.train);
        assert_ne!(changed.summary.holdout_score, result.summary.holdout_score);
    }

    #[test]
    fn missing_pairs_and_constant_predictor_are_not_zero_or_false() {
        let (_, mut bars) = fixture();
        let mut predictors = vec![Some(4.0); bars.len()];
        predictors[1] = None;
        bars[1].close = None;
        let result = checked()
            .evaluate_numeric(Unit::Price, &predictors, &bars, || false)
            .unwrap();
        assert_eq!(result.summary.train.missing_both, 1);
        assert_eq!(result.summary.train.missing_outcome, 1);
        assert_eq!(result.summary.train.paired, 47);
        assert_eq!(
            result.summary.fit_status,
            NumericFitStatus::ConstantPredictor
        );
        assert_eq!(result.summary.train.pearson, None);
        assert_eq!(result.summary.fit, None);
        assert_eq!(result.summary.holdout_score.model_rmse, None);
    }

    #[test]
    fn typed_rejections_and_cancel() {
        let (mut predictors, bars) = fixture();
        assert_eq!(
            checked()
                .evaluate_numeric(Unit::Boolean, &predictors, &bars, || false)
                .unwrap_err(),
            "hypothesis.numeric:CAUSAL_NUMERIC_UNIT_REQUIRED"
        );
        predictors[5] = Some(f64::NAN);
        assert_eq!(
            checked()
                .evaluate_numeric(Unit::Ratio, &predictors, &bars, || false)
                .unwrap_err(),
            "hypothesis.numeric:NONFINITE_PREDICTOR"
        );
        assert_eq!(
            checked()
                .evaluate_numeric(Unit::Ratio, &predictors, &bars, || true)
                .unwrap_err(),
            "CANCELLED"
        );
    }
}
