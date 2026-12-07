//! One strictly typed Research-owned public SPOT or Linear SWAP source capture.
//!
//! Uses the existing host-supplied public OKX GET transport, Research's
//! bounded source cache and immutable SHA artifact store. Its sole output is
//! a verified `okx.research.dataset/398.2` input for later Research jobs;
//! no arbitrary uploads, account, Engine, financial DB or trade capability.
use super::*;
use okx_research::{
    economics::SpotPair,
    strategy_registry::{Bar, ChunkedDataHash},
};
use std::sync::atomic::Ordering;

#[derive(serde::Serialize, serde::Deserialize)]
enum PinSchema {
    #[serde(rename = "okx.research.pinned-dataset-result/v1")]
    V1,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
enum PinKind {
    #[serde(rename = "pinned_dataset")]
    PinnedDataset,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
enum PinQuality {
    #[serde(rename = "partial")]
    Partial,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
enum PinEffects {
    #[serde(rename = "immutable_research_evidence_only")]
    ImmutableResearchEvidenceOnly,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinResult {
    schema: PinSchema,
    kind: PinKind,
    artifact_id: ArtifactId,
    dataset_artifact: ArtifactId,
    dataset_hash: ArtifactId,
    bar_count: usize,
    instrument: String,
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
    source: pinned_dataset::DatasetSource,
    producer: Option<crate::producer::Producer>,
    historical_publication_verified: bool,
    quality: PinQuality,
    trading_authority: bool,
    side_effects: PinEffects,
}

impl PinResult {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.trading_authority
            || self.historical_publication_verified
            || self.artifact_id != self.dataset_artifact
            || self.instrument.is_empty()
            || self.timeframe_ms == 0
            || self.start_ms >= self.end_ms
            || !(1..=1_000_000).contains(&self.bar_count)
            || self.source != pinned_dataset::DatasetSource::candles(false)
        {
            return Err("PIN_DATASET_RESULT_INVALID".into());
        }
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct PinSummary<'a> {
    #[serde(flatten)]
    root: &'a PinResult,
    view: &'static str,
    economic_basis: &'a EconomicBasis,
    reference_capture_verified: bool,
}

#[derive(serde::Serialize)]
struct PinExport<'a> {
    schema: &'static str,
    kind: PinKind,
    view: &'static str,
    artifact_id: &'a ArtifactId,
    dataset_artifact: &'a ArtifactId,
    dataset_hash: &'a ArtifactId,
    bar_count: usize,
    instrument: &'a str,
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
    source: &'a pinned_dataset::DatasetSource,
    dataset_source_sha_verified: bool,
    source_pages_rehashed: bool,
    economic_basis: &'a EconomicBasis,
    reference_capture_verified: bool,
    semantic_reexecution: &'static str,
    historical_publication_verified: bool,
    quality: PinQuality,
    trading_authority: bool,
    side_effects: PinEffects,
}

pub(super) fn result_page(
    store: &okx_research::ResearchArtifactStore,
    root: &PinResult,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    root.validate()?;
    let (verified, _) = pinned_dataset::read_direct_dataset(
        store,
        root.dataset_artifact.as_str(),
        &pinned_dataset::PinnedExpected {
            instrument: &root.instrument,
            timeframe_ms: root.timeframe_ms,
            start_ms: root.start_ms,
            end_ms: root.end_ms,
        },
        false,
        8192,
    )?;
    if root.dataset_hash.as_str() != verified.dataset_hash
        || root.bar_count != verified.bar_count
        || root.source != verified.source
    {
        return Err("PIN_DATASET_RESULT_INVALID".into());
    }
    match view {
        ResearchResultView::Summary => serde_json::to_value(PinSummary {
            root,
            view: "summary",
            economic_basis: &verified.economic_basis,
            reference_capture_verified: verified.economic_basis.reference_capture_id().is_some(),
        }),
        ResearchResultView::Export => serde_json::to_value(PinExport {
            schema: "okx.research.pinned-dataset-export/v1",
            kind: root.kind,
            view: "export",
            artifact_id: &root.artifact_id,
            dataset_artifact: &root.dataset_artifact,
            dataset_hash: &root.dataset_hash,
            bar_count: root.bar_count,
            instrument: &root.instrument,
            timeframe_ms: root.timeframe_ms,
            start_ms: root.start_ms,
            end_ms: root.end_ms,
            source: &verified.source,
            dataset_source_sha_verified: true,
            source_pages_rehashed: true,
            economic_basis: &verified.economic_basis,
            reference_capture_verified: verified.economic_basis.reference_capture_id().is_some(),
            semantic_reexecution: "not_applicable_source_publication_only",
            historical_publication_verified: false,
            quality: root.quality,
            trading_authority: false,
            side_effects: root.side_effects,
        }),
        _ => return Err("PIN_DATASET_RESULT_VIEW_UNSUPPORTED".into()),
    }
    .map_err(|_| "PIN_DATASET_RESULT_INVALID".into())
}

pub(super) fn exact_closed_grid(
    bars: &[Bar],
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), String> {
    let expected = (end_ms - start_ms) / timeframe_ms;
    if bars.len() as u64 != expected
        || bars.first().map(|bar| bar.time) != Some(start_ms)
        || bars
            .last()
            .and_then(|bar| bar.time.checked_add(timeframe_ms))
            != Some(end_ms)
    {
        return Err("PIN_DATASET_INCOMPLETE_GRID".into());
    }
    let mut previous = None;
    for bar in bars {
        if bar.time < start_ms
            || bar.time >= end_ms
            || !bar.time.is_multiple_of(timeframe_ms)
            || previous.is_some_and(|time: u64| time.checked_add(timeframe_ms) != Some(bar.time))
        {
            return Err("PIN_DATASET_INCOMPLETE_GRID".into());
        }
        if ![bar.open, bar.high, bar.low, bar.close, bar.volume]
            .iter()
            .all(|value| value.is_finite())
            || bar.open <= 0.0
            || bar.close <= 0.0
            || bar.low <= 0.0
            || bar.high < bar.low
            || bar.high < bar.open
            || bar.high < bar.close
            || bar.low > bar.open
            || bar.low > bar.close
            || bar.volume < 0.0
            || bar.funding_rate.is_some()
        {
            return Err("PIN_DATASET_INVALID_OHLCV".into());
        }
        previous = Some(bar.time);
    }
    Ok(())
}

pub(super) fn publish_closed_pages(
    store: &ResearchArtifactStore,
    bars: &[Bar],
    cancelled: &impl Fn() -> bool,
) -> Result<(Vec<ArtifactId>, String), String> {
    let mut digest = ChunkedDataHash::new(bars.len());
    let mut chunks = Vec::with_capacity(bars.len().div_ceil(4096));
    for part in bars.chunks(4096) {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        digest.update(part)?;
        chunks.push(
            ArtifactId::try_from(store.publish_evidence(&part).map_err(|e| e.to_string())?.0)
                .map_err(|e| e.to_string())?,
        );
    }
    Ok((chunks, digest.finish()?))
}

impl AnalyticsService {
    pub(super) async fn execute_pin_dataset(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_pin_dataset()?;
        let ResearchRequest::PinDataset {
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
            ..
        } = request
        else {
            return Err("INVALID_PIN_DATASET_REQUEST".into());
        };
        // A confirmed flag alone does not certify the close time of the next
        // in-flight native bar: always enforce a completed right boundary.
        let last_closed_boundary =
            jiff::Timestamp::now().as_millisecond().max(0) as u64 / timeframe_ms * timeframe_ms;
        if end_ms > last_closed_boundary {
            return Err("research.pin_dataset.range:NOT_CLOSED".into());
        }
        let (mut economic_basis, reference) = if instrument.ends_with("-SWAP") {
            let (basis, capture) = tokio::select! {
                result = self.capture_linear_basis(&instrument) => result?,
                _ = cpu_executor::cancelled(cancel.clone()) => return Err("CANCELLED".into()),
            };
            (basis, Some(capture))
        } else {
            (
                EconomicBasis::spot(SpotPair::from_instrument(&instrument)?),
                None,
            )
        };
        let bars = tokio::select! {
            result = self.sources.candles(&instrument, timeframe_ms, start_ms, end_ms, false) => result?,
            _ = cpu_executor::cancelled(cancel.clone()) => return Err("CANCELLED".into()),
        };
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                exact_closed_grid(&bars, timeframe_ms, start_ms, end_ms)?;
                let (chunks, dataset_hash) = publish_closed_pages(&store, &bars, &cancelled)?;
                if let Some(reference) = reference {
                    let (id, _) = store
                        .publish_evidence(&reference)
                        .map_err(|error| error.to_string())?;
                    economic_basis.bind_reference_capture(id)?;
                }
                let volume_unit = if economic_basis.product() == "linear_swap" {
                    "contracts"
                } else {
                    "base_asset"
                };
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let (dataset_artifact, _) = store
                    .publish_evidence(&pinned_dataset::DatasetManifest {
                        schema: pinned_dataset::DATASET_SCHEMA.into(),
                        instrument: instrument.clone(),
                        timeframe_ms,
                        start_ms,
                        end_ms,
                        bar_count: bars.len(),
                        dataset_hash: dataset_hash.clone(),
                        chunks,
                        bar_time_basis: "utc_open_ms".into(),
                        volume_unit: volume_unit.into(),
                        source: pinned_dataset::DatasetSource::candles(false),
                        economic_basis,
                    })
                    .map_err(|e| e.to_string())?;
                // A second independent reader must accept the physically
                // published pages before the idempotent job can COMPLETE.
                let (verified, _) = pinned_dataset::read_direct_dataset(
                    &store,
                    &dataset_artifact,
                    &pinned_dataset::PinnedExpected {
                        instrument: &instrument,
                        timeframe_ms,
                        start_ms,
                        end_ms,
                    },
                    false,
                    8192,
                )?;
                if verified.dataset_hash != dataset_hash || verified.bar_count != bars.len() {
                    return Err("PIN_DATASET_VERIFICATION_FAILED".into());
                }
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let dataset_artifact =
                    ArtifactId::try_from(dataset_artifact.as_str()).map_err(|e| e.to_string())?;
                let root = PinResult {
                    schema: PinSchema::V1,
                    kind: PinKind::PinnedDataset,
                    artifact_id: dataset_artifact.clone(),
                    dataset_artifact,
                    dataset_hash: ArtifactId::try_from(dataset_hash.as_str())
                        .map_err(|e| e.to_string())?,
                    bar_count: bars.len(),
                    instrument,
                    timeframe_ms,
                    start_ms,
                    end_ms,
                    source: verified.source,
                    producer,
                    historical_publication_verified: false,
                    quality: PinQuality::Partial,
                    trading_authority: false,
                    side_effects: PinEffects::ImmutableResearchEvidenceOnly,
                };
                root.validate()?;
                store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_rejects_interior_gap_ohlcv_mismatch_and_funding() {
        let mut bars = (0..30)
            .map(|i| Bar {
                time: (i + 1) * 60_000,
                open: 100.0,
                high: 105.0,
                low: 99.0,
                close: 101.0,
                volume: 12.0,
                funding_rate: None,
            })
            .collect::<Vec<_>>();
        assert!(exact_closed_grid(&bars, 60_000, 60_000, 31 * 60_000).is_ok());
        bars[10].time += 60_000;
        assert_eq!(
            exact_closed_grid(&bars, 60_000, 60_000, 31 * 60_000),
            Err("PIN_DATASET_INCOMPLETE_GRID".into())
        );
        bars[10].time -= 60_000;
        bars[10].low = 110.0;
        assert_eq!(
            exact_closed_grid(&bars, 60_000, 60_000, 31 * 60_000),
            Err("PIN_DATASET_INVALID_OHLCV".into())
        );
        bars[10].low = 99.0;
        bars[10].funding_rate = Some(0.0);
        assert_eq!(
            exact_closed_grid(&bars, 60_000, 60_000, 31 * 60_000),
            Err("PIN_DATASET_INVALID_OHLCV".into())
        );
    }
}
