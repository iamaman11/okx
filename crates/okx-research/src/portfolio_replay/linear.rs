//! Counterfactual Linear portfolio on one quote cash pool. Variation PnL
//! is settled at each modeled open/close; this is not exchange settlement,
//! cross-margin tiers, or liquidation simulation. Funding uses candle close.
use super::*;
use crate::economics::futures::SettlementObservation;

pub const DATED_REPLAY_VERSION: &str = "okx.research.dated-linear-portfolio/v1";

pub const LINEAR_REPLAY_VERSION: &str = "okx.research.linear-portfolio/v1";
pub const MIXED_REPLAY_VERSION: &str = "okx.research.mixed-portfolio/v1";

#[derive(Debug, Clone)]
pub struct LinearLeg<'a> {
    pub contract: &'a LinearContract,
    pub bars: &'a [Bar],
    /// Verified original event presence, not the zero-filled bar projection.
    pub observed_funding: &'a [Option<f64>],
    pub contract_lot: Decimal,
    pub margin: LinearMarginAssumption,
}

/// Delivery evidence for a grid that reaches expiry. The fee assumption is
/// explicit and distinct from an ordinary market fill.
#[derive(Debug, Clone)]
pub struct DatedDelivery<'a> {
    pub observation: &'a SettlementObservation,
    pub settlement_fee_bps: u16,
}

