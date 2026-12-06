//! Narrow public-data source capability supplied by the authenticated host.
use okx_research_protocol::research_ipc::*;
use rust_decimal::Decimal;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{future::Future, pin::Pin, sync::Arc};
pub type SourceFuture<'a> =
    Pin<Box<dyn Future<Output = Result<PublicSourceReply, String>> + Send + 'a>>;
pub trait PublicSourceProvider: Send + Sync {
    fn request(&self, request: PublicSourceRequest) -> SourceFuture<'_>;
}
#[derive(Clone)]
pub struct PublicSourceClient(Arc<dyn PublicSourceProvider>);
impl PublicSourceClient {
    pub fn new(provider: Arc<dyn PublicSourceProvider>) -> Self {
        Self(provider)
    }
    async fn request(&self, request: PublicSourceRequest) -> Result<PublicSourceReply, String> {
        let attempt = crate::source_io::request_started(&request);
        let result = self.0.request(request.clone()).await;
        attempt.finished(&result);
        result
    }

    /// Research-owned normalization of the host's finite public GET catalog.
    /// New computations over these rows require no Agent or Engine code changes.
    pub async fn recent_trades(
        &self,
        instrument: &str,
        limit: u16,
    ) -> Result<ResearchTradePage, String> {
        self.trade_page("recent_trades", instrument, None, None, limit)
            .await
    }

    pub async fn history_trades(
        &self,
        instrument: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
    ) -> Result<ResearchTradePage, String> {
        self.trade_page("history_trades", instrument, after, before, limit)
            .await
    }

    async fn trade_page(
        &self,
        route: &'static str,
        instrument: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
    ) -> Result<ResearchTradePage, String> {
        let request = PublicSourceRequest::CatalogPage {
            route: route.into(),
            instrument: instrument.into(),
            after: after.map(str::to_owned),
            before: before.map(str::to_owned),
            limit,
        };
        if !request.valid() {
            return Err("INVALID_RESEARCH_SOURCE_REQUEST".into());
        }
        let PublicSourceReply::CatalogPage(capture) = self.request(request).await? else {
            return Err("RESEARCH_SOURCE_KIND_MISMATCH".into());
        };
        if capture.route != route
            || capture.rows.len() > usize::from(limit)
            || capture.raw_body.is_empty()
            || capture.raw_body.len() > MAX_FRAME_BYTES / 8
            || capture
                .acquired_at_ms
                .parse::<u64>()
                .ok()
                .filter(|ts| *ts > 0)
                .is_none()
            || capture.http_delivery.transport_send_invocations != 1
            || !(200..300).contains(&capture.http_delivery.response_status)
            || capture.http_delivery.response_body_bytes != capture.raw_body.len() as u64
        {
            return Err("RESEARCH_TRADE_SOURCE_RECEIPT_INVALID".into());
        }
        let raw: serde_json::Value = serde_json::from_slice(&capture.raw_body)
            .map_err(|_| "RESEARCH_TRADE_SOURCE_BODY_MISMATCH")?;
        if raw.get("code").and_then(serde_json::Value::as_str) != Some("0")
            || raw.get("data").and_then(serde_json::Value::as_array) != Some(&capture.rows)
        {
            return Err("RESEARCH_TRADE_SOURCE_BODY_MISMATCH".into());
        }
        let mut trades = Vec::with_capacity(capture.rows.len());
        for value in capture.rows {
            let row: WireTrade =
                serde_json::from_value(value).map_err(|_| "RESEARCH_TRADE_ROW_INVALID")?;
            if row.instrument != instrument
                || row.trade_id.is_empty()
                || !row.trade_id.bytes().all(|b| b.is_ascii_digit())
            {
                return Err("RESEARCH_TRADE_ROW_INVALID".into());
            }
            let timestamp_ms = row
                .timestamp_ms
                .parse::<u64>()
                .map_err(|_| "RESEARCH_TRADE_ROW_INVALID")?;
            let price =
                Decimal::from_str_exact(&row.price).map_err(|_| "RESEARCH_TRADE_ROW_INVALID")?;
            let size =
                Decimal::from_str_exact(&row.size).map_err(|_| "RESEARCH_TRADE_ROW_INVALID")?;
            if timestamp_ms == 0 || price <= Decimal::ZERO || size <= Decimal::ZERO {
                return Err("RESEARCH_TRADE_ROW_INVALID".into());
            }
            trades.push(ResearchTrade {
                instrument: row.instrument,
                trade_id: row.trade_id,
                timestamp_ms,
                price,
                size,
                side: row.side,
            });
        }
        Ok(ResearchTradePage {
            route,
            acquired_at_ms: capture.acquired_at_ms,
            raw_sha256: format!("{:x}", Sha256::digest(&capture.raw_body)),
            http_delivery: capture.http_delivery,
            trades,
        })
    }
    pub async fn research_candles_page(
        &self,
        instrument: &str,
        bar: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
    ) -> Result<PublicCandleCapture, String> {
        self.candles(instrument, bar, after, before, limit, false)
            .await
    }

