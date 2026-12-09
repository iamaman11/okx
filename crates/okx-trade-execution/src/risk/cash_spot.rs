//! Cash purchase sizing in actual asset units. No derivative contract sizing.
use crate::risk::money::RiskAmount;
use crate::{StoreError, StoreResult};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// For a cash buy, OKX feeType 0 charges the acquired base asset;
/// feeType 1 charges the quote asset. Unknown settings are not defaulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpotBuyFeeCurrency {
    Base,
    Quote,
}

/// A bounded cash limit purchase. No derivative order or position mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CashSpotOrderType {
    Limit,
    Fok,
    Ioc,
}

impl CashSpotOrderType {
    pub fn parse(value: &str) -> StoreResult<Self> {
        match value {
            "limit" => Ok(Self::Limit),
            "fok" => Ok(Self::Fok),
            "ioc" => Ok(Self::Ioc),
            _ => Err(StoreError::Invalid("SPOT_PREVIEW_REQUIRES_BOUNDED_LIMIT")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Fok => "fok",
            Self::Ioc => "ioc",
        }
    }
}

/// All quantities use actual asset units, not derivative contracts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotBuyInput {
    pub quote_budget: Decimal,
    pub available_quote: Decimal,
    pub limit_price: Decimal,
    pub tick_size: Decimal,
    pub lot_size: Decimal,
    pub min_base: Decimal,
    pub max_base: Decimal,
    pub max_notional_usd: Decimal,
    pub usd_per_quote: Decimal,
    pub fee_rate: Decimal,
    pub fee_currency: SpotBuyFeeCurrency,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotBuyQuote {
    pub gross_base: Decimal,
    pub modeled_net_base: Decimal,
    pub notional_quote: Decimal,
    pub modeled_fee_base: Decimal,
    pub modeled_fee_quote: Decimal,
    pub modeled_quote_debit: Decimal,
    pub modeled_total_cost_quote: Decimal,
    pub modeled_total_cost_usd: Decimal,
}

/// Complete calculation witness; only the checked public wrapper can be
/// constructed. This record never conveys authenticated source authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CashSpotBuyRecord {
    instrument: String,
    base_currency: String,
    quote_currency: String,
    order_type: CashSpotOrderType,
    limit_price: Decimal,
    calculation_input: CashSpotBuyInput,
    estimate: CashSpotBuyQuote,
}

/// Validated cash purchase calculation, with exact inputs for independent
/// recomputation. Reopening serialized data recomputes rather than trusting
/// stored output. This is not a reservation or a one-shot send capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CashSpotBuyPlan(CashSpotBuyRecord);

impl CashSpotBuyPlan {
    pub fn calculate(
        instrument: &str,
        order_type: CashSpotOrderType,
        input: &CashSpotBuyInput,
    ) -> StoreResult<Self> {
        let pair = crate::finance::CashSpotPair::parse(instrument)
            .ok_or(StoreError::Invalid("SPOT_BUY_REFERENCE_INVALID"))?;
        let mut input = input.clone();
        for value in [
            &mut input.quote_budget,
            &mut input.available_quote,
            &mut input.limit_price,
            &mut input.tick_size,
            &mut input.lot_size,
            &mut input.min_base,
            &mut input.max_base,
            &mut input.max_notional_usd,
            &mut input.usd_per_quote,
            &mut input.fee_rate,
        ] {
            *value = value.normalize();
        }
        let estimate = cash_spot_buy_estimate(&input)?;
        Ok(Self(CashSpotBuyRecord {
            instrument: instrument.to_owned(),
            base_currency: pair.base.to_owned(),
            quote_currency: pair.quote.to_owned(),
            order_type,
            limit_price: input.limit_price,
            calculation_input: input,
            estimate,
        }))
    }

    /// The calculation digest does NOT include account/policy/source
    /// provenance or authorization. The future durable intent must bind those
    /// independently rather than treating this digest as its final plan hash.
    pub fn calculation_digest(&self) -> StoreResult<String> {
        let bytes = serde_json::to_vec(&("okx.cash-spot-buy-calculation/v1", &self.0))
            .map_err(|_| StoreError::Invalid("SPOT_BUY_CALCULATION_ENCODING_INVALID"))?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn instrument_id(&self) -> &str {
        &self.0.instrument
    }

    pub fn limit_price(&self) -> Decimal {
        self.0.limit_price
    }

    pub fn modeled_total_cost_usd(&self) -> Decimal {
        self.0.estimate.modeled_total_cost_usd
    }

    pub fn estimate(&self) -> &CashSpotBuyQuote {
        &self.0.estimate
    }
}

impl<'de> Deserialize<'de> for CashSpotBuyPlan {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let record = CashSpotBuyRecord::deserialize(deserializer)?;
        let verified = Self::calculate(
            &record.instrument,
            record.order_type,
            &record.calculation_input,
        )
        .map_err(serde::de::Error::custom)?;
        if verified.0 != record {
            return Err(serde::de::Error::custom("SPOT_BUY_CALCULATION_MISMATCH"));
        }
        Ok(verified)
    }
}

