//! Verified, immutable OHLCV input for independent Research graph jobs.
//!
//! The preflight scans and hashes existing pages with bounded memory before
//! durable admission. After the resource lease, the same reader materializes
//! bars for the existing replay kernel. Neither path has a venue/source port.
use super::economic_basis::EconomicBasis;
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    economics::SpotPair,
    strategy_registry::{Bar, ChunkedDataHash, Mechanics},
};
use serde::Deserialize;
#[cfg(test)]
use serde_json::Value;
use std::sync::Arc;

pub(super) const DATASET_SCHEMA: &str = "okx.research.dataset/398.2";
pub(super) const SOURCE_KIND: &str = "confirmed_closed_candles";
pub(super) const SOURCE_VERSION: &str = "okx.public.candles/v1";
pub(super) const SOURCE_AVAILABILITY: &str = "closed_bar_confirmed_publication_time_unverified";

#[derive(Debug, Clone, Copy)]
pub(super) struct PinnedExpected<'a> {
    pub instrument: &'a str,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone)]
pub(super) struct PinnedMetadata {
    pub dataset_id: String,
    pub dataset_hash: String,
    pub bar_count: usize,
    pub economic_basis: EconomicBasis,
    pub mechanics: Mechanics,
    pub source: DatasetSource,
}

#[derive(Debug, Clone)]
pub(super) struct PinnedDataset {
    pub bars: Arc<Vec<Bar>>,
    pub metadata: PinnedMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DatasetSource {
    pub(super) venue: String,
    pub(super) kind: String,
    pub(super) version: String,
    pub(super) availability: String,
}

#[derive(Debug, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DatasetManifest {
    pub(super) schema: String,
    pub(super) instrument: String,
    pub(super) timeframe_ms: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) bar_count: usize,
    pub(super) dataset_hash: String,
    pub(super) chunks: Vec<ArtifactId>,
    pub(super) bar_time_basis: String,
    pub(super) volume_unit: String,
    pub(super) source: DatasetSource,
    pub(super) economic_basis: EconomicBasis,
}

impl DatasetSource {
    pub(super) fn candles(observed_funding: bool) -> Self {
        Self {
            venue: "okx".into(),
            kind: if observed_funding {
                "closed_candles_with_observed_funding_projection"
            } else {
                SOURCE_KIND
            }
            .into(),
            version: SOURCE_VERSION.into(),
            availability: SOURCE_AVAILABILITY.into(),
        }
    }
}

/// Shared verifier for the historic export path and the strict pinned input.
/// `collect=false` holds at most one 4096-bar page in memory.
pub(super) struct DatasetPages {
    pub bars: Option<Vec<Bar>>,
    pub dataset_hash: String,
    pub bar_count: usize,
    pub pages: usize,
    pub first_bar_ms: Option<u64>,
    pub last_closed_ms: Option<u64>,
}

fn read_dataset_manifest(
    store: &ResearchArtifactStore,
    id: &str,
    allow_linear: bool,
) -> Result<DatasetManifest, String> {
    let id = ArtifactId::try_from(id).map_err(|_| "PINNED_DATASET_INVALID")?;
    let bytes = store
        .read_evidence_bounded(&id, 8 * 1024 * 1024)
        .map_err(|error| match error {
            okx_research::ResearchError::Io(ref source)
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                "PINNED_DATASET_UNAVAILABLE".to_owned()
            }
            _ => "PINNED_DATASET_INVALID".to_owned(),
        })?;
    // Inspect only the discriminator of historical or foreign roots. The
    // authoritative body is decoded directly from verified immutable bytes.
    #[derive(Deserialize)]
    struct Header {
        schema: Option<String>,
        economic_basis: Option<ProductHeader>,
    }
    #[derive(Deserialize)]
    struct ProductHeader {
        product: Option<String>,
    }
    let header: Header = serde_json::from_slice(&bytes).map_err(|_| "PINNED_DATASET_INVALID")?;
    let product = header
        .economic_basis
        .as_ref()
        .and_then(|basis| basis.product.as_deref());
    if header.schema.as_deref() != Some(DATASET_SCHEMA)
        || !(product == Some("spot") || (allow_linear && product == Some("linear_swap")))
    {
        return Err("PINNED_DATASET_UNVERIFIED".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "PINNED_DATASET_INVALID".into())
}

