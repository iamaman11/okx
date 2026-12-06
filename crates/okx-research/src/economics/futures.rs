//! Dated Linear FUTURES: explicit lifecycle and exact settlement/roll economics.
//! No inferred delivery price, SWAP funding, or venue execution.
use super::{LinearContract, QuoteAmount, QuotePnl};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub mod source;

const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatedLinearReference {
    pub instrument: String,
    pub contract_type: String,
    pub contract_value: String,
    pub contract_value_currency: String,
    pub settle_currency: String,
    pub listed_ms: u64,
    pub expiry_ms: u64,
    pub contract_lot: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedLinearContract {
    economics: LinearContract,
    listed_ms: u64,
    expiry_ms: u64,
    contract_lot: Decimal,
}

fn leap(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

// Validate the YYMMDD identity against explicit reference expiry.
// No fixed expiry hour or inferred listing timestamp.
fn expiry_day(suffix: &str) -> Result<u64, String> {
    if suffix.len() != 6 || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("FUTURES_INSTRUMENT_DATE_INVALID".into());
    }
    let year = 2000
        + suffix[..2]
            .parse::<u64>()
            .map_err(|_| "FUTURES_INSTRUMENT_DATE_INVALID")?;
    let month = suffix[2..4]
        .parse::<usize>()
        .map_err(|_| "FUTURES_INSTRUMENT_DATE_INVALID")?;
    let day = suffix[4..]
        .parse::<u64>()
        .map_err(|_| "FUTURES_INSTRUMENT_DATE_INVALID")?;
    let months = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month) || day == 0 || day > months[month - 1] {
        return Err("FUTURES_INSTRUMENT_DATE_INVALID".into());
    }
    let years: u64 = (1970..year)
        .map(|value| if leap(value) { 366 } else { 365 })
        .sum();
    Ok(years + months[..month - 1].iter().sum::<u64>() + day - 1)
}

impl DatedLinearContract {
    pub fn from_reference(reference: &DatedLinearReference) -> Result<Self, String> {
        let suffix = reference
            .instrument
            .rsplit('-')
            .next()
            .ok_or("FUTURES_INSTRUMENT_DATE_INVALID")?;
        if expiry_day(suffix)? != reference.expiry_ms / DAY_MS {
            return Err("FUTURES_EXPIRY_IDENTITY_MISMATCH".into());
        }
        if reference.listed_ms == 0 || reference.listed_ms >= reference.expiry_ms {
            return Err("FUTURES_LIFECYCLE_INVALID".into());
        }
        if reference.contract_lot <= Decimal::ZERO {
            return Err("FUTURES_CONTRACT_LOT_INVALID".into());
        }
        let economics = LinearContract::from_reference_suffix(
            &reference.instrument,
            suffix,
            Some(&reference.contract_type),
            Some(&reference.contract_value),
            Some(&reference.contract_value_currency),
            Some(&reference.settle_currency),
        )?;
        Ok(Self {
            economics,
            listed_ms: reference.listed_ms,
            expiry_ms: reference.expiry_ms,
            contract_lot: reference.contract_lot,
        })
    }

    pub(crate) fn linear_economics(&self) -> &LinearContract {
        &self.economics
    }

    pub fn instrument(&self) -> &str {
        &self.economics.instrument
    }

    pub fn base_asset(&self) -> &str {
        &self.economics.base_asset
    }

    pub fn quote_currency(&self) -> &str {
        &self.economics.quote_currency
    }

    pub fn base_per_contract(&self) -> Decimal {
        self.economics.base_per_contract
    }

    pub fn listed_ms(&self) -> u64 {
        self.listed_ms
    }

    pub fn expiry_ms(&self) -> u64 {
        self.expiry_ms
    }

    pub fn contract_lot(&self) -> Decimal {
        self.contract_lot
    }

    pub fn validate_quantity(&self, signed_contracts: Decimal) -> Result<(), String> {
        if signed_contracts.checked_rem(self.contract_lot) != Some(Decimal::ZERO) {
            return Err("FUTURES_CONTRACT_LOT_MISMATCH".into());
        }
        Ok(())
    }

