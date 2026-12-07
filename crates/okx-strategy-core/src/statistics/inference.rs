//! Multiplicity primitives for predeclared hypothesis families.
//! No marginal p-value is inferred from descriptive statistics here.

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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            holm_adjust(&[Some(0.125); 8]).unwrap(),
            vec![1.0; 8]
        );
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
                                    .map(|t| {
                                        t * values.iter().filter(|&&q| q >= t).count() as f64
                                    })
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
