//! Shared, post-admission verification of two immutable SPOT Research ports.
//!
//! The ordinary Research preflight still verifies both source trees before
//! durable SQL admission. This second check happens inside the existing CPU
//! lease, so an evicted/replaced artifact cannot silently enter execution.
use super::{
    economic_basis::EconomicBasis,
    pinned_dataset::{self, PinnedDataset, PinnedExpected},
};
use okx_research::{ArtifactId, ResearchArtifactStore, economics::SpotPair};
use okx_research_protocol::analytics::JointPinnedPort;
use okx_strategy_core::time_series::ClosedRange;

/// Keep existing study-specific error codes stable across the refactor.
#[derive(Debug, Clone, Copy)]
pub(super) enum PairStudyKind {
    Joint,
    JointGraph,
    Portfolio,
    PairResidual,
}

impl PairStudyKind {
    const fn primary_range_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_PRIMARY_RANGE_INVALID",
            Self::JointGraph | Self::Portfolio => "JOINT_GRAPH_PRIMARY_RANGE_INVALID",
            Self::PairResidual => "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID",
        }
    }

    const fn secondary_range_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_SECONDARY_RANGE_INVALID",
            Self::JointGraph | Self::Portfolio => "JOINT_GRAPH_SECONDARY_RANGE_INVALID",
            Self::PairResidual => "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID",
        }
    }

    const fn range_mismatch_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_DATASET_RANGE_MISMATCH",
            Self::JointGraph | Self::Portfolio => "JOINT_GRAPH_DATASET_RANGE_MISMATCH",
            Self::PairResidual => "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH",
        }
    }

    const fn basis_mismatch_error(self) -> &'static str {
        match self {
            Self::Joint => "JOINT_ECONOMIC_BASIS_MISMATCH",
            Self::JointGraph | Self::Portfolio => "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH",
            Self::PairResidual => "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH",
        }
    }
}

/// One bidirectional source contract shared by Research pair studies.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinnedPortEvidence {
    pub(super) instrument: String,
    pub(super) timeframe_ms: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) dataset_hash: ArtifactId,
    pub(super) economic_basis: EconomicBasis,
}

impl PinnedPortEvidence {
    pub(super) fn new(port: &JointPinnedPort, dataset: &PinnedDataset) -> Result<Self, String> {
        Ok(Self {
            instrument: port.instrument.clone(),
            timeframe_ms: port.timeframe_ms,
            start_ms: port.start_ms,
            end_ms: port.end_ms,
            dataset_artifact: ArtifactId::try_from(dataset.metadata.dataset_id.as_str())
                .map_err(|_| "JOINT_RESULT_MANIFEST_INVALID")?,
            dataset_hash: ArtifactId::try_from(dataset.metadata.dataset_hash.as_str())
                .map_err(|_| "JOINT_RESULT_MANIFEST_INVALID")?,
            economic_basis: dataset.metadata.economic_basis.clone(),
        })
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
    let load = |port: &JointPinnedPort| {
        let expected = PinnedExpected {
            instrument: &port.instrument,
            timeframe_ms: port.timeframe_ms,
            start_ms: port.start_ms,
            end_ms: port.end_ms,
        };
        if matches!(study, PairStudyKind::Portfolio) {
            pinned_dataset::load_pinned_graph_dataset(
                store,
                &port.artifact_id,
                &expected,
                okx_research::portfolio_replay::MAX_PORTFOLIO_BARS,
            )
        } else {
            pinned_dataset::load_pinned_dataset(store, &port.artifact_id, &expected)
        }
    };
    let first = load(primary)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let second = load(secondary)?;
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