    /// Strict Research-owned capture receipt for causal graph observations.
    /// Generic public candle clients retain their original compatibility;
    /// only this stronger graph boundary requires independently matched raw
    /// exchange bytes, an HTTP delivery receipt and a native capture clock.
    pub(crate) async fn verified_graph_candles_page(
        &self,
        instrument: &str,
        bar: &str,
        limit: u16,
    ) -> Result<VerifiedGraphCandlePage, String> {
        self.verified_graph_candles_page_after(instrument, bar, None, limit)
            .await
    }

    /// The optional OKX history cursor is the UTC-open millisecond timestamp
    /// of the oldest candle on the previously verified page. Callers must
    /// independently check that successive pages advance and agree in overlap.
    pub(crate) async fn verified_graph_candles_page_after(
        &self,
        instrument: &str,
        bar: &str,
        after: Option<&str>,
        limit: u16,
    ) -> Result<VerifiedGraphCandlePage, String> {
        let admissible = PublicSourceRequest::Candles {
            instrument: instrument.into(),
            bar: bar.into(),
            after: after.map(str::to_owned),
            before: None,
            limit,
            queued: true,
        };
        if !admissible.valid()
            || after.is_some_and(|cursor| {
                cursor
                    .parse::<u64>()
                    .ok()
                    .filter(|value| *value > 0 && *value <= i64::MAX as u64)
                    .is_none()
            })
        {
            return Err("INVALID_RESEARCH_SOURCE_REQUEST".into());
        }
        let capture = self
            .analytics_candles_page(instrument, bar, after, None, limit)
            .await?;
        let acquired_at_ms = capture
            .acquired_at_ms
            .parse::<u64>()
            .map_err(|_| "RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID")?;
        let delivery = capture
            .http_delivery
            .ok_or("RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID")?;
        if acquired_at_ms == 0
            || capture.raw_body.is_empty()
            || capture.raw_body.len() > MAX_FRAME_BYTES / 8
            || capture.rows.len() > usize::from(limit)
            || delivery.transport_send_invocations != 1
            || !(200..300).contains(&delivery.response_status)
            || delivery.response_body_bytes != capture.raw_body.len() as u64
        {
            return Err("RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID".into());
        }
        let parsed =
            crate::independent_source::parse_candles(&capture.raw_body, usize::from(limit))
                .map_err(|_| "RESEARCH_GRAPH_CANDLE_BODY_MISMATCH")?;
        if parsed != capture.rows {
            return Err("RESEARCH_GRAPH_CANDLE_BODY_MISMATCH".into());
        }
        Ok(VerifiedGraphCandlePage {
            rows: parsed,
            acquired_at_ms,
        })
    }
    pub async fn analytics_candles_page(
        &self,
        instrument: &str,
        bar: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
    ) -> Result<PublicCandleCapture, String> {
        self.candles(instrument, bar, after, before, limit, true)
            .await
    }
    async fn candles(
        &self,
        instrument: &str,
        bar: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
        queued: bool,
    ) -> Result<PublicCandleCapture, String> {
        match self
            .request(PublicSourceRequest::Candles {
                instrument: instrument.into(),
                bar: bar.into(),
                after: after.map(str::to_owned),
                before: before.map(str::to_owned),
                limit,
                queued,
            })
            .await?
        {
            PublicSourceReply::Candles(value) => Ok(value),
            _ => Err("RESEARCH_SOURCE_KIND_MISMATCH".into()),
        }
    }
    pub async fn research_funding_page(
        &self,
        instrument: &str,
        after: Option<&str>,
        before: Option<&str>,
        limit: u16,
    ) -> Result<PublicFundingCapture, String> {
        match self
            .request(PublicSourceRequest::Funding {
                instrument: instrument.into(),
                after: after.map(str::to_owned),
                before: before.map(str::to_owned),
                limit,
            })
            .await?
        {
            PublicSourceReply::Funding(value) => Ok(value),
            _ => Err("RESEARCH_SOURCE_KIND_MISMATCH".into()),
        }
    }
    async fn dated_capture_page(
        &self,
        route: &'static str,
        instrument: &str,
        after: Option<String>,
        limit: u16,
    ) -> Result<PublicCatalogCapture, String> {
        let request = PublicSourceRequest::CatalogPage {
            route: route.into(),
            instrument: instrument.into(),
            after,
            before: None,
            limit,
        };
        if !request.valid() {
            return Err("INVALID_RESEARCH_SOURCE_REQUEST".into());
        }
        let PublicSourceReply::CatalogPage(capture) = self.request(request).await? else {
            return Err("RESEARCH_SOURCE_KIND_MISMATCH".into());
        };
        if capture.route != route
            || capture.rows.len() > usize::from(limit)
            || capture.raw_body.is_empty()
            || capture.raw_body.len() > MAX_FRAME_BYTES / 8
            || capture
                .acquired_at_ms
                .parse::<u64>()
                .ok()
                .filter(|ts| *ts > 0)
                .is_none()
            || capture.http_delivery.transport_send_invocations != 1
            || !(200..300).contains(&capture.http_delivery.response_status)
            || capture.http_delivery.response_body_bytes != capture.raw_body.len() as u64
        {
            return Err("FUTURES_SOURCE_RECEIPT_INVALID".into());
        }
        let raw: serde_json::Value = serde_json::from_slice(&capture.raw_body)
            .map_err(|_| "FUTURES_SOURCE_BODY_MISMATCH")?;
        if raw.get("code").and_then(serde_json::Value::as_str) != Some("0")
            || raw.get("data").and_then(serde_json::Value::as_array) != Some(&capture.rows)
        {
            return Err("FUTURES_SOURCE_BODY_MISMATCH".into());
        }
        Ok(capture)
    }

