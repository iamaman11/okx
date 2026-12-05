//! Pure, bounded projection of a second closed-bar series onto Research's
//! primary decision grid. Neither candle close nor this projection proves
//! historic venue publication time: callers must retain that provenance.
//!
//! This is not a second graph evaluator. A source's indicators are computed
//! on its native grid first, then projected onto the decision grid.

use crate::time_series::ClosedRange;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

pub const MAX_JOINT_SERIES_BARS: u64 = 1_000_000;

/// A value at index `i` belongs to the *closed* bar
/// `[start + i*timeframe, start + (i+1)*timeframe)`.
/// `None` is an unknown observation, never an implicit zero or previous value.
#[derive(Debug, Clone, Copy)]
pub struct ClosedSeries<'a> {
    pub range: ClosedRange,
    pub values: &'a [Option<f64>],
}

/// An explicit time join, never an implicit source resampling operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosedJoinPolicy {
    /// The source and primary bars must finish on the *same* instant.
    ExactClosed,
    /// Reuse the most recently *completed* source bar, bounded by its age
    /// measured from its close. A missing latest bar remains missing.
    LastCompleted { max_age_ms: NonZeroU64 },
}

/// Per-primary-bar explanation for why a feature could not be projected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedJoinGap {
    NoCompletedSourceBar,
    NoExactClose,
    MissingSourceValue,
    StaleSourceBar,
}

impl ClosedJoinGap {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::NoCompletedSourceBar => "JOINT_NO_COMPLETED_SOURCE_BAR",
            Self::NoExactClose => "JOINT_NO_EXACT_CLOSE",
            Self::MissingSourceValue => "JOINT_SOURCE_VALUE_MISSING",
            Self::StaleSourceBar => "JOINT_SOURCE_BAR_STALE",
        }
    }
}

/// Bounded, source-specific coverage: counts do not infer publication proof.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedJoinCoverage {
    pub decisions: usize,
    pub matched: usize,
    pub no_completed: usize,
    pub no_exact: usize,
    pub missing_value: usize,
    pub stale: usize,
    /// First primary bar-close at which the secondary feature is unavailable.
    pub first_unavailable_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClosedJoinResult {
    /// One slot per primary bar, with precisely the source's original unit.
    pub values: Vec<Option<f64>>,
    /// A typed explanation for each missing slot.
    pub gaps: Vec<Option<ClosedJoinGap>>,
    pub coverage: ClosedJoinCoverage,
}

fn checked_range(range: ClosedRange) -> Result<usize, &'static str> {
    let verified = ClosedRange::strict(range.start_ms, range.end_ms, range.timeframe_ms)
        .map_err(|_| "JOINT_SERIES_INVALID_RANGE")?;
    if verified != range {
        return Err("JOINT_SERIES_INVALID_RANGE");
    }
    if range.expected_bars > MAX_JOINT_SERIES_BARS {
        return Err("JOINT_SERIES_BAR_LIMIT");
    }
    usize::try_from(range.expected_bars).map_err(|_| "JOINT_SERIES_BAR_LIMIT")
}

/// Join a verified native source grid into a primary *bar-close decision* grid
/// in O(primary + secondary) time and bounded memory. This intentionally does
/// not assert `available_at == close_at`: an immutable captured OHLCV page can
/// support a counterfactual assumption, not a proven historical availability.
///
/// A candidate is chosen by its bar **timestamp**, before inspecting whether
/// its value exists. Thus an unknown latest hour can never be skipped in favor
/// of an older hour merely because that one happens to contain a number.
pub fn join_closed_series(
    primary: ClosedRange,
    secondary: ClosedSeries<'_>,
    policy: ClosedJoinPolicy,
) -> Result<ClosedJoinResult, &'static str> {
    join_closed_series_with_cancel(primary, secondary, policy, || false)
}

