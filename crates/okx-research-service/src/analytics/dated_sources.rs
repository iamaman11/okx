//! One immutable, independently re-readable dated OHLCV source.
//! A current reference must have been captured before expiry; a delivery
//! capture is mandatory if the window reaches expiry. No SWAP funding.
use super::{AnalyticsService, cpu_executor, pin_dataset, pinned_dataset, result};
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    economics::futures::{
        DatedLinearContract, SettlementObservation,
        source::{DeliveryCapture, ReferenceCapture},
    },
    portfolio_replay::MAX_PORTFOLIO_BARS,
    strategy_registry::Bar,
};
use okx_research_protocol::analytics::{DatedSourceOperation, ResearchRequest, ResearchResultView};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
    let settlement = match (
        &window.delivery_capture_artifact,
        window.end_ms == contract.expiry_ms(),
    ) {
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
    let manifest: DatedDataset = result::read_analytical_source(store, id)?;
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
    let (id, _) = store
        .publish_evidence(&manifest)
        .map_err(|error| error.to_string())?;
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
        let instrument = self
            .cpu
            .run(cancel.clone(), move |_| {
                let (contract, _, _) = checked_window(&store, &checked)?;
                Ok(contract.instrument().to_owned())
            })
            .await?;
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
        self.cpu
            .run(cancel, move |token| {
                publish(&store, window, &bars, &|| token.load(Ordering::Acquire))
            })
            .await
    }
}

const RESULT_SCHEMA: &str = "okx.research.dated-source-result/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SourceKind {
    Reference,
    Delivery,
    Dataset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceRoot {
    schema: String,
    kind: String,
    source_kind: SourceKind,
    source_artifact: ArtifactId,
    instrument: String,
    historical_publication_verified: bool,
    trading_authority: bool,
}

impl SourceRoot {
    pub(super) fn artifact_id(&self) -> &ArtifactId {
        &self.source_artifact
    }

    pub(super) fn validate(&self, store: &ResearchArtifactStore) -> Result<(), String> {
        if self.schema != RESULT_SCHEMA
            || self.kind != "dated_source"
            || self.historical_publication_verified
            || self.trading_authority
        {
            return Err("FUTURES_SOURCE_RESULT_INVALID".into());
        }
        let instrument = match self.source_kind {
            SourceKind::Reference => ReferenceCapture::read(store, &self.source_artifact)?
                .contract()?
                .instrument()
                .to_owned(),
            SourceKind::Delivery => DeliveryCapture::read(store, &self.source_artifact)?
                .verify(store)?
                .instrument()
                .to_owned(),
            SourceKind::Dataset => verify(store, &self.source_artifact, false)?
                .contract
                .instrument()
                .to_owned(),
        };
        if instrument != self.instrument {
            return Err("FUTURES_SOURCE_RESULT_INVALID".into());
        }
        Ok(())
    }
}

pub(super) fn capabilities() -> Value {
    json!({
        "action":"dated_source","mcp_tool":"research.dated_source",
        "result_schema":RESULT_SCHEMA,
        "dataset_schema":DATASET_SCHEMA,
        "operations":["reference","delivery","dataset"],
        "products":["linear_futures"],
        "max_bars":MAX_PORTFOLIO_BARS,
        "result_identity":"source_artifact",
        "available_result_views":["summary","export"],
        "historical_publication_verified":false,
        "trading_authority":false
    })
}

pub(super) fn result_page(
    store: &ResearchArtifactStore,
    root: &SourceRoot,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    root.validate(store)?;
    let view = match view {
        ResearchResultView::Summary => "summary",
        ResearchResultView::Export => "export",
        _ => return Err("FUTURES_SOURCE_RESULT_VIEW_UNSUPPORTED".into()),
    };
    Ok(json!({
        "schema":RESULT_SCHEMA,"kind":"dated_source","view":view,
        "source_kind":root.source_kind,"source_artifact":root.source_artifact,
        "instrument":root.instrument,"source_sha_verified":true,
        "historical_publication_verified":false,"trading_authority":false,
        "quality":"partial","semantic_reexecution":"not_applicable_source_capture_only"
    }))
}

fn artifact(value: &str) -> Result<ArtifactId, String> {
    ArtifactId::try_from(value).map_err(|error| error.to_string())
}

