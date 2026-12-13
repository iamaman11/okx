//! Parsed bill facts; classifications and ownership stay with the SQL owner.
use super::captured_fills::FuturesHistoryAnchor;
use super::*;
#[derive(Debug, Clone)]
pub struct CapturedBill {
    pub bill_id: String,
    pub client_order_id: String,
    pub order_id: String,
    pub instrument_id: String,
    pub trade_id: String,
    pub bill_type: String,
    pub bill_sub_type: String,
    pub currency: String,
    pub time: i64,
    pub fee: Option<Decimal>,
    pub pnl: Option<Decimal>,
    pub balance_change: Option<Decimal>,
    pub futures_source: Option<FuturesBillSource>,
}

/// Exact reported wire fields, without interpreting size, price or side as
/// event-time position evidence. Empty strings retain missing source data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesBillSource {
    pub instrument_type: String,
    pub margin_mode: String,
    pub reported_size: String,
    pub reported_price: String,
    pub reported_pnl: String,
    pub reported_fee: String,
    pub reported_balance_change: String,
    pub reported_position_balance_change: String,
    pub reported_position_balance: String,
    pub reported_balance: String,
}
#[derive(Debug, Clone)]
pub struct CapturedBillPage {
    pub cursor: SourceCursor,
    pub rows: Vec<CapturedBill>,
}
pub fn captured_bill_pnl(sub_type: &str, value: Option<Decimal>) -> StoreResult<Decimal> {
    if matches!(sub_type, "173" | "174") {
        value.ok_or(StoreError::Invalid("FUNDING_AMOUNT_SOURCE_UNAVAILABLE"))
    } else if sub_type == "355" {
        value.ok_or(StoreError::Invalid("SETTLEMENT_PNL_SOURCE_UNAVAILABLE"))
    } else if matches!(sub_type, "112" | "113") {
        value.ok_or(StoreError::Invalid("DELIVERY_PNL_SOURCE_UNAVAILABLE"))
    } else {
        Ok(value.unwrap_or(Decimal::ZERO))
    }
}
pub fn captured_bill_residual_component(
    bill_type: &str,
    pnl: Option<Decimal>,
    fee: Option<Decimal>,
) -> StoreResult<Option<&'static str>> {
    if bill_type == "7" {
        if pnl.unwrap_or(Decimal::ZERO) != Decimal::ZERO
            || fee.unwrap_or(Decimal::ZERO) != Decimal::ZERO
        {
            return Err(StoreError::Invalid("INTEREST_BILL_AMBIGUOUS"));
        }
        Ok(Some("INTEREST"))
    } else if pnl.is_none() && fee.is_none() {
        Ok(Some("UNATTRIBUTED"))
    } else {
        Ok(None)
    }
}
fn lifecycle_bill(bill: &CapturedBill) -> bool {
    matches!(bill.bill_sub_type.as_str(), "355" | "112" | "113")
}

// A dated symbol is a rejection signal, never proof of product mechanics.
fn dated_bill(bill: &CapturedBill) -> bool {
    bill.instrument_id
        .rsplit_once('-')
        .is_some_and(|(_, expiry)| expiry.len() == 6 && expiry.bytes().all(|b| b.is_ascii_digit()))
}

fn futures_bill_owner(bill: &CapturedBill, component: &str, owner: Option<&str>) -> Option<String> {
    let futures = bill
        .futures_source
        .as_ref()
        .is_some_and(|source| source.instrument_type == "FUTURES");
    if futures && component == "REALIZED_PNL" {
        None
    } else {
        owner.map(str::to_owned)
    }
}

fn exact_optional_decimal(raw: &str) -> StoreResult<Option<Decimal>> {
    if raw.is_empty() {
        return Ok(None);
    }
    Decimal::from_str_exact(raw)
        .map(Some)
        .map_err(|_| StoreError::Invalid("FUTURES_BILL_SOURCE_DECIMAL_INVALID"))
}

impl FuturesBillSource {
    fn verify(&self, bill: &CapturedBill) -> StoreResult<()> {
        // Retention does not classify an unknown economic event. Its
        // instrument association must survive to the replay's reverse check.
        if self.instrument_type != "FUTURES"
            || bill.instrument_id.is_empty()
            || bill.bill_id.is_empty()
            || (bill.bill_sub_type == "355"
                && !self.margin_mode.is_empty()
                && self.margin_mode != "cross")
        {
            return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_IDENTITY_INVALID"));
        }
        if exact_optional_decimal(&self.reported_pnl)? != bill.pnl
            || exact_optional_decimal(&self.reported_fee)? != bill.fee
            || exact_optional_decimal(&self.reported_balance_change)? != bill.balance_change
        {
            return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_AMOUNT_CONFLICT"));
        }
        Ok(())
    }
}

/// Locally reconstructed lifecycle arithmetic, not an independent venue
/// position attestation or permission to mutate the financial journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesLifecycleCandidate {
    pub bill_id: String,
    pub bill_posted_at_ms: i64,
    pub event: crate::finance::LinearFuturesLifecycle,
    pub price_source: FuturesEventPriceReceipt,
    pub projection: crate::finance::FuturesLifecycleProjection,
    pub prior_reductions: Vec<crate::finance::FuturesHistoricalReduction>,
    pub strategy_attribution: Vec<crate::finance::FuturesStrategyAttribution>,
    /// Complete terminal lot changes for this window; not an authorized write.
    pub projected_lots: Vec<StoredLot>,
    pub projected_fill_ids: Vec<String>,
}

/// A single, deterministic candidate batch for the existing financial owner.
/// Intermediate daily costs remain in events for audit; only final lot state
/// is carried to the prospective atomic write. This is not a write receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesLifecycleBatch {
    pub events: Vec<FuturesLifecycleCandidate>,
    pub projected_lots: Vec<StoredLot>,
    pub projected_fill_ids: Vec<String>,
    pub strategy_attribution: Vec<crate::finance::FuturesStrategyAttribution>,
    /// Prepared strategy-only journal rows; not yet authorized for insertion.
    pub strategy_entries: Vec<FinanceEntry>,
}

impl FuturesLifecycleBatch {
    /// Prepared losses for the strategy scope only. The existing account
    /// cash entry remains the sole source of campaign-level loss.
    pub fn strategy_loss_candidates(
        &self,
        conversion: &UsdConversionEvidence,
    ) -> StoreResult<Vec<FinanceEntry>> {
        let mut losses = Vec::new();
        for entry in &self.strategy_entries {
            if let Some(loss) = crate::finance::futures_strategy_loss_candidate(entry, conversion)?
            {
                losses.push(loss);
            }
        }
        Ok(losses)
    }

    fn strategy_entries_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        attribution: &[crate::finance::FuturesStrategyAttribution],
    ) -> StoreResult<Vec<FinanceEntry>> {
        use sha2::{Digest, Sha256};
        let mut strategy_entries = Vec::with_capacity(attribution.len());
        for allocation in attribution {
            let time: i64 = db.query_row(
                "SELECT time FROM bills
                 WHERE installation_id=?1 AND account_key=?2 AND bill_id=?3",
                params![installation, account, allocation.bill_id],
                |row| row.get(0),
            )?;
            let identity = serde_json::to_vec(&(&allocation.bill_id, &allocation.instance_id))
                .map_err(|_| StoreError::Invalid("FUTURES_LIFECYCLE_BATCH_CONFLICT"))?;
            let digest = Sha256::digest(identity);
            let key = format!("bill:{}", allocation.bill_id);
            strategy_entries.push(FinanceEntry {
                entry_id: format!("futures-strategy-pnl:{digest:x}"),
                economic_event_key: key.clone(),
                component: crate::finance::FUTURES_STRATEGY_PNL_COMPONENT.into(),
                allocation_leg: allocation.instance_id.clone(),
                amount: allocation.pnl,
                currency: "USDT".into(),
                instance_id: Some(allocation.instance_id.clone()),
                source_ref: key,
                time,
                reverses_entry_id: None,
            });
        }
        Ok(strategy_entries)
    }

    fn from_events(
        db: &Connection,
        (installation, account): (&str, &str),
        events: Vec<FuturesLifecycleCandidate>,
    ) -> StoreResult<Self> {
        use std::collections::{BTreeMap, BTreeSet};

        let mut lots = BTreeMap::<String, StoredLot>::new();
        let mut fills = BTreeSet::new();
        let mut allocations = BTreeMap::new();
        let invalid = StoreError::Invalid("FUTURES_LIFECYCLE_BATCH_CONFLICT");
        for event in &events {
            for lot in &event.projected_lots {
                if let Some(previous) = lots.get(&lot.lot_id)
                    && (previous.instance_id != lot.instance_id
                        || previous.intent_id != lot.intent_id
                        || previous.fill_id != lot.fill_id
                        || previous.instrument_id != lot.instrument_id
                        || previous.side != lot.side
                        || previous.opened_at != lot.opened_at
                        || lot.remaining_qty > previous.remaining_qty)
                {
                    return Err(invalid);
                }
                lots.insert(lot.lot_id.clone(), lot.clone());
            }
            for fill_id in &event.projected_fill_ids {
                if fill_id.is_empty() || !fills.insert(fill_id.clone()) {
                    return Err(invalid);
                }
            }
            for allocation in &event.strategy_attribution {
                let key = (allocation.bill_id.clone(), allocation.instance_id.clone());
                if allocations.insert(key, allocation.clone()).is_some() {
                    return Err(invalid);
                }
            }
        }
        let strategy_attribution: Vec<_> = allocations.into_values().collect();
        let strategy_entries =
            Self::strategy_entries_sql(db, (installation, account), &strategy_attribution)?;
        Ok(Self {
            events,
            projected_lots: lots.into_values().collect(),
            projected_fill_ids: fills.into_iter().collect(),
            strategy_attribution,
            strategy_entries,
        })
    }
}

