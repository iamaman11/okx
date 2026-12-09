//! Exact public dated-futures price evidence, not account position authority.
use super::PublicDataApi;
use crate::{CapturedHttpDelivery, CapturedPublicRows, OkxEnvironment, OkxError};
use rust_decimal::Decimal;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesPriceKind {
    DailySettlement,
    Delivery,
}

#[derive(Debug, Clone)]
pub struct CapturedFuturesPrice {
    pub kind: FuturesPriceKind,
    pub environment: OkxEnvironment,
    pub instrument_id: String,
    pub event_at_ms: i64,
    pub price: Decimal,
    pub raw_body: Vec<u8>,
    pub http_delivery: CapturedHttpDelivery,
}

#[derive(Deserialize)]
struct PriceGroup<T> {
    ts: String,
    details: Vec<T>,
}

#[derive(Deserialize)]
struct SettlementDetail {
    #[serde(rename = "instId")]
    instrument_id: String,
    #[serde(rename = "settlePx")]
    price: String,
}

#[derive(Deserialize)]
struct DeliveryDetail {
    // The documented delivery response uses insId, not instId.
    #[serde(rename = "insId")]
    instrument_id: String,
    #[serde(rename = "px")]
    price: String,
    #[serde(rename = "type")]
    kind: String,
}

fn invalid(reason: &'static str) -> OkxError {
    OkxError::Response(reason.to_owned())
}

fn dated_usdt_family(instrument_id: &str) -> Option<&str> {
    let (family, expiry) = instrument_id.rsplit_once('-')?;
    let base = family.strip_suffix("-USDT")?;
    if base.is_empty()
        || !base
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || expiry.len() != 6
        || !expiry.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // This verifies the supported wire identity, not listing/expiry authority.
    Some(family)
}

fn exact_price<T>(
    captured: CapturedPublicRows<PriceGroup<T>>,
    kind: FuturesPriceKind,
    environment: OkxEnvironment,
    instrument_id: &str,
    event_at_ms: i64,
    identify: impl Fn(&T) -> (&str, &str, bool),
) -> Result<CapturedFuturesPrice, OkxError> {
    if captured.rows.len() > 100 {
        return Err(invalid("FUTURES_PRICE_PAGE_BOUND_EXCEEDED"));
    }
    let mut matched = None;
    for group in &captured.rows {
        let ts = group
            .ts
            .parse::<i64>()
            .ok()
            .filter(|ts| *ts > 0 && *ts <= event_at_ms)
            .ok_or_else(|| invalid("FUTURES_PRICE_EVENT_TIME_INVALID"))?;
        if ts != event_at_ms {
            continue;
        }
        for detail in &group.details {
            let (id, price, valid_kind) = identify(detail);
            if id != instrument_id {
                continue;
            }
            if !valid_kind || matched.is_some() {
                return Err(invalid("FUTURES_PRICE_EVENT_AMBIGUOUS"));
            }
            let price = Decimal::from_str_exact(price)
                .ok()
                .filter(|price| *price > Decimal::ZERO)
                .ok_or_else(|| invalid("FUTURES_PRICE_INVALID"))?;
            matched = Some(price);
        }
    }
    let price = matched.ok_or_else(|| invalid("FUTURES_PRICE_EVENT_NOT_FOUND"))?;
    Ok(CapturedFuturesPrice {
        kind,
        environment,
        instrument_id: instrument_id.to_owned(),
        event_at_ms,
        price,
        raw_body: captured.raw_body,
        http_delivery: captured.http_delivery,
    })
}

