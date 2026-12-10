//! Bounded, standalone REST projection of the public market overview.
use crate::independent_source::{IndependentOkxPublicSource, one};
use okx_research_domain::observation_model::{
    FundingState, IndexPriceState, InstrumentType, MarkPriceState, MarketSnapshot,
    OpenInterestState, TickerState,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const ERROR: &str = "MARKET_SOURCE_UNAVAILABLE";

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct VenueRow {
    inst_id: String,
    inst_type: String,
    state: String,
    uly: String,
    base_ccy: String,
    quote_ccy: String,
    rule_type: String,
    last: String,
    last_sz: String,
    ask_px: String,
    ask_sz: String,
    bid_px: String,
    bid_sz: String,
    open24h: String,
    high24h: String,
    low24h: String,
    vol_ccy24h: String,
    vol24h: String,
    mark_px: String,
    idx_px: String,
    oi: String,
    oi_ccy: String,
    oi_usd: String,
    funding_rate: String,
    funding_time: String,
    next_funding_time: String,
    premium: String,
    min_funding_rate: String,
    max_funding_rate: String,
    ts: String,
}
fn row(raw: &[u8]) -> Result<VenueRow, String> {
    one(raw, ERROR)
}
fn required(v: &str) -> Result<String, String> {
    if v.trim().is_empty() {
        Err(ERROR.into())
    } else {
        Ok(v.to_owned())
    }
}
fn optional(v: &str) -> Option<String> {
    if v.trim().is_empty() {
        None
    } else {
        Some(v.to_owned())
    }
}
fn identity(actual: &str, expected: &str) -> Result<(), String> {
    if actual != expected {
        return Err(ERROR.into());
    }
    Ok(())
}
fn timestamp(s: &str, now: u64) -> Result<String, String> {
    let ts = s.parse::<u64>().map_err(|_| ERROR)?;
    if ts == 0 || ts > now.saturating_add(5_000) || now.saturating_sub(ts) > 300_000 {
        return Err(ERROR.into());
    }
    Ok(s.to_owned())
}
fn number(s: &str, positive: bool) -> Result<String, String> {
    let value = s.parse::<rust_decimal::Decimal>().map_err(|_| ERROR)?;
    if (positive && value <= rust_decimal::Decimal::ZERO)
        || (!positive && value < rust_decimal::Decimal::ZERO)
    {
        return Err(ERROR.into());
    }
    Ok(s.to_owned())
}
fn signed_number(s: &str) -> Result<String, String> {
    s.parse::<rust_decimal::Decimal>().map_err(|_| ERROR)?;
    Ok(s.to_owned())
}
fn event_time(s: &str) -> Result<String, String> {
    if s.parse::<u64>().map_err(|_| ERROR)? == 0 {
        return Err(ERROR.into());
    }
    Ok(s.to_owned())
}
fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn ticker_state(t: &VenueRow, now: u64) -> Result<TickerState, String> {
    Ok(TickerState {
        last: number(&t.last, true)?,
        last_size: number(&t.last_sz, false)?,
        best_ask: number(&t.ask_px, true)?,
        best_ask_size: number(&t.ask_sz, false)?,
        best_bid: number(&t.bid_px, true)?,
        best_bid_size: number(&t.bid_sz, false)?,
        open_24h: optional(&t.open24h),
        high_24h: optional(&t.high24h),
        low_24h: optional(&t.low24h),
        volume_currency_24h: optional(&t.vol_ccy24h),
        volume_24h: optional(&t.vol24h),
        exchange_timestamp_ms: timestamp(&t.ts, now)?,
    })
}

fn spot_pair(instrument: &str) -> Option<(&str, &str)> {
    let (base, quote) = instrument.split_once('-')?;
    let currency = |value: &str| {
        (1..=32).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    (base != quote && currency(base) && currency(quote)).then_some((base, quote))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum SpotInstrumentType {
    Spot,
}

/// A cash pair has no contract mark, funding or open interest. Keep its
/// typed snapshot separate from the derivative observation and reuse the
/// same bounded, verified ticker projection.
#[derive(serde::Serialize)]
struct SpotMarketSnapshot {
    schema: &'static str,
    instrument_id: String,
    instrument_type: SpotInstrumentType,
    base_currency: String,
    quote_currency: String,
    reference_generation: String,
    market_generation: String,
    source_received_at: String,
    ticker: TickerState,
}

fn spot_reference(raw: &[u8], instrument: &str, base: &str, quote: &str) -> Result<(), String> {
    const REASON: &str = "SPOT_MARKET_REFERENCE_INVALID";
    let reference: VenueRow = one(raw, REASON)?;
    if reference.inst_id != instrument
        || reference.inst_type != "SPOT"
        || reference.state != "live"
        || reference.base_ccy != base
        || reference.quote_ccy != quote
    {
        return Err(REASON.into());
    }
    Ok(())
}

fn spot_ticker(raw: &[u8], instrument: &str, now: u64) -> Result<TickerState, String> {
    const REASON: &str = "SPOT_MARKET_TICKER_INVALID";
    let ticker: VenueRow = one(raw, REASON)?;
    if ticker.inst_id != instrument || ticker.inst_type != "SPOT" {
        return Err(REASON.into());
    }
    let state = ticker_state(&ticker, now).map_err(|_| REASON)?;
    let bid = state
        .best_bid
        .parse::<rust_decimal::Decimal>()
        .map_err(|_| REASON)?;
    let ask = state
        .best_ask
        .parse::<rust_decimal::Decimal>()
        .map_err(|_| REASON)?;
    if bid > ask {
        return Err(REASON.into());
    }
    Ok(state)
}

async fn spot_overview(
    source: &IndependentOkxPublicSource,
    instrument: &str,
    base: &str,
    quote: &str,
) -> Result<Value, String> {
    let reference = source
        .get_bytes(
            "/api/v5/public/instruments",
            vec![("instType", "SPOT".into()), ("instId", instrument.into())],
        )
        .await?;
    spot_reference(&reference, instrument, base, quote)?;
    let raw = source
        .get_bytes("/api/v5/market/ticker", vec![("instId", instrument.into())])
        .await?;
    let now = u64::try_from(jiff::Timestamp::now().as_millisecond()).map_err(|_| ERROR)?;
    let ticker = spot_ticker(&raw, instrument, now)?;
    let reference_generation = digest(&reference);
    let market_generation = digest(
        &serde_json::to_vec(&(
            "okx.market-spot-snapshot/v1",
            instrument,
            base,
            quote,
            &reference_generation,
            &ticker,
        ))
        .map_err(|_| ERROR)?,
    );
    let market = SpotMarketSnapshot {
        schema: "okx.market-spot-snapshot/v1",
        instrument_id: instrument.into(),
        instrument_type: SpotInstrumentType::Spot,
        base_currency: base.into(),
        quote_currency: quote.into(),
        reference_generation,
        market_generation,
        source_received_at: format!("{:.3}", jiff::Timestamp::now()),
        ticker,
    };
    // This is a point-in-time REST observation, not a streaming or depth
    // witness. REST is the declared SPOT source, not a derivative WS fallback.
    Ok(json!({
        "schema": "okx.market.overview/v1",
        "market": market,
        "source_mode": "rest",
        "quality": "complete",
        "reference_generation_scope": "single_instrument_rest_response",
        "ticker_size_unit": "base_currency",
        "volume_24h_unit": "base_currency",
        "volume_currency_24h_unit": "quote_currency",
        "public_ws_quality": {"reason_code": "SPOT_POINT_IN_TIME_REST"}
    }))
}

pub(crate) async fn market_overview(
    source: &IndependentOkxPublicSource,
    instrument: &str,
) -> Result<Value, String> {
    if let Some((base, quote)) = spot_pair(instrument) {
        return spot_overview(source, instrument, base, quote).await;
    }
    match crate::public_ws::capture(source, instrument).await {
        Ok(snapshot) => Ok(websocket_overview(&snapshot)),
        Err(reason) => {
            let mut result = derivative_rest_overview(source, instrument).await?;
            result["public_ws_quality"]["reason_code"] = json!(reason);
            Ok(result)
        }
    }
}

async fn derivative_rest_overview(
    source: &IndependentOkxPublicSource,
    instrument: &str,
) -> Result<Value, String> {
    let inst_type = if instrument.ends_with("-SWAP") {
        "SWAP"
    } else {
        "FUTURES"
    };
    let params = || vec![("instId", instrument.to_owned())];
    let reference_raw = source
        .get_bytes(
            "/api/v5/public/instruments",
            vec![
                ("instType", inst_type.into()),
                ("instId", instrument.into()),
            ],
        )
        .await?;
    let reference = row(&reference_raw)?;
    identity(&reference.inst_id, instrument)?;
    identity(&reference.inst_type, inst_type)?;
    identity(&reference.state, "live")?;
    let underlying = required(&reference.uly)?;
    let funding_required = if inst_type == "SWAP" {
        true
    } else {
        match required(&reference.rule_type)?.as_str() {
            "normal" => false,
            "xperp" | "pre_market" => true,
            _ => return Err(ERROR.into()),
        }
    };
    let (ticker, mark, index, oi) = tokio::try_join!(
        source.get_bytes("/api/v5/market/ticker", params()),
        source.get_bytes(
            "/api/v5/public/mark-price",
            vec![
                ("instType", inst_type.into()),
                ("instId", instrument.into())
            ]
        ),
        source.get_bytes(
            "/api/v5/market/index-tickers",
            vec![("instId", underlying.clone())]
        ),
        source.get_bytes(
            "/api/v5/public/open-interest",
            vec![
                ("instType", inst_type.into()),
                ("instId", instrument.into())
            ]
        ),
    )?;
    let funding = if funding_required {
        Some(
            source
                .get_bytes("/api/v5/public/funding-rate", params())
                .await?,
        )
    } else {
        None
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ERROR)?
        .as_millis()
        .try_into()
        .map_err(|_| ERROR)?;
    let t = row(&ticker)?;
    let m = row(&mark)?;
    let i = row(&index)?;
    let o = row(&oi)?;
    for v in [&t, &m, &o] {
        identity(&v.inst_id, instrument)?;
    }
    identity(&i.inst_id, &underlying)?;
    let funding = funding
        .map(|raw| -> Result<FundingState, String> {
            let f = row(&raw)?;
            identity(&f.inst_id, instrument)?;
            Ok(FundingState {
                rate: signed_number(&f.funding_rate)?,
                funding_time_ms: event_time(&f.funding_time)?,
                next_funding_time_ms: event_time(&f.next_funding_time)?,
                premium: optional(&f.premium),
                min_rate: optional(&f.min_funding_rate),
                max_rate: optional(&f.max_funding_rate),
                exchange_timestamp_ms: timestamp(&f.ts, now)?,
            })
        })
        .transpose()?;
    let mut market = MarketSnapshot {
        schema: "okx.market-snapshot/v1".into(),
        instrument_id: instrument.into(),
        instrument_type: if inst_type == "SWAP" {
            InstrumentType::Swap
        } else {
            InstrumentType::Futures
        },
        underlying: underlying.clone(),
        reference_generation: digest(&reference_raw),
        market_generation: String::new(),
        source_received_at: format!("{:.3}", jiff::Timestamp::now()),
        ticker: ticker_state(&t, now)?,
        mark_price: MarkPriceState {
            price: number(&m.mark_px, true)?,
            exchange_timestamp_ms: timestamp(&m.ts, now)?,
        },
        index_price: IndexPriceState {
            index_id: underlying,
            price: number(&i.idx_px, true)?,
            exchange_timestamp_ms: timestamp(&i.ts, now)?,
        },
        funding,
        open_interest: OpenInterestState {
            contracts: number(&o.oi, false)?,
            currency: optional(&o.oi_ccy),
            usd: optional(&o.oi_usd),
            exchange_timestamp_ms: timestamp(&o.ts, now)?,
        },
    };
    // Match the observation contract: receipt time is not part of the content identity.
    #[derive(serde::Serialize)]
    struct Generation<'a> {
        schema: &'a str,
        instrument_id: &'a str,
        instrument_type: InstrumentType,
        underlying: &'a str,
        reference_generation: &'a str,
        ticker: &'a TickerState,
        mark_price: &'a MarkPriceState,
        index_price: &'a IndexPriceState,
        funding: &'a Option<FundingState>,
        open_interest: &'a OpenInterestState,
    }
    let generation = Generation {
        schema: &market.schema,
        instrument_id: &market.instrument_id,
        instrument_type: market.instrument_type,
        underlying: &market.underlying,
        reference_generation: &market.reference_generation,
        ticker: &market.ticker,
        mark_price: &market.mark_price,
        index_price: &market.index_price,
        funding: &market.funding,
        open_interest: &market.open_interest,
    };
    market.market_generation = digest(&serde_json::to_vec(&generation).map_err(|_| ERROR)?);
    Ok(json!({
        "schema": "okx.market.overview/v1",
        "market": market,
        "source_mode": "rest",
        "quality": "degraded",
        "reason": "STANDALONE_REST_NO_PUBLIC_WS",
        "reference_generation_scope": "single_instrument_rest_response",
        "public_ws_quality": {"reason_code": "PUBLIC_WS_QUALITY_UNAVAILABLE"},
    }))
}

fn websocket_overview(snapshot: &crate::public_ws::Snapshot) -> Value {
    json!({
        "schema": "okx.market.overview/v1",
        "source_mode": "websocket",
        "quality": "complete",
        "market": snapshot.market,
        "generation": snapshot.generation,
        "book_sequence": snapshot.book_sequence,
        "book_exchange_timestamp_ms": snapshot.book_exchange_timestamp_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn envelopes_and_identity_are_strict() {
        assert!(row(br#"{"code":"0","msg":"","data":[]}"#).is_err());
        assert!(row(br#"{"code":"1","msg":"","data":[{}]}"#).is_err());
        let r = row(br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT-SWAP"}]}"#).unwrap();
        assert!(identity(&r.inst_id, "ETH-USDT-SWAP").is_err());
    }
    #[test]
    fn prices_and_quantities_are_decimal_and_nonnegative() {
        assert!(number("1.25", true).is_ok());
        assert!(number("0", true).is_err());
        assert!(number("0", false).is_ok());
        assert!(number("-1", false).is_err());
        assert!(number("NaN", true).is_err());
    }
    #[test]
    fn spot_source_identity_and_ticker_are_fail_closed() {
        assert_eq!(spot_pair("BTC-USDT"), Some(("BTC", "USDT")));
        for other in ["BTC-USDT-SWAP", "BTC-USDT-271231", "BTC-", "BTC-BTC"] {
            assert!(spot_pair(other).is_none());
        }
        let reference = br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT","instType":"SPOT","state":"live","baseCcy":"BTC","quoteCcy":"USDT"}]}"#;
        assert!(spot_reference(reference, "BTC-USDT", "BTC", "USDT").is_ok());
        assert_eq!(
            spot_reference(reference, "BTC-USDT", "ETH", "USDT").unwrap_err(),
            "SPOT_MARKET_REFERENCE_INVALID"
        );
        let ticker = br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT","instType":"SPOT","last":"100","lastSz":"1","bidPx":"99","bidSz":"2","askPx":"101","askSz":"2","ts":"999999"}]}"#;
        assert!(spot_ticker(ticker, "BTC-USDT", 1_000_000).is_ok());
        assert_eq!(
            spot_ticker(ticker, "ETH-USDT", 1_000_000).unwrap_err(),
            "SPOT_MARKET_TICKER_INVALID"
        );
        assert_eq!(
            spot_ticker(ticker, "BTC-USDT", 1_300_000).unwrap_err(),
            "SPOT_MARKET_TICKER_INVALID"
        );
    }

    #[test]
    fn rejects_stale_future_and_invalid_timestamps() {
        for ts in ["0", "bad", "1", "1006000"] {
            assert!(timestamp(ts, 1_000_000).is_err());
        }
        assert!(timestamp("999999", 1_000_000).is_ok());
    }
}