/// Address of an original lifecycle bill and its independent public event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesLifecycleAddress {
    pub bill_id: String,
    pub event_at_ms: i64,
}

/// Original lifecycle bill addresses selected by the native collector.
/// The posting timestamp is NOT a public settlement timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesDeliverySource {
    pub instrument_id: String,
    pub side: crate::finance::FuturesPositionSide,
    pub bills: Vec<(String, FuturesEventPriceKind, i64)>,
}

struct FuturesLifecycleBill {
    instrument: String,
    kind: String,
    currency: String,
    posted_at: i64,
    margin_mode: String,
    size: String,
    price: String,
    pnl: String,
    fee: String,
    balance_change: String,
    position_balance_change: String,
    ledger_amount: String,
}

impl FuturesLifecycleBill {
    fn verify(
        &self,
        event_at_ms: i64,
        side: crate::finance::FuturesPositionSide,
    ) -> StoreResult<(FuturesEventPriceKind, Decimal, Decimal)> {
        use crate::finance::FuturesPositionSide as Side;
        let kind = match (self.kind.as_str(), side) {
            ("34:355", _) => FuturesEventPriceKind::DailySettlement,
            ("3:112", Side::Long) | ("3:113", Side::Short) => FuturesEventPriceKind::Delivery,
            _ => return Err(StoreError::Invalid("FUTURES_LIFECYCLE_BILL_KIND_CONFLICT")),
        };
        if self.instrument.is_empty()
            || self.currency != "USDT"
            || self.margin_mode != "cross"
            || event_at_ms <= 0
            || self.posted_at < event_at_ms
        {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_BILL_SCOPE_CONFLICT"));
        }
        let size = exact_optional_decimal(&self.size)?
            .filter(|qty| *qty > Decimal::ZERO)
            .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_SIZE_UNPROVEN"))?;
        let pnl = exact_optional_decimal(&self.pnl)?
            .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_PNL_UNPROVEN"))?;
        if exact_optional_decimal(&self.fee)? != Some(Decimal::ZERO) {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_FEE_UNPROVEN"));
        }
        // For the supported fee-free USDT cross lifecycle, the reported
        // PnL must match the independent account balance movement and its
        // original ledger bill. Position-level balance is monetary, not
        // contract quantity; never substitute it for size or side evidence.
        if exact_optional_decimal(&self.balance_change)? != Some(pnl)
            || exact_optional_decimal(&self.ledger_amount)? != Some(pnl)
            || exact_optional_decimal(&self.position_balance_change)?
                .is_some_and(|change| change != Decimal::ZERO)
        {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_CASH_UNRECONCILED"));
        }
        Ok((kind, size, pnl))
    }
}