fn window(operation: &DatedSourceOperation) -> Result<DatedWindow, String> {
    let DatedSourceOperation::Dataset {
        reference_capture_artifact,
        delivery_capture_artifact,
        timeframe_ms,
        start_ms,
        end_ms,
    } = operation
    else {
        return Err("INVALID_DATED_SOURCE_REQUEST".into());
    };
    Ok(DatedWindow {
        reference_capture_artifact: artifact(reference_capture_artifact)?,
        delivery_capture_artifact: delivery_capture_artifact
            .as_deref()
            .map(artifact)
            .transpose()?,
        timeframe_ms: *timeframe_ms,
        start_ms: *start_ms,
        end_ms: *end_ms,
    })
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    operation: &DatedSourceOperation,
) -> Result<(), String> {
    let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    match operation {
        DatedSourceOperation::Reference { .. } => {}
        DatedSourceOperation::Delivery {
            reference_capture_artifact,
        } => {
            let contract = ReferenceCapture::read(store, &artifact(reference_capture_artifact)?)?
                .contract()?;
            if now < contract.expiry_ms() {
                return Err("FUTURES_SETTLEMENT_NOT_AVAILABLE".into());
            }
        }
        DatedSourceOperation::Dataset { .. } => {
            let window = window(operation)?;
            checked_window(store, &window)?;
            if window.end_ms > now / window.timeframe_ms * window.timeframe_ms {
                return Err("FUTURES_DATASET_NOT_CLOSED".into());
            }
        }
    }
    Ok(())
}

