use crate::{StoreError, StoreResult};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionLot {
    pub contract_value: Decimal,
    pub inverse: bool,
    pub lot_id: String,
    pub instance_id: Option<String>,
    pub instrument_id: String,
    pub signed_qty: Decimal,
    pub unit_cost: Decimal,
    pub opened_at: i64,
}
pub fn position_pnl(
    quantity: Decimal,
    entry: Decimal,
    exit: Decimal,
    contract_value: Decimal,
    inverse: bool,
    direction: Decimal,
) -> StoreResult<Decimal> {
    if entry <= Decimal::ZERO || exit <= Decimal::ZERO || contract_value <= Decimal::ZERO {
        return Err(StoreError::Invalid("INVALID_CONTRACT_MECHANICS"));
    }
    let delta = if inverse {
        Decimal::ONE.checked_div(entry).and_then(|e| {
            Decimal::ONE
                .checked_div(exit)
                .and_then(|x| e.checked_sub(x))
        })
    } else {
        exit.checked_sub(entry)
    }
    .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
    quantity
        .checked_mul(contract_value)
        .and_then(|q| q.checked_mul(delta))
        .and_then(|v| v.checked_mul(direction))
        .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotReduction {
    pub lot_id: String,
    pub quantity: Decimal,
    pub realized_pnl: Decimal,
}
/// A reduction is scoped to the named instance. It cannot consume another owner's lot.
pub fn reduce_fifo(
    lots: &mut [PositionLot],
    instance: &str,
    instrument: &str,
    quantity: Decimal,
    exit_price: Decimal,
) -> StoreResult<Vec<LotReduction>> {
    if quantity <= Decimal::ZERO || exit_price <= Decimal::ZERO {
        return Err(StoreError::Invalid("INVALID_REDUCTION"));
    }
    let mut indices: Vec<usize> = lots
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.instance_id.as_deref() == Some(instance)
                && l.instrument_id == instrument
                && l.signed_qty != Decimal::ZERO
        })
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|a, b| {
        (lots[*a].opened_at, &lots[*a].lot_id).cmp(&(lots[*b].opened_at, &lots[*b].lot_id))
    });
    let available = indices.iter().try_fold(Decimal::ZERO, |a, i| {
        a.checked_add(lots[*i].signed_qty.abs())
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))
    })?;
    if quantity > available {
        return Err(StoreError::Invalid("INSTANCE_POSITION_INSUFFICIENT"));
    }
    let mut remaining = quantity;
    let mut result = Vec::new();
    let mut updates = Vec::new();
    for i in indices {
        if remaining == Decimal::ZERO {
            break;
        }
        let l = &lots[i];
        let qty = remaining.min(l.signed_qty.abs());
        let direction = if l.signed_qty > Decimal::ZERO {
            Decimal::ONE
        } else {
            -Decimal::ONE
        };
        let pnl = position_pnl(
            qty,
            l.unit_cost,
            exit_price,
            l.contract_value,
            l.inverse,
            direction,
        )?;
        updates.push((
            i,
            l.signed_qty
                .checked_sub(qty * direction)
                .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?,
        ));
        remaining -= qty;
        result.push(LotReduction {
            lot_id: l.lot_id.clone(),
            quantity: qty,
            realized_pnl: pnl,
        });
    }
    for (i, q) in updates {
        lots[i].signed_qty = q;
    }
    Ok(result)
}
/// The calculation has no order, venue or financial-writer authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesLifecycleKind {
    DailySettlement,
    Delivery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesPositionSide {
    Long,
    Short,
}

impl FuturesPositionSide {
    pub(super) fn direction(self) -> Decimal {
        match self {
            Self::Long => Decimal::ONE,
            Self::Short => -Decimal::ONE,
        }
    }

    pub(super) fn matches(self, quantity: Decimal) -> bool {
        match self {
            Self::Long => quantity > Decimal::ZERO,
            Self::Short => quantity < Decimal::ZERO,
        }
    }
}

/// Input is an event-time position for one authenticated account, instrument
/// and side. The caller must independently verify the source, cross-margin
/// mode for daily settlement, product specification and historical lot set.
/// A bill alone does not establish those facts or authorize a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearFuturesLifecycle {
    pub kind: FuturesLifecycleKind,
    pub instrument_id: String,
    pub side: FuturesPositionSide,
    pub event_at: i64,
    pub contract_value: Decimal,
    pub contracts: Decimal,
    pub settlement_price: Decimal,
    pub reported_pnl: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesLotProjection {
    pub lot_id: String,
    pub instance_id: String,
    pub settled_pnl: Decimal,
    pub remaining_signed_qty: Decimal,
    pub unit_cost: Decimal,
}

