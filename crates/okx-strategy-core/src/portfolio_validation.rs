//! Pure, bounded chronological portfolio validation policy.
//!
//! This module defines only fold boundaries and exact train-only ranking.
//! The Research service owns source checks, execution, money and evidence.
//! No OOS return enters a candidate ranking.

use std::cmp::Ordering;

pub const PORTFOLIO_VALIDATION_VERSION: &str = "okx.portfolio-validation/1";
pub const MIN_PORTFOLIO_TRAIN_BARS: usize = 60;
pub const MIN_PORTFOLIO_OOS_BARS_PER_FOLD: usize = 30;
pub const MIN_PORTFOLIO_FOLDS: u8 = 2;
pub const MAX_PORTFOLIO_FOLDS: u8 = 4;
pub const MAX_PORTFOLIO_CANDIDATES: usize = 8;

/// Expanding train `[0, train_end_index)` and disjoint next OOS interval.
/// Every subsequent train may include earlier *completed* OOS history, but
/// never its own or a later fold's OOS observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortfolioValidationFold {
    pub fold_index: u8,
    pub train_end_index: usize,
    pub oos_start_index: usize,
    pub oos_end_index: usize,
}

/// Deterministic native-grid boundaries, established before reading returns.
/// The first split uses floor division; all remaining bars are allocated to
/// chronological OOS folds with no overlap, gaps or recomputed boundaries.
pub fn expanding_portfolio_folds(
    total_bars: usize,
    train_fraction_bps: u16,
    folds: u8,
) -> Result<Vec<PortfolioValidationFold>, &'static str> {
    if !(5_000..=9_000).contains(&train_fraction_bps) {
        return Err("PORTFOLIO_VALIDATION_INVALID_FRACTION");
    }
    if !(MIN_PORTFOLIO_FOLDS..=MAX_PORTFOLIO_FOLDS).contains(&folds) {
        return Err("PORTFOLIO_VALIDATION_INVALID_FOLDS");
    }
    let initial_train = total_bars
        .checked_mul(usize::from(train_fraction_bps))
        .map(|count| count / 10_000)
        .ok_or("PORTFOLIO_VALIDATION_GRID_OVERFLOW")?;
    let remaining = total_bars
        .checked_sub(initial_train)
        .ok_or("PORTFOLIO_VALIDATION_GRID_OVERFLOW")?;
    if initial_train < MIN_PORTFOLIO_TRAIN_BARS
        || remaining < usize::from(folds) * MIN_PORTFOLIO_OOS_BARS_PER_FOLD
    {
        return Err("PORTFOLIO_VALIDATION_INSUFFICIENT_GRID");
    }
    let boundary = |ordinal: usize| -> Result<usize, &'static str> {
        let offset = remaining
            .checked_mul(ordinal)
            .map(|count| count / usize::from(folds))
            .ok_or("PORTFOLIO_VALIDATION_GRID_OVERFLOW")?;
        initial_train
            .checked_add(offset)
            .ok_or("PORTFOLIO_VALIDATION_GRID_OVERFLOW")
    };
    let mut result = Vec::with_capacity(usize::from(folds));
    for index in 0..folds {
        let start = boundary(usize::from(index))?;
        let end = boundary(usize::from(index) + 1)?;
        if end <= start || end - start < MIN_PORTFOLIO_OOS_BARS_PER_FOLD {
            return Err("PORTFOLIO_VALIDATION_INSUFFICIENT_GRID");
        }
        result.push(PortfolioValidationFold {
            fold_index: index,
            train_end_index: start,
            oos_start_index: start,
            oos_end_index: end,
        });
    }
    if result.last().is_none_or(|fold| fold.oos_end_index != total_bars) {
        return Err("PORTFOLIO_VALIDATION_GRID_OVERFLOW");
    }
    Ok(result)
}

/// Only **train** output belongs in this score; the interface has no field
/// for an OOS metric. Decimal PnL comes from the existing checked money ledger
/// as a canonical exact string, so close rankings cannot be rounded by f64.
#[derive(Debug, Clone, Copy)]
pub struct PortfolioCandidateScore<'a> {
    pub id: &'a str,
    pub train_pnl_exact: &'a str,
    pub train_max_drawdown_fraction: f64,
}

