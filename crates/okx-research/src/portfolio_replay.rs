//! One shared, unleveraged quote-currency model for two pinned SPOT series.
//!
//! An exposure at closed bar `i` can affect only the next bar's open. This
//! module owns neither market I/O nor a real financial account: the Research
//! Service verifies source currency, product, provenance and resources first.
//! All fills, cash, base quantities and NAV are checked `Decimal` amounts;
//! floating-point inputs are converted at the economic boundary only.

use crate::{canonical_sha256, strategy_registry::Bar};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub const PORTFOLIO_REPLAY_VERSION: &str = "okx.research.portfolio-replay/v1";
/// Bounded so export may independently reexecute the *entire* native result.
pub const MAX_PORTFOLIO_BARS: usize = 8_192;
const BPS: i64 = 10_000;
const INITIAL_CASH: i64 = 10_000;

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
    /// 0 = primary dataset base asset, 1 = secondary dataset base asset.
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

#[derive(Debug, Clone, Copy)]
struct VerifiedCosts {
    taker_rate: Decimal,
    slippage_rate: Decimal,
}

#[derive(Debug, Clone, Copy)]
struct VerifiedRules {
    lot: [Decimal; 2],
    min_notional: Decimal,
}

#[derive(Debug, Clone, Copy)]
struct QuotePayment {
    notional: Decimal,
    fee: Decimal,
    total: Decimal,
}

#[derive(Debug, Clone, Copy)]
struct Money {
    cash: Decimal,
    base: [Decimal; 2],
    fees: Decimal,
    turnover: Decimal,
}

impl Money {
    fn new() -> Self {
        Self {
            cash: Decimal::from(INITIAL_CASH),
            base: [Decimal::ZERO; 2],
            fees: Decimal::ZERO,
            turnover: Decimal::ZERO,
        }
    }

