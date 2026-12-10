//! Native cash limit-order body. No derivative fields and no transport
//! or financial authorization owned by this module.
use super::{
    ApiOrderSide, ApiOrderType, ApiTriggerPriceType, OkxError, TradeAlgoOrderDetails,
    TradeOrderDetails, validate_client_id, validate_instrument_id,
};
use rust_decimal::Decimal;
use serde::Serialize;

fn cash_quote_currency(instrument: &str) -> Result<&str, OkxError> {
    validate_instrument_id(instrument)?;
    let mut parts = instrument.split('-');
    let base = parts.next().unwrap_or_default();
    let quote = parts.next().unwrap_or_default();
    let asset = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    if !asset(base) || !asset(quote) || base == quote || parts.next().is_some() {
        return Err(OkxError::Config("SPOT_ORDER_PAIR_INVALID".into()));
    }
    Ok(quote)
}

/// The exact bounded SPOT order terms, before a durable client ID is assigned.
/// sz is in BASE units; px is quote per base. Market sizing and automatic
/// price amendment are deliberately not part of this contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CashPlaceOrderTerms {
    #[serde(rename = "instId")]
    instrument_id: String,
    #[serde(rename = "tdMode")]
    mode: &'static str,
    side: ApiOrderSide,
    #[serde(rename = "ordType")]
    order_type: ApiOrderType,
    #[serde(rename = "sz")]
    size: String,
    #[serde(rename = "px")]
    price: String,
    #[serde(rename = "tradeQuoteCcy")]
    quote_currency: String,
    #[serde(rename = "pxAmendType")]
    price_amendment: &'static str,
}

impl CashPlaceOrderTerms {
    pub fn new(
        instrument: &str,
        side: ApiOrderSide,
        order_type: ApiOrderType,
        base_size: Decimal,
        price: Decimal,
    ) -> Result<Self, OkxError> {
        let quote = cash_quote_currency(instrument)?;
        if base_size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(OkxError::Config("SPOT_ORDER_AMOUNT_INVALID".into()));
        }
        Ok(Self {
            instrument_id: instrument.to_owned(),
            mode: "cash",
            side,
            order_type,
            size: base_size.normalize().to_string(),
            price: price.normalize().to_string(),
            quote_currency: quote.to_owned(),
            price_amendment: "0",
        })
    }

    /// The caller obtains this exact client ID from the existing durable
    /// intent. Constructing a request does not reserve funds or permit POST.
    pub fn with_client_order_id(
        self,
        client_order_id: &str,
    ) -> Result<CashPlaceOrderRequest, OkxError> {
        validate_client_id("clOrdId", client_order_id)?;
        Ok(CashPlaceOrderRequest {
            terms: self,
            client_order_id: client_order_id.to_owned(),
        })
    }
}

/// A checked request for the original TradeApi place-order transport.
/// Protection creation and reconciliation remain the execution owner's job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CashPlaceOrderRequest {
    #[serde(flatten)]
    terms: CashPlaceOrderTerms,
    #[serde(rename = "clOrdId")]
    client_order_id: String,
}

impl CashPlaceOrderRequest {
    pub(super) fn instrument_id(&self) -> &str {
        &self.terms.instrument_id
    }

    pub(super) fn validate(&self) -> Result<(), OkxError> {
        validate_instrument_id(self.instrument_id())?;
        validate_client_id("clOrdId", &self.client_order_id)
    }
}

