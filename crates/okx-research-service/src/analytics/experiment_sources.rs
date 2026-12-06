//! Immutable economic source verification shared by Research replay/export
//! and portfolio source admission. No strategy result, market I/O or account
//! state is needed to verify the captured reference, rates and candle pages.
use super::{
    contracts::ExperimentInputs,
    economic_basis::{FundingAlignment, FundingCapture, ReferenceCapture},
    pinned_dataset,
    result::{bounded_evidence_bytes, read_bounded_evidence},
};
use okx_research::{ArtifactId, ResearchArtifactStore};
use serde::Serialize;

#[derive(Serialize)]
#[serde(tag = "quality", rename_all = "snake_case")]
pub(super) enum DatasetProof {
    Verified {
        artifact: ArtifactId,
        bar_count: usize,
        pages: usize,
        first_bar_ms: Option<u64>,
        last_closed_ms: Option<u64>,
        dataset_hash: String,
        hash_algorithm: &'static str,
        funding_bar_projection_verified: bool,
    },
}

impl DatasetProof {
    pub(super) fn verified(&self) -> bool {
        matches!(self, Self::Verified { .. })
    }
}

#[derive(Serialize)]
#[serde(tag = "quality", rename_all = "snake_case")]
pub(super) enum FundingProof {
    NotApplicable,
    Verified {
        artifact: ArtifactId,
        observed_events: usize,
        normalized_capture_hash: String,
        replay_attribution_verified: bool,
        attributed_events: usize,
        observed_zero_rate_events: usize,
        bars_without_settlement: usize,
        publication_time_verified: bool,
        mark_price_verified: bool,
    },
}

impl FundingProof {
    pub(super) fn verified(&self) -> bool {
        matches!(self, Self::Verified { .. } | Self::NotApplicable)
    }
}

/// Verified capture links and original observed event presence. The previous
/// experiment's strategy output is not an input to this proof.
pub(super) struct VerifiedCaptures {
    pub(super) reference_capture_verified: bool,
    pub(super) funding: FundingProof,
    pub(super) observed_rates: Option<Vec<Option<f64>>>,
}

pub(super) fn verify_experiment_captures(
    store: &ResearchArtifactStore,
    inputs: &ExperimentInputs,
) -> Result<VerifiedCaptures, String> {
    let basis = &inputs.economic_basis;
    let reference_id = basis.reference_capture_id();
    if basis.product() == "linear_swap" && reference_id.is_none() {
        return Err("EXPERIMENT_PROVENANCE_MISMATCH".into());
    }
    if let Some(id) = reference_id {
        let captured: ReferenceCapture =
            serde_json::from_slice(&bounded_evidence_bytes(store, id)?)
                .map_err(|_| "EXPERIMENT_PROVENANCE_MISMATCH")?;
        basis.verify_reference_capture(&captured)?;
    }
    let (funding, observed_rates) = verify_experiment_funding(store, inputs)?;
    inputs
        .validate()
        .map_err(|_| "EXPERIMENT_PROVENANCE_MISMATCH")?;
    Ok(VerifiedCaptures {
        reference_capture_verified: reference_id.is_some(),
        funding,
        observed_rates,
    })
}

/// A replay's historical funding is a retrospective settlement input, not a
/// publication-time-certified signal. Verify its normalized capture against
/// the experiment while keeping availability and mark-price caveats explicit.
type FundingVerification = Result<(FundingProof, Option<Vec<Option<f64>>>), String>;

fn verify_experiment_funding(
    store: &ResearchArtifactStore,
    inputs: &ExperimentInputs,
) -> FundingVerification {
    let Some((id, alignment)) = inputs.economic_basis.funding_evidence()? else {
        return Ok((FundingProof::NotApplicable, None));
    };
    let reason = "EXPERIMENT_FUNDING_MISMATCH";
    let captured: FundingCapture =
        serde_json::from_slice(&bounded_evidence_bytes(store, id)?).map_err(|_| reason)?;
    let end = inputs.effective_range.end_ms.checked_add(1).ok_or(reason)?;
    let start = inputs.requested_range.start_ms;
    if inputs.instrument != captured.instrument
        || captured.start_ms != start
        || captured.end_exclusive_ms != end
    {
        return Err(reason.into());
    }
    let events = captured.events;
    let mut previous = None;
    for &(time, rate) in &events {
        if time < start
            || time >= end
            || !rate.is_finite()
            || previous.is_some_and(|prior| prior >= time)
        {
            return Err(reason.into());
        }
        previous = Some(time);
    }
    let hash = okx_research::canonical_sha256(&(
        "okx.research.realized-funding-events/v1",
        &inputs.instrument,
        start,
        end,
        &events,
    ))
    .map_err(|error| error.to_string())?;
    if captured.normalized_capture_hash != hash {
        return Err(reason.into());
    }
    let bar_count = inputs.bar_count;
    let timeframe = inputs.timeframe_ms;
    let first_bar = inputs.effective_range.start_ms;
    let last_close = inputs.effective_range.end_ms;
    if bar_count == 0
        || bar_count > okx_research::economics::MAX_FUNDING_ALLOCATION_BARS
        || timeframe == 0
        || first_bar.checked_add((bar_count as u64).checked_mul(timeframe).ok_or(reason)?)
            != Some(last_close)
    {
        return Err(reason.into());
    }
    let bar_opens = (0..bar_count)
        .map(|index| first_bar + index as u64 * timeframe)
        .collect::<Vec<_>>();
    let allocation =
        okx_research::economics::allocate_funding_at_bar_close(&bar_opens, timeframe, &events)
            .map_err(|_| reason)?;
    if alignment != &FundingAlignment::from_allocation(&allocation, hash.clone()) {
        return Err(reason.into());
    }
    Ok((
        FundingProof::Verified {
            artifact: id.clone(),
            observed_events: events.len(),
            normalized_capture_hash: hash,
            replay_attribution_verified: true,
            attributed_events: allocation.attributed_events,
            observed_zero_rate_events: allocation.observed_zero_rate_events,
            bars_without_settlement: allocation.bars_without_settlement,
            publication_time_verified: false,
            mark_price_verified: false,
        },
        Some(allocation.observed_bar_rates),
    ))
}

