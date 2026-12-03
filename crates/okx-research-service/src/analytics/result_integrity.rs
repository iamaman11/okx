//! Shared, read-only SHA re-verification for two-source Research exports.
//!
//! Each study still validates its own versioned root and bounded row schema.
//! This helper only resolves the pinned source and compares its immutable
//! content/economic basis against the published result manifest.
use super::{economic_basis::EconomicBasis, pinned_dataset};
use okx_research::ResearchArtifactStore;
use serde_json::{Value, json};

pub(super) fn checked_port(store: &ResearchArtifactStore, port: &Value) -> Result<Value, String> {
    let instrument = port["instrument"]
        .as_str()
        .ok_or("JOINT_RESULT_MANIFEST_INVALID")?;
    let timeframe_ms = port["timeframe_ms"]
        .as_u64()
        .ok_or("JOINT_RESULT_MANIFEST_INVALID")?;
    let start_ms = port["start_ms"]
        .as_u64()
        .ok_or("JOINT_RESULT_MANIFEST_INVALID")?;
    let end_ms = port["end_ms"]
        .as_u64()
        .ok_or("JOINT_RESULT_MANIFEST_INVALID")?;
    let artifact_id = port["dataset_artifact"]
        .as_str()
        .ok_or("JOINT_RESULT_MANIFEST_INVALID")?;
    let checked = pinned_dataset::verify_pinned_dataset(
        store,
        artifact_id,
        &pinned_dataset::PinnedExpected {
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
        },
    )?;
    let basis: EconomicBasis = serde_json::from_value(port["economic_basis"].clone())
        .map_err(|_| "JOINT_RESULT_SOURCE_MISMATCH")?;
    if Some(checked.dataset_hash.as_str()) != port["dataset_hash"].as_str()
        || checked.economic_basis != basis
    {
        return Err("JOINT_RESULT_SOURCE_MISMATCH".into());
    }
    Ok(json!({
        "artifact": checked.dataset_id,
        "dataset_hash": checked.dataset_hash,
        "bar_count": checked.bar_count,
        "checksum_verified": true,
        "publication_time_verified": false,
    }))
}