/// The same projection for cancellable Research jobs. A cancellation never
/// returns partial coverage as a completed result.
pub(crate) fn join_closed_series_with_cancel(
    primary: ClosedRange,
    secondary: ClosedSeries<'_>,
    policy: ClosedJoinPolicy,
    mut cancelled: impl FnMut() -> bool,
) -> Result<ClosedJoinResult, &'static str> {
    let primary_len = checked_range(primary)?;
    let secondary_len = checked_range(secondary.range)?;
    if secondary.values.len() != secondary_len {
        return Err("JOINT_SERIES_SOURCE_LENGTH_MISMATCH");
    }
    if secondary
        .values
        .iter()
        .flatten()
        .any(|value| !value.is_finite())
    {
        return Err("JOINT_SERIES_NONFINITE_VALUE");
    }

    let mut values = Vec::with_capacity(primary_len);
    let mut gaps = Vec::with_capacity(primary_len);
    let mut coverage = ClosedJoinCoverage {
        decisions: primary_len,
        ..Default::default()
    };
    let mut next = 0usize;
    let mut latest: Option<(usize, u64)> = None;
    for index in 0..primary_len {
        if cancelled() {
            return Err("CANCELLED");
        }
        // ClosedRange's strict half-open invariant proves these additions
        // are bounded by end_ms (including at u64::MAX).
        let decision_ms = primary.start_ms + (index as u64 + 1) * primary.timeframe_ms;
        while next < secondary_len {
            if cancelled() {
                return Err("CANCELLED");
            }
            let close_ms =
                secondary.range.start_ms + (next as u64 + 1) * secondary.range.timeframe_ms;
            if close_ms > decision_ms {
                break;
            }
            latest = Some((next, close_ms));
            next += 1;
        }

        let choice = match (latest, policy) {
            (None, _) => Err(ClosedJoinGap::NoCompletedSourceBar),
            (Some((_, close_ms)), ClosedJoinPolicy::ExactClosed) if close_ms != decision_ms => {
                Err(ClosedJoinGap::NoExactClose)
            }
            (Some((_, close_ms)), ClosedJoinPolicy::LastCompleted { max_age_ms })
                if decision_ms - close_ms > max_age_ms.get() =>
            {
                Err(ClosedJoinGap::StaleSourceBar)
            }
            (Some((source_index, _)), _) => {
                secondary.values[source_index].ok_or(ClosedJoinGap::MissingSourceValue)
            }
        };
        match choice {
            Ok(value) => {
                coverage.matched += 1;
                values.push(Some(value));
                gaps.push(None);
            }
            Err(reason) => {
                match reason {
                    ClosedJoinGap::NoCompletedSourceBar => coverage.no_completed += 1,
                    ClosedJoinGap::NoExactClose => coverage.no_exact += 1,
                    ClosedJoinGap::MissingSourceValue => coverage.missing_value += 1,
                    ClosedJoinGap::StaleSourceBar => coverage.stale += 1,
                }
                coverage.first_unavailable_ms.get_or_insert(decision_ms);
                values.push(None);
                gaps.push(Some(reason));
            }
        }
    }
    Ok(ClosedJoinResult {
        values,
        gaps,
        coverage,
    })
}

/// A Pearson observation needs two consecutive completed closes for *each*
/// instrument. Missing secondary closes sever adjacency: never bridge a gap
/// using prices observed at distant timestamps. The caller must first bind
/// two equal-timeframe, compatible SPOT price ports with `ExactClosed`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairedReturnPearson {
    pub paired_returns: usize,
    /// Unavailable for insufficient samples or a constant return series.
    pub correlation: Option<f64>,
    pub reason_code: Option<&'static str>,
}

pub const MIN_PAIRED_RETURNS_FOR_PEARSON: usize = 30;

/// The one numerical oracle for adjacent simple returns used by paired
/// descriptive statistics. Inputs are strictly positive native closes; no
/// price from a different base asset is subtracted from another price.
pub(crate) fn checked_simple_return(current: f64, previous: f64) -> Option<f64> {
    let value = current / previous - 1.0;
    value.is_finite().then_some(value)
}