/// An independent SPOT stop-loss on already owned base units. This is not
/// an attached stop, does not borrow, and carries no derivative fields.
/// Construction is wire validation only; the Engine must authorize and
/// durably claim the actual protective sale before using the transport.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CashStopOrderRequest {
    #[serde(rename = "instId")]
    instrument_id: String,
    #[serde(rename = "tdMode")]
    mode: &'static str,
    side: ApiOrderSide,
    #[serde(rename = "ordType")]
    order_type: &'static str,
    #[serde(rename = "sz")]
    size: String,
    #[serde(rename = "tradeQuoteCcy")]
    quote_currency: String,
    #[serde(rename = "algoClOrdId")]
    client_order_id: String,
    #[serde(rename = "slTriggerPx")]
    trigger_price: String,
    #[serde(rename = "slTriggerPxType")]
    trigger_basis: ApiTriggerPriceType,
    #[serde(rename = "slOrdPx")]
    execution_price: &'static str,
}

impl CashStopOrderRequest {
    pub fn new(
        instrument: &str,
        client_order_id: &str,
        base_size: Decimal,
        trigger_price: Decimal,
    ) -> Result<Self, OkxError> {
        let quote = cash_quote_currency(instrument)?;
        validate_client_id("algoClOrdId", client_order_id)?;
        if base_size <= Decimal::ZERO || trigger_price <= Decimal::ZERO {
            return Err(OkxError::Config("SPOT_STOP_AMOUNT_INVALID".into()));
        }
        Ok(Self {
            instrument_id: instrument.to_owned(),
            mode: "cash",
            side: ApiOrderSide::Sell,
            order_type: "conditional",
            size: base_size.normalize().to_string(),
            quote_currency: quote.to_owned(),
            client_order_id: client_order_id.to_owned(),
            trigger_price: trigger_price.normalize().to_string(),
            trigger_basis: ApiTriggerPriceType::Last,
            execution_price: "-1",
        })
    }

    pub fn instrument_id(&self) -> &str {
        &self.instrument_id
    }

    pub fn client_order_id(&self) -> &str {
        &self.client_order_id
    }

    /// An ACK does not prove a live stop. Verify the independently observed
    /// exact native order and reject a foreign, resized, inactive or TP order.
    pub fn verify_live(&self, source: &TradeAlgoOrderDetails) -> Result<(), OkxError> {
        self.verify_terms(source)?;
        if source.state != "live"
            || !matches!(source.failure_code.as_str(), "" | "0")
            || !source.child_order_ids.is_empty()
            || !source.latest_order_id.is_empty()
        {
            return Err(OkxError::Response(
                "SPOT_STOP_LIVE_SOURCE_UNVERIFIED".into(),
            ));
        }
        Ok(())
    }

    fn verify_terms(&self, source: &TradeAlgoOrderDetails) -> Result<(), OkxError> {
        let same_decimal =
            |left: &str, right: &str| match (left.parse::<Decimal>(), right.parse::<Decimal>()) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
        if source.instrument_id != self.instrument_id
            || source.client_order_id != self.client_order_id
            || source.algo_order_id.is_empty()
            || !source.algo_order_id.bytes().all(|b| b.is_ascii_digit())
            || !matches!(source.target_currency.as_str(), "" | "base_ccy")
            || source.trade_mode != "cash"
            || source.side != "sell"
            || source.order_type != "conditional"
            || !matches!(source.position_side.as_str(), "" | "net")
            || !source.close_fraction.is_empty()
            || !source.child_algo_ids.is_empty()
            || !source.take_profit_trigger_price.is_empty()
            || !source.take_profit_order_price.is_empty()
            || source.stop_loss_trigger_price_type != "last"
            || source.stop_loss_order_price != "-1"
            || !same_decimal(&source.size, &self.size)
            || !same_decimal(&source.stop_loss_trigger_price, &self.trigger_price)
        {
            return Err(OkxError::Response("SPOT_STOP_TERMS_UNVERIFIED".into()));
        }
        Ok(())
    }