/// Independently proven monetary basis of the venue position immediately
/// before this event. Entry notional is the exact unsigned monetary basis,
/// NOT quantity multiplied by a rounded display of avgPx. The cumulative
/// difference is reconstructed from all earlier attributed closes since the
/// last reconciled reset (strategy FIFO PnL minus venue PnL, excluding fees).
/// Neither field may be derived by forcing this event's reported PnL to fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesVenueBasis {
    pub entry_notional: Decimal,
    pub prior_strategy_minus_venue_pnl: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesLifecycleProjection {
    /// Already reported by the venue; not a second cash posting.
    pub venue_pnl: Decimal,
    /// Sum of independently owned FIFO lot PnL.
    pub strategy_pnl: Decimal,
    /// Previously realized attribution difference, exhausted by this event.
    pub reconciled_prior_difference: Decimal,
    pub lots: Vec<FuturesLotProjection>,
}

/// Compute the entire side before returning any changes. Verify the actual
/// venue PnL separately from internal FIFO attribution, and require exact
/// cumulative conservation. No unexplained residual, guessed rounding,
/// missing ownership, partial coverage or cross-product allocation.
/// The caller must independently verify position, basis and prior history.
pub fn project_linear_futures_lifecycle(
    lots: &[PositionLot],
    event: &LinearFuturesLifecycle,
    basis: &FuturesVenueBasis,
) -> StoreResult<FuturesLifecycleProjection> {
    use super::futures_basis::{exact_add, exact_mul, exact_sub};

    let dated_usdt = event
        .instrument_id
        .rsplit_once('-')
        .is_some_and(|(family, expiry)| {
            expiry.len() == 6
                && expiry.bytes().all(|b| b.is_ascii_digit())
                && family.strip_suffix("-USDT").is_some_and(|base| {
                    !base.is_empty()
                        && base
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                })
        });
    if !dated_usdt
        || event.event_at <= 0
        || event.contracts <= Decimal::ZERO
        || event.contract_value <= Decimal::ZERO
        || event.settlement_price <= Decimal::ZERO
        || basis.entry_notional <= Decimal::ZERO
    {
        return Err(StoreError::Invalid("FUTURES_LIFECYCLE_INPUT_INVALID"));
    }
    let mut quantity = Decimal::ZERO;
    let mut pnl = Decimal::ZERO;
    let mut seen = std::collections::BTreeSet::new();
    let mut projection = Vec::new();
    for lot in lots.iter().filter(|lot| {
        lot.instrument_id == event.instrument_id && event.side.matches(lot.signed_qty)
    }) {
        let owner = lot
            .instance_id
            .as_ref()
            .filter(|id| !id.is_empty())
            .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_OWNER_UNVERIFIED"))?;
        if lot.lot_id.is_empty()
            || !seen.insert(lot.lot_id.as_str())
            || lot.opened_at <= 0
            || lot.opened_at >= event.event_at
            || lot.inverse
            || lot.unit_cost <= Decimal::ZERO
            || lot.contract_value != event.contract_value
        {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_LOT_CONFLICT"));
        }
        let absolute = lot.signed_qty.abs();
        let realized = exact_mul(
            exact_mul(
                exact_mul(absolute, event.contract_value)?,
                exact_sub(event.settlement_price, lot.unit_cost)?,
            )?,
            event.side.direction(),
        )?;
        quantity = exact_add(quantity, absolute)?;
        pnl = exact_add(pnl, realized)?;
        let (remaining_signed_qty, unit_cost) = match event.kind {
            FuturesLifecycleKind::DailySettlement => (lot.signed_qty, event.settlement_price),
            FuturesLifecycleKind::Delivery => (Decimal::ZERO, lot.unit_cost),
        };
        projection.push(FuturesLotProjection {
            lot_id: lot.lot_id.clone(),
            instance_id: owner.clone(),
            settled_pnl: realized,
            remaining_signed_qty,
            unit_cost,
        });
    }
    if quantity != event.contracts {
        return Err(StoreError::Invalid("FUTURES_LIFECYCLE_QUANTITY_MISMATCH"));
    }
    let venue_pnl = exact_mul(
        exact_sub(
            exact_mul(
                exact_mul(quantity, event.contract_value)?,
                event.settlement_price,
            )?,
            basis.entry_notional,
        )?,
        event.side.direction(),
    )?;
    if venue_pnl != event.reported_pnl {
        return Err(StoreError::Invalid("FUTURES_LIFECYCLE_PNL_MISMATCH"));
    }
    let difference = exact_sub(venue_pnl, pnl)?;
    if difference != basis.prior_strategy_minus_venue_pnl {
        return Err(StoreError::Invalid(
            "FUTURES_LIFECYCLE_ATTRIBUTION_UNRECONCILED",
        ));
    }
    projection.sort_by(|a, b| a.lot_id.cmp(&b.lot_id));
    Ok(FuturesLifecycleProjection {
        venue_pnl,
        strategy_pnl: pnl,
        reconciled_prior_difference: difference,
        lots: projection,
    })
}