/// Deterministic online centered covariance/variance, without a second
/// statistics runtime or a hidden fill-forward policy. Native-grid simple
/// returns are `close[t] / close[t-1] - 1` for adjacent, known observations.
/// A descriptive correlation is **not** evidence of cointegration, hedge
/// profitability, a joint portfolio ledger or historical publication times.
pub fn paired_return_pearson(
    primary_closes: &[f64],
    aligned_secondary_closes: &[Option<f64>],
    min_samples: usize,
) -> Result<PairedReturnPearson, &'static str> {
    if primary_closes.len() != aligned_secondary_closes.len() {
        return Err("JOINT_PEARSON_LENGTH_MISMATCH");
    }
    if primary_closes.len() > MAX_JOINT_SERIES_BARS as usize {
        return Err("JOINT_SERIES_BAR_LIMIT");
    }
    if primary_closes
        .iter()
        .any(|close| !close.is_finite() || *close <= 0.0)
        || aligned_secondary_closes
            .iter()
            .flatten()
            .any(|close| !close.is_finite() || *close <= 0.0)
    {
        return Err("JOINT_PEARSON_INVALID_CLOSE");
    }
    let (mut n, mut mean_x, mut mean_y) = (0usize, 0.0f64, 0.0f64);
    let (mut m2_x, mut m2_y, mut covariance) = (0.0f64, 0.0f64, 0.0f64);
    for index in 1..primary_closes.len() {
        let (Some(previous_y), Some(current_y)) = (
            aligned_secondary_closes[index - 1],
            aligned_secondary_closes[index],
        ) else {
            continue;
        };
        let x = checked_simple_return(primary_closes[index], primary_closes[index - 1])
            .ok_or("JOINT_PEARSON_RETURN_OVERFLOW")?;
        let y =
            checked_simple_return(current_y, previous_y).ok_or("JOINT_PEARSON_RETURN_OVERFLOW")?;
        n += 1;
        let count = n as f64;
        let dx = x - mean_x;
        mean_x += dx / count;
        let dy = y - mean_y;
        mean_y += dy / count;
        m2_x += dx * (x - mean_x);
        m2_y += dy * (y - mean_y);
        covariance += dx * (y - mean_y);
        if ![mean_x, mean_y, m2_x, m2_y, covariance]
            .iter()
            .all(|value| value.is_finite())
        {
            return Err("JOINT_PEARSON_STATISTICS_OVERFLOW");
        }
    }
    if n < min_samples.max(MIN_PAIRED_RETURNS_FOR_PEARSON) {
        return Ok(PairedReturnPearson {
            paired_returns: n,
            correlation: None,
            reason_code: Some("JOINT_INSUFFICIENT_PAIRED_RETURNS"),
        });
    }
    if m2_x <= 0.0 || m2_y <= 0.0 {
        return Ok(PairedReturnPearson {
            paired_returns: n,
            correlation: None,
            reason_code: Some("JOINT_ZERO_RETURN_VARIANCE"),
        });
    }
    let correlation = covariance / (m2_x.sqrt() * m2_y.sqrt());
    if !correlation.is_finite() || correlation.abs() > 1.0 + 1e-12 {
        return Err("JOINT_PEARSON_NUMERIC_INCONSISTENCY");
    }
    Ok(PairedReturnPearson {
        paired_returns: n,
        correlation: Some(correlation.clamp(-1.0, 1.0)),
        reason_code: None,
    })
}

/// A paired return residual is a *dimensionless* descriptive observation,
/// not a raw cross-instrument Price spread, hedge position or PnL. Beta is
/// supplied explicitly by the caller as a research hypothesis; this function
/// does NOT fit beta on the full future sample or claim cointegration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairResidualGap {
    /// The first primary close cannot produce an adjacent return.
    FirstBar,
    /// The previous secondary close was not available at that exact close.
    PreviousSecondary(ClosedJoinGap),
    /// The current secondary close is not available at that exact close.
    CurrentSecondary(ClosedJoinGap),
}

