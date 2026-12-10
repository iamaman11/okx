//! Exact, continuous finance. Exchange facts remain the durable sources.
pub mod attribution;
mod cash_spot;
pub mod coverage;
mod exact_decimal;
pub mod futures_basis;
pub mod nav;
pub use attribution::*;
pub use cash_spot::*;
pub use coverage::*;
pub use futures_basis::*;
pub use nav::*;

/// Address of the supported linear USDT contract history. The instrument
/// reference and native executions still prove product mechanics; parsing
/// an address is never authority to trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearUsdtContract<'a> {
    base_asset: &'a str,
    expiry: Option<&'a str>,
}

impl<'a> LinearUsdtContract<'a> {
    pub fn parse(instrument: &'a str) -> Option<Self> {
        let (family, suffix) = instrument.rsplit_once('-')?;
        let base_asset = family.strip_suffix("-USDT")?;
        if base_asset.is_empty()
            || !base_asset
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return None;
        }
        let expiry = match suffix {
            "SWAP" => None,
            date if date.len() == 6 && date.bytes().all(|b| b.is_ascii_digit()) => Some(date),
            _ => return None,
        };
        Some(Self { base_asset, expiry })
    }

    pub fn base_asset(self) -> &'a str {
        self.base_asset
    }

    pub fn expiry(self) -> Option<&'a str> {
        self.expiry
    }

    pub fn is_dated(self) -> bool {
        self.expiry.is_some()
    }

    pub fn fill_partition(self) -> &'static str {
        match self.expiry {
            Some(_) => "FUTURES",
            None => "SWAP",
        }
    }
}

// Strategy attribution is not another movement of account cash. Use an
// exact component identity rather than interpreting arbitrary allocation legs.
pub const FUTURES_STRATEGY_PNL_COMPONENT: &str = "FUTURES_STRATEGY_PNL";
pub const FUTURES_STRATEGY_LOSS_COMPONENT: &str = "FUTURES_STRATEGY_LOSS_USD";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinanceComponentScope {
    Account,
    StrategyOnly,
}

impl FinanceComponentScope {
    pub fn of(component: &str) -> Self {
        match component {
            FUTURES_STRATEGY_PNL_COMPONENT | FUTURES_STRATEGY_LOSS_COMPONENT => Self::StrategyOnly,
            _ => Self::Account,
        }
    }
}

/// Prepare the strategy's conservative gross loss in USD, never a second
/// campaign/account loss. This does not write money.
pub fn futures_strategy_loss_candidate(
    entry: &crate::FinanceEntry,
    fx: &crate::UsdConversionEvidence,
) -> crate::StoreResult<Option<crate::FinanceEntry>> {
    use crate::StoreError;
    use rust_decimal::{Decimal, RoundingStrategy};

    if entry.component != FUTURES_STRATEGY_PNL_COMPONENT
        || entry.instance_id.as_deref().is_none_or(str::is_empty)
        || entry.currency != "USDT"
        || entry.time <= 0
        || entry.reverses_entry_id.is_some()
        || entry.economic_event_key != entry.source_ref
        || entry.allocation_leg != entry.instance_id.as_deref().unwrap_or_default()
    {
        return Err(StoreError::Invalid("FUTURES_STRATEGY_LOSS_SOURCE_INVALID"));
    }
    if entry.amount >= Decimal::ZERO {
        return Ok(None);
    }
    let unavailable = || StoreError::Invalid("USD_CONVERSION_SOURCE_UNAVAILABLE");
    let rate = fx
        .usd_per_currency
        .get("USDT")
        .copied()
        .filter(|rate| *rate > Decimal::ZERO)
        .ok_or_else(unavailable)?;
    if fx.source_digest.is_empty() || fx.observed_at < entry.time {
        return Err(unavailable());
    }
    let loss = futures_basis::exact_mul(-entry.amount, rate)?
        .round_dp_with_strategy(9, RoundingStrategy::AwayFromZero);
    Ok(Some(crate::FinanceEntry {
        entry_id: format!("{}:usd-loss", entry.entry_id),
        economic_event_key: entry.economic_event_key.clone(),
        component: FUTURES_STRATEGY_LOSS_COMPONENT.into(),
        allocation_leg: entry.allocation_leg.clone(),
        amount: loss,
        currency: "USD".into(),
        instance_id: entry.instance_id.clone(),
        source_ref: format!(
            "{}|fx:{}|rate:{}|at:{}",
            entry.source_ref,
            fx.source_digest,
            rate.normalize(),
            fx.observed_at
        ),
        time: entry.time,
        reverses_entry_id: None,
    }))
}
