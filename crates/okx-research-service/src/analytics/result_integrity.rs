//! Shared, read-only SHA re-verification for Research source ports.
use super::{pair_sources::PinnedPortEvidence, pinned_dataset};
use okx_research::{ArtifactId, ResearchArtifactStore};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
pub(super) struct PortIntegrity {
    artifact: ArtifactId,
    dataset_hash: ArtifactId,
    bar_count: usize,
    checksum_verified: bool,
    publication_time_verified: bool,
}

pub(super) fn checked_typed_port(
    store: &ResearchArtifactStore,
    port: &PinnedPortEvidence,
) -> Result<PortIntegrity, String> {
    let checked = pinned_dataset::verify_pinned_dataset(
        store,
        port.dataset_artifact.as_str(),
        &pinned_dataset::PinnedExpected {
            instrument: &port.instrument,
            timeframe_ms: port.timeframe_ms,
            start_ms: port.start_ms,
            end_ms: port.end_ms,
        },
    )?;
    if checked.dataset_hash != port.dataset_hash.as_str()
        || checked.economic_basis != port.economic_basis
    {
        return Err("JOINT_RESULT_SOURCE_MISMATCH".into());
    }
    Ok(PortIntegrity {
        artifact: port.dataset_artifact.clone(),
        dataset_hash: port.dataset_hash.clone(),
        bar_count: checked.bar_count,
        checksum_verified: true,
        publication_time_verified: false,
    })
}

/// Remaining specialized root readers still use JSON. Decode their port
/// using the same source contract; no second source DTO or proof path.
pub(super) fn checked_port(
    store: &ResearchArtifactStore,
    port: &Value,
) -> Result<PortIntegrity, String> {
    let port: PinnedPortEvidence =
        serde_json::from_value(port.clone()).map_err(|_| "JOINT_RESULT_MANIFEST_INVALID")?;
    checked_typed_port(store, &port)
}
