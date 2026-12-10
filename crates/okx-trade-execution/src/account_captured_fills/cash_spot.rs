//! SPOT receipt binding in the original financial SQL transaction.
use super::*;

/// The original native SPOT source label and bill/client linkage. The
/// receipt binds immutable raw fill values; no second money owner or lot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CashSpotSourceReceipt {
    instrument_id: String,
    trade_id: String,
    order_id: String,
    fill_id: String,
    source_at: i64,
    side: String,
    quantity: String,
    price: String,
    fee: String,
    fee_currency: String,
    bill_id: String,
    client_order_id: String,
    sub_type: String,
    position_side: String,
}

impl CashSpotSourceReceipt {
    fn from_captured(row: &CapturedFill) -> StoreResult<Self> {
        let fill = &row.fill;
        if row.instrument_type != "SPOT"
            || !matches!(row.position_side.as_str(), "" | "net")
            || fill.time <= 0
            || fill.trade_id.is_empty()
            || fill.exchange_order_id.is_empty()
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_INVALID"));
        }
        crate::finance::cash_spot_fill_effect(fill)?;
        Ok(Self {
            instrument_id: fill.instrument_id.clone(),
            trade_id: fill.trade_id.clone(),
            order_id: fill.exchange_order_id.clone(),
            fill_id: fill.fill_id.clone(),
            source_at: fill.time,
            side: fill.side.clone(),
            quantity: fill.qty.normalize().to_string(),
            price: fill.price.normalize().to_string(),
            fee: fill.fee.normalize().to_string(),
            fee_currency: fill.currency.clone(),
            bill_id: row.bill_id.clone(),
            client_order_id: row.client_order_id.clone(),
            sub_type: row.sub_type.clone(),
            position_side: row.position_side.clone(),
        })
    }

    fn verify_fill(&self, fill: &Fill) -> StoreResult<()> {
        if self.instrument_id != fill.instrument_id
            || self.trade_id != fill.trade_id
            || self.order_id != fill.exchange_order_id
            || self.fill_id != fill.fill_id
            || self.source_at != fill.time
            || self.side != fill.side
            || self.quantity != fill.qty.normalize().to_string()
            || self.price != fill.price.normalize().to_string()
            || self.fee != fill.fee.normalize().to_string()
            || self.fee_currency != fill.currency
            || !matches!(self.position_side.as_str(), "" | "net")
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_CONFLICT"));
        }
        crate::finance::cash_spot_fill_effect(fill)?;
        Ok(())
    }

    fn encode(&self) -> StoreResult<(String, String)> {
        use sha2::{Digest, Sha256};
        let body = serde_json::to_string(self)
            .map_err(|_| StoreError::Invalid("SPOT_FILL_SOURCE_ENCODING"))?;
        let digest = format!("{:x}", Sha256::digest(body.as_bytes()));
        Ok((body, digest))
    }
}

pub(super) fn validate_source(row: &CapturedFill) -> StoreResult<()> {
    CashSpotSourceReceipt::from_captured(row).map(|_| ())
}

