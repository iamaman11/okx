//! Cash SPOT uses asset units and signed fees, not contract mechanics.
use super::exact_decimal;
use crate::{Fill, StoreError, StoreResult};
use rust_decimal::Decimal;

/// The definitive no-order placement failures admitted by cash sale settlement.
/// Other venue codes are not proof that no order exists.
pub fn cash_sale_definitive_rejection(code: &str) -> bool {
    matches!(code, "51000" | "51008")
}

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
    let precision = || StoreError::Invalid("SPOT_FILL_PRECISION_UNPROVEN");
    let add = |a, b| exact_decimal::add(a, b).ok_or_else(precision);
    let mul = |a, b| exact_decimal::mul(a, b).ok_or_else(precision);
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

/// Read the remaining native base units from the existing managed lots.
/// This is local inventory, not a signed venue balance or a sell permit.
pub fn cash_spot_owned_base(
    instrument: &str,
    intent_id: &str,
    lots: &[crate::StoredLot],
) -> StoreResult<Decimal> {
    if CashSpotPair::parse(instrument).is_none() || intent_id.is_empty() {
        return Err(StoreError::Invalid("SPOT_OWNED_INVENTORY_ADDRESS_INVALID"));
    }
    let mut total = Decimal::ZERO;
    let mut seen = std::collections::BTreeSet::new();
    for lot in lots
        .iter()
        .filter(|lot| lot.intent_id.as_deref() == Some(intent_id))
    {
        if lot.instrument_id != instrument
            || lot.side != "long"
            || lot.remaining_qty < Decimal::ZERO
            || lot.fill_id.as_ref().is_none_or(String::is_empty)
            || lot.cost <= Decimal::ZERO
            || !seen.insert(lot.lot_id.as_str())
        {
            return Err(StoreError::Invalid("SPOT_OWNED_INVENTORY_INVALID"));
        }
        total = exact_decimal::add(total, lot.remaining_qty)
            .ok_or(StoreError::Invalid("SPOT_OWNED_INVENTORY_PRECISION"))?;
    }
    Ok(total)
}

/// Derive updates to the original lots from one signed sell fill. The caller
/// must bind the fill to its immutable close intent and run this inside the
/// existing fill projection transaction, including its replay marker.
/// No financial entries are created here: actual fee/bill sources own them.
pub fn cash_spot_sale_lot_updates(
    original_intent: &str,
    fill: &Fill,
    lots: &[crate::StoredLot],
) -> StoreResult<Vec<crate::StoredLot>> {
    if fill.intent_id.as_deref().is_none_or(str::is_empty) {
        return Err(StoreError::Invalid("SPOT_SELL_FILL_IDENTITY_INVALID"));
    }
    owned_sale_lot_updates(original_intent, fill, lots)
}

/// The protective child is a different immutable identity from a manual
/// sale intent. Both invoke the same asset-debit calculation.
pub(crate) fn cash_spot_stop_lot_updates(
    trigger: &CashSpotStopTrigger,
    claim: &CashSpotStopClaim,
    fill: &Fill,
    lots: &[crate::StoredLot],
) -> StoreResult<Vec<crate::StoredLot>> {
    if fill.intent_id.is_some()
        || trigger.original_intent_id != claim.original_intent_id
        || trigger.original_plan_hash != claim.original_plan_hash
        || trigger.instrument_id != claim.instrument_id
        || trigger.stop_client_id != claim.client_order_id
        || fill.instrument_id != trigger.instrument_id
        || fill.exchange_order_id != trigger.order_id
        || fill.time < trigger.order_created_at_ms
    {
        return Err(StoreError::Invalid("SPOT_STOP_FILL_SOURCE_CONFLICT"));
    }
    owned_sale_lot_updates(&claim.original_intent_id, fill, lots)
}

