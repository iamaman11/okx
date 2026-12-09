//! Shared sizing for the native producer and original SQL-plan verification.
#[cfg(test)]
#[path = "native_sizing_property_tests.rs"]
mod native_sizing_property_tests;
use crate::risk::money::RiskAmount;
use crate::{StoreError, StoreResult};
use rust_decimal::{Decimal, RoundingStrategy};

/// Exact reserved losses retain their units until the wire boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdtLoss(RiskAmount);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdLoss(RiskAmount);

/// Upper bound of entry spending, distinct from modeled loss.
///
/// The real admission request accepts its three matching money types:
/// ```
/// use okx_trade_execution::{account_worker::NativeReserveRequest, risk::{UsdtLoss, UsdLoss, UsdEntryUpper}};
/// fn bind(request: &mut NativeReserveRequest, usdt: UsdtLoss, usd: UsdLoss, entry: UsdEntryUpper) {
///     request.loss_usdt = usdt; request.loss_usd = usd; request.entry_upper_usd = entry;
/// }
/// ```
/// ```compile_fail,E0308
/// use okx_trade_execution::{account_worker::NativeReserveRequest, risk::UsdtLoss};
/// fn bind(request: &mut NativeReserveRequest, usdt: UsdtLoss) {
///     request.loss_usd = usdt;
/// }
/// ```
/// ```compile_fail,E0308
/// use okx_trade_execution::{account_worker::NativeReserveRequest, risk::UsdLoss};
/// fn bind(request: &mut NativeReserveRequest, usd: UsdLoss) {
///     request.entry_upper_usd = usd;
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdEntryUpper(RiskAmount);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeReservedLoss {
    pub usdt: UsdtLoss,
    pub usd: UsdLoss,
}

impl UsdtLoss {
    pub fn parse(value: &str) -> StoreResult<Self> {
        RiskAmount::parse(value)
            .map(Self)
            .map_err(|_| StoreError::Invalid("NATIVE_ADMISSION_MONEY_INVALID"))
    }
    pub(crate) fn amount(&self) -> &RiskAmount {
        &self.0
    }
    pub fn checked_canonical(&self) -> StoreResult<String> {
        self.0
            .canonical()
            .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_RANGE"))
    }
}
impl UsdLoss {
    pub fn parse(value: &str) -> StoreResult<Self> {
        RiskAmount::parse(value)
            .map(Self)
            .map_err(|_| StoreError::Invalid("NATIVE_ADMISSION_MONEY_INVALID"))
    }
    pub(crate) fn amount(&self) -> &RiskAmount {
        &self.0
    }
    pub fn checked_canonical(&self) -> StoreResult<String> {
        self.0
            .canonical()
            .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_RANGE"))
    }
}
impl UsdEntryUpper {
    pub fn parse(value: &str) -> StoreResult<Self> {
        RiskAmount::parse(value)
            .map(Self)
            .map_err(|_| StoreError::Invalid("NATIVE_ADMISSION_MONEY_INVALID"))
    }
    pub(crate) fn amount(&self) -> &RiskAmount {
        &self.0
    }
    pub fn checked_canonical(&self) -> StoreResult<String> {
        self.0
            .canonical()
            .map_err(|_| StoreError::Invalid("NATIVE_ADMISSION_MONEY_INVALID"))
    }
}