impl AccountStore {
    /// Native futures source receipt belongs to the SAME command savepoint as
    /// its bill, accounting entries and history cursor. No second commit.
    pub(crate) fn record_futures_bill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedBillPage,
    ) -> StoreResult<()> {
        if !input
            .rows
            .iter()
            .any(|b| lifecycle_bill(b) || dated_bill(b) || b.futures_source.is_some())
        {
            return Ok(());
        }
        let native: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='finance_installation' AND type='table')",
            [],
            |r| r.get(0),
        )?;
        if !native {
            // Existing stopped-import fixtures retain their classification
            // witness; they cannot accept or claim v9 lifecycle evidence.
            if input.rows.iter().any(|b| b.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_NATIVE_REQUIRED"));
            }
            return Ok(());
        }
        let initialized_at =
            Self::source_capture_state_sql(tx, Some((installation, account)))?.initialized_at;
        for bill in input.rows.iter().filter(|b| b.time >= initialized_at) {
            let Some(source) = bill.futures_source.as_ref() else {
                if lifecycle_bill(bill) || dated_bill(bill) {
                    return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_UNAVAILABLE"));
                }
                continue;
            };
            source.verify(bill)?;
            tx.execute(
                "INSERT INTO futures_bill_sources VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                ON CONFLICT(installation_id,account_key,bill_id) DO NOTHING",
                rusqlite::params![installation, account, bill.bill_id, bill.instrument_id,
                    source.instrument_type, source.margin_mode, source.reported_size,
                    source.reported_price, source.reported_pnl, source.reported_fee,
                    source.reported_balance_change, source.reported_position_balance_change,
                    source.reported_position_balance, source.reported_balance],
            )?;
            let exact: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM futures_bill_sources WHERE
                installation_id=?1 AND account_key=?2 AND bill_id=?3 AND instrument_id=?4
                AND instrument_type=?5 AND margin_mode=?6 AND reported_size=?7
                AND reported_price=?8 AND reported_pnl=?9 AND reported_fee=?10
                AND reported_balance_change=?11 AND reported_position_balance_change=?12
                AND reported_position_balance=?13 AND reported_balance=?14)",
                rusqlite::params![
                    installation,
                    account,
                    bill.bill_id,
                    bill.instrument_id,
                    source.instrument_type,
                    source.margin_mode,
                    source.reported_size,
                    source.reported_price,
                    source.reported_pnl,
                    source.reported_fee,
                    source.reported_balance_change,
                    source.reported_position_balance_change,
                    source.reported_position_balance,
                    source.reported_balance
                ],
                |r| r.get(0),
            )?;
            if !exact {
                return Err(StoreError::Invalid(
                    "IMMUTABLE_FUTURES_BILL_SOURCE_CONFLICT",
                ));
            }
        }
        Ok(())
    }

    /// Resolve a single explicitly addressed lifecycle bill and public event
    /// price in one snapshot. No caller-supplied quantity, cost basis or PnL.
    /// A delayed posting is not proof of the event time: this result remains
    /// a candidate until independent event-time position evidence is bound.
    pub(crate) fn futures_lifecycle_candidate_sql(
        db: &Connection,
        installation: &str,
        account: &str,
        region: FuturesSourceRegion,
        bill_id: &str,
        side: crate::finance::FuturesPositionSide,
        event_at_ms: i64,
    ) -> StoreResult<FuturesLifecycleCandidate> {
        Self::futures_lifecycle_step_sql(
            db,
            (installation, account),
            region,
            &FuturesLifecycleAddress {
                bill_id: bill_id.into(),
                event_at_ms,
            },
            side,
            None,
        )
        .map(|(candidate, _)| candidate)
    }

    /// All reset anchors are derived from the previous calculation, never
    /// accepted as externally supplied lots or written as durable authority.
    pub(crate) fn futures_lifecycle_sequence_sql(
        db: &Connection,
        scope: (&str, &str),
        region: FuturesSourceRegion,
        side: crate::finance::FuturesPositionSide,
        events: &[FuturesLifecycleAddress],
    ) -> StoreResult<FuturesLifecycleBatch> {
        Self::futures_lifecycle_windows_sql(db, scope, region, side, events).map(|(batch, _)| batch)
    }

    fn futures_lifecycle_windows_sql(
        db: &Connection,
        scope: (&str, &str),
        region: FuturesSourceRegion,
        side: crate::finance::FuturesPositionSide,
        events: &[FuturesLifecycleAddress],
    ) -> StoreResult<(FuturesLifecycleBatch, Vec<FuturesHistoryAnchor>)> {
        if events.is_empty() {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_SEQUENCE_EMPTY"));
        }
        let mut results: Vec<FuturesLifecycleCandidate> = Vec::with_capacity(events.len());
        let mut anchors = Vec::with_capacity(events.len());
        for address in events {
            if let Some(previous) = results.last()
                && (previous.event.kind == crate::finance::FuturesLifecycleKind::Delivery
                    || previous.bill_posted_at_ms >= address.event_at_ms
                    || previous.bill_id == address.bill_id)
            {
                return Err(StoreError::Invalid("FUTURES_LIFECYCLE_SEQUENCE_CONFLICT"));
            }
            let (candidate, next) =
                Self::futures_lifecycle_step_sql(db, scope, region, address, side, anchors.last())?;
            if results.last().is_some_and(|previous| {
                previous.event.instrument_id != candidate.event.instrument_id
            }) {
                return Err(StoreError::Invalid("FUTURES_LIFECYCLE_SEQUENCE_CONFLICT"));
            }
            results.push(candidate);
            anchors.push(next);
        }
        Ok((
            FuturesLifecycleBatch::from_events(db, scope, results)?,
            anchors,
        ))
    }

    /// Locate a contract with a pending execution or unapplied lifecycle bill.
    pub(crate) fn pending_futures_delivery_sql(
        db: &Connection,
        (installation, account): (&str, &str),
    ) -> StoreResult<Option<FuturesDeliverySource>> {
        use crate::finance::FuturesPositionSide;
        Self::verify_source_account_sql(db, installation, account)?;
        let lifecycle: Option<(String, String)> = db
            .query_row(
                "SELECT s.instrument_id,b.kind
                 FROM futures_bill_sources s JOIN bills b USING(installation_id,account_key,bill_id)
                 WHERE s.installation_id=?1 AND s.account_key=?2
                 AND b.kind IN ('34:355','3:112','3:113')
                 AND (s.instrument_id GLOB 'BTC-USDT-*' OR s.instrument_id GLOB 'ETH-USDT-*')
                 AND (EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
                     USING(installation_id,account_key,fill_id)
                     WHERE p.installation_id=s.installation_id AND p.account_key=s.account_key
                     AND f.instrument_id=s.instrument_id)
                     OR EXISTS(SELECT 1 FROM position_lots l
                     WHERE l.installation_id=s.installation_id AND l.account_key=s.account_key
                     AND l.instrument_id=s.instrument_id AND l.remaining_qty<>'0'
                     AND NOT EXISTS(SELECT 1 FROM finance_entries e
                     WHERE e.installation_id=s.installation_id AND e.account_key=s.account_key
                     AND e.economic_event_key='bill:'||s.bill_id
                     AND e.component='FUTURES_STRATEGY_PNL')))
                 ORDER BY b.time DESC,b.bill_id DESC LIMIT 1",
                params![installation, account],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((instrument_id, kind)) = lifecycle else {
            return Ok(None);
        };
        let side = match kind.as_str() {
            "3:112" => FuturesPositionSide::Long,
            "3:113" => FuturesPositionSide::Short,
            "34:355" => {
                let first: String = db.query_row(
                    "SELECT fill_id FROM fills WHERE installation_id=?1 AND account_key=?2
                     AND instrument_id=?3 ORDER BY time,fill_id LIMIT 1",
                    params![installation, account, instrument_id],
                    |r| r.get(0),
                )?;
                Self::bind_futures_history_fill_sql(db, installation, account, &first)?.side
            }
            _ => return Err(StoreError::Invalid("FUTURES_LIFECYCLE_BILL_KIND_CONFLICT")),
        };
        let raw = db
            .prepare(
                "SELECT b.bill_id,b.kind,b.time FROM futures_bill_sources s
                 JOIN bills b USING(installation_id,account_key,bill_id)
                 WHERE s.installation_id=?1 AND s.account_key=?2 AND s.instrument_id=?3
                 AND b.kind IN ('34:355','3:112','3:113')
                 ORDER BY b.time,b.bill_id LIMIT 101",
            )?
            .query_map(params![installation, account, instrument_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if raw.len() > 100
            || raw.last().is_none_or(|(_, k, _)| k != &kind)
            || raw.iter().filter(|(_, k, _)| k != "34:355").count() != usize::from(kind != "34:355")
        {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_SEQUENCE_CONFLICT"));
        }
        let bills = raw
            .into_iter()
            .map(|(id, k, at)| {
                let event_kind = if k == "34:355" {
                    FuturesEventPriceKind::DailySettlement
                } else {
                    FuturesEventPriceKind::Delivery
                };
                (id, event_kind, at)
            })
            .collect();
        Ok(Some(FuturesDeliverySource {
            instrument_id,
            side,
            bills,
        }))
    }

    /// Reconcile the original lifecycle events and the covered execution
    /// tail in a single financial transaction, including active resets.
    pub(crate) fn reconcile_futures_delivery_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        region: FuturesSourceRegion,
        side: crate::finance::FuturesPositionSide,
        events: &[FuturesLifecycleAddress],
        evidence: &StrategyValuationEvidence,
    ) -> StoreResult<usize> {
        use crate::finance::{
            FuturesLifecycleKind, FuturesPositionSide, replay_linear_futures_basis,
        };
        let (installation, account) = scope;
        let state = Self::source_capture_state_sql(tx, Some(scope))?;
        let (batch, anchors) =
            Self::futures_lifecycle_windows_sql(tx, scope, region, side, events)?;
        let last = batch
            .events
            .last()
            .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_SEQUENCE_EMPTY"))?;
        let instrument = &last.event.instrument_id;
        let delivered = last.event.kind == FuturesLifecycleKind::Delivery;
        let invalid = || StoreError::Invalid("FUTURES_TERMINAL_POSITION_UNPROVEN");
        if evidence.account_key != account
            || evidence.as_of <= last.bill_posted_at_ms
            || evidence.as_of != evidence.conversion.observed_at
            || evidence.account_nav_source.is_empty()
            || evidence.conversion.source_digest.is_empty()
            || evidence.venue_positions.len() > 256
        {
            return Err(invalid());
        }
        super::captured_fills::futures_history_frontier(&state, evidence.as_of)?;
        let generation = state
            .cursors
            .futures
            .as_ref()
            .ok_or(StoreError::Invalid("FUTURES_HISTORY_COVERAGE_UNPROVEN"))?
            .generation;
        Self::verify_futures_position_snapshot_sql(tx, scope, generation, evidence)?;
        let mut positions = evidence
            .venue_positions
            .iter()
            .filter(|p| p.instrument_id == *instrument);
        let position = positions.next();
        if positions.next().is_some() || position.is_some_and(|p| p.mark_price <= Decimal::ZERO) {
            return Err(invalid());
        }
        let sign = match side {
            FuturesPositionSide::Long => Decimal::ONE,
            FuturesPositionSide::Short => -Decimal::ONE,
        };
        let observed = position.map_or(Decimal::ZERO, |p| p.signed_contracts);
        let mut lots = batch.projected_lots.clone();
        let mut ids = batch.projected_fill_ids.clone();
        let mut entries = batch.strategy_entries.clone();
        let mut reductions = batch
            .events
            .iter()
            .flat_map(|event| event.prior_reductions.iter().cloned())
            .collect::<Vec<_>>();
        if delivered {
            if observed != Decimal::ZERO
                || lots.iter().any(|lot| lot.remaining_qty != Decimal::ZERO)
            {
                return Err(invalid());
            }
        } else {
            let history = Self::futures_basis_history_window_sql(
                tx,
                scope,
                instrument,
                side,
                evidence.as_of,
                anchors.last(),
            )?;
            let replay = replay_linear_futures_basis(&history)?;
            if replay.contracts.checked_mul(sign) != Some(observed) {
                return Err(invalid());
            }
            let (tail_lots, tail_entries) =
                Self::futures_replay_projection_sql(tx, scope, &history, &replay)?;
            Self::merge_futures_lots(&mut lots, tail_lots);
            ids.extend(history.fills.iter().map(|fill| fill.fill_id.clone()));
            entries.extend(tail_entries);
            reductions.extend(replay.reductions);
        }
        ids.sort();
        let fills = tx
            .prepare(
                "SELECT fill_id FROM fills WHERE installation_id=?1 AND account_key=?2
                 AND instrument_id=?3 ORDER BY fill_id",
            )?
            .query_map(params![installation, account, instrument], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if fills != ids {
            return Err(StoreError::Invalid("FUTURES_TERMINAL_HISTORY_UNPROJECTED"));
        }
        let cutoff = if delivered {
            last.bill_posted_at_ms
        } else {
            evidence.as_of
        };
        let later_bill: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bills b
             LEFT JOIN futures_bill_sources s USING(installation_id,account_key,bill_id)
             LEFT JOIN bill_order_sources o USING(installation_id,account_key,bill_id)
             WHERE b.installation_id=?1 AND b.account_key=?2
             AND (s.instrument_id=?3 OR o.instrument_id=?3)
             AND b.time>=?4 AND b.bill_id<>?5)",
            params![installation, account, instrument, cutoff, last.bill_id],
            |row| row.get(0),
        )?;
        if later_bill || !Self::finance_proof_sealed_sql(tx, Some(scope))? {
            return Err(StoreError::Invalid("FUTURES_TERMINAL_SOURCE_CONFLICT"));
        }

        // Derive the committed event prefix from the original immutable
        // strategy journal, then verify every prior lot and fill ACK against it.
        let mut committed = 0;
        for event in &batch.events {
            let posted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM finance_entries WHERE installation_id=?1
                 AND account_key=?2 AND economic_event_key=?3 AND component='FUTURES_STRATEGY_PNL')",
                params![installation, account, format!("bill:{}", event.bill_id)],
                |r| r.get(0),
            )?;
            if !posted {
                break;
            }
            committed += 1;
        }
        let previous =
            FuturesLifecycleBatch::from_events(tx, scope, batch.events[..committed].to_vec())?;
        let mut prior_lots = previous.projected_lots;
        let mut prior_entries = previous.strategy_entries;
        let mut prior_ids = previous.projected_fill_ids;
        if !(delivered && committed == batch.events.len()) {
            let fence = batch
                .events
                .get(committed)
                .map_or(evidence.as_of, |event| event.event.event_at);
            let history = Self::futures_basis_history_window_sql(
                tx,
                scope,
                instrument,
                side,
                fence,
                committed.checked_sub(1).map(|i| &anchors[i]),
            )?;
            let (prefix_lots, prefix_entries, prefix_ids) =
                Self::futures_acknowledged_prefix_sql(tx, scope, &history)?;
            Self::merge_futures_lots(&mut prior_lots, prefix_lots);
            prior_entries.extend(prefix_entries);
            prior_ids.extend(prefix_ids);
        }
        prior_ids.sort();
        let acknowledged = tx
            .prepare(
                "SELECT f.fill_id FROM fills f WHERE f.installation_id=?1 AND f.account_key=?2
                 AND f.instrument_id=?3 AND NOT EXISTS(SELECT 1 FROM fill_projection_pending p
                 WHERE p.installation_id=f.installation_id AND p.account_key=f.account_key
                 AND p.fill_id=f.fill_id) ORDER BY f.fill_id",
            )?
            .query_map(params![installation, account, instrument], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if acknowledged != prior_ids
            || Self::futures_stored_lots_sql(tx, scope, instrument)? != prior_lots
        {
            return Err(StoreError::Invalid("FUTURES_TERMINAL_LOT_CONFLICT"));
        }
        Self::commit_futures_projection_sql(
            tx,
            scope,
            &lots,
            &ids,
            &entries,
            &prior_entries,
            &evidence.conversion,
        )?;
        for reduction in &reductions {
            if acknowledged.binary_search(&reduction.fill_id).is_err() {
                Self::record_reduce_allocation_sql(
                    tx,
                    scope,
                    &reduction.fill_id,
                    &reduction.lot_reductions,
                )?;
            }
        }
        Ok(ids.len() - acknowledged.len())
    }

    fn merge_futures_lots(lots: &mut Vec<StoredLot>, tail: Vec<StoredLot>) {
        let mut by_id = std::mem::take(lots)
            .into_iter()
            .map(|lot| (lot.lot_id.clone(), lot))
            .collect::<std::collections::BTreeMap<_, _>>();
        by_id.extend(tail.into_iter().map(|lot| (lot.lot_id.clone(), lot)));
        *lots = by_id.into_values().collect();
    }

    fn verify_futures_position_snapshot_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        generation: i64,
        evidence: &StrategyValuationEvidence,
    ) -> StoreResult<()> {
        let snapshot_matches: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM source_cursors c JOIN nav_points n
             USING(installation_id,account_key)
             WHERE c.installation_id=?1 AND c.account_key=?2
             AND c.source='account_snapshot' AND c.stream_partition='account'
             AND c.generation=?3 AND c.watermark=?4 AND c.cursor='' AND c.coverage_gaps=''
             AND n.scope_id='account' AND n.currency='USD' AND n.coverage='COMPLETE'
             AND n.time=?4 AND n.mark_source=?5)
             AND NOT EXISTS(SELECT 1 FROM source_cursors c
             WHERE c.installation_id=?1 AND c.account_key=?2
             AND c.source='account_snapshot' AND c.stream_partition='account'
             AND c.watermark>?4)",
            params![
                installation,
                account,
                generation,
                evidence.as_of,
                evidence.account_nav_source
            ],
            |row| row.get(0),
        )?;
        if !snapshot_matches {
            return Err(StoreError::Invalid("FUTURES_POSITION_SNAPSHOT_UNPROVEN"));
        }
        Ok(())
    }

    fn futures_stored_lots_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        instrument: &str,
    ) -> StoreResult<Vec<StoredLot>> {
        let mut statement = db.prepare(
            "SELECT lot_id,instance_id,intent_id,fill_id,instrument_id,side,
                        remaining_qty,cost,opened_at
                 FROM position_lots WHERE installation_id=?1 AND account_key=?2
                 AND instrument_id=?3 ORDER BY lot_id",
        )?;
        statement
            .query_map(params![installation, account, instrument], |row| {
                Ok((
                    StoredLot {
                        lot_id: row.get(0)?,
                        instance_id: row.get(1)?,
                        intent_id: row.get(2)?,
                        fill_id: row.get(3)?,
                        instrument_id: row.get(4)?,
                        side: row.get(5)?,
                        remaining_qty: Decimal::ZERO,
                        cost: Decimal::ZERO,
                        opened_at: row.get(8)?,
                    },
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?
            .map(|row| {
                let (mut lot, qty, cost) = row?;
                lot.remaining_qty = exact_optional_decimal(&qty)?
                    .ok_or(StoreError::Invalid("FUTURES_TERMINAL_LOT_CONFLICT"))?;
                lot.cost = exact_optional_decimal(&cost)?
                    .ok_or(StoreError::Invalid("FUTURES_TERMINAL_LOT_CONFLICT"))?;
                Ok(lot)
            })
            .collect::<StoreResult<Vec<_>>>()
    }

    fn verify_futures_fill_cash_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        bound: &crate::finance::FuturesHistoricalFill,
    ) -> StoreResult<()> {
        use crate::finance::FuturesHistoricalEffect;
        let (fee, reported, posted): (String, String, i64) = db.query_row(
            "SELECT f.fee,s.reported_fee,b.time FROM fills f
             JOIN futures_fill_sources v USING(installation_id,account_key,fill_id)
             JOIN futures_bill_sources s ON s.installation_id=v.installation_id
             AND s.account_key=v.account_key AND s.bill_id=v.bill_id
             JOIN bills b ON b.installation_id=s.installation_id
             AND b.account_key=s.account_key AND b.bill_id=s.bill_id
             WHERE f.installation_id=?1 AND f.account_key=?2 AND f.fill_id=?3",
            params![installation, account, bound.fill_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let fee = decimal(fee)?;
        if posted < bound.at_ms || exact_optional_decimal(&reported)? != Some(fee) {
            return Err(StoreError::Invalid("FUTURES_ACTIVE_FEE_CONFLICT"));
        }
        let key = format!("bill:{}", bound.bill_id);
        let rows = db
            .prepare(
                "SELECT amount,currency,instance_id,allocation_leg,reverses_entry_id,
                 EXISTS(SELECT 1 FROM finance_entries r WHERE r.installation_id=e.installation_id
                 AND r.account_key=e.account_key AND r.reverses_entry_id=e.entry_id)
                 FROM finance_entries e WHERE installation_id=?1 AND account_key=?2
                 AND economic_event_key=?3 AND component='FEE'",
            )?
            .query_map(params![installation, account, key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if fee == Decimal::ZERO {
            if !rows.is_empty() {
                return Err(StoreError::Invalid("FUTURES_ACTIVE_FEE_CONFLICT"));
            }
        } else if rows.len() != 1
            || decimal(rows[0].0.clone())? != fee
            || rows[0].1 != "USDT"
            || rows[0].2.as_deref() != Some(bound.instance_id.as_str())
            || rows[0].3 != "account"
            || rows[0].4.is_some()
            || rows[0].5
        {
            return Err(StoreError::Invalid("FUTURES_ACTIVE_FEE_CONFLICT"));
        }
        let pnl = match bound.effect {
            FuturesHistoricalEffect::Open => Decimal::ZERO,
            FuturesHistoricalEffect::Reduce { reported_venue_pnl } => reported_venue_pnl,
        };
        Self::verify_futures_cash_sql(db, installation, account, &bound.bill_id, pnl)
    }

    fn stored_futures_lot_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        lot: &crate::finance::PositionLot,
        side: crate::finance::FuturesPositionSide,
        remaining_qty: Decimal,
        cost: Decimal,
    ) -> StoreResult<StoredLot> {
        use crate::finance::FuturesPositionSide;
        let fill_id = lot
            .lot_id
            .strip_prefix("lot:")
            .ok_or(StoreError::Invalid("FUTURES_PROJECTION_LOT_ID_INVALID"))?;
        let intent_id: String = db
            .query_row(
                "SELECT f.intent_id FROM fills f
                 JOIN intents i USING(installation_id,account_key,intent_id)
                 JOIN decisions d USING(installation_id,account_key,decision_id)
                 WHERE f.installation_id=?1 AND f.account_key=?2 AND f.fill_id=?3
                 AND f.instrument_id=?4 AND f.time=?5 AND d.instance_id=?6",
                params![
                    installation,
                    account,
                    fill_id,
                    lot.instrument_id,
                    lot.opened_at,
                    lot.instance_id
                ],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::Invalid("FUTURES_PROJECTION_LOT_SOURCE_MISSING"))?;
        Ok(StoredLot {
            lot_id: lot.lot_id.clone(),
            instance_id: lot.instance_id.clone(),
            intent_id: Some(intent_id),
            fill_id: Some(fill_id.into()),
            instrument_id: lot.instrument_id.clone(),
            side: match side {
                FuturesPositionSide::Long => "long".into(),
                FuturesPositionSide::Short => "short".into(),
            },
            remaining_qty,
            cost,
            opened_at: lot.opened_at,
        })
    }

    fn futures_replay_projection_sql(
        db: &Connection,
        scope: (&str, &str),
        history: &crate::finance::FuturesBasisHistory,
        replay: &crate::finance::FuturesBasisReplay,
    ) -> StoreResult<(Vec<StoredLot>, Vec<FinanceEntry>)> {
        for fill in &history.fills {
            Self::verify_futures_fill_cash_sql(db, scope, fill)?;
        }
        let mut lots = Vec::new();
        for lot in replay.closed_lots.iter().chain(&replay.lots) {
            lots.push(Self::stored_futures_lot_sql(
                db,
                scope,
                lot,
                history.side,
                lot.signed_qty.abs(),
                lot.unit_cost,
            )?);
        }
        lots.sort_by(|a, b| a.lot_id.cmp(&b.lot_id));
        let attribution = replay
            .reductions
            .iter()
            .map(|r| crate::finance::FuturesStrategyAttribution {
                bill_id: r.bill_id.clone(),
                instance_id: r.instance_id.clone(),
                pnl: r.strategy_pnl,
            })
            .collect::<Vec<_>>();
        let entries = FuturesLifecycleBatch::strategy_entries_sql(db, scope, &attribution)?;
        Ok((lots, entries))
    }

    // Only the chronological, already acknowledged prefix is eligible.
    // Reconstruct its original lots and strategy entries instead of trusting
    // mutable quantities or an externally supplied basis.
    fn futures_acknowledged_prefix_sql(
        db: &Connection,
        scope: (&str, &str),
        history: &crate::finance::FuturesBasisHistory,
    ) -> StoreResult<(Vec<StoredLot>, Vec<FinanceEntry>, Vec<String>)> {
        let ids = db
            .prepare(
                "SELECT f.fill_id FROM fills f WHERE f.installation_id=?1 AND f.account_key=?2
                 AND f.instrument_id=?3 AND f.time>?4 AND f.time<?5
                 AND NOT EXISTS(SELECT 1 FROM fill_projection_pending p
                 WHERE p.installation_id=f.installation_id AND p.account_key=f.account_key
                 AND p.fill_id=f.fill_id) ORDER BY f.time,f.fill_id",
            )?
            .query_map(
                params![
                    scope.0,
                    scope.1,
                    history.instrument_id,
                    history.anchor_at_ms,
                    history.event_at_ms
                ],
                |r| r.get::<_, String>(0),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        if ids.len() > history.fills.len()
            || ids
                .iter()
                .zip(&history.fills)
                .any(|(id, f)| id != &f.fill_id)
        {
            return Err(StoreError::Invalid("FUTURES_ACTIVE_PREFIX_CONFLICT"));
        }
        let mut prefix = history.clone();
        prefix.fills.truncate(ids.len());
        let replay = crate::finance::replay_linear_futures_basis(&prefix)?;
        let (lots, entries) = Self::futures_replay_projection_sql(db, scope, &prefix, &replay)?;
        Ok((lots, entries, ids))
    }

    fn futures_strategy_entry_sql(
        db: &Connection,
        scope: (&str, &str),
        entry: &FinanceEntry,
        component: &str,
    ) -> StoreResult<Option<FinanceEntry>> {
        let row = db
            .query_row(
                "SELECT entry_id,amount,currency,instance_id,source_ref,time,reverses_entry_id
                 FROM finance_entries WHERE installation_id=?1 AND account_key=?2
                 AND economic_event_key=?3 AND component=?4 AND allocation_leg=?5",
                params![
                    scope.0,
                    scope.1,
                    entry.economic_event_key,
                    component,
                    entry.allocation_leg
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, Option<String>>(6)?,
                    ))
                },
            )
            .optional()?;
        row.map(
            |(entry_id, amount, currency, instance_id, source_ref, time, reverses_entry_id)| {
                Ok(FinanceEntry {
                    entry_id,
                    economic_event_key: entry.economic_event_key.clone(),
                    component: component.into(),
                    allocation_leg: entry.allocation_leg.clone(),
                    amount: decimal(amount)?,
                    currency,
                    instance_id,
                    source_ref,
                    time,
                    reverses_entry_id,
                })
            },
        )
        .transpose()
    }

    // Use the original conversion of already posted strategy losses. A
    // later capture's FX quote must not rewrite an immutable financial row.
    fn reconcile_futures_strategy_entries_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        entries: &[FinanceEntry],
        prior: &[FinanceEntry],
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let invalid = || StoreError::Invalid("FUTURES_STRATEGY_JOURNAL_CONFLICT");
        let key = |entry: &FinanceEntry| {
            (
                entry.economic_event_key.clone(),
                entry.allocation_leg.clone(),
            )
        };
        let expected = entries
            .iter()
            .map(|entry| (key(entry), entry))
            .collect::<std::collections::BTreeMap<_, _>>();
        let previous = prior
            .iter()
            .map(|entry| (key(entry), entry))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut new_rows = Vec::new();
        if expected.len() != entries.len()
            || previous.len() != prior.len()
            || previous
                .iter()
                .any(|(id, entry)| expected.get(id) != Some(entry))
        {
            return Err(invalid());
        }
        for entry in entries {
            let existing = Self::futures_strategy_entry_sql(tx, scope, entry, &entry.component)?;
            let loss = Self::futures_strategy_entry_sql(
                tx,
                scope,
                entry,
                crate::finance::FUTURES_STRATEGY_LOSS_COMPONENT,
            )?;
            if previous.contains_key(&key(entry)) {
                if existing.as_ref() != Some(entry) {
                    return Err(invalid());
                }
                if entry.amount < Decimal::ZERO {
                    let loss = loss.ok_or_else(invalid)?;
                    let prefix = format!("{}|fx:", entry.source_ref);
                    let (source, at) = loss
                        .source_ref
                        .strip_prefix(&prefix)
                        .and_then(|s| s.rsplit_once("|at:"))
                        .ok_or_else(invalid)?;
                    let (digest, rate) = source.rsplit_once("|rate:").ok_or_else(invalid)?;
                    let original = UsdConversionEvidence {
                        observed_at: at.parse().map_err(|_| invalid())?,
                        source_digest: digest.into(),
                        usd_per_currency: std::collections::BTreeMap::from([(
                            "USDT".into(),
                            Decimal::from_str_exact(rate).map_err(|_| invalid())?,
                        )]),
                    };
                    if crate::finance::futures_strategy_loss_candidate(entry, &original)?
                        != Some(loss)
                    {
                        return Err(invalid());
                    }
                } else if loss.is_some() {
                    return Err(invalid());
                }
            } else {
                if existing.is_some() || loss.is_some() {
                    return Err(invalid());
                }
                new_rows.push(entry.clone());
                if let Some(loss) = crate::finance::futures_strategy_loss_candidate(entry, fx)? {
                    new_rows.push(loss);
                }
            }
        }
        Self::record_reconciled_futures_strategy_entries_sql(tx, scope, &new_rows)
    }

    /// The common commit of a source-verified position projection. Both
    /// active and terminal callers use the same atomic journal/lot/ACK path.
    fn commit_futures_projection_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        lots: &[StoredLot],
        fills: &[String],
        entries: &[FinanceEntry],
        prior: &[FinanceEntry],
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let before = Self::finance_rowid_sql(tx, Some(scope))?;
        Self::reconcile_futures_strategy_entries_sql(tx, scope, entries, prior, fx)?;
        Self::record_position_lots_sql(tx, Some(scope), lots)?;
        Self::acknowledge_projected_fills_sql(tx, Some(scope), fills)?;
        Self::advance_finance_provenance_sql(tx, Some(scope), before)
    }

    /// Before the first lifecycle reset, reconcile owned openings and
    /// reductions using the same lot and strategy-only financial journal.
    /// Daily resets require the separately sourced lifecycle event.
    pub(crate) fn reconcile_futures_active_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        evidence: &StrategyValuationEvidence,
    ) -> StoreResult<usize> {
        use crate::finance::{
            FuturesHistoricalEffect, FuturesPositionSide, replay_linear_futures_basis,
        };
        let (installation, account) = scope;
        let state = Self::source_capture_state_sql(tx, Some(scope))?;
        let invalid = || StoreError::Invalid("FUTURES_ACTIVE_POSITION_UNPROVEN");
        if evidence.account_key != account
            || evidence.as_of != evidence.conversion.observed_at
            || evidence.account_nav_source.is_empty()
            || evidence.conversion.source_digest.is_empty()
            || evidence.venue_positions.len() > 256
        {
            return Err(invalid());
        }
        super::captured_fills::futures_history_frontier(&state, evidence.as_of)?;
        let generation = state
            .cursors
            .futures
            .as_ref()
            .ok_or_else(invalid)?
            .generation;
        Self::verify_futures_position_snapshot_sql(tx, scope, generation, evidence)?;
        if !Self::finance_proof_sealed_sql(tx, Some(scope))? {
            return Err(invalid());
        }
        let instruments = tx
            .prepare(
                "SELECT DISTINCT f.instrument_id FROM fill_projection_pending p JOIN fills f
                 USING(installation_id,account_key,fill_id)
                 WHERE p.installation_id=?1 AND p.account_key=?2
                 AND (f.instrument_id GLOB '*-[0-9][0-9][0-9][0-9][0-9][0-9]'
                 OR EXISTS(SELECT 1 FROM futures_fill_sources s WHERE s.installation_id=f.installation_id
                 AND s.account_key=f.account_key AND s.fill_id=f.fill_id))
                 ORDER BY f.instrument_id LIMIT 257",
            )?
            .query_map(params![installation, account], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if instruments.is_empty() {
            if Self::pending_futures_projection_sql(tx, installation, account)? {
                return Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"));
            }
            return Ok(0);
        }
        if instruments.len() > 256 {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"));
        }
        let mut count = 0;
        for instrument in instruments {
            let mut observed = evidence
                .venue_positions
                .iter()
                .filter(|p| p.instrument_id == instrument);
            let position = observed.next();
            if observed.next().is_some() || position.is_some_and(|p| p.mark_price <= Decimal::ZERO)
            {
                return Err(invalid());
            }
            let first: String = tx.query_row(
                "SELECT fill_id FROM fills WHERE installation_id=?1 AND account_key=?2
                 AND instrument_id=?3 ORDER BY time,fill_id LIMIT 1",
                params![installation, account, instrument],
                |r| r.get(0),
            )?;
            let first = Self::bind_futures_history_fill_sql(tx, installation, account, &first)?;
            if first.effect != FuturesHistoricalEffect::Open {
                return Err(invalid());
            }
            let side = first.side;
            let signed = match side {
                FuturesPositionSide::Long => Decimal::ONE,
                FuturesPositionSide::Short => -Decimal::ONE,
            };
            let observed_qty = position.map_or(Decimal::ZERO, |p| p.signed_contracts);
            let (lifecycle, later): (bool, Option<i64>) = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM futures_bill_sources s JOIN bills b
                 USING(installation_id,account_key,bill_id)
                 WHERE s.installation_id=?1 AND s.account_key=?2 AND s.instrument_id=?3
                 AND b.kind IN ('34:355','3:112','3:113')),
                 (SELECT MIN(b.time) FROM futures_bill_sources s JOIN bills b
                 USING(installation_id,account_key,bill_id)
                 WHERE s.installation_id=?1 AND s.account_key=?2 AND s.instrument_id=?3
                 AND b.time>=?4)",
                params![installation, account, instrument, evidence.as_of],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if lifecycle {
                return Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"));
            }
            if let Some(bill_at_ms) = later {
                return Err(StoreError::FuturesBillCutoff(
                    crate::FuturesBillCutoffEvidence {
                        bill_at_ms,
                        snapshot_cutoff_ms: evidence.as_of,
                    },
                ));
            }
            let history = Self::futures_basis_history_window_sql(
                tx,
                scope,
                &instrument,
                side,
                evidence.as_of,
                None,
            )?;
            let replay = replay_linear_futures_basis(&history)?;
            let ids = tx
                .prepare(
                    "SELECT fill_id FROM fills WHERE installation_id=?1 AND account_key=?2
                     AND instrument_id=?3 ORDER BY fill_id",
                )?
                .query_map(params![installation, account, instrument], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut replay_ids = history
                .fills
                .iter()
                .map(|f| f.fill_id.clone())
                .collect::<Vec<_>>();
            replay_ids.sort();
            if replay.contracts.checked_mul(signed) != Some(observed_qty) || ids != replay_ids {
                return Err(invalid());
            }
            let existing = Self::futures_stored_lots_sql(tx, scope, &instrument)?;
            let (prior_lots, prior, prefix) =
                Self::futures_acknowledged_prefix_sql(tx, scope, &history)?;
            if prior_lots != existing {
                return Err(StoreError::Invalid("FUTURES_ACTIVE_LOT_CONFLICT"));
            }
            let (lots, entries) =
                Self::futures_replay_projection_sql(tx, scope, &history, &replay)?;
            Self::commit_futures_projection_sql(
                tx,
                scope,
                &lots,
                &ids,
                &entries,
                &prior,
                &evidence.conversion,
            )?;
            let new_fills = history.fills[prefix.len()..]
                .iter()
                .map(|fill| fill.fill_id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            for reduction in &replay.reductions {
                if new_fills.contains(reduction.fill_id.as_str()) {
                    Self::record_reduce_allocation_sql(
                        tx,
                        scope,
                        &reduction.fill_id,
                        &reduction.lot_reductions,
                    )?;
                }
            }
            count += ids.len() - prefix.len();
        }
        Ok(count)
    }

    fn futures_lifecycle_step_sql(
        db: &Connection,
        (installation, account): (&str, &str),
        region: FuturesSourceRegion,
        address: &FuturesLifecycleAddress,
        side: crate::finance::FuturesPositionSide,
        reset: Option<&FuturesHistoryAnchor>,
    ) -> StoreResult<(FuturesLifecycleCandidate, FuturesHistoryAnchor)> {
        let bill_id = address.bill_id.as_str();
        let event_at_ms = address.event_at_ms;
        use crate::finance::{
            FuturesLifecycleKind, FuturesPositionSide, LinearFuturesLifecycle,
            project_linear_futures_lifecycle, replay_linear_futures_basis,
        };
        Self::verify_source_account_sql(db, installation, account)?;
        let bill = db
            .query_row(
                "SELECT s.instrument_id,b.kind,b.currency,b.time,s.margin_mode,
                        s.reported_size,s.reported_price,s.reported_pnl,s.reported_fee,
                        s.reported_balance_change,s.reported_position_balance_change,b.amount
                 FROM futures_bill_sources s JOIN bills b USING(installation_id,account_key,bill_id)
                 WHERE s.installation_id=?1 AND s.account_key=?2 AND s.bill_id=?3",
                params![installation, account, bill_id],
                |r| {
                    Ok(FuturesLifecycleBill {
                        instrument: r.get(0)?,
                        kind: r.get(1)?,
                        currency: r.get(2)?,
                        posted_at: r.get(3)?,
                        margin_mode: r.get(4)?,
                        size: r.get(5)?,
                        price: r.get(6)?,
                        pnl: r.get(7)?,
                        fee: r.get(8)?,
                        balance_change: r.get(9)?,
                        position_balance_change: r.get(10)?,
                        ledger_amount: r.get(11)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_BILL_UNAVAILABLE"))?;
        let (kind, contracts, reported_pnl) = bill.verify(event_at_ms, side)?;
        let price_source = Self::futures_event_price_sql(
            db,
            installation,
            account,
            region,
            &bill.instrument,
            kind,
            event_at_ms,
        )?;
        let reported_price = exact_optional_decimal(&bill.price)?;
        if reported_price.is_some_and(|price| price != price_source.price)
            || (kind == FuturesEventPriceKind::Delivery && reported_price.is_none())
        {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_PRICE_CONFLICT"));
        }
        // Both streams must cover the later posting as well as the event.
        // Reject intervening executions and other instrument bills rather
        // than guessing which position the balance update describes.
        let state = Self::source_capture_state_sql(db, Some((installation, account)))?;
        super::captured_fills::futures_history_frontier(&state, bill.posted_at)?;
        let ambiguous: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM fills WHERE installation_id=?1 AND account_key=?2
                 AND instrument_id=?3 AND time BETWEEN ?4 AND ?5)
             OR EXISTS(SELECT 1 FROM bills b
                 LEFT JOIN futures_bill_sources s USING(installation_id,account_key,bill_id)
                 LEFT JOIN bill_order_sources o USING(installation_id,account_key,bill_id)
                 WHERE b.installation_id=?1 AND b.account_key=?2
                 AND (s.instrument_id=?3 OR o.instrument_id=?3)
                 AND b.time BETWEEN ?4 AND ?5 AND b.bill_id<>?6)",
            params![
                installation,
                account,
                bill.instrument,
                event_at_ms,
                bill.posted_at,
                bill_id
            ],
            |r| r.get(0),
        )?;
        if ambiguous {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_EVENT_AMBIGUOUS"));
        }
        let history = Self::futures_basis_history_window_sql(
            db,
            (installation, account),
            &bill.instrument,
            side,
            event_at_ms,
            reset,
        )?;
        let replay = replay_linear_futures_basis(&history)?;
        // Daily settlement bills carry no long/short identity. A two-sided
        // position cannot be assigned by matching the PnL or quantity.
        if kind == FuturesEventPriceKind::DailySettlement {
            let other_side = match side {
                FuturesPositionSide::Long => FuturesPositionSide::Short,
                FuturesPositionSide::Short => FuturesPositionSide::Long,
            };
            let other_reset = reset.map(|r| FuturesHistoryAnchor {
                at_ms: r.at_ms,
                previous_bill_id: r.previous_bill_id.clone(),
                contract_value: r.contract_value,
                lots: Vec::new(),
            });
            let other = Self::futures_basis_history_window_sql(
                db,
                (installation, account),
                &bill.instrument,
                other_side,
                event_at_ms,
                other_reset.as_ref(),
            )?;
            if replay_linear_futures_basis(&other)?.contracts != Decimal::ZERO {
                return Err(StoreError::Invalid("FUTURES_LIFECYCLE_SIDE_AMBIGUOUS"));
            }
            if !other.fills.is_empty() {
                return Err(StoreError::Invalid(
                    "FUTURES_LIFECYCLE_OPPOSITE_HISTORY_UNPROJECTED",
                ));
            }
        }
        if replay.contracts != contracts {
            return Err(StoreError::Invalid("FUTURES_LIFECYCLE_QUANTITY_MISMATCH"));
        }
        let event = LinearFuturesLifecycle {
            kind: match kind {
                FuturesEventPriceKind::DailySettlement => FuturesLifecycleKind::DailySettlement,
                FuturesEventPriceKind::Delivery => FuturesLifecycleKind::Delivery,
            },
            instrument_id: bill.instrument,
            side,
            event_at: event_at_ms,
            contract_value: history.contract_value,
            contracts,
            settlement_price: price_source.price,
            reported_pnl,
        };
        let projection = project_linear_futures_lifecycle(&replay.lots, &event, &replay.basis)?;
        // Cash was already recorded by the original bill ingress. A
        // calculation may not create another account cash event.
        Self::verify_futures_cash_sql(db, installation, account, bill_id, reported_pnl)?;
        for fill in &history.fills {
            Self::verify_futures_fill_cash_sql(db, (installation, account), fill)?;
        }
        let strategy_attribution =
            crate::finance::futures_strategy_attribution(bill_id, &replay.reductions, &projection)?;
        // Prepare the exact native lot shape from the verified original
        // opening fills, including lots exhausted before the lifecycle event.
        // No caller-supplied owner or intent may enter this projection.
        let mut projected_lots = Vec::new();
        for lot in replay.closed_lots.iter().chain(&replay.lots) {
            let (remaining_qty, cost) = if lot.signed_qty == Decimal::ZERO {
                (Decimal::ZERO, lot.unit_cost)
            } else {
                let projected = projection
                    .lots
                    .iter()
                    .find(|row| row.lot_id == lot.lot_id)
                    .ok_or(StoreError::Invalid("FUTURES_PROJECTION_LOT_MISSING"))?;
                (projected.remaining_signed_qty.abs(), projected.unit_cost)
            };
            projected_lots.push(Self::stored_futures_lot_sql(
                db,
                (installation, account),
                lot,
                side,
                remaining_qty,
                cost,
            )?);
        }
        projected_lots.sort_by(|a, b| a.lot_id.cmp(&b.lot_id));
        let projected_fill_ids = history
            .fills
            .iter()
            .map(|fill| fill.fill_id.clone())
            .collect();
        // E6 already reconciled the entire side. Preserve original lot IDs,
        // owners and opening times; only the proven daily reset cost changes.
        let lots = if event.kind == FuturesLifecycleKind::DailySettlement {
            replay
                .lots
                .into_iter()
                .map(|mut lot| {
                    lot.unit_cost = event.settlement_price;
                    lot
                })
                .collect()
        } else {
            Vec::new()
        };
        let next = FuturesHistoryAnchor {
            at_ms: event_at_ms,
            previous_bill_id: Some(bill_id.into()),
            contract_value: Some(history.contract_value),
            lots,
        };
        Ok((
            FuturesLifecycleCandidate {
                bill_id: bill_id.into(),
                bill_posted_at_ms: bill.posted_at,
                event,
                price_source,
                projection,
                prior_reductions: replay.reductions,
                strategy_attribution,
                projected_lots,
                projected_fill_ids,
            },
            next,
        ))
    }

    /// Verify the original account cash leg without relying on a strategy
    /// attribution or on the aggregate money total. Zero is not a missing
    /// nonzero event. Previously misattributed immutable rows fail closed.
    fn verify_futures_cash_sql(
        db: &Connection,
        installation: &str,
        account: &str,
        bill_id: &str,
        expected: Decimal,
    ) -> StoreResult<()> {
        let key = format!("bill:{bill_id}");
        let mut stmt = db.prepare(
            "SELECT e.amount,e.currency,e.instance_id,e.source_ref,e.time,b.time,
                    e.allocation_leg,e.reverses_entry_id,
                    EXISTS(SELECT 1 FROM finance_entries correction
                        WHERE correction.installation_id=e.installation_id
                        AND correction.account_key=e.account_key
                        AND correction.reverses_entry_id=e.entry_id)
             FROM finance_entries e JOIN bills b
               ON b.installation_id=e.installation_id AND b.account_key=e.account_key
             WHERE e.installation_id=?1 AND e.account_key=?2 AND b.bill_id=?3
             AND e.economic_event_key=?4 AND e.component='REALIZED_PNL'",
        )?;
        let mut rows = stmt.query(params![installation, account, bill_id, key])?;
        if expected == Decimal::ZERO {
            if rows.next()?.is_none() {
                return Ok(());
            }
            return Err(StoreError::Invalid("FUTURES_CASH_EVENT_CONFLICT"));
        }
        let row = rows
            .next()?
            .ok_or(StoreError::Invalid("FUTURES_CASH_EVENT_MISSING"))?;
        let amount: String = row.get(0)?;
        let currency: String = row.get(1)?;
        let instance: Option<String> = row.get(2)?;
        let source: String = row.get(3)?;
        let time: i64 = row.get(4)?;
        let bill_time: i64 = row.get(5)?;
        let leg: String = row.get(6)?;
        let reversal: Option<String> = row.get(7)?;
        let reversed: bool = row.get(8)?;
        if exact_optional_decimal(&amount)? != Some(expected)
            || currency != "USDT"
            || instance.is_some()
            || source != key
            || time != bill_time
            || leg != "account"
            || reversal.is_some()
            || reversed
            || rows.next()?.is_some()
        {
            return Err(StoreError::Invalid("FUTURES_CASH_EVENT_CONFLICT"));
        }
        Ok(())
    }

    pub fn ingest_captured_bills(
        &mut self,
        input: &CapturedBillPage,
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let page = Self::bind_captured_bills_sql(&self.connection, None, input)?;
        self.ingest_page_with_usd(&page, fx)
    }
    pub(crate) fn bind_captured_bills_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        input: &CapturedBillPage,
    ) -> StoreResult<IngestPage> {
        if input.rows.len() > 100 {
            return Err(StoreError::Invalid("BILL_HISTORY_PAGE_TOO_LARGE"));
        }
        if input.cursor.source != "bills" || input.cursor.stream_partition != "account" {
            return Err(StoreError::Invalid("SOURCE_CAPTURE_CURSOR_MISMATCH"));
        }
        let initialized_at = Self::source_capture_state_sql(db, scope)?.initialized_at;
        let mut page = IngestPage {
            cursor: Some(input.cursor.clone()),
            ..Default::default()
        };
        for b in &input.rows {
            let time = b.time;
            if time < initialized_at {
                continue;
            }
            let key = format!("bill:{}", b.bill_id);
            if !b.order_id.is_empty() && b.order_id != "0" && !b.instrument_id.is_empty() {
                page.bill_order_sources.push(BillOrderSource {
                    bill_id: b.bill_id.clone(),
                    instrument_id: b.instrument_id.clone(),
                    exchange_order_id: b.order_id.clone(),
                    trade_id: b.trade_id.clone(),
                });
            }
            let product =
                Self::source_product_order_owner_sql(db, scope, &b.client_order_id, &b.order_id)?;
            // A missing fee is not an explicit zero fee. Preserve a reported
            // zero for managed cash sales in the same canonical fee ledger.
            let stop = if product.is_none()
                && b.bill_type == "2"
                && b.bill_sub_type == "2"
                && crate::finance::CashSpotPair::parse(&b.instrument_id).is_some()
                && !b.order_id.is_empty()
                && b.order_id != "0"
            {
                match scope {
                    Some(scope) => Self::cash_stop_source_owner_sql(
                        db,
                        scope,
                        &b.instrument_id,
                        &b.client_order_id,
                        &b.order_id,
                        time,
                    )?,
                    None => None,
                }
            } else {
                None
            };
            let cash_sale =
                stop.is_some() || matches!(&product, Some(TradeIntentReadback::CashSpotSale(_)));
            let explicit_zero_sale_fee = cash_sale && b.fee == Some(Decimal::ZERO);
            let (owner, cash_owner) = match product {
                Some(TradeIntentReadback::Contract(intent)) => (Some(*intent), None),
                Some(TradeIntentReadback::CashSpotSale(intent)) => {
                    let (installation, account) =
                        scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?;
                    if intent.instrument_id != b.instrument_id
                        || b.order_id.is_empty()
                        || b.order_id == "0"
                        || b.bill_type != "2"
                        || b.pnl.is_some_and(|pnl| pnl != Decimal::ZERO)
                    {
                        return Err(StoreError::Invalid("SPOT_MANAGED_BILL_IDENTITY_INVALID"));
                    }
                    let posted: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM intents i JOIN risk_receipts r
                         USING(installation_id,account_key,intent_id)
                         WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
                         AND i.begin_post_at>0 AND i.begin_post_at<=?4
                         AND r.plan_hash=i.plan_hash AND r.reservation_key='local:'||i.intent_id)",
                        params![installation, account, intent.intent_id, time],
                        |r| r.get(0),
                    )?;
                    if !posted {
                        return Err(StoreError::Invalid("SPOT_MANAGED_BILL_POST_UNPROVEN"));
                    }
                    (None, Some("manual".into()))
                }
                Some(TradeIntentReadback::CashSpot(intent)) => {
                    let (installation, account) =
                        scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?;
                    if intent.instrument_id != b.instrument_id
                        || b.order_id.is_empty()
                        || b.order_id == "0"
                        || b.bill_type != "2"
                        || b.pnl.is_some_and(|pnl| pnl != Decimal::ZERO)
                    {
                        return Err(StoreError::Invalid("SPOT_MANAGED_BILL_IDENTITY_INVALID"));
                    }
                    let posted: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM intents
                         WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
                         AND begin_post_at>0 AND begin_post_at<=?4)",
                        params![installation, account, intent.intent_id, time],
                        |r| r.get(0),
                    )?;
                    if !posted {
                        return Err(StoreError::Invalid("SPOT_MANAGED_BILL_POST_UNPROVEN"));
                    }
                    (None, Some(intent.plan.strategy_instance))
                }
                None if stop.is_some() => {
                    let pair = crate::finance::CashSpotPair::parse(&b.instrument_id)
                        .ok_or(StoreError::Invalid("SPOT_MANAGED_BILL_IDENTITY_INVALID"))?;
                    if b.pnl.is_some_and(|pnl| pnl != Decimal::ZERO)
                        || (b.currency != pair.base && b.currency != pair.quote)
                    {
                        return Err(StoreError::Invalid("SPOT_MANAGED_BILL_IDENTITY_INVALID"));
                    }
                    (None, Some("manual".into()))
                }
                None => (None, None),
            };
            if owner
                .as_ref()
                .is_some_and(|intent| intent.instrument_id != b.instrument_id)
            {
                return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
            }
            let fee = b.fee.unwrap_or(Decimal::ZERO);
            // Exchange settlement is a balance event, not an ordinary order
            // fill. Preserve its original bill kind and explicit PnL. It
            // cannot prove a strategy's position close or cost-basis reset.
            if b.bill_sub_type == "355" {
                if b.bill_type != "34" || b.instrument_id.is_empty() || owner.is_some() {
                    return Err(StoreError::Invalid("SETTLEMENT_BILL_IDENTITY_UNVERIFIED"));
                }
                if fee != Decimal::ZERO {
                    return Err(StoreError::Invalid("SETTLEMENT_FEE_UNEXPECTED"));
                }
            }
            if matches!(b.bill_sub_type.as_str(), "112" | "113")
                && (b.bill_type != "3" || b.instrument_id.is_empty() || owner.is_some())
            {
                return Err(StoreError::Invalid("DELIVERY_BILL_IDENTITY_UNVERIFIED"));
            }
            if fee < Decimal::ZERO
                && let Some(i) = owner.as_ref().filter(|i| i.risk_increase)
                && i.exchange_order_id.as_deref() == Some(b.order_id.as_str())
                && i.instrument_id == b.instrument_id
            {
                if b.currency != "USDT" {
                    return Err(StoreError::Invalid("ENTRY_FEE_CURRENCY_UNPROVEN"));
                }
                page.entry_order_fee_links.push(EntryOrderFeeLink {
                    bill_id: b.bill_id.clone(),
                    intent_id: i.intent_id.clone(),
                    exchange_order_id: b.order_id.clone(),
                    instrument_id: b.instrument_id.clone(),
                    bill_at: time,
                    fee_usdt: fee,
                });
            }
            let managed_cash = cash_owner.is_some();
            let instance = owner.map(|i| i.plan.strategy_instance).or(cash_owner);
            let amount = b.balance_change.unwrap_or(Decimal::ZERO);
            // A cash trade exchanges assets. Its principal is not realized
            // PnL or an unattributed expense; retain it in the original bill.
            let residual_component = if managed_cash {
                None
            } else {
                captured_bill_residual_component(&b.bill_type, b.pnl, b.fee)?
            };
            page.bills.push(Bill {
                bill_id: b.bill_id.clone(),
                kind: format!("{}:{}", b.bill_type, b.bill_sub_type),
                time,
                amount,
                currency: b.currency.clone(),
                economic_event_key: key.clone(),
            });
            let transfer = b.bill_type == "1" && matches!(b.bill_sub_type.as_str(), "11" | "12");
            if transfer {
                if !b.instrument_id.is_empty() || !b.order_id.is_empty() && b.order_id != "0" {
                    return Err(StoreError::Invalid("CASH_FLOW_LINKAGE_INVALID"));
                }
                page.cash_flows.push(CashFlow {
                    event_id: key.clone(),
                    kind: if amount >= Decimal::ZERO {
                        "TRANSFER_IN"
                    } else {
                        "TRANSFER_OUT"
                    }
                    .into(),
                    currency: b.currency.clone(),
                    amount,
                    time,
                    source_ref: key.clone(),
                });
            }
            for (component, value) in [
                ("FEE", b.fee.unwrap_or(Decimal::ZERO)),
                (
                    if matches!(b.bill_sub_type.as_str(), "173" | "174") {
                        "FUNDING"
                    } else {
                        "REALIZED_PNL"
                    },
                    captured_bill_pnl(&b.bill_sub_type, b.pnl)?,
                ),
            ] {
                if value == Decimal::ZERO && !(component == "FEE" && explicit_zero_sale_fee) {
                    continue;
                }
                if component == "FUNDING" {
                    page.funding_events.push(FundingEvent {
                        event_id: b.bill_id.clone(),
                        instrument_id: b.instrument_id.clone(),
                        time,
                        amount: value,
                        currency: b.currency.clone(),
                    });
                    continue;
                }
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:{component}"),
                    economic_event_key: key.clone(),
                    component: component.into(),
                    allocation_leg: "account".into(),
                    amount: value,
                    currency: b.currency.clone(),
                    // Venue FUTURES realized PnL is account cash, not
                    // the owning strategy's FIFO PnL. Fees retain ownership.
                    instance_id: futures_bill_owner(b, component, instance.as_deref()),
                    source_ref: key.clone(),
                    time,
                    reverses_entry_id: None,
                });
            }
            if !transfer
                && amount != Decimal::ZERO
                && let Some(component) = residual_component
            {
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:unattributed"),
                    economic_event_key: key.clone(),
                    component: component.into(),
                    allocation_leg: "account".into(),
                    amount,
                    currency: b.currency.clone(),
                    instance_id: None,
                    source_ref: key,
                    time,
                    reverses_entry_id: None,
                });
            }
        }
        Ok(page)
    }
}