/// Estimate a cash limit buy using explicit budget and available balance.
/// The modeled fee is not an authenticated fill or venue rounding certificate.
/// This function grants neither a reservation nor exchange submission.
fn cash_spot_buy_estimate(input: &CashSpotBuyInput) -> StoreResult<CashSpotBuyQuote> {
    let invalid = StoreError::Invalid("SPOT_BUY_SOURCE_INVALID");
    if [
        input.quote_budget,
        input.available_quote,
        input.limit_price,
        input.tick_size,
        input.lot_size,
        input.min_base,
        input.max_base,
        input.max_notional_usd,
        input.usd_per_quote,
    ]
    .iter()
    .any(|value| *value <= Decimal::ZERO)
        || input.fee_rate < Decimal::ZERO
        || input.fee_rate >= Decimal::ONE
        || input.min_base > input.max_base
        || input.limit_price % input.tick_size != Decimal::ZERO
    {
        return Err(invalid);
    }
    let range = || StoreError::Invalid("SPOT_BUY_ARITHMETIC_RANGE");
    let div = |a: Decimal, b: Decimal| a.checked_div(b).ok_or_else(range);
    let all_in_price = input
        .limit_price
        .checked_mul(Decimal::ONE + input.fee_rate)
        .ok_or_else(range)?;
    let debit_price = match input.fee_currency {
        SpotBuyFeeCurrency::Base => input.limit_price,
        SpotBuyFeeCurrency::Quote => all_in_price,
    };
    let usd_cap_base = div(
        div(input.max_notional_usd, input.usd_per_quote)?,
        input.limit_price,
    )?;
    let max_base = input
        .max_base
        .min(div(input.quote_budget, all_in_price)?)
        .min(div(input.available_quote, debit_price)?)
        .min(usd_cap_base);
    let quantity = div(max_base, input.lot_size)?
        .floor()
        .checked_mul(input.lot_size)
        .ok_or_else(range)?;
    if quantity < input.min_base || quantity > input.max_base || quantity <= Decimal::ZERO {
        return Err(StoreError::Invalid("SPOT_BUY_BELOW_MINIMUM"));
    }
    // Use the existing exact money arithmetic for the final cap comparisons.
    let amount = |value: Decimal| RiskAmount::parse(&value.normalize().to_string());
    let decimal = |value: RiskAmount| {
        Decimal::from_str_exact(&value.canonical().map_err(|_| range())?).map_err(|_| range())
    };
    let product = |a: Decimal, b: Decimal| {
        let a = amount(a).map_err(|_| range())?;
        let b = amount(b).map_err(|_| range())?;
        decimal(a.checked_mul_ceil(&b).map_err(|_| range())?)
    };
    let notional = product(quantity, input.limit_price)?;
    let (fee_base, fee_quote, equivalent) = match input.fee_currency {
        SpotBuyFeeCurrency::Base => {
            let fee = product(quantity, input.fee_rate)?;
            (fee, Decimal::ZERO, product(fee, input.limit_price)?)
        }
        SpotBuyFeeCurrency::Quote => {
            let fee = product(notional, input.fee_rate)?;
            (Decimal::ZERO, fee, fee)
        }
    };
    let add = |a: Decimal, b: Decimal| {
        let a = amount(a).map_err(|_| range())?;
        let b = amount(b).map_err(|_| range())?;
        decimal(a.checked_add(&b).map_err(|_| range())?)
    };
    let debit = add(notional, fee_quote)?;
    let cost = add(notional, equivalent)?;
    if debit > input.available_quote
        || cost > input.quote_budget
        || product(notional, input.usd_per_quote)? > input.max_notional_usd
    {
        return Err(StoreError::Invalid("SPOT_BUY_ROUNDING_EXCEEDS_LIMIT"));
    }
    let net = quantity.checked_sub(fee_base).ok_or_else(range)?;
    if net <= Decimal::ZERO {
        return Err(StoreError::Invalid("SPOT_BUY_NET_BASE_INVALID"));
    }
    Ok(CashSpotBuyQuote {
        gross_base: quantity,
        modeled_net_base: net,
        notional_quote: notional,
        modeled_fee_base: fee_base,
        modeled_fee_quote: fee_quote,
        modeled_quote_debit: debit,
        modeled_total_cost_quote: cost,
        modeled_total_cost_usd: product(cost, input.usd_per_quote)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    fn cash_input() -> CashSpotBuyInput {
        CashSpotBuyInput {
            quote_budget: dec("100.1"),
            available_quote: dec("100"),
            limit_price: dec("100"),
            tick_size: dec("0.1"),
            lot_size: dec("0.01"),
            min_base: dec("0.01"),
            max_base: dec("10"),
            max_notional_usd: dec("1000"),
            usd_per_quote: Decimal::ONE,
            fee_rate: dec("0.001"),
            fee_currency: SpotBuyFeeCurrency::Base,
        }
    }

    #[test]
    fn typed_cash_plan_binds_pair_order_and_calculated_values() {
        let input = cash_input();
        let plan = CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &input).unwrap();
        assert_eq!(plan.estimate().gross_base, Decimal::ONE);
        let wire = serde_json::to_value(&plan).unwrap();
        assert_eq!(wire["instrument"], "BTC-USDT");
        assert_eq!(wire["base_currency"], "BTC");
        assert_eq!(wire["quote_currency"], "USDT");
        assert_eq!(wire["order_type"], "fok");
        assert!(wire.get("contract_value").is_none());
        assert!(wire.get("position_side").is_none());
        for instrument in ["BTC-USDT-SWAP", "BTC-USDT-261225", "BTC-BTC"] {
            assert!(
                CashSpotBuyPlan::calculate(instrument, CashSpotOrderType::Fok, &input).is_err()
            );
        }
        assert!(CashSpotOrderType::parse("market").is_err());
        assert!(CashSpotOrderType::parse("post_only").is_err());
    }

    #[test]
    fn cash_calculation_reopens_only_after_exact_recomputation() {
        let input = cash_input();
        let plan = CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &input).unwrap();
        let digest = plan.calculation_digest().unwrap();
        let wire = serde_json::to_value(&plan).unwrap();
        let reopened: CashSpotBuyPlan = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(reopened, plan);
        assert_eq!(reopened.calculation_digest().unwrap(), digest);
        for (field, value) in [
            ("base_currency", serde_json::json!("ETH")),
            ("limit_price", serde_json::json!("101")),
            ("contract_value", serde_json::json!("1")),
        ] {
            let mut changed = wire.clone();
            changed[field] = value;
            assert!(serde_json::from_value::<CashSpotBuyPlan>(changed).is_err());
        }
        let mut changed = wire.clone();
        changed["estimate"]["gross_base"] = serde_json::json!("2");
        assert!(serde_json::from_value::<CashSpotBuyPlan>(changed).is_err());
        let mut changed = wire;
        changed["calculation_input"]["available_quote"] = serde_json::json!("0");
        assert!(serde_json::from_value::<CashSpotBuyPlan>(changed).is_err());
        let mut equivalent = input;
        equivalent.limit_price = dec("100.000");
        let same =
            CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &equivalent).unwrap();
        assert_eq!(same.calculation_digest().unwrap(), digest);
        let ioc =
            CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Ioc, &equivalent).unwrap();
        assert_ne!(ioc.calculation_digest().unwrap(), digest);
    }

    #[test]
    fn cash_buy_distinguishes_fee_asset_and_quote_debit() {
        let mut input = cash_input();
        let base = cash_spot_buy_estimate(&input).unwrap();
        assert_eq!(base.gross_base, Decimal::ONE);
        assert_eq!(base.modeled_net_base, dec("0.999"));
        assert_eq!(base.modeled_fee_base, dec("0.001"));
        assert_eq!(base.modeled_quote_debit, dec("100"));
        assert_eq!(base.modeled_total_cost_quote, dec("100.1"));
        input.fee_currency = SpotBuyFeeCurrency::Quote;
        let quote = cash_spot_buy_estimate(&input).unwrap();
        assert_eq!(quote.gross_base, dec("0.99"));
        assert_eq!(quote.modeled_net_base, dec("0.99"));
        assert_eq!(quote.modeled_fee_quote, dec("0.099"));
        assert_eq!(quote.modeled_quote_debit, dec("99.099"));
        input.available_quote = dec("100.1");
        assert_eq!(
            cash_spot_buy_estimate(&input).unwrap().gross_base,
            Decimal::ONE
        );
    }

    #[test]
    fn cash_buy_applies_venue_lot_minimum_usd_limit_and_tick() {
        let mut input = cash_input();
        input.max_notional_usd = dec("49.99");
        assert_eq!(
            cash_spot_buy_estimate(&input).unwrap().gross_base,
            dec("0.49")
        );
        input.min_base = dec("0.5");
        assert!(cash_spot_buy_estimate(&input).is_err());
        input = cash_input();
        input.limit_price = dec("100.01");
        assert!(cash_spot_buy_estimate(&input).is_err());
        input = cash_input();
        input.available_quote = Decimal::ZERO;
        assert!(cash_spot_buy_estimate(&input).is_err());
    }
}
