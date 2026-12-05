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
    NonFinite,
}

impl HorizonContrast {
    pub fn valid(self) -> bool {
        match self {
            Self::Estimated {
                difference,
                standard_error,
            } => difference.is_finite() && standard_error.is_finite() && standard_error >= 0.0,
            Self::InsufficientSample | Self::NonFinite => true,
        }
    }
}

/// Conditional mean difference, with a Bartlett HAC standard error at a
/// fixed decision-clock lag. Missing rows retain their clock position and
/// contribute zero influence. The estimand is the observed-case contrast.
/// No IID, confidence interval, significance or missing-at-random claim.
/// Bartlett covariance is computed as overlapping window squares, O(n + lag).
pub(crate) fn horizon_contrast(
    rows: &[Option<(bool, f64)>],
    lag: usize,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<HorizonContrast, String> {
    let mut counts = [0_usize; 2];
    let mut scale = 0.0_f64;
    for &(event, value) in rows.iter().flatten() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        if !value.is_finite() {
            return Ok(HorizonContrast::NonFinite);
        }
        counts[usize::from(event)] += 1;
        scale = scale.max(value.abs());
    }
    if counts.iter().any(|&count| count < 2) || rows.len() <= lag {
        return Ok(HorizonContrast::InsufficientSample);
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
    let width = lag + 1;
    let mut window = 0.0;
    let mut variance = 0.0;
    let mut correction = 0.0;
    for index in 0..scores.len() + lag {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        if let Some(score) = scores.get(index) {
            window += score;
        }
        if index >= width {
            window -= scores[index - width];
        }
        compensated_add(
            &mut variance,
            &mut correction,
            window * window / width as f64,
        );
    }
    let difference = (means[1] - means[0]) * scale;
    let standard_error = (variance + correction).sqrt() * scale;
    let estimate = HorizonContrast::Estimated {
        difference,
        standard_error,
    };
    Ok(if estimate.valid() {
        estimate
    } else {
        HorizonContrast::NonFinite
    })
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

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
        } = horizon_contrast(&rows, 1, &mut || false).unwrap()
        else {
            panic!("expected estimate");
        };
        // Influence scores [-0.5, 1, 0.5, -1]. Bartlett lag-one
        // variance = sum(score^2) + sum(adjacent products) = 2.
        assert!((difference + 2.0).abs() < 1e-12);
        assert!((standard_error - 2.0_f64.sqrt()).abs() < 1e-12);
        let with_gap = [rows[0], rows[1], None, rows[2], rows[3]];
        let HorizonContrast::Estimated { standard_error, .. } =
            horizon_contrast(&with_gap, 1, &mut || false).unwrap()
        else {
            panic!("expected estimate");
        };
        assert!((standard_error - 1.5_f64.sqrt()).abs() < 1e-12);
        assert_eq!(
            horizon_contrast(&rows[..3], 1, &mut || false).unwrap(),
            HorizonContrast::InsufficientSample
        );
        assert_eq!(
            horizon_contrast(&rows, 4, &mut || false).unwrap(),
            HorizonContrast::InsufficientSample
        );
        assert_eq!(
            horizon_contrast(&rows, 1, &mut || true).unwrap_err(),
            "CANCELLED"
        );
    }
}
