//! P1-C3: one strictly typed, Research-owned public SPOT source capture.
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

pub(super) const PIN_RESULT_SCHEMA: &str = "okx.research.pinned-dataset-result/v1";

pub(super) fn result_page(
    store: &okx_research::ResearchArtifactStore,
    root: &Value,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    if root["schema"] != PIN_RESULT_SCHEMA
        || root["kind"] != "pinned_dataset"
        || root["trading_authority"] != false
        || root["historical_publication_verified"] != false
        || root["quality"] != "partial"
    {
        return Err("PIN_DATASET_RESULT_INVALID".into());
    }
    let artifact_id = root["dataset_artifact"]
        .as_str()
        .ok_or("PIN_DATASET_RESULT_INVALID")?;
    if root["artifact_id"] != artifact_id {
        return Err("PIN_DATASET_RESULT_INVALID".into());
    }
    let instrument = root["instrument"]
        .as_str()
        .ok_or("PIN_DATASET_RESULT_INVALID")?;
    let timeframe_ms = root["timeframe_ms"]
        .as_u64()
        .ok_or("PIN_DATASET_RESULT_INVALID")?;
    let start_ms = root["start_ms"]
        .as_u64()
        .ok_or("PIN_DATASET_RESULT_INVALID")?;
    let end_ms = root["end_ms"]
        .as_u64()
        .ok_or("PIN_DATASET_RESULT_INVALID")?;
    let verified = pinned_dataset::verify_pinned_dataset(
        store,
        artifact_id,
        &pinned_dataset::PinnedExpected {
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
        },
    )?;
    if root["dataset_hash"] != verified.dataset_hash
        || root["bar_count"].as_u64() != Some(verified.bar_count as u64)
    {
        return Err("PIN_DATASET_RESULT_INVALID".into());
    }
    let source_manifest: Value = store
        .read_evidence_json(artifact_id)
        .map_err(|_| "PIN_DATASET_RESULT_INVALID")?;
    if source_manifest["source"] != root["source"] {
        return Err("PIN_DATASET_RESULT_INVALID".into());
    }
    match view {
        ResearchResultView::Summary => {
            let mut summary = root.clone();
            summary["view"] = json!("summary");
            Ok(summary)
        }
        ResearchResultView::Export => Ok(json!({
            "schema":"okx.research.pinned-dataset-export/v1",
            "kind":"pinned_dataset",
            "view":"export",
            "artifact_id":artifact_id,
            "dataset_artifact":artifact_id,
            "dataset_hash":verified.dataset_hash,
            "bar_count":verified.bar_count,
            "instrument":instrument,
            "timeframe_ms":timeframe_ms,
            "start_ms":start_ms,
            "end_ms":end_ms,
            "source":root["source"],
            "dataset_source_sha_verified":true,
            "source_pages_rehashed":true,
            "semantic_reexecution":"not_applicable_source_publication_only",
            "historical_publication_verified":false,
            "quality":"partial",
            "trading_authority":false,
            "side_effects":"immutable_research_evidence_only",
        })),
        _ => Err("PIN_DATASET_RESULT_VIEW_UNSUPPORTED".into()),
    }
}

fn exact_closed_grid(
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
        let pair = SpotPair::from_instrument(&instrument)
            .map_err(|_| "research.pin_dataset.instrument:SPOT_REQUIRED")?;
        // A confirmed flag alone does not certify the close time of the next
        // in-flight native bar: always enforce a completed right boundary.
        let last_closed_boundary =
            jiff::Timestamp::now().as_millisecond().max(0) as u64 / timeframe_ms * timeframe_ms;
        if end_ms > last_closed_boundary {
            return Err("research.pin_dataset.range:NOT_CLOSED".into());
        }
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
                let mut digest = ChunkedDataHash::new(bars.len());
                let mut chunks = Vec::with_capacity(bars.len().div_ceil(4096));
                for part in bars.chunks(4096) {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    digest.update(part)?;
                    chunks.push(store.publish_evidence(&part).map_err(|e| e.to_string())?.0);
                }
                let dataset_hash = digest.finish()?;
                let source = json!({
                    "venue":"okx",
                    "kind":pinned_dataset::SOURCE_KIND,
                    "version":pinned_dataset::SOURCE_VERSION,
                    "availability":pinned_dataset::SOURCE_AVAILABILITY,
                });
                let economic_basis = json!({
                    "product":"spot",
                    "instrument":pair.instrument,
                    "base_asset":pair.base_asset,
                    "quote_currency":pair.quote_currency,
                    "quantity_unit":"base_asset",
                    "price_unit":"quote_currency_per_base_asset",
                    "reference_time_basis":"pair_name_only_no_reference_capture",
                    "replay_arithmetic":"f64_approximation",
                    "historical_rules_verified":false,
                    "historical_fees_verified":false,
                });
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let (dataset_artifact, _) = store
                    .publish_evidence(&json!({
                        "schema":pinned_dataset::DATASET_SCHEMA,
                        "instrument":instrument,
                        "timeframe_ms":timeframe_ms,
                        "start_ms":start_ms,
                        "end_ms":end_ms,
                        "bar_count":bars.len(),
                        "dataset_hash":dataset_hash,
                        "chunks":chunks,
                        "bar_time_basis":"utc_open_ms",
                        "volume_unit":"base_asset",
                        "source":source,
                        "economic_basis":economic_basis,
                    }))
                    .map_err(|e| e.to_string())?;
                // A second independent reader must accept the physically
                // published pages before the idempotent job can COMPLETE.
                let verified = pinned_dataset::verify_pinned_dataset(
                    &store,
                    &dataset_artifact,
                    &pinned_dataset::PinnedExpected {
                        instrument: &instrument,
                        timeframe_ms,
                        start_ms,
                        end_ms,
                    },
                )?;
                if verified.dataset_hash != dataset_hash || verified.bar_count != bars.len() {
                    return Err("PIN_DATASET_VERIFICATION_FAILED".into());
                }
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                store
                    .publish_evidence(&json!({
                        "schema":PIN_RESULT_SCHEMA,
                        "kind":"pinned_dataset",
                        "artifact_id":dataset_artifact,
                        "dataset_artifact":dataset_artifact,
                        "dataset_hash":dataset_hash,
                        "bar_count":bars.len(),
                        "instrument":instrument,
                        "timeframe_ms":timeframe_ms,
                        "start_ms":start_ms,
                        "end_ms":end_ms,
                        "source":source,
                        "producer":producer,
                        "historical_publication_verified":false,
                        "quality":"partial",
                        "trading_authority":false,
                        "side_effects":"immutable_research_evidence_only",
                    }))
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
