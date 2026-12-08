//! Parsed venue fill facts. Ownership and fee identity are bound by the SQL owner.
use super::*;
#[derive(Debug, Clone)]
pub struct CapturedFill {
    pub fill: Fill,
    pub client_order_id: String,
    pub bill_id: String,
    pub instrument_type: String,
    pub sub_type: String,
    pub position_side: String,
    pub futures_source: Option<FuturesFillSource>,
}

/// Reported wire fields retained without inferring a position, PnL currency
/// or causal order from a posting timestamp. Empty strings remain unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesFillSource {
    pub reported_fill_pnl: String,
    pub reported_fill_time_ms: String,
    pub reported_timestamp_ms: String,
}

#[derive(Debug, Clone)]
pub struct CapturedFillPage {
    pub partition: String,
    pub cursor: SourceCursor,
    pub rows: Vec<CapturedFill>,
}
impl AccountStore {
    /// Retain the source identity and original fields only after the original
    /// page has succeeded. The outer command savepoint rolls back both the
    /// history page and this receipt on any immutable conflict.
    pub(crate) fn record_futures_fill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedFillPage,
    ) -> StoreResult<()> {
        if input.partition != "FUTURES" {
            if input.rows.iter().any(|row| row.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_PRODUCT_CONFLICT"));
            }
            return Ok(());
        }
        let native: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='finance_installation' AND type='table')",
            [],
            |r| r.get(0),
        )?;
        if !native {
            if input.rows.iter().any(|row| row.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_NATIVE_REQUIRED"));
            }
            return Ok(());
        }
        let initialized_at =
            Self::source_capture_state_sql(tx, Some((installation, account)))?.initialized_at;
        for row in input
            .rows
            .iter()
            .filter(|row| row.fill.time >= initialized_at)
        {
            let source = row
                .futures_source
                .as_ref()
                .ok_or(StoreError::Invalid("FUTURES_FILL_SOURCE_UNAVAILABLE"))?;
            let time = if source.reported_fill_time_ms.is_empty() {
                &source.reported_timestamp_ms
            } else {
                &source.reported_fill_time_ms
            };
            if row.instrument_type != "FUTURES"
                || row.fill.fill_id.is_empty()
                || row.fill.instrument_id.is_empty()
                || row.fill.trade_id.is_empty()
                || row.fill.exchange_order_id.is_empty()
                || time.parse::<i64>().ok() != Some(row.fill.time)
                || row.fill.time <= 0
            {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_IDENTITY_INVALID"));
            }
            if !source.reported_fill_pnl.is_empty()
                && Decimal::from_str_exact(&source.reported_fill_pnl).is_err()
            {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_PNL_INVALID"));
            }
            let values = rusqlite::params![
                installation,
                account,
                row.fill.fill_id,
                row.bill_id,
                row.client_order_id,
                row.instrument_type,
                row.sub_type,
                row.position_side,
                source.reported_fill_pnl,
                source.reported_fill_time_ms,
                source.reported_timestamp_ms,
            ];
            tx.execute(
                "INSERT INTO futures_fill_sources VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                ON CONFLICT(installation_id,account_key,fill_id) DO NOTHING",
                values,
            )?;
            let exact: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM futures_fill_sources WHERE
                installation_id=?1 AND account_key=?2 AND fill_id=?3 AND bill_id=?4
                AND client_order_id=?5 AND instrument_type=?6 AND sub_type=?7
                AND position_side=?8 AND reported_fill_pnl=?9
                AND reported_fill_time_ms=?10 AND reported_timestamp_ms=?11)",
                values,
                |r| r.get(0),
            )?;
            if !exact {
                return Err(StoreError::Invalid(
                    "IMMUTABLE_FUTURES_FILL_SOURCE_CONFLICT",
                ));
            }
        }
        Ok(())
    }


    /// Resolve one immutable execution/bill pair on the original SQL snapshot.
    /// This does not certify complete history or authorize a position update.
    pub(crate) fn bind_futures_history_fill_sql(
        db: &Connection,
        installation: &str,
        account: &str,
        fill_id: &str,
    ) -> StoreResult<crate::finance::FuturesHistoricalFill> {
        Self::verify_source_account_sql(db, installation, account)?;
        let pair = db
            .query_row(
                "SELECT f.instrument_id,f.trade_id,f.exchange_order_id,f.intent_id,
                        f.time,f.qty,f.price,f.side,s.bill_id,s.client_order_id,
                        s.sub_type,s.position_side,s.reported_fill_pnl,s.reported_fill_time_ms,
                        b.kind,b.currency,v.instrument_id,v.margin_mode,v.reported_size,
                        v.reported_price,v.reported_pnl,o.instrument_id,o.exchange_order_id,o.trade_id
                 FROM fills f
                 JOIN futures_fill_sources s USING(installation_id,account_key,fill_id)
                 JOIN bills b ON b.installation_id=s.installation_id
                    AND b.account_key=s.account_key AND b.bill_id=s.bill_id
                 JOIN futures_bill_sources v ON v.installation_id=b.installation_id
                    AND v.account_key=b.account_key AND v.bill_id=b.bill_id
                 JOIN bill_order_sources o ON o.installation_id=b.installation_id
                    AND o.account_key=b.account_key AND o.bill_id=b.bill_id
                 WHERE f.installation_id=?1 AND f.account_key=?2 AND f.fill_id=?3",
                params![installation, account, fill_id],
                |r| {
                    Ok(FuturesHistoryPair {
                        instrument: r.get(0)?,
                        trade: r.get(1)?,
                        order: r.get(2)?,
                        intent: r.get(3)?,
                        time: r.get(4)?,
                        quantity: r.get(5)?,
                        price: r.get(6)?,
                        side: r.get(7)?,
                        bill: r.get(8)?,
                        client: r.get(9)?,
                        subtype: r.get(10)?,
                        position_side: r.get(11)?,
                        fill_pnl: r.get(12)?,
                        fill_time: r.get(13)?,
                        bill_kind: r.get(14)?,
                        currency: r.get(15)?,
                        bill_instrument: r.get(16)?,
                        margin_mode: r.get(17)?,
                        bill_quantity: r.get(18)?,
                        bill_price: r.get(19)?,
                        bill_pnl: r.get(20)?,
                        linked_instrument: r.get(21)?,
                        linked_order: r.get(22)?,
                        linked_trade: r.get(23)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::Invalid("FUTURES_HISTORY_PAIR_UNAVAILABLE"))?;
        let (side, effect, quantity, price) = pair.verify()?;
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM futures_fill_sources
             WHERE installation_id=?1 AND account_key=?2 AND bill_id=?3",
            params![installation, account, pair.bill],
            |r| r.get(0),
        )?;
        if count != 1 {
            return Err(StoreError::Invalid("FUTURES_HISTORY_BILL_AMBIGUOUS"));
        }
        let owner = Self::source_order_owner_sql(
            db,
            Some((installation, account)),
            &pair.client,
            &pair.order,
        )?
        .ok_or(StoreError::Invalid("FUTURES_HISTORY_OWNER_UNVERIFIED"))?;
        let operation_matches = match effect {
            crate::finance::FuturesHistoricalEffect::Open => {
                owner.risk_increase && owner.plan.operation == "open"
            }
            crate::finance::FuturesHistoricalEffect::Reduce { .. } => {
                !owner.risk_increase && matches!(owner.plan.operation.as_str(), "close" | "reduce")
            }
        };
        if pair.intent.as_deref() != Some(owner.intent_id.as_str())
            || owner.exchange_order_id.as_deref() != Some(pair.order.as_str())
            || owner.instrument_id != pair.instrument
            || owner.plan.strategy_instance.is_empty()
            || owner.plan.side != pair.side
            || owner.plan.position_side != pair.position_side
            || owner.plan.settlement_currency != pair.currency
            || owner.plan.inverse
            || owner.plan.contract_value <= Decimal::ZERO
            || owner.plan.quantity < quantity
            || !operation_matches
        {
            return Err(StoreError::Invalid("FUTURES_HISTORY_OWNER_CONFLICT"));
        }
        Ok(crate::finance::FuturesHistoricalFill {
            fill_id: fill_id.into(),
            bill_id: pair.bill,
            instrument_id: pair.instrument,
            side,
            instance_id: owner.plan.strategy_instance,
            at_ms: pair.time,
            contracts: quantity,
            price,
            effect,
        })
    }

    pub fn ingest_captured_fills(
        &mut self,
        input: &CapturedFillPage,
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let page = Self::bind_captured_fills_sql(&self.connection, None, input)?;
        self.ingest_page_with_usd(&page, fx)
    }
    pub(crate) fn bind_captured_fills_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        input: &CapturedFillPage,
    ) -> StoreResult<IngestPage> {
        if input.rows.len() > 100 {
            return Err(StoreError::Invalid("FILL_HISTORY_PAGE_TOO_LARGE"));
        }
        if !matches!(
            input.partition.as_str(),
            "SPOT" | "MARGIN" | "SWAP" | "FUTURES" | "OPTION"
        ) {
            return Err(StoreError::Invalid("FILL_HISTORY_PARTITION_INVALID"));
        }
        if input.cursor.source != "fills" || input.cursor.stream_partition != input.partition {
            return Err(StoreError::Invalid("SOURCE_CAPTURE_CURSOR_MISMATCH"));
        }
        // A completed cursor certifies the requested product partition, not
        // merely the size of the returned page. Reject the whole mixed page
        // before any ownership, fee or watermark mutation.
        if input
            .rows
            .iter()
            .any(|row| row.instrument_type != input.partition)
        {
            return Err(StoreError::Invalid("FILL_HISTORY_SOURCE_TYPE_MISMATCH"));
        }
        let initialized_at = Self::source_capture_state_sql(db, scope)?.initialized_at;
        let mut page = IngestPage {
            cursor: Some(input.cursor.clone()),
            ..Default::default()
        };
        for row in &input.rows {
            let fill = &row.fill;
            if fill.time < initialized_at {
                continue;
            }
            if fill.intent_id.is_some() {
                return Err(StoreError::Invalid("CAPTURE_FILL_OWNER_MUST_BE_RESOLVED"));
            }
            if fill.currency.is_empty() {
                return Err(StoreError::Invalid("FILL_FEE_CURRENCY_UNAVAILABLE"));
            }
            let id = format!(
                "{}:{}:{}",
                fill.instrument_id, fill.trade_id, fill.exchange_order_id
            );
            if fill.fill_id != id {
                return Err(StoreError::Invalid("CAPTURE_FILL_IDENTITY_INVALID"));
            }
            let owner = Self::source_order_owner_sql(
                db,
                scope,
                &row.client_order_id,
                &fill.exchange_order_id,
            )?;
            if owner
                .as_ref()
                .is_some_and(|intent| intent.instrument_id != fill.instrument_id)
            {
                return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
            }
            let key = if row.bill_id.is_empty() {
                format!("fill:{id}")
            } else {
                format!("bill:{}", row.bill_id)
            };
            // Without a bill identity the derivatives fill fee cannot be
            // deduplicated against the later account bill. Preserve the fill,
            // but let the bill supply the monetary event.
            if fill.fee != Decimal::ZERO
                && !(matches!(input.partition.as_str(), "SWAP" | "FUTURES")
                    && row.bill_id.is_empty())
            {
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:fee"),
                    economic_event_key: key,
                    component: "FEE".into(),
                    allocation_leg: "account".into(),
                    amount: fill.fee,
                    currency: fill.currency.clone(),
                    instance_id: owner.as_ref().map(|i| i.plan.strategy_instance.clone()),
                    source_ref: format!("fill:{id}"),
                    time: fill.time,
                    reverses_entry_id: None,
                });
            }
            if input.partition == "SWAP" {
                let direction = swap_fill_direction(&row.sub_type, &fill.side, &row.position_side)?;
                page.swap_fill_sources.push(SwapFillSource {
                    fill_id: id,
                    bill_id: row.bill_id.clone(),
                    sub_type: row.sub_type.clone(),
                    position_side: row.position_side.clone(),
                    direction: direction.into(),
                });
            }
            let mut bound = fill.clone();
            bound.intent_id = owner.map(|i| i.intent_id);
            page.fills.push(bound);
        }
        Ok(page)
    }
}