impl PublicDataApi {
    /// Read one exact exchange event with the existing public transport and
    /// RateBudget. The caller must independently prove the event time; the
    /// account bill's posting time is not necessarily the settlement time.
    /// No nearest price, guessed time, account-side inference or fallback.
    pub async fn futures_price_captured(
        &self,
        kind: FuturesPriceKind,
        instrument_id: &str,
        event_at_ms: i64,
    ) -> Result<CapturedFuturesPrice, OkxError> {
        let family = dated_usdt_family(instrument_id)
            .ok_or_else(|| invalid("FUTURES_PRICE_INSTRUMENT_UNSUPPORTED"))?;
        let after = event_at_ms
            .checked_add(1)
            .filter(|_| event_at_ms > 0)
            .ok_or_else(|| invalid("FUTURES_PRICE_EVENT_TIME_INVALID"))?;
        // OKX after is exclusive. Request rows strictly earlier than the
        // next millisecond; only the exact requested event may be selected.
        let mut params = vec![
            ("instFamily", family.to_owned()),
            ("after", after.to_string()),
            ("limit", "100".to_owned()),
        ];
        match kind {
            FuturesPriceKind::DailySettlement => {
                let captured = self
                    .client
                    .public_get_captured("/api/v5/public/settlement-history", &params)
                    .await?;
                exact_price(
                    captured,
                    kind,
                    self.client.environment(),
                    instrument_id,
                    event_at_ms,
                    |row: &SettlementDetail| (&row.instrument_id, &row.price, true),
                )
            }
            FuturesPriceKind::Delivery => {
                params.push(("instType", "FUTURES".to_owned()));
                let captured = self
                    .client
                    .public_get_captured("/api/v5/public/delivery-exercise-history", &params)
                    .await?;
                exact_price(
                    captured,
                    kind,
                    self.client.environment(),
                    instrument_id,
                    event_at_ms,
                    |row: &DeliveryDetail| (&row.instrument_id, &row.price, row.kind == "delivery"),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Credentials, HttpRequest, HttpSend, HttpTransport, OkxRestClient, RateBudget,
        RawHttpResponse, Region,
    };
    use std::{sync::Arc, time::Instant};

    const INSTRUMENT: &str = "XRP-USDT-250307";
    const EVENT: i64 = 1_741_161_600_000;

    struct RecordedPrice {
        kind: FuturesPriceKind,
        body: Vec<u8>,
    }

    impl HttpTransport for RecordedPrice {
        fn send(&self, request: HttpRequest, _deadline: Instant) -> HttpSend<'_> {
            Box::pin(async move {
                assert_eq!(request.method(), "GET");
                // The public client borrowed by Engine must not send any
                // private credentials, even when it shares the transport.
                for name in [
                    "ok-access-key",
                    "ok-access-sign",
                    "ok-access-passphrase",
                    "ok-access-timestamp",
                ] {
                    assert!(!request.headers().contains_key(name));
                }
                let path = match self.kind {
                    FuturesPriceKind::DailySettlement => "/api/v5/public/settlement-history",
                    FuturesPriceKind::Delivery => "/api/v5/public/delivery-exercise-history",
                };
                assert_eq!(request.url().path(), path);
                let params: std::collections::BTreeMap<_, _> =
                    request.url().query_pairs().into_owned().collect();
                assert_eq!(params["instFamily"], "XRP-USDT");
                assert_eq!(params["after"], (EVENT + 1).to_string());
                assert_eq!(params["limit"], "100");
                if self.kind == FuturesPriceKind::Delivery {
                    assert_eq!(params["instType"], "FUTURES");
                    assert_eq!(params.len(), 4);
                } else {
                    assert_eq!(params.len(), 3);
                }
                Ok(RawHttpResponse {
                    status: crate::HttpStatusCode::OK,
                    headers: Default::default(),
                    body: self.body.clone(),
                })
            })
        }
    }

    fn api(kind: FuturesPriceKind, body: &[u8]) -> PublicDataApi {
        PublicDataApi::new(
            OkxRestClient::with_http_transport(
                OkxEnvironment::new(Region::Global, false),
                Credentials::new(
                    "test-key".into(),
                    "test-secret".into(),
                    "test-passphrase".into(),
                )
                .unwrap(),
                RateBudget::new(),
                Arc::new(RecordedPrice {
                    kind,
                    body: body.to_vec(),
                }),
            )
            .unwrap()
            .public_client(),
        )
    }

    #[tokio::test]
    async fn exact_daily_and_delivery_sources_preserve_original_bytes_and_precision() {
        for (kind, body) in [
            (
                FuturesPriceKind::DailySettlement,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250307","settlePx":"2.5192078615298715"},{"instId":"XRP-USDT-250314","settlePx":"3"}]},{"ts":"1741075200000","details":[{"instId":"XRP-USDT-250307","settlePx":"4"}]}]}"#.as_slice(),
            ),
            (
                FuturesPriceKind::Delivery,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"insId":"XRP-USDT-250307","px":"2.5192078615298715","type":"delivery"}]}]}"#.as_slice(),
            ),
        ] {
            let result = api(kind, body)
                .futures_price_captured(kind, INSTRUMENT, EVENT)
                .await
                .unwrap();
            assert_eq!(result.kind, kind);
            assert_eq!(result.environment, OkxEnvironment::new(Region::Global, false));
            assert_eq!(result.instrument_id, INSTRUMENT);
            assert_eq!(result.event_at_ms, EVENT);
            assert_eq!(
                result.price,
                Decimal::from_str_exact("2.5192078615298715").unwrap()
            );
            assert_eq!(result.raw_body, body);
            assert_eq!(result.http_delivery.response_body_bytes, body.len() as u64);
            assert_eq!(result.http_delivery.transport_send_invocations, 1);
        }
    }

    #[tokio::test]
    async fn refuses_missing_duplicate_wrong_time_kind_and_invalid_prices() {
        let daily = FuturesPriceKind::DailySettlement;
        let delivery = FuturesPriceKind::Delivery;
        for (kind, body) in [
            (
                daily,
                br#"{"code":"0","data":[]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161599999","details":[{"instId":"XRP-USDT-250307","settlePx":"2"}]}]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161600001","details":[{"instId":"XRP-USDT-250307","settlePx":"2"}]}]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250314","settlePx":"2"}]}]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250307","settlePx":"2"},{"instId":"XRP-USDT-250307","settlePx":"2"}]}]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250307","settlePx":"0"}]}]}"#.as_slice(),
            ),
            (
                daily,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250307","settlePx":"2.123456789012345678901234567890123"}]}]}"#.as_slice(),
            ),
            (
                delivery,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"insId":"XRP-USDT-250307","px":"2","type":"exercised"}]}]}"#.as_slice(),
            ),
            (
                delivery,
                br#"{"code":"0","data":[{"ts":"1741161600000","details":[{"instId":"XRP-USDT-250307","px":"2","type":"delivery"}]}]}"#.as_slice(),
            ),
        ] {
            assert!(
                api(kind, body)
                    .futures_price_captured(kind, INSTRUMENT, EVENT)
                    .await
                    .is_err()
            );
        }
        assert!(
            api(daily, b"")
                .futures_price_captured(daily, "XRP-USDT-SWAP", EVENT)
                .await
                .is_err()
        );
        assert!(
            api(daily, b"")
                .futures_price_captured(daily, INSTRUMENT, 0)
                .await
                .is_err()
        );
    }
}