impl AnalyticsService {
    pub(super) async fn execute_dated_source(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_dated_source()?;
        let ResearchRequest::DatedSource { operation, .. } = request else {
            return Err("INVALID_DATED_SOURCE_REQUEST".into());
        };
        let (source_kind, source_artifact) = match &operation {
            DatedSourceOperation::Reference { instrument } => {
                let id = tokio::select! {
                    value = self.sources.bootstrap.capture_dated_reference(&self.artifacts, instrument) => value?,
                    _ = cpu_executor::cancelled(cancel.clone()) => return Err("CANCELLED".into()),
                };
                (SourceKind::Reference, id)
            }
            DatedSourceOperation::Delivery {
                reference_capture_artifact,
            } => {
                let reference_id = artifact(reference_capture_artifact)?;
                let id = tokio::select! {
                    value = self.sources.bootstrap.capture_dated_delivery(&self.artifacts, reference_id) => value?,
                    _ = cpu_executor::cancelled(cancel.clone()) => return Err("CANCELLED".into()),
                };
                (SourceKind::Delivery, id)
            }
            DatedSourceOperation::Dataset { .. } => {
                let id = self
                    .pin_dated_dataset(window(&operation)?, cancel.clone())
                    .await?;
                (SourceKind::Dataset, id)
            }
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |token| {
                let instrument = match source_kind {
                    SourceKind::Reference => ReferenceCapture::read(&store, &source_artifact)?
                        .contract()?
                        .instrument()
                        .to_owned(),
                    SourceKind::Delivery => DeliveryCapture::read(&store, &source_artifact)?
                        .verify(&store)?
                        .instrument()
                        .to_owned(),
                    SourceKind::Dataset => verify(&store, &source_artifact, false)?
                        .contract
                        .instrument()
                        .to_owned(),
                };
                let root = SourceRoot {
                    schema: RESULT_SCHEMA.into(),
                    kind: "dated_source".into(),
                    source_kind,
                    source_artifact,
                    instrument,
                    historical_publication_verified: false,
                    trading_authority: false,
                };
                root.validate(&store)?;
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                store
                    .publish_evidence(&root)
                    .map(|(id, _)| id)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EXPIRY: u64 = 1_806_048_000_000;
    const SYMBOL: &str = "BTC-USD_UM-270326";

    #[tokio::test]
    async fn dated_portfolio_job_settles_expiry_and_replays_immutable_sources() {
        use super::super::{artifact_job_fixtures::service, joint_graph_tests::completed};
        use rust_decimal::Decimal;

        let (root, service) = service();
        let store = &service.artifacts;
        let reference = ReferenceCapture::from_response(
            SYMBOL,
            serde_json::to_vec(&json!({"code":"0","data":[{
                "instType":"FUTURES","instId":SYMBOL,"ctType":"linear",
                "instFamily":"BTC-USD_UM","uly":"BTC-USD","ruleType":"normal",
                "ctVal":"0.01","ctMult":"1","ctValCcy":"BTC","settleCcy":"USD",
                "listTime":(EXPIRY-86_400_000).to_string(),"expTime":EXPIRY.to_string(),
                "lotSz":"1"
            }]}))
            .unwrap(),
            EXPIRY - 1000,
        )
        .unwrap()
        .publish(store)
        .unwrap();
        let delivery = DeliveryCapture::from_response(
            store,
            reference.clone(),
            serde_json::to_vec(&json!({"code":"0","data":[{
                "ts":EXPIRY.to_string(),"details":[{"insId":SYMBOL,"type":"delivery","px":"125"}]
            }]}))
            .unwrap(),
            EXPIRY + 1000,
        )
        .unwrap()
        .publish(store)
        .unwrap();
        let start = EXPIRY - 720_000;
        let window = DatedWindow {
            reference_capture_artifact: reference.clone(),
            delivery_capture_artifact: Some(delivery.clone()),
            timeframe_ms: 60_000,
            start_ms: start,
            end_ms: EXPIRY,
        };
        let bars = (0..12)
            .map(|index| Bar {
                time: start + index * 60_000,
                open: 100.0,
                high: 110.0,
                low: 90.0,
                close: 105.0,
                volume: 1.0,
                funding_rate: None,
            })
            .collect::<Vec<_>>();
        let dataset = publish(store, window, &bars, &|| false).unwrap();
        let analytical_port = okx_research_protocol::analytics::JointPinnedPort {
            instrument: SYMBOL.into(),
            timeframe_ms: 60_000,
            start_ms: start,
            end_ms: EXPIRY,
            artifact_id: dataset.as_str().into(),
        };
        super::super::graph_sources::verify(store, &analytical_port).unwrap();
        let (source, closed) = super::super::graph_sources::load(store, &analytical_port).unwrap();
        assert!(source.matches(&analytical_port));
        assert_eq!(closed.len(), 12);
        assert!(closed.iter().all(|bar| bar.close == Some(105.0)));
        let wrong_product = okx_research_protocol::analytics::JointPinnedPort {
            instrument: "BTC-USDT-SWAP".into(),
            ..analytical_port.clone()
        };
        assert!(super::super::graph_sources::verify(store, &wrong_product).is_err());
        let event_request: ResearchRequest = serde_json::from_value(json!({
            "action":"event_study","idempotency_key":"dated-event-fixture",
            "data_mode":"counterfactual","dataset":analytical_port,
            "study":{"version":"okx.research.event-study/v1","horizon_bars":1,
                "graph":{"version":"okx.market.composition/v1","steps":[
                    {"id":"ret","op":"returns_series","input":"close"},
                    {"id":"event","op":"greater_than","input":"ret","threshold":-1}
                ],"result_steps":["event"]}}
        }))
        .unwrap();
        assert!(event_request.valid());
        let (event_job, event_artifact) = completed(&service, event_request).await;
        let event_export = service
            .research(ResearchRequest::Result {
                job_id: event_job,
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(event_export["summary"]["events"]["confirmed"], 10);
        assert_eq!(
            event_export["integrity"]["semantic_reexecution_verified"],
            true
        );
        let mut event_reachable = std::collections::BTreeSet::new();
        service
            .artifact_graph(&event_artifact, &mut event_reachable)
            .unwrap();
        for id in [&dataset, &reference, &delivery] {
            assert!(event_reachable.contains(id.as_str()));
        }
        let request: ResearchRequest = serde_json::from_value(json!({
            "action":"dated_backtest","idempotency_key":"dated-portfolio-fixture",
            "data_mode":"counterfactual","study":{
                "version":okx_research_protocol::analytics::DATED_STUDY_VERSION,
                "capital":{"currency":"USD","amount":"1000"},
                "start_ms":start,"end_ms":EXPIRY,"timeframe_ms":60000,
                "train_end_closed_ms":start+360000,
                "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,
                    "funding_mode":"zero_assumption"},
                "dated_legs":[{"instrument":SYMBOL,"dataset_artifact":dataset.as_str(),
                    "start_ms":start,"end_ms":EXPIRY,
                    "graph":{"version":"okx.market.composition/v1","steps":[
                        {"id":"ret","op":"returns_series","input":"close"},
                        {"id":"event","op":"greater_than","input":"ret","threshold":0}
                    ],"result_steps":["event"]},
                    "on_true_contracts":"100","on_false_contracts":"100",
                    "initial_margin_bps":2000,"maintenance_margin_bps":1000,
                    "settlement_fee_bps":100}],
                "swap_legs":[],"spot_legs":[]
            }
        }))
        .unwrap();
        assert!(request.valid());
        let mut wrong_currency = serde_json::to_value(&request).unwrap();
        wrong_currency["study"]["capital"]["currency"] = json!("USDT");
        let wrong_currency: ResearchRequest = serde_json::from_value(wrong_currency).unwrap();
        assert!(!wrong_currency.valid());
        let (job, artifact) = completed(&service, request.clone()).await;
        let mut cursor = None;
        let mut rows = Vec::new();
        loop {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor,
                    limit: 3,
                    view: ResearchResultView::Summary,
                })
                .await
                .unwrap();
            assert_eq!(page["schema"], "okx.research.dated-result/v1");
            assert_eq!(page["trading_authority"], false);
            assert_eq!(page["historical_publication_verified"], false);
            rows.extend(page["rows"].as_array().unwrap().iter().cloned());
            cursor = page["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                assert_eq!(rows.len() as u64, page["total_rows"].as_u64().unwrap());
                break;
            }
            assert!(rows.len() < 30);
        }
        let amount = |value: &Value| serde_json::from_value::<Decimal>(value.clone()).unwrap();
        assert_eq!(rows[0]["kind"], "phase");
        assert_eq!(rows[1]["kind"], "phase");
        assert_eq!(
            amount(&rows[1]["summary"]["initial_cash"]),
            Decimal::from(1000)
        );
        // Independent arithmetic: 100 contracts of 0.01 BTC entered at 100, delivered
        // at 125, minus 1% of the 125 delivery notional.
        assert_eq!(
            amount(&rows[1]["summary"]["final_equity"]),
            Decimal::new(102375, 2)
        );
        let expiries = rows
            .iter()
            .filter(|row| row["kind"] == "expiry")
            .collect::<Vec<_>>();
        assert_eq!(expiries.len(), 1);
        assert_eq!(expiries[0]["phase"], 1);
        assert_eq!(expiries[0]["value"]["expiry_ms"], EXPIRY);
        assert_eq!(
            amount(&expiries[0]["value"]["settlement_quote_per_base"]),
            Decimal::from(125)
        );
        assert_eq!(
            amount(&expiries[0]["value"]["signed_contracts"]),
            Decimal::from(100)
        );
        assert_eq!(amount(&expiries[0]["value"]["fee"]), Decimal::new(125, 2));

        let export = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(export["schema"], "okx.research.dated-export/v1");
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
        let mut reachable = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut reachable).unwrap();
        for id in [&dataset, &reference, &delivery] {
            assert!(reachable.contains(id.as_str()));
        }
        let (_, repeated) = completed(&service, request).await;
        assert_eq!(artifact, repeated);
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dated_source_binds_reference_delivery_and_exact_unfunded_pages() {
        let root = std::env::temp_dir().join(format!("okx-dated-dataset-{}", std::process::id()));
        let store = ResearchArtifactStore::at(&root);
        let reference = ReferenceCapture::from_response(
            SYMBOL,
            serde_json::to_vec(&json!({"code":"0","data":[{
                "instType":"FUTURES","instId":SYMBOL,"ctType":"linear",
                "instFamily":"BTC-USD_UM","uly":"BTC-USD","ruleType":"normal",
                "ctVal":"0.01","ctMult":"1","ctValCcy":"BTC","settleCcy":"USD",
                "listTime":(EXPIRY-86_400_000).to_string(),"expTime":EXPIRY.to_string(),
                "lotSz":"1"
            }]}))
            .unwrap(),
            EXPIRY - 1000,
        )
        .unwrap()
        .publish(&store)
        .unwrap();
        let delivery = DeliveryCapture::from_response(
            &store,
            reference.clone(),
            serde_json::to_vec(&json!({"code":"0","data":[{
                "ts":EXPIRY.to_string(),"details":[{"insId":SYMBOL,"type":"delivery","px":"125"}]
            }]}))
            .unwrap(),
            EXPIRY + 1000,
        )
        .unwrap()
        .publish(&store)
        .unwrap();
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
        assert_eq!(
            verified.settlement.unwrap().quote_per_base,
            rust_decimal::Decimal::from(125)
        );
        assert!(verify(&store, &id, false).unwrap().bars.is_none());
        let receipt = SourceRoot {
            schema: RESULT_SCHEMA.into(),
            kind: "dated_source".into(),
            source_kind: SourceKind::Dataset,
            source_artifact: id.clone(),
            instrument: SYMBOL.into(),
            historical_publication_verified: false,
            trading_authority: false,
        };
        let export = result_page(&store, &receipt, None, ResearchResultView::Export).unwrap();
        assert_eq!(export["source_artifact"], id.as_str());
        assert_eq!(export["source_sha_verified"], true);
        let mut wrong = receipt;
        wrong.source_kind = SourceKind::Delivery;
        assert!(wrong.validate(&store).is_err());
        let mut bad = window.clone();
        bad.delivery_capture_artifact = None;
        assert_eq!(
            publish(&store, bad, &bars, &|| false).unwrap_err(),
            "FUTURES_SETTLEMENT_REQUIRED"
        );
        let mut wrong_bars = bars.clone();
        wrong_bars[0].funding_rate = Some(0.0);
        assert!(publish(&store, window.clone(), &wrong_bars, &|| false).is_err());
        assert!(publish(&store, window.clone(), &bars[1..], &|| false).is_err());
        assert_eq!(
            publish(&store, window, &bars, &|| true).unwrap_err(),
            "CANCELLED"
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
