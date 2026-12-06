//! One immutable, independently re-readable dated OHLCV source.
//! A current reference must have been captured before expiry; a delivery
//! capture is mandatory if the window reaches expiry. No SWAP funding.
use super::{AnalyticsService, cpu_executor, pin_dataset, pinned_dataset, result};
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    economics::futures::{
        DatedLinearContract, SettlementObservation, source::{DeliveryCapture, ReferenceCapture},
    },
    portfolio_replay::MAX_PORTFOLIO_BARS,
    strategy_registry::Bar,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::Ordering};

pub(super) const DATASET_SCHEMA: &str = "okx.research.dated-dataset/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatedWindow {
    pub reference_capture_artifact: ArtifactId,
    pub delivery_capture_artifact: Option<ArtifactId>,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatedDataset {
    schema: String,
    instrument: String,
    window: DatedWindow,
    bar_count: usize,
    dataset_hash: String,
    chunks: Vec<ArtifactId>,
}

pub struct VerifiedDatedDataset {
    pub manifest: DatedDataset,
    pub contract: DatedLinearContract,
    pub settlement: Option<SettlementObservation>,
    pub bars: Option<Vec<Bar>>,
}

impl DatedDataset {
    pub(super) fn capture_ids(&self) -> impl Iterator<Item = &ArtifactId> {
        std::iter::once(&self.window.reference_capture_artifact)
            .chain(self.window.delivery_capture_artifact.iter())
    }

    pub fn window(&self) -> &DatedWindow {
        &self.window
    }

    pub fn instrument(&self) -> &str {
        &self.instrument
    }

    pub fn bar_count(&self) -> usize {
        self.bar_count
    }

    pub fn dataset_hash(&self) -> &str {
        &self.dataset_hash
    }
}

fn checked_window(
    store: &ResearchArtifactStore,
    window: &DatedWindow,
) -> Result<(DatedLinearContract, Option<SettlementObservation>, usize), String> {
    super::sources::timeframe(window.timeframe_ms)?;
    if window.start_ms >= window.end_ms
        || !window.start_ms.is_multiple_of(window.timeframe_ms)
        || !window.end_ms.is_multiple_of(window.timeframe_ms)
    {
        return Err("FUTURES_DATASET_GRID_INVALID".into());
    }
    let count = usize::try_from((window.end_ms - window.start_ms) / window.timeframe_ms)
        .map_err(|_| "FUTURES_DATASET_GRID_INVALID")?;
    if !(1..=MAX_PORTFOLIO_BARS).contains(&count) {
        return Err("FUTURES_DATASET_BAR_LIMIT".into());
    }
    let reference = ReferenceCapture::read(store, &window.reference_capture_artifact)?;
    let contract = reference.contract()?;
    contract.validate_execution_time(window.start_ms)?;
    if window.end_ms > contract.expiry_ms() {
        return Err("FUTURES_DATASET_AFTER_EXPIRY".into());
    }
    let settlement = match (&window.delivery_capture_artifact, window.end_ms == contract.expiry_ms()) {
        (Some(id), true) => {
            let capture = DeliveryCapture::read(store, id)?;
            if capture.reference_capture_artifact() != &window.reference_capture_artifact {
                return Err("FUTURES_DATASET_DELIVERY_REFERENCE_MISMATCH".into());
            }
            Some(capture.counterfactual_settlement(store)?)
        }
        (None, false) => None,
        (None, true) => return Err("FUTURES_SETTLEMENT_REQUIRED".into()),
        (Some(_), false) => return Err("FUTURES_SETTLEMENT_OUTSIDE_GRID".into()),
    };
    Ok((contract, settlement, count))
}

/// Same page format, hash and bounded verification as existing SPOT jobs.
/// No market I/O occurs on this read path; it is also used for replay.
pub fn verify(
    store: &ResearchArtifactStore,
    id: &ArtifactId,
    collect: bool,
) -> Result<VerifiedDatedDataset, String> {
    let manifest: DatedDataset = result::read_bounded_evidence(store, id)?;
    let window = &manifest.window;
    let (contract, settlement, count) = checked_window(store, window)?;
    if manifest.schema != DATASET_SCHEMA
        || manifest.instrument != contract.instrument()
        || manifest.bar_count != count
    {
        return Err("FUTURES_DATASET_INVALID".into());
    }
    let pages = pinned_dataset::read_dataset_pages(
        store,
        &manifest.chunks,
        count,
        &pinned_dataset::PinnedExpected {
            instrument: &manifest.instrument,
            timeframe_ms: window.timeframe_ms,
            start_ms: window.start_ms,
            end_ms: window.end_ms,
        },
        None,
        collect,
        true,
    )?;
    if pages.dataset_hash != manifest.dataset_hash
        || pages.first_bar_ms != Some(window.start_ms)
        || pages.last_closed_ms != Some(window.end_ms)
    {
        return Err("FUTURES_DATASET_HASH_OR_GRID_MISMATCH".into());
    }
    Ok(VerifiedDatedDataset {
        manifest,
        contract,
        settlement,
        bars: pages.bars,
    })
}