fn owned_sale_lot_updates(
    original_intent: &str,
    fill: &Fill,
    lots: &[crate::StoredLot],
) -> StoreResult<Vec<crate::StoredLot>> {
    if fill.side != "sell" || fill.time <= 0 || original_intent.is_empty() {
        return Err(StoreError::Invalid("SPOT_SELL_FILL_IDENTITY_INVALID"));
    }
    let effect = cash_spot_fill_effect(fill)?;
    let debit = -effect.base_delta;
    let available = cash_spot_owned_base(&fill.instrument_id, original_intent, lots)?;
    if debit > available {
        return Err(StoreError::Invalid("SPOT_SELL_OWNED_BASE_INSUFFICIENT"));
    }
    let mut candidates = lots
        .iter()
        .filter(|lot| {
            lot.intent_id.as_deref() == Some(original_intent) && lot.remaining_qty > Decimal::ZERO
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| (a.opened_at, &a.lot_id).cmp(&(b.opened_at, &b.lot_id)));
    let mut remaining = debit;
    let mut updates = Vec::new();
    let range = || StoreError::Invalid("SPOT_SELL_LOT_PRECISION");
    for lot in candidates {
        if remaining == Decimal::ZERO {
            break;
        }
        if lot.opened_at > fill.time {
            return Err(StoreError::Invalid("SPOT_SELL_LOT_SOURCE_AFTER_FILL"));
        }
        let consumed = remaining.min(lot.remaining_qty);
        let rest = exact_decimal::sub(lot.remaining_qty, consumed).ok_or_else(range)?;
        remaining = exact_decimal::sub(remaining, consumed).ok_or_else(range)?;
        updates.push(crate::StoredLot {
            remaining_qty: rest,
            ..lot.clone()
        });
    }
    if remaining != Decimal::ZERO {
        return Err(StoreError::Invalid("SPOT_SELL_OWNED_BASE_INSUFFICIENT"));
    }
    Ok(updates)
}

/// All quantities are base units. The requested amount is a ceiling on
/// the TOTAL asset debit, including a possible fee in base. Peer debits
/// refer to other outstanding local sales, not already debited balances.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotSellInput {
    pub requested_base_debit: Decimal,
    pub owned_base: Decimal,
    pub available_base: Decimal,
    pub peer_base_debit: Decimal,
    pub lot_size: Decimal,
    pub min_base: Decimal,
    pub max_base: Decimal,
    pub fee_rate: Decimal,
    pub fee_in_base: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotSellQuote {
    pub order_base: Decimal,
    pub upper_base_fee: Decimal,
    pub upper_base_debit: Decimal,
    pub modeled_owned_remainder: Decimal,
}

/// The native SPOT market-stop limits and observed valuations. Never treat
/// either USDT size limit as BASE, or USD as USDT. The check is valid at
/// admission; the exchange still controls limits and price at the trigger.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopLimits {
    pub max_stop_usdt: Decimal,
    pub max_market_usdt: Decimal,
    pub max_market_usd: Decimal,
    pub observed_base_usdt: Decimal,
    pub observed_base_usd: Decimal,
    pub tick_size: Decimal,
}

impl CashSpotStopLimits {
    pub fn verify(&self, trigger: Decimal, quote: &CashSpotSellQuote) -> StoreResult<()> {
        if [
            self.max_stop_usdt,
            self.max_market_usdt,
            self.max_market_usd,
            self.observed_base_usdt,
            self.observed_base_usd,
            self.tick_size,
            trigger,
            quote.order_base,
        ]
        .into_iter()
        .any(|amount| amount <= Decimal::ZERO)
        {
            return Err(StoreError::Invalid("SPOT_STOP_MARKET_LIMIT_SOURCE_INVALID"));
        }
        if trigger.checked_rem(self.tick_size) != Some(Decimal::ZERO) {
            return Err(StoreError::Invalid("SPOT_STOP_TRIGGER_TICK_MISMATCH"));
        }
        let range = || StoreError::Invalid("SPOT_STOP_NOTIONAL_RANGE");
        let value_usdt = exact_decimal::mul(quote.order_base, self.observed_base_usdt.max(trigger))
            .ok_or_else(range)?;
        let value_usd =
            exact_decimal::mul(quote.order_base, self.observed_base_usd).ok_or_else(range)?;
        if value_usdt > self.max_stop_usdt {
            return Err(StoreError::Invalid("SPOT_STOP_MAX_STOP_USDT_EXCEEDED"));
        }
        if value_usdt > self.max_market_usdt {
            return Err(StoreError::Invalid("SPOT_STOP_MAX_MARKET_USDT_EXCEEDED"));
        }
        if value_usd > self.max_market_usd {
            return Err(StoreError::Invalid("SPOT_STOP_MAX_MARKET_USD_EXCEEDED"));
        }
        Ok(())
    }
}

