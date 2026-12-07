//! Common finite-sample descriptive statistics. No IID or significance
//! assumption is made by this numerical primitive.
use crate::{query_plan::compensated_add, stream::quantile_type7_sorted};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleDistribution {
    pub count: usize,
    pub positive: usize,
    pub negative: usize,
    pub unchanged: usize,
    pub mean: Option<f64>,
    pub min: Option<f64>,
    pub p05: Option<f64>,
    pub p25: Option<f64>,
    pub median: Option<f64>,
    pub p75: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

pub(crate) fn summarize(mut samples: Vec<f64>) -> SampleDistribution {
    debug_assert!(samples.iter().all(|value| value.is_finite()));
    samples.sort_by(f64::total_cmp);
    let count = samples.len();
    let positive = samples.iter().filter(|&&value| value > 0.0).count();
    let negative = samples.iter().filter(|&&value| value < 0.0).count();
    let mut sum = 0.0;
    let mut correction = 0.0;
    for value in &samples {
        compensated_add(&mut sum, &mut correction, value / count as f64);
    }
    let mean = sum + correction;
    SampleDistribution {
        count,
        positive,
        negative,
        unchanged: count - positive - negative,
        mean: (count > 0 && mean.is_finite()).then_some(mean),
        min: samples.first().copied(),
        p05: quantile_type7_sorted(&samples, 500),
        p25: quantile_type7_sorted(&samples, 2500),
        median: quantile_type7_sorted(&samples, 5000),
        p75: quantile_type7_sorted(&samples, 7500),
        p95: quantile_type7_sorted(&samples, 9500),
        max: samples.last().copied(),
    }
}

pub(crate) fn frequency(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator != 0).then(|| numerator as f64 / denominator as f64)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum HorizonContrast {
    Estimated {
        difference: f64,
        standard_error: f64,
    },
    InsufficientSample,
    InsufficientClockSpan,
    ZeroVariance {
        difference: f64,
    },
    NonFinite,
}

impl HorizonContrast {
    pub fn valid(self) -> bool {
        match self {
            Self::Estimated {
                difference,
                standard_error,
            } => difference.is_finite() && standard_error.is_finite() && standard_error > 0.0,
            Self::ZeroVariance { difference } => difference.is_finite(),
            Self::InsufficientSample | Self::InsufficientClockSpan | Self::NonFinite => true,
        }
    }
}

/// A fixed sensitivity roster, not a choice of whichever lag looks best.
/// Missing observations remain at their original decision-clock indices.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HacLagEstimate {
    pub lag_bars: usize,
    pub estimate: HorizonContrast,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HacContrastProfile {
    pub decisions: usize,
    pub event_observations: usize,
    pub non_event_observations: usize,
    pub omitted_observations: usize,
    pub lags: [HacLagEstimate; 3],
}

fn sensitivity_lags(horizon: usize) -> [usize; 3] {
    [horizon, horizon * 2, horizon * 4]
}

impl HacContrastProfile {
    /// Validate the shape, exact clock and eligible cohort counts before
    /// serving retained evidence. Export also recomputes every estimate.
    pub fn valid(
        &self,
        horizon: usize,
        decisions: usize,
        event_observations: usize,
        non_event_observations: usize,
    ) -> bool {
        (1..=1000).contains(&horizon)
            && self.valid_for_lags(
                sensitivity_lags(horizon),
                decisions,
                event_observations,
                non_event_observations,
            )
    }

    pub(crate) fn valid_for_lags(
        &self,
        lags: [usize; 3],
        decisions: usize,
        event_observations: usize,
        non_event_observations: usize,
    ) -> bool {
        if self.decisions != decisions
            || self.event_observations != event_observations
            || self.non_event_observations != non_event_observations
            || event_observations
                .checked_add(non_event_observations)
                .and_then(|n| n.checked_add(self.omitted_observations))
                != Some(decisions)
        {
            return false;
        }
        let mut difference = None;
        for (entry, expected_lag) in self.lags.iter().zip(lags) {
            if entry.lag_bars != expected_lag || !entry.estimate.valid() {
                return false;
            }
            if event_observations < 2 || non_event_observations < 2 {
                if entry.estimate != HorizonContrast::InsufficientSample {
                    return false;
                }
            } else if decisions <= expected_lag {
                if entry.estimate != HorizonContrast::InsufficientClockSpan {
                    return false;
                }
            } else {
                let current = match entry.estimate {
                    HorizonContrast::Estimated { difference, .. }
                    | HorizonContrast::ZeroVariance { difference } => difference,
                    HorizonContrast::NonFinite => continue,
                    _ => return false,
                };
                if difference.is_some_and(|previous| previous != current) {
                    return false;
                }
                difference = Some(current);
            }
        }
        true
    }
}

/// Conditional observed-case mean difference and Bartlett HAC sensitivity.
/// Construct normalized influence scores once; only the window-square
/// accumulation is repeated. No IID, p-value, significance, or confidence
/// claim. The three lags are fixed before observing the sample.
pub(crate) fn horizon_contrast_profile(
    rows: &[Option<(bool, f64)>],
    horizon: usize,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<HacContrastProfile, String> {
    contrast_profile(rows, sensitivity_lags(horizon), cancelled)
}

pub(crate) fn contrast_profile(
    rows: &[Option<(bool, f64)>],
    lags: [usize; 3],
    cancelled: &mut impl FnMut() -> bool,
) -> Result<HacContrastProfile, String> {
    let mut counts = [0_usize; 2];
    let mut scale = 0.0_f64;
    let mut nonfinite = false;
    for &(event, value) in rows.iter().flatten() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        counts[usize::from(event)] += 1;
        nonfinite |= !value.is_finite();
        scale = scale.max(value.abs());
    }
    let mut profile = HacContrastProfile {
        decisions: rows.len(),
        event_observations: counts[1],
        non_event_observations: counts[0],
        omitted_observations: rows.len() - counts[0] - counts[1],
        lags: lags.map(|lag_bars| HacLagEstimate {
            lag_bars,
            estimate: if counts.iter().any(|&count| count < 2) {
                HorizonContrast::InsufficientSample
            } else if rows.len() <= lag_bars {
                HorizonContrast::InsufficientClockSpan
            } else {
                HorizonContrast::NonFinite
            },
        }),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    if nonfinite
        || profile
            .lags
            .iter()
            .all(|entry| entry.estimate != HorizonContrast::NonFinite)
    {
        return Ok(profile);
    }
    let scale = if scale == 0.0 { 1.0 } else { scale };
    let mut means = [0.0; 2];
    let mut corrections = [0.0; 2];
    for &(event, value) in rows.iter().flatten() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let group = usize::from(event);
        compensated_add(
            &mut means[group],
            &mut corrections[group],
            (value / scale) / counts[group] as f64,
        );
    }
    for group in 0..2 {
        means[group] += corrections[group];
    }
    let mut scores = Vec::with_capacity(rows.len());
    for row in rows {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        scores.push(row.map_or(0.0, |(event, value)| {
            let group = usize::from(event);
            let sign = if event { 1.0 } else { -1.0 };
            sign * (value / scale - means[group]) / counts[group] as f64
        }));
    }
    let difference = (means[1] - means[0]) * scale;
    if !difference.is_finite() {
        return Ok(profile);
    }
    for entry in &mut profile.lags {
        if entry.estimate != HorizonContrast::NonFinite {
            continue;
        }
        let lag = entry.lag_bars;
        let width = lag + 1;
        let mut window = 0.0;
        let mut window_correction = 0.0;
        let mut variance = 0.0;
        let mut correction = 0.0;
        for index in 0..scores.len() + lag {
            if cancelled() {
                return Err("CANCELLED".into());
            }
            if let Some(score) = scores.get(index) {
                compensated_add(&mut window, &mut window_correction, *score);
            }
            if index >= width {
                compensated_add(&mut window, &mut window_correction, -scores[index - width]);
            }
            let corrected_window = window + window_correction;
            compensated_add(
                &mut variance,
                &mut correction,
                corrected_window * corrected_window / width as f64,
            );
        }
        let standard_error = (variance + correction).sqrt() * scale;
        let estimate = if standard_error == 0.0 {
            HorizonContrast::ZeroVariance { difference }
        } else {
            HorizonContrast::Estimated {
                difference,
                standard_error,
            }
        };
        if estimate.valid() {
            entry.estimate = estimate;
        }
    }
    Ok(profile)
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

    #[test]
    fn all_three_lags_match_direct_bartlett_covariance_and_keep_gaps() {
        let rows = [
            Some((true, 1.0)),
            Some((false, 2.0)),
            None,
            Some((true, 3.0)),
            Some((false, 6.0)),
            None,
        ];
        let profile = horizon_contrast_profile(&rows, 1, &mut || false).unwrap();
        assert!(profile.valid(1, 6, 2, 2));
        let scores = [-0.5_f64, 1.0, 0.0, 0.5, -1.0, 0.0];
        for entry in profile.lags {
            let lag = entry.lag_bars;
            let mut variance = scores.iter().map(|score| score * score).sum::<f64>();
            for distance in 1..=lag {
                let covariance = scores
                    .iter()
                    .zip(scores.iter().skip(distance))
                    .map(|(a, b)| a * b)
                    .sum::<f64>();
                variance += 2.0 * (1.0 - distance as f64 / (lag + 1) as f64) * covariance;
            }
            let HorizonContrast::Estimated {
                difference,
                standard_error,
            } = entry.estimate
            else {
                panic!("expected estimate");
            };
            assert!((difference + 2.0).abs() < 1e-12);
            assert!((standard_error - variance.sqrt()).abs() < 1e-12);
        }
        let mut forged = profile;
        forged.lags[1].lag_bars = 1;
        assert!(!forged.valid(1, 6, 2, 2));
        assert!(!profile.valid(1, 6, 3, 2));
        let constant = [
            Some((true, 2.0)),
            Some((false, 1.0)),
            Some((true, 2.0)),
            Some((false, 1.0)),
        ];
        let degenerate = horizon_contrast_profile(&constant, 1, &mut || false).unwrap();
        assert_eq!(
            degenerate.lags[0].estimate,
            HorizonContrast::ZeroVariance { difference: 1.0 }
        );
        assert_eq!(
            degenerate.lags[2].estimate,
            HorizonContrast::InsufficientClockSpan
        );
        assert!(degenerate.valid(1, 4, 2, 2));
        let unknown = [None; 6];
        let missing = horizon_contrast_profile(&unknown, 1, &mut || false).unwrap();
        assert!(missing.valid(1, 6, 0, 0));
        assert_eq!(missing.omitted_observations, 6);
        assert!(
            missing
                .lags
                .iter()
                .all(|entry| { entry.estimate == HorizonContrast::InsufficientSample })
        );
        let mut nonfinite = constant;
        nonfinite[0] = Some((true, f64::INFINITY));
        let invalid = horizon_contrast_profile(&nonfinite, 1, &mut || false).unwrap();
        assert_eq!(invalid.lags[0].estimate, HorizonContrast::NonFinite);
        assert!(invalid.valid(1, 4, 2, 2));
    }

    #[test]
    fn bartlett_contrast_matches_explicit_lag_one_oracle() {
        let rows = [
            Some((true, 1.0)),
            Some((false, 2.0)),
            Some((true, 3.0)),
            Some((false, 6.0)),
        ];
        let HorizonContrast::Estimated {
            difference,
            standard_error,
        } = horizon_contrast_profile(&rows, 1, &mut || false)
            .unwrap()
            .lags[0]
            .estimate
        else {
            panic!("expected estimate");
        };
        // Influence scores [-0.5, 1, 0.5, -1]. Bartlett lag-one
        // variance = sum(score^2) + sum(adjacent products) = 2.
        assert!((difference + 2.0).abs() < 1e-12);
        assert!((standard_error - 2.0_f64.sqrt()).abs() < 1e-12);
        let with_gap = [rows[0], rows[1], None, rows[2], rows[3]];
        let HorizonContrast::Estimated { standard_error, .. } =
            horizon_contrast_profile(&with_gap, 1, &mut || false)
                .unwrap()
                .lags[0]
                .estimate
        else {
            panic!("expected estimate");
        };
        assert!((standard_error - 1.5_f64.sqrt()).abs() < 1e-12);
        assert_eq!(
            horizon_contrast_profile(&rows[..3], 1, &mut || false)
                .unwrap()
                .lags[0]
                .estimate,
            HorizonContrast::InsufficientSample
        );
        assert_eq!(
            horizon_contrast_profile(&rows, 4, &mut || false)
                .unwrap()
                .lags[0]
                .estimate,
            HorizonContrast::InsufficientClockSpan
        );
        assert_eq!(
            horizon_contrast_profile(&rows, 1, &mut || true).unwrap_err(),
            "CANCELLED"
        );
    }
}