#[derive(Clone, Copy)]
struct DecimalParts<'a> {
    negative: bool,
    integer: &'a str,
    fraction: &'a str,
}

fn decimal_parts(value: &str) -> Result<DecimalParts<'_>, &'static str> {
    if value.is_empty() || value.len() > 128 {
        return Err("PORTFOLIO_VALIDATION_PNL_INVALID");
    }
    let (negative, unsigned) = if let Some(rest) = value.strip_prefix('-') {
        (true, rest)
    } else {
        (false, value)
    };
    let (raw_integer, raw_fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if raw_integer.is_empty()
        || !raw_integer.bytes().all(|byte| byte.is_ascii_digit())
        || !raw_fraction.bytes().all(|byte| byte.is_ascii_digit())
        || (unsigned.contains('.') && raw_fraction.is_empty())
    {
        return Err("PORTFOLIO_VALIDATION_PNL_INVALID");
    }
    let integer = raw_integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = raw_fraction.trim_end_matches('0');
    Ok(DecimalParts {
        negative: negative && !(integer == "0" && fraction.is_empty()),
        integer,
        fraction,
    })
}

/// Exact comparison of normalized or unnormalized finite decimal *strings*.
/// No money operation is performed in Strategy Core and no precision is lost.
pub fn compare_exact_portfolio_pnl(
    left: &str,
    right: &str,
) -> Result<Ordering, &'static str> {
    let a = decimal_parts(left)?;
    let b = decimal_parts(right)?;
    if a.negative != b.negative {
        return Ok(if a.negative {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let mut order = a
        .integer
        .len()
        .cmp(&b.integer.len())
        .then_with(|| a.integer.cmp(b.integer));
    if order == Ordering::Equal {
        for index in 0..a.fraction.len().max(b.fraction.len()) {
            let first = a.fraction.as_bytes().get(index).copied().unwrap_or(b'0');
            let second = b.fraction.as_bytes().get(index).copied().unwrap_or(b'0');
            order = first.cmp(&second);
            if order != Ordering::Equal {
                break;
            }
        }
    }
    Ok(if a.negative { order.reverse() } else { order })
}

/// Return the winning index with a deterministic **train-only** policy:
/// greatest exact net PnL; then least train drawdown; then smallest ID.
/// The job must separately report the number of tried candidates because
/// selection over several hypotheses is not statistical significance.
pub fn selected_portfolio_index(
    scores: &[PortfolioCandidateScore<'_>],
) -> Result<usize, &'static str> {
    if scores.is_empty() || scores.len() > MAX_PORTFOLIO_CANDIDATES {
        return Err("PORTFOLIO_VALIDATION_CANDIDATES_LIMIT");
    }
    let mut best = 0;
    for (index, score) in scores.iter().enumerate() {
        if score.id.is_empty()
            || score.id.len() > 32
            || !score
                .id
                .bytes()
                .all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'
                        || byte == b'-'
                })
            || !score.train_max_drawdown_fraction.is_finite()
            || !(0.0..=1.0).contains(&score.train_max_drawdown_fraction)
        {
            return Err("PORTFOLIO_VALIDATION_SCORE_INVALID");
        }
        decimal_parts(score.train_pnl_exact)?;
        if scores[..index].iter().any(|previous| previous.id == score.id) {
            return Err("PORTFOLIO_VALIDATION_DUPLICATE_CANDIDATE");
        }
        let leader = &scores[best];
        if compare_exact_portfolio_pnl(score.train_pnl_exact, leader.train_pnl_exact)?
            .then_with(|| {
                leader
                    .train_max_drawdown_fraction
                    .total_cmp(&score.train_max_drawdown_fraction)
            })
            .then_with(|| leader.id.cmp(score.id))
            == Ordering::Greater
        {
            best = index;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_integer_oracle_for_unequal_expanding_folds() {
        // 401 * 70% floors to 280, followed by 121 bars split 40/40/41.
        let result = expanding_portfolio_folds(401, 7_000, 3).unwrap();
        assert_eq!(
            result,
            vec![
                PortfolioValidationFold {
                    fold_index: 0,
                    train_end_index: 280,
                    oos_start_index: 280,
                    oos_end_index: 320
                },
                PortfolioValidationFold {
                    fold_index: 1,
                    train_end_index: 320,
                    oos_start_index: 320,
                    oos_end_index: 360
                },
                PortfolioValidationFold {
                    fold_index: 2,
                    train_end_index: 360,
                    oos_start_index: 360,
                    oos_end_index: 401
                },
            ]
        );
        assert_eq!(
            expanding_portfolio_folds(300, 6_000, 4).unwrap()[3].oos_end_index,
            300
        );
    }

    #[test]
    fn boundary_admission_rejects_short_or_incoherent_windows() {
        assert_eq!(
            expanding_portfolio_folds(120, 7_000, 3),
            Err("PORTFOLIO_VALIDATION_INSUFFICIENT_GRID")
        );
        assert_eq!(
            expanding_portfolio_folds(300, 4_999, 2),
            Err("PORTFOLIO_VALIDATION_INVALID_FRACTION")
        );
        assert_eq!(
            expanding_portfolio_folds(300, 7_000, 5),
            Err("PORTFOLIO_VALIDATION_INVALID_FOLDS")
        );
        assert_eq!(
            expanding_portfolio_folds(usize::MAX, 7_000, 2),
            Err("PORTFOLIO_VALIDATION_GRID_OVERFLOW")
        );
    }

    #[test]
    fn exact_decimal_pnl_comparison_is_not_float_ranking() {
        assert_eq!(
            compare_exact_portfolio_pnl("0.0000000000000000000000000001", "0").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_exact_portfolio_pnl("-0.0000000000000000000000000001", "0").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_exact_portfolio_pnl("-10.001", "-10").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_exact_portfolio_pnl("-0.0", "0.000").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_exact_portfolio_pnl("120.10", "120.100000").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_exact_portfolio_pnl("9.999", "10").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_exact_portfolio_pnl("0.9", "0.10").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_exact_portfolio_pnl("1.2e3", "1200"),
            Err("PORTFOLIO_VALIDATION_PNL_INVALID")
        );
    }

    #[test]
    fn frozen_train_ranking_is_deterministic_and_independent_of_oos() {
        let candidates = [
            PortfolioCandidateScore {
                id: "alpha",
                train_pnl_exact: "123.4567891234567891234567891",
                train_max_drawdown_fraction: 0.04,
            },
            PortfolioCandidateScore {
                id: "beta",
                train_pnl_exact: "123.4567891234567891234567890",
                train_max_drawdown_fraction: 0.01,
            },
            PortfolioCandidateScore {
                id: "gamma",
                train_pnl_exact: "123.4567891234567891234567891",
                train_max_drawdown_fraction: 0.04,
            },
        ];
        assert_eq!(selected_portfolio_index(&candidates), Ok(0));
        // Hypothetical later OOS outcomes are deliberately not arguments to
        // the selector; changing their ranking cannot affect this answer.
        let _future_oos_returns = [-0.90, 0.99, 0.55];
        assert_eq!(selected_portfolio_index(&candidates), Ok(0));
        let better_drawdown = [
            PortfolioCandidateScore {
                id: "alpha",
                train_pnl_exact: "1",
                train_max_drawdown_fraction: 0.1,
            },
            PortfolioCandidateScore {
                id: "beta",
                train_pnl_exact: "1.0",
                train_max_drawdown_fraction: 0.05,
            },
        ];
        assert_eq!(selected_portfolio_index(&better_drawdown), Ok(1));
    }

    #[test]
    fn malformed_or_duplicate_candidate_scores_fail_closed() {
        let valid = PortfolioCandidateScore {
            id: "same",
            train_pnl_exact: "1",
            train_max_drawdown_fraction: 0.0,
        };
        assert_eq!(
            selected_portfolio_index(&[valid, valid]),
            Err("PORTFOLIO_VALIDATION_DUPLICATE_CANDIDATE")
        );
        assert_eq!(
            selected_portfolio_index(&[PortfolioCandidateScore {
                train_pnl_exact: "NaN",
                ..valid
            }]),
            Err("PORTFOLIO_VALIDATION_PNL_INVALID")
        );
        assert_eq!(
            selected_portfolio_index(&[PortfolioCandidateScore {
                train_max_drawdown_fraction: f64::NAN,
                ..valid
            }]),
            Err("PORTFOLIO_VALIDATION_SCORE_INVALID")
        );
    }
}