#[cfg(test)]
mod futures_lifecycle_bill_tests {
    use super::*;
    use crate::finance::FuturesPositionSide;

    fn bill() -> FuturesLifecycleBill {
        FuturesLifecycleBill {
            instrument: "BTC-USDT-261225".into(),
            kind: "34:355".into(),
            currency: "USDT".into(),
            posted_at: 151,
            margin_mode: "cross".into(),
            size: "2.0".into(),
            price: String::new(),
            pnl: "-1.2500".into(),
            fee: "0".into(),
            balance_change: "-1.25".into(),
            position_balance_change: "0".into(),
            ledger_amount: "-1.25".into(),
        }
    }

    #[test]
    fn lifecycle_bill_preserves_separate_posting_time_and_exact_reported_values() {
        let mut original = bill();
        assert_eq!(
            original.verify(150, FuturesPositionSide::Long).unwrap(),
            (
                FuturesEventPriceKind::DailySettlement,
                Decimal::from(2),
                Decimal::new(-125, 2)
            )
        );
        assert!(original.verify(152, FuturesPositionSide::Long).is_err());
        original.kind = "3:112".into();
        assert!(original.verify(150, FuturesPositionSide::Short).is_err());
        assert_eq!(
            original.verify(150, FuturesPositionSide::Long).unwrap().0,
            FuturesEventPriceKind::Delivery
        );
    }