    pub fn validate_execution_time(&self, time_ms: u64) -> Result<(), String> {
        if time_ms < self.listed_ms || time_ms >= self.expiry_ms {
            return Err("FUTURES_CONTRACT_NOT_ACTIVE".into());
        }
        Ok(())
    }

    /// Final realized variation from the last booked mark to explicit
    /// settlement. Fees are in quote units; no periodic SWAP funding.
    /// The caller must independently verify immutable reference/delivery evidence.
    pub fn settle(
        &self,
        signed_contracts: Decimal,
        previous_mark: Decimal,
        observation: &SettlementObservation,
        fees: &QuoteAmount,
        as_of_ms: u64,
    ) -> Result<QuotePnl, String> {
        self.validate_quantity(signed_contracts)?;
        if observation.instrument != self.instrument()
            || observation.settlement_ms != self.expiry_ms
        {
            return Err("FUTURES_SETTLEMENT_IDENTITY_MISMATCH".into());
        }
        if observation.available_at_ms < observation.settlement_ms
            || observation.available_at_ms > as_of_ms
        {
            return Err("FUTURES_SETTLEMENT_NOT_AVAILABLE".into());
        }
        self.economics.pnl_signed(
            signed_contracts,
            previous_mark,
            observation.quote_per_base,
            fees,
            &QuoteAmount::exact(self.quote_currency(), Decimal::ZERO)?,
        )
    }

