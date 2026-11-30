//! Standalone public REST book. This is observational evidence, not a WS trading book.
use crate::independent_source::{IndependentOkxPublicSource, one};
use okx_research_domain::observation_model::{
    BookLevel, FundingState, IndexPriceState, MarkPriceState, OpenInterestState,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};

const BOOK_PATH: &str = "/api/v5/market/books";
const MAX_AGE_MS: u64 = 2_000;

pub(crate) async fn market_microstructure(
    source: &IndependentOkxPublicSource,
    instrument: &str,
    size_contracts: Option<&str>,
) -> Result<Value, String> {
    validate_request(instrument, size_contracts)?;
    let bytes = source
        .get_bytes(
            BOOK_PATH,
            vec![("instId", instrument.to_owned()), ("sz", "10".into())],
        )
        .await?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "CLOCK_INVALID")?
        .as_millis();
    let now = u64::try_from(now).map_err(|_| "CLOCK_INVALID")?;
    summarize(&bytes, instrument, size_contracts, now)
}

pub(crate) fn validate_request(instrument: &str, size: Option<&str>) -> Result<(), String> {
    if instrument.is_empty()
        || instrument.len() > 64
        || !instrument
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
        || instrument.starts_with('-')
        || instrument.ends_with('-')
        || instrument.contains("--")
    {
        return Err("INSTRUMENT_INVALID".into());
    }
    if size.is_some_and(|size| {
        size.len() > 64
            || !Decimal::from_str_exact(size)
                .is_ok_and(|n| n > Decimal::ZERO && n <= Decimal::from(1_000_000))
    }) {
        return Err("SIZE_INVALID".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct RestBook {
    asks: Vec<[String; 4]>,
    bids: Vec<[String; 4]>,
    ts: String,
}

// The REST fallback and contiguous WS snapshot share one finite business-result
// contract. Optional source/evidence are omitted on WS; the other optional
// fields are explicitly null when the REST snapshot cannot establish them.
#[derive(Serialize)]
struct MicrostructureResult<'a> {
    schema: &'static str,
    instrument: &'a str,
    quality: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'static str>,
    reference_generation: Option<&'a str>,
    generation: Option<u64>,
    book_sequence: Option<i64>,
    book_exchange_timestamp_ms: Cow<'a, str>,
    spread_bps: String,
    asks: Vec<BookLevel>,
    bids: Vec<BookLevel>,
    sweep: Option<SweepEstimate<'a>>,
    mark_price: Option<&'a MarkPriceState>,
    index_price: Option<&'a IndexPriceState>,
    funding: Option<&'a FundingState>,
    open_interest: Option<&'a OpenInterestState>,
}

#[derive(Serialize)]
struct SweepEstimate<'a> {
    size_contracts: &'a str,
    buy_vwap: String,
    sell_vwap: String,
    buy_impact_bps: String,
    sell_impact_bps: String,
}

fn wire_result(result: MicrostructureResult<'_>) -> Result<Value, String> {
    serde_json::to_value(result).map_err(|_| "MICROSTRUCTURE_RESULT_INVALID".to_owned())
}

fn side(
    rows: &[[String; 4]],
    ascending: bool,
) -> Result<Vec<(Decimal, Decimal, BookLevel)>, String> {
    if rows.is_empty() || rows.len() > 10 {
        return Err("BOOK_LEVEL_INVALID".into());
    }
    let mut out: Vec<(Decimal, Decimal, BookLevel)> = Vec::new();
    for row in rows {
        let price = row[0]
            .parse::<Decimal>()
            .map_err(|_| "BOOK_PRICE_INVALID")?;
        let size = row[1].parse::<Decimal>().map_err(|_| "BOOK_SIZE_INVALID")?;
        if price <= Decimal::ZERO || size <= Decimal::ZERO {
            return Err("BOOK_LEVEL_INVALID".into());
        }
        if out.last().is_some_and(|(prev, _, _)| {
            (ascending && price <= *prev) || (!ascending && price >= *prev)
        }) {
            return Err("BOOK_LEVEL_INVALID".into());
        }
        let count = row[3].parse::<u64>().map_err(|_| "BOOK_LEVEL_INVALID")?;
        if count == 0 || row[2] != "0" {
            return Err("BOOK_LEVEL_INVALID".into());
        }
        out.push((
            price,
            size,
            BookLevel {
                price: row[0].clone(),
                size: row[1].clone(),
                order_count: Some(row[3].clone()),
            },
        ));
    }
    Ok(out)
}

fn sweep(levels: &[(Decimal, Decimal, BookLevel)], qty: Decimal) -> Result<Decimal, String> {
    let mut filled = Decimal::ZERO;
    let mut cost = Decimal::ZERO;
    for (price, size, _) in levels {
        let take = (qty - filled).min(*size);
        filled = filled.checked_add(take).ok_or("BOOK_OVERFLOW")?;
        cost = cost
            .checked_add(price.checked_mul(take).ok_or("BOOK_OVERFLOW")?)
            .ok_or("BOOK_OVERFLOW")?;
        if filled == qty {
            return cost.checked_div(filled).ok_or("BOOK_OVERFLOW".into());
        }
    }
    Err("INSUFFICIENT_BOOK_DEPTH".into())
}

fn summarize(
    bytes: &[u8],
    instrument: &str,
    size: Option<&str>,
    now: u64,
) -> Result<Value, String> {
    validate_request(instrument, size)?;
    let book: RestBook = one(bytes, "BOOK_RESPONSE_INVALID")?;
    let ts = book
        .ts
        .parse::<u64>()
        .map_err(|_| "BOOK_TIMESTAMP_INVALID")?;
    if ts == 0 || ts > now || now - ts > MAX_AGE_MS {
        return Err("MICROSTRUCTURE_FRESH_BOOK_REQUIRED".into());
    }
    let asks = side(&book.asks, true)?;
    let bids = side(&book.bids, false)?;
    let (spread, sweep_result) = calculate(&asks, &bids, size)?;
    let levels = |items: &[(Decimal, Decimal, BookLevel)]| {
        items
            .iter()
            .map(|(_, _, level)| level.clone())
            .collect::<Vec<_>>()
    };
    wire_result(MicrostructureResult {
        schema: "okx.market.microstructure/v1",
        instrument,
        quality: "degraded",
        source: Some("okx_public_rest_snapshot"),
        evidence: Some("standalone_snapshot_not_contiguous_ws"),
        reference_generation: None,
        generation: None,
        book_sequence: None,
        book_exchange_timestamp_ms: Cow::Owned(ts.to_string()),
        spread_bps: spread,
        asks: levels(&asks),
        bids: levels(&bids),
        sweep: sweep_result,
        mark_price: None,
        index_price: None,
        funding: None,
        open_interest: None,
    })
}

fn calculate<'a>(
    asks: &[(Decimal, Decimal, BookLevel)],
    bids: &[(Decimal, Decimal, BookLevel)],
    size: Option<&'a str>,
) -> Result<(String, Option<SweepEstimate<'a>>), String> {
    let ask = asks[0].0;
    let bid = bids[0].0;
    if ask <= bid {
        return Err("BOOK_SPREAD_INVALID".into());
    }
    let spread = ask
        .checked_sub(bid)
        .and_then(|v| v.checked_mul(Decimal::from(20_000)))
        .and_then(|v| bid.checked_add(ask).and_then(|sum| v.checked_div(sum)))
        .ok_or("BOOK_OVERFLOW")?
        .normalize()
        .to_string();
    let sweep_result = size
        .map(|size| {
            let qty = Decimal::from_str_exact(size).map_err(|_| "SIZE_INVALID")?;
            let buy = sweep(asks, qty)?;
            let sell = sweep(bids, qty)?;
            let impact = |delta: Decimal, base: Decimal| {
                delta
                    .checked_mul(Decimal::from(10_000))
                    .and_then(|value| value.checked_div(base))
                    .map(|value| value.normalize().to_string())
                    .ok_or("BOOK_OVERFLOW")
            };
            Ok::<_, String>(SweepEstimate {
                size_contracts: size,
                buy_vwap: buy.normalize().to_string(),
                sell_vwap: sell.normalize().to_string(),
                buy_impact_bps: impact(buy - ask, ask)?,
                sell_impact_bps: impact(bid - sell, bid)?,
            })
        })
        .transpose()?;
    Ok((spread, sweep_result))
}

