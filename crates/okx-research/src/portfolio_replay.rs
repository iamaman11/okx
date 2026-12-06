//! One shared, unleveraged quote-currency ledger for pinned SPOT series.
//!
//! An exposure at closed bar `i` can affect only the next bar's open. This
//! module owns neither market I/O nor a real financial account: the Research
//! Service verifies source currency, product, provenance and resources first.
//! All fills, cash, base quantities and NAV are checked `Decimal` amounts;
//! floating-point inputs are converted at the economic boundary only.

use crate::{
    canonical_sha256,
    economics::{LinearContract, QuoteAmount, SpotPair, futures::DatedLinearContract},
    strategy_registry::Bar,
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub mod linear;

pub const PORTFOLIO_REPLAY_VERSION: &str = "okx.research.portfolio-replay/v1";
/// Bounded so export may independently reexecute the *entire* native result.
pub const MAX_PORTFOLIO_BARS: usize = 8_192;
const BPS: i64 = 10_000;
const INITIAL_CASH: i64 = 10_000;
pub const MAX_PORTFOLIO_ASSETS: usize = 8;
pub const BASKET_REPLAY_VERSION: &str = "okx.research.basket-replay/v1";

/// Pure ledger-side, quote-denominated execution assumptions. Service
/// translates its versioned transport DTO at the architecture boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioReplayRules {
    pub primary_lot_size: String,
    pub secondary_lot_size: String,
    pub min_notional_quote: String,
}