    pub fn variation(
        &self,
        signed_contracts: Decimal,
        from: Decimal,
        to: Decimal,
        at_ms: u64,
    ) -> Result<QuotePnl, String> {
        self.validate_quantity(signed_contracts)?;
        self.validate_execution_time(at_ms)?;
        let zero = QuoteAmount::exact(self.quote_currency(), Decimal::ZERO)?;
        self.economics
            .pnl_signed(signed_contracts, from, to, &zero, &zero)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettlementObservation {
    pub instrument: String,
    pub settlement_ms: u64,
    pub available_at_ms: u64,
    pub quote_per_base: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarObservation {
    pub instrument: String,
    pub closed_ms: u64,
    pub available_at_ms: u64,
    pub quote_per_base: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSpread {
    pub closed_ms: u64,
    pub available_at_ms: u64,
    pub near_expiry_ms: u64,
    pub far_expiry_ms: u64,
    pub quote_currency: String,
    pub far_minus_near: Decimal,
    pub far_over_near_minus_one: Decimal,
}

fn compatible(near: &DatedLinearContract, far: &DatedLinearContract) -> Result<(), String> {
    if near.instrument() == far.instrument() || near.expiry_ms >= far.expiry_ms {
        return Err("FUTURES_CALENDAR_ORDER_INVALID".into());
    }
    if near.base_asset() != far.base_asset() || near.quote_currency() != far.quote_currency() {
        return Err("FUTURES_CALENDAR_UNITS_MISMATCH".into());
    }
    Ok(())
}

pub fn calendar_spread(
    near: &DatedLinearContract,
    far: &DatedLinearContract,
    near_price: &CalendarObservation,
    far_price: &CalendarObservation,
    as_of_ms: u64,
) -> Result<CalendarSpread, String> {
    compatible(near, far)?;
    if near_price.instrument != near.instrument()
        || far_price.instrument != far.instrument()
        || near_price.closed_ms != far_price.closed_ms
    {
        return Err("FUTURES_CALENDAR_GRID_MISMATCH".into());
    }
    let closed_ms = near_price.closed_ms;
    near.validate_execution_time(closed_ms)?;
    far.validate_execution_time(closed_ms)?;
    if [near_price, far_price]
        .iter()
        .any(|price| price.available_at_ms < closed_ms || price.available_at_ms > as_of_ms)
    {
        return Err("FUTURES_CALENDAR_PRICE_NOT_AVAILABLE".into());
    }
    if near_price.quote_per_base <= Decimal::ZERO || far_price.quote_per_base <= Decimal::ZERO {
        return Err("FUTURES_CALENDAR_PRICE_INVALID".into());
    }
    let difference = far_price
        .quote_per_base
        .checked_sub(near_price.quote_per_base)
        .ok_or("MONEY_OVERFLOW")?;
    let ratio = difference
        .checked_div(near_price.quote_per_base)
        .ok_or("MONEY_OVERFLOW")?;
    Ok(CalendarSpread {
        closed_ms,
        available_at_ms: near_price.available_at_ms.max(far_price.available_at_ms),
        near_expiry_ms: near.expiry_ms,
        far_expiry_ms: far.expiry_ms,
        quote_currency: near.quote_currency().to_owned(),
        far_minus_near: difference,
        far_over_near_minus_one: ratio,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollTargets {
    pub known_at_ms: u64,
    pub execution_open_ms: u64,
    pub near_instrument: String,
    pub far_instrument: String,
    pub near_target: Decimal,
    pub far_target: Decimal,
    pub transferred_base: Decimal,
}

/// Exact signed base-equivalent transfer. A decision, not a fill:
/// the shared ledger applies both legs with costs and margin. No rounding.
pub fn roll_targets(
    near: &DatedLinearContract,
    far: &DatedLinearContract,
    near_contracts: Decimal,
    far_contracts: Decimal,
    known_at_ms: u64,
    execution_open_ms: u64,
) -> Result<RollTargets, String> {
    compatible(near, far)?;
    near.validate_quantity(near_contracts)?;
    far.validate_quantity(far_contracts)?;
    near.validate_execution_time(known_at_ms)?;
    far.validate_execution_time(known_at_ms)?;
    near.validate_execution_time(execution_open_ms)?;
    far.validate_execution_time(execution_open_ms)?;
    if execution_open_ms < known_at_ms {
        return Err("FUTURES_ROLL_LOOKAHEAD".into());
    }
    let transferred_base = near_contracts
        .checked_mul(near.base_per_contract())
        .ok_or("MONEY_OVERFLOW")?;
    let transfer = transferred_base
        .checked_div(far.base_per_contract())
        .ok_or("MONEY_OVERFLOW")?;
    if transfer.checked_mul(far.base_per_contract()) != Some(transferred_base) {
        return Err("FUTURES_ROLL_BASE_NOT_EXACT".into());
    }
    far.validate_quantity(transfer)?;
    let far_target = far_contracts
        .checked_add(transfer)
        .ok_or("MONEY_OVERFLOW")?;
    far.validate_quantity(far_target)?;
    Ok(RollTargets {
        known_at_ms,
        execution_open_ms,
        near_instrument: near.instrument().to_owned(),
        far_instrument: far.instrument().to_owned(),
        near_target: Decimal::ZERO,
        far_target,
        transferred_base,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    fn reference(suffix: &str, multiplier: &str) -> DatedLinearReference {
        let expiry_ms = expiry_day(suffix).unwrap() * DAY_MS + 8 * 3_600_000;
        DatedLinearReference {
            instrument: format!("BTC-USDT-{suffix}"),
            contract_type: "linear".into(),
            contract_value: multiplier.into(),
            contract_value_currency: "BTC".into(),
            settle_currency: "USDT".into(),
            listed_ms: expiry_ms - 100 * DAY_MS,
            expiry_ms,
            contract_lot: Decimal::ONE,
        }
    }

    fn pair() -> (DatedLinearContract, DatedLinearContract) {
        (
            DatedLinearContract::from_reference(&reference("270326", "0.1")).unwrap(),
            DatedLinearContract::from_reference(&reference("270625", "0.05")).unwrap(),
        )
    }

    #[test]
    fn reference_is_dated_and_unit_checked_without_broadening_swap() {
        let valid = reference("270326", "0.1");
        assert_eq!(expiry_day("700101").unwrap(), 36_525);
        assert!(expiry_day("270229").is_err());
        assert!(expiry_day("240229").is_ok());
        assert!(expiry_day("270431").is_err());
        let contract = DatedLinearContract::from_reference(&valid).unwrap();
        assert_eq!(contract.expiry_ms(), valid.expiry_ms);
        assert!(
            LinearContract::from_reference(
                &valid.instrument,
                Some("linear"),
                Some("0.1"),
                Some("BTC"),
                Some("USDT"),
            )
            .is_err()
        );
        let mut invalid = valid.clone();
        invalid.expiry_ms += DAY_MS;
        assert_eq!(
            DatedLinearContract::from_reference(&invalid).unwrap_err(),
            "FUTURES_EXPIRY_IDENTITY_MISMATCH"
        );
        invalid = valid.clone();
        invalid.contract_value_currency = "USDT".into();
        assert_eq!(
            DatedLinearContract::from_reference(&invalid).unwrap_err(),
            "CONTRACT_UNIT_MISMATCH"
        );
        invalid = valid.clone();
        invalid.settle_currency = "BTC".into();
        assert_eq!(
            DatedLinearContract::from_reference(&invalid).unwrap_err(),
            "SETTLEMENT_UNIT_MISMATCH"
        );
        invalid = valid.clone();
        invalid.contract_lot = Decimal::ZERO;
        assert_eq!(
            DatedLinearContract::from_reference(&invalid).unwrap_err(),
            "FUTURES_CONTRACT_LOT_INVALID"
        );
        assert!(
            contract
                .validate_execution_time(valid.listed_ms - 1)
                .is_err()
        );
        assert!(contract.validate_execution_time(valid.expiry_ms).is_err());
        assert!(contract.validate_quantity(d("0.5")).is_err());
    }

    #[test]
    fn expiry_uses_explicit_available_settlement_not_last_candle() {
        let (near, _) = pair();
        let expiry = near.expiry_ms();
        let event = SettlementObservation {
            instrument: near.instrument().into(),
            settlement_ms: expiry,
            available_at_ms: expiry + 1000,
            quote_per_base: d("125"),
        };
        let fees = QuoteAmount::exact("USDT", d("0.5")).unwrap();
        let long = near
            .settle(d("10"), d("100"), &event, &fees, expiry + 1000)
            .unwrap();
        assert_eq!(long.gross_quote.value, d("25"));
        assert_eq!(long.net_quote.value, d("24.5"));
        let short = near
            .settle(d("-10"), d("100"), &event, &fees, expiry + 1000)
            .unwrap();
        assert_eq!(short.net_quote.value, d("-25.5"));
        assert_eq!(
            near.settle(d("10"), d("100"), &event, &fees, expiry)
                .unwrap_err(),
            "FUTURES_SETTLEMENT_NOT_AVAILABLE"
        );
        let mut wrong = event.clone();
        wrong.instrument = "BTC-USDT-SWAP".into();
        assert!(
            near.settle(d("10"), d("100"), &wrong, &fees, expiry + 1000)
                .is_err()
        );
        assert!(near.variation(d("10"), d("100"), d("125"), expiry).is_err());
    }

    #[test]
    fn calendar_spread_and_roll_have_exact_units_and_causal_boundary() {
        let (near, far) = pair();
        let at = near.expiry_ms() - DAY_MS;
        let mut near_price = CalendarObservation {
            instrument: near.instrument().into(),
            closed_ms: at,
            available_at_ms: at,
            quote_per_base: d("100"),
        };
        let mut far_price = CalendarObservation {
            instrument: far.instrument().into(),
            closed_ms: at,
            available_at_ms: at,
            quote_per_base: d("110"),
        };
        let spread = calendar_spread(&near, &far, &near_price, &far_price, at).unwrap();
        assert_eq!(spread.far_minus_near, d("10"));
        assert_eq!(spread.far_over_near_minus_one, d("0.1"));
        assert!(calendar_spread(&far, &near, &far_price, &near_price, at).is_err());
        far_price.available_at_ms += 1;
        assert!(calendar_spread(&near, &far, &near_price, &far_price, at).is_err());
        far_price.available_at_ms = at;
        near_price.closed_ms -= 1;
        assert!(calendar_spread(&near, &far, &near_price, &far_price, at).is_err());
        let roll = roll_targets(&near, &far, d("-3"), d("2"), at, at).unwrap();
        assert_eq!(roll.near_target, Decimal::ZERO);
        assert_eq!(roll.far_target, d("-4"));
        assert_eq!(roll.transferred_base, d("-0.3"));
        assert!(roll_targets(&near, &far, d("3"), Decimal::ZERO, at, at - 1).is_err());
        assert!(roll_targets(&near, &far, d("3"), Decimal::ZERO, at, near.expiry_ms()).is_err());
        let indivisible = DatedLinearContract::from_reference(&reference("270625", "0.3")).unwrap();
        assert!(roll_targets(&near, &indivisible, Decimal::ONE, Decimal::ZERO, at, at).is_err());
    }
}