    /// A terminal algo may be canceled or fail before creating a child.
    /// Require explicit zero actual size, native identity and terminal time.
    /// A partial failure, unknown state or absent quantity is not proof.
    pub fn verify_no_child_terminal(
        &self,
        source: &TradeAlgoOrderDetails,
    ) -> Result<i64, OkxError> {
        self.verify_terms(source)?;
        let invalid = || OkxError::Response("SPOT_STOP_NO_CHILD_UNVERIFIED".into());
        let updated = source
            .update_time_ms
            .parse::<i64>()
            .map_err(|_| invalid())?;
        let valid_state = match source.state.as_str() {
            "canceled" => matches!(source.failure_code.as_str(), "" | "0"),
            "order_failed" => source
                .failure_code
                .parse::<u32>()
                .is_ok_and(|code| code > 0),
            _ => false,
        };
        if !valid_state
            || updated <= 0
            || source.actual_size.parse::<Decimal>().ok() != Some(Decimal::ZERO)
            || !source.latest_order_id.is_empty()
            || !source.child_order_ids.is_empty()
            || (!source.trigger_time_ms.is_empty()
                && source
                    .trigger_time_ms
                    .parse::<i64>()
                    .ok()
                    .is_none_or(|t| t < 0 || t > updated))
        {
            return Err(invalid());
        }
        Ok(updated)
    }

