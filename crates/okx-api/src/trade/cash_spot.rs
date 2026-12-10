//! Native cash limit-order body. No derivative fields and no transport
//! or financial authorization owned by this module.
use super::{
    ApiOrderSide, ApiOrderType, ApiTriggerPriceType, OkxError, TradeAlgoOrderDetails,
    validate_client_id, validate_instrument_id,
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
        let same_decimal =
            |left: &str, right: &str| match (left.parse::<Decimal>(), right.parse::<Decimal>()) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
        if source.instrument_id != self.instrument_id
            || source.client_order_id != self.client_order_id
            || source.algo_order_id.is_empty()
            || source.state != "live"
            || source.trade_mode != "cash"
            || source.side != "sell"
            || source.order_type != "conditional"
            || !matches!(source.position_side.as_str(), "" | "net")
            || !source.close_fraction.is_empty()
            || !source.failure_code.is_empty()
            || !source.take_profit_trigger_price.is_empty()
            || !source.take_profit_order_price.is_empty()
            || source.stop_loss_trigger_price_type != "last"
            || source.stop_loss_order_price != "-1"
            || !same_decimal(&source.size, &self.size)
            || !same_decimal(&source.stop_loss_trigger_price, &self.trigger_price)
        {
            return Err(OkxError::Response(
                "SPOT_STOP_LIVE_SOURCE_UNVERIFIED".into(),
            ));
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