    /// Capture the current, still-listed FUTURES specification through the
    /// existing public-only transport; expired metadata is never fabricated.
    pub async fn capture_dated_reference(
        &self,
        store: &okx_research::ResearchArtifactStore,
        instrument: &str,
    ) -> Result<okx_research::ArtifactId, String> {
        use okx_research::economics::futures::source::ReferenceCapture;
        let capture = self
            .dated_capture_page("dated_reference", instrument, None, 1)
            .await?;
        let acquired_at_ms = capture
            .acquired_at_ms
            .parse::<u64>()
            .map_err(|_| "FUTURES_CAPTURE_TIME_INVALID")?;
        ReferenceCapture::from_response(instrument, capture.raw_body, acquired_at_ms)?
            .publish(store)
    }

    /// Exact expiry lookup by family and exclusive upper timestamp. The
    /// normalized raw response must contain the requested final delivery.
    pub async fn capture_dated_delivery(
        &self,
        store: &okx_research::ResearchArtifactStore,
        reference_id: okx_research::ArtifactId,
    ) -> Result<okx_research::ArtifactId, String> {
        use okx_research::economics::futures::source::{DeliveryCapture, ReferenceCapture};
        let reference = ReferenceCapture::read(store, &reference_id)?;
        let contract = reference.contract()?;
        let after = contract
            .expiry_ms()
            .checked_add(1)
            .ok_or("FUTURES_CAPTURE_TIME_INVALID")?;
        let capture = self
            .dated_capture_page(
                "dated_delivery",
                contract.instrument(),
                Some(after.to_string()),
                100,
            )
            .await?;
        let acquired_at_ms = capture
            .acquired_at_ms
            .parse::<u64>()
            .map_err(|_| "FUTURES_CAPTURE_TIME_INVALID")?;
        DeliveryCapture::from_response(store, reference_id, capture.raw_body, acquired_at_ms)?
            .publish(store)
    }

