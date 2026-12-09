//! Reconstruct one independently covered futures side from original fills.
//! Pure math: caller must prove complete ordered signed history, account,
//! product specification and the flat or previously reconciled reset anchor.
//! This is not a source attestation, SQL mutation, or trading grant.
use super::{FuturesPositionSide, FuturesVenueBasis, PositionLot, reduce_fifo};
use crate::{StoreError, StoreResult};
use num_bigint::BigInt;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesHistoricalEffect {
    Open,
    Reduce { reported_venue_pnl: Decimal },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesHistoricalFill {
    pub fill_id: String,
    pub bill_id: String,
    pub instrument_id: String,
    pub side: FuturesPositionSide,
    pub instance_id: String,
    pub at_ms: i64,
    pub contracts: Decimal,
    pub price: Decimal,
    pub effect: FuturesHistoricalEffect,
}

#[derive(Debug, Clone)]
pub struct FuturesBasisHistory {
    pub instrument_id: String,
    pub side: FuturesPositionSide,
    pub contract_value: Decimal,
    /// Independently verified flat opening or last reconciled daily reset.
    pub anchor_at_ms: i64,
    pub anchor_lots: Vec<PositionLot>,
    /// Exclusive upper time fence: the target lifecycle event is not a fill.
    pub event_at_ms: i64,
    /// All original fills in strict causal order after the anchor.
    pub fills: Vec<FuturesHistoricalFill>,
}

/// Distinct venue cash and strategy FIFO PnL for one original reduction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesHistoricalReduction {
    pub fill_id: String,
    pub bill_id: String,
    pub instance_id: String,
    pub venue_pnl: Decimal,
    pub strategy_pnl: Decimal,
}

#[derive(Debug, Clone)]
pub struct FuturesBasisReplay {
    pub contracts: Decimal,
    pub basis: FuturesVenueBasis,
    pub lots: Vec<PositionLot>,
    pub reductions: Vec<FuturesHistoricalReduction>,
    /// Terminal zero-quantity lots, retained for the eventual journal write.
    pub closed_lots: Vec<PositionLot>,
}

/// Exact strategy attribution for an original bill, not an extra cash event.
/// One row per bill and strategy, regardless of the number of underlying lots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesStrategyAttribution {
    pub bill_id: String,
    pub instance_id: String,
    pub pnl: Decimal,
}

/// Produce the deterministic strategy allocation batch for a single
/// reconciled reset window. The account cash remains in the original bills.
pub fn futures_strategy_attribution(
    lifecycle_bill: &str,
    reductions: &[FuturesHistoricalReduction],
    projection: &super::FuturesLifecycleProjection,
) -> StoreResult<Vec<FuturesStrategyAttribution>> {
    use std::collections::BTreeMap;

    let invalid = StoreError::Invalid("FUTURES_STRATEGY_ATTRIBUTION_CONFLICT");
    if lifecycle_bill.is_empty() {
        return Err(invalid);
    }
    let mut bills = BTreeSet::new();
    let mut fills = BTreeSet::new();
    let mut prior = Decimal::ZERO;
    let mut rows = BTreeMap::new();
    for reduction in reductions {
        if reduction.bill_id.is_empty()
            || reduction.bill_id == lifecycle_bill
            || !bills.insert(reduction.bill_id.as_str())
            || reduction.fill_id.is_empty()
            || !fills.insert(reduction.fill_id.as_str())
            || reduction.instance_id.is_empty()
        {
            return Err(invalid);
        }
        prior = exact_add(
            prior,
            exact_sub(reduction.strategy_pnl, reduction.venue_pnl)?,
        )?;
        rows.insert(
            (reduction.bill_id.clone(), reduction.instance_id.clone()),
            reduction.strategy_pnl,
        );
    }
    let mut lot_ids = BTreeSet::new();
    let mut settled = Decimal::ZERO;
    for lot in &projection.lots {
        if lot.lot_id.is_empty()
            || !lot_ids.insert(lot.lot_id.as_str())
            || lot.instance_id.is_empty()
        {
            return Err(invalid);
        }
        settled = exact_add(settled, lot.settled_pnl)?;
        let amount = rows
            .entry((lifecycle_bill.to_owned(), lot.instance_id.clone()))
            .or_insert(Decimal::ZERO);
        *amount = exact_add(*amount, lot.settled_pnl)?;
    }
    if settled != projection.strategy_pnl
        || prior != projection.reconciled_prior_difference
        || exact_add(prior, settled)? != projection.venue_pnl
    {
        return Err(invalid);
    }
    Ok(rows
        .into_iter()
        .map(|((bill_id, instance_id), pnl)| FuturesStrategyAttribution {
            bill_id,
            instance_id,
            pnl,
        })
        .collect())
}

