//! Conditional asymptotic inference and multiplicity for frozen families.
//! Market-data assumptions are not established by these numerical tests.

use super::sample::{HacContrastProfile, HorizonContrast, contrast_profile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case", deny_unknown_fields)]
pub enum HolmAdjustmentError {
    EmptyFamily,
    MissingMarginal { index: usize },
    InvalidMarginal { index: usize },
}

/// Holm step-down adjusted p-values for a complete ordered family.
///
/// Each input must already be a valid marginal p-value under its null.
/// No assumption about dependence *between* those p-values is needed.
/// Reject missing or invalid values instead of adjusting only the
/// successful subset. Output is in the caller's original roster order.
/// An adjusted p-value is not a probability that the null is true.
pub fn holm_adjust(marginals: &[Option<f64>]) -> Result<Vec<f64>, HolmAdjustmentError> {
    if marginals.is_empty() {
        return Err(HolmAdjustmentError::EmptyFamily);
    }
    let mut ranked = Vec::with_capacity(marginals.len());
    for (index, marginal) in marginals.iter().enumerate() {
        let p = marginal.ok_or(HolmAdjustmentError::MissingMarginal { index })?;
        if !p.is_finite() || !(0.0..=1.0).contains(&p) {
            return Err(HolmAdjustmentError::InvalidMarginal { index });
        }
        // Normalize negative zero for deterministic serialization.
        ranked.push((index, p.max(0.0)));
    }
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    let mut adjusted = vec![0.0; ranked.len()];
    let mut running_max = 0.0_f64;
    for (rank, &(index, p)) in ranked.iter().enumerate() {
        let candidate = (p * (ranked.len() - rank) as f64).min(1.0);
        running_max = running_max.max(candidate);
        adjusted[index] = running_max;
    }
    Ok(adjusted)
}

/// A fixed rule based only on the grid length and outcome horizon.
pub const MARGINAL_INFERENCE_METHOD: &str = "holdout_adaptive_bartlett_hac_normal/v1";
pub const FAMILY_INFERENCE_METHOD: &str = "holdout_adaptive_bartlett_hac_normal_holm/v1";
pub(crate) const MARGINAL_INFERENCE_WORK_PER_BAR: u64 = 20;
const MIN_COHORT: usize = 30;
const MIN_CLOCK_TO_WINDOW: usize = 10;
const NORMAL_95: f64 = 1.959_963_984_540_054;

fn adaptive_lags(decisions: usize, horizon: usize) -> [usize; 3] {
    // All supported Research grids are bounded by 10,000 bars.
    let mut cube_root = 1_usize;
    while cube_root.pow(3) < decisions.min(10_000) {
        cube_root += 1;
    }
    let base = horizon.max(cube_root);
    [base, 2 * base, 4 * base]
}

/// Two-sided normal tail, Abramowitz & Stegun 26.2.17. Add the
/// published absolute two-sided approximation error (1.5e-7), so
/// numerical approximation alone does not make the p-value smaller.
/// This is not a finite-sample statistical error bound.
fn normal_p(z: f64) -> f64 {
    let z = z.abs();
    let t = 1.0 / (1.0 + 0.231_641_9 * z);
    let polynomial =
        ((((1.330_274_429 * t - 1.821_255_978) * t + 1.781_477_937) * t - 0.356_563_782) * t)
            + 0.319_381_530;
    let tail = (-0.5 * z * z).exp() * 0.398_942_280_401_432_7 * t * polynomial;
    (2.0 * tail + 1.5e-7).min(1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum MarginalEstimate {
    InsufficientCohorts,
    InsufficientClockSpan,
    ZeroVariance,
    NonFinite,
    /// Two-sided H0: observed-case event/non-event contrast equals zero.
    /// Coverage and p-values are asymptotic under suitable stability,
    /// weak dependence and nondegenerate cohort assumptions.
    ConditionalAsymptotic {
        difference: f64,
        standard_error: f64,
        p_value: f64,
        marginal_confidence_interval_95: [f64; 2],
    },
}

/// Descriptive relationship of the nominal marginal interval to a frozen
/// practical-effect band. Not an equivalence or noninferiority test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PracticalEffect {
    Unavailable,
    EntirelyAbovePositiveThreshold,
    EntirelyBelowNegativeThreshold,
    EntirelyInsideBand,
    OverlapsBoundary,
}

impl MarginalEstimate {
    pub fn practical_effect(self, minimum_effect_bps: u32) -> PracticalEffect {
        let Self::ConditionalAsymptotic {
            marginal_confidence_interval_95: [low, high],
            ..
        } = self
        else {
            return PracticalEffect::Unavailable;
        };
        if minimum_effect_bps == 0 || !low.is_finite() || !high.is_finite() || low > high {
            return PracticalEffect::Unavailable;
        }
        let threshold = f64::from(minimum_effect_bps) / 10_000.0;
        if low > threshold {
            PracticalEffect::EntirelyAbovePositiveThreshold
        } else if high < -threshold {
            PracticalEffect::EntirelyBelowNegativeThreshold
        } else if low > -threshold && high < threshold {
            PracticalEffect::EntirelyInsideBand
        } else {
            PracticalEffect::OverlapsBoundary
        }
    }

    fn p_value(self) -> Option<f64> {
        match self {
            Self::ConditionalAsymptotic { p_value, .. } => Some(p_value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarginalInference {
    pub profile: HacContrastProfile,
    pub estimate: MarginalEstimate,
}

fn estimate(profile: &HacContrastProfile) -> MarginalEstimate {
    if profile.event_observations < MIN_COHORT || profile.non_event_observations < MIN_COHORT {
        return MarginalEstimate::InsufficientCohorts;
    }
    if profile.decisions < MIN_CLOCK_TO_WINDOW * (profile.lags[2].lag_bars + 1) {
        return MarginalEstimate::InsufficientClockSpan;
    }
    let mut standard_error = 0.0_f64;
    let mut difference = None;
    for lag in profile.lags {
        match lag.estimate {
            HorizonContrast::Estimated {
                difference: current,
                standard_error: se,
            } => {
                if difference.is_some_and(|previous| previous != current) {
                    return MarginalEstimate::NonFinite;
                }
                difference = Some(current);
                // Never choose the most significant lag. Use the largest
                // standard error among the three predeclared bandwidths.
                standard_error = standard_error.max(se);
            }
            HorizonContrast::ZeroVariance { .. } => return MarginalEstimate::ZeroVariance,
            _ => return MarginalEstimate::NonFinite,
        }
    }
    let Some(difference) = difference else {
        return MarginalEstimate::NonFinite;
    };
    let width = NORMAL_95 * standard_error;
    let interval = [difference - width, difference + width];
    if !difference.is_finite()
        || !standard_error.is_finite()
        || standard_error <= 0.0
        || !interval.iter().all(|value| value.is_finite())
    {
        return MarginalEstimate::NonFinite;
    }
    MarginalEstimate::ConditionalAsymptotic {
        difference,
        standard_error,
        p_value: normal_p(difference / standard_error),
        marginal_confidence_interval_95: interval,
    }
}

impl MarginalInference {
    pub fn valid(
        &self,
        horizon: usize,
        decisions: usize,
        events: usize,
        non_events: usize,
    ) -> bool {
        (1..=1000).contains(&horizon)
            && decisions <= 10_000
            && self.profile.valid_for_lags(
                adaptive_lags(decisions, horizon),
                decisions,
                events,
                non_events,
            )
            && self.estimate == estimate(&self.profile)
    }
}

pub(crate) fn adaptive_marginal(
    rows: &[Option<(bool, f64)>],
    horizon: usize,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<MarginalInference, String> {
    if !(1..=1000).contains(&horizon) || rows.len() > 10_000 {
        return Err("HYPOTHESIS_INFERENCE_GRID_INVALID".into());
    }
    let profile = contrast_profile(rows, adaptive_lags(rows.len(), horizon), cancelled)?;
    Ok(MarginalInference {
        estimate: estimate(&profile),
        profile,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum FamilyAdjustment {
    Holm { adjusted_p_values: Vec<f64> },
    Unavailable { first_missing_index: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FamilyInference {
    /// Exactly the frozen member order, never a successful subset.
    pub marginals: Vec<MarginalInference>,
    pub adjustment: FamilyAdjustment,
}

impl FamilyInference {
    pub fn from_marginals(marginals: Vec<MarginalInference>) -> Result<Self, String> {
        let p_values = marginals
            .iter()
            .map(|member| member.estimate.p_value())
            .collect::<Vec<_>>();
        let adjustment = match holm_adjust(&p_values) {
            Ok(adjusted_p_values) => FamilyAdjustment::Holm { adjusted_p_values },
            Err(HolmAdjustmentError::MissingMarginal { index }) => FamilyAdjustment::Unavailable {
                first_missing_index: index,
            },
            Err(_) => return Err("HYPOTHESIS_FAMILY_MARGINAL_INVALID".into()),
        };
        Ok(Self {
            marginals,
            adjustment,
        })
    }

    pub fn performed(&self) -> bool {
        matches!(self.adjustment, FamilyAdjustment::Holm { .. })
    }

    pub fn valid(&self, horizon: usize) -> bool {
        self.valid_for_horizons(&vec![horizon; self.marginals.len()])
    }

    pub fn valid_for_horizons(&self, horizons: &[usize]) -> bool {
        horizons.len() == self.marginals.len()
            && self
                .marginals
                .iter()
                .zip(horizons)
                .all(|(member, &horizon)| {
                    member.valid(
                        horizon,
                        member.profile.decisions,
                        member.profile.event_observations,
                        member.profile.non_event_observations,
                    )
                })
            && Self::from_marginals(self.marginals.clone()).is_ok_and(|computed| computed == *self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn practical_band_is_descriptive_and_strict_at_boundaries() {
        let classify = |low, high| {
            MarginalEstimate::ConditionalAsymptotic {
                difference: 0.0,
                standard_error: 1.0,
                p_value: 1.0,
                marginal_confidence_interval_95: [low, high],
            }
            .practical_effect(100)
        };
        assert_eq!(
            classify(0.011, 0.02),
            PracticalEffect::EntirelyAbovePositiveThreshold
        );
        assert_eq!(
            classify(-0.02, -0.011),
            PracticalEffect::EntirelyBelowNegativeThreshold
        );
        assert_eq!(classify(-0.009, 0.009), PracticalEffect::EntirelyInsideBand);
        for (low, high) in [(-0.02, 0.02), (0.01, 0.02), (-0.01, 0.0)] {
            assert_eq!(classify(low, high), PracticalEffect::OverlapsBoundary);
        }
        assert_eq!(
            MarginalEstimate::InsufficientCohorts.practical_effect(100),
            PracticalEffect::Unavailable
        );
    }

    #[test]
    fn normal_tail_matches_reference_quantiles_without_understatement() {
        for (z, expected) in [
            (0.0, 1.0),
            (1.0, 0.317_310_507_862_914),
            (NORMAL_95, 0.05),
            (3.0, 0.002_699_796_063_260),
            (5.0, 5.733_031_437_584e-7),
        ] {
            let actual = normal_p(z);
            assert!(actual + 1e-14 >= expected);
            assert!(actual - expected <= 3.1e-7);
            assert_eq!(actual, normal_p(-z));
        }
        assert!(normal_p(f64::INFINITY) > 0.0);
    }

    #[test]
    fn adaptive_inference_refuses_short_clock_and_missing_cohorts() {
        let balanced = (0..100)
            .map(|i| Some((i % 2 == 0, f64::from(i))))
            .collect::<Vec<_>>();
        let short = adaptive_marginal(&balanced, 1, &mut || false).unwrap();
        assert_eq!(short.estimate, MarginalEstimate::InsufficientClockSpan);
        assert!(short.valid(1, 100, 50, 50));
        let missing = adaptive_marginal(&[None; 100], 1, &mut || false).unwrap();
        assert_eq!(missing.estimate, MarginalEstimate::InsufficientCohorts);
        let family = FamilyInference::from_marginals(vec![short, missing]).unwrap();
        assert_eq!(
            family.adjustment,
            FamilyAdjustment::Unavailable {
                first_missing_index: 0
            }
        );
        assert!(family.valid(1));
        assert_eq!(
            adaptive_marginal(&balanced, 1, &mut || true).unwrap_err(),
            "CANCELLED"
        );
    }

    fn uniform(state: &mut u64) -> f64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state >> 11) as f64 / 9_007_199_254_740_992.0
    }

    #[test]
    fn synthetic_null_calibration_with_overlapping_serial_outcomes() {
        const N: usize = 2048;
        const TRIALS: usize = 512;
        for (rho, flip) in [(0.0, 0.5), (0.7, 0.15)] {
            let mut outcome_rng = 0x85e2_8a44_b1c9_1203_u64;
            let mut condition_rng = 0xa945_106c_9071_723b_u64;
            let mut rejected = 0;
            for _ in 0..TRIALS {
                let mut values = Vec::with_capacity(N + 3);
                let mut level = 0.0;
                for _ in 0..N + 3 {
                    level = rho * level + uniform(&mut outcome_rng) - 0.5;
                    values.push(level);
                }
                let mut event = false;
                let rows = values
                    .windows(4)
                    .map(|window| {
                        if uniform(&mut condition_rng) < flip {
                            event = !event;
                        }
                        Some((event, window.iter().sum::<f64>() / 4.0))
                    })
                    .collect::<Vec<_>>();
                let result = adaptive_marginal(&rows, 4, &mut || false).unwrap();
                let p = result
                    .estimate
                    .p_value()
                    .expect("eligible synthetic sample");
                rejected += usize::from(p < 0.05);
            }
            // Deterministic regression of nominal 5% size under these two
            // null models, with finite Monte Carlo tolerance. Not a proof
            // of calibration for every market or dependence process.
            assert!(rejected <= 40, "rho={rho}, rejected={rejected}/{TRIALS}");
        }
    }

    #[test]
    fn adaptive_family_estimates_effect_and_refuses_partial_adjustment() {
        let rows = (0..2048)
            .map(|i| {
                let event = i % 2 == 0;
                let noise = f64::from((i * 17) % 103) / 103.0;
                Some((event, noise + if event { 1.0 } else { 0.0 }))
            })
            .collect::<Vec<_>>();
        let a = adaptive_marginal(&rows, 2, &mut || false).unwrap();
        let MarginalEstimate::ConditionalAsymptotic {
            difference,
            p_value,
            marginal_confidence_interval_95: interval,
            ..
        } = a.estimate
        else {
            panic!("expected estimate");
        };
        assert!((difference - 1.0).abs() < 0.01);
        assert!(p_value < 0.001);
        assert!(interval[0] > 0.0 && interval[0] < difference && interval[1] > difference);
        assert!(a.valid(2, 2048, 1024, 1024));
        let family = FamilyInference::from_marginals(vec![a, a]).unwrap();
        assert!(family.performed() && family.valid(2));
        let FamilyAdjustment::Holm { adjusted_p_values } = family.adjustment else {
            panic!("expected Holm");
        };
        assert_eq!(adjusted_p_values, vec![2.0 * p_value; 2]);
        let missing = adaptive_marginal(&[None; 100], 2, &mut || false).unwrap();
        let incomplete = FamilyInference::from_marginals(vec![a, missing]).unwrap();
        assert!(!incomplete.performed());
        assert_eq!(
            incomplete.adjustment,
            FamilyAdjustment::Unavailable {
                first_missing_index: 1
            }
        );
    }

    #[test]
    fn holm_matches_hand_calculated_step_down_and_original_order() {
        let actual = holm_adjust(&[Some(0.04), Some(0.01), Some(0.03), Some(0.002)]).unwrap();
        let expected = [0.06, 0.03, 0.06, 0.008];
        for (a, e) in actual.into_iter().zip(expected) {
            assert!((a - e).abs() < 1e-14);
        }
    }

    #[test]
    fn holm_ties_boundaries_saturation_and_full_family_size() {
        assert_eq!(
            holm_adjust(&[Some(0.0), Some(0.0), Some(1.0), Some(1.0)]).unwrap(),
            vec![0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            holm_adjust(&[Some(0.6), Some(0.7)]).unwrap(),
            vec![1.0, 1.0]
        );
        assert_eq!(holm_adjust(&[Some(0.125); 8]).unwrap(), vec![1.0; 8]);
        assert_eq!(holm_adjust(&[Some(0.125)]).unwrap(), vec![0.125]);
        assert_eq!(
            holm_adjust(&[Some(-0.0)]).unwrap()[0].to_bits(),
            0.0_f64.to_bits()
        );
    }

    #[test]
    fn holm_rejects_missing_or_invalid_members_without_subset_result() {
        assert_eq!(holm_adjust(&[]), Err(HolmAdjustmentError::EmptyFamily));
        assert_eq!(
            holm_adjust(&[Some(0.001), None, Some(0.002)]),
            Err(HolmAdjustmentError::MissingMarginal { index: 1 })
        );
        for p in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, 1.01] {
            assert_eq!(
                holm_adjust(&[Some(0.001), Some(p)]),
                Err(HolmAdjustmentError::InvalidMarginal { index: 1 })
            );
        }
    }

    #[test]
    fn holm_matches_closed_form_oracle_for_every_order() {
        let values = [0.001_f64, 0.02, 0.02, 0.4, 0.9];
        // Enumerate all 120 permutations, including equal-valued ties.
        for a in 0..5 {
            for b in 0..5 {
                for c in 0..5 {
                    for d in 0..5 {
                        for e in 0..5 {
                            let order = [a, b, c, d, e];
                            let mut unique = order;
                            unique.sort_unstable();
                            if unique != [0, 1, 2, 3, 4] {
                                continue;
                            }
                            let input = order.map(|index| Some(values[index]));
                            let adjusted = holm_adjust(&input).unwrap();
                            // max over thresholds t <= p_i of
                            // t * count(p_j >= t), clipped to one.
                            for (i, &index) in order.iter().enumerate() {
                                let p = values[index];
                                let oracle = values
                                    .iter()
                                    .copied()
                                    .filter(|&t| t <= p)
                                    .map(|t| t * values.iter().filter(|&&q| q >= t).count() as f64)
                                    .fold(0.0_f64, f64::max)
                                    .min(1.0);
                                assert!((adjusted[i] - oracle).abs() < 1e-14);
                            }
                        }
                    }
                }
            }
        }
    }
}