    pub async fn research_current_reference(
        &self,
        instrument: &str,
    ) -> Result<PublicReferenceCapture, String> {
        match self
            .request(PublicSourceRequest::Reference {
                instrument: instrument.into(),
            })
            .await?
        {
            PublicSourceReply::Reference(value) => Ok(value),
            _ => Err("RESEARCH_SOURCE_KIND_MISMATCH".into()),
        }
    }
    pub async fn analytics_ticker(&self, instrument: &str) -> Result<ResearchTicker, String> {
        match self
            .request(PublicSourceRequest::Ticker {
                instrument: instrument.into(),
            })
            .await?
        {
            PublicSourceReply::Ticker(value) => Ok(value),
            _ => Err("RESEARCH_SOURCE_KIND_MISMATCH".into()),
        }
    }
    pub async fn analytics_oi(
        &self,
        instrument: &str,
        period: &str,
    ) -> Result<Vec<ResearchOpenInterest>, String> {
        match self
            .request(PublicSourceRequest::OpenInterest {
                instrument: instrument.into(),
                period: period.into(),
            })
            .await?
        {
            PublicSourceReply::OpenInterest(value) => Ok(value),
            _ => Err("RESEARCH_SOURCE_KIND_MISMATCH".into()),
        }
    }
}

/// A checked native Research source observation, without an account, order or
/// financial-execution capability. `acquired_at_ms` is the Research capture
/// clock after the public GET, not a proven venue-publication timestamp.
#[derive(Debug)]
pub(crate) struct VerifiedGraphCandlePage {
    pub rows: Vec<HistoryCandle>,
    pub acquired_at_ms: u64,
}

#[cfg(test)]
mod verified_graph_capture_tests {
    use super::*;
    use std::sync::Mutex;

    struct Fixture {
        capture: PublicCandleCapture,
        requests: Arc<Mutex<Vec<PublicSourceRequest>>>,
    }

