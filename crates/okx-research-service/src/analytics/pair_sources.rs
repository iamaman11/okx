//! Shared, post-admission verification of two immutable SPOT Research ports.
//!
//! The ordinary Research preflight still verifies both source trees before
//! durable SQL admission. This second check happens inside the existing CPU
//! lease, so an evicted/replaced artifact cannot silently enter execution.
use super::pinned_dataset::{self, PinnedDataset, PinnedExpected};
use okx_research::{ResearchArtifactStore, economics::SpotPair};
use okx_research_protocol::analytics::JointPinnedPort;
use okx_strategy_core::time_series::ClosedRange;

/// Keep existing study-specific error codes stable across the refactor.
#[derive(Debug, Clone, Copy)]
pub(super) enum PairStudyKind {
    Joint,
    JointGraph,
    PairResidual,
    SpotPortfolio,
}

impl PairStudyKind {
    const fn primary_range_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_PRIMARY_RANGE_INVALID",
            Self::JointGraph => "JOINT_GRAPH_PRIMARY_RANGE_INVALID",
            Self::PairResidual => "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID",
            Self::SpotPortfolio => "PORTFOLIO_PRIMARY_RANGE_INVALID",
        }
    }

    const fn secondary_range_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_SECONDARY_RANGE_INVALID",
            Self::JointGraph => "JOINT_GRAPH_SECONDARY_RANGE_INVALID",
            Self::PairResidual => "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID",
            Self::SpotPortfolio => "PORTFOLIO_SECONDARY_RANGE_INVALID",
        }
    }

    const fn range_mismatch_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_DATASET_RANGE_MISMATCH",
            Self::JointGraph => "JOINT_GRAPH_DATASET_RANGE_MISMATCH",
            Self::PairResidual => "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH",
            Self::SpotPortfolio => "PORTFOLIO_DATASET_RANGE_MISMATCH",
        }
    }

    const fn basis_mismatch_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_ECONOMIC_BASIS_MISMATCH",
            Self::JointGraph => "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH",
            Self::PairResidual => "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH",
            Self::SpotPortfolio => "PORTFOLIO_ECONOMIC_BASIS_MISMATCH",
        }
    }
}

pub(super) struct VerifiedPinnedSpotPair {
    pub primary_range: ClosedRange,
    pub secondary_range: ClosedRange,
    pub primary: PinnedDataset,
    pub secondary: PinnedDataset,
}

/// Load only checked OHLCV and compare their typed SPOT currencies. The
/// pinned reader already validates each source's manifest, units, product,
/// source provenance, complete range, and SHA-256 content tree independently.
pub(super) fn load_pinned_spot_pair(
    store: &ResearchArtifactStore,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    cancelled: impl Fn() -> bool,
    study: PairStudyKind,
) -> Result<VerifiedPinnedSpotPair, String> {
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let primary_range = ClosedRange::strict(primary.start_ms, primary.end_ms, primary.timeframe_ms)
        .map_err(|_| study.primary_range_error())?;
    let secondary_range =
        ClosedRange::strict(secondary.start_ms, secondary.end_ms, secondary.timeframe_ms)
            .map_err(|_| study.secondary_range_error())?;
    let first = pinned_dataset::load_pinned_dataset(
        store,
        &primary.artifact_id,
        &PinnedExpected {
            instrument: &primary.instrument,
            timeframe_ms: primary.timeframe_ms,
            start_ms: primary.start_ms,
            end_ms: primary.end_ms,
        },
    )?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let second = pinned_dataset::load_pinned_dataset(
        store,
        &secondary.artifact_id,
        &PinnedExpected {
            instrument: &secondary.instrument,
            timeframe_ms: secondary.timeframe_ms,
            start_ms: secondary.start_ms,
            end_ms: secondary.end_ms,
        },
    )?;
    if first.bars.len() as u64 != primary_range.expected_bars
        || second.bars.len() as u64 != secondary_range.expected_bars
    {
        return Err(study.range_mismatch_error().into());
    }
    // Avoid indexing dynamic manifest JSON in every study. The verified
    // manifest already binds its economic basis to the instrument name; this
    // checked domain type is sufficient for the cross-source invariant.
    let primary_spot =
        SpotPair::from_instrument(&primary.instrument).map_err(|_| study.basis_mismatch_error())?;
    let secondary_spot = SpotPair::from_instrument(&secondary.instrument)
        .map_err(|_| study.basis_mismatch_error())?;
    if primary_spot.quote_currency != secondary_spot.quote_currency {
        return Err(study.basis_mismatch_error().into());
    }
    Ok(VerifiedPinnedSpotPair {
        primary_range,
        secondary_range,
        primary: first,
        secondary: second,
    })
}