struct FuturesHistoryPair {
    instrument: String,
    trade: String,
    order: String,
    intent: Option<String>,
    time: i64,
    quantity: String,
    price: String,
    side: String,
    bill: String,
    client: String,
    subtype: String,
    position_side: String,
    fill_pnl: String,
    fill_time: String,
    bill_kind: String,
    currency: String,
    bill_instrument: String,
    margin_mode: String,
    bill_quantity: String,
    bill_price: String,
    bill_pnl: String,
    linked_instrument: String,
    linked_order: String,
    linked_trade: String,
}

impl FuturesHistoryPair {
    fn verify(
        &self,
    ) -> StoreResult<(
        crate::finance::FuturesPositionSide,
        crate::finance::FuturesHistoricalEffect,
        Decimal,
        Decimal,
    )> {
        use crate::finance::{FuturesHistoricalEffect as Effect, FuturesPositionSide as Side};
        if self.instrument.is_empty()
            || self.trade.is_empty()
            || self.trade == "0"
            || self.order.is_empty()
            || self.order == "0"
            || self.bill.is_empty()
            || self.bill == "0"
            || self.instrument != self.bill_instrument
            || self.instrument != self.linked_instrument
            || self.order != self.linked_order
            || self.trade != self.linked_trade
            || self.bill_kind != format!("2:{}", self.subtype)
            || self.currency != "USDT"
            || self.margin_mode != "cross"
        {
            return Err(StoreError::Invalid(
                "FUTURES_HISTORY_PAIR_IDENTITY_CONFLICT",
            ));
        }
        if self.time <= 0 || self.fill_time.parse::<i64>().ok() != Some(self.time) {
            return Err(StoreError::Invalid("FUTURES_HISTORY_FILL_TIME_UNPROVEN"));
        }
        let number = |value: &str| {
            Decimal::from_str_exact(value)
                .map_err(|_| StoreError::Invalid("FUTURES_HISTORY_AMOUNT_UNPROVEN"))
        };
        let quantity = number(&self.quantity)?;
        let price = number(&self.price)?;
        let pnl = number(&self.fill_pnl)?;
        if quantity <= Decimal::ZERO
            || price <= Decimal::ZERO
            || number(&self.bill_quantity)? != quantity
            || number(&self.bill_price)? != price
            || number(&self.bill_pnl)? != pnl
        {
            return Err(StoreError::Invalid("FUTURES_HISTORY_AMOUNT_CONFLICT"));
        }
        let (side, effect) = match (
            self.subtype.as_str(),
            self.side.as_str(),
            self.position_side.as_str(),
        ) {
            ("3", "buy", "long") if pnl == Decimal::ZERO => (Side::Long, Effect::Open),
            ("4", "sell", "short") if pnl == Decimal::ZERO => (Side::Short, Effect::Open),
            ("5", "sell", "long") => (
                Side::Long,
                Effect::Reduce {
                    reported_venue_pnl: pnl,
                },
            ),
            ("6", "buy", "short") => (
                Side::Short,
                Effect::Reduce {
                    reported_venue_pnl: pnl,
                },
            ),
            _ => return Err(StoreError::Invalid("FUTURES_HISTORY_DIRECTION_UNPROVEN")),
        };
        Ok((side, effect, quantity, price))
    }
}

