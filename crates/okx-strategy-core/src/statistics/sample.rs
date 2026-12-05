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