fn publish(
    store: &ResearchArtifactStore,
    window: DatedWindow,
    bars: &[Bar],
    cancelled: &impl Fn() -> bool,
) -> Result<ArtifactId, String> {
    let (contract, _, count) = checked_window(store, &window)?;
    pin_dataset::exact_closed_grid(bars, window.timeframe_ms, window.start_ms, window.end_ms)?;
    if bars.len() != count {
        return Err("FUTURES_DATASET_GRID_INVALID".into());
    }
    let (chunks, dataset_hash) = pin_dataset::publish_closed_pages(store, bars, cancelled)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let manifest = DatedDataset {
        schema: DATASET_SCHEMA.into(),
        instrument: contract.instrument().into(),
        window,
        bar_count: count,
        dataset_hash,
        chunks,
    };
    let (id, _) = store.publish_evidence(&manifest).map_err(|error| error.to_string())?;
    let id = ArtifactId::try_from(id).map_err(|error| error.to_string())?;
    verify(store, &id, false)?;
    Ok(id)
}

impl AnalyticsService {
    /// Native source operation for the durable job dispatcher. The source
    /// identity is derived from the verified reference, not caller text.
    pub async fn pin_dated_dataset(
        &self,
        window: DatedWindow,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<ArtifactId, String> {
        let store = self.artifacts.clone();
        let checked = window.clone();
        let instrument = self.cpu.run(cancel.clone(), move |_| {
            let (contract, _, _) = checked_window(&store, &checked)?;
            Ok(contract.instrument().to_owned())
        }).await?;
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        if window.end_ms > now / window.timeframe_ms * window.timeframe_ms {
            return Err("FUTURES_DATASET_NOT_CLOSED".into());
        }
        let bars = tokio::select! {
            result = self.sources.candles(
                &instrument, window.timeframe_ms, window.start_ms, window.end_ms, false,
            ) => result?,
            _ = cpu_executor::cancelled(cancel.clone()) => return Err("CANCELLED".into()),
        };
        let store = self.artifacts.clone();
        self.cpu.run(cancel, move |token| {
            publish(&store, window, &bars, &|| token.load(Ordering::Acquire))
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EXPIRY: u64 = 1_806_048_000_000;
    const SYMBOL: &str = "BTC-USDT-270326";

    #[test]
    fn dated_source_binds_reference_delivery_and_exact_unfunded_pages() {
        let root = std::env::temp_dir().join(format!(
            "okx-dated-dataset-{}",
            std::process::id()
        ));
        let store = ResearchArtifactStore::at(&root);
        let reference = ReferenceCapture::from_response(
            SYMBOL,
            serde_json::to_vec(&json!({"code":"0","data":[{
                "instType":"FUTURES","instId":SYMBOL,"ctType":"linear",
                "ctVal":"1","ctMult":"1","ctValCcy":"BTC","settleCcy":"USDT",
                "listTime":(EXPIRY-86_400_000).to_string(),"expTime":EXPIRY.to_string(),
                "lotSz":"1"
            }]})).unwrap(),
            EXPIRY - 1000,
        ).unwrap().publish(&store).unwrap();
        let delivery = DeliveryCapture::from_response(
            &store,
            reference.clone(),
            serde_json::to_vec(&json!({"code":"0","data":[{
                "ts":EXPIRY.to_string(),"details":[{"insId":SYMBOL,"type":"delivery","px":"125"}]
            }]})).unwrap(),
            EXPIRY + 1000,
        ).unwrap().publish(&store).unwrap();
        let window = DatedWindow {
            reference_capture_artifact: reference,
            delivery_capture_artifact: Some(delivery),
            timeframe_ms: 60_000,
            start_ms: EXPIRY - 120_000,
            end_ms: EXPIRY,
        };
        let bars = [0, 1].map(|index| Bar {
            time: window.start_ms + index * 60_000,
            open: 100.0,
            high: 110.0,
            low: 90.0,
            close: 105.0,
            volume: 1.0,
            funding_rate: None,
        });
        let id = publish(&store, window.clone(), &bars, &|| false).unwrap();
        let verified = verify(&store, &id, true).unwrap();
        assert_eq!(verified.contract.instrument(), SYMBOL);
        assert_eq!(verified.manifest.bar_count(), 2);
        assert_eq!(verified.bars.unwrap().len(), 2);
        assert_eq!(verified.settlement.unwrap().quote_per_base, rust_decimal::Decimal::from(125));
        assert!(verify(&store, &id, false).unwrap().bars.is_none());
        let mut bad = window.clone();
        bad.delivery_capture_artifact = None;
        assert_eq!(publish(&store, bad, &bars, &|| false).unwrap_err(), "FUTURES_SETTLEMENT_REQUIRED");
        let mut wrong_bars = bars.clone();
        wrong_bars[0].funding_rate = Some(0.0);
        assert!(publish(&store, window.clone(), &wrong_bars, &|| false).is_err());
        assert!(publish(&store, window.clone(), &bars[1..], &|| false).is_err());
        assert_eq!(publish(&store, window, &bars, &|| true).unwrap_err(), "CANCELLED");
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