pub(super) fn read_dataset_pages(
    store: &ResearchArtifactStore,
    refs: &[ArtifactId],
    expected_bars: usize,
    window: &PinnedExpected<'_>,
    funding_projection: Option<&[Option<f64>]>,
    collect: bool,
    strict_unfunded_ohlcv: bool,
) -> Result<DatasetPages, String> {
    let PinnedExpected {
        timeframe_ms,
        start_ms,
        end_ms,
        ..
    } = *window;
    if expected_bars == 0 || expected_bars > 1_000_000 || timeframe_ms == 0 || start_ms >= end_ms {
        return Err("DATASET_COUNT_OR_RANGE_INVALID".into());
    }
    if funding_projection.is_some_and(|rates| rates.len() != expected_bars) {
        return Err("EXPERIMENT_FUNDING_BAR_MISMATCH".into());
    }
    if refs.len() != expected_bars.div_ceil(4096) {
        return Err("DATASET_PAGE_COUNT_MISMATCH".into());
    }
    let mut hash = ChunkedDataHash::new(expected_bars);
    let mut all = collect.then(|| Vec::with_capacity(expected_bars));
    let mut previous: Option<u64> = None;
    let mut first = None;
    let mut count = 0usize;
    for (index, reference) in refs.iter().enumerate() {
        let bytes = store
            .read_evidence_bounded(reference, 8 * 1024 * 1024)
            .map_err(|error| match error {
                okx_research::ResearchError::Io(ref source)
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    "DATASET_ARTIFACT_NOT_FOUND".to_owned()
                }
                _ => "DATASET_ARTIFACT_CORRUPT".to_owned(),
            })?;
        let bars: Vec<Bar> =
            serde_json::from_slice(&bytes).map_err(|_| "DATASET_ARTIFACT_CORRUPT")?;
        if bars.is_empty() || bars.len() > 4096 || (index + 1 < refs.len() && bars.len() != 4096) {
            return Err("DATASET_PAGE_SIZE_INVALID".into());
        }
        for bar in &bars {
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
                || (strict_unfunded_ohlcv && bar.funding_rate.is_some())
            {
                return Err("DATASET_OHLCV_INVALID".into());
            }
            if bar.time < start_ms
                || bar.time >= end_ms
                || !bar.time.is_multiple_of(timeframe_ms)
                || previous.is_some_and(|t| t.checked_add(timeframe_ms) != Some(bar.time))
            {
                return Err("DATASET_TIME_GRID_MISMATCH".into());
            }
            if let Some(rates) = funding_projection
                && bar.funding_rate
                    != rates
                        .get(count)
                        .map(|rate| Some(rate.unwrap_or(0.0)))
                        .unwrap_or(None)
            {
                return Err("EXPERIMENT_FUNDING_BAR_MISMATCH".into());
            }
            first.get_or_insert(bar.time);
            previous = Some(bar.time);
            count += 1;
        }
        hash.update(&bars)?;
        if let Some(all) = &mut all {
            all.extend(bars);
        }
    }
    if count != expected_bars {
        return Err("DATASET_PAGE_SIZE_INVALID".into());
    }
    Ok(DatasetPages {
        bars: all,
        dataset_hash: hash.finish()?,
        bar_count: count,
        pages: refs.len(),
        first_bar_ms: first,
        last_closed_ms: previous.and_then(|time| time.checked_add(timeframe_ms)),
    })
}

/// No unverified legacy manifest can become an executable pinned source.
pub(super) fn verify_pinned_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
) -> Result<PinnedMetadata, String> {
    let (metadata, _) = checked_dataset(store, artifact_id, expected, false)?;
    Ok(metadata)
}

pub(super) fn load_pinned_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
) -> Result<PinnedDataset, String> {
    let (metadata, bars) = checked_dataset(store, artifact_id, expected, true)?;
    Ok(PinnedDataset {
        bars: Arc::new(bars.ok_or("PINNED_DATASET_INVALID")?),
        metadata,
    })
}

/// Check the same graph-specific bound before materializing any dataset.
pub(super) fn verify_pinned_graph_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
    max_bars: usize,
) -> Result<PinnedMetadata, String> {
    if !(1..=10_000).contains(&max_bars) {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    let (metadata, _) =
        checked_dataset_with_limit(store, artifact_id, expected, false, Some(max_bars), false)?;
    Ok(metadata)
}

/// Historical graph replay accepts only a bounded, cryptographically verified
/// SPOT snapshot. Reject the manifest bar count before loading any bar pages.
/// The legacy pinned loader keeps its original limits and error contract.
pub(super) fn load_pinned_graph_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
    max_bars: usize,
) -> Result<PinnedDataset, String> {
    if !(1..=10_000).contains(&max_bars) {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    let (metadata, bars) =
        checked_dataset_with_limit(store, artifact_id, expected, true, Some(max_bars), false)?;
    Ok(PinnedDataset {
        bars: Arc::new(bars.ok_or("PINNED_DATASET_INVALID")?),
        metadata,
    })
}

fn checked_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
    collect: bool,
) -> Result<(PinnedMetadata, Option<Vec<Bar>>), String> {
    checked_dataset_with_limit(store, artifact_id, expected, collect, None, false)
}

