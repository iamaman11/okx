//! Bounded sensitivity grid over the *existing* expanding walk-forward OLS.
//!
//! Each parameter configuration has its own chronological holdout windows.
//! Scores across different train fractions are not comparable as a common
//! experiment: no ranking, winner, average or inferred strategy is produced.

use crate::{
    joint_series::ClosedSeries,
    pair_walk_forward::{ExpandingWalkForwardReturnOls, paired_return_walk_forward_ols},
    time_series::ClosedRange,
};
use okx_research_protocol::analytics::PairResidualModel;

#[derive(Debug, Clone, PartialEq)]
pub struct SensitivityCase {
    pub train_fraction_bps: u16,
    pub folds: u8,
    pub evaluation: ExpandingWalkForwardReturnOls,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SensitivityGrid {
    /// Fraction-major, fold-minor deterministic configurations. Never sorted
    /// by a future holdout metric; each case retains its native-grid bounds.
    pub cases: Vec<SensitivityCase>,
}

/// Evaluate 1-8 explicit sensitivity combinations using the single native
/// Strategy Core walk-forward kernel, sequentially and within a fixed budget.
/// Impossible cases fail as one request; no partial selection is invented.
pub fn paired_return_sensitivity_ols(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    fraction_start_bps: u16,
    fraction_step_bps: u16,
    fraction_count: u8,
    folds_start: u8,
    folds_count: u8,
) -> Result<SensitivityGrid, &'static str> {
    let configs = PairResidualModel::SensitivityWalkForwardV1 {
        fraction_start_bps,
        fraction_step_bps,
        fraction_count,
        folds_start,
        folds_count,
    }
    .sensitivity_configs()?;
    // Guard the original native grid, not a post-hoc count of eligible pairs.
    // The finite worst-case work ceiling is shared with protocol preflight.
    let work = configs.iter().try_fold(0_u64, |acc, config| {
        let case_work = primary.expected_bars.checked_mul(u64::from(config.folds))?;
        acc.checked_add(case_work)
    });
    if work.is_none_or(|work| {
        work > PairResidualModel::MAX_TOTAL_FOLD_BAR_EVALUATIONS
    }) {
        return Err("PAIR_SENSITIVITY_RESOURCE_LIMIT");
    }
    let mut cases = Vec::with_capacity(configs.len());
    for config in configs {
        let evaluation = paired_return_walk_forward_ols(
            primary,
            primary_closes,
            secondary,
            config.train_fraction_bps,
            config.folds,
        )?;
        cases.push(SensitivityCase {
            train_fraction_bps: config.train_fraction_bps,
            folds: config.folds,
            evaluation,
        });
    }
    Ok(SensitivityGrid { cases })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TF: u64 = 60_000;

    fn synthetic_closes(n: usize) -> (Vec<f64>, Vec<Option<f64>>) {
        let mut primary = vec![100.0_f64];
        let mut secondary = vec![Some(200.0_f64)];
        for t in 1..n {
            let x = ((t * 37 % 43) as f64 - 21.0) * 0.0002;
            primary.push(primary[t - 1] * (1.0 + 0.0002 + 1.3 * x));
            secondary.push(Some(secondary[t - 1].unwrap() * (1.0 + x)));
        }
        (primary, secondary)
    }

    fn evaluate(
        primary: &[f64],
        secondary: &[Option<f64>],
        fractions: (u16, u16, u8),
        folds: (u8, u8),
    ) -> Result<SensitivityGrid, &'static str> {
        let range = ClosedRange::strict(0, primary.len() as u64 * TF, TF).unwrap();
        paired_return_sensitivity_ols(
            range,
            primary,
            ClosedSeries {
                range,
                values: secondary,
            },
            fractions.0,
            fractions.1,
            fractions.2,
            folds.0,
            folds.1,
        )
    }

    #[test]
    fn grid_is_fraction_major_and_reuses_independent_numeric_oracle() {
        let (primary, secondary) = synthetic_closes(300);
        let grid = evaluate(&primary, &secondary, (5_000, 2_000, 2), (2, 2)).unwrap();
        assert_eq!(grid.cases.len(), 4);
        let parameters = grid
            .cases
            .iter()
            .map(|case| (case.train_fraction_bps, case.folds))
            .collect::<Vec<_>>();
        assert_eq!(parameters, [(5_000, 2), (5_000, 3), (7_000, 2), (7_000, 3)]);
        for case in &grid.cases {
            assert_eq!(case.evaluation.folds.len(), case.folds as usize);
            assert_eq!(case.evaluation.available_folds, case.folds as usize);
            assert!(case.evaluation.min_oos_r_squared.unwrap() > 0.999_999);
            for fold in &case.evaluation.folds {
                assert_eq!(fold.sample.len(), 8);
                assert!(fold.holdout_start_index >= case.evaluation.initial_split_index);
                assert!(fold.holdout_end_index <= 300);
                // Independent synthetic oracle: every adjacent return was
                // constructed as y = 0.0002 + 1.3*x, regardless of the
                // fraction/fold partition selected by this matrix.
                let fit = fold.fitted.expect("oracle has sufficient pairs");
                assert!((fit.alpha - 0.0002).abs() < 1e-9);
                assert!((fit.beta - 1.3).abs() < 1e-9);
                assert!(fold.holdout_stats.rms_residual.unwrap() < 1e-9);
            }
        }
        // A different fraction means a different OOS window: there must be
        // no aggregate max/mean/best across these configurations.
        assert_ne!(
            grid.cases[0].evaluation.initial_split_index,
            grid.cases[2].evaluation.initial_split_index
        );
    }

    #[test]
    fn each_configuration_preserves_prefix_causality() {
        let (primary, secondary) = synthetic_closes(300);
        let baseline = evaluate(&primary, &secondary, (5_000, 2_000, 2), (2, 2)).unwrap();
        let mut future = primary.clone();
        future[290] *= 1.07;
        let changed = evaluate(&future, &secondary, (5_000, 2_000, 2), (2, 2)).unwrap();
        for (a, b) in baseline.cases.iter().zip(&changed.cases) {
            assert_eq!(a.train_fraction_bps, b.train_fraction_bps);
            assert_eq!(a.folds, b.folds);
            assert_eq!(a.evaluation.folds[0], b.evaluation.folds[0]);
            assert_eq!(a.evaluation.folds[0].fitted, b.evaluation.folds[0].fitted);
            assert_ne!(
                a.evaluation.folds.last().unwrap().holdout_stats,
                b.evaluation.folds.last().unwrap().holdout_stats
            );
        }
    }

    #[test]
    fn impossible_grid_and_resource_budget_are_rejected() {
        let (primary, secondary) = synthetic_closes(80);
        assert!(evaluate(&primary, &secondary, (7_000, 0, 1), (2, 2)).is_err());
        let (large_primary, large_secondary) = synthetic_closes(300_000);
        assert_eq!(
            evaluate(&large_primary, &large_secondary, (5_000, 1_000, 4), (3, 2)).unwrap_err(),
            "PAIR_SENSITIVITY_RESOURCE_LIMIT"
        );
    }

    #[test]
    fn invalid_and_duplicate_parameter_grids_fail_before_any_model() {
        let (primary, secondary) = synthetic_closes(300);
        assert!(evaluate(&primary, &secondary, (5_000, 0, 2), (2, 2)).is_err());
        assert!(evaluate(&primary, &secondary, (5_000, 1_000, 4), (2, 3)).is_err());
        assert!(evaluate(&primary, &secondary, (9_000, 100, 2), (2, 1)).is_err());
    }
}