/// Signed exposure allocation preserves the account amount; rounding is explicit.
pub fn allocate_funding(
    amount: Decimal,
    exposures: &[(String, Decimal)],
    scale: u32,
) -> StoreResult<Vec<(String, Decimal)>> {
    if scale > 28 {
        return Err(StoreError::Invalid("UNSUPPORTED_PRECISION"));
    }
    let total = exposures.iter().try_fold(Decimal::ZERO, |a, (_, q)| {
        a.checked_add(*q)
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))
    })?;
    if total == Decimal::ZERO {
        return Ok(vec![("unattributed".into(), amount)]);
    }
    let mut result = Vec::new();
    let mut allocated = Decimal::ZERO;
    for (id, q) in exposures {
        let a = amount
            .checked_mul(*q)
            .and_then(|v| v.checked_div(total))
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?
            .round_dp_with_strategy(scale, rust_decimal::RoundingStrategy::ToZero);
        allocated = allocated
            .checked_add(a)
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        result.push((id.clone(), a));
    }
    result.push((
        "rounding_residual".into(),
        amount
            .checked_sub(allocated)
            .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?,
    ));
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_instances_same_instrument_lot_attribution() {
        let mut lots = vec![
            PositionLot {
                contract_value: Decimal::ONE,
                inverse: false,
                lot_id: "b".into(),
                instance_id: Some("b".into()),
                instrument_id: "BTC".into(),
                signed_qty: Decimal::ONE,
                unit_cost: Decimal::from(10),
                opened_at: 1,
            },
            PositionLot {
                contract_value: Decimal::ONE,
                inverse: false,
                lot_id: "a".into(),
                instance_id: Some("a".into()),
                instrument_id: "BTC".into(),
                signed_qty: Decimal::from(2),
                unit_cost: Decimal::from(11),
                opened_at: 2,
            },
        ];
        let r = reduce_fifo(&mut lots, "a", "BTC", Decimal::ONE, Decimal::from(12)).unwrap();
        assert_eq!(r[0].lot_id, "a");
        assert_eq!(lots[0].signed_qty, Decimal::ONE);
        assert_eq!(r[0].realized_pnl, Decimal::ONE);
    }
    #[test]
    fn fifo_reduction_retains_each_original_lot_allocation() {
        for direction in [1, -1] {
            let mut lots = vec![
                futures_lot("foreign", "other", direction, 100, 1),
                futures_lot("add", "manual", direction * 2, 100, 3),
                futures_lot("open", "manual", direction * 2, 100, 2),
            ];
            let result = reduce_fifo(
                &mut lots,
                "manual",
                "BTC-USDT-261225",
                Decimal::from(3),
                Decimal::from(100),
            )
            .unwrap();
            assert_eq!(result.len(), 2);
            assert_eq!(result[0].lot_id, "open");
            assert_eq!(result[0].quantity, Decimal::from(2));
            assert_eq!(result[1].lot_id, "add");
            assert_eq!(result[1].quantity, Decimal::ONE);
            assert_eq!(lots[0].signed_qty, Decimal::from(direction));
            assert_eq!(lots[1].signed_qty, Decimal::from(direction));
            assert_eq!(lots[2].signed_qty, Decimal::ZERO);
        }
    }

    fn futures_lot(id: &str, owner: &str, qty: i64, cost: i64, opened_at: i64) -> PositionLot {
        PositionLot {
            contract_value: Decimal::new(1, 2),
            inverse: false,
            lot_id: id.into(),
            instance_id: Some(owner.into()),
            instrument_id: "BTC-USDT-261225".into(),
            signed_qty: Decimal::from(qty),
            unit_cost: Decimal::from(cost),
            opened_at,
        }
    }

    fn futures_event() -> LinearFuturesLifecycle {
        LinearFuturesLifecycle {
            kind: FuturesLifecycleKind::DailySettlement,
            instrument_id: "BTC-USDT-261225".into(),
            side: FuturesPositionSide::Long,
            event_at: 20,
            contract_value: Decimal::new(1, 2),
            contracts: Decimal::from(10),
            settlement_price: Decimal::from(155_000),
            reported_pnl: Decimal::from(5_500),
        }
    }

    fn venue_basis(notional: i64, prior_difference: i64) -> FuturesVenueBasis {
        FuturesVenueBasis {
            entry_notional: Decimal::from(notional),
            prior_strategy_minus_venue_pnl: Decimal::from(prior_difference),
        }
    }

    #[test]
    fn futures_daily_rebase_and_delivery_do_not_realize_the_same_price_move_twice() {
        // OKX example: 0.1 BTC, daily settlement, then another 0.05 BTC.
        // The two lots are kept separate; no rounded average basis is needed.
        let mut lots = vec![futures_lot("a", "strategy-a", 10, 100_000, 10)];
        let event = futures_event();
        let daily = project_linear_futures_lifecycle(&lots, &event, &venue_basis(10_000, 0))
            .unwrap()
            .lots;
        assert_eq!(daily[0].settled_pnl, Decimal::from(5_500));
        assert_eq!(daily[0].remaining_signed_qty, Decimal::from(10));
        assert_eq!(daily[0].unit_cost, Decimal::from(155_000));
        assert_eq!(lots[0].unit_cost, Decimal::from(100_000));
        lots[0].unit_cost = daily[0].unit_cost;
        lots.push(futures_lot("b", "strategy-b", 5, 160_000, 25));
        let short = futures_lot("short", "strategy-c", -3, 140_000, 10);
        lots.push(short);
        let delivery = LinearFuturesLifecycle {
            kind: FuturesLifecycleKind::Delivery,
            event_at: 30,
            contracts: Decimal::from(15),
            settlement_price: Decimal::from(162_000),
            reported_pnl: Decimal::from(800),
            ..event.clone()
        };
        let final_projection =
            project_linear_futures_lifecycle(&lots, &delivery, &venue_basis(23_500, 0))
                .unwrap()
                .lots;
        assert_eq!(final_projection.len(), 2);
        assert_eq!(final_projection[0].settled_pnl, Decimal::from(700));
        assert_eq!(final_projection[1].settled_pnl, Decimal::from(100));
        assert_eq!(final_projection[0].instance_id, "strategy-a");
        assert_eq!(final_projection[1].instance_id, "strategy-b");
        assert!(
            final_projection
                .iter()
                .all(|lot| lot.remaining_signed_qty == Decimal::ZERO)
        );
        assert_eq!(
            daily[0].settled_pnl
                + final_projection
                    .iter()
                    .map(|lot| lot.settled_pnl)
                    .sum::<Decimal>(),
            Decimal::from(6_300)
        );
        let short_delivery = LinearFuturesLifecycle {
            side: FuturesPositionSide::Short,
            contracts: Decimal::from(3),
            reported_pnl: Decimal::from(-660),
            ..delivery
        };
        let short_projection =
            project_linear_futures_lifecycle(&lots, &short_delivery, &venue_basis(4_200, 0))
                .unwrap()
                .lots;
        assert_eq!(short_projection.len(), 1);
        assert_eq!(short_projection[0].lot_id, "short");
        assert_eq!(short_projection[0].settled_pnl, Decimal::from(-660));
        assert_eq!(short_projection[0].remaining_signed_qty, Decimal::ZERO);
    }

    #[test]
    fn futures_lifecycle_requires_exact_original_position_and_money() {
        let original = futures_lot("a", "strategy", 10, 100_000, 10);
        let lots = vec![original.clone()];
        let event = futures_event();
        let basis = venue_basis(10_000, 0);
        let mut bad = event.clone();
        bad.reported_pnl += Decimal::ONE;
        assert!(matches!(
            project_linear_futures_lifecycle(&lots, &bad, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_PNL_MISMATCH"))
        ));
        bad = event.clone();
        bad.contracts += Decimal::ONE;
        assert!(matches!(
            project_linear_futures_lifecycle(&lots, &bad, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_QUANTITY_MISMATCH"))
        ));
        bad = event.clone();
        bad.instrument_id = "BTC-USDT-SWAP".into();
        assert!(matches!(
            project_linear_futures_lifecycle(&lots, &bad, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_INPUT_INVALID"))
        ));
        let mut foreign = original.clone();
        foreign.instance_id = None;
        assert!(matches!(
            project_linear_futures_lifecycle(&[foreign], &event, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_OWNER_UNVERIFIED"))
        ));
        let mut future = original.clone();
        future.opened_at = event.event_at;
        assert!(matches!(
            project_linear_futures_lifecycle(&[future], &event, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_LOT_CONFLICT"))
        ));
        let mut inverse = original.clone();
        inverse.inverse = true;
        assert!(matches!(
            project_linear_futures_lifecycle(&[inverse], &event, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_LOT_CONFLICT"))
        ));
        assert!(matches!(
            project_linear_futures_lifecycle(&[original.clone(), original], &event, &basis),
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_LOT_CONFLICT"))
        ));
        assert_eq!(lots[0].unit_cost, Decimal::from(100_000));
        assert_eq!(lots[0].signed_qty, Decimal::from(10));
    }

    #[test]
    fn futures_partial_close_separates_venue_cash_from_strategy_attribution() {
        for (side, sign, prior, reported, strategy) in [
            (FuturesPositionSide::Long, 1, 10, 30, 20),
            (FuturesPositionSide::Short, -1, -10, -30, -20),
        ] {
            // Two strategies entered one unit at 100 and 120. The venue
            // averaged to 110. Closing A at 130 realizes 20 at the venue,
            // 30 for A (opposite signs for short). Only B remains.
            let mut lots = vec![futures_lot("b", "strategy-b", 100 * sign, 120, 10)];
            let event = LinearFuturesLifecycle {
                kind: FuturesLifecycleKind::DailySettlement,
                instrument_id: "BTC-USDT-261225".into(),
                side,
                event_at: 20,
                contract_value: Decimal::new(1, 2),
                contracts: Decimal::from(100),
                settlement_price: Decimal::from(140),
                reported_pnl: Decimal::from(reported),
            };
            let basis = venue_basis(110, prior);
            let projected = project_linear_futures_lifecycle(&lots, &event, &basis).unwrap();
            assert_eq!(projected.venue_pnl, Decimal::from(reported));
            assert_eq!(projected.strategy_pnl, Decimal::from(strategy));
            assert_eq!(projected.reconciled_prior_difference, Decimal::from(prior));
            assert_eq!(projected.lots[0].instance_id, "strategy-b");
            assert_eq!(
                projected.lots[0].remaining_signed_qty,
                Decimal::from(100 * sign)
            );
            assert_eq!(projected.lots[0].unit_cost, Decimal::from(140));
            assert!(matches!(
                project_linear_futures_lifecycle(&lots, &event, &venue_basis(110, 0)),
                Err(StoreError::Invalid(
                    "FUTURES_LIFECYCLE_ATTRIBUTION_UNRECONCILED"
                ))
            ));
            assert!(matches!(
                project_linear_futures_lifecycle(&lots, &event, &venue_basis(120, prior)),
                Err(StoreError::Invalid("FUTURES_LIFECYCLE_PNL_MISMATCH"))
            ));
            assert_eq!(
                Decimal::from(20 * sign) + projected.venue_pnl,
                Decimal::from(30 * sign) + projected.strategy_pnl
            );
            // After the daily event both bases reset to 140 and the previous
            // attribution difference is exhausted. Delivery has no carry.
            lots[0].unit_cost = projected.lots[0].unit_cost;
            let delivery = LinearFuturesLifecycle {
                kind: FuturesLifecycleKind::Delivery,
                event_at: 30,
                settlement_price: Decimal::from(150),
                reported_pnl: Decimal::from(10 * sign),
                ..event
            };
            let final_projection =
                project_linear_futures_lifecycle(&lots, &delivery, &venue_basis(140, 0)).unwrap();
            assert_eq!(final_projection.venue_pnl, final_projection.strategy_pnl);
            assert_eq!(final_projection.lots[0].remaining_signed_qty, Decimal::ZERO);
        }
    }

    #[test]
    fn funding_allocation_sums_to_account() {
        let a = Decimal::ONE;
        let v = allocate_funding(
            a,
            &[("a".into(), Decimal::ONE), ("b".into(), Decimal::from(2))],
            2,
        )
        .unwrap();
        assert_eq!(v.iter().map(|(_, v)| *v).sum::<Decimal>(), a);
        assert_eq!(v.last().unwrap().0, "rounding_residual");
    }
}