// Decimal checked multiplication/addition may round at its representable
// precision boundary. Verify each result against exact integer arithmetic;
// never silently round the venue basis to fit a reported PnL.
fn units(value: Decimal) -> BigInt {
    BigInt::from(value.mantissa()) * BigInt::from(10_u8).pow(28 - value.scale())
}

pub(super) fn exact_add(a: Decimal, b: Decimal) -> StoreResult<Decimal> {
    a.checked_add(b)
        .filter(|result| units(*result) == units(a) + units(b))
        .ok_or(StoreError::Invalid("FUTURES_BASIS_PRECISION_UNPROVEN"))
}

pub(super) fn exact_sub(a: Decimal, b: Decimal) -> StoreResult<Decimal> {
    a.checked_sub(b)
        .filter(|result| units(*result) == units(a) - units(b))
        .ok_or(StoreError::Invalid("FUTURES_BASIS_PRECISION_UNPROVEN"))
}

pub(super) fn exact_mul(a: Decimal, b: Decimal) -> StoreResult<Decimal> {
    a.checked_mul(b)
        .filter(|result| units(*result) * BigInt::from(10_u8).pow(28) == units(a) * units(b))
        .ok_or(StoreError::Invalid("FUTURES_BASIS_PRECISION_UNPROVEN"))
}

fn notional(qty: Decimal, value: Decimal, price: Decimal) -> StoreResult<Decimal> {
    exact_mul(exact_mul(qty, value)?, price)
}