    #[test]
    fn lifecycle_cash_requires_original_balance_change_without_inventing_position_size() {
        let changes: [fn(&mut FuturesLifecycleBill); 4] = [
            |b| b.balance_change.clear(),
            |b| b.balance_change = "-1.24".into(),
            |b| b.ledger_amount = "-1.24".into(),
            |b| b.position_balance_change = "-1.25".into(),
        ];
        for change in changes {
            let mut original = bill();
            change(&mut original);
            assert!(matches!(
                original.verify(150, FuturesPositionSide::Long),
                Err(StoreError::Invalid("FUTURES_LIFECYCLE_CASH_UNRECONCILED"))
            ));
        }
        let mut zero = bill();
        zero.pnl = "0".into();
        zero.balance_change = "0.000".into();
        zero.ledger_amount = "0".into();
        assert_eq!(
            zero.verify(150, FuturesPositionSide::Long).unwrap().2,
            Decimal::ZERO
        );
    }

    #[test]
    fn lifecycle_bill_does_not_infer_missing_money_quantity_or_margin_mode() {
        let changes: [fn(&mut FuturesLifecycleBill); 6] = [
            |b| b.pnl.clear(),
            |b| b.size.clear(),
            |b| b.size = "-2".into(),
            |b| b.fee.clear(),
            |b| b.currency = "BTC".into(),
            |b| b.margin_mode = "isolated".into(),
        ];
        for change in changes {
            let mut original = bill();
            change(&mut original);
            assert!(original.verify(150, FuturesPositionSide::Long).is_err());
        }
    }
}
