//! Counterfactual Linear portfolio on one quote cash pool. Variation PnL
//! is settled at each modeled open/close; this is not exchange settlement,
//! cross-margin tiers, or liquidation simulation. Funding uses candle close.
use super::*;

pub const LINEAR_REPLAY_VERSION: &str = "okx.research.linear-portfolio/v1";

#[derive(Debug, Clone)]
pub struct LinearLeg<'a> {
    pub contract: &'a LinearContract,
    pub bars: &'a [Bar],
    /// Verified original event presence, not the zero-filled bar projection.
    pub observed_funding: &'a [Option<f64>],
    pub contract_lot: Decimal,
    pub margin: LinearMarginAssumption,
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

fn mark(
    currency: &str,
    cash: Decimal,
    legs: &[LinearLeg<'_>],
    quantities: &[Decimal],
    marks: &[Decimal],
) -> Result<PortfolioMark, String> {
    let positions = legs
        .iter()
        .zip(quantities)
        .zip(marks)
        .map(
            |((leg, &signed_contracts), &price)| MarkedPortfolioPosition::Linear {
                contract: leg.contract,
                signed_contracts,
                reference_quote_per_base: price,
                mark_quote_per_base: price,
                margin: leg.margin,
            },
        )
        .collect::<Vec<_>>();
    mark_portfolio(&QuoteAmount::exact(currency, cash)?, &positions)
}

fn variation(
    legs: &[LinearLeg<'_>],
    quantities: &[Decimal],
    from: &[Decimal],
    to: &[Decimal],
    zero: &QuoteAmount,
) -> Result<Decimal, String> {
    let mut total = Decimal::ZERO;
    for (index, leg) in legs.iter().enumerate() {
        let pnl = leg
            .contract
            .pnl_signed(quantities[index], from[index], to[index], zero, zero)?;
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
    let sources = legs.iter().map(|leg| leg.bars).collect::<Vec<_>>();
    checked_market_grid(&sources, timeframe_ms, true)?;
    let count = sources[0].len();
    if targets.len() != count || score_start == 0 || score_start >= score_end || score_end > count {
        return Err("PORTFOLIO_SCORE_RANGE_INVALID".into());
    }
    let costs = verified_costs(taker_fee_bps, slippage_bps)?;
    for leg in legs {
        if leg.contract_lot <= Decimal::ZERO || leg.observed_funding.len() != count {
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
    for target in targets {
        if let LinearTarget::Contracts(counts) = target
            && (counts.len() != legs.len()
                || counts.iter().zip(legs).any(|(&quantity, leg)| {
                    quantity.checked_rem(leg.contract_lot) != Some(Decimal::ZERO)
                }))
        {
            return Err("LINEAR_TARGET_LOT_OR_ROSTER_INVALID".into());
        }
    }
    let zero = QuoteAmount::exact(&capital.currency, Decimal::ZERO)?;
    let mut quantities = vec![Decimal::ZERO; legs.len()];
    let mut previous = marks(&sources, score_start - 1, false)?;
    mark(
        &capital.currency,
        capital.value,
        legs,
        &quantities,
        &previous,
    )?;
    let mut cash = capital.value;
    let mut gross_pnl = Decimal::ZERO;
    let mut slippage_cost = Decimal::ZERO;
    let mut fees = Decimal::ZERO;
    let mut funding_paid = Decimal::ZERO;
    let mut rows = Vec::with_capacity(score_end - score_start);
    let mut stopped_at_open = None;
    let mut stopped_at_close = None;
    for index in score_start..score_end {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let opens = marks(&sources, index, true)?;
        let gap = variation(legs, &quantities, &previous, &opens, &zero)?;
        add_money(&mut cash, gap)?;
        add_money(&mut gross_pnl, gap)?;
        let opening = mark(&capital.currency, cash, legs, &quantities, &opens)?;
        if opening.collateral_state == PortfolioCollateralState::MaintenanceRequirementDeficit {
            let time_ms = sources[0][index].time;
            stopped_at_open = Some(time_ms);
            rows.push(LinearReplayRow {
                time_ms,
                valuation_point: ValuationPoint::Open,
                signed_contracts: quantities.clone(),
                equity: cash,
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
            });
            break;
        }
        let mut rejected = false;
        let mut row_fees = Decimal::ZERO;
        let mut row_slippage = Decimal::ZERO;
        if let LinearTarget::Contracts(target) = &targets[index - 1]
            && target != &quantities
        {
            let mut candidate = cash;
            let mut candidate_fees = Decimal::ZERO;
            let mut slippage_loss = Decimal::ZERO;
            for (asset, leg) in legs.iter().enumerate() {
                let delta = sub_money(target[asset], quantities[asset])?;
                let base_delta = checked_mul(delta.abs(), leg.contract.base_per_contract)?;
                let slip = checked_mul(opens[asset], costs.slippage_rate)?;
                let fill = if delta >= Decimal::ZERO {
                    opens[asset]
                        .checked_add(slip)
                        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?
                } else {
                    sub_money(opens[asset], slip)?
                };
                let fee = quote_payment(base_delta, fill, costs.taker_rate)?.fee;
                add_money(&mut candidate_fees, fee)?;
                add_money(&mut slippage_loss, checked_mul(base_delta, slip)?)?;
            }
            candidate = sub_money(sub_money(candidate, candidate_fees)?, slippage_loss)?;
            let proposed = mark(&capital.currency, candidate, legs, target, &opens)?;
            if proposed.collateral_state == PortfolioCollateralState::Sufficient {
                cash = candidate;
                quantities.clone_from(target);
                row_fees = candidate_fees;
                add_money(&mut fees, candidate_fees)?;
                row_slippage = slippage_loss;
                add_money(&mut slippage_cost, slippage_loss)?;
            } else {
                rejected = true;
            }
        }
        let closes = marks(&sources, index, false)?;
        let pnl = variation(legs, &quantities, &opens, &closes, &zero)?;
        add_money(&mut cash, pnl)?;
        add_money(&mut gross_pnl, pnl)?;
        let mut row_funding = Decimal::ZERO;
        let mut observed_events = 0;
        for (asset, leg) in legs.iter().enumerate() {
            if let Some(rate) = leg.observed_funding[index] {
                observed_events += 1;
                let paid = leg.contract.funding_at_mark(
                    quantities[asset],
                    closes[asset],
                    decimal_float(rate)?,
                )?;
                add_money(&mut row_funding, paid.value)?;
            }
        }
        cash = sub_money(cash, row_funding)?;
        add_money(&mut funding_paid, row_funding)?;
        let closing = mark(&capital.currency, cash, legs, &quantities, &closes)?;
        let time_ms = sources[0][index]
            .time
            .checked_add(timeframe_ms)
            .ok_or("LINEAR_GRID_OVERFLOW")?;
        rows.push(LinearReplayRow {
            time_ms,
            valuation_point: ValuationPoint::Close,
            signed_contracts: quantities.clone(),
            equity: cash,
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
        });
        if closing.collateral_state == PortfolioCollateralState::MaintenanceRequirementDeficit {
            stopped_at_close = Some(time_ms);
            break;
        }
        previous = closes;
    }
    let gross_equity = capital
        .value
        .checked_add(gross_pnl)
        .ok_or("PORTFOLIO_MONEY_OVERFLOW")?;
    let net_equity = sub_money(sub_money(gross_equity, slippage_cost)?, fees)?;
    if sub_money(net_equity, funding_paid)? != cash {
        return Err("LINEAR_CASH_RECONCILIATION_FAILED".into());
    }
    Ok(LinearReplay {
        rows,
        initial_cash: capital.value,
        final_equity: cash,
        gross_pnl,
        slippage_cost,
        fees,
        funding_paid,
        stopped_at_open,
        stopped_at_close,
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