/// Core replay intent, deliberately independent from Research Protocol.
/// `NoTrade` and `Unknown` both preserve existing holdings, for distinct
/// audit reasons; a changed `SetWeights` executes only at the next open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PortfolioTargetExposure {
    SetWeights {
        primary_bps: u16,
        secondary_bps: u16,
    },
    NoTrade,
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioTradeSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioReplayTrade {
    pub time_ms: u64,
    /// Index in the checked, ordered roster of input assets.
    pub asset_index: u8,
    pub side: PortfolioTradeSide,
    pub quantity_exact: String,
    pub execution_price_exact: String,
    pub notional_exact: String,
    pub fee_exact: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioReplayEquity {
    pub time_ms: u64,
    pub cash_exact: String,
    pub primary_base_exact: String,
    pub secondary_base_exact: String,
    pub nav_exact: String,
    pub drawdown_fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioReplaySummary {
    pub initial_nav_exact: String,
    pub final_cash_exact: String,
    pub final_primary_base_exact: String,
    pub final_secondary_base_exact: String,
    pub final_nav_exact: String,
    pub net_pnl_exact: String,
    pub fees_exact: String,
    pub turnover_exact: String,
    pub return_fraction: f64,
    pub max_drawdown_fraction: f64,
    pub trades: usize,
    pub rebalances: usize,
    pub unknown_decisions: usize,
    pub no_trade_decisions: usize,
    pub below_min_notional: usize,
    pub cash_limited_buys: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioReplayResult {
    pub code_version: String,
    pub score_start: usize,
    pub score_end: usize,
    pub summary: PortfolioReplaySummary,
    pub equity: Vec<PortfolioReplayEquity>,
    pub trades: Vec<PortfolioReplayTrade>,
    pub hash: String,
}

/// Explicit scenario requirements, not OKX margin tiers or liquidation rules.
/// Spot inventory is not eligible as collateral in this conservative model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearMarginAssumption {
    pub initial_bps: u16,
    pub maintenance_bps: u16,
}

impl LinearMarginAssumption {
    fn validate(self) -> Result<(), String> {
        if self.maintenance_bps == 0
            || self.maintenance_bps > self.initial_bps
            || self.initial_bps > BPS as u16
        {
            return Err("PORTFOLIO_MARGIN_ASSUMPTION_INVALID".into());
        }
        Ok(())
    }
}

/// One position on the common valuation clock. Linear counts are signed
/// *contracts*, never base units. Its reference price is the price at which
/// unsettled PnL is zero (entry or last explicit cash settlement).
#[derive(Debug, Clone, Copy)]
pub enum MarkedPortfolioPosition<'a> {
    Spot {
        pair: &'a SpotPair,
        base_quantity: Decimal,
        mark_quote_per_base: Decimal,
    },
    Linear {
        contract: &'a LinearContract,
        signed_contracts: Decimal,
        reference_quote_per_base: Decimal,
        mark_quote_per_base: Decimal,
        margin: LinearMarginAssumption,
    },
    DatedLinear {
        contract: &'a DatedLinearContract,
        signed_contracts: Decimal,
        reference_quote_per_base: Decimal,
        mark_quote_per_base: Decimal,
        margin: LinearMarginAssumption,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioCollateralState {
    Sufficient,
    InitialRequirementDeficit,
    MaintenanceRequirementDeficit,
}

/// One shared quote balance, with joint NAV, signed exposure and declared
/// collateral requirements. No FX, venue margin tier, liquidation price,
/// maintenance schedule or historical risk claim is inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortfolioMark {
    pub currency: String,
    pub cash: Decimal,
    pub spot_value: Decimal,
    pub linear_unrealized_pnl: Decimal,
    pub equity: Decimal,
    pub gross_exposure: Decimal,
    pub net_exposure: Decimal,
    pub linear_collateral: Decimal,
    pub initial_requirement: Decimal,
    pub maintenance_requirement: Decimal,
    pub available_initial_collateral: Decimal,
    pub maintenance_headroom: Decimal,
    pub collateral_state: PortfolioCollateralState,
}

fn add_money(total: &mut Decimal, amount: Decimal) -> Result<(), String> {
    *total = total
        .checked_add(amount)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    Ok(())
}

fn sub_money(left: Decimal, right: Decimal) -> Result<Decimal, String> {
    left.checked_sub(right)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}

/// Mark distinct same-quote positions against the actual shared cash pool.
/// Cash already includes executed cash flows, fees and realized funding;
/// unrealized linear PnL must not also be in cash. This is a valuation
/// primitive, not an order loop. A margin deficit is reported, not erased by
/// invented liquidation fills or by treating spot holdings as collateral.
pub fn mark_portfolio(
    cash: &QuoteAmount,
    positions: &[MarkedPortfolioPosition<'_>],
) -> Result<PortfolioMark, String> {
    if positions.is_empty() {
        return Err("PORTFOLIO_ROSTER_INVALID".into());
    }
    mark_active_portfolio(cash, positions)
}

fn mark_active_portfolio(
    cash: &QuoteAmount,
    positions: &[MarkedPortfolioPosition<'_>],
) -> Result<PortfolioMark, String> {
    QuoteAmount::exact(&cash.currency, cash.value)?;
    if positions.len() > MAX_PORTFOLIO_ASSETS {
        return Err("PORTFOLIO_ROSTER_INVALID".into());
    }
    let mut instruments = std::collections::BTreeSet::new();
    let mut spot_value = Decimal::ZERO;
    let mut linear_unrealized_pnl = Decimal::ZERO;
    let mut gross_exposure = Decimal::ZERO;
    let mut net_exposure = Decimal::ZERO;
    let mut initial_requirement = Decimal::ZERO;
    let mut maintenance_requirement = Decimal::ZERO;
    let zero = QuoteAmount::exact(&cash.currency, Decimal::ZERO)?;
    for position in positions {
        let (instrument, exposure) = match *position {
            MarkedPortfolioPosition::Spot {
                pair,
                base_quantity,
                mark_quote_per_base,
            } => {
                if pair.quote_currency != cash.currency {
                    return Err("CURRENCY_MISMATCH_FX_REQUIRED".into());
                }
                if SpotPair::from_instrument(&pair.instrument)? != *pair
                    || base_quantity < Decimal::ZERO
                    || mark_quote_per_base <= Decimal::ZERO
                {
                    return Err("PORTFOLIO_SPOT_POSITION_INVALID".into());
                }
                let value = checked_mul(base_quantity, mark_quote_per_base)?;
                add_money(&mut spot_value, value)?;
                (&pair.instrument, value)
            }
            derivative => {
                let (
                    contract,
                    signed_contracts,
                    reference_quote_per_base,
                    mark_quote_per_base,
                    margin,
                ) = match derivative {
                    MarkedPortfolioPosition::Linear {
                        contract,
                        signed_contracts,
                        reference_quote_per_base,
                        mark_quote_per_base,
                        margin,
                    } => {
                        let multiplier = contract.base_per_contract.to_string();
                        let checked = LinearContract::from_reference(
                            &contract.instrument,
                            Some("linear"),
                            Some(&multiplier),
                            Some(&contract.base_asset),
                            Some(&contract.quote_currency),
                        )?;
                        if checked != *contract {
                            return Err("PORTFOLIO_LINEAR_CONTRACT_INVALID".into());
                        }
                        (
                            contract,
                            signed_contracts,
                            reference_quote_per_base,
                            mark_quote_per_base,
                            margin,
                        )
                    }
                    MarkedPortfolioPosition::DatedLinear {
                        contract,
                        signed_contracts,
                        reference_quote_per_base,
                        mark_quote_per_base,
                        margin,
                    } => {
                        contract.validate_quantity(signed_contracts)?;
                        (
                            contract.linear_economics(),
                            signed_contracts,
                            reference_quote_per_base,
                            mark_quote_per_base,
                            margin,
                        )
                    }
                    MarkedPortfolioPosition::Spot { .. } => unreachable!(),
                };
                if contract.quote_currency != cash.currency {
                    return Err("CURRENCY_MISMATCH_FX_REQUIRED".into());
                }
                margin.validate()?;
                let pnl = contract.pnl_signed(
                    signed_contracts,
                    reference_quote_per_base,
                    mark_quote_per_base,
                    &zero,
                    &zero,
                )?;
                let exposure = checked_mul(pnl.base_quantity, mark_quote_per_base)?;
                let gross = exposure.abs();
                let requirement =
                    |bps| checked_div(checked_mul(gross, Decimal::from(bps))?, Decimal::from(BPS));
                add_money(&mut initial_requirement, requirement(margin.initial_bps)?)?;
                add_money(
                    &mut maintenance_requirement,
                    requirement(margin.maintenance_bps)?,
                )?;
                add_money(&mut linear_unrealized_pnl, pnl.gross_quote.value)?;
                (&contract.instrument, exposure)
            }
        };
        if !instruments.insert(instrument) {
            return Err("PORTFOLIO_DUPLICATE_INSTRUMENT".into());
        }
        add_money(&mut gross_exposure, exposure.abs())?;
        add_money(&mut net_exposure, exposure)?;
    }
    let mut linear_collateral = cash.value;
    add_money(&mut linear_collateral, linear_unrealized_pnl)?;
    let mut equity = linear_collateral;
    add_money(&mut equity, spot_value)?;
    let available_initial_collateral = sub_money(linear_collateral, initial_requirement)?;
    let maintenance_headroom = sub_money(linear_collateral, maintenance_requirement)?;
    let collateral_state = if maintenance_headroom < Decimal::ZERO {
        PortfolioCollateralState::MaintenanceRequirementDeficit
    } else if available_initial_collateral < Decimal::ZERO {
        PortfolioCollateralState::InitialRequirementDeficit
    } else {
        PortfolioCollateralState::Sufficient
    };
    Ok(PortfolioMark {
        currency: cash.currency.clone(),
        cash: cash.value,
        spot_value,
        linear_unrealized_pnl,
        equity,
        gross_exposure,
        net_exposure,
        linear_collateral,
        initial_requirement,
        maintenance_requirement,
        available_initial_collateral,
        maintenance_headroom,
        collateral_state,
    })
}

/// Assumptions of one asset, in the same explicitly bound quote currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketAssetRules {
    pub lot_size: String,
    pub min_notional_quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketReplayRules {
    pub initial_cash_quote: String,
    pub assets: Vec<BasketAssetRules>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BasketTargetExposure {
    SetWeights { weights_bps: Vec<u16> },
    NoTrade,
    Unknown { reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketReplayEquity {
    pub time_ms: u64,
    pub cash_exact: String,
    pub base_exact: Vec<String>,
    pub gross_exposure_quote_exact: String,
    pub nav_exact: String,
    pub drawdown_fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketReplaySummary {
    pub initial_nav_exact: String,
    pub final_cash_exact: String,
    pub final_base_exact: Vec<String>,
    pub final_nav_exact: String,
    pub net_pnl_exact: String,
    pub fees_exact: String,
    pub turnover_exact: String,
    pub return_fraction: f64,
    pub max_drawdown_fraction: f64,
    pub trades: usize,
    pub rebalances: usize,
    pub unknown_decisions: usize,
    pub no_trade_decisions: usize,
    pub below_min_notional: usize,
    pub cash_limited_buys: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketReplayResult {
    pub code_version: String,
    pub score_start: usize,
    pub score_end: usize,
    pub summary: BasketReplaySummary,
    pub equity: Vec<BasketReplayEquity>,
    pub trades: Vec<PortfolioReplayTrade>,
    pub hash: String,
}

#[derive(Debug, Clone, Copy)]
struct VerifiedCosts {
    taker_rate: Decimal,
    slippage_rate: Decimal,
}

#[derive(Debug, Clone, Copy)]
struct VerifiedAssetRules {
    lot: Decimal,
    min_notional: Decimal,
}

struct VerifiedRules {
    initial: Decimal,
    assets: Vec<VerifiedAssetRules>,
}

#[derive(Debug, Clone, Copy)]
struct QuotePayment {
    notional: Decimal,
    fee: Decimal,
    total: Decimal,
}

#[derive(Debug)]
struct Money {
    cash: Decimal,
    base: Vec<Decimal>,
    fees: Decimal,
    turnover: Decimal,
}

impl Money {
    fn new(initial: Decimal, assets: usize) -> Self {
        Self {
            cash: initial,
            base: vec![Decimal::ZERO; assets],
            fees: Decimal::ZERO,
            turnover: Decimal::ZERO,
        }
    }

    fn nav(&self, marks: &[Decimal]) -> Result<Decimal, String> {
        self.base
            .iter()
            .zip(marks)
            .try_fold(self.cash, |nav, (&base, &mark)| {
                nav.checked_add(checked_mul(base, mark)?)
                    .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        index: usize,
        side: PortfolioTradeSide,
        quantity: Decimal,
        open: Decimal,
        costs: VerifiedCosts,
        time_ms: u64,
        trades: &mut Vec<PortfolioReplayTrade>,
    ) -> Result<(), String> {
        if quantity <= Decimal::ZERO || index >= self.base.len() {
            return Err("PORTFOLIO_INVALID_FILL".into());
        }
        let fill_multiplier = match side {
            PortfolioTradeSide::Buy => Decimal::ONE.checked_add(costs.slippage_rate),
            PortfolioTradeSide::Sell => Decimal::ONE.checked_sub(costs.slippage_rate),
        }
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
        let price = checked_mul(open, fill_multiplier)?;
        if price <= Decimal::ZERO {
            return Err("PORTFOLIO_INVALID_FILL_PRICE".into());
        }
        let payment = quote_payment(quantity, price, costs.taker_rate)?;
        let (notional, fee) = (payment.notional, payment.fee);
        let (new_cash, new_base) = match side {
            PortfolioTradeSide::Buy => {
                let remaining = self
                    .cash
                    .checked_sub(payment.total)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                if remaining < Decimal::ZERO {
                    return Err("PORTFOLIO_INSUFFICIENT_CASH".into());
                }
                let holding = self.base[index]
                    .checked_add(quantity)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                (remaining, holding)
            }
            PortfolioTradeSide::Sell => {
                let holding = self.base[index]
                    .checked_sub(quantity)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                if holding < Decimal::ZERO {
                    return Err("PORTFOLIO_SHORT_FORBIDDEN".into());
                }
                let proceeds = notional
                    .checked_sub(fee)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                let available = self
                    .cash
                    .checked_add(proceeds)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                if available < Decimal::ZERO {
                    return Err("PORTFOLIO_NEGATIVE_CASH".into());
                }
                (available, holding)
            }
        };
        let new_fees = self
            .fees
            .checked_add(fee)
            .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
        let new_turnover = self
            .turnover
            .checked_add(notional)
            .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
        // A checked, atomic transition: do not partially mutate after an error.
        self.cash = new_cash;
        self.base[index] = new_base;
        self.fees = new_fees;
        self.turnover = new_turnover;
        trades.push(PortfolioReplayTrade {
            time_ms,
            asset_index: index as u8,
            side,
            quantity_exact: exact(quantity),
            execution_price_exact: exact(price),
            notional_exact: exact(notional),
            fee_exact: exact(fee),
            reason: "changed_target_next_open".into(),
        });
        Ok(())
    }
}

fn exact(value: Decimal) -> String {
    value.normalize().to_string()
}

fn decimal_float(value: f64) -> Result<Decimal, String> {
    if !value.is_finite() {
        return Err("PORTFOLIO_NONFINITE".into());
    }
    Decimal::from_str(&value.to_string()).map_err(|_| "PORTFOLIO_DECIMAL_INVALID".into())
}

fn decimal_positive(text: &str) -> Result<Decimal, String> {
    if text.len() > 64 || text.is_empty() || text.starts_with('+') || text.starts_with('-') {
        return Err("PORTFOLIO_RULE_INVALID".into());
    }
    let number = Decimal::from_str(text).map_err(|_| "PORTFOLIO_RULE_INVALID")?;
    if number <= Decimal::ZERO {
        return Err("PORTFOLIO_RULE_INVALID".into());
    }
    Ok(number)
}

fn checked_mul(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_mul(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}

fn checked_div(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_div(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}

fn quote_payment(
    quantity: Decimal,
    fill_price: Decimal,
    taker_rate: Decimal,
) -> Result<QuotePayment, String> {
    let notional = checked_mul(quantity, fill_price)?;
    let fee = checked_mul(notional, taker_rate)?;
    let total = notional
        .checked_add(fee)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    Ok(QuotePayment {
        notional,
        fee,
        total,
    })
}

fn floor_to_lot(amount: Decimal, lot: Decimal) -> Result<Decimal, String> {
    if amount < Decimal::ZERO {
        return Err("PORTFOLIO_NEGATIVE_QUANTITY".into());
    }
    checked_mul(checked_div(amount, lot)?.floor(), lot)
}

fn verified_costs(taker_fee_bps: f64, slippage_bps: f64) -> Result<VerifiedCosts, String> {
    if !taker_fee_bps.is_finite()
        || !slippage_bps.is_finite()
        || !(0.0..=10_000.0).contains(&taker_fee_bps)
        || !(0.0..10_000.0).contains(&slippage_bps)
    {
        return Err("PORTFOLIO_COST_INVALID".into());
    }
    Ok(VerifiedCosts {
        taker_rate: checked_div(decimal_float(taker_fee_bps)?, Decimal::from(BPS))?,
        slippage_rate: checked_div(decimal_float(slippage_bps)?, Decimal::from(BPS))?,
    })
}

fn verified_rules(rules: &BasketReplayRules, assets: usize) -> Result<VerifiedRules, String> {
    if !(1..=MAX_PORTFOLIO_ASSETS).contains(&assets) || rules.assets.len() != assets {
        return Err("PORTFOLIO_ROSTER_INVALID".into());
    }
    let initial = decimal_positive(&rules.initial_cash_quote)?;
    let assets = rules
        .assets
        .iter()
        .map(|rule| {
            Ok(VerifiedAssetRules {
                lot: decimal_positive(&rule.lot_size)?,
                min_notional: decimal_positive(&rule.min_notional_quote)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(VerifiedRules { initial, assets })
}

fn checked_bars(sources: &[&[Bar]], timeframe_ms: u64) -> Result<(), String> {
    checked_market_grid(sources, timeframe_ms, false)
}

fn checked_market_grid(sources: &[&[Bar]], timeframe_ms: u64, linear: bool) -> Result<(), String> {
    let Some(primary) = sources.first() else {
        return Err("PORTFOLIO_ROSTER_INVALID".into());
    };
    if primary.is_empty()
        || primary.len() > MAX_PORTFOLIO_BARS
        || timeframe_ms == 0
        || sources.iter().any(|source| source.len() != primary.len())
    {
        return Err("PORTFOLIO_GRID_INVALID".into());
    }
    for (index, reference) in primary.iter().enumerate() {
        if !reference.time.is_multiple_of(timeframe_ms)
            || (index > 0
                && primary[index - 1].time.checked_add(timeframe_ms) != Some(reference.time))
        {
            return Err("PORTFOLIO_GRID_INVALID".into());
        }
        for source in sources {
            let bar = &source[index];
            if bar.time != reference.time {
                return Err("PORTFOLIO_GRID_INVALID".into());
            }
            if ![bar.open, bar.high, bar.low, bar.close, bar.volume]
                .iter()
                .all(|value| value.is_finite())
                || bar.open <= 0.0
                || bar.close <= 0.0
                || bar.low <= 0.0
                || bar.high < bar.low
                || bar.high < bar.open
                || bar.high < bar.close
                || bar.low > bar.open
                || bar.low > bar.close
                || bar.volume < 0.0
                || (!linear && bar.funding_rate.is_some())
                || bar.funding_rate.is_some_and(|rate| !rate.is_finite())
            {
                return Err("PORTFOLIO_BAR_INVALID".into());
            }
        }
    }
    Ok(())
}

fn marks(sources: &[&[Bar]], index: usize, open: bool) -> Result<Vec<Decimal>, String> {
    sources
        .iter()
        .map(|source| {
            let bar = &source[index];
            decimal_float(if open { bar.open } else { bar.close })
        })
        .collect()
}

#[derive(Default)]
struct Counters {
    rebalances: usize,
    unknown_decisions: usize,
    no_trade_decisions: usize,
    below_min_notional: usize,
    cash_limited_buys: usize,
}

/// `decisions[i]` is known only after candle `i` closes. Quantities are
/// determined from the *previous close* price and NAV at that known decision
/// instant. The following open may alter fills or cash capacity, never the
/// intended quantities. No signal/price from the execution candle enters the
/// decision or order sizing.
///
/// `score_start..score_end` represents one independently initialised scoring
/// ledger. Its earlier bars are causal warmup, not previous account capital.
#[allow(clippy::too_many_arguments)]
fn replay_kernel(
    sources: &[&[Bar]],
    decisions: &[BasketTargetExposure],
    rules: &VerifiedRules,
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<BasketReplayResult, String> {
    let primary = sources[0];
    let assets = sources.len();
    if decisions.len() != primary.len()
        || score_start >= score_end
        || score_end > primary.len()
        || score_start == 0
    {
        return Err("PORTFOLIO_SCORE_RANGE_INVALID".into());
    }
    // Structural validation precedes work, including the first market event.
    checked_bars(sources, timeframe_ms)?;
    let costs = verified_costs(taker_fee_bps, slippage_bps)?;
    for decision in decisions {
        match decision {
            BasketTargetExposure::SetWeights { weights_bps }
                if weights_bps.len() == assets
                    && weights_bps
                        .iter()
                        .map(|&weight| u32::from(weight))
                        .sum::<u32>()
                        <= BPS as u32 => {}
            BasketTargetExposure::SetWeights { .. } => {
                return Err("PORTFOLIO_EXPOSURE_LIMIT".into());
            }
            BasketTargetExposure::Unknown { reason } if !(1..=128).contains(&reason.len()) => {
                return Err("PORTFOLIO_UNKNOWN_REASON_INVALID".into());
            }
            BasketTargetExposure::NoTrade | BasketTargetExposure::Unknown { .. } => {}
        }
    }
    let (mut money, mut counters) = (Money::new(rules.initial, assets), Counters::default());
    let mut trades = Vec::new();
    let mut equity = Vec::with_capacity(score_end - score_start);
    let mut previous_weights: Option<&[u16]> = None;
    let initial = rules.initial;
    let mut peak = initial;
    let mut max_drawdown = Decimal::ZERO;

    for index in score_start..score_end {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let opens = marks(sources, index, true)?;
        match &decisions[index - 1] {
            BasketTargetExposure::SetWeights { weights_bps }
                if previous_weights != Some(weights_bps.as_slice()) =>
            {
                let decision_marks = marks(sources, index - 1, false)?;
                let nav_before = money.nav(&decision_marks)?;
                if nav_before <= Decimal::ZERO {
                    return Err("PORTFOLIO_NAV_INVALID".into());
                }
                let mut desired = vec![Decimal::ZERO; assets];
                for asset in 0..assets {
                    let target_quote = checked_div(
                        checked_mul(nav_before, Decimal::from(weights_bps[asset]))?,
                        Decimal::from(BPS),
                    )?;
                    desired[asset] = floor_to_lot(
                        checked_div(target_quote, decision_marks[asset])?,
                        rules.assets[asset].lot,
                    )?;
                }
                // Sell before buying. All intended positions were sized at
                // the same *prior closed-bar* NAV, never independent pools or
                // today's not-yet-known open prices.
                for asset in 0..assets {
                    if money.base[asset] > desired[asset] {
                        let sell = floor_to_lot(
                            money.base[asset] - desired[asset],
                            rules.assets[asset].lot,
                        )?;
                        if sell > Decimal::ZERO {
                            let fill_price = checked_mul(
                                opens[asset],
                                Decimal::ONE
                                    .checked_sub(costs.slippage_rate)
                                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?,
                            )?;
                            let notional = checked_mul(sell, fill_price)?;
                            if notional >= rules.assets[asset].min_notional {
                                money.fill(
                                    asset,
                                    PortfolioTradeSide::Sell,
                                    sell,
                                    opens[asset],
                                    costs,
                                    primary[index].time,
                                    &mut trades,
                                )?;
                            } else {
                                counters.below_min_notional += 1;
                            }
                        }
                    }
                }
                // Buy requests are simultaneous, not first-asset-priority.
                // Determine all fee/slippage-inclusive spend requirements
                // before granting any cash. A price gap or fee must not give
                // any instrument priority over the other allocations.
                let buy_multiplier = Decimal::ONE
                    .checked_add(costs.slippage_rate)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                let mut buy_qty = vec![Decimal::ZERO; assets];
                let mut buy_price = vec![Decimal::ZERO; assets];
                let mut required_cash = Decimal::ZERO;
                for asset in 0..assets {
                    if desired[asset] <= money.base[asset] {
                        continue;
                    }
                    let qty =
                        floor_to_lot(desired[asset] - money.base[asset], rules.assets[asset].lot)?;
                    if qty == Decimal::ZERO {
                        continue;
                    }
                    buy_price[asset] = checked_mul(opens[asset], buy_multiplier)?;
                    if checked_mul(qty, buy_price[asset])? < rules.assets[asset].min_notional {
                        counters.below_min_notional += 1;
                        continue;
                    }
                    let payment = quote_payment(qty, buy_price[asset], costs.taker_rate)?.total;
                    required_cash = required_cash
                        .checked_add(payment)
                        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                    buy_qty[asset] = qty;
                }
                if required_cash > money.cash {
                    let common_scale = checked_div(money.cash, required_cash)?;
                    for asset in 0..assets {
                        if buy_qty[asset] > Decimal::ZERO {
                            let scaled = floor_to_lot(
                                checked_mul(buy_qty[asset], common_scale)?,
                                rules.assets[asset].lot,
                            )?;
                            if scaled < buy_qty[asset] {
                                counters.cash_limited_buys += 1;
                            }
                            buy_qty[asset] = scaled;
                        }
                    }
                }
                let mut scaled_required_cash = Decimal::ZERO;
                for asset in 0..assets {
                    let payment =
                        quote_payment(buy_qty[asset], buy_price[asset], costs.taker_rate)?.total;
                    scaled_required_cash = scaled_required_cash
                        .checked_add(payment)
                        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                }
                // Decimal multiplication/division has finite precision. A
                // rare rounding overflow rejects atomically before any buy
                // instead of silently favoring the first instrument.
                if scaled_required_cash > money.cash {
                    return Err("PORTFOLIO_PRO_RATA_CASH_ROUNDING".into());
                }
                for asset in 0..assets {
                    let qty = buy_qty[asset];
                    if qty == Decimal::ZERO {
                        continue;
                    }
                    if checked_mul(qty, buy_price[asset])? < rules.assets[asset].min_notional {
                        // Rounding or shared-cash scaling can make an
                        // otherwise legal buy too small; keep spare cash.
                        counters.below_min_notional += 1;
                        continue;
                    }
                    money.fill(
                        asset,
                        PortfolioTradeSide::Buy,
                        qty,
                        opens[asset],
                        costs,
                        primary[index].time,
                        &mut trades,
                    )?;
                }
                counters.rebalances += 1;
                previous_weights = Some(weights_bps.as_slice());
            }
            BasketTargetExposure::SetWeights { .. } => {} // No hidden every-bar rebalance.
            BasketTargetExposure::NoTrade => counters.no_trade_decisions += 1,
            BasketTargetExposure::Unknown { .. } => counters.unknown_decisions += 1,
        }
        if money.cash < Decimal::ZERO || money.base.iter().any(|quantity| *quantity < Decimal::ZERO)
        {
            return Err("PORTFOLIO_INVENTORY_INVALID".into());
        }
        let closes = marks(sources, index, false)?;
        let nav = money.nav(&closes)?;
        if nav <= Decimal::ZERO {
            return Err("PORTFOLIO_NAV_INVALID".into());
        }
        peak = peak.max(nav);
        let drawdown = checked_div(
            peak.checked_sub(nav).ok_or("PORTFOLIO_MONEY_OVERFLOW")?,
            peak,
        )?;
        max_drawdown = max_drawdown.max(drawdown);
        equity.push(BasketReplayEquity {
            time_ms: primary[index]
                .time
                .checked_add(timeframe_ms)
                .ok_or("PORTFOLIO_TIMESTAMP_OVERFLOW")?,
            cash_exact: exact(money.cash),
            base_exact: money.base.iter().copied().map(exact).collect(),
            gross_exposure_quote_exact: exact(
                nav.checked_sub(money.cash)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?,
            ),
            nav_exact: exact(nav),
            drawdown_fraction: drawdown.to_f64().ok_or("PORTFOLIO_DECIMAL_INVALID")?,
        });
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let last_nav = money.nav(&marks(sources, score_end - 1, false)?)?;
    let pnl = last_nav
        .checked_sub(initial)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    let return_fraction = checked_div(pnl, initial)?
        .to_f64()
        .ok_or("PORTFOLIO_DECIMAL_INVALID")?;
    let summary = BasketReplaySummary {
        initial_nav_exact: exact(initial),
        final_cash_exact: exact(money.cash),
        final_base_exact: money.base.iter().copied().map(exact).collect(),
        final_nav_exact: exact(last_nav),
        net_pnl_exact: exact(pnl),
        fees_exact: exact(money.fees),
        turnover_exact: exact(money.turnover),
        return_fraction,
        max_drawdown_fraction: max_drawdown.to_f64().ok_or("PORTFOLIO_DECIMAL_INVALID")?,
        trades: trades.len(),
        rebalances: counters.rebalances,
        unknown_decisions: counters.unknown_decisions,
        no_trade_decisions: counters.no_trade_decisions,
        below_min_notional: counters.below_min_notional,
        cash_limited_buys: counters.cash_limited_buys,
    };
    Ok(BasketReplayResult {
        code_version: BASKET_REPLAY_VERSION.into(),
        score_start,
        score_end,
        summary,
        equity,
        trades,
        hash: String::new(),
    })
}

/// General same-quote SPOT basket replay. The service must prove distinct
/// asset identities, common quote currency and pinned source provenance.
/// The ordered roster binds every target, lot, fill and holding.
#[allow(clippy::too_many_arguments)]
pub fn replay_basket(
    sources: &[&[Bar]],
    decisions: &[BasketTargetExposure],
    rules: &BasketReplayRules,
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<BasketReplayResult, String> {
    let verified = verified_rules(rules, sources.len())?;
    let mut result = replay_kernel(
        sources,
        decisions,
        &verified,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        score_start,
        score_end,
        cancel,
    )?;
    let canonical_rules = verified
        .assets
        .iter()
        .map(|rule| (exact(rule.lot), exact(rule.min_notional)))
        .collect::<Vec<_>>();
    let prefixes = sources
        .iter()
        .map(|source| &source[..score_end])
        .collect::<Vec<_>>();
    result.hash = canonical_sha256(&(
        BASKET_REPLAY_VERSION,
        prefixes,
        &decisions[..score_end],
        exact(verified.initial),
        canonical_rules,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        &result,
    ))
    .map_err(|_| "PORTFOLIO_HASH_FAILED")?;
    Ok(result)
}

/// Existing two-asset experiment projects the same checked ledger result.
/// Its previously accepted immutable replay identity is retained; there is
/// no second money loop, strategy interpreter or financial owner.
#[allow(clippy::too_many_arguments)]
pub fn replay_portfolio(
    primary: &[Bar],
    secondary: &[Bar],
    decisions: &[PortfolioTargetExposure],
    rules: &PortfolioReplayRules,
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<PortfolioReplayResult, String> {
    if decisions.len() != primary.len()
        || score_start >= score_end
        || score_end > primary.len()
        || score_start == 0
    {
        return Err("PORTFOLIO_SCORE_RANGE_INVALID".into());
    }
    let basket_rules = BasketReplayRules {
        initial_cash_quote: INITIAL_CASH.to_string(),
        assets: vec![
            BasketAssetRules {
                lot_size: rules.primary_lot_size.clone(),
                min_notional_quote: rules.min_notional_quote.clone(),
            },
            BasketAssetRules {
                lot_size: rules.secondary_lot_size.clone(),
                min_notional_quote: rules.min_notional_quote.clone(),
            },
        ],
    };
    let verified = verified_rules(&basket_rules, 2)?;
    let basket_decisions = decisions
        .iter()
        .map(|decision| match decision {
            PortfolioTargetExposure::SetWeights {
                primary_bps,
                secondary_bps,
            } => BasketTargetExposure::SetWeights {
                weights_bps: vec![*primary_bps, *secondary_bps],
            },
            PortfolioTargetExposure::NoTrade => BasketTargetExposure::NoTrade,
            PortfolioTargetExposure::Unknown { reason } => BasketTargetExposure::Unknown {
                reason: reason.clone(),
            },
        })
        .collect::<Vec<_>>();
    let basket = replay_kernel(
        &[primary, secondary],
        &basket_decisions,
        &verified,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        score_start,
        score_end,
        cancel,
    )?;
    let summary = basket.summary;
    let mut result = PortfolioReplayResult {
        code_version: PORTFOLIO_REPLAY_VERSION.into(),
        score_start,
        score_end,
        summary: PortfolioReplaySummary {
            initial_nav_exact: summary.initial_nav_exact,
            final_cash_exact: summary.final_cash_exact,
            final_primary_base_exact: summary.final_base_exact[0].clone(),
            final_secondary_base_exact: summary.final_base_exact[1].clone(),
            final_nav_exact: summary.final_nav_exact,
            net_pnl_exact: summary.net_pnl_exact,
            fees_exact: summary.fees_exact,
            turnover_exact: summary.turnover_exact,
            return_fraction: summary.return_fraction,
            max_drawdown_fraction: summary.max_drawdown_fraction,
            trades: summary.trades,
            rebalances: summary.rebalances,
            unknown_decisions: summary.unknown_decisions,
            no_trade_decisions: summary.no_trade_decisions,
            below_min_notional: summary.below_min_notional,
            cash_limited_buys: summary.cash_limited_buys,
        },
        equity: basket
            .equity
            .into_iter()
            .map(|row| PortfolioReplayEquity {
                time_ms: row.time_ms,
                cash_exact: row.cash_exact,
                primary_base_exact: row.base_exact[0].clone(),
                secondary_base_exact: row.base_exact[1].clone(),
                nav_exact: row.nav_exact,
                drawdown_fraction: row.drawdown_fraction,
            })
            .collect(),
        trades: basket.trades,
        hash: String::new(),
    };
    let canonical_rules = [
        exact(verified.assets[0].lot),
        exact(verified.assets[1].lot),
        exact(verified.assets[0].min_notional),
    ];
    result.hash = canonical_sha256(&(
        PORTFOLIO_REPLAY_VERSION,
        &primary[..score_end],
        &secondary[..score_end],
        &decisions[..score_end],
        canonical_rules,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        &result,
    ))
    .map_err(|_| "PORTFOLIO_HASH_FAILED")?;
    Ok(result)
}

#[cfg(test)]
mod portfolio_mark_tests {
    use super::*;

    fn d(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    fn linear(instrument: &str, base: &str, multiplier: &str) -> LinearContract {
        LinearContract::from_reference(
            instrument,
            Some("linear"),
            Some(multiplier),
            Some(base),
            Some("USDT"),
        )
        .unwrap()
    }

    #[test]
    fn mixed_spot_long_short_joint_nav_margin_and_signed_funding_oracle() {
        let spot = SpotPair::from_instrument("SOL-USDT").unwrap();
        let btc = linear("BTC-USDT-SWAP", "BTC", "0.1");
        let eth = linear("ETH-USDT-SWAP", "ETH", "0.5");
        let long_funding = btc.funding_at_mark(d("10"), d("120"), d("0.01")).unwrap();
        let short_funding = eth.funding_at_mark(d("-20"), d("40"), d("0.01")).unwrap();
        assert_eq!(long_funding.value, d("1.2"));
        assert_eq!(short_funding.value, d("-4"));
        // Cash after a 3000 SPOT purchase and the two explicit settlements.
        let cash = QuoteAmount::exact("USDT", d("7002.8")).unwrap();
        let positions = [
            MarkedPortfolioPosition::Spot {
                pair: &spot,
                base_quantity: d("30"),
                mark_quote_per_base: d("110"),
            },
            MarkedPortfolioPosition::Linear {
                contract: &btc,
                signed_contracts: d("10"),
                reference_quote_per_base: d("100"),
                mark_quote_per_base: d("120"),
                margin: LinearMarginAssumption {
                    initial_bps: 2000,
                    maintenance_bps: 1000,
                },
            },
            MarkedPortfolioPosition::Linear {
                contract: &eth,
                signed_contracts: d("-20"),
                reference_quote_per_base: d("50"),
                mark_quote_per_base: d("40"),
                margin: LinearMarginAssumption {
                    initial_bps: 2500,
                    maintenance_bps: 500,
                },
            },
        ];
        let result = mark_portfolio(&cash, &positions).unwrap();
        assert_eq!(result.spot_value, d("3300"));
        assert_eq!(result.linear_unrealized_pnl, d("120"));
        assert_eq!(result.equity, d("10422.8"));
        assert_eq!(result.gross_exposure, d("3820"));
        assert_eq!(result.net_exposure, d("3020"));
        assert_eq!(result.linear_collateral, d("7122.8"));
        assert_eq!(result.initial_requirement, d("124"));
        assert_eq!(result.maintenance_requirement, d("32"));
        assert_eq!(result.available_initial_collateral, d("6998.8"));
        assert_eq!(result.maintenance_headroom, d("7090.8"));
        assert_eq!(
            result.collateral_state,
            PortfolioCollateralState::Sufficient
        );
        let mut reordered = positions;
        reordered.reverse();
        assert_eq!(mark_portfolio(&cash, &reordered).unwrap(), result);
        assert!(mark_portfolio(&cash, &[positions[0], positions[0]]).is_err());
        let usd = QuoteAmount::exact("USD", cash.value).unwrap();
        assert_eq!(
            mark_portfolio(&usd, &positions).unwrap_err(),
            "CURRENCY_MISMATCH_FX_REQUIRED"
        );
        assert!(
            btc.funding_at_mark(d("10"), Decimal::ZERO, d("0.01"))
                .is_err()
        );
    }

    #[test]
    fn collateral_deficit_is_not_liquidated_or_hidden_by_spot_inventory() {
        let spot = SpotPair::from_instrument("SOL-USDT").unwrap();
        let eth = linear("ETH-USDT-SWAP", "ETH", "1");
        let positions = [
            MarkedPortfolioPosition::Spot {
                pair: &spot,
                base_quantity: d("100"),
                mark_quote_per_base: d("100"),
            },
            MarkedPortfolioPosition::Linear {
                contract: &eth,
                signed_contracts: d("-10"),
                reference_quote_per_base: d("100"),
                mark_quote_per_base: d("150"),
                margin: LinearMarginAssumption {
                    initial_bps: 2000,
                    maintenance_bps: 1000,
                },
            },
        ];
        let cash = QuoteAmount::exact("USDT", d("700")).unwrap();
        let mark = mark_portfolio(&cash, &positions).unwrap();
        assert_eq!(mark.equity, d("10200"));
        assert_eq!(mark.linear_collateral, d("200"));
        assert_eq!(mark.available_initial_collateral, d("-100"));
        assert_eq!(mark.maintenance_headroom, d("50"));
        assert_eq!(
            mark.collateral_state,
            PortfolioCollateralState::InitialRequirementDeficit
        );
        let cash = QuoteAmount::exact("USDT", d("600")).unwrap();
        let mark = mark_portfolio(&cash, &positions).unwrap();
        assert_eq!(mark.equity, d("10100"));
        assert_eq!(mark.maintenance_headroom, d("-50"));
        assert_eq!(
            mark.collateral_state,
            PortfolioCollateralState::MaintenanceRequirementDeficit
        );
        let invalid = MarkedPortfolioPosition::Linear {
            contract: &eth,
            signed_contracts: d("-10"),
            reference_quote_per_base: d("100"),
            mark_quote_per_base: d("150"),
            margin: LinearMarginAssumption {
                initial_bps: 1000,
                maintenance_bps: 2000,
            },
        };
        assert_eq!(
            mark_portfolio(&cash, &[invalid]).unwrap_err(),
            "PORTFOLIO_MARGIN_ASSUMPTION_INVALID"
        );
    }
}