impl AccountStore {
    /// A signed cash fill may be attributed only to a durably posted buy.
    /// The original intent binds quantity, price, account and client identity.
    pub(crate) fn verify_managed_spot_buy_fill_sql(
        db: &Connection,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotIntentPlan>,
        fill: &Fill,
    ) -> StoreResult<()> {
        let plan = &intent.plan.purchase;
        if fill.instrument_id != intent.instrument_id
            || fill.side != "buy"
            || fill.qty <= Decimal::ZERO
            || fill.qty > plan.estimate().gross_base
            || fill.price <= Decimal::ZERO
            || fill.price > plan.limit_price()
            || fill
                .intent_id
                .as_ref()
                .is_some_and(|id| id != &intent.intent_id)
            || intent
                .exchange_order_id
                .as_ref()
                .is_some_and(|id| id != &fill.exchange_order_id)
        {
            return Err(StoreError::Invalid("SPOT_MANAGED_FILL_PLAN_MISMATCH"));
        }
        let posted: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN risk_receipts r
             ON r.installation_id=i.installation_id AND r.account_key=i.account_key
             AND r.intent_id=i.intent_id AND r.plan_hash=i.plan_hash
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
             AND i.begin_post_at>0 AND i.begin_post_at<=?4
             AND i.state IN ('POSTING','UNKNOWN','ACKNOWLEDGED','PARTIALLY_FILLED','FILLED','CANCELLED')
             AND r.state IN ('POSTED','UNKNOWN','OPEN','TERMINAL_PENDING_CENTRAL','RELEASED'))",
            params![scope.0, scope.1, intent.intent_id, fill.time],
            |r| r.get(0),
        )?;
        if !posted {
            return Err(StoreError::Invalid("SPOT_MANAGED_FILL_POST_UNPROVEN"));
        }
        // Verify the exact cumulative gross base amount, including this
        // incoming fill if it has not yet been ingested.
        let mut query = db.prepare(
            "SELECT fill_id,qty,exchange_order_id FROM fills
             WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
        )?;
        let mut total = Decimal::ZERO;
        let mut already_present = false;
        for row in query.query_map(params![scope.0, scope.1, intent.intent_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, qty, order) = row?;
            if order != fill.exchange_order_id {
                return Err(StoreError::Invalid("SPOT_MANAGED_FILL_ORDER_CONFLICT"));
            }
            let qty = Decimal::from_str_exact(&qty)
                .map_err(|_| StoreError::Invalid("SPOT_MANAGED_FILL_QUANTITY_INVALID"))?;
            if id == fill.fill_id {
                if qty != fill.qty {
                    return Err(StoreError::Invalid("SPOT_MANAGED_FILL_QUANTITY_INVALID"));
                }
                already_present = true;
            }
            total = total
                .checked_add(qty)
                .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        }
        if !already_present {
            total = total
                .checked_add(fill.qty)
                .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
        }
        if total > plan.estimate().gross_base {
            return Err(StoreError::Invalid("SPOT_MANAGED_FILL_QUANTITY_EXCEEDED"));
        }
        Ok(())
    }

    /// A signed sale must match the one durably posted local close, its
    /// original purchase, and both immutable cumulative quantity bounds.
    pub(crate) fn verify_managed_spot_sale_fill_sql(
        db: &Connection,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotSaleIntentPlan>,
        fill: &Fill,
    ) -> StoreResult<()> {
        let p = &intent.plan;
        let invalid = || StoreError::Invalid("SPOT_SALE_FILL_PLAN_MISMATCH");
        let pair =
            crate::finance::CashSpotPair::parse(&intent.instrument_id).ok_or_else(invalid)?;
        if intent.risk_increase
            || fill.instrument_id != intent.instrument_id
            || fill.side != "sell"
            || fill.price < p.limit_price
            || fill.qty > p.quote.order_base
            || (fill.currency != pair.base && fill.currency != pair.quote)
            || fill
                .intent_id
                .as_ref()
                .is_some_and(|id| id != &intent.intent_id)
            || intent
                .exchange_order_id
                .as_ref()
                .is_some_and(|id| id != &fill.exchange_order_id)
        {
            return Err(invalid());
        }
        let posted: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN risk_receipts r
             ON r.installation_id=i.installation_id AND r.account_key=i.account_key
             AND r.intent_id=i.intent_id AND r.plan_hash=i.plan_hash
             JOIN intents original ON original.installation_id=i.installation_id
              AND original.account_key=i.account_key AND original.intent_id=?5
              AND original.plan_hash=?6 AND original.instrument_id=i.instrument_id
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
             AND i.begin_post_at>0 AND i.begin_post_at<=?4
             AND i.risk_increase=0 AND original.risk_increase=1
             AND original.state IN('FILLED','CANCELLED')
             AND r.reservation_key='local:'||i.intent_id
             AND i.state IN('POSTING','UNKNOWN','ACKNOWLEDGED','PARTIALLY_FILLED','FILLED','CANCELLED')
             AND r.state IN('POSTED','UNKNOWN','OPEN','TERMINAL_PENDING_CENTRAL','RELEASED'))",
            params![
                scope.0, scope.1, intent.intent_id, fill.time,
                p.original_intent_id, p.original_plan_hash
            ],
            |r| r.get(0),
        )?;
        if !posted {
            return Err(StoreError::Invalid("SPOT_SALE_FILL_POST_UNPROVEN"));
        }
        let mut query = db.prepare(
            "SELECT fill_id,qty,price,fee,currency,exchange_order_id,side FROM fills
             WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
        )?;
        let mut quantity = Decimal::ZERO;
        let mut debit = Decimal::ZERO;
        let mut present = false;
        let mut add = |row: &Fill| -> StoreResult<()> {
            let effect = crate::finance::cash_spot_fill_effect(row)?;
            if row.side != "sell"
                || row.price < p.limit_price
                || row.exchange_order_id != fill.exchange_order_id
                || (row.currency != pair.base && row.currency != pair.quote)
            {
                return Err(invalid());
            }
            quantity = quantity.checked_add(row.qty).ok_or_else(invalid)?;
            debit = debit.checked_sub(effect.base_delta).ok_or_else(invalid)?;
            Ok(())
        };
        for row in query.query_map(params![scope.0, scope.1, intent.intent_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })? {
            let (id, qty, price, fee, currency, order, side) = row?;
            let saved = Fill {
                fill_id: id,
                qty: decimal(qty)?,
                price: decimal(price)?,
                fee: decimal(fee)?,
                currency,
                exchange_order_id: order,
                side,
                ..fill.clone()
            };
            if saved.fill_id == fill.fill_id {
                if saved.qty != fill.qty
                    || saved.price != fill.price
                    || saved.fee != fill.fee
                    || saved.currency != fill.currency
                    || saved.side != fill.side
                    || saved.exchange_order_id != fill.exchange_order_id
                {
                    return Err(invalid());
                }
                present = true;
            }
            add(&saved)?;
        }
        if !present {
            add(fill)?;
        }
        if quantity > p.quote.order_base || debit > p.quote.upper_base_debit {
            return Err(StoreError::Invalid("SPOT_SALE_FILL_DEBIT_EXCEEDED"));
        }
        Ok(())
    }

    /// A native protective market sale has no minimum execution price.
    /// The immutable child and cumulative BASE debit, including actual
    /// base fees, are its bounds. No entry fill is created.
    pub(crate) fn verify_cash_stop_fill_sql(
        db: &Connection,
        scope: (&str, &str),
        trigger: &crate::finance::CashSpotStopTrigger,
        claim: &crate::finance::CashSpotStopClaim,
        fill: &Fill,
    ) -> StoreResult<()> {
        let invalid = || StoreError::Invalid("SPOT_STOP_FILL_SOURCE_CONFLICT");
        let pair =
            crate::finance::CashSpotPair::parse(&trigger.instrument_id).ok_or_else(invalid)?;
        let mut quantity = Decimal::ZERO;
        let mut debit = Decimal::ZERO;
        let mut add = |row: &Fill| -> StoreResult<()> {
            if row.intent_id.is_some()
                || row.instrument_id != trigger.instrument_id
                || row.exchange_order_id != trigger.order_id
                || row.time < trigger.order_created_at_ms
                || row.side != "sell"
                || (row.currency != pair.base && row.currency != pair.quote)
            {
                return Err(invalid());
            }
            let effect = crate::finance::cash_spot_fill_effect(row)?;
            quantity = quantity.checked_add(row.qty).ok_or_else(invalid)?;
            debit = debit.checked_sub(effect.base_delta).ok_or_else(invalid)?;
            Ok(())
        };
        let mut query = db.prepare(
            "SELECT fill_id,intent_id,time,qty,price,fee,currency,side,trade_id
             FROM fills WHERE installation_id=?1 AND account_key=?2
             AND instrument_id=?3 AND exchange_order_id=?4",
        )?;
        let mut rows = query.query(params![
            scope.0,
            scope.1,
            trigger.instrument_id,
            trigger.order_id
        ])?;
        let mut present = false;
        while let Some(row) = rows.next()? {
            let saved = Fill {
                fill_id: row.get(0)?,
                intent_id: row.get(1)?,
                time: row.get(2)?,
                qty: decimal(row.get::<_, String>(3)?)?,
                price: decimal(row.get::<_, String>(4)?)?,
                fee: decimal(row.get::<_, String>(5)?)?,
                currency: row.get(6)?,
                side: row.get(7)?,
                trade_id: row.get(8)?,
                ..fill.clone()
            };
            if saved.fill_id == fill.fill_id {
                if saved.time != fill.time
                    || saved.trade_id != fill.trade_id
                    || saved.qty != fill.qty
                    || saved.price != fill.price
                    || saved.fee != fill.fee
                    || saved.currency != fill.currency
                    || saved.side != fill.side
                    || saved.intent_id != fill.intent_id
                {
                    return Err(invalid());
                }
                present = true;
            }
            add(&saved)?;
        }
        if !present {
            add(fill)?;
        }
        if quantity > trigger.order_base || debit > claim.quote.upper_base_debit {
            return Err(StoreError::Invalid("SPOT_STOP_FILL_DEBIT_EXCEEDED"));
        }
        // The entire attempt has one fee-inclusive debit ceiling, even
        // when OKX splits it into several regular child orders.
        let bindings = Self::cash_stop_trigger_set_sql(db, scope, claim)?;
        if !bindings.contains(trigger) {
            return Err(invalid());
        }
        let mut other = db.prepare(
            "SELECT qty,price,fee,currency,side,intent_id,time,exchange_order_id
             FROM fills WHERE installation_id=?1 AND account_key=?2
             AND instrument_id=?3 AND exchange_order_id=?4",
        )?;
        for child in bindings
            .iter()
            .filter(|child| child.order_id != trigger.order_id)
        {
            let mut child_quantity = Decimal::ZERO;
            let mut rows = other.query(params![
                scope.0,
                scope.1,
                child.instrument_id,
                child.order_id
            ])?;
            while let Some(row) = rows.next()? {
                let saved = Fill {
                    qty: decimal(row.get::<_, String>(0)?)?,
                    price: decimal(row.get::<_, String>(1)?)?,
                    fee: decimal(row.get::<_, String>(2)?)?,
                    currency: row.get(3)?,
                    side: row.get(4)?,
                    intent_id: row.get(5)?,
                    time: row.get(6)?,
                    exchange_order_id: row.get(7)?,
                    ..fill.clone()
                };
                if saved.intent_id.is_some()
                    || saved.side != "sell"
                    || saved.time < child.order_created_at_ms
                    || saved.exchange_order_id != child.order_id
                {
                    return Err(invalid());
                }
                let effect = crate::finance::cash_spot_fill_effect(&saved)?;
                child_quantity = child_quantity.checked_add(saved.qty).ok_or_else(invalid)?;
                debit = debit.checked_sub(effect.base_delta).ok_or_else(invalid)?;
            }
            if child_quantity > child.order_base {
                return Err(StoreError::Invalid("SPOT_STOP_FILL_DEBIT_EXCEEDED"));
            }
        }
        if debit > claim.quote.upper_base_debit {
            return Err(StoreError::Invalid("SPOT_STOP_FILL_DEBIT_EXCEEDED"));
        }
        Ok(())
    }

    /// Persist the native source receipt using the existing scoped operation
    /// receipt store, in the same savepoint as the raw fill and fee page.
    pub(crate) fn record_spot_fill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedFillPage,
        recorded_at: i64,
    ) -> StoreResult<()> {
        if input.partition != "SPOT" {
            return Ok(());
        }
        let scope = Some((installation, account));
        let initialized_at = Self::source_capture_state_sql(tx, scope)?.initialized_at;
        for row in input
            .rows
            .iter()
            .filter(|row| row.fill.time >= initialized_at)
        {
            let source = CashSpotSourceReceipt::from_captured(row)?;
            // The raw page has been inserted in this same savepoint. Recheck
            // against all rows, including other executions in this page.
            match Self::source_product_order_owner_sql(
                tx,
                scope,
                &row.client_order_id,
                &row.fill.exchange_order_id,
            )? {
                Some(TradeIntentReadback::CashSpot(intent)) => {
                    Self::verify_managed_spot_buy_fill_sql(
                        tx,
                        (installation, account),
                        &intent,
                        &row.fill,
                    )?;
                }
                Some(TradeIntentReadback::CashSpotSale(intent)) => {
                    Self::verify_managed_spot_sale_fill_sql(
                        tx,
                        (installation, account),
                        &intent,
                        &row.fill,
                    )?;
                }
                None if row.fill.side == "sell" => {
                    let scope = (installation, account);
                    if let Some((trigger, claim)) = Self::cash_stop_source_owner_sql(
                        tx,
                        scope,
                        &row.fill.instrument_id,
                        &row.client_order_id,
                        &row.fill.exchange_order_id,
                        row.fill.time,
                    )? {
                        Self::verify_cash_stop_fill_sql(tx, scope, &trigger, &claim, &row.fill)?;
                    }
                }
                _ => {}
            }
            let (body, digest) = source.encode()?;
            let key = format!("spot-fill-source:{}", source.fill_id);
            tx.execute(
                "INSERT INTO operation_receipts
                 (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
                 VALUES(?1,?2,?3,'SPOT_FILL_SOURCE',?4,?5,?6)
                 ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",
                params![installation, account, key, digest, body, recorded_at],
            )?;
            let receipt = Self::operation_sql(tx, scope, &key)?
                .ok_or(StoreError::Invalid("SPOT_FILL_SOURCE_MISSING"))?;
            if receipt.kind != "SPOT_FILL_SOURCE"
                || receipt.request_hash != digest
                || receipt.result_ref != body
                || receipt.committed_at <= 0
            {
                return Err(StoreError::Invalid("IMMUTABLE_SPOT_FILL_SOURCE_CONFLICT"));
            }
        }
        Ok(())
    }

    /// Recheck native product evidence against the actual immutable fill.
    /// A symbol alone must not select cash semantics (MARGIN shares pairs).
    pub(crate) fn verified_spot_fill_source_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        fill: &Fill,
    ) -> StoreResult<bool> {
        Ok(Self::verified_spot_fill_bill_id_sql(db, scope, fill, None)?.is_some())
    }

    /// The original bill identity is part of the authenticated fill proof.
    /// Empty means the venue has not supplied a bill address yet.
    pub(crate) fn verified_spot_fill_bill_id_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        fill: &Fill,
        expected_client_id: Option<&str>,
    ) -> StoreResult<Option<String>> {
        let key = format!("spot-fill-source:{}", fill.fill_id);
        let Some(receipt) = Self::operation_sql(db, scope, &key)? else {
            return Ok(None);
        };
        let source: CashSpotSourceReceipt = serde_json::from_str(&receipt.result_ref)
            .map_err(|_| StoreError::Invalid("SPOT_FILL_SOURCE_CORRUPT"))?;
        let (body, digest) = source.encode()?;
        if receipt.kind != "SPOT_FILL_SOURCE"
            || receipt.request_hash != digest
            || receipt.result_ref != body
            || receipt.committed_at <= 0
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_CORRUPT"));
        }
        source.verify_fill(fill)?;
        // An empty clOrdId may be returned by OKX; the caller must already
        // bind the exchange order. A conflicting supplied clOrdId is never
        // evidence for the managed order.
        if expected_client_id
            .is_some_and(|id| !source.client_order_id.is_empty() && source.client_order_id != id)
        {
            return Err(StoreError::Invalid("SPOT_FILL_CLIENT_ID_CONFLICT"));
        }
        Ok(Some(source.bill_id))
    }
}