/// The producer cannot pass the USDT factory output as a USD loss:
///
/// ```compile_fail
/// use okx_trade_execution::risk::{native_reserved_loss, UsdLoss};
/// use rust_decimal::Decimal;
/// fn accepts_usd(_: UsdLoss) {}
/// let loss = native_reserved_loss(Decimal::ONE, Decimal::ONE).unwrap();
/// accepts_usd(loss.usdt);
/// ```
///
/// The corresponding USD output is accepted:
///
/// ```
/// use okx_trade_execution::risk::{native_reserved_loss, UsdLoss};
/// use rust_decimal::Decimal;
/// fn accepts_usd(_: UsdLoss) {}
/// let loss = native_reserved_loss(Decimal::ONE, Decimal::ONE).unwrap();
/// accepts_usd(loss.usd);
/// ```
/// USDT keeps the production nine-place upward sizing quantum. USD uses
/// the RiskBook's exact 10^-28 multiplication, rather than a second ceil9.
pub fn native_reserved_loss(
    planned_loss_usd: Decimal,
    rate: Decimal,
) -> StoreResult<NativeReservedLoss> {
    if planned_loss_usd <= Decimal::ZERO || rate <= Decimal::ZERO {
        return Err(StoreError::Invalid("NATIVE_RESERVE_LOSS_SOURCE_INVALID"));
    }
    let usdt = planned_loss_usd
        .checked_div(rate)
        .ok_or(StoreError::Invalid("NATIVE_RESERVE_LOSS_OVERFLOW"))?
        .round_dp_with_strategy(9, RoundingStrategy::ToPositiveInfinity);
    let parse = |value: Decimal| {
        RiskAmount::parse(&value.to_string())
            .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_RANGE"))
    };
    let usdt = parse(usdt)?;
    let usd = usdt
        .checked_mul_ceil(&parse(rate)?)
        .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_OVERFLOW"))?;
    if usd < parse(planned_loss_usd)? {
        return Err(StoreError::Invalid("NATIVE_RESERVE_LOSS_UNDERSTATED"));
    }
    // Retain the original factory's range checks before returning either value.
    usdt.canonical()
        .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_RANGE"))?;
    usd.canonical()
        .map_err(|_| StoreError::Invalid("NATIVE_RESERVE_LOSS_RANGE"))?;
    Ok(NativeReservedLoss {
        usdt: UsdtLoss(usdt),
        usd: UsdLoss(usd),
    })
}

/// For a cash buy, OKX feeType 0 charges the acquired base asset;
/// feeType 1 charges the quote asset. Unknown settings are not defaulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SpotBuyFeeCurrency {
    Base,
    Quote,
}

/// All quantities use actual asset units, not derivative contracts.
#[derive(Debug, Clone)]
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

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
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

/// Estimate a cash limit buy using explicit budget and available balance.
/// The modeled fee is not an authenticated fill or venue rounding certificate.
/// This function grants neither a reservation nor exchange submission.
pub fn cash_spot_buy_estimate(input: &CashSpotBuyInput) -> StoreResult<CashSpotBuyQuote> {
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

    #[test]
    fn native_fx_keeps_exact_usd_product_and_covers_plan() {
        let result = native_reserved_loss(dec("1"), dec("1.123456789")).unwrap();
        let usdt = result.usdt.checked_canonical().unwrap();
        let usd = result.usd.checked_canonical().unwrap();
        let loss = RiskAmount::parse(&usdt).unwrap();
        let expected = loss
            .checked_mul_ceil(&RiskAmount::parse("1.123456789").unwrap())
            .unwrap();
        assert_eq!(RiskAmount::parse(&usd).unwrap(), expected);
        assert!(expected >= RiskAmount::parse("1").unwrap());
        assert_eq!(usdt, "0.890109892");
        assert_eq!(usd, "1.000000001123456788");
    }

    #[test]
    fn invalid_plan_or_fx_cannot_issue_native_sizing() {
        assert!(native_reserved_loss(Decimal::ZERO, dec("1")).is_err());
        assert!(native_reserved_loss(dec("1"), Decimal::ZERO).is_err());
        assert!(native_reserved_loss(dec("-1"), dec("1")).is_err());
    }

    #[test]
    fn typed_admission_money_rejects_nonfinite_negative_and_out_of_range() {
        for raw in ["NaN", "inf", "-1", "10000000000000000000000000000"] {
            assert!(UsdtLoss::parse(raw).is_err());
            assert!(UsdLoss::parse(raw).is_err());
            assert!(UsdEntryUpper::parse(raw).is_err());
        }
        assert_eq!(
            UsdEntryUpper::parse("5.00")
                .unwrap()
                .checked_canonical()
                .unwrap(),
            "5"
        );
    }
}
