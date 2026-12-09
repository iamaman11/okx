//! Cash SPOT uses asset units and signed fees, not contract mechanics.
use super::futures_basis::{exact_add, exact_mul};
use crate::{Fill, StoreError, StoreResult};
use rust_decimal::Decimal;

/// Address only: native product evidence must independently prove SPOT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CashSpotPair<'a> {
    pub base: &'a str,
    pub quote: &'a str,
}

impl<'a> CashSpotPair<'a> {
    pub fn parse(instrument: &'a str) -> Option<Self> {
        let (base, quote) = instrument.split_once('-')?;
        let valid = |asset: &str| {
            !asset.is_empty()
                && asset
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        (base != quote && valid(base) && valid(quote)).then_some(Self { base, quote })
    }
}

/// Signed account cash movements for a single execution. The fee retains
/// the exchange's sign and currency. No FX, strategy PnL or send grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashSpotFillEffect {
    pub base_delta: Decimal,
    pub quote_delta: Decimal,
    pub gross_notional_quote: Decimal,
    pub fee_currency: String,
    pub signed_fee: Decimal,
    /// On a purchase, gross notional plus debited fee valued at fill price.
    /// A third-currency fee debit has no quote valuation in this fill alone.
    /// On sales, zero: sale proceeds do not refund the campaign entry cap.
    pub opening_cost_quote: Option<Decimal>,
}

pub fn cash_spot_fill_effect(fill: &Fill) -> StoreResult<CashSpotFillEffect> {
    let pair = CashSpotPair::parse(&fill.instrument_id)
        .ok_or(StoreError::Invalid("SPOT_FILL_PAIR_INVALID"))?;
    if fill.qty <= Decimal::ZERO
        || fill.price <= Decimal::ZERO
        || fill.currency.trim().is_empty()
        || !matches!(fill.side.as_str(), "buy" | "sell")
    {
        return Err(StoreError::Invalid("SPOT_FILL_INVALID"));
    }
    let add = |a, b| {
        exact_add(a, b).map_err(|_| StoreError::Invalid("SPOT_FILL_PRECISION_UNPROVEN"))
    };
    let mul = |a, b| {
        exact_mul(a, b).map_err(|_| StoreError::Invalid("SPOT_FILL_PRECISION_UNPROVEN"))
    };
    let notional = mul(fill.qty, fill.price)?;
    let buy = fill.side == "buy";
    let base_delta = if buy { fill.qty } else { -fill.qty };
    let quote_delta = if buy { -notional } else { notional };
    let base_delta = if fill.currency == pair.base {
        add(base_delta, fill.fee)?
    } else {
        base_delta
    };
    let quote_delta = if fill.currency == pair.quote {
        add(quote_delta, fill.fee)?
    } else {
        quote_delta
    };
    if (buy && (base_delta <= Decimal::ZERO || quote_delta >= Decimal::ZERO))
        || (!buy && (base_delta >= Decimal::ZERO || quote_delta <= Decimal::ZERO))
    {
        return Err(StoreError::Invalid("SPOT_FILL_CASH_DIRECTION_INVALID"));
    }
    let opening_cost_quote = if !buy {
        Some(Decimal::ZERO)
    } else if fill.fee >= Decimal::ZERO {
        Some(notional)
    } else if fill.currency == pair.quote {
        Some(add(notional, -fill.fee)?)
    } else if fill.currency == pair.base {
        Some(add(notional, mul(-fill.fee, fill.price)?)?)
    } else {
        None
    };
    Ok(CashSpotFillEffect {
        base_delta,
        quote_delta,
        gross_notional_quote: notional,
        fee_currency: fill.currency.clone(),
        signed_fee: fill.fee,
        opening_cost_quote,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(side: &str, currency: &str, fee: Decimal) -> Fill {
        Fill {
            side: side.into(),
            fill_id: "BTC-USDT:trade:order".into(),
            instrument_id: "BTC-USDT".into(),
            trade_id: "trade".into(),
            exchange_order_id: "order".into(),
            intent_id: None,
            time: 1,
            qty: Decimal::ONE,
            price: Decimal::from(100),
            fee,
            currency: currency.into(),
        }
    }

    #[test]
    fn cash_buy_and_sell_keep_native_asset_movements() {
        let base_fee = Decimal::new(-1, 3);
        let quote_fee = Decimal::new(-1, 1);
        let buy = cash_spot_fill_effect(&fill("buy", "BTC", base_fee)).unwrap();
        assert_eq!(buy.base_delta, Decimal::new(999, 3));
        assert_eq!(buy.quote_delta, Decimal::from(-100));
        assert_eq!(buy.opening_cost_quote, Some(Decimal::new(1001, 1)));
        let buy_quote = cash_spot_fill_effect(&fill("buy", "USDT", quote_fee)).unwrap();
        assert_eq!(buy_quote.base_delta, Decimal::ONE);
        assert_eq!(buy_quote.quote_delta, Decimal::new(-1001, 1));
        assert_eq!(buy_quote.opening_cost_quote, buy.opening_cost_quote);
        let sale = cash_spot_fill_effect(&fill("sell", "USDT", quote_fee)).unwrap();
        assert_eq!(sale.base_delta, -Decimal::ONE);
        assert_eq!(sale.quote_delta, Decimal::new(999, 1));
        assert_eq!(sale.opening_cost_quote, Some(Decimal::ZERO));
        let base_sale = cash_spot_fill_effect(&fill("sell", "BTC", base_fee)).unwrap();
        assert_eq!(base_sale.base_delta, Decimal::new(-1001, 3));
        assert_eq!(base_sale.quote_delta, Decimal::from(100));
    }

    #[test]
    fn rebates_never_refund_opening_turnover_and_third_asset_is_not_guessed() {
        let rebate = cash_spot_fill_effect(&fill("buy", "USDT", Decimal::ONE)).unwrap();
        assert_eq!(rebate.quote_delta, Decimal::from(-99));
        assert_eq!(rebate.opening_cost_quote, Some(Decimal::from(100)));
        let third = cash_spot_fill_effect(&fill("buy", "OKB", Decimal::new(-1, 2))).unwrap();
        assert_eq!(third.base_delta, Decimal::ONE);
        assert_eq!(third.quote_delta, Decimal::from(-100));
        assert_eq!(third.opening_cost_quote, None);
        assert_eq!(third.signed_fee, Decimal::new(-1, 2));
        assert!(cash_spot_fill_effect(&fill("buy", "BTC", -Decimal::ONE)).is_err());
    }
}