impl PairResidualGap {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::FirstBar => "PAIR_RESIDUAL_FIRST_BAR",
            Self::PreviousSecondary(_) => "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE",
            Self::CurrentSecondary(_) => "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE",
        }
    }

    /// More precise source explanation, shared with the existing causal join.
    pub const fn source_gap(self) -> Option<ClosedJoinGap> {
        match self {
            Self::FirstBar => None,
            Self::PreviousSecondary(reason) | Self::CurrentSecondary(reason) => Some(reason),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairResidualRow {
    pub closed_ms: u64,
    pub primary_return: Option<f64>,
    pub secondary_return: Option<f64>,
    pub residual_return: Option<f64>,
    pub unavailable: Option<PairResidualGap>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairResidualStats {
    pub paired_returns: usize,
    pub unavailable_returns: usize,
    pub mean_residual: Option<f64>,
    pub rms_residual: Option<f64>,
    pub max_abs_residual: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairedReturnResidual {
    pub rows: Vec<PairResidualRow>,
    pub coverage: ClosedJoinCoverage,
    pub stats: PairResidualStats,
}

/// One decision-close pair of dimensionless adjacent native returns. This
/// representation is independent of any fitted or caller-supplied model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjacentReturnPair {
    pub closed_ms: u64,
    pub primary_return: Option<f64>,
    pub secondary_return: Option<f64>,
    pub unavailable: Option<PairResidualGap>,
}

/// Shared causal iterator for fixed-beta and fitted pair models. Each value
/// at t uses only closes at t and t-1, with no gap skipping or forward fill.
pub struct AdjacentReturnPairs<'a> {
    range: ClosedRange,
    primary_closes: &'a [f64],
    projection: ClosedJoinResult,
    index: usize,
}

impl Iterator for AdjacentReturnPairs<'_> {
    type Item = Result<AdjacentReturnPair, &'static str>;

    fn next(&mut self) -> Option<Self::Item> {
        let index = self.index;
        if index == self.primary_closes.len() {
            return None;
        }
        self.index += 1;
        let closed_ms = self.range.start_ms + (index as u64 + 1) * self.range.timeframe_ms;
        let unavailable = if index == 0 {
            Some(PairResidualGap::FirstBar)
        } else if let Some(gap) = self.projection.gaps[index] {
            Some(PairResidualGap::CurrentSecondary(gap))
        } else {
            self.projection.gaps[index - 1].map(PairResidualGap::PreviousSecondary)
        };
        if let Some(gap) = unavailable {
            return Some(Ok(AdjacentReturnPair {
                closed_ms,
                primary_return: None,
                secondary_return: None,
                unavailable: Some(gap),
            }));
        }
        let result = (|| {
            let previous_secondary =
                self.projection.values[index - 1].ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
            let current_secondary =
                self.projection.values[index].ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
            let primary_return =
                checked_simple_return(self.primary_closes[index], self.primary_closes[index - 1])
                    .ok_or("PAIR_RESIDUAL_RETURN_OVERFLOW")?;
            let secondary_return = checked_simple_return(current_secondary, previous_secondary)
                .ok_or("PAIR_RESIDUAL_RETURN_OVERFLOW")?;
            Ok(AdjacentReturnPair {
                closed_ms,
                primary_return: Some(primary_return),
                secondary_return: Some(secondary_return),
                unavailable: None,
            })
        })();
        Some(result)
    }
}

pub fn adjacent_return_pairs<'a>(
    primary: ClosedRange,
    primary_closes: &'a [f64],
    secondary: ClosedSeries<'_>,
) -> Result<(AdjacentReturnPairs<'a>, ClosedJoinCoverage), &'static str> {
    if primary.timeframe_ms != secondary.range.timeframe_ms {
        return Err("PAIR_RESIDUAL_TIMEFRAME_MISMATCH");
    }
    if primary
        .expected_bars
        .checked_add(secondary.range.expected_bars)
        .is_none_or(|sum| sum > MAX_JOINT_SERIES_BARS)
    {
        return Err("PAIR_RESIDUAL_TOTAL_BARS_LIMIT");
    }
    if primary_closes
        .iter()
        .any(|close| !close.is_finite() || *close <= 0.0)
        || secondary
            .values
            .iter()
            .flatten()
            .any(|close| !close.is_finite() || *close <= 0.0)
    {
        return Err("PAIR_RESIDUAL_INVALID_CLOSE");
    }
    let projection = join_closed_series(primary, secondary, ClosedJoinPolicy::ExactClosed)?;
    if primary_closes.len() != projection.values.len() {
        return Err("PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH");
    }
    let coverage = projection.coverage;
    Ok((
        AdjacentReturnPairs {
            range: primary,
            primary_closes,
            projection,
            index: 0,
        },
        coverage,
    ))
}

/// Compare adjacent native close-to-close returns on the same timeframe.
/// The only cross-source arithmetic is `r_primary - beta * r_secondary`
/// where both operands, and beta, are dimensionless. Missing exact source
/// closes at either t or t-1 invalidate the entire return at t. A sparse
/// secondary cannot be backfilled by an older observation, and any future
/// suffix is invisible to earlier rows.
pub fn paired_return_residual(
    primary: ClosedRange,
    primary_closes: &[f64],
    secondary: ClosedSeries<'_>,
    beta: f64,
) -> Result<PairedReturnResidual, &'static str> {
    if !beta.is_finite() || beta.abs() > 1_000.0 {
        return Err("PAIR_RESIDUAL_INVALID_FIXED_BETA");
    }
    let (pairs, coverage) = adjacent_return_pairs(primary, primary_closes, secondary)?;

    let mut rows = Vec::with_capacity(primary_closes.len());
    let mut paired_returns = 0usize;
    let mut mean_residual = 0.0_f64;
    let mut squared_deviations = 0.0_f64;
    let mut max_abs_residual = 0.0_f64;
    let mut rms_residual = 0.0_f64;
    for pair in pairs {
        let pair = pair?;
        let AdjacentReturnPair {
            closed_ms,
            primary_return,
            secondary_return,
            unavailable,
        } = pair;
        if unavailable.is_some() {
            rows.push(PairResidualRow {
                closed_ms,
                primary_return: None,
                secondary_return: None,
                residual_return: None,
                unavailable,
            });
            continue;
        }
        let primary_return = primary_return.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        let secondary_return = secondary_return.ok_or("PAIR_RESIDUAL_INTERNAL_GAP")?;
        let residual = primary_return - beta * secondary_return;
        if !residual.is_finite() {
            return Err("PAIR_RESIDUAL_NUMERIC_OVERFLOW");
        }
        paired_returns += 1;
        let count = paired_returns as f64;
        // The same online centered Welford update used by the existing
        // paired Pearson oracle. RMS = sqrt(variance_population + mean^2).
        let delta = residual - mean_residual;
        mean_residual += delta / count;
        squared_deviations += delta * (residual - mean_residual);
        let variance = (squared_deviations / count).max(0.0);
        rms_residual = (variance + mean_residual * mean_residual).sqrt();
        max_abs_residual = max_abs_residual.max(residual.abs());
        if ![
            mean_residual,
            squared_deviations,
            rms_residual,
            max_abs_residual,
        ]
        .into_iter()
        .all(f64::is_finite)
        {
            return Err("PAIR_RESIDUAL_STATISTICS_OVERFLOW");
        }
        rows.push(PairResidualRow {
            closed_ms,
            primary_return: Some(primary_return),
            secondary_return: Some(secondary_return),
            residual_return: Some(residual),
            unavailable: None,
        });
    }
    Ok(PairedReturnResidual {
        coverage,
        stats: PairResidualStats {
            paired_returns,
            unavailable_returns: rows.len() - paired_returns,
            mean_residual: (paired_returns != 0).then_some(mean_residual),
            rms_residual: (paired_returns != 0).then_some(rms_residual),
            max_abs_residual: (paired_returns != 0).then_some(max_abs_residual),
        },
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: u64 = 60_000;

    fn range(start_minutes: u64, end_minutes: u64, tf_minutes: u64) -> ClosedRange {
        ClosedRange::strict(
            start_minutes * MINUTE,
            end_minutes * MINUTE,
            tf_minutes * MINUTE,
        )
        .unwrap()
    }

    fn asof(minutes: u64) -> ClosedJoinPolicy {
        ClosedJoinPolicy::LastCompleted {
            max_age_ms: NonZeroU64::new(minutes * MINUTE).unwrap(),
        }
    }

    #[test]
    fn hour_is_never_seen_before_close_on_five_minute_decisions() {
        let result = join_closed_series(
            range(0, 65, 5),
            ClosedSeries {
                range: range(0, 60, 60),
                values: &[Some(42.0)],
            },
            asof(5),
        )
        .unwrap();
        assert_eq!(result.values.len(), 13);
        assert!(result.values[..11].iter().all(Option::is_none));
        assert_eq!(result.values[11], Some(42.0)); // t=60 min exactly.
        assert_eq!(result.values[12], Some(42.0)); // t=65 min, 5 min old.
        assert_eq!(result.coverage.matched, 2);
        assert_eq!(result.coverage.no_completed, 11);
        assert_eq!(result.coverage.first_unavailable_ms, Some(5 * MINUTE));
    }

    #[test]
    fn exact_close_join_has_no_implicit_asof() {
        let result = join_closed_series(
            range(0, 20, 5),
            ClosedSeries {
                range: range(0, 20, 10),
                values: &[Some(2.0), Some(3.0)],
            },
            ClosedJoinPolicy::ExactClosed,
        )
        .unwrap();
        assert_eq!(result.values, vec![None, Some(2.0), None, Some(3.0)]);
        assert_eq!(result.coverage.no_completed, 1);
        assert_eq!(result.coverage.no_exact, 1);
        assert_eq!(result.coverage.matched, 2);
    }

    #[test]
    fn explicit_asof_refuses_stale_and_unknown_latest_instead_of_fallback() {
        let short = join_closed_series(
            range(0, 90, 5),
            ClosedSeries {
                range: range(0, 60, 60),
                values: &[Some(3.0)],
            },
            asof(5),
        )
        .unwrap();
        assert_eq!(short.values[11], Some(3.0));
        assert_eq!(short.values[12], Some(3.0));
        assert_eq!(short.gaps[13], Some(ClosedJoinGap::StaleSourceBar));
        assert_eq!(short.coverage.stale, 5);

        let unknown = join_closed_series(
            range(60, 125, 5),
            ClosedSeries {
                range: range(0, 120, 60),
                values: &[Some(3.0), None],
            },
            asof(90),
        )
        .unwrap();
        assert_eq!(unknown.values[0], Some(3.0));
        assert_eq!(unknown.values[11], None); // t=120, latest hour missing.
        assert_eq!(unknown.gaps[11], Some(ClosedJoinGap::MissingSourceValue));
        assert_eq!(unknown.values[12], None); // no fallback to t=60.
    }

    #[test]
    fn source_future_tail_never_affects_past_prefix() {
        let earlier = join_closed_series(
            range(0, 65, 5),
            ClosedSeries {
                range: range(0, 180, 60),
                values: &[Some(4.0), Some(6.0), Some(8.0)],
            },
            asof(10),
        )
        .unwrap();
        let changed = join_closed_series(
            range(0, 65, 5),
            ClosedSeries {
                range: range(0, 180, 60),
                values: &[Some(4.0), Some(999_999.0), None],
            },
            asof(10),
        )
        .unwrap();
        assert_eq!(earlier, changed);
    }

    #[test]
    fn invalid_shapes_and_nonfinite_input_fail_before_projection() {
        let malformed = ClosedRange {
            expected_bars: 500,
            ..range(0, 10, 5)
        };
        assert_eq!(
            join_closed_series(
                malformed,
                ClosedSeries {
                    range: range(0, 10, 5),
                    values: &[Some(1.0), Some(2.0)],
                },
                ClosedJoinPolicy::ExactClosed,
            )
            .unwrap_err(),
            "JOINT_SERIES_INVALID_RANGE"
        );
        assert_eq!(
            join_closed_series(
                range(0, 10, 5),
                ClosedSeries {
                    range: range(0, 10, 5),
                    values: &[Some(1.0)],
                },
                ClosedJoinPolicy::ExactClosed,
            )
            .unwrap_err(),
            "JOINT_SERIES_SOURCE_LENGTH_MISMATCH"
        );
        assert_eq!(
            join_closed_series(
                range(0, 10, 5),
                ClosedSeries {
                    range: range(0, 10, 5),
                    values: &[Some(1.0), Some(f64::NAN)],
                },
                ClosedJoinPolicy::ExactClosed,
            )
            .unwrap_err(),
            "JOINT_SERIES_NONFINITE_VALUE"
        );
    }

    fn variable_closes(bars: usize) -> Vec<f64> {
        let mut closes = vec![100.0];
        for index in 0..bars - 1 {
            let next_return = if index % 2 == 0 {
                0.008 + index as f64 * 0.0001
            } else {
                -0.004 - index as f64 * 0.00005
            };
            closes.push(closes.last().copied().unwrap() * (1.0 + next_return));
        }
        closes
    }

    #[test]
    fn paired_returns_need_thirty_adjacent_valid_pairs() {
        let primary = variable_closes(31);
        let secondary = primary.iter().copied().map(Some).collect::<Vec<_>>();
        let perfect = paired_return_pearson(&primary, &secondary, 30).unwrap();
        assert_eq!(perfect.paired_returns, 30);
        assert_eq!(perfect.reason_code, None);
        assert!((perfect.correlation.unwrap() - 1.0).abs() < 1e-12);

        let fewer = paired_return_pearson(&primary[..30], &secondary[..30], 30).unwrap();
        assert_eq!(fewer.paired_returns, 29);
        assert_eq!(fewer.correlation, None);
        assert_eq!(fewer.reason_code, Some("JOINT_INSUFFICIENT_PAIRED_RETURNS"));
    }

    #[test]
    fn missing_close_breaks_two_adjacent_returns_and_zero_variance_is_unknown() {
        let primary = variable_closes(32);
        let mut secondary = primary.iter().copied().map(Some).collect::<Vec<_>>();
        secondary[10] = None;
        let result = paired_return_pearson(&primary, &secondary, 1).unwrap();
        assert_eq!(result.paired_returns, 29); // no bridging 9 -> 11.
        assert_eq!(result.correlation, None);
        assert_eq!(
            result.reason_code,
            Some("JOINT_INSUFFICIENT_PAIRED_RETURNS")
        );

        let constant = vec![100.0; 40];
        let result = paired_return_pearson(
            &constant,
            &variable_closes(40)
                .into_iter()
                .map(Some)
                .collect::<Vec<_>>(),
            30,
        )
        .unwrap();
        assert_eq!(result.paired_returns, 39);
        assert_eq!(result.correlation, None);
        assert_eq!(result.reason_code, Some("JOINT_ZERO_RETURN_VARIANCE"));
    }

    #[test]
    fn pearson_validates_prices_and_future_tail_does_not_change_prefix() {
        let primary = variable_closes(40);
        let mut secondary = primary.iter().copied().map(Some).collect::<Vec<_>>();
        let first = paired_return_pearson(&primary[..31], &secondary[..31], 30).unwrap();
        secondary[35] = Some(999_999.0);
        assert_eq!(
            first,
            paired_return_pearson(&primary[..31], &secondary[..31], 30).unwrap()
        );
        secondary[3] = Some(0.0);
        assert_eq!(
            paired_return_pearson(&primary, &secondary, 30).unwrap_err(),
            "JOINT_PEARSON_INVALID_CLOSE"
        );
    }

    #[test]
    fn fixed_beta_residual_uses_dimensionless_adjacent_returns_not_price_spread() {
        let secondary = [Some(200.0), Some(220.0), Some(198.0), Some(217.8)];
        let result = paired_return_residual(
            range(0, 20, 5),
            &[100.0, 110.0, 121.0, 133.1],
            ClosedSeries {
                range: range(0, 20, 5),
                values: &secondary,
            },
            0.5,
        )
        .unwrap();
        assert_eq!(result.rows.len(), 4);
        assert_eq!(result.rows[0].unavailable, Some(PairResidualGap::FirstBar));
        assert_eq!(result.rows[0].residual_return, None);
        for (index, expected) in [(1, 0.05), (2, 0.15), (3, 0.05)] {
            assert!((result.rows[index].residual_return.unwrap() - expected).abs() < 1e-12);
            assert_eq!(result.rows[index].unavailable, None);
        }
        assert_eq!(result.stats.paired_returns, 3);
        assert_eq!(result.stats.unavailable_returns, 1);
        assert!((result.stats.mean_residual.unwrap() - (0.25 / 3.0)).abs() < 1e-12);
        assert!((result.stats.rms_residual.unwrap() - (0.0275_f64 / 3.0).sqrt()).abs() < 1e-12);
        assert!((result.stats.max_abs_residual.unwrap() - 0.15).abs() < 1e-12);
        assert_eq!(result.coverage.matched, 4);
    }

    #[test]
    fn exact_pair_alignment_never_backfills_shifted_ranges_or_bridges_a_hole() {
        let shifted = paired_return_residual(
            range(0, 25, 5),
            &[100.0, 110.0, 120.0, 130.0, 140.0],
            ClosedSeries {
                range: range(5, 20, 5),
                values: &[Some(200.0), Some(220.0), Some(240.0)],
            },
            1.0,
        )
        .unwrap();
        assert_eq!(
            shifted.rows[1].unavailable,
            Some(PairResidualGap::PreviousSecondary(
                ClosedJoinGap::NoCompletedSourceBar
            ))
        );
        assert_eq!(shifted.rows[2].unavailable, None);
        assert_eq!(shifted.rows[3].unavailable, None);
        assert_eq!(
            shifted.rows[4].unavailable,
            Some(PairResidualGap::CurrentSecondary(
                ClosedJoinGap::NoExactClose
            ))
        );
        assert_eq!(shifted.coverage.no_completed, 1);
        assert_eq!(shifted.coverage.no_exact, 1);
        assert_eq!(shifted.stats.paired_returns, 2);

        let gap = paired_return_residual(
            range(0, 25, 5),
            &[100.0, 110.0, 120.0, 130.0, 140.0],
            ClosedSeries {
                range: range(0, 25, 5),
                values: &[Some(200.0), Some(220.0), None, Some(240.0), Some(260.0)],
            },
            1.0,
        )
        .unwrap();
        assert_eq!(gap.stats.paired_returns, 2); // only t1 and t4.
        assert_eq!(
            gap.rows[2].unavailable,
            Some(PairResidualGap::CurrentSecondary(
                ClosedJoinGap::MissingSourceValue
            ))
        );
        assert_eq!(
            gap.rows[3].unavailable,
            Some(PairResidualGap::PreviousSecondary(
                ClosedJoinGap::MissingSourceValue
            ))
        );
        assert_eq!(
            gap.rows[3]
                .unavailable
                .unwrap()
                .source_gap()
                .unwrap()
                .reason_code(),
            "JOINT_SOURCE_VALUE_MISSING"
        );
        assert!(gap.rows[2].residual_return.is_none());
        assert!(gap.rows[3].residual_return.is_none());
    }

    #[test]
    fn future_suffix_cannot_rewrite_past_residual_rows_and_constant_series_is_zero() {
        let primary = [100.0, 110.0, 120.0, 130.0, 140.0];
        let mut secondary = [
            Some(100.0),
            Some(105.0),
            Some(110.0),
            Some(115.0),
            Some(120.0),
        ];
        let original = paired_return_residual(
            range(0, 25, 5),
            &primary,
            ClosedSeries {
                range: range(0, 25, 5),
                values: &secondary,
            },
            1.0,
        )
        .unwrap();
        secondary[4] = Some(1_000_000.0);
        let changed = paired_return_residual(
            range(0, 25, 5),
            &primary,
            ClosedSeries {
                range: range(0, 25, 5),
                values: &secondary,
            },
            1.0,
        )
        .unwrap();
        assert_eq!(&original.rows[..4], &changed.rows[..4]);
        assert_ne!(original.rows[4], changed.rows[4]);

        let constant = paired_return_residual(
            range(0, 20, 5),
            &[100.0; 4],
            ClosedSeries {
                range: range(0, 20, 5),
                values: &[Some(200.0); 4],
            },
            1.0,
        )
        .unwrap();
        assert_eq!(constant.stats.paired_returns, 3);
        assert_eq!(constant.stats.mean_residual, Some(0.0));
        assert_eq!(constant.stats.rms_residual, Some(0.0));
        assert_eq!(constant.stats.max_abs_residual, Some(0.0));
    }

    #[test]
    fn fixed_beta_timeframe_prices_and_overflow_fail_closed() {
        let short = ClosedSeries {
            range: range(0, 10, 5),
            values: &[Some(100.0), Some(110.0)],
        };
        assert_eq!(
            paired_return_residual(range(0, 10, 5), &[100.0, 120.0], short, f64::NAN).unwrap_err(),
            "PAIR_RESIDUAL_INVALID_FIXED_BETA"
        );
        assert_eq!(
            paired_return_residual(range(0, 10, 5), &[100.0, 120.0], short, 1_001.0).unwrap_err(),
            "PAIR_RESIDUAL_INVALID_FIXED_BETA"
        );
        assert_eq!(
            paired_return_residual(
                range(0, 10, 5),
                &[100.0, 120.0],
                ClosedSeries {
                    range: range(0, 10, 10),
                    values: &[Some(100.0)],
                },
                1.0
            )
            .unwrap_err(),
            "PAIR_RESIDUAL_TIMEFRAME_MISMATCH"
        );
        assert_eq!(
            paired_return_residual(range(0, 10, 5), &[100.0, 0.0], short, 1.0).unwrap_err(),
            "PAIR_RESIDUAL_INVALID_CLOSE"
        );
        assert_eq!(
            paired_return_residual(
                range(5, 15, 5),
                &[100.0, 110.0],
                ClosedSeries {
                    range: range(0, 15, 5),
                    values: &[Some(0.0), Some(200.0), Some(210.0)],
                },
                1.0,
            )
            .unwrap_err(),
            "PAIR_RESIDUAL_INVALID_CLOSE"
        );
        assert_eq!(
            paired_return_residual(range(0, 10, 5), &[1e-308, 1e308], short, 1.0).unwrap_err(),
            "PAIR_RESIDUAL_RETURN_OVERFLOW"
        );
        assert_eq!(
            paired_return_residual(
                range(0, 10, 5),
                &[1.0, 1.0],
                ClosedSeries {
                    range: range(0, 10, 5),
                    values: &[Some(1e-307), Some(1.0)],
                },
                1000.0,
            )
            .unwrap_err(),
            "PAIR_RESIDUAL_NUMERIC_OVERFLOW"
        );
        assert_eq!(
            paired_return_residual(
                range(0, 10, 5),
                &[1.0, 1e200],
                ClosedSeries {
                    range: range(0, 10, 5),
                    values: &[Some(1.0), Some(1.0)],
                },
                0.0,
            )
            .unwrap_err(),
            "PAIR_RESIDUAL_STATISTICS_OVERFLOW"
        );
    }
}