    fn nav(self, marks: [Decimal; 2]) -> Result<Decimal, String> {
        let first = checked_mul(self.base[0], marks[0])?;
        let second = checked_mul(self.base[1], marks[1])?;
        self.cash
            .checked_add(first)
            .and_then(|v| v.checked_add(second))
            .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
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
        if quantity <= Decimal::ZERO || index > 1 {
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

fn verified_rules(rules: &PortfolioReplayRules) -> Result<VerifiedRules, String> {
    Ok(VerifiedRules {
        lot: [
            decimal_positive(&rules.primary_lot_size)?,
            decimal_positive(&rules.secondary_lot_size)?,
        ],
        min_notional: decimal_positive(&rules.min_notional_quote)?,
    })
}

fn checked_bars(primary: &[Bar], secondary: &[Bar], timeframe_ms: u64) -> Result<(), String> {
    if primary.is_empty()
        || primary.len() != secondary.len()
        || primary.len() > MAX_PORTFOLIO_BARS
        || timeframe_ms == 0
    {
        return Err("PORTFOLIO_GRID_INVALID".into());
    }
    for (index, (a, b)) in primary.iter().zip(secondary).enumerate() {
        if a.time != b.time
            || !a.time.is_multiple_of(timeframe_ms)
            || (index > 0 && primary[index - 1].time.checked_add(timeframe_ms) != Some(a.time))
        {
            return Err("PORTFOLIO_GRID_INVALID".into());
        }
        for bar in [a, b] {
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
                || bar.funding_rate.is_some()
            {
                return Err("PORTFOLIO_BAR_INVALID".into());
            }
        }
    }
    Ok(())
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
    // Structural validation precedes work, including the first market event.
    checked_bars(primary, secondary, timeframe_ms)?;
    let costs = verified_costs(taker_fee_bps, slippage_bps)?;
    let rules = verified_rules(rules)?;
    for decision in decisions {
        match decision {
            PortfolioTargetExposure::SetWeights {
                primary_bps,
                secondary_bps,
            } if u32::from(*primary_bps) + u32::from(*secondary_bps) <= BPS as u32 => {}
            PortfolioTargetExposure::SetWeights { .. } => {
                return Err("PORTFOLIO_EXPOSURE_LIMIT".into());
            }
            PortfolioTargetExposure::Unknown { reason } if !(1..=128).contains(&reason.len()) => {
                return Err("PORTFOLIO_UNKNOWN_REASON_INVALID".into());
            }
            PortfolioTargetExposure::NoTrade | PortfolioTargetExposure::Unknown { .. } => {}
        }
    }
    let (mut money, mut counters) = (Money::new(), Counters::default());
    let mut trades = Vec::new();
    let mut equity = Vec::with_capacity(score_end - score_start);
    let mut previous_weights: Option<(u16, u16)> = None;
    let initial = Decimal::from(INITIAL_CASH);
    let mut peak = initial;
    let mut max_drawdown = Decimal::ZERO;

    for index in score_start..score_end {
        if index.is_multiple_of(1024) && cancel() {
            return Err("CANCELLED".into());
        }
        let opens = [
            decimal_float(primary[index].open)?,
            decimal_float(secondary[index].open)?,
        ];
        match &decisions[index - 1] {
            PortfolioTargetExposure::SetWeights {
                primary_bps,
                secondary_bps,
            } if previous_weights != Some((*primary_bps, *secondary_bps)) => {
                let decision_marks = [
                    decimal_float(primary[index - 1].close)?,
                    decimal_float(secondary[index - 1].close)?,
                ];
                let nav_before = money.nav(decision_marks)?;
                if nav_before <= Decimal::ZERO {
                    return Err("PORTFOLIO_NAV_INVALID".into());
                }
                let weights = [*primary_bps, *secondary_bps];
                let mut desired = [Decimal::ZERO; 2];
                for asset in 0..2 {
                    let target_quote = checked_div(
                        checked_mul(nav_before, Decimal::from(weights[asset]))?,
                        Decimal::from(BPS),
                    )?;
                    desired[asset] = floor_to_lot(
                        checked_div(target_quote, decision_marks[asset])?,
                        rules.lot[asset],
                    )?;
                }
                // Sell before buying. Both intended positions were sized at
                // the same *prior closed-bar* NAV, never independent pools or
                // today's not-yet-known open prices.
                for asset in 0..2 {
                    if money.base[asset] > desired[asset] {
                        let sell =
                            floor_to_lot(money.base[asset] - desired[asset], rules.lot[asset])?;
                        if sell > Decimal::ZERO {
                            let fill_price = checked_mul(
                                opens[asset],
                                Decimal::ONE
                                    .checked_sub(costs.slippage_rate)
                                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?,
                            )?;
                            let notional = checked_mul(sell, fill_price)?;
                            if notional >= rules.min_notional {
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
                // Determine BOTH fee/slippage-inclusive spend requirements
                // before granting any cash. A price gap or fee must not give
                // the instrument labelled "primary" the other's allocation.
                let buy_multiplier = Decimal::ONE
                    .checked_add(costs.slippage_rate)
                    .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
                let mut buy_qty = [Decimal::ZERO; 2];
                let mut buy_price = [Decimal::ZERO; 2];
                let mut required_cash = Decimal::ZERO;
                for asset in 0..2 {
                    if desired[asset] <= money.base[asset] {
                        continue;
                    }
                    let qty = floor_to_lot(desired[asset] - money.base[asset], rules.lot[asset])?;
                    if qty == Decimal::ZERO {
                        continue;
                    }
                    buy_price[asset] = checked_mul(opens[asset], buy_multiplier)?;
                    if checked_mul(qty, buy_price[asset])? < rules.min_notional {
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
                    for asset in 0..2 {
                        if buy_qty[asset] > Decimal::ZERO {
                            let scaled = floor_to_lot(
                                checked_mul(buy_qty[asset], common_scale)?,
                                rules.lot[asset],
                            )?;
                            if scaled < buy_qty[asset] {
                                counters.cash_limited_buys += 1;
                            }
                            buy_qty[asset] = scaled;
                        }
                    }
                }
                let mut scaled_required_cash = Decimal::ZERO;
                for asset in 0..2 {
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
                for asset in 0..2 {
                    let qty = buy_qty[asset];
                    if qty == Decimal::ZERO {
                        continue;
                    }
                    if checked_mul(qty, buy_price[asset])? < rules.min_notional {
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
                previous_weights = Some((*primary_bps, *secondary_bps));
            }
            PortfolioTargetExposure::SetWeights { .. } => {} // No hidden every-bar rebalance.
            PortfolioTargetExposure::NoTrade => counters.no_trade_decisions += 1,
            PortfolioTargetExposure::Unknown { .. } => counters.unknown_decisions += 1,
        }
        if money.cash < Decimal::ZERO || money.base.iter().any(|quantity| *quantity < Decimal::ZERO)
        {
            return Err("PORTFOLIO_INVENTORY_INVALID".into());
        }
        let closes = [
            decimal_float(primary[index].close)?,
            decimal_float(secondary[index].close)?,
        ];
        let nav = money.nav(closes)?;
        if nav <= Decimal::ZERO {
            return Err("PORTFOLIO_NAV_INVALID".into());
        }
        peak = peak.max(nav);
        let drawdown = checked_div(
            peak.checked_sub(nav).ok_or("PORTFOLIO_MONEY_OVERFLOW")?,
            peak,
        )?;
        max_drawdown = max_drawdown.max(drawdown);
        equity.push(PortfolioReplayEquity {
            time_ms: primary[index]
                .time
                .checked_add(timeframe_ms)
                .ok_or("PORTFOLIO_TIMESTAMP_OVERFLOW")?,
            cash_exact: exact(money.cash),
            primary_base_exact: exact(money.base[0]),
            secondary_base_exact: exact(money.base[1]),
            nav_exact: exact(nav),
            drawdown_fraction: drawdown.to_f64().ok_or("PORTFOLIO_DECIMAL_INVALID")?,
        });
    }
    if cancel() {
        return Err("CANCELLED".into());
    }
    let last_nav = money.nav([
        decimal_float(primary[score_end - 1].close)?,
        decimal_float(secondary[score_end - 1].close)?,
    ])?;
    let pnl = last_nav
        .checked_sub(initial)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    let return_fraction = checked_div(pnl, initial)?
        .to_f64()
        .ok_or("PORTFOLIO_DECIMAL_INVALID")?;
    let summary = PortfolioReplaySummary {
        initial_nav_exact: exact(initial),
        final_cash_exact: exact(money.cash),
        final_primary_base_exact: exact(money.base[0]),
        final_secondary_base_exact: exact(money.base[1]),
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
    let mut result = PortfolioReplayResult {
        code_version: PORTFOLIO_REPLAY_VERSION.into(),
        score_start,
        score_end,
        summary,
        equity,
        trades,
        hash: String::new(),
    };
    // Include *both* complete economic inputs, not just output values, so a
    // silent candle/decision edit cannot preserve this replay identity.
    let canonical_rules = [
        exact(rules.lot[0]),
        exact(rules.lot[1]),
        exact(rules.min_notional),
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