#[cfg(test)]
mod futures_history_pair_tests {
    use super::*;
    use crate::finance::{FuturesHistoricalEffect as Effect, FuturesPositionSide as Side};

    fn pair() -> FuturesHistoryPair {
        FuturesHistoryPair {
            instrument: "BTC-USDT-261225".into(),
            trade: "trade".into(),
            order: "order".into(),
            intent: Some("intent".into()),
            time: 150,
            quantity: "2.0".into(),
            price: "130".into(),
            side: "sell".into(),
            bill: "bill".into(),
            client: "client".into(),
            subtype: "5".into(),
            position_side: "long".into(),
            fill_pnl: "1.2500".into(),
            fill_time: "150".into(),
            bill_kind: "2:5".into(),
            currency: "USDT".into(),
            bill_instrument: "BTC-USDT-261225".into(),
            margin_mode: "cross".into(),
            bill_quantity: "2".into(),
            bill_price: "130.00".into(),
            bill_pnl: "1.25".into(),
            linked_instrument: "BTC-USDT-261225".into(),
            linked_order: "order".into(),
            linked_trade: "trade".into(),
        }
    }

    #[test]
    fn exact_futures_pair_recognizes_four_ordinary_effects() {
        for (subtype, direction, position, side, opening) in [
            ("3", "buy", "long", Side::Long, true),
            ("4", "sell", "short", Side::Short, true),
            ("5", "sell", "long", Side::Long, false),
            ("6", "buy", "short", Side::Short, false),
        ] {
            let mut fact = pair();
            fact.subtype = subtype.into();
            fact.bill_kind = format!("2:{subtype}");
            fact.side = direction.into();
            fact.position_side = position.into();
            let expected = if opening {
                fact.fill_pnl = "0.00".into();
                fact.bill_pnl = "0".into();
                Effect::Open
            } else {
                Effect::Reduce {
                    reported_venue_pnl: Decimal::new(125, 2),
                }
            };
            assert_eq!(
                fact.verify().unwrap(),
                (side, expected, Decimal::from(2), Decimal::from(130))
            );
        }
    }

    #[test]
    fn futures_pair_rejects_missing_time_pnl_and_conflicting_evidence() {
        let changes: [fn(&mut FuturesHistoryPair); 12] = [
            |p| p.fill_pnl.clear(),
            |p| p.bill_pnl.clear(),
            |p| p.fill_time.clear(),
            |p| p.fill_time = "151".into(),
            |p| p.linked_trade = "foreign".into(),
            |p| p.linked_order = "foreign".into(),
            |p| p.bill_instrument = "ETH-USDT-261225".into(),
            |p| p.bill_quantity = "3".into(),
            |p| p.bill_price = "131".into(),
            |p| p.bill_pnl = "0".into(),
            |p| p.currency = "BTC".into(),
            |p| p.position_side = "net".into(),
        ];
        for change in changes {
            let mut fact = pair();
            change(&mut fact);
            assert!(fact.verify().is_err());
        }
    }
}