/// A dated USDT instrument address, never proof of its trading mechanics.
pub(crate) fn dated_usdt_contract_address(instrument: &str) -> bool {
    instrument.rsplit_once('-').is_some_and(|(family, expiry)| {
        family.strip_suffix("-USDT").is_some_and(|base| {
            !base.is_empty()
                && base
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }) && expiry.len() == 6
            && expiry.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Select the fill history address for existing linear USDT contract
/// settlement. This is not a venue product attestation or entry permission.
pub fn linear_usdt_contract_fill_partition(instrument: &str) -> Option<&'static str> {
    if instrument.ends_with("-USDT-SWAP") {
        Some("SWAP")
    } else if dated_usdt_contract_address(instrument) {
        Some("FUTURES")
    } else {
        None
    }
}

pub fn replay_linear_futures_basis(
    history: &FuturesBasisHistory,
) -> StoreResult<FuturesBasisReplay> {
    let invalid = StoreError::Invalid("FUTURES_BASIS_HISTORY_INVALID");
    if history.anchor_at_ms <= 0
        || history.event_at_ms <= history.anchor_at_ms
        || history.contract_value <= Decimal::ZERO
        || !dated_usdt_contract_address(&history.instrument_id)
    {
        return Err(invalid);
    }
    let mut lots = history.anchor_lots.clone();
    let mut lot_ids = BTreeSet::new();
    let mut fill_ids = BTreeSet::new();
    let mut bill_ids = BTreeSet::new();
    let mut contracts = Decimal::ZERO;
    let mut entry_notional = Decimal::ZERO;
    let mut difference = Decimal::ZERO;
    let mut anchor_price = None;
    for lot in &lots {
        if lot.lot_id.is_empty()
            || !lot_ids.insert(lot.lot_id.clone())
            || lot.instance_id.as_deref().is_none_or(str::is_empty)
            || lot.instrument_id != history.instrument_id
            || lot.inverse
            || lot.contract_value != history.contract_value
            || !history.side.matches(lot.signed_qty)
            || lot.unit_cost <= Decimal::ZERO
            || lot.opened_at <= 0
            || lot.opened_at >= history.anchor_at_ms
            || anchor_price.is_some_and(|price| price != lot.unit_cost)
        {
            return Err(StoreError::Invalid("FUTURES_BASIS_ANCHOR_UNRECONCILED"));
        }
        anchor_price = Some(lot.unit_cost);
        let qty = lot.signed_qty.abs();
        contracts = exact_add(contracts, qty)?;
        entry_notional = exact_add(
            entry_notional,
            notional(qty, history.contract_value, lot.unit_cost)?,
        )?;
    }
    let mut owned_notional = entry_notional;
    let mut previous = history.anchor_at_ms;
    let mut historical_reductions = Vec::new();
    let mut closed_lots = Vec::new();
    for fill in &history.fills {
        if fill.fill_id.is_empty()
            || !fill_ids.insert(fill.fill_id.as_str())
            || fill.bill_id.is_empty()
            || !bill_ids.insert(fill.bill_id.as_str())
            || fill.instrument_id != history.instrument_id
            || fill.side != history.side
            || fill.instance_id.is_empty()
            || fill.at_ms <= previous
            || fill.at_ms >= history.event_at_ms
            || fill.contracts <= Decimal::ZERO
            || fill.price <= Decimal::ZERO
        {
            return Err(StoreError::Invalid(
                "FUTURES_BASIS_FILL_IDENTITY_OR_ORDER_INVALID",
            ));
        }
        previous = fill.at_ms;
        let fill_notional = notional(fill.contracts, history.contract_value, fill.price)?;
        match fill.effect {
            FuturesHistoricalEffect::Open => {
                let lot_id = format!("lot:{}", fill.fill_id);
                if !lot_ids.insert(lot_id.clone()) {
                    return Err(StoreError::Invalid("FUTURES_BASIS_LOT_CONFLICT"));
                }
                contracts = exact_add(contracts, fill.contracts)?;
                entry_notional = exact_add(entry_notional, fill_notional)?;
                owned_notional = exact_add(owned_notional, fill_notional)?;
                lots.push(PositionLot {
                    contract_value: history.contract_value,
                    inverse: false,
                    lot_id,
                    instance_id: Some(fill.instance_id.clone()),
                    instrument_id: history.instrument_id.clone(),
                    signed_qty: exact_mul(fill.contracts, history.side.direction())?,
                    unit_cost: fill.price,
                    opened_at: fill.at_ms,
                });
            }
            FuturesHistoricalEffect::Reduce { reported_venue_pnl } => {
                if fill.contracts > contracts {
                    return Err(StoreError::Invalid("FUTURES_BASIS_VENUE_QUANTITY_MISMATCH"));
                }
                // The earlier authenticated close supplies its reported PnL.
                // Independently verify the released basis is proportional to
                // the pre-close venue basis without dividing/rounding avgPx.
                let released = exact_sub(
                    fill_notional,
                    exact_mul(reported_venue_pnl, history.side.direction())?,
                )?;
                if released <= Decimal::ZERO
                    || units(released) * units(contracts)
                        != units(entry_notional) * units(fill.contracts)
                {
                    return Err(StoreError::Invalid("FUTURES_BASIS_CLOSE_PNL_UNRECONCILED"));
                }
                let reductions = reduce_fifo(
                    &mut lots,
                    &fill.instance_id,
                    &fill.instrument_id,
                    fill.contracts,
                    fill.price,
                )?;
                let mut strategy_pnl = Decimal::ZERO;
                for reduction in reductions {
                    let lot = lots
                        .iter()
                        .find(|lot| lot.lot_id == reduction.lot_id)
                        .ok_or(StoreError::Invalid("FUTURES_BASIS_LOT_CONFLICT"))?;
                    let exact_pnl = exact_mul(
                        exact_mul(
                            exact_mul(reduction.quantity, history.contract_value)?,
                            exact_sub(fill.price, lot.unit_cost)?,
                        )?,
                        history.side.direction(),
                    )?;
                    if exact_pnl != reduction.realized_pnl {
                        return Err(StoreError::Invalid("FUTURES_BASIS_PRECISION_UNPROVEN"));
                    }
                    strategy_pnl = exact_add(strategy_pnl, exact_pnl)?;
                    owned_notional = exact_sub(
                        owned_notional,
                        notional(reduction.quantity, history.contract_value, lot.unit_cost)?,
                    )?;
                }
                lots.retain(|lot| {
                    if lot.signed_qty == Decimal::ZERO {
                        closed_lots.push(lot.clone());
                        false
                    } else {
                        true
                    }
                });
                contracts = exact_sub(contracts, fill.contracts)?;
                entry_notional = exact_sub(entry_notional, released)?;
                difference = exact_add(difference, exact_sub(strategy_pnl, reported_venue_pnl)?)?;
                historical_reductions.push(FuturesHistoricalReduction {
                    fill_id: fill.fill_id.clone(),
                    bill_id: fill.bill_id.clone(),
                    instance_id: fill.instance_id.clone(),
                    venue_pnl: reported_venue_pnl,
                    strategy_pnl,
                });
                if contracts == Decimal::ZERO
                    && (entry_notional != Decimal::ZERO || difference != Decimal::ZERO)
                {
                    return Err(StoreError::Invalid("FUTURES_BASIS_FLAT_UNRECONCILED"));
                }
            }
        }
        // Incremental exact conservation; do not rescan all open lots for
        // every new opening. The final independent fold checks the result.
        let expected_difference = exact_mul(
            exact_sub(owned_notional, entry_notional)?,
            history.side.direction(),
        )?;
        if expected_difference != difference {
            return Err(StoreError::Invalid(
                "FUTURES_BASIS_ATTRIBUTION_UNRECONCILED",
            ));
        }
    }
    let (owned_qty, verified_notional) = lots.iter().try_fold(
        (Decimal::ZERO, Decimal::ZERO),
        |(qty, basis), lot| -> StoreResult<_> {
            let absolute = lot.signed_qty.abs();
            Ok((
                exact_add(qty, absolute)?,
                exact_add(
                    basis,
                    notional(absolute, history.contract_value, lot.unit_cost)?,
                )?,
            ))
        },
    )?;
    if owned_qty != contracts || verified_notional != owned_notional {
        return Err(StoreError::Invalid(
            "FUTURES_BASIS_ATTRIBUTION_UNRECONCILED",
        ));
    }
    lots.sort_by(|a, b| a.lot_id.cmp(&b.lot_id));
    closed_lots.sort_by(|a, b| a.lot_id.cmp(&b.lot_id));
    Ok(FuturesBasisReplay {
        contracts,
        basis: FuturesVenueBasis {
            entry_notional,
            prior_strategy_minus_venue_pnl: difference,
        },
        lots,
        reductions: historical_reductions,
        closed_lots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::{
        FuturesLifecycleKind, LinearFuturesLifecycle, project_linear_futures_lifecycle,
    };

    fn history(side: FuturesPositionSide) -> FuturesBasisHistory {
        let fill = |id: &str, owner: &str, at: i64, price: i64, effect| FuturesHistoricalFill {
            fill_id: id.into(),
            bill_id: format!("bill:{id}"),
            instrument_id: "BTC-USDT-261225".into(),
            side,
            instance_id: owner.into(),
            at_ms: at,
            contracts: Decimal::ONE,
            price: Decimal::from(price),
            effect,
        };
        FuturesBasisHistory {
            instrument_id: "BTC-USDT-261225".into(),
            side,
            contract_value: Decimal::ONE,
            anchor_at_ms: 10,
            anchor_lots: vec![],
            event_at_ms: 50,
            fills: vec![
                fill("a", "strategy-a", 20, 100, FuturesHistoricalEffect::Open),
                fill("b", "strategy-b", 30, 120, FuturesHistoricalEffect::Open),
                fill(
                    "c",
                    "strategy-a",
                    40,
                    130,
                    FuturesHistoricalEffect::Reduce {
                        reported_venue_pnl: Decimal::from(20) * side.direction(),
                    },
                ),
            ],
        }
    }

    #[test]
    fn history_reconstructs_both_bases_without_current_settlement_pnl() {
        for side in [FuturesPositionSide::Long, FuturesPositionSide::Short] {
            let input = history(side);
            let replay = replay_linear_futures_basis(&input).unwrap();
            assert_eq!(replay.contracts, Decimal::ONE);
            assert_eq!(replay.basis.entry_notional, Decimal::from(110));
            assert_eq!(
                replay.basis.prior_strategy_minus_venue_pnl,
                Decimal::from(10) * side.direction()
            );
            assert_eq!(
                replay.reductions,
                vec![FuturesHistoricalReduction {
                    fill_id: "c".into(),
                    bill_id: "bill:c".into(),
                    instance_id: "strategy-a".into(),
                    venue_pnl: Decimal::from(20) * side.direction(),
                    strategy_pnl: Decimal::from(30) * side.direction(),
                }]
            );
            assert_eq!(replay.lots.len(), 1);
            assert_eq!(replay.closed_lots.len(), 1);
            assert_eq!(replay.closed_lots[0].lot_id, "lot:a");
            assert_eq!(replay.closed_lots[0].signed_qty, Decimal::ZERO);
            assert_eq!(replay.closed_lots[0].unit_cost, Decimal::from(100));
            assert_eq!(replay.lots[0].instance_id.as_deref(), Some("strategy-b"));
            let projected = project_linear_futures_lifecycle(
                &replay.lots,
                &LinearFuturesLifecycle {
                    kind: FuturesLifecycleKind::DailySettlement,
                    instrument_id: input.instrument_id,
                    side,
                    event_at: input.event_at_ms,
                    contract_value: input.contract_value,
                    contracts: replay.contracts,
                    settlement_price: Decimal::from(140),
                    reported_pnl: Decimal::from(30) * side.direction(),
                },
                &replay.basis,
            )
            .unwrap();
            assert_eq!(
                futures_strategy_attribution("settle", &replay.reductions, &projected).unwrap(),
                vec![
                    FuturesStrategyAttribution {
                        bill_id: "bill:c".into(),
                        instance_id: "strategy-a".into(),
                        pnl: Decimal::from(30) * side.direction(),
                    },
                    FuturesStrategyAttribution {
                        bill_id: "settle".into(),
                        instance_id: "strategy-b".into(),
                        pnl: Decimal::from(20) * side.direction(),
                    },
                ]
            );
            let mut bad = projected.clone();
            bad.reconciled_prior_difference = Decimal::ZERO;
            assert!(futures_strategy_attribution("settle", &replay.reductions, &bad).is_err());
            assert_eq!(projected.strategy_pnl, Decimal::from(20) * side.direction());
            assert_eq!(
                projected.reconciled_prior_difference,
                Decimal::from(10) * side.direction()
            );
        }
    }

    #[test]
    fn refuses_ambiguous_time_owner_source_or_rounded_prior_close() {
        let original = history(FuturesPositionSide::Long);
        let mut bad = original.clone();
        bad.fills[2].at_ms = bad.fills[1].at_ms;
        assert!(replay_linear_futures_basis(&bad).is_err());
        bad = original.clone();
        bad.fills[2].bill_id = bad.fills[1].bill_id.clone();
        assert!(replay_linear_futures_basis(&bad).is_err());
        bad = original.clone();
        bad.fills[2].instance_id = "foreign".into();
        assert!(replay_linear_futures_basis(&bad).is_err());
        bad = original.clone();
        bad.fills[2].effect = FuturesHistoricalEffect::Reduce {
            reported_venue_pnl: Decimal::from(21),
        };
        assert!(matches!(
            replay_linear_futures_basis(&bad),
            Err(StoreError::Invalid("FUTURES_BASIS_CLOSE_PNL_UNRECONCILED"))
        ));
        // A non-terminating average is not rounded to fit the wire amount.
        bad = original;
        bad.fills[0].contracts = Decimal::from(2);
        bad.fills[2].effect = FuturesHistoricalEffect::Reduce {
            reported_venue_pnl: Decimal::from_str_exact("23.333333333333333333333333333").unwrap(),
        };
        assert!(matches!(
            replay_linear_futures_basis(&bad),
            Err(StoreError::Invalid(
                "FUTURES_BASIS_CLOSE_PNL_UNRECONCILED" | "FUTURES_BASIS_PRECISION_UNPROVEN"
            ))
        ));
    }

    #[test]
    fn reconciled_reset_and_flat_cycle_have_no_unexplained_carry() {
        let mut input = history(FuturesPositionSide::Long);
        let prior = replay_linear_futures_basis(&input).unwrap();
        input.anchor_at_ms = input.event_at_ms;
        input.event_at_ms = 80;
        input.anchor_lots = prior.lots;
        input.anchor_lots[0].unit_cost = Decimal::from(140);
        input.fills = vec![FuturesHistoricalFill {
            fill_id: "final-close".into(),
            bill_id: "final-bill".into(),
            instrument_id: input.instrument_id.clone(),
            side: input.side,
            instance_id: "strategy-b".into(),
            at_ms: 60,
            contracts: Decimal::ONE,
            price: Decimal::from(150),
            effect: FuturesHistoricalEffect::Reduce {
                reported_venue_pnl: Decimal::from(10),
            },
        }];
        let flat = replay_linear_futures_basis(&input).unwrap();
        assert_eq!(flat.contracts, Decimal::ZERO);
        assert_eq!(flat.basis.entry_notional, Decimal::ZERO);
        assert_eq!(flat.basis.prior_strategy_minus_venue_pnl, Decimal::ZERO);
        assert!(flat.lots.is_empty());
    }
}

#[cfg(test)]
#[test]
fn linear_contract_history_address_is_not_an_unknown_product_fallback() {
    assert_eq!(
        linear_usdt_contract_fill_partition("BTC-USDT-SWAP"),
        Some("SWAP")
    );
    assert_eq!(
        linear_usdt_contract_fill_partition("BTC-USDT-261225"),
        Some("FUTURES")
    );
    for unsupported in ["BTC-USDT", "BTC-USD-261225", "BTC-USDT-OPTION", ""] {
        assert_eq!(linear_usdt_contract_fill_partition(unsupported), None);
    }
}