fn ws_side(
    levels: &[BookLevel],
    ascending: bool,
) -> Result<Vec<(Decimal, Decimal, BookLevel)>, String> {
    let mut result = Vec::new();
    for level in levels.iter().take(10) {
        let price = level
            .price
            .parse::<Decimal>()
            .map_err(|_| "BOOK_PRICE_INVALID")?;
        let size = level
            .size
            .parse::<Decimal>()
            .map_err(|_| "BOOK_SIZE_INVALID")?;
        if price <= Decimal::ZERO
            || size <= Decimal::ZERO
            || result.last().is_some_and(|(previous, _, _)| {
                if ascending {
                    price <= *previous
                } else {
                    price >= *previous
                }
            })
        {
            return Err("BOOK_LEVEL_INVALID".into());
        }
        result.push((price, size, level.clone()));
    }
    if result.is_empty() {
        return Err("BOOK_LEVEL_INVALID".into());
    }
    Ok(result)
}

pub(crate) fn websocket_microstructure(
    snapshot: &crate::public_ws::Snapshot,
    size: Option<&str>,
) -> Result<Value, String> {
    validate_request(&snapshot.market.instrument_id, size)?;
    let asks = ws_side(&snapshot.asks, true)?;
    let bids = ws_side(&snapshot.bids, false)?;
    let (spread, sweep_result) = calculate(&asks, &bids, size)?;
    let levels = |items: &[(Decimal, Decimal, BookLevel)]| {
        items
            .iter()
            .map(|(_, _, level)| level.clone())
            .collect::<Vec<_>>()
    };
    wire_result(MicrostructureResult {
        schema: "okx.market.microstructure/v1",
        instrument: &snapshot.market.instrument_id,
        quality: "complete",
        source: None,
        evidence: None,
        reference_generation: Some(&snapshot.market.reference_generation),
        generation: Some(snapshot.generation),
        book_sequence: Some(snapshot.book_sequence),
        book_exchange_timestamp_ms: Cow::Borrowed(&snapshot.book_exchange_timestamp_ms),
        spread_bps: spread,
        asks: levels(&asks),
        bids: levels(&bids),
        sweep: sweep_result,
        mark_price: Some(&snapshot.market.mark_price),
        index_price: Some(&snapshot.market.index_price),
        funding: snapshot.market.funding.as_ref(),
        open_interest: Some(&snapshot.market.open_interest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research_domain::observation_model::{
        FundingState, IndexPriceState, InstrumentType, MarkPriceState, MarketSnapshot,
        OpenInterestState, TickerState,
    };
    use serde_json::json;

    fn fixture() -> Vec<u8> {
        br#"{"code":"0","data":[{"ts":"10000","asks":[["101","2","0","1"],["102","2","0","1"]],"bids":[["99","2","0","1"],["98","2","0","1"]]}]}"#.to_vec()
    }

    fn levels(ascending: bool) -> Vec<BookLevel> {
        let prices = if ascending {
            ["101", "102"]
        } else {
            ["99", "98"]
        };
        prices
            .into_iter()
            .map(|price| BookLevel {
                price: price.to_owned(),
                size: "2".into(),
                order_count: Some("1".into()),
            })
            .collect()
    }

    fn ws_fixture() -> crate::public_ws::Snapshot {
        crate::public_ws::Snapshot {
            market: MarketSnapshot {
                schema: "okx.market.snapshot/v1".into(),
                instrument_id: "BTC-USDT-SWAP".into(),
                instrument_type: InstrumentType::Swap,
                underlying: "BTC-USDT".into(),
                reference_generation: "ref-generation".into(),
                market_generation: "market-generation".into(),
                source_received_at: "2026-11-30T00:00:00Z".into(),
                ticker: TickerState {
                    last: "100".into(),
                    last_size: "1".into(),
                    best_ask: "101".into(),
                    best_ask_size: "2".into(),
                    best_bid: "99".into(),
                    best_bid_size: "2".into(),
                    open_24h: None,
                    high_24h: None,
                    low_24h: None,
                    volume_currency_24h: None,
                    volume_24h: None,
                    exchange_timestamp_ms: "10000".into(),
                },
                mark_price: MarkPriceState {
                    price: "100".into(),
                    exchange_timestamp_ms: "10000".into(),
                },
                index_price: IndexPriceState {
                    index_id: "BTC-USDT".into(),
                    price: "100".into(),
                    exchange_timestamp_ms: "10000".into(),
                },
                funding: Some(FundingState {
                    rate: "0.0001".into(),
                    funding_time_ms: "10000".into(),
                    next_funding_time_ms: "20000".into(),
                    premium: None,
                    min_rate: None,
                    max_rate: None,
                    exchange_timestamp_ms: "10000".into(),
                }),
                open_interest: OpenInterestState {
                    contracts: "10".into(),
                    currency: None,
                    usd: None,
                    exchange_timestamp_ms: "10000".into(),
                },
            },
            asks: levels(true),
            bids: levels(false),
            generation: 7,
            book_sequence: 11,
            book_exchange_timestamp_ms: "10000".into(),
        }
    }

    #[test]
    fn rest_business_dto_preserves_full_nullable_wire_shape() {
        let value = summarize(&fixture(), "BTC-USDT-SWAP", Some("1"), 10000).unwrap();
        assert_eq!(
            value,
            json!({
                "schema": "okx.market.microstructure/v1",
                "instrument": "BTC-USDT-SWAP",
                "quality": "degraded",
                "source": "okx_public_rest_snapshot",
                "evidence": "standalone_snapshot_not_contiguous_ws",
                "reference_generation": null,
                "generation": null,
                "book_sequence": null,
                "book_exchange_timestamp_ms": "10000",
                "spread_bps": "200",
                "asks": [
                    {"price":"101","size":"2","order_count":"1"},
                    {"price":"102","size":"2","order_count":"1"}
                ],
                "bids": [
                    {"price":"99","size":"2","order_count":"1"},
                    {"price":"98","size":"2","order_count":"1"}
                ],
                "sweep": {
                    "size_contracts": "1",
                    "buy_vwap": "101",
                    "sell_vwap": "99",
                    "buy_impact_bps": "0",
                    "sell_impact_bps": "0"
                },
                "mark_price": null,
                "index_price": null,
                "funding": null,
                "open_interest": null
            })
        );
        let without_sweep = summarize(&fixture(), "BTC-USDT-SWAP", None, 10000).unwrap();
        assert!(without_sweep.as_object().unwrap().contains_key("sweep"));
        assert!(without_sweep["sweep"].is_null());
    }

    #[test]
    fn websocket_business_dto_preserves_full_wire_and_missing_source_fields() {
        let result = websocket_microstructure(&ws_fixture(), Some("1")).unwrap();
        assert_eq!(
            result,
            json!({
                "schema": "okx.market.microstructure/v1",
                "instrument": "BTC-USDT-SWAP",
                "quality": "complete",
                "reference_generation": "ref-generation",
                "generation": 7,
                "book_sequence": 11,
                "book_exchange_timestamp_ms": "10000",
                "spread_bps": "200",
                "asks": [
                    {"price":"101","size":"2","order_count":"1"},
                    {"price":"102","size":"2","order_count":"1"}
                ],
                "bids": [
                    {"price":"99","size":"2","order_count":"1"},
                    {"price":"98","size":"2","order_count":"1"}
                ],
                "sweep": {
                    "size_contracts": "1",
                    "buy_vwap": "101",
                    "sell_vwap": "99",
                    "buy_impact_bps": "0",
                    "sell_impact_bps": "0"
                },
                "mark_price": {"price":"100","exchange_timestamp_ms":"10000"},
                "index_price": {"index_id":"BTC-USDT","price":"100","exchange_timestamp_ms":"10000"},
                "funding": {
                    "rate":"0.0001","funding_time_ms":"10000","next_funding_time_ms":"20000",
                    "premium":null,"min_rate":null,"max_rate":null,"exchange_timestamp_ms":"10000"
                },
                "open_interest": {
                    "contracts":"10","currency":null,"usd":null,"exchange_timestamp_ms":"10000"
                }
            })
        );
        assert!(result.get("source").is_none());
        assert!(result.get("evidence").is_none());
    }

    #[test]
    fn ws_dto_rejects_broken_books_before_encoding() {
        let mut broken = ws_fixture();
        broken.bids[0].price = "101".into();
        assert_eq!(
            websocket_microstructure(&broken, None).unwrap_err(),
            "BOOK_SPREAD_INVALID"
        );
        let mut broken = ws_fixture();
        broken.asks[1].size = "0".into();
        assert_eq!(
            websocket_microstructure(&broken, None).unwrap_err(),
            "BOOK_LEVEL_INVALID"
        );
    }
    #[test]
    fn standalone_snapshot_and_sweep_are_honest() {
        let v = summarize(&fixture(), "BTC-USDT-SWAP", Some("3"), 10000).unwrap();
        assert_eq!(v["quality"], "degraded");
        assert!(v["book_sequence"].is_null());
        assert_eq!(v["spread_bps"], "200");
        assert_eq!(v["sweep"]["buy_vwap"], "101.33333333333333333333333333");
        assert!(summarize(&fixture(), "BTC-USDT-SWAP", Some("5"), 10000).is_err());
    }
    #[test]
    fn rejects_stale_invalid_and_broken_books() {
        assert!(summarize(&fixture(), "BTC-USDT-SWAP", None, 12001).is_err());
        assert!(summarize(&fixture(), "BTC-USDT-SWAP", Some("0"), 10000).is_err());
        assert!(summarize(&fixture(), "../BTC", None, 10000).is_err());
        let crossed = String::from_utf8(fixture())
            .unwrap()
            .replace("\"99\"", "\"101\"");
        assert!(summarize(crossed.as_bytes(), "BTC-USDT-SWAP", None, 10000).is_err());
        let unsorted = String::from_utf8(fixture())
            .unwrap()
            .replace("\"102\"", "\"100\"");
        assert!(summarize(unsorted.as_bytes(), "BTC-USDT-SWAP", None, 10000).is_err());
    }
}