#[derive(Debug, Clone)]
pub struct DatedLeg<'a> {
    pub contract: &'a DatedLinearContract,
    pub bars: &'a [Bar],
    pub margin: LinearMarginAssumption,
    pub delivery: Option<DatedDelivery<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpiryReceipt {
    pub instrument: String,
    pub expiry_ms: u64,
    pub signed_contracts: Decimal,
    pub settlement_quote_per_base: Decimal,
    pub gross_variation: Decimal,
    pub fee: Decimal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DatedReplay {
    pub portfolio: MixedReplay,
    pub expiries: Vec<ExpiryReceipt>,
}

#[derive(Debug, Clone)]
enum ReplayLeg<'a> {
    Swap(LinearLeg<'a>),
    Dated(DatedLeg<'a>),
}

impl<'a> ReplayLeg<'a> {
    fn bars(&self) -> &'a [Bar] {
        match self {
            Self::Swap(leg) => leg.bars,
            Self::Dated(leg) => leg.bars,
        }
    }

    fn price_at(
        &self,
        time_ms: u64,
        timeframe_ms: u64,
        open: bool,
    ) -> Result<Option<Decimal>, String> {
        let bars = self.bars();
        let start = bars.first().ok_or("PORTFOLIO_GRID_INVALID")?.time;
        let Some(offset) = time_ms.checked_sub(start) else {
            return Ok(None);
        };
        let index = usize::try_from(offset / timeframe_ms).map_err(|_| "PORTFOLIO_GRID_INVALID")?;
        let Some(bar) = bars.get(index) else {
            return Ok(None);
        };
        if bar.time != time_ms {
            return Err("PORTFOLIO_GRID_INVALID".into());
        }
        decimal_float(if open { bar.open } else { bar.close }).map(Some)
    }

    fn contract(&self) -> &'a LinearContract {
        match self {
            Self::Swap(leg) => leg.contract,
            Self::Dated(leg) => leg.contract.linear_economics(),
        }
    }

    fn lot(&self) -> Decimal {
        match self {
            Self::Swap(leg) => leg.contract_lot,
            Self::Dated(leg) => leg.contract.contract_lot(),
        }
    }

    fn marked(&self, signed_contracts: Decimal, price: Decimal) -> MarkedPortfolioPosition<'a> {
        match self {
            Self::Swap(leg) => MarkedPortfolioPosition::Linear {
                contract: leg.contract,
                signed_contracts,
                reference_quote_per_base: price,
                mark_quote_per_base: price,
                margin: leg.margin,
            },
            Self::Dated(leg) => MarkedPortfolioPosition::DatedLinear {
                contract: leg.contract,
                signed_contracts,
                reference_quote_per_base: price,
                mark_quote_per_base: price,
                margin: leg.margin,
            },
        }
    }

    fn funding(&self, index: usize) -> Option<f64> {
        match self {
            Self::Swap(leg) => leg.observed_funding[index],
            Self::Dated(_) => None,
        }
    }

    fn validate_source(
        &self,
        timeframe_ms: u64,
        count: usize,
        grid_start: u64,
        grid_end: u64,
    ) -> Result<(), String> {
        match self {
            Self::Swap(leg) => {
                if leg.contract_lot <= Decimal::ZERO
                    || leg.observed_funding.len() != count
                    || leg.bars.len() != count
                    || leg.bars.first().map(|bar| bar.time) != Some(grid_start)
                {
                    return Err("LINEAR_SOURCE_INVALID".into());
                }
                let mut events = Vec::new();
                for (bar, observed) in leg.bars.iter().zip(leg.observed_funding) {
                    if bar.funding_rate != Some(observed.unwrap_or(0.0)) {
                        return Err("LINEAR_FUNDING_PROJECTION_MISMATCH".into());
                    }
                    if let Some(rate) = observed {
                        events.push((
                            bar.time
                                .checked_add(timeframe_ms)
                                .ok_or("LINEAR_GRID_OVERFLOW")?,
                            *rate,
                        ));
                    }
                }
                let opens = leg.bars.iter().map(|bar| bar.time).collect::<Vec<_>>();
                let allocation =
                    crate::economics::allocate_funding_at_bar_close(&opens, timeframe_ms, &events)?;
                if allocation.observed_bar_rates != leg.observed_funding {
                    return Err("LINEAR_FUNDING_PROJECTION_MISMATCH".into());
                }
            }
            Self::Dated(leg) => {
                let start = leg.bars.first().ok_or("FUTURES_GRID_INVALID")?.time;
                let end = leg
                    .bars
                    .last()
                    .ok_or("FUTURES_GRID_INVALID")?
                    .time
                    .checked_add(timeframe_ms)
                    .ok_or("FUTURES_GRID_INVALID")?;
                leg.contract.validate_execution_time(start)?;
                let listed = leg.contract.listed_ms().max(grid_start);
                let first_full_open = listed
                    .checked_add((timeframe_ms - listed % timeframe_ms) % timeframe_ms)
                    .ok_or("FUTURES_GRID_INVALID")?;
                let expected_end = grid_end.min(leg.contract.expiry_ms());
                if start != first_full_open
                    || end != expected_end
                    || leg.bars.iter().any(|bar| bar.funding_rate.is_some())
                {
                    return Err("FUTURES_GRID_OR_FUNDING_INVALID".into());
                }
                match (&leg.delivery, end == leg.contract.expiry_ms()) {
                    (Some(delivery), true) => {
                        if delivery.settlement_fee_bps > BPS as u16 {
                            return Err("FUTURES_SETTLEMENT_FEE_INVALID".into());
                        }
                        let zero =
                            QuoteAmount::exact(leg.contract.quote_currency(), Decimal::ZERO)?;
                        leg.contract.settle(
                            Decimal::ZERO,
                            delivery.observation.quote_per_base,
                            delivery.observation,
                            &zero,
                            end,
                        )?;
                    }
                    (None, false) => {}
                    (None, true) => return Err("FUTURES_SETTLEMENT_REQUIRED".into()),
                    (Some(_), false) => return Err("FUTURES_SETTLEMENT_OUTSIDE_GRID".into()),
                }
            }
        }
        Ok(())
    }

    fn expiry(
        &self,
        quantity: Decimal,
        from: Decimal,
        closed_ms: u64,
    ) -> Result<Option<ExpiryReceipt>, String> {
        let Self::Dated(leg) = self else {
            return Ok(None);
        };
        if closed_ms != leg.contract.expiry_ms() {
            return Ok(None);
        }
        let delivery = leg.delivery.as_ref().ok_or("FUTURES_SETTLEMENT_REQUIRED")?;
        let price = delivery.observation.quote_per_base;
        let base = checked_mul(quantity.abs(), leg.contract.base_per_contract())?;
        let rate = checked_div(
            Decimal::from(delivery.settlement_fee_bps),
            Decimal::from(BPS),
        )?;
        let fee = quote_payment(base, price, rate)?.fee;
        let pnl = leg.contract.settle(
            quantity,
            from,
            delivery.observation,
            &QuoteAmount::exact(leg.contract.quote_currency(), fee)?,
            closed_ms,
        )?;
        Ok(Some(ExpiryReceipt {
            instrument: leg.contract.instrument().to_owned(),
            expiry_ms: closed_ms,
            signed_contracts: quantity,
            settlement_quote_per_base: price,
            gross_variation: pnl.gross_quote.value,
            fee,
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "contracts",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum LinearTarget {
    Contracts(Vec<Decimal>),
    Hold,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValuationPoint {
    Open,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearReplayRow {
    pub time_ms: u64,
    pub valuation_point: ValuationPoint,
    pub signed_contracts: Vec<Decimal>,
    pub equity: Decimal,
    pub gross_exposure: Decimal,
    pub net_exposure: Decimal,
    pub fees: Decimal,
    pub funding_paid: Decimal,
    pub observed_events: usize,
    pub slippage_cost: Decimal,
    pub initial_requirement: Decimal,
    pub maintenance_requirement: Decimal,
    pub maintenance_headroom: Decimal,
    pub target_rejected: bool,
    pub collateral_state: PortfolioCollateralState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearReplay {
    pub rows: Vec<LinearReplayRow>,
    pub initial_cash: Decimal,
    pub final_equity: Decimal,
    pub gross_pnl: Decimal,
    pub slippage_cost: Decimal,
    pub fees: Decimal,
    pub funding_paid: Decimal,
    pub stopped_at_open: Option<u64>,
    pub stopped_at_close: Option<u64>,
}

/// Cash-backed spot leg on the same closed-bar grid.
#[derive(Debug, Clone)]
pub struct SpotLeg<'a> {
    pub pair: &'a SpotPair,
    pub bars: &'a [Bar],
    pub base_lot: Decimal,
    pub min_notional: Decimal,
}

/// Explicit target quantities known at the previous close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MixedTarget {
    Positions {
        spot_base: Vec<Decimal>,
        signed_contracts: Vec<Decimal>,
    },
    Hold,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixedReplayRow {
    pub valuation: LinearReplayRow,
    pub cash: Decimal,
    pub spot_base: Vec<Decimal>,
    pub spot_value: Decimal,
    pub spot_trades: Vec<PortfolioReplayTrade>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixedReplay {
    pub rows: Vec<MixedReplayRow>,
    pub initial_cash: Decimal,
    pub final_equity: Decimal,
    pub gross_pnl: Decimal,
    pub slippage_cost: Decimal,
    pub fees: Decimal,
    pub funding_paid: Decimal,
    pub stopped_at_open: Option<u64>,
    pub stopped_at_close: Option<u64>,
}

struct SpotValuation<'a, 'b> {
    legs: &'a [SpotLeg<'b>],
    quantities: &'a [Decimal],
    marks: &'a [Decimal],
}

fn mark(
    currency: &str,
    cash: Decimal,
    legs: &[ReplayLeg<'_>],
    quantities: &[Decimal],
    marks: &[Option<Decimal>],
    spot: SpotValuation<'_, '_>,
) -> Result<PortfolioMark, String> {
    let mut positions = Vec::with_capacity(legs.len() + spot.legs.len());
    for ((leg, &quantity), &price) in legs.iter().zip(quantities).zip(marks) {
        match price {
            Some(price) => positions.push(leg.marked(quantity, price)),
            None if quantity.is_zero() => {}
            None => return Err("FUTURES_INACTIVE_POSITION".into()),
        }
    }
    positions.extend(spot.legs.iter().zip(spot.quantities).zip(spot.marks).map(
        |((leg, &base_quantity), &mark_quote_per_base)| MarkedPortfolioPosition::Spot {
            pair: leg.pair,
            base_quantity,
            mark_quote_per_base,
        },
    ));
    mark_active_portfolio(&QuoteAmount::exact(currency, cash)?, &positions)
}

fn spot_variation(
    quantities: &[Decimal],
    from: &[Decimal],
    to: &[Decimal],
) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for ((&quantity, &before), &after) in quantities.iter().zip(from).zip(to) {
        add_money(
            &mut total,
            checked_mul(quantity, sub_money(after, before)?)?,
        )?;
    }
    Ok(total)
}

struct SpotCandidate {
    money: Money,
    slippage: Decimal,
    trades: Vec<PortfolioReplayTrade>,
}

/// Reuse the cash-backed ledger for candidate fills. No partial acceptance
/// or pro-rata adjustment of explicit joint targets.
fn spot_candidate(
    cash: Decimal,
    spot: &[SpotLeg<'_>],
    current: &[Decimal],
    target: &[Decimal],
    opens: &[Decimal],
    costs: VerifiedCosts,
    time_ms: u64,
) -> Result<Option<SpotCandidate>, String> {
    let mut money = Money::new(cash, spot.len());
    money.base.clone_from_slice(current);
    let mut trades = Vec::new();
    let mut slippage = Decimal::ZERO;
    for side in [PortfolioTradeSide::Sell, PortfolioTradeSide::Buy] {
        for (index, leg) in spot.iter().enumerate() {
            let delta = sub_money(target[index], current[index])?;
            let quantity = match side {
                PortfolioTradeSide::Sell if delta < Decimal::ZERO => delta.abs(),
                PortfolioTradeSide::Buy if delta > Decimal::ZERO => delta,
                _ => continue,
            };
            let multiplier = match side {
                PortfolioTradeSide::Buy => Decimal::ONE.checked_add(costs.slippage_rate),
                PortfolioTradeSide::Sell => Decimal::ONE.checked_sub(costs.slippage_rate),
            }
            .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
            let price = checked_mul(opens[index], multiplier)?;
            let payment = quote_payment(quantity, price, costs.taker_rate)?;
            if payment.notional < leg.min_notional
                || (side == PortfolioTradeSide::Buy && payment.total > money.cash)
            {
                return Ok(None);
            }
            money.fill(
                index,
                side,
                quantity,
                opens[index],
                costs,
                time_ms,
                &mut trades,
            )?;
            add_money(
                &mut slippage,
                checked_mul(quantity, sub_money(price, opens[index])?.abs())?,
            )?;
        }
    }
    Ok(Some(SpotCandidate {
        money,
        slippage,
        trades,
    }))
}

fn variation(
    legs: &[ReplayLeg<'_>],
    quantities: &[Decimal],
    from: &[Option<Decimal>],
    to: &[Option<Decimal>],
    zero: &QuoteAmount,
) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for (index, leg) in legs.iter().enumerate() {
        if quantities[index].is_zero() {
            continue;
        }
        let from = from[index].ok_or("FUTURES_INACTIVE_POSITION")?;
        let to = to[index].ok_or("FUTURES_INACTIVE_POSITION")?;
        let pnl = leg
            .contract()
            .pnl_signed(quantities[index], from, to, zero, zero)?;
        add_money(&mut total, pnl.gross_quote.value)?;
    }
    Ok(total)
}

/// All quantities are signed contract counts. Decisions are immutable at the
/// preceding close. The next open applies an all-or-nothing target change
/// only if the resulting portfolio meets declared initial requirements.
/// A maintenance deficit stops the scenario with observed equity, never a
/// fabricated exit. All scored partitions begin with fresh cash and no risk.
#[allow(clippy::too_many_arguments)]
pub fn replay_linear(
    capital: &QuoteAmount,
    legs: &[LinearLeg<'_>],
    targets: &[LinearTarget],
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<LinearReplay, String> {
    if !(1..=MAX_PORTFOLIO_ASSETS).contains(&legs.len()) || capital.value <= Decimal::ZERO {
        return Err("LINEAR_ROSTER_OR_CAPITAL_INVALID".into());
    }
    if targets.len() > MAX_PORTFOLIO_BARS {
        return Err("PORTFOLIO_SCORE_RANGE_INVALID".into());
    }
    if targets.iter().any(
        |target| matches!(target, LinearTarget::Contracts(counts) if counts.len() != legs.len()),
    ) {
        return Err("LINEAR_TARGET_LOT_OR_ROSTER_INVALID".into());
    }
    let joint_targets = targets
        .iter()
        .map(|target| match target {
            LinearTarget::Contracts(counts) => MixedTarget::Positions {
                spot_base: Vec::new(),
                signed_contracts: counts.clone(),
            },
            LinearTarget::Hold => MixedTarget::Hold,
            LinearTarget::Unknown => MixedTarget::Unknown,
        })
        .collect::<Vec<_>>();
    let legs = legs
        .iter()
        .cloned()
        .map(ReplayLeg::Swap)
        .collect::<Vec<_>>();
    let result = replay_joint(
        capital,
        &[],
        &legs,
        &joint_targets,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        score_start,
        score_end,
        cancel,
    )?
    .portfolio;
    Ok(LinearReplay {
        rows: result.rows.into_iter().map(|row| row.valuation).collect(),
        initial_cash: result.initial_cash,
        final_equity: result.final_equity,
        gross_pnl: result.gross_pnl,
        slippage_cost: result.slippage_cost,
        fees: result.fees,
        funding_paid: result.funding_paid,
        stopped_at_open: result.stopped_at_open,
        stopped_at_close: result.stopped_at_close,
    })
}

/// One quote cash pool and one valuation clock. Spot holdings do not
/// qualify as margin collateral. No FX, borrow or invented liquidation.
#[allow(clippy::too_many_arguments)]
pub fn replay_mixed(
    capital: &QuoteAmount,
    spot: &[SpotLeg<'_>],
    legs: &[LinearLeg<'_>],
    targets: &[MixedTarget],
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<MixedReplay, String> {
    if spot.is_empty() || legs.is_empty() {
        return Err("MIXED_PRODUCT_ROSTER_REQUIRED".into());
    }
    let legs = legs
        .iter()
        .cloned()
        .map(ReplayLeg::Swap)
        .collect::<Vec<_>>();
    replay_joint(
        capital,
        spot,
        &legs,
        targets,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        score_start,
        score_end,
        cancel,
    )
    .map(|result| result.portfolio)
}

/// Shared-clock dated scenario. Each dated source covers its actual
/// active interval; the common cash ledger continues across expiries/listings.
/// No synthetic candles, premature delivery credit or inactive positions.
#[allow(clippy::too_many_arguments)]
pub fn replay_dated(
    capital: &QuoteAmount,
    spot: &[SpotLeg<'_>],
    swaps: &[LinearLeg<'_>],
    dated: &[DatedLeg<'_>],
    targets: &[MixedTarget],
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<DatedReplay, String> {
    if dated.is_empty()
        || spot
            .len()
            .saturating_add(swaps.len())
            .saturating_add(dated.len())
            > MAX_PORTFOLIO_ASSETS
    {
        return Err("FUTURES_ROSTER_INVALID".into());
    }
    let legs = swaps
        .iter()
        .cloned()
        .map(ReplayLeg::Swap)
        .chain(dated.iter().cloned().map(ReplayLeg::Dated))
        .collect::<Vec<_>>();
    replay_joint(
        capital,
        spot,
        &legs,
        targets,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        score_start,
        score_end,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn replay_joint(
    capital: &QuoteAmount,
    spot: &[SpotLeg<'_>],
    legs: &[ReplayLeg<'_>],
    targets: &[MixedTarget],
    taker_fee_bps: f64,
    slippage_bps: f64,
    timeframe_ms: u64,
    score_start: usize,
    score_end: usize,
    cancel: &impl Fn() -> bool,
) -> Result<DatedReplay, String> {
    if legs.is_empty()
        || legs.len().saturating_add(spot.len()) > MAX_PORTFOLIO_ASSETS
        || capital.value <= Decimal::ZERO
    {
        return Err("LINEAR_ROSTER_OR_CAPITAL_INVALID".into());
    }
    let sources = legs.iter().map(ReplayLeg::bars).collect::<Vec<_>>();
    let spot_sources = spot.iter().map(|leg| leg.bars).collect::<Vec<_>>();
    let all_sources = sources
        .iter()
        .chain(&spot_sources)
        .copied()
        .collect::<Vec<_>>();
    for source in &all_sources {
        checked_market_grid(&[*source], timeframe_ms, true)?;
    }
    let grid_start = all_sources
        .iter()
        .filter_map(|source| source.first().map(|bar| bar.time))
        .min()
        .ok_or("PORTFOLIO_GRID_INVALID")?;
    let grid_end = all_sources
        .iter()
        .filter_map(|source| source.last().map(|bar| bar.time))
        .max()
        .and_then(|last| last.checked_add(timeframe_ms))
        .ok_or("PORTFOLIO_GRID_INVALID")?;
    let count = usize::try_from((grid_end - grid_start) / timeframe_ms)
        .map_err(|_| "PORTFOLIO_GRID_INVALID")?;
    if count > MAX_PORTFOLIO_BARS {
        return Err("PORTFOLIO_GRID_INVALID".into());
    }
    let mut instruments = std::collections::BTreeSet::new();
    for leg in legs {
        let contract = leg.contract();
        if contract.quote_currency != capital.currency {
            return Err("CURRENCY_MISMATCH_FX_REQUIRED".into());
        }
        if !instruments.insert(contract.instrument.as_str()) {
            return Err("PORTFOLIO_DUPLICATE_INSTRUMENT".into());
        }
        match leg {
            ReplayLeg::Swap(leg) => leg.margin.validate()?,
            ReplayLeg::Dated(leg) => leg.margin.validate()?,
        }
    }
    let time_at = |index: usize| grid_start + index as u64 * timeframe_ms;
    let derivative_marks = |index, open| -> Result<Vec<Option<Decimal>>, String> {
        legs.iter()
            .map(|leg| leg.price_at(time_at(index), timeframe_ms, open))
            .collect()
    };
    for leg in spot {
        if !instruments.insert(leg.pair.instrument.as_str()) {
            return Err("PORTFOLIO_DUPLICATE_INSTRUMENT".into());
        }
        if leg.pair.quote_currency != capital.currency {
            return Err("CURRENCY_MISMATCH_FX_REQUIRED".into());
        }
        if leg.bars.len() != count
            || leg.bars.first().map(|bar| bar.time) != Some(grid_start)
            || leg.base_lot <= Decimal::ZERO
            || leg.min_notional <= Decimal::ZERO
            || leg.bars.iter().any(|bar| bar.funding_rate.is_some())
        {
            return Err("MIXED_SPOT_SOURCE_INVALID".into());
        }
    }
    if targets.len() != count || score_start == 0 || score_start >= score_end || score_end > count {
        return Err("PORTFOLIO_SCORE_RANGE_INVALID".into());
    }
    let costs = verified_costs(taker_fee_bps, slippage_bps)?;
    for leg in legs {
        leg.validate_source(timeframe_ms, count, grid_start, grid_end)?;
    }
    for target in targets {
        if let MixedTarget::Positions {
            spot_base,
            signed_contracts,
        } = target
            && (signed_contracts.len() != legs.len()
                || signed_contracts
                    .iter()
                    .zip(legs)
                    .any(|(&quantity, leg)| quantity.checked_rem(leg.lot()) != Some(Decimal::ZERO))
                || spot_base.len() != spot.len()
                || spot_base.iter().zip(spot).any(|(&quantity, leg)| {
                    quantity < Decimal::ZERO
                        || quantity.checked_rem(leg.base_lot) != Some(Decimal::ZERO)
                }))
        {
            return Err("LINEAR_TARGET_LOT_OR_ROSTER_INVALID".into());
        }
    }
    let zero = QuoteAmount::exact(&capital.currency, Decimal::ZERO)?;
    let mut quantities = vec![Decimal::ZERO; legs.len()];
    let mut previous = derivative_marks(score_start - 1, false)?;
    let mut spot_base = vec![Decimal::ZERO; spot.len()];
    let mut spot_previous = marks(&spot_sources, score_start - 1, false)?;
    mark(
        &capital.currency,
        capital.value,
        legs,
        &quantities,
        &previous,
        SpotValuation {
            legs: spot,
            quantities: &spot_base,
            marks: &spot_previous,
        },
    )?;
    let mut cash = capital.value;
    let mut gross_pnl = Decimal::ZERO;
    let mut slippage_cost = Decimal::ZERO;
    let mut fees = Decimal::ZERO;
    let mut funding_paid = Decimal::ZERO;
    let mut rows = Vec::with_capacity(score_end - score_start);
    let mut expiries = Vec::new();
    let mut stopped_at_open = None;
    let mut stopped_at_close = None;
    for index in score_start..score_end {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let opens = derivative_marks(index, true)?;
        let gap = variation(legs, &quantities, &previous, &opens, &zero)?;
        add_money(&mut cash, gap)?;
        add_money(&mut gross_pnl, gap)?;
        let spot_opens = marks(&spot_sources, index, true)?;
        add_money(
            &mut gross_pnl,
            spot_variation(&spot_base, &spot_previous, &spot_opens)?,
        )?;
        let opening = mark(
            &capital.currency,
            cash,
            legs,
            &quantities,
            &opens,
            SpotValuation {
                legs: spot,
                quantities: &spot_base,
                marks: &spot_opens,
            },
        )?;
        if opening.collateral_state == PortfolioCollateralState::MaintenanceRequirementDeficit {
            let time_ms = time_at(index);
            stopped_at_open = Some(time_ms);
            rows.push(MixedReplayRow {
                cash,
                spot_base: spot_base.clone(),
                spot_value: opening.spot_value,
                spot_trades: Vec::new(),
                valuation: LinearReplayRow {
                    time_ms,
                    valuation_point: ValuationPoint::Open,
                    signed_contracts: quantities.clone(),
                    equity: opening.equity,
                    gross_exposure: opening.gross_exposure,
                    net_exposure: opening.net_exposure,
                    fees: Decimal::ZERO,
                    funding_paid: Decimal::ZERO,
                    observed_events: 0,
                    slippage_cost: Decimal::ZERO,
                    initial_requirement: opening.initial_requirement,
                    maintenance_requirement: opening.maintenance_requirement,
                    maintenance_headroom: opening.maintenance_headroom,
                    target_rejected: false,
                    collateral_state: opening.collateral_state,
                },
            });
            break;
        }
        let mut rejected = false;
        let mut row_fees = Decimal::ZERO;
        let mut row_slippage = Decimal::ZERO;
        let mut spot_trades = Vec::new();
        if let MixedTarget::Positions {
            spot_base: target_spot,
            signed_contracts: target,
        } = &targets[index - 1]
            && (target != &quantities || target_spot != &spot_base)
        {
            if target
                .iter()
                .zip(&opens)
                .any(|(quantity, price)| !quantity.is_zero() && price.is_none())
            {
                rejected = true;
            } else {
                let mut candidate_fees = Decimal::ZERO;
                let mut slippage_loss = Decimal::ZERO;
                for (asset, leg) in legs.iter().enumerate() {
                    let delta = sub_money(target[asset], quantities[asset])?;
                    if delta.is_zero() {
                        continue;
                    }
                    let price = opens[asset].ok_or("FUTURES_INACTIVE_POSITION")?;
                    let base_delta = checked_mul(delta.abs(), leg.contract().base_per_contract)?;
                    let slip = checked_mul(price, costs.slippage_rate)?;
                    let fill = if delta >= Decimal::ZERO {
                        price.checked_add(slip).ok_or("PORTFOLIO_MONEY_OVERFLOW")?
                    } else {
                        sub_money(price, slip)?
                    };
                    let fee = quote_payment(base_delta, fill, costs.taker_rate)?.fee;
                    add_money(&mut candidate_fees, fee)?;
                    add_money(&mut slippage_loss, checked_mul(base_delta, slip)?)?;
                }
                let spot_result = spot_candidate(
                    cash,
                    spot,
                    &spot_base,
                    target_spot,
                    &spot_opens,
                    costs,
                    time_at(index),
                )?;
                if let Some(SpotCandidate {
                    money,
                    slippage: spot_slippage,
                    trades,
                }) = spot_result
                {
                    let candidate =
                        sub_money(sub_money(money.cash, candidate_fees)?, slippage_loss)?;
                    let proposed = mark(
                        &capital.currency,
                        candidate,
                        legs,
                        target,
                        &opens,
                        SpotValuation {
                            legs: spot,
                            quantities: target_spot,
                            marks: &spot_opens,
                        },
                    )?;
                    if proposed.collateral_state == PortfolioCollateralState::Sufficient {
                        cash = candidate;
                        quantities.clone_from(target);
                        spot_base.clone_from(target_spot);
                        spot_trades = trades;
                        row_fees = candidate_fees;
                        add_money(&mut row_fees, money.fees)?;
                        add_money(&mut fees, row_fees)?;
                        row_slippage = slippage_loss;
                        add_money(&mut row_slippage, spot_slippage)?;
                        add_money(&mut slippage_cost, row_slippage)?;
                    } else {
                        rejected = true;
                    }
                } else {
                    rejected = true;
                }
            }
        }
        let time_ms = time_at(index + 1);
        let mut closes = derivative_marks(index, false)?;
        let mut expiry_receipts = Vec::new();
        for (asset, leg) in legs.iter().enumerate() {
            if let Some(open) = opens[asset]
                && let Some(receipt) = leg.expiry(quantities[asset], open, time_ms)?
            {
                closes[asset] = Some(receipt.settlement_quote_per_base);
                expiry_receipts.push((asset, receipt));
            }
        }
        let pnl = variation(legs, &quantities, &opens, &closes, &zero)?;
        add_money(&mut cash, pnl)?;
        add_money(&mut gross_pnl, pnl)?;
        for (asset, receipt) in expiry_receipts {
            cash = sub_money(cash, receipt.fee)?;
            add_money(&mut row_fees, receipt.fee)?;
            add_money(&mut fees, receipt.fee)?;
            quantities[asset] = Decimal::ZERO;
            closes[asset] = None;
            expiries.push(receipt);
        }
        let mut row_funding = Decimal::ZERO;
        let mut observed_events = 0;
        for (asset, leg) in legs.iter().enumerate() {
            if let Some(rate) = leg.funding(index) {
                observed_events += 1;
                let paid = leg.contract().funding_at_mark(
                    quantities[asset],
                    closes[asset].ok_or("LINEAR_SOURCE_INVALID")?,
                    decimal_float(rate)?,
                )?;
                add_money(&mut row_funding, paid.value)?;
            }
        }
        cash = sub_money(cash, row_funding)?;
        add_money(&mut funding_paid, row_funding)?;
        let spot_closes = marks(&spot_sources, index, false)?;
        add_money(
            &mut gross_pnl,
            spot_variation(&spot_base, &spot_opens, &spot_closes)?,
        )?;
        let closing = mark(
            &capital.currency,
            cash,
            legs,
            &quantities,
            &closes,
            SpotValuation {
                legs: spot,
                quantities: &spot_base,
                marks: &spot_closes,
            },
        )?;
        rows.push(MixedReplayRow {
            cash,
            spot_base: spot_base.clone(),
            spot_value: closing.spot_value,
            spot_trades,
            valuation: LinearReplayRow {
                time_ms,
                valuation_point: ValuationPoint::Close,
                signed_contracts: quantities.clone(),
                equity: closing.equity,
                gross_exposure: closing.gross_exposure,
                net_exposure: closing.net_exposure,
                fees: row_fees,
                funding_paid: row_funding,
                observed_events,
                slippage_cost: row_slippage,
                initial_requirement: closing.initial_requirement,
                maintenance_requirement: closing.maintenance_requirement,
                maintenance_headroom: closing.maintenance_headroom,
                target_rejected: rejected,
                collateral_state: closing.collateral_state,
            },
        });
        if closing.collateral_state == PortfolioCollateralState::MaintenanceRequirementDeficit {
            stopped_at_close = Some(time_ms);
            break;
        }
        previous = closes;
        spot_previous = spot_closes;
    }
    let gross_equity = capital
        .value
        .checked_add(gross_pnl)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    let net_equity = sub_money(sub_money(gross_equity, slippage_cost)?, fees)?;
    let final_equity = rows
        .last()
        .ok_or("PORTFOLIO_SCORE_RANGE_INVALID")?
        .valuation
        .equity;
    if sub_money(net_equity, funding_paid)? != final_equity {
        return Err("LINEAR_CASH_RECONCILIATION_FAILED".into());
    }
    Ok(DatedReplay {
        portfolio: MixedReplay {
            rows,
            initial_cash: capital.value,
            final_equity,
            gross_pnl,
            slippage_cost,
            fees,
            funding_paid,
            stopped_at_open,
            stopped_at_close,
        },
        expiries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: i64) -> Decimal {
        Decimal::from(value)
    }

    fn bar(index: u64, open: f64, close: f64, rate: f64) -> Bar {
        Bar {
            time: index * 60_000,
            open,
            close,
            high: open.max(close),
            low: open.min(close),
            volume: 1.0,
            funding_rate: Some(rate),
        }
    }

    #[test]
    fn dated_delivery_and_roll_use_shared_cash_and_release_only_expiring_margin() {
        use crate::economics::futures::{DatedLinearReference, roll_targets};
        let expiry = 1_806_048_000_000_u64; // 2027-03-26 08:00 UTC
        let make = |instrument: &str, expiry_ms: u64, multiplier: &str| {
            DatedLinearContract::from_reference(&DatedLinearReference {
                instrument: instrument.into(),
                contract_type: "linear".into(),
                contract_value: multiplier.into(),
                contract_value_currency: "BTC".into(),
                settle_currency: "USDT".into(),
                listed_ms: expiry - 90 * 86_400_000,
                expiry_ms,
                contract_lot: Decimal::ONE,
            })
            .unwrap()
        };
        let near = make("BTC-USDT-270326", expiry, "1");
        let far = make("BTC-USDT-270625", expiry + 91 * 86_400_000, "0.5");
        let make_bar = |index: u64, open: f64, close: f64| {
            let mut value = bar(index, open, close, 0.0);
            value.time = expiry - (3 - index) * 60_000;
            value.funding_rate = None;
            value
        };
        let near_bars = [
            make_bar(0, 100.0, 100.0),
            make_bar(1, 100.0, 110.0),
            make_bar(2, 115.0, 120.0),
        ];
        let far_bars = [
            make_bar(0, 110.0, 110.0),
            make_bar(1, 110.0, 115.0),
            make_bar(2, 120.0, 125.0),
        ];
        let event = SettlementObservation {
            instrument: near.instrument().into(),
            settlement_ms: expiry,
            available_at_ms: expiry,
            quote_per_base: d(130),
        };
        let margin = LinearMarginAssumption {
            initial_bps: 1000,
            maintenance_bps: 500,
        };
        let legs = [
            DatedLeg {
                contract: &near,
                bars: &near_bars,
                margin,
                delivery: Some(DatedDelivery {
                    observation: &event,
                    settlement_fee_bps: 100,
                }),
            },
            DatedLeg {
                contract: &far,
                bars: &far_bars,
                margin,
                delivery: None,
            },
        ];
        let capital = QuoteAmount::exact("USDT", d(1000)).unwrap();
        let entry = MixedTarget::Positions {
            spot_base: vec![],
            signed_contracts: vec![d(2), d(0)],
        };
        let targets = [entry.clone(), MixedTarget::Hold, MixedTarget::Hold];
        let result = replay_dated(
            &capital,
            &[],
            &[],
            &legs,
            &targets,
            0.0,
            0.0,
            60_000,
            1,
            3,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.portfolio.gross_pnl, d(60));
        assert_eq!(result.portfolio.fees, Decimal::from_str("2.6").unwrap());
        assert_eq!(
            result.portfolio.final_equity,
            Decimal::from_str("1057.4").unwrap()
        );
        assert_eq!(result.portfolio.funding_paid, Decimal::ZERO);
        assert_eq!(
            result.portfolio.rows[1].valuation.signed_contracts,
            vec![d(0), d(0)]
        );
        assert_eq!(
            result.portfolio.rows[1].valuation.initial_requirement,
            Decimal::ZERO
        );
        assert_eq!(result.expiries[0].gross_variation, d(30));
        let at = near_bars[2].time;
        let roll = roll_targets(&near, &far, d(2), d(0), at, at).unwrap();
        let rolled = [
            entry,
            MixedTarget::Positions {
                spot_base: vec![],
                signed_contracts: vec![roll.near_target, roll.far_target],
            },
            MixedTarget::Hold,
        ];
        let result = replay_dated(
            &capital,
            &[],
            &[],
            &legs,
            &rolled,
            0.0,
            0.0,
            60_000,
            1,
            3,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.portfolio.final_equity, d(1040));
        assert_eq!(
            result.portfolio.rows[1].valuation.signed_contracts,
            vec![d(0), d(4)]
        );
        assert_eq!(
            result.portfolio.rows[1].valuation.initial_requirement,
            d(25)
        );
        assert_eq!(result.expiries[0].fee, Decimal::ZERO);
        let mut missing = legs.clone();
        missing[0].delivery = None;
        assert_eq!(
            replay_dated(
                &capital,
                &[],
                &[],
                &missing,
                &targets,
                0.0,
                0.0,
                60_000,
                1,
                3,
                &|| false
            )
            .unwrap_err(),
            "FUTURES_SETTLEMENT_REQUIRED"
        );
        let mut delayed = event.clone();
        delayed.available_at_ms += 1;
        missing[0].delivery = Some(DatedDelivery {
            observation: &delayed,
            settlement_fee_bps: 0,
        });
        assert_eq!(
            replay_dated(
                &capital,
                &[],
                &[],
                &missing,
                &targets,
                0.0,
                0.0,
                60_000,
                1,
                3,
                &|| false
            )
            .unwrap_err(),
            "FUTURES_SETTLEMENT_NOT_AVAILABLE"
        );
    }

    #[test]
    fn dated_grid_continues_after_near_expiry_without_synthetic_bars() {
        use crate::economics::futures::DatedLinearReference;
        let expiry = 1_806_048_000_000_u64;
        let make = |instrument: &str, expiry_ms: u64, listed_ms: u64| {
            DatedLinearContract::from_reference(&DatedLinearReference {
                instrument: instrument.into(),
                contract_type: "linear".into(),
                contract_value: "1".into(),
                contract_value_currency: "BTC".into(),
                settle_currency: "USDT".into(),
                listed_ms,
                expiry_ms,
                contract_lot: Decimal::ONE,
            })
            .unwrap()
        };
        let near = make("BTC-USDT-270326", expiry, expiry - 86_400_000);
        let far = make("BTC-USDT-270625", expiry + 91 * 86_400_000, expiry - 60_000);
        let make_bar = |index: u64, open: f64, close: f64| {
            let mut value = bar(index, open, close, 0.0);
            value.time = expiry - 180_000 + index * 60_000;
            value.funding_rate = None;
            value
        };
        let near_bars = [
            make_bar(0, 100.0, 100.0),
            make_bar(1, 100.0, 110.0),
            make_bar(2, 110.0, 120.0),
        ];
        let far_bars = [
            make_bar(2, 130.0, 135.0),
            make_bar(3, 140.0, 145.0),
            make_bar(4, 150.0, 160.0),
        ];
        let event = SettlementObservation {
            instrument: near.instrument().into(),
            settlement_ms: expiry,
            available_at_ms: expiry,
            quote_per_base: d(125),
        };
        let margin = LinearMarginAssumption {
            initial_bps: 1000,
            maintenance_bps: 500,
        };
        let legs = [
            DatedLeg {
                contract: &near,
                bars: &near_bars,
                margin,
                delivery: Some(DatedDelivery {
                    observation: &event,
                    settlement_fee_bps: 0,
                }),
            },
            DatedLeg {
                contract: &far,
                bars: &far_bars,
                margin,
                delivery: None,
            },
        ];
        let target = |near, far| MixedTarget::Positions {
            spot_base: vec![],
            signed_contracts: vec![d(near), d(far)],
        };
        let targets = [
            target(1, 0),
            MixedTarget::Hold,
            target(0, 2),
            target(1, 0),
            MixedTarget::Hold,
        ];
        let capital = QuoteAmount::exact("USDT", d(1000)).unwrap();
        let result = replay_dated(
            &capital,
            &[],
            &[],
            &legs,
            &targets,
            0.0,
            0.0,
            60_000,
            1,
            5,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.expiries.len(), 1);
        assert_eq!(
            result.portfolio.rows[1].valuation.signed_contracts,
            vec![d(0), d(0)]
        );
        assert_eq!(result.portfolio.rows[1].valuation.equity, d(1025));
        assert_eq!(
            result.portfolio.rows[2].valuation.signed_contracts,
            vec![d(0), d(2)]
        );
        assert!(result.portfolio.rows[3].valuation.target_rejected);
        assert_eq!(
            result.portfolio.rows[3].valuation.signed_contracts,
            vec![d(0), d(2)]
        );
        assert_eq!(result.portfolio.final_equity, d(1065));
        assert_eq!(
            result.portfolio.rows[3].valuation.initial_requirement,
            d(32)
        );
        assert_eq!(result.portfolio.funding_paid, Decimal::ZERO);
        let mut gap = legs.clone();
        gap[1].bars = &far_bars[1..];
        assert_eq!(
            replay_dated(
                &capital,
                &[],
                &[],
                &gap,
                &targets,
                0.0,
                0.0,
                60_000,
                1,
                5,
                &|| false
            )
            .unwrap_err(),
            "FUTURES_GRID_OR_FUNDING_INVALID"
        );
    }

    #[test]
    fn mixed_spot_and_short_swap_share_cash_and_clock() {
        let pair = SpotPair::from_instrument("BTC-USDT").unwrap();
        let contract = LinearContract::from_reference(
            "BTC-USDT-SWAP",
            Some("linear"),
            Some("1"),
            Some("BTC"),
            Some("USDT"),
        )
        .unwrap();
        let bars = [
            bar(0, 100.0, 100.0, 0.0),
            bar(1, 100.0, 120.0, 0.01),
            bar(2, 130.0, 140.0, 0.0),
        ];
        let spot_bars = [
            bar(0, 100.0, 100.0, 0.0),
            bar(1, 100.0, 120.0, 0.0),
            bar(2, 130.0, 140.0, 0.0),
        ]
        .map(|mut bar| {
            bar.funding_rate = None;
            bar
        });
        let spot = [SpotLeg {
            pair: &pair,
            bars: &spot_bars,
            base_lot: d(1),
            min_notional: d(1),
        }];
        let rates = [None, Some(0.01), Some(0.0)];
        let linear = [LinearLeg {
            contract: &contract,
            bars: &bars,
            observed_funding: &rates,
            contract_lot: d(1),
            margin: LinearMarginAssumption {
                initial_bps: 2000,
                maintenance_bps: 1000,
            },
        }];
        let capital = QuoteAmount::exact("USDT", d(1000)).unwrap();
        let targets = [
            MixedTarget::Positions {
                spot_base: vec![d(2)],
                signed_contracts: vec![d(-3)],
            },
            MixedTarget::Positions {
                spot_base: vec![d(0)],
                signed_contracts: vec![d(0)],
            },
            MixedTarget::Hold,
        ];
        let result = replay_mixed(
            &capital,
            &spot,
            &linear,
            &targets,
            0.0,
            0.0,
            60_000,
            1,
            3,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.rows[0].cash, Decimal::from_str("743.6").unwrap());
        assert_eq!(result.rows[0].spot_value, d(240));
        assert_eq!(
            result.rows[0].valuation.equity,
            Decimal::from_str("983.6").unwrap()
        );
        assert_eq!(result.rows[0].valuation.gross_exposure, d(600));
        assert_eq!(result.rows[0].valuation.net_exposure, d(-120));
        assert_eq!(result.rows[0].spot_trades.len(), 1);
        assert_eq!(result.rows[1].spot_base, vec![d(0)]);
        assert_eq!(result.rows[1].valuation.signed_contracts, vec![d(0)]);
        assert_eq!(result.final_equity, Decimal::from_str("973.6").unwrap());
        assert_eq!(result.gross_pnl, d(-30));
        assert_eq!(result.funding_paid, Decimal::from_str("-3.6").unwrap());

        let rejected = [
            MixedTarget::Positions {
                spot_base: vec![d(9)],
                signed_contracts: vec![d(10)],
            },
            MixedTarget::Hold,
            MixedTarget::Hold,
        ];
        let blocked = replay_mixed(
            &capital,
            &spot,
            &linear,
            &rejected,
            0.0,
            0.0,
            60_000,
            1,
            3,
            &|| false,
        )
        .unwrap();
        assert!(blocked.rows[0].valuation.target_rejected);
        assert!(blocked.rows[0].spot_trades.is_empty());
        assert_eq!(blocked.rows[0].cash, d(1000));
        assert_eq!(blocked.final_equity, d(1000));
        assert_eq!(
            replay_mixed(
                &capital,
                &spot,
                &linear,
                &targets,
                0.0,
                0.0,
                60_000,
                1,
                3,
                &|| true,
            )
            .unwrap_err(),
            "CANCELLED"
        );
    }

    #[test]
    fn maintenance_stop_records_open_or_close_without_fabricated_fill() {
        let contract = LinearContract::from_reference(
            "BTC-USDT-SWAP",
            Some("linear"),
            Some("1"),
            Some("BTC"),
            Some("USDT"),
        )
        .unwrap();
        let capital = QuoteAmount::exact("USDT", d(100)).unwrap();
        let margin = LinearMarginAssumption {
            initial_bps: 2000,
            maintenance_bps: 1000,
        };
        let rates = [Some(0.0), None, Some(0.0)];
        let targets = [
            LinearTarget::Contracts(vec![d(4)]),
            LinearTarget::Hold,
            LinearTarget::Hold,
        ];
        for (bars, boundary, equity) in [
            (
                [
                    bar(0, 100.0, 100.0, 0.0),
                    bar(1, 100.0, 100.0, 0.0),
                    bar(2, 70.0, 80.0, 0.0),
                ],
                ValuationPoint::Open,
                d(-20),
            ),
            (
                [
                    bar(0, 100.0, 100.0, 0.0),
                    bar(1, 100.0, 70.0, 0.0),
                    bar(2, 70.0, 80.0, 0.0),
                ],
                ValuationPoint::Close,
                d(-20),
            ),
        ] {
            let legs = [LinearLeg {
                contract: &contract,
                bars: &bars,
                observed_funding: &rates,
                contract_lot: d(1),
                margin,
            }];
            let result =
                replay_linear(&capital, &legs, &targets, 0.0, 0.0, 60_000, 1, 3, &|| false)
                    .unwrap();
            let last = result.rows.last().unwrap();
            assert_eq!(last.valuation_point, boundary);
            assert_eq!(last.equity, equity);
            assert_eq!(last.signed_contracts, vec![d(4)]);
            assert_eq!(last.maintenance_requirement, d(28));
            assert_eq!(last.maintenance_headroom, d(-48));
            assert_eq!(
                last.collateral_state,
                PortfolioCollateralState::MaintenanceRequirementDeficit
            );
            assert_eq!(result.final_equity, equity);
            assert_eq!(result.fees, Decimal::ZERO);
            assert_eq!(
                result.stopped_at_open.is_some(),
                boundary == ValuationPoint::Open
            );
            assert_eq!(
                result.stopped_at_close.is_some(),
                boundary == ValuationPoint::Close
            );
        }
    }

    #[test]
    fn slippage_is_not_market_pnl() {
        let contract = LinearContract::from_reference(
            "BTC-USDT-SWAP",
            Some("linear"),
            Some("1"),
            Some("BTC"),
            Some("USDT"),
        )
        .unwrap();
        let bars = [bar(0, 100.0, 100.0, 0.0), bar(1, 100.0, 110.0, 0.0)];
        let rates = [None, Some(0.0)];
        let legs = [LinearLeg {
            contract: &contract,
            bars: &bars,
            observed_funding: &rates,
            contract_lot: d(1),
            margin: LinearMarginAssumption {
                initial_bps: 2000,
                maintenance_bps: 1000,
            },
        }];
        let targets = [LinearTarget::Contracts(vec![d(2)]), LinearTarget::Hold];
        let capital = QuoteAmount::exact("USDT", d(1000)).unwrap();
        let result = replay_linear(
            &capital,
            &legs,
            &targets,
            100.0,
            100.0,
            60_000,
            1,
            2,
            &|| false,
        )
        .unwrap();
        assert_eq!(result.gross_pnl, d(20));
        assert_eq!(result.slippage_cost, d(2));
        assert_eq!(result.fees, Decimal::from_str("2.02").unwrap());
        assert_eq!(result.final_equity, Decimal::from_str("1015.98").unwrap());
        assert_eq!(result.rows[0].slippage_cost, d(2));
    }

    #[test]
    fn causal_funding_long_short_and_shared_capital_oracle() {
        let btc = LinearContract::from_reference(
            "BTC-USDT-SWAP",
            Some("linear"),
            Some("1"),
            Some("BTC"),
            Some("USDT"),
        )
        .unwrap();
        let eth = LinearContract::from_reference(
            "ETH-USDT-SWAP",
            Some("linear"),
            Some("1"),
            Some("ETH"),
            Some("USDT"),
        )
        .unwrap();
        let a = [
            bar(0, 100.0, 100.0, 0.0),
            bar(1, 100.0, 120.0, 0.01),
            bar(2, 130.0, 140.0, 0.0),
        ];
        let b = [
            bar(0, 50.0, 50.0, 0.0),
            bar(1, 50.0, 40.0, 0.01),
            bar(2, 35.0, 30.0, 0.0),
        ];
        let rates = [None, Some(0.01), Some(0.0)];
        let margin = LinearMarginAssumption {
            initial_bps: 2000,
            maintenance_bps: 1000,
        };
        let legs = [
            LinearLeg {
                contract: &btc,
                bars: &a,
                observed_funding: &rates,
                contract_lot: d(1),
                margin,
            },
            LinearLeg {
                contract: &eth,
                bars: &b,
                observed_funding: &rates,
                contract_lot: d(1),
                margin,
            },
        ];
        let capital = QuoteAmount::exact("USDT", d(1000)).unwrap();
        let targets = [
            LinearTarget::Contracts(vec![d(2), d(-3)]),
            LinearTarget::Contracts(vec![d(0), d(0)]),
            LinearTarget::Hold,
        ];
        let result = replay_linear(&capital, &legs, &targets, 100.0, 0.0, 60_000, 1, 3, &|| {
            false
        })
        .unwrap();
        // Open fees 3.5; first close PnL 70; funding 2.4 - 1.2 = 1.2.
        assert_eq!(result.rows[0].equity, Decimal::from_str("1065.3").unwrap());
        assert_eq!(result.rows[0].gross_exposure, d(360));
        assert_eq!(result.rows[0].net_exposure, d(120));
        assert_eq!(result.rows[0].observed_events, 2);
        // Next open gap +35, exit fees 3.65, no subsequent position or funding.
        assert_eq!(result.final_equity, Decimal::from_str("1096.65").unwrap());
        assert_eq!(result.gross_pnl, d(105));
        assert_eq!(result.fees, Decimal::from_str("7.15").unwrap());
        assert_eq!(result.funding_paid, Decimal::from_str("1.2").unwrap());
        assert_eq!(result.rows[1].observed_events, 2);
        assert_eq!(result.rows[1].signed_contracts, vec![d(0), d(0)]);
        let rejected = [
            LinearTarget::Contracts(vec![d(1000), d(-1000)]),
            LinearTarget::Hold,
            LinearTarget::Hold,
        ];
        let blocked = replay_linear(&capital, &legs, &rejected, 0.0, 0.0, 60_000, 1, 3, &|| {
            false
        })
        .unwrap();
        assert!(blocked.rows[0].target_rejected);
        assert_eq!(blocked.final_equity, d(1000));
        assert_eq!(
            replay_linear(&capital, &legs, &targets, 0.0, 0.0, 60_000, 1, 3, &|| true).unwrap_err(),
            "CANCELLED"
        );
    }
}
