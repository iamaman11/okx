//! Pure, bounded projection of a second closed-bar series onto Research's
//! primary decision grid. Neither candle close nor this projection proves
//! historic venue publication time: callers must retain that provenance.
//!
//! This is not a second graph evaluator. A source's indicators are computed
//! on its native grid first, then projected onto the decision grid.

use crate::time_series::ClosedRange;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
        // ClosedRange's strict half-open invariant proves these additions
        // are bounded by end_ms (including at u64::MAX).
        let decision_ms = primary.start_ms + (index as u64 + 1) * primary.timeframe_ms;
        while next < secondary_len {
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
        let x = primary_closes[index] / primary_closes[index - 1] - 1.0;
        let y = current_y / previous_y - 1.0;
        if !x.is_finite() || !y.is_finite() {
            return Err("JOINT_PEARSON_RETURN_OVERFLOW");
        }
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
}