    /// Recover the entire native child list, not only the latest order.
    /// Every ordinary order must be independently read and verified.
    pub fn triggered_order_ids<'a>(
        &self,
        source: &'a TradeAlgoOrderDetails,
    ) -> Result<&'a [String], OkxError> {
        self.verify_terms(source)?;
        let invalid = || OkxError::Response("SPOT_STOP_TRIGGER_SOURCE_UNVERIFIED".into());
        let trigger = source
            .trigger_time_ms
            .parse::<i64>()
            .map_err(|_| invalid())?;
        let valid_state = match source.state.as_str() {
            "effective" => matches!(source.failure_code.as_str(), "" | "0"),
            "partially_failed" => {
                source
                    .failure_code
                    .parse::<u32>()
                    .is_ok_and(|code| code > 0)
                    && source
                        .update_time_ms
                        .parse::<i64>()
                        .is_ok_and(|updated| updated >= trigger)
            }
            _ => false,
        };
        if !valid_state || trigger <= 0 {
            return Err(invalid());
        }
        let ids = &source.child_order_ids;
        let unique: std::collections::BTreeSet<_> = ids.iter().collect();
        if ids.is_empty()
            || ids.len() > 100
            || unique.len() != ids.len()
            || ids
                .iter()
                .any(|id| id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()))
            || (!source.latest_order_id.is_empty() && !ids.contains(&source.latest_order_id))
        {
            return Err(invalid());
        }
        Ok(ids)
    }

    /// Require the ordinary signed order to independently point back at the
    /// same native algo, with a bounded BASE market sale and causal times.
    pub fn verify_triggered_order(
        &self,
        source: &TradeAlgoOrderDetails,
        order: &TradeOrderDetails,
    ) -> Result<(), OkxError> {
        let ids = self.triggered_order_ids(source)?;
        let invalid = || OkxError::Response("SPOT_STOP_CHILD_ORDER_UNVERIFIED".into());
        let size = order.size.parse::<Decimal>().map_err(|_| invalid())?;
        let limit = self.size.parse::<Decimal>().map_err(|_| invalid())?;
        let filled = order
            .accumulated_fill_size
            .parse::<Decimal>()
            .map_err(|_| invalid())?;
        let trigger = source
            .trigger_time_ms
            .parse::<i64>()
            .map_err(|_| invalid())?;
        let created = order
            .creation_time_ms
            .parse::<i64>()
            .map_err(|_| invalid())?;
        let updated = order.update_time_ms.parse::<i64>().map_err(|_| invalid())?;
        if order.instrument_id != self.instrument_id
            || !ids.contains(&order.order_id)
            || order.parent_algo_id != source.algo_order_id
            || (!order.parent_algo_client_id.is_empty()
                && order.parent_algo_client_id != self.client_order_id)
            || order.side != "sell"
            || order.trade_mode != "cash"
            || order.order_type != "market"
            || !matches!(order.position_side.as_str(), "" | "net")
            || !matches!(
                order.state.as_str(),
                "live" | "partially_filled" | "filled" | "canceled"
            )
            || size <= Decimal::ZERO
            || size > limit
            || filled < Decimal::ZERO
            || filled > size
            || (order.state == "filled" && filled != size)
            || (order.state == "live" && filled != Decimal::ZERO)
            || (order.state == "partially_filled" && (filled <= Decimal::ZERO || filled >= size))
            || created < trigger
            || updated < created
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trade::VenuePlaceOrder;
    use serde_json::json;

    #[test]
    fn cash_stop_trigger_requires_independent_exact_child_order() {
        let request =
            CashStopOrderRequest::new("BTC-USDT", "cashstop001", Decimal::ONE, Decimal::from(100))
                .unwrap();
        let algo = json!({
            "instId":"BTC-USDT","algoId":"123","algoClOrdId":"cashstop001",
            "state":"effective","tdMode":"cash","side":"sell","ordType":"conditional",
            "sz":"1","slTriggerPx":"100","slTriggerPxType":"last","slOrdPx":"-1",
            "ordId":"456","ordIdList":["456"],"triggerTime":"50","failCode":"0","tgtCcy":"base_ccy"
        });
        let child = json!({
            "instId":"BTC-USDT","ordId":"456","algoId":"123","algoClOrdId":"cashstop001",
            "side":"sell","tdMode":"cash","ordType":"market","sz":"1","accFillSz":"0.4",
            "state":"partially_filled","cTime":"50","uTime":"51"
        });
        let source = serde_json::from_value(algo.clone()).unwrap();
        assert_eq!(request.triggered_order_ids(&source).unwrap(), ["456"]);
        assert!(request.verify_live(&source).is_err());
        request
            .verify_triggered_order(&source, &serde_json::from_value(child.clone()).unwrap())
            .unwrap();
        for (field, value) in [
            ("algoId", "124"),
            ("ordId", "457"),
            ("side", "buy"),
            ("ordType", "limit"),
            ("tdMode", "cross"),
            ("sz", "2"),
            ("accFillSz", "1.1"),
            ("state", "filled"),
            ("cTime", "49"),
            ("algoClOrdId", "foreign"),
        ] {
            let mut bad = child.clone();
            bad[field] = json!(value);
            assert!(
                request
                    .verify_triggered_order(&source, &serde_json::from_value(bad).unwrap())
                    .is_err()
            );
        }
        let mut multiple = algo.clone();
        multiple["ordIdList"] = json!(["456", "457"]);
        let multiple = serde_json::from_value(multiple).unwrap();
        assert_eq!(
            request.triggered_order_ids(&multiple).unwrap(),
            ["456", "457"]
        );
        request
            .verify_triggered_order(&multiple, &serde_json::from_value(child.clone()).unwrap())
            .unwrap();
        for ids in [json!([]), json!(["456", "456"]), json!(["457"])] {
            let mut bad = algo.clone();
            bad["ordIdList"] = ids;
            assert!(
                request
                    .triggered_order_ids(&serde_json::from_value(bad).unwrap())
                    .is_err()
            );
        }
    }

    #[test]
    fn cash_stop_partial_failure_requires_exact_single_child_and_terminal_time() {
        let request =
            CashStopOrderRequest::new("BTC-USDT", "cashstop001", Decimal::ONE, Decimal::from(100))
                .unwrap();
        let algo = json!({
            "instId":"BTC-USDT","algoId":"123","algoClOrdId":"cashstop001",
            "state":"partially_failed","tdMode":"cash","side":"sell","ordType":"conditional",
            "sz":"1","slTriggerPx":"100","slTriggerPxType":"last","slOrdPx":"-1",
            "ordId":"456","ordIdList":["456"],"triggerTime":"50","uTime":"52","failCode":"51008"
        });
        let child = json!({
            "instId":"BTC-USDT","ordId":"456","algoId":"123","algoClOrdId":"cashstop001",
            "side":"sell","tdMode":"cash","ordType":"market","sz":"0.4","accFillSz":"0.2",
            "state":"canceled","cTime":"50","uTime":"51"
        });
        let source = serde_json::from_value(algo.clone()).unwrap();
        let order = serde_json::from_value(child).unwrap();
        request.verify_triggered_order(&source, &order).unwrap();
        assert!(request.verify_no_child_terminal(&source).is_err());
        for (field, value) in [
            ("failCode", json!("0")),
            ("uTime", json!("49")),
            ("uTime", json!("")),
            ("ordIdList", json!(["456", "456"])),
            ("subAlgoIdList", json!(["789"])),
            ("ordId", json!("457")),
        ] {
            let mut bad = algo.clone();
            bad[field] = value;
            assert!(
                request
                    .verify_triggered_order(&serde_json::from_value(bad).unwrap(), &order)
                    .is_err()
            );
        }
    }

    #[test]
    fn cash_stop_terminal_without_child_requires_explicit_zero_and_exact_state() {
        let request =
            CashStopOrderRequest::new("BTC-USDT", "cashstop001", Decimal::ONE, Decimal::from(100))
                .unwrap();
        let canceled = json!({
            "instId":"BTC-USDT","algoId":"123","algoClOrdId":"cashstop001",
            "state":"canceled","tdMode":"cash","side":"sell","ordType":"conditional",
            "sz":"1","slTriggerPx":"100","slTriggerPxType":"last","slOrdPx":"-1",
            "ordId":"","ordIdList":[],"actualSz":"0","uTime":"55","failCode":""
        });
        let source = serde_json::from_value(canceled.clone()).unwrap();
        assert_eq!(request.verify_no_child_terminal(&source).unwrap(), 55);
        let mut failed = canceled.clone();
        failed["state"] = json!("order_failed");
        failed["failCode"] = json!("51008");
        assert_eq!(
            request
                .verify_no_child_terminal(&serde_json::from_value(failed).unwrap())
                .unwrap(),
            55
        );
        for (field, value) in [
            ("state", json!("partially_failed")),
            ("state", json!("order_failed")),
            ("actualSz", json!("")),
            ("actualSz", json!("0.001")),
            ("ordIdList", json!(["456"])),
            ("subAlgoIdList", json!(["789"])),
            ("ordId", json!("456")),
            ("algoClOrdId", json!("foreign")),
            ("uTime", json!("0")),
            ("triggerTime", json!("56")),
        ] {
            let mut bad = canceled.clone();
            bad[field] = value;
            assert!(
                request
                    .verify_no_child_terminal(&serde_json::from_value(bad).unwrap())
                    .is_err()
            );
        }
    }

    #[test]
    fn bounded_spot_wire_is_native_buy_and_sell() {
        for (side, order_type, wire_side, wire_type) in [
            (ApiOrderSide::Buy, ApiOrderType::Fok, "buy", "fok"),
            (ApiOrderSide::Sell, ApiOrderType::Ioc, "sell", "ioc"),
            (ApiOrderSide::Buy, ApiOrderType::Limit, "buy", "limit"),
            (
                ApiOrderSide::Sell,
                ApiOrderType::PostOnly,
                "sell",
                "post_only",
            ),
        ] {
            let terms = CashPlaceOrderTerms::new(
                "BTC-USDT",
                side,
                order_type,
                Decimal::new(125, 3),
                Decimal::new(10000, 2),
            )
            .unwrap();
            let preview = serde_json::to_value(&terms).unwrap();
            assert!(preview.get("clOrdId").is_none());
            let request = terms.with_client_order_id("cashOrder1").unwrap();
            let venue = VenuePlaceOrder::from(&request);
            venue.validate().unwrap();
            assert_eq!(venue.instrument_id(), "BTC-USDT");
            assert_eq!(
                serde_json::to_value(venue).unwrap(),
                json!({
                    "instId": "BTC-USDT",
                    "tdMode": "cash",
                    "side": wire_side,
                    "ordType": wire_type,
                    "sz": "0.125",
                    "px": "100",
                    "tradeQuoteCcy": "USDT",
                    "pxAmendType": "0",
                    "clOrdId": "cashOrder1"
                })
            );
        }
    }

    #[test]
    fn cash_stop_is_independent_native_sell_and_requires_exact_live_source() {
        let request = CashStopOrderRequest::new(
            "BTC-USDT",
            "cashStop1",
            Decimal::new(125, 3),
            Decimal::from(100),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "instId":"BTC-USDT", "tdMode":"cash", "side":"sell",
                "ordType":"conditional", "sz":"0.125", "tradeQuoteCcy":"USDT",
                "algoClOrdId":"cashStop1", "slTriggerPx":"100",
                "slTriggerPxType":"last", "slOrdPx":"-1"
            })
        );
        let live = json!({
            "instId":"BTC-USDT", "algoId":"123", "algoClOrdId":"cashStop1",
            "state":"live", "tdMode":"cash", "side":"sell",
            "ordType":"conditional", "sz":"0.1250", "slTriggerPx":"100.0",
            "slTriggerPxType":"last", "slOrdPx":"-1"
        });
        let source = serde_json::from_value(live.clone()).unwrap();
        request.verify_live(&source).unwrap();
        for (field, value) in [
            ("instId", "BTC-USDT-SWAP"),
            ("algoId", ""),
            ("algoClOrdId", "foreign"),
            ("state", "effective"),
            ("tdMode", "cross"),
            ("side", "buy"),
            ("ordType", "oco"),
            ("posSide", "long"),
            ("closeFraction", "1"),
            ("failCode", "51008"),
            ("tpTriggerPx", "200"),
            ("slTriggerPxType", "mark"),
            ("slOrdPx", "100"),
            ("sz", "0.124"),
            ("slTriggerPx", "99"),
        ] {
            let mut bad = live.clone();
            bad[field] = json!(value);
            assert!(
                request
                    .verify_live(&serde_json::from_value(bad).unwrap())
                    .is_err()
            );
        }
        assert!(
            CashStopOrderRequest::new("BTC-USDT-SWAP", "cashStop1", Decimal::ONE, Decimal::ONE)
                .is_err()
        );
        assert!(CashStopOrderRequest::new("BTC-USDT", "", Decimal::ONE, Decimal::ONE).is_err());
        assert!(
            CashStopOrderRequest::new("BTC-USDT", "cashStop1", Decimal::ZERO, Decimal::ONE)
                .is_err()
        );
    }

    #[test]
    fn cash_wire_refuses_wrong_pair_amount_and_client_identity() {
        let terms = |instrument, size, price| {
            CashPlaceOrderTerms::new(
                instrument,
                ApiOrderSide::Buy,
                ApiOrderType::Fok,
                size,
                price,
            )
        };
        for instrument in [
            "BTC-USDT-SWAP",
            "BTC-USDT-261225",
            "BTC-BTC",
            "BTC-",
            "-USDT",
            "btc-USDT",
            "BTC USDT",
        ] {
            assert!(terms(instrument, Decimal::ONE, Decimal::ONE).is_err());
        }
        assert!(terms("BTC-USDT", Decimal::ZERO, Decimal::ONE).is_err());
        assert!(terms("BTC-USDT", Decimal::ONE, -Decimal::ONE).is_err());
        for id in [
            "",
            "not-a-client-id",
            "abcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            assert!(
                terms("BTC-USDT", Decimal::ONE, Decimal::ONE)
                    .unwrap()
                    .with_client_order_id(id)
                    .is_err()
            );
        }
    }
}
