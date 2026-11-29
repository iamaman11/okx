//! Two-asset, cash-backed SPOT counterfactual replay. No venue, margin,
//! borrowed asset, funding, Engine ledger or order authority is reachable.
//! Decisions are made on completed bars and applied at the *next* bar open.
use crate::{economics::SpotPair, strategy_registry::Bar};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub const SPOT_PORTFOLIO_VERSION: &str = "okx.research.spot-portfolio-ledger/v1";
pub const MAX_PORTFOLIO_BARS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetExposure {
    /// Close of the prior bar, equal to the following bar's open timestamp.
    pub decision_ms: u64,
    pub primary_bps: u16,
    pub secondary_bps: u16,
}

impl TargetExposure {
    pub fn valid(&self) -> bool {
        u32::from(self.primary_bps) + u32::from(self.secondary_bps) <= 10_000
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpotPortfolioSpec {
    pub primary_instrument: String,
    pub secondary_instrument: String,
    pub timeframe_ms: u64,
    pub initial_cash_exact: String,
    /// Explicit conservative taker-only counterfactual; no maker/funding.
    pub taker_fee_bps: u16,
    pub slippage_bps: u16,
    pub targets: Vec<TargetExposure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioFill {
    pub execution_ms: u64,
    pub instrument: String,
    pub side: FillSide,
    pub quantity_exact: String,
    pub execution_price_exact: String,
    pub fee_exact: String,
    pub slippage_cost_exact: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioMark {
    pub closed_ms: u64,
    pub cash_exact: String,
    pub primary_base_exact: String,
    pub secondary_base_exact: String,
    pub equity_exact: String,
    /// Reconciliation may contain at most 1e-12 quote units of decimal dust.
    pub reconciliation_dust_exact: String,
    pub reconciled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotPortfolioResult {
    pub schema: String,
    pub quote_currency: String,
    pub initial_cash_exact: String,
    pub ending_equity_exact: String,
    pub net_pnl_exact: String,
    pub price_pnl_exact: String,
    pub fees_exact: String,
    pub slippage_cost_exact: String,
    pub max_reconciliation_dust_exact: String,
    pub max_drawdown_fraction_exact: String,
    pub cash_conservation_verified: bool,
    pub bounded_cash_fills: bool,
    pub trading_authority: bool,
    pub historical_publication_verified: bool,
    pub fills: Vec<PortfolioFill>,
    pub equity: Vec<PortfolioMark>,
}

fn parse_price(value: f64) -> Result<Decimal, String> {
    if !value.is_finite() || value <= 0.0 {
        return Err("PORTFOLIO_NONPOSITIVE_OR_NONFINITE_PRICE".into());
    }
    Decimal::from_str(&value.to_string()).map_err(|_| "PORTFOLIO_PRICE_OVERFLOW".into())
}

fn add(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_add(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}
fn sub(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_sub(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}
fn mul(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_mul(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}
fn div(a: Decimal, b: Decimal) -> Result<Decimal, String> {
    a.checked_div(b)
        .ok_or_else(|| "PORTFOLIO_MONEY_OVERFLOW".into())
}
fn exact(value: Decimal) -> String {
    value.normalize().to_string()
}
fn base_quantity(value: Decimal) -> Decimal {
    // No theoretical fractional satoshis: conservative 12-place truncation
    // also bounds division-rounding overspend on cash-limited buys.
    value.round_dp_with_strategy(12, RoundingStrategy::ToZero)
}
fn absolute(value: Decimal) -> Result<Decimal, String> {
    if value < Decimal::ZERO {
        sub(Decimal::ZERO, value)
    } else {
        Ok(value)
    }
}
fn nav(cash: Decimal, qty: &[Decimal; 2], prices: &[Decimal; 2]) -> Result<Decimal, String> {
    add(add(cash, mul(qty[0], prices[0])?)?, mul(qty[1], prices[1])?)
}

/// Deterministic decimal oracle for a finite pair of fully aligned immutable
/// candle sources. The caller owns independent SHA/source checks and resource
/// leases; this pure function refuses sparse/overlapping rows and future bars.
pub fn replay(
    primary: &[Bar],
    secondary: &[Bar],
    spec: &SpotPortfolioSpec,
    cancelled: impl Fn() -> bool,
) -> Result<SpotPortfolioResult, String> {
    let left = SpotPair::from_instrument(&spec.primary_instrument)?;
    let right = SpotPair::from_instrument(&spec.secondary_instrument)?;
    if left == right || left.base_asset == right.base_asset {
        return Err("PORTFOLIO_DUPLICATE_BASE_ASSET".into());
    }
    if left.quote_currency != right.quote_currency {
        return Err("PORTFOLIO_FX_REQUIRED".into());
    }
    if !(60_000..=86_400_000).contains(&spec.timeframe_ms)
        || primary.len() < 2
        || primary.len() != secondary.len()
        || primary.len() > MAX_PORTFOLIO_BARS
    {
        return Err("PORTFOLIO_RANGE_OR_BUDGET_INVALID".into());
    }
    let initial = Decimal::from_str(&spec.initial_cash_exact)
        .map_err(|_| "PORTFOLIO_INITIAL_CASH_INVALID")?;
    if initial <= Decimal::ZERO
        || initial.scale() > 12
        || initial > Decimal::from(1_000_000_000_u64)
    {
        return Err("PORTFOLIO_INITIAL_CASH_INVALID".into());
    }
    if spec.taker_fee_bps > 1000
        || spec.slippage_bps > 1000
        || spec.targets.is_empty()
        || spec.targets.len() > 32
        || spec.targets.iter().any(|t| !t.valid())
        || spec
            .targets
            .windows(2)
            .any(|pair| pair[0].decision_ms >= pair[1].decision_ms)
    {
        return Err("PORTFOLIO_TARGET_OR_COST_INVALID".into());
    }
    let fee_rate = div(Decimal::from(spec.taker_fee_bps), Decimal::from(10_000))?;
    let slip_rate = div(Decimal::from(spec.slippage_bps), Decimal::from(10_000))?;
    let mut cash = initial;
    let mut quantity = [Decimal::ZERO; 2];
    let mut price_pnl = Decimal::ZERO;
    let mut fees = Decimal::ZERO;
    let mut slippage = Decimal::ZERO;
    let mut maximum_dust = Decimal::ZERO;
    let tolerance = Decimal::from_str("0.000000000001").map_err(|_| "PORTFOLIO_MONEY_OVERFLOW")?;
    let mut peak = initial;
    let mut max_drawdown = Decimal::ZERO;
    let mut bounded_cash_fills = false;
    let mut fills = Vec::new();
    let mut equity = Vec::with_capacity(primary.len());
    let mut previous_close: Option<[Decimal; 2]> = None;
    let mut target_index = 0;
    for (index, (a, b)) in primary.iter().zip(secondary).enumerate() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        if a.time != b.time
            || a.time % spec.timeframe_ms != 0
            || (index > 0
                && a.time
                    != primary[index - 1]
                        .time
                        .checked_add(spec.timeframe_ms)
                        .ok_or("PORTFOLIO_TIME_OVERFLOW")?)
        {
            return Err("PORTFOLIO_SOURCES_NOT_EXACTLY_ALIGNED".into());
        }
        let open = [parse_price(a.open)?, parse_price(b.open)?];
        let close = [parse_price(a.close)?, parse_price(b.close)?];
        if let Some(previous) = previous_close {
            for leg in 0..2 {
                price_pnl = add(
                    price_pnl,
                    mul(quantity[leg], sub(open[leg], previous[leg])?)?,
                )?;
            }
        }
        if target_index < spec.targets.len() && spec.targets[target_index].decision_ms == a.time {
            if index == 0 {
                return Err("PORTFOLIO_DECISION_NOT_PREVIOUS_CLOSE".into());
            }
            let target = &spec.targets[target_index];
            let pretrade_nav = nav(cash, &quantity, &open)?;
            let weights = [target.primary_bps, target.secondary_bps];
            let mut desired = [Decimal::ZERO; 2];
            for leg in 0..2 {
                desired[leg] = base_quantity(div(
                    mul(
                        pretrade_nav,
                        div(Decimal::from(weights[leg]), Decimal::from(10_000))?,
                    )?,
                    open[leg],
                )?);
            }
            // Sell before buying: all proceeds remain in the same cash unit.
            for leg in 0..2 {
                if quantity[leg] <= desired[leg] {
                    continue;
                }
                let delta = sub(quantity[leg], desired[leg])?;
                let execution_price = mul(open[leg], sub(Decimal::ONE, slip_rate)?)?;
                let proceeds = mul(delta, execution_price)?;
                let fee = mul(proceeds, fee_rate)?;
                cash = add(cash, sub(proceeds, fee)?)?;
                quantity[leg] = sub(quantity[leg], delta)?;
                fees = add(fees, fee)?;
                let loss = mul(delta, sub(open[leg], execution_price)?)?;
                slippage = add(slippage, loss)?;
                fills.push(PortfolioFill {
                    execution_ms: a.time,
                    instrument: [left.instrument.as_str(), right.instrument.as_str()][leg].into(),
                    side: FillSide::Sell,
                    quantity_exact: exact(delta),
                    execution_price_exact: exact(execution_price),
                    fee_exact: exact(fee),
                    slippage_cost_exact: exact(loss),
                });
            }
            let mut buys = [Decimal::ZERO; 2];
            let mut required = Decimal::ZERO;
            for leg in 0..2 {
                if desired[leg] > quantity[leg] {
                    buys[leg] = sub(desired[leg], quantity[leg])?;
                    let effective = mul(
                        mul(open[leg], add(Decimal::ONE, slip_rate)?)?,
                        add(Decimal::ONE, fee_rate)?,
                    )?;
                    required = add(required, mul(buys[leg], effective)?)?;
                }
            }
            if required > cash {
                let factor = div(cash, required)?;
                for buy in &mut buys {
                    *buy = base_quantity(mul(*buy, factor)?);
                }
                bounded_cash_fills = true;
            }
            for leg in 0..2 {
                if buys[leg] == Decimal::ZERO {
                    continue;
                }
                let execution_price = mul(open[leg], add(Decimal::ONE, slip_rate)?)?;
                let unit_cost = mul(execution_price, add(Decimal::ONE, fee_rate)?)?;
                let max_affordable = base_quantity(div(cash, unit_cost)?);
                let delta = buys[leg].min(max_affordable);
                if delta <= Decimal::ZERO {
                    continue;
                }
                if delta < buys[leg] {
                    bounded_cash_fills = true;
                }
                let notional = mul(delta, execution_price)?;
                let fee = mul(notional, fee_rate)?;
                cash = sub(cash, add(notional, fee)?)?;
                if cash < Decimal::ZERO {
                    return Err("PORTFOLIO_NEGATIVE_CASH".into());
                }
                quantity[leg] = add(quantity[leg], delta)?;
                fees = add(fees, fee)?;
                let loss = mul(delta, sub(execution_price, open[leg])?)?;
                slippage = add(slippage, loss)?;
                fills.push(PortfolioFill {
                    execution_ms: a.time,
                    instrument: [left.instrument.as_str(), right.instrument.as_str()][leg].into(),
                    side: FillSide::Buy,
                    quantity_exact: exact(delta),
                    execution_price_exact: exact(execution_price),
                    fee_exact: exact(fee),
                    slippage_cost_exact: exact(loss),
                });
            }
            target_index += 1;
        } else if target_index < spec.targets.len()
            && spec.targets[target_index].decision_ms < a.time
        {
            return Err("PORTFOLIO_DECISION_NOT_PREVIOUS_CLOSE".into());
        }
        for leg in 0..2 {
            price_pnl = add(price_pnl, mul(quantity[leg], sub(close[leg], open[leg])?)?)?;
        }
        let balance = nav(cash, &quantity, &close)?;
        let accounted = sub(sub(add(initial, price_pnl)?, fees)?, slippage)?;
        let dust = absolute(sub(balance, accounted)?)?;
        maximum_dust = maximum_dust.max(dust);
        let reconciled = dust <= tolerance;
        if !reconciled {
            return Err("PORTFOLIO_LEDGER_NOT_RECONCILED".into());
        }
        if balance > peak {
            peak = balance;
        }
        if balance < peak {
            max_drawdown = max_drawdown.max(div(sub(peak, balance)?, peak)?);
        }
        equity.push(PortfolioMark {
            closed_ms: a
                .time
                .checked_add(spec.timeframe_ms)
                .ok_or("PORTFOLIO_TIME_OVERFLOW")?,
            cash_exact: exact(cash),
            primary_base_exact: exact(quantity[0]),
            secondary_base_exact: exact(quantity[1]),
            equity_exact: exact(balance),
            reconciliation_dust_exact: exact(dust),
            reconciled,
        });
        previous_close = Some(close);
    }
    if target_index != spec.targets.len() {
        return Err("PORTFOLIO_DECISION_OUTSIDE_DATASET".into());
    }
    let ending = nav(
        cash,
        &quantity,
        &previous_close.ok_or("PORTFOLIO_EMPTY_SOURCE")?,
    )?;
    Ok(SpotPortfolioResult {
        schema: SPOT_PORTFOLIO_VERSION.into(),
        quote_currency: left.quote_currency,
        initial_cash_exact: exact(initial),
        ending_equity_exact: exact(ending),
        net_pnl_exact: exact(sub(ending, initial)?),
        price_pnl_exact: exact(price_pnl),
        fees_exact: exact(fees),
        slippage_cost_exact: exact(slippage),
        max_reconciliation_dust_exact: exact(maximum_dust),
        max_drawdown_fraction_exact: exact(max_drawdown),
        cash_conservation_verified: true,
        bounded_cash_fills,
        trading_authority: false,
        historical_publication_verified: false,
        fills,
        equity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bars(prices: &[(u64, f64)]) -> Vec<Bar> {
        prices
            .iter()
            .map(|&(time, price)| Bar {
                time,
                open: price,
                high: price,
                low: price,
                close: price,
                volume: 1.0,
                funding_rate: None,
            })
            .collect()
    }
    fn spec() -> SpotPortfolioSpec {
        SpotPortfolioSpec {
            primary_instrument: "BTC-USDT".into(),
            secondary_instrument: "ETH-USDT".into(),
            timeframe_ms: 3_600_000,
            initial_cash_exact: "1000".into(),
            taker_fee_bps: 0,
            slippage_bps: 0,
            targets: vec![TargetExposure {
                decision_ms: 3_600_000,
                primary_bps: 5000,
                secondary_bps: 5000,
            }],
        }
    }
    #[test]
    fn two_assets_share_one_cash_ledger_and_next_open() {
        let first = bars(&[(0, 100.0), (3_600_000, 100.0), (7_200_000, 110.0)]);
        let second = bars(&[(0, 200.0), (3_600_000, 200.0), (7_200_000, 200.0)]);
        let output = replay(&first, &second, &spec(), || false).unwrap();
        assert_eq!(output.equity[0].equity_exact, "1000");
        assert_eq!(output.fills.len(), 2);
        assert!(
            output
                .fills
                .iter()
                .all(|fill| fill.execution_ms == 3_600_000)
        );
        assert_eq!(output.net_pnl_exact, "50");
        assert_eq!(output.price_pnl_exact, "50");
        assert!(output.equity.iter().all(|row| row.reconciled));
    }
    #[test]
    fn explicit_costs_reduce_joint_nav_without_negative_cash() {
        let first = bars(&[(0, 100.0), (3_600_000, 100.0), (7_200_000, 110.0)]);
        let second = bars(&[(0, 200.0), (3_600_000, 200.0), (7_200_000, 200.0)]);
        let mut costly = spec();
        costly.taker_fee_bps = 50;
        costly.slippage_bps = 50;
        let output = replay(&first, &second, &costly, || false).unwrap();
        assert!(Decimal::from_str(&output.ending_equity_exact).unwrap() < Decimal::from(1050));
        assert!(output.bounded_cash_fills);
        assert!(output.equity.iter().all(|mark| mark.reconciled));
        assert!(output.trading_authority == false);
    }
    #[test]
    fn invalid_weights_time_or_currency_are_rejected_before_effects() {
        let first = bars(&[(0, 100.0), (3_600_000, 100.0)]);
        let second = bars(&[(0, 200.0), (3_600_000, 200.0)]);
        let mut invalid = spec();
        invalid.targets[0].secondary_bps = 5001;
        assert!(replay(&first, &second, &invalid, || false).is_err());
        invalid = spec();
        invalid.secondary_instrument = "ETH-EUR".into();
        assert_eq!(
            replay(&first, &second, &invalid, || false),
            Err("PORTFOLIO_FX_REQUIRED".into())
        );
        invalid = spec();
        invalid.targets[0].decision_ms = 0;
        assert_eq!(
            replay(&first, &second, &invalid, || false),
            Err("PORTFOLIO_DECISION_NOT_PREVIOUS_CLOSE".into())
        );
        invalid = spec();
        assert_eq!(
            replay(
                &first,
                &bars(&[(0, 200.0), (7_200_000, 200.0)]),
                &invalid,
                || false
            ),
            Err("PORTFOLIO_SOURCES_NOT_EXACTLY_ALIGNED".into())
        );
    }
    #[test]
    fn future_price_change_cannot_modify_previous_fills_or_marks() {
        let first = bars(&[(0, 100.0), (3_600_000, 100.0), (7_200_000, 110.0)]);
        let second = bars(&[(0, 200.0), (3_600_000, 200.0), (7_200_000, 200.0)]);
        let a = replay(&first, &second, &spec(), || false).unwrap();
        let changed = bars(&[(0, 100.0), (3_600_000, 100.0), (7_200_000, 1_000.0)]);
        let b = replay(&changed, &second, &spec(), || false).unwrap();
        assert_eq!(a.fills, b.fills);
        assert_eq!(a.equity[..2], b.equity[..2]);
        assert_ne!(a.ending_equity_exact, b.ending_equity_exact);
    }
    #[test]
    fn cancellation_is_terminal_and_no_paper_fill_is_created() {
        let first = bars(&[(0, 100.0), (3_600_000, 100.0)]);
        let second = bars(&[(0, 200.0), (3_600_000, 200.0)]);
        assert_eq!(
            replay(&first, &second, &spec(), || true),
            Err("CANCELLED".into())
        );
    }
}