/// The same deterministic address is used before rate admission, at the
/// durable SQL claim, and on recovery. It is not a send grant.
pub fn cash_spot_stop_client_id(
    scope: (&str, &str),
    id: &str,
    plan_hash: &str,
    attempt: u32,
) -> StoreResult<String> {
    use sha2::{Digest, Sha256};
    if !(1..=1000).contains(&attempt) {
        return Err(StoreError::Invalid("SPOT_STOP_ATTEMPT_RANGE"));
    }
    let identity = serde_json::to_vec(&("okx.cash-stop/v2", scope, id, plan_hash, attempt))
        .map_err(|_| StoreError::Invalid("SPOT_STOP_CLAIM_ENCODING"))?;
    let digest = format!("{:x}", Sha256::digest(identity));
    Ok(format!("s{}", &digest[..31]))
}

/// Immutable protective-sale claim recorded by the original financial owner.
/// A readback of this receipt is not a second venue-send grant.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopClaim {
    pub attempt: u32,
    pub original_intent_id: String,
    pub original_plan_hash: String,
    pub instrument_id: String,
    pub client_order_id: String,
    pub trigger_price: Decimal,
    pub quote: CashSpotSellQuote,
    pub input: CashSpotSellInput,
    pub limits: CashSpotStopLimits,
    pub sources: crate::CashSpotPlanSources,
    pub claimed_at_ms: i64,
}

/// Immutable exchange identity of the regular order created by one stop.
/// This is only attribution evidence, not proof of fills or financial release.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopTrigger {
    pub original_intent_id: String,
    pub original_plan_hash: String,
    pub instrument_id: String,
    pub stop_client_id: String,
    pub algo_id: String,
    pub order_id: String,
    pub order_client_id: String,
    pub order_base: Decimal,
    pub triggered_at_ms: i64,
    pub order_created_at_ms: i64,
    pub source_digest: String,
}

/// The native stop ended without a regular or algo child. This is not
/// a sale or a release of the original purchase risk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopNoChild {
    pub original_intent_id: String,
    pub original_plan_hash: String,
    pub instrument_id: String,
    pub stop_client_id: String,
    pub algo_id: String,
    pub state: String,
    pub failure_code: String,
    pub venue_updated_at_ms: i64,
    pub inventory_read_at_ms: i64,
    pub source_digest: String,
}

/// Signed terminal child observation, from an independently verified order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopTerminal {
    pub binding: CashSpotStopTrigger,
    pub state: crate::IntentState,
    pub filled_base: Decimal,
    pub venue_updated_at_ms: i64,
}

/// Exact terminal asset movements. Remaining BASE is the amount immediately
/// after this sale, not a current account balance or a central risk release.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotStopSettlement {
    pub stop_client_id: String,
    pub terminals: Vec<CashSpotStopTerminal>,
    pub base_debit: Decimal,
    pub net_quote_credit: Decimal,
    pub remaining_base: Decimal,
    pub source_digest: String,
}