/// Direct analytical input: the exact same SHA page verifier, but a SWAP
/// manifest must own a verified reference capture and contain raw OHLCV only.
pub(super) fn read_direct_dataset(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
    collect: bool,
    max_bars: usize,
) -> Result<(PinnedMetadata, Option<Vec<Bar>>), String> {
    if !(1..=10_000).contains(&max_bars) {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    checked_dataset_with_limit(store, artifact_id, expected, collect, Some(max_bars), true)
}

fn checked_dataset_with_limit(
    store: &ResearchArtifactStore,
    artifact_id: &str,
    expected: &PinnedExpected<'_>,
    collect: bool,
    max_bars: Option<usize>,
    allow_linear: bool,
) -> Result<(PinnedMetadata, Option<Vec<Bar>>), String> {
    let typed = read_dataset_manifest(store, artifact_id, allow_linear)?;
    if typed.schema != DATASET_SCHEMA
        || typed.instrument != expected.instrument
        || typed.timeframe_ms != expected.timeframe_ms
        || typed.start_ms != expected.start_ms
        || typed.end_ms != expected.end_ms
    {
        return Err("PINNED_DATASET_MISMATCH".into());
    }
    let source = &typed.source;
    let basis = &typed.economic_basis;
    if source.venue != "okx"
        || source.kind != SOURCE_KIND
        || source.version != SOURCE_VERSION
        || source.availability != SOURCE_AVAILABILITY
        || typed.bar_time_basis != "utc_open_ms"
    {
        return Err("PINNED_DATASET_UNVERIFIED".into());
    }
    let mechanics = match basis {
        EconomicBasis::Spot(_) => {
            let pair = SpotPair::from_instrument(expected.instrument)
                .map_err(|_| "PINNED_DATASET_UNVERIFIED")?;
            if typed.volume_unit != "base_asset" || basis != &EconomicBasis::spot(pair) {
                return Err("PINNED_DATASET_UNVERIFIED".into());
            }
            Mechanics::Spot
        }
        EconomicBasis::LinearSwap(_) if allow_linear => {
            if typed.volume_unit != "contracts" || basis.funding_evidence()?.is_some() {
                return Err("PINNED_DATASET_UNVERIFIED".into());
            }
            basis.validate_experiment(expected.instrument)?;
            let id = basis
                .reference_capture_id()
                .ok_or("PINNED_DATASET_UNVERIFIED")?;
            let capture: super::economic_basis::ReferenceCapture =
                super::result::read_bounded_evidence(store, id)?;
            basis.verify_reference_capture(&capture)?;
            let raw = crate::independent_source::decode_swap_reference(
                &capture.raw_body,
                expected.instrument,
            )?;
            if raw.contract_type != capture.contract_type
                || raw.contract_value != capture.contract_value
                || raw.contract_value_currency != capture.contract_value_currency
                || raw.settle_currency != capture.settle_currency
            {
                return Err("EXPERIMENT_PROVENANCE_MISMATCH".into());
            }
            Mechanics::Linear {
                contract_multiplier: basis.linear_contract()?.multiplier_f64()?,
            }
        }
        _ => return Err("PINNED_DATASET_UNVERIFIED".into()),
    };
    let count = typed.bar_count;
    if max_bars.is_some_and(|max| count > max) {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    if typed.chunks.is_empty() {
        return Err("PINNED_DATASET_INVALID".into());
    }
    let pages = read_dataset_pages(store, &typed.chunks, count, expected, None, collect, true)
        .map_err(pinned_error)?;
    if typed.dataset_hash != pages.dataset_hash || typed.chunks.len() != pages.pages {
        return Err("PINNED_DATASET_INVALID".into());
    }
    let expected_first = expected
        .start_ms
        .div_ceil(expected.timeframe_ms)
        .checked_mul(expected.timeframe_ms)
        .ok_or("PINNED_DATASET_INVALID")?;
    let expected_last_closed = (expected.end_ms / expected.timeframe_ms)
        .checked_mul(expected.timeframe_ms)
        .ok_or("PINNED_DATASET_INVALID")?;
    if pages.first_bar_ms != Some(expected_first)
        || pages
            .last_closed_ms
            .is_none_or(|last| last < expected_last_closed)
    {
        return Err("PINNED_DATASET_MISMATCH".into());
    }
    Ok((
        PinnedMetadata {
            dataset_id: artifact_id.into(),
            dataset_hash: pages.dataset_hash,
            bar_count: pages.bar_count,
            economic_basis: basis.clone(),
            mechanics,
            source: source.clone(),
        },
        pages.bars,
    ))
}

fn pinned_error(error: String) -> String {
    if error == "DATASET_ARTIFACT_NOT_FOUND" {
        "PINNED_DATASET_UNAVAILABLE".into()
    } else {
        "PINNED_DATASET_INVALID".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn expected() -> PinnedExpected<'static> {
        PinnedExpected {
            instrument: "BTC-USDT",
            timeframe_ms: 60_000,
            start_ms: 60_000,
            end_ms: 240_000,
        }
    }

    fn closed_bars() -> Vec<Bar> {
        (1_u32..=3)
            .map(|i| {
                let price = 100.0 + f64::from(i);
                Bar {
                    time: u64::from(i) * 60_000,
                    open: price,
                    high: price + 1.0,
                    low: price - 1.0,
                    close: price + 0.5,
                    volume: 12.0,
                    funding_rate: None,
                }
            })
            .collect()
    }

    fn manifest_for(bars: &[Bar], page_id: String) -> Value {
        let mut hash = ChunkedDataHash::new(bars.len());
        hash.update(bars).unwrap();
        json!({
            "schema":DATASET_SCHEMA,
            "instrument":"BTC-USDT",
            "timeframe_ms":60_000,
            "start_ms":60_000,
            "end_ms":240_000,
            "bar_count":bars.len(),
            "dataset_hash":hash.finish().unwrap(),
            "chunks":[page_id],
            "bar_time_basis":"utc_open_ms",
            "volume_unit":"base_asset",
            "source":{
                "venue":"okx",
                "kind":SOURCE_KIND,
                "version":SOURCE_VERSION,
                "availability":SOURCE_AVAILABILITY
            },
            "economic_basis":{
                "product":"spot",
                "instrument":"BTC-USDT",
                "base_asset":"BTC",
                "quote_currency":"USDT",
                "quantity_unit":"base_asset",
                "price_unit":"quote_currency_per_base_asset",
                "reference_time_basis":"pair_name_only_no_reference_capture",
                "replay_arithmetic":"f64_approximation",
                "historical_rules_verified":false,
                "historical_fees_verified":false
            }
        })
    }

    #[test]
    fn verifies_before_loading_and_reuses_exact_immutable_rows() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let bars = closed_bars();
        let (chunk_id, _) = store.publish_evidence(&bars).unwrap();
        let manifest = manifest_for(&bars, chunk_id);
        let (id, _) = store.publish_evidence(&manifest).unwrap();

        let verified = verify_pinned_dataset(&store, &id, &expected()).unwrap();
        assert_eq!(verified.bar_count, 3);
        assert_eq!(verified.dataset_id, id);
        assert_eq!(
            verified.dataset_hash.as_str(),
            manifest["dataset_hash"].as_str().unwrap()
        );

        let loaded = load_pinned_dataset(&store, &id, &expected()).unwrap();
        assert_eq!(loaded.bars.len(), 3);
        assert_eq!(loaded.metadata.dataset_hash, verified.dataset_hash);
        assert_eq!(loaded.bars[0].time, 60_000);
        assert!(matches!(loaded.metadata.mechanics, Mechanics::Spot));
    }

    #[test]
    fn rejects_unverified_legacy_source_basis_and_product() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let bars = closed_bars();
        let (chunk_id, _) = store.publish_evidence(&bars).unwrap();
        let mut manifest = manifest_for(&bars, chunk_id);

        manifest["schema"] = json!("okx.research.dataset/398.1");
        let (legacy, _) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(
            verify_pinned_dataset(&store, &legacy, &expected()).unwrap_err(),
            "PINNED_DATASET_UNVERIFIED"
        );
        manifest["schema"] = json!(DATASET_SCHEMA);
        manifest["source"]["availability"] = json!("unknown");
        let (unverified, _) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(
            verify_pinned_dataset(&store, &unverified, &expected()).unwrap_err(),
            "PINNED_DATASET_UNVERIFIED"
        );
        manifest["source"]["availability"] = json!(SOURCE_AVAILABILITY);
        manifest["economic_basis"]["quote_currency"] = json!("BTC");
        let (wrong_quote, _) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(
            verify_pinned_dataset(&store, &wrong_quote, &expected()).unwrap_err(),
            "PINNED_DATASET_UNVERIFIED"
        );
    }

    #[test]
    fn rejects_request_mismatch_unavailable_and_corrupted_pages() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let bars = closed_bars();
        let (chunk_id, chunk_path) = store.publish_evidence(&bars).unwrap();
        let manifest = manifest_for(&bars, chunk_id);
        let (id, _) = store.publish_evidence(&manifest).unwrap();
        let wrong = PinnedExpected {
            instrument: "ETH-USDT",
            ..expected()
        };
        assert_eq!(
            verify_pinned_dataset(&store, &id, &wrong).unwrap_err(),
            "PINNED_DATASET_MISMATCH"
        );
        let missing = format!("sha256:{}", "a".repeat(64));
        assert_eq!(
            verify_pinned_dataset(&store, &missing, &expected()).unwrap_err(),
            "PINNED_DATASET_UNAVAILABLE"
        );
        std::fs::write(&chunk_path, b"tampered").unwrap();
        assert_eq!(
            verify_pinned_dataset(&store, &id, &expected()).unwrap_err(),
            "PINNED_DATASET_INVALID"
        );
    }

    #[test]
    fn preflight_checks_ohlcv_without_materializing_all_bars() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let mut bars = closed_bars();
        bars[1].funding_rate = Some(0.0);
        let (chunk_id, _) = store.publish_evidence(&bars).unwrap();
        let manifest = manifest_for(&bars, chunk_id);
        let (id, _) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(
            verify_pinned_dataset(&store, &id, &expected()).unwrap_err(),
            "PINNED_DATASET_INVALID"
        );
    }

    #[test]
    fn graph_loader_rejects_oversized_manifest_before_materializing_pages() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let bars = closed_bars();
        // The page is intentionally unavailable. A missing-page read would be
        // PINNED_DATASET_UNAVAILABLE; the typed manifest cap must fire first.
        let missing_page = format!("sha256:{}", "a".repeat(64));
        let mut manifest = manifest_for(&bars, missing_page);
        manifest["bar_count"] = json!(10_001);
        let (id, _) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(
            load_pinned_graph_dataset(&store, &id, &expected(), 10_000).unwrap_err(),
            "PINNED_GRAPH_BARS_LIMIT"
        );
        assert_eq!(
            load_pinned_graph_dataset(&store, &id, &expected(), 0).unwrap_err(),
            "PINNED_GRAPH_BARS_LIMIT"
        );
        assert_eq!(
            load_pinned_graph_dataset(&store, &id, &expected(), 10_001).unwrap_err(),
            "PINNED_GRAPH_BARS_LIMIT"
        );
    }

    #[test]
    fn graph_loader_preserves_spot_immutable_evidence_and_sha_verification() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let bars = closed_bars();
        let (chunk_id, chunk_path) = store.publish_evidence(&bars).unwrap();
        let manifest = manifest_for(&bars, chunk_id.clone());
        let (id, _) = store.publish_evidence(&manifest).unwrap();

        assert_eq!(
            load_pinned_graph_dataset(&store, &id, &expected(), 2).unwrap_err(),
            "PINNED_GRAPH_BARS_LIMIT"
        );
        let graph = load_pinned_graph_dataset(&store, &id, &expected(), 3).unwrap();
        let original = load_pinned_dataset(&store, &id, &expected()).unwrap();
        assert_eq!(graph.metadata.dataset_id, original.metadata.dataset_id);
        assert_eq!(graph.metadata.dataset_hash, original.metadata.dataset_hash);
        assert_eq!(graph.bars.len(), original.bars.len());
        assert!(matches!(graph.metadata.mechanics, Mechanics::Spot));
        assert_eq!(graph.metadata.economic_basis.product(), "spot");
        assert_eq!(graph.bars[0].close, original.bars[0].close);

        let mut swap_manifest = manifest_for(&bars, chunk_id);
        swap_manifest["economic_basis"]["product"] = json!("swap");
        let (swap_id, _) = store.publish_evidence(&swap_manifest).unwrap();
        assert_eq!(
            load_pinned_graph_dataset(&store, &swap_id, &expected(), 3).unwrap_err(),
            "PINNED_DATASET_UNVERIFIED"
        );

        std::fs::write(&chunk_path, b"tampered").unwrap();
        assert_eq!(
            load_pinned_graph_dataset(&store, &id, &expected(), 3).unwrap_err(),
            "PINNED_DATASET_INVALID"
        );
        // Already verified in-memory rows stay immutable despite disk tampering.
        assert_eq!(graph.bars[0].close, original.bars[0].close);
    }
}