/// Verify the current dataset contract and its exact original pages. Only
/// a bounded admitted replay collects bars; larger proofs stream one page.
pub(super) type VerifiedDataset = (
    DatasetProof,
    Option<Vec<okx_research::strategy_registry::Bar>>,
    Option<pinned_dataset::PinnedMetadata>,
);

pub(super) fn verify_experiment_dataset(
    store: &ResearchArtifactStore,
    inputs: &ExperimentInputs,
    expected_dataset_hash: Option<&str>,
    expected_funding: Option<&[Option<f64>]>,
    collect: bool,
) -> Result<VerifiedDataset, String> {
    let id = &inputs.dataset_artifact;
    let dataset: pinned_dataset::DatasetManifest = read_bounded_evidence(store, id)?;
    let invalid = || "EXPERIMENT_DATASET_MISMATCH".to_owned();
    let basis = &inputs.economic_basis;
    let expected = inputs.bar_count;
    let observed_funding = inputs
        .spec
        .as_ref()
        .is_some_and(|spec| spec.costs.observed_funding)
        || inputs
            .graph_spec
            .as_ref()
            .is_some_and(|spec| spec.execution.costs.observed_funding);
    let source_kind = if observed_funding {
        "closed_candles_with_observed_funding_projection"
    } else {
        pinned_dataset::SOURCE_KIND
    };
    if dataset.schema != pinned_dataset::DATASET_SCHEMA
        || dataset.instrument != inputs.instrument
        || dataset.timeframe_ms != inputs.timeframe_ms
        || dataset.start_ms != inputs.requested_range.start_ms
        || dataset.end_ms != inputs.requested_range.end_ms
        || dataset.bar_count != expected
        || dataset.economic_basis != basis.dataset_basis()
        || expected_dataset_hash.is_some_and(|hash| hash != dataset.dataset_hash)
        || dataset.bar_time_basis != "utc_open_ms"
        || dataset.volume_unit
            != if basis.product() == "spot" {
                "base_asset"
            } else {
                "contracts"
            }
        || dataset.source.venue != "okx"
        || dataset.source.version != pinned_dataset::SOURCE_VERSION
        || dataset.source.availability != pinned_dataset::SOURCE_AVAILABILITY
        || dataset.source.kind != source_kind
    {
        return Err(invalid());
    }
    let pages = pinned_dataset::read_dataset_pages(
        store,
        &dataset.chunks,
        expected,
        &pinned_dataset::PinnedExpected {
            instrument: &inputs.instrument,
            timeframe_ms: dataset.timeframe_ms,
            start_ms: dataset.start_ms,
            end_ms: dataset.end_ms,
        },
        expected_funding,
        collect,
        basis.product() == "spot" && !observed_funding,
    )
    .map_err(|error| match error.as_str() {
        "DATASET_ARTIFACT_NOT_FOUND" | "DATASET_ARTIFACT_CORRUPT" => "ARTIFACT_CORRUPT".into(),
        _ => error,
    })?;
    if Some(inputs.effective_range.start_ms) != pages.first_bar_ms
        || Some(inputs.effective_range.end_ms) != pages.last_closed_ms
        || dataset.dataset_hash != pages.dataset_hash
    {
        return Err(invalid());
    }
    let pinned = if inputs.named_graph_evidence.is_some() {
        let pair = okx_research::economics::SpotPair::from_instrument(&inputs.instrument)
            .map_err(|_| invalid())?;
        let first = dataset
            .start_ms
            .div_ceil(dataset.timeframe_ms)
            .checked_mul(dataset.timeframe_ms)
            .ok_or_else(invalid)?;
        let last = (dataset.end_ms / dataset.timeframe_ms)
            .checked_mul(dataset.timeframe_ms)
            .ok_or_else(invalid)?;
        if *basis != super::economic_basis::EconomicBasis::spot(pair)
            || observed_funding
            || pages.bar_count > 10_000
            || pages.first_bar_ms != Some(first)
            || pages.last_closed_ms.is_none_or(|close| close < last)
        {
            return Err(invalid());
        }
        Some(pinned_dataset::PinnedMetadata {
            dataset_id: id.as_str().into(),
            dataset_hash: pages.dataset_hash.clone(),
            bar_count: pages.bar_count,
            economic_basis: basis.clone(),
            mechanics: okx_research::strategy_registry::Mechanics::Spot,
            source: dataset.source.clone(),
        })
    } else {
        None
    };
    Ok((
        DatasetProof::Verified {
            artifact: id.clone(),
            bar_count: expected,
            pages: pages.pages,
            first_bar_ms: pages.first_bar_ms,
            last_closed_ms: pages.last_closed_ms,
            dataset_hash: pages.dataset_hash,
            hash_algorithm: "okx.typed.chunks/4096/v1",
            funding_bar_projection_verified: expected_funding.is_some(),
        },
        pages.bars,
        pinned,
    ))
}