/// Bounded sale quantity. No borrowing, short position, automatic dust
/// top-up, or permission to submit. Recheck sources at actual admission.
pub fn cash_spot_sell_quantity(input: &CashSpotSellInput) -> StoreResult<CashSpotSellQuote> {
    if input.requested_base_debit <= Decimal::ZERO
        || input.owned_base <= Decimal::ZERO
        || input.available_base < Decimal::ZERO
        || input.peer_base_debit < Decimal::ZERO
        || input.peer_base_debit > input.available_base
        || input.lot_size <= Decimal::ZERO
        || input.min_base <= Decimal::ZERO
        || input.max_base < input.min_base
        || input.fee_rate < Decimal::ZERO
        || input.fee_rate >= Decimal::ONE
    {
        return Err(StoreError::Invalid("SPOT_SELL_SOURCE_INVALID"));
    }
    let range = || StoreError::Invalid("SPOT_SELL_ARITHMETIC_RANGE");
    let available =
        exact_decimal::sub(input.available_base, input.peer_base_debit).ok_or_else(range)?;
    let cap = input
        .requested_base_debit
        .min(input.owned_base)
        .min(available);
    let fee_rate = if input.fee_in_base {
        input.fee_rate
    } else {
        Decimal::ZERO
    };
    let multiplier = exact_decimal::add(Decimal::ONE, fee_rate).ok_or_else(range)?;
    let quantity_cap = cap
        .checked_div(multiplier)
        .ok_or_else(range)?
        .min(input.max_base);
    let steps = quantity_cap
        .checked_div(input.lot_size)
        .ok_or_else(range)?
        .floor();
    let quantity = exact_decimal::mul(steps, input.lot_size).ok_or_else(range)?;
    if quantity < input.min_base || quantity <= Decimal::ZERO {
        return Err(StoreError::Invalid("SPOT_SELL_BELOW_MINIMUM"));
    }
    let fee = exact_decimal::mul(quantity, fee_rate).ok_or_else(range)?;
    let debit = exact_decimal::add(quantity, fee).ok_or_else(range)?;
    if quantity > input.max_base || debit > cap {
        return Err(StoreError::Invalid("SPOT_SELL_ROUNDING_EXCEEDS_OWN_FUNDS"));
    }
    Ok(CashSpotSellQuote {
        order_base: quantity,
        upper_base_fee: fee,
        upper_base_debit: debit,
        modeled_owned_remainder: exact_decimal::sub(input.owned_base, debit).ok_or_else(range)?,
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
    fn cash_sale_uses_only_owned_available_base_and_reserves_base_fee() {
        let mut input = CashSpotSellInput {
            requested_base_debit: Decimal::ONE,
            owned_base: Decimal::new(999, 3),
            available_base: Decimal::from(2),
            peer_base_debit: Decimal::ZERO,
            lot_size: Decimal::new(1, 2),
            min_base: Decimal::new(1, 2),
            max_base: Decimal::from(10),
            fee_rate: Decimal::new(1, 3),
            fee_in_base: false,
        };
        let quote = cash_spot_sell_quantity(&input).unwrap();
        assert_eq!(quote.order_base, Decimal::new(99, 2));
        assert_eq!(quote.modeled_owned_remainder, Decimal::new(9, 3));
        input.fee_in_base = true;
        let quote = cash_spot_sell_quantity(&input).unwrap();
        assert_eq!(quote.upper_base_fee, Decimal::new(99, 5));
        assert_eq!(quote.upper_base_debit, Decimal::new(99099, 5));
        assert_eq!(quote.modeled_owned_remainder, Decimal::new(801, 5));
        input.available_base = Decimal::new(5, 1);
        input.peer_base_debit = Decimal::new(2, 1);
        let quote = cash_spot_sell_quantity(&input).unwrap();
        assert_eq!(quote.order_base, Decimal::new(29, 2));
        input.requested_base_debit = Decimal::new(1, 3);
        assert!(matches!(
            cash_spot_sell_quantity(&input),
            Err(StoreError::Invalid("SPOT_SELL_BELOW_MINIMUM"))
        ));
        input.requested_base_debit = Decimal::ONE;
        input.peer_base_debit = Decimal::ONE;
        assert!(cash_spot_sell_quantity(&input).is_err());
    }

    #[test]
    fn cash_owned_inventory_excludes_unrelated_lots() {
        let lot = crate::StoredLot {
            lot_id: "lot1".into(),
            instance_id: None,
            intent_id: Some("buy1".into()),
            fill_id: Some("fill1".into()),
            instrument_id: "BTC-USDT".into(),
            side: "long".into(),
            remaining_qty: Decimal::new(999, 3),
            cost: Decimal::from(100),
            opened_at: 1,
        };
        let other = crate::StoredLot {
            intent_id: Some("buy2".into()),
            lot_id: "lot2".into(),
            ..lot.clone()
        };
        assert_eq!(
            cash_spot_owned_base("BTC-USDT", "buy1", &[lot.clone(), other]).unwrap(),
            lot.remaining_qty
        );
        assert!(cash_spot_owned_base("BTC-USDT", "buy1", &[lot.clone(), lot.clone()]).is_err());
        assert!(
            cash_spot_owned_base(
                "BTC-USDT",
                "buy1",
                &[crate::StoredLot {
                    side: "short".into(),
                    ..lot
                }]
            )
            .is_err()
        );
    }

    #[test]
    fn sale_fill_debits_only_original_purchase_in_fifo_order_including_base_fee() {
        let lot = crate::StoredLot {
            lot_id: "lot1".into(),
            instance_id: None,
            intent_id: Some("buy1".into()),
            fill_id: Some("fill1".into()),
            instrument_id: "BTC-USDT".into(),
            side: "long".into(),
            remaining_qty: Decimal::new(4, 1),
            cost: Decimal::from(100),
            opened_at: 1,
        };
        let later = crate::StoredLot {
            lot_id: "lot2".into(),
            fill_id: Some("fill2".into()),
            remaining_qty: Decimal::new(6, 1),
            opened_at: 2,
            ..lot.clone()
        };
        let unrelated = crate::StoredLot {
            lot_id: "lot3".into(),
            fill_id: Some("fill3".into()),
            intent_id: Some("buy2".into()),
            remaining_qty: Decimal::TEN,
            ..lot.clone()
        };
        let lots = vec![later.clone(), unrelated.clone(), lot.clone()];
        let mut sale = fill("sell", "BTC", Decimal::new(-1, 3));
        sale.intent_id = Some("sell1".into());
        sale.qty = Decimal::new(5, 1);
        sale.time = 3;
        let updates = cash_spot_sale_lot_updates("buy1", &sale, &lots).unwrap();
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].lot_id, lot.lot_id);
        assert_eq!(updates[0].remaining_qty, Decimal::ZERO);
        assert_eq!(updates[1].lot_id, later.lot_id);
        assert_eq!(updates[1].remaining_qty, Decimal::new(499, 3));
        assert_eq!(lots[1], unrelated);

        // A later fill consumes the remaining original lot, never another buy.
        sale.qty = Decimal::new(499, 3);
        sale.currency = "USDT".into();
        let rest = vec![updates[1].clone(), unrelated.clone()];
        let closed = cash_spot_sale_lot_updates("buy1", &sale, &rest).unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].remaining_qty, Decimal::ZERO);
        sale.qty = Decimal::ONE;
        assert!(matches!(
            cash_spot_sale_lot_updates("buy1", &sale, &rest),
            Err(StoreError::Invalid("SPOT_SELL_OWNED_BASE_INSUFFICIENT"))
        ));
        sale.qty = Decimal::new(1, 1);
        sale.time = 1;
        assert!(matches!(
            cash_spot_sale_lot_updates("buy1", &sale, &rest),
            Err(StoreError::Invalid("SPOT_SELL_LOT_SOURCE_AFTER_FILL"))
        ));
        sale.time = 3;
        sale.intent_id = None;
        assert!(cash_spot_sale_lot_updates("buy1", &sale, &rest).is_err());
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