    impl PublicSourceProvider for Fixture {
        fn request(&self, request: PublicSourceRequest) -> SourceFuture<'_> {
            self.requests.lock().unwrap().push(request);
            let capture = self.capture.clone();
            Box::pin(async move { Ok(PublicSourceReply::Candles(capture)) })
        }
    }

    fn client(capture: PublicCandleCapture) -> PublicSourceClient {
        PublicSourceClient::new(Arc::new(Fixture {
            capture,
            requests: Arc::new(Mutex::new(Vec::new())),
        }))
    }

    fn capture() -> PublicCandleCapture {
        const RECORDED: &str =
            r#"{"code":"0","data":[["1700000000000","100","120","90","110","2","200","1"]]}"#;
        let raw_body = RECORDED.as_bytes().to_vec();
        let rows = crate::independent_source::parse_candles(&raw_body, 100).unwrap();
        PublicCandleCapture {
            http_delivery: Some(PublicSourceHttpDelivery {
                transport_send_invocations: 1,
                response_status: 200,
                response_body_bytes: raw_body.len() as u64,
            }),
            raw_body,
            rows,
            acquired_at_ms: "1700000100000".into(),
        }
    }

    async fn result(capture: PublicCandleCapture) -> Result<VerifiedGraphCandlePage, String> {
        client(capture)
            .verified_graph_candles_page("BTC-USDT", "1m", 100)
            .await
    }

    #[tokio::test]
    async fn graph_capture_replays_exact_public_bytes_and_native_clock() {
        let page = result(capture()).await.unwrap();
        assert_eq!(page.acquired_at_ms, 1_700_000_100_000);
        assert_eq!(page.rows.len(), 1);
        assert!(page.rows[0].confirmed);
        assert_eq!(page.rows[0].close, "110");
        assert_eq!(
            client(capture())
                .verified_graph_candles_page("BTC-USDT", "1m", 0)
                .await
                .unwrap_err(),
            "INVALID_RESEARCH_SOURCE_REQUEST"
        );
        assert_eq!(
            client(capture())
                .verified_graph_candles_page("https://invalid", "1m", 100)
                .await
                .unwrap_err(),
            "INVALID_RESEARCH_SOURCE_REQUEST"
        );
    }

    #[tokio::test]
    async fn graph_capture_uses_existing_queued_analytics_get() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Fixture {
            capture: capture(),
            requests: requests.clone(),
        });
        let client = PublicSourceClient::new(provider);
        client
            .verified_graph_candles_page("BTC-USDT", "1m", 100)
            .await
            .unwrap();
        assert!(matches!(
            requests.lock().unwrap().as_slice(),
            [PublicSourceRequest::Candles {
                instrument,
                bar,
                after: None,
                before: None,
                limit: 100,
                queued: true
            }] if instrument.as_str() == "BTC-USDT" && bar.as_str() == "1m"
        ));
    }

    #[tokio::test]
    async fn graph_capture_paging_routes_bounded_numeric_cursor_through_queued_get() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Fixture {
            capture: capture(),
            requests: requests.clone(),
        });
        let client = PublicSourceClient::new(provider);
        client
            .verified_graph_candles_page_after("BTC-USDT", "1m", Some("1700000000000"), 100)
            .await
            .unwrap();
        assert!(matches!(
            requests.lock().unwrap().as_slice(),
            [PublicSourceRequest::Candles {
                instrument,
                bar,
                after: Some(after),
                before: None,
                limit: 100,
                queued: true
            }] if instrument.as_str() == "BTC-USDT"
                && bar.as_str() == "1m"
                && after.as_str() == "1700000000000"
        ));
    }

    #[tokio::test]
    async fn graph_capture_rejects_malformed_paging_cursors_without_host_get() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Fixture {
            capture: capture(),
            requests: requests.clone(),
        });
        let client = PublicSourceClient::new(provider);
        for invalid in [
            "",
            "0",
            "000",
            "-1",
            "+1",
            "1x",
            "18446744073709551616",
            "9223372036854775808",
        ] {
            assert_eq!(
                client
                    .verified_graph_candles_page_after("BTC-USDT", "1m", Some(invalid), 100)
                    .await
                    .unwrap_err(),
                "INVALID_RESEARCH_SOURCE_REQUEST",
                "{invalid}"
            );
        }
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn graph_capture_rejects_missing_or_inconsistent_delivery_without_fallback() {
        let mut missing = capture();
        missing.http_delivery = None;
        let mut wrong_count = capture();
        wrong_count
            .http_delivery
            .as_mut()
            .unwrap()
            .transport_send_invocations = 2;
        let mut wrong_status = capture();
        wrong_status.http_delivery.as_mut().unwrap().response_status = 500;
        let mut wrong_size = capture();
        wrong_size
            .http_delivery
            .as_mut()
            .unwrap()
            .response_body_bytes += 1;
        let mut missing_clock = capture();
        missing_clock.acquired_at_ms = "0".into();
        let mut oversized = capture();
        oversized.raw_body = vec![b'x'; MAX_FRAME_BYTES / 8 + 1];
        for invalid in [
            missing,
            wrong_count,
            wrong_status,
            wrong_size,
            missing_clock,
            oversized,
        ] {
            assert_eq!(
                result(invalid).await.unwrap_err(),
                "RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID"
            );
        }
    }

    #[tokio::test]
    async fn graph_capture_rejects_forged_decoded_rows_and_body() {
        let mut changed_row = capture();
        changed_row.rows[0].close = "111".into();
        let mut changed_raw = capture();
        changed_raw.raw_body[0] = b'[';
        for invalid in [changed_row, changed_raw] {
            assert_eq!(
                result(invalid).await.unwrap_err(),
                "RESEARCH_GRAPH_CANDLE_BODY_MISMATCH"
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TradeSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchTrade {
    pub instrument: String,
    pub trade_id: String,
    pub timestamp_ms: u64,
    pub price: Decimal,
    pub size: Decimal,
    pub side: TradeSide,
}

#[derive(Debug, Clone)]
pub struct ResearchTradePage {
    pub route: &'static str,
    pub acquired_at_ms: String,
    pub raw_sha256: String,
    pub http_delivery: PublicSourceHttpDelivery,
    pub trades: Vec<ResearchTrade>,
}

#[derive(Deserialize)]
struct WireTrade {
    #[serde(rename = "instId")]
    instrument: String,
    #[serde(rename = "tradeId")]
    trade_id: String,
    #[serde(rename = "ts")]
    timestamp_ms: String,
    #[serde(rename = "px")]
    price: String,
    #[serde(rename = "sz")]
    size: String,
    side: TradeSide,
}

#[cfg(test)]
mod source_observation_tests {
    use super::*;

    struct Captured;
    impl PublicSourceProvider for Captured {
        fn request(&self, _: PublicSourceRequest) -> SourceFuture<'_> {
            Box::pin(async {
                Ok(PublicSourceReply::Candles(PublicCandleCapture {
                    raw_body: vec![0, 1, 2],
                    rows: Vec::new(),
                    acquired_at_ms: "1".into(),
                    http_delivery: None,
                }))
            })
        }
    }

    struct NeverCompletes;
    impl PublicSourceProvider for NeverCompletes {
        fn request(&self, _: PublicSourceRequest) -> SourceFuture<'_> {
            Box::pin(std::future::pending::<Result<PublicSourceReply, String>>())
        }
    }

    #[tokio::test]
    async fn proxy_observation_includes_real_adapter_call() {
        let client = PublicSourceClient::new(Arc::new(Captured));
        let meter = Arc::new(crate::source_io::SourceIoMeter::default());
        let capture = crate::source_io::observe(meter.clone(), async {
            client
                .research_candles_page("BTC-USDT-SWAP", "1m", None, None, 100)
                .await
        })
        .await
        .unwrap();
        assert_eq!(capture.raw_body.len(), 3);
        let observed = meter.snapshot();
        assert_eq!(
            observed["source_calls"]["candles"]["proxy_requests_started"],
            1
        );
        assert_eq!(observed["source_calls"]["candles"]["proxy_replies"], 1);
        assert_eq!(
            observed["source_calls"]["candles"]["captured_response_body_bytes"],
            3
        );
        assert!(observed["source_calls"]["candles"]["proxy_requests_aborted"].is_null());
    }

    #[tokio::test]
    async fn cancelled_host_source_await_is_not_misreported_as_a_reply_or_no_send() {
        let client = PublicSourceClient::new(Arc::new(NeverCompletes));
        let meter = Arc::new(crate::source_io::SourceIoMeter::default());
        crate::source_io::observe(meter.clone(), async {
            let future = client.research_candles_page("BTC-USDT-SWAP", "1m", None, None, 100);
            tokio::pin!(future);
            tokio::select! {
                biased;
                _ = &mut future => panic!("NEVER_COMPLETES_SOURCE_RETURNED"),
                _ = tokio::task::yield_now() => {}
            }
        })
        .await;
        let observed = meter.snapshot();
        let counts = &observed["source_calls"]["candles"];
        assert_eq!(counts["proxy_requests_started"], 1);
        assert_eq!(counts["proxy_replies"], 0);
        assert_eq!(counts["proxy_errors"], 0);
        assert_eq!(counts["proxy_requests_aborted"], 1);
        assert!(counts["host_transport_send_invocations"].is_null());
        assert!(counts["host_transport_response_body_bytes"].is_null());
        assert!(observed["venue_http_requests"].is_null());
    }
}

#[cfg(test)]
mod catalog_adapter_tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    struct Catalog {
        calls: Mutex<Vec<PublicSourceRequest>>,
        route: &'static str,
        rows: Vec<Value>,
    }

    impl PublicSourceProvider for Catalog {
        fn request(&self, request: PublicSourceRequest) -> SourceFuture<'_> {
            self.calls.lock().unwrap().push(request);
            Box::pin(async move {
                let raw = serde_json::to_vec(&json!({"code":"0","data":self.rows})).unwrap();
                Ok(PublicSourceReply::CatalogPage(PublicCatalogCapture {
                    route: self.route.into(),
                    raw_body: raw.clone(),
                    rows: self.rows.clone(),
                    acquired_at_ms: "123456789".into(),
                    http_delivery: PublicSourceHttpDelivery {
                        transport_send_invocations: 1,
                        response_status: 200,
                        response_body_bytes: raw.len() as u64,
                    },
                }))
            })
        }
    }

    fn row() -> Value {
        json!({
            "instId": "BTC-USDT-SWAP", "tradeId": "123", "ts": "123456",
            "px": "100.125", "sz": "0.001", "side": "buy", "source": "0",
        })
    }

    #[tokio::test]
    async fn new_public_trade_adapter_normalizes_with_replay_provenance_and_source_diagnostics() {
        let provider = Arc::new(Catalog {
            calls: Mutex::new(Vec::new()),
            route: "history_trades",
            rows: vec![row()],
        });
        let client = PublicSourceClient::new(provider.clone());
        let meter = Arc::new(crate::source_io::SourceIoMeter::default());
        let page = crate::source_io::observe(meter.clone(), async {
            client
                .history_trades("BTC-USDT-SWAP", Some("98765"), None, 50)
                .await
        })
        .await
        .unwrap();
        assert_eq!(page.route, "history_trades");
        assert_eq!(page.acquired_at_ms, "123456789");
        assert_eq!(page.trades.len(), 1);
        assert_eq!(page.trades[0].trade_id, "123");
        assert_eq!(page.trades[0].timestamp_ms, 123456);
        assert_eq!(page.trades[0].side, TradeSide::Buy);
        assert_eq!(page.trades[0].price.to_string(), "100.125");
        assert_eq!(page.trades[0].size.to_string(), "0.001");
        assert_eq!(
            page.raw_sha256,
            format!(
                "{:x}",
                Sha256::digest(
                    serde_json::to_vec(&json!({"code":"0","data":provider.rows})).unwrap()
                )
            )
        );
        assert_eq!(page.http_delivery.transport_send_invocations, 1);
        assert_eq!(
            meter.snapshot()["source_calls"]["catalog_page"]["proxy_replies"],
            1
        );
        assert_eq!(
            meter.snapshot()["source_calls"]["catalog_page"]["host_transport_receipts"],
            1
        );
        assert!(matches!(
            provider.calls.lock().unwrap().as_slice(),
            [PublicSourceRequest::CatalogPage { route, after, limit, .. }]
                if route == "history_trades" && after.as_deref() == Some("98765") && *limit == 50
        ));
    }

    #[tokio::test]
    async fn source_adapter_rejects_invalid_params_before_ipc_and_dishonest_rows() {
        let provider = Arc::new(Catalog {
            calls: Mutex::new(Vec::new()),
            route: "recent_trades",
            rows: vec![row()],
        });
        let client = PublicSourceClient::new(provider.clone());
        assert_eq!(
            client
                .recent_trades("https://evil.invalid", 10)
                .await
                .unwrap_err(),
            "INVALID_RESEARCH_SOURCE_REQUEST"
        );
        assert_eq!(
            client
                .history_trades("BTC-USDT-SWAP", Some("1&route=evil"), None, 10)
                .await
                .unwrap_err(),
            "INVALID_RESEARCH_SOURCE_REQUEST"
        );
        assert_eq!(provider.calls.lock().unwrap().len(), 0);
        let parsed = client.recent_trades("BTC-USDT-SWAP", 100).await.unwrap();
        assert_eq!(parsed.trades.len(), 1);

        for (field, invalid) in [
            ("instId", json!("ETH-USDT-SWAP")),
            ("tradeId", json!("")),
            ("ts", json!("NaN")),
            ("px", json!("NaN")),
            ("px", json!("0")),
            ("sz", json!("-1")),
            ("side", json!("unknown")),
        ] {
            let mut bad = row();
            bad[field] = invalid;
            let faulty = PublicSourceClient::new(Arc::new(Catalog {
                calls: Mutex::new(Vec::new()),
                route: "recent_trades",
                rows: vec![bad],
            }));
            assert_eq!(
                faulty
                    .recent_trades("BTC-USDT-SWAP", 100)
                    .await
                    .unwrap_err(),
                "RESEARCH_TRADE_ROW_INVALID"
            );
        }
        let mismatched = PublicSourceClient::new(Arc::new(Catalog {
            calls: Mutex::new(Vec::new()),
            route: "history_trades",
            rows: vec![row()],
        }));
        assert_eq!(
            mismatched
                .recent_trades("BTC-USDT-SWAP", 100)
                .await
                .unwrap_err(),
            "RESEARCH_TRADE_SOURCE_RECEIPT_INVALID"
        );
    }
}
