//! Original local Close fill and separate billed-fee proof, namespace scoped.
use super::super::*;
use super::source_entry_costs::{entry_read, entry_source_values};
use sha2::{Digest, Sha256};
impl AccountStore {
    /// Prove the executed portion of a terminal reducing order without
    /// releasing its marker or asserting that the position is flat.
    pub(crate) fn record_local_close_terminal_evidence_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        order_id: &str,
        filled: Decimal,
        venue_at: i64,
        now: i64,
    ) -> StoreResult<()> {
        let (_, _, _, _, proof) = Self::local_terminal_close_evidence_sql(
            tx,
            Some(scope),
            id,
            order_id,
            filled,
            venue_at,
        )?;
        let intent = Self::find_intent_sql(tx, Some(scope), "intent_id", id)?
            .ok_or(StoreError::Invalid("LOCAL_CLOSE_INTENT_MISSING"))?;
        let key = format!("local-close-evidence:{id}");
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &key)? {
            if prior.kind != "LOCAL_CLOSE_TERMINAL_EVIDENCE"
                || prior.request_hash != intent.request_hash
                || prior.result_ref != proof
            {
                return Err(StoreError::Invalid("LOCAL_CLOSE_PROOF_CONFLICT"));
            }
            return Ok(());
        }
        tx.execute(
            "INSERT INTO operation_receipts VALUES(?1,?2,?3,'LOCAL_CLOSE_TERMINAL_EVIDENCE',
                ?4,?5,?6)",
            params![scope.0, scope.1, key, intent.request_hash, proof, now],
        )?;
        Ok(())
    }

    pub(crate) fn acknowledge_local_terminal_close_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        order_id: &str,
        filled: Decimal,
        venue_at: i64,
        now: i64,
    ) -> StoreResult<()> {
        let product = Self::find_product_intent_sql(tx, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("LOCAL_CLOSE_INTENT_MISSING"))?;
        let (proof, instrument, request_hash) = match product {
            TradeIntentReadback::CashSpotSale(intent) => (
                Self::cash_sale_terminal_proof_sql(
                    tx,
                    scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?,
                    &intent,
                    order_id,
                    filled,
                    venue_at,
                )?,
                intent.instrument_id,
                intent.request_hash,
            ),
            TradeIntentReadback::Contract(intent) => (
                Self::local_terminal_close_evidence_sql(tx, scope, id, order_id, filled, venue_at)?
                    .4,
                intent.instrument_id,
                intent.request_hash,
            ),
            TradeIntentReadback::CashSpot(_) => {
                return Err(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"));
            }
        };
        // A dated reduction may have a valid execution proof while its
        // position still awaits a lifecycle reconciliation. Do not release
        // the local marker until the original owner has projected all fills.
        if crate::finance::LinearUsdtContract::parse(&instrument)
            .is_some_and(crate::finance::LinearUsdtContract::is_dated)
        {
            let (installation, account) =
                scope.ok_or(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"))?;
            let unresolved: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
                 USING(installation_id,account_key,fill_id)
                 WHERE p.installation_id=?1 AND p.account_key=?2 AND f.instrument_id=?3)
                 OR EXISTS(SELECT 1 FROM position_lots
                 WHERE installation_id=?1 AND account_key=?2 AND instrument_id=?3
                 AND remaining_qty<>'0')",
                params![installation, account, instrument],
                |r| r.get(0),
            )?;
            if unresolved {
                return Err(StoreError::Invalid(
                    "LOCAL_CLOSE_FUTURES_POSITION_UNRECONCILED",
                ));
            }
        }
        Self::acknowledge_local_terminal_proof_sql(tx, scope, id, &request_hash, &proof, now)
    }

    pub(super) fn acknowledge_local_terminal_proof_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        request_hash: &str,
        proof: &str,
        now: i64,
    ) -> StoreResult<()> {
        let local_key = format!("local:{id}");
        let key = format!("local-terminal-release:{id}");
        let prior = Self::operation_sql(tx, scope, &key)?;
        if prior.as_ref().is_some_and(|v| {
            v.kind != "LOCAL_TERMINAL_RELEASE"
                || v.request_hash != request_hash
                || v.result_ref != proof
        }) {
            return Err(StoreError::Invalid("LOCAL_CLOSE_PROOF_CONFLICT"));
        }
        let changed=match scope {
            None=>tx.execute("UPDATE risk_receipts SET state='RELEASED' WHERE intent_id=?1 AND reservation_key=?2 AND state IN('TERMINAL_PENDING_CENTRAL','RELEASED')",params![id,local_key])?,
            Some((i,a))=>tx.execute("UPDATE risk_receipts SET state='RELEASED' WHERE intent_id=?1 AND reservation_key=?2 AND state IN('TERMINAL_PENDING_CENTRAL','RELEASED') AND installation_id=?3 AND account_key=?4",params![id,local_key,i,a])?,
        };
        if changed != 1 {
            return Err(StoreError::Invalid("LOCAL_CLOSE_STATE_NOT_TERMINAL"));
        }
        match scope {
            None => {
                tx.execute("INSERT INTO operation_receipts VALUES(?1,'LOCAL_TERMINAL_RELEASE',?2,?3,?4) ON CONFLICT(operation_id) DO NOTHING",params![key,request_hash,proof,now])?;
            }
            Some((i, a)) => {
                tx.execute("INSERT INTO operation_receipts VALUES(?1,?2,?3,'LOCAL_TERMINAL_RELEASE',?4,?5,?6) ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",params![i,a,key,request_hash,proof,now])?;
            }
        }
        Ok(())
    }
    /// A definitive rejection has no venue order or financial execution.
    /// Verify the original local POST fence before allowing its release.
    pub(super) fn verify_cash_sale_rejection_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
        evidence: &str,
    ) -> StoreResult<()> {
        if !evidence
            .strip_prefix("exchange-explicit-rejection:")
            .is_some_and(crate::finance::cash_sale_definitive_rejection)
        {
            return Err(StoreError::Invalid("SPOT_SALE_REJECTION_UNPROVEN"));
        }
        let proved: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN risk_receipts r
             USING(installation_id,account_key,intent_id)
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
             AND i.risk_increase=0 AND i.begin_post_at>0 AND i.exchange_order_id IS NULL
             AND r.reservation_key='local:'||i.intent_id AND r.plan_hash=i.plan_hash
             AND r.policy_revision=i.policy_revision
             AND ((i.state IN ('POSTING','UNKNOWN') AND r.state IN ('POSTED','UNKNOWN'))
               OR (i.state='REJECTED' AND r.state='RELEASED'))
             AND NOT EXISTS(SELECT 1 FROM orders o WHERE o.installation_id=i.installation_id
                  AND o.account_key=i.account_key AND o.intent_id=i.intent_id)
             AND NOT EXISTS(SELECT 1 FROM fills f WHERE f.installation_id=i.installation_id
                  AND f.account_key=i.account_key AND f.intent_id=i.intent_id))",
            params![scope.0, scope.1, id],
            |r| r.get(0),
        )?;
        if !proved {
            return Err(StoreError::Invalid("SPOT_SALE_REJECTION_POST_UNPROVEN"));
        }
        Ok(())
    }

    /// Reconcile the whole immutable sell order, not a balance guessed from
    /// ACK. Base and quote fees are checked in their own native currency.
    fn cash_sale_terminal_proof_sql(
        db: &Connection,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotSaleIntentPlan>,
        order_id: &str,
        filled: Decimal,
        venue_at: i64,
    ) -> StoreResult<String> {
        let id = &intent.intent_id;
        let invalid = || StoreError::Invalid("SPOT_SALE_TERMINAL_PROOF_UNPROVEN");
        let receipt =
            Self::reservation_receipt_sql(db, Some(scope), id, CentralReceiptView::Retained)?
                .ok_or_else(invalid)?;
        if intent.risk_increase
            || !matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
            || intent.exchange_order_id.as_deref() != Some(order_id)
            || filled < Decimal::ZERO
            || filled > intent.plan.quote.order_base
            || venue_at <= 0
            || receipt.reservation_key != format!("local:{id}")
            || receipt.plan_hash != intent.plan_hash
        {
            return Err(invalid());
        }
        let order_proven: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM orders WHERE installation_id=?1 AND account_key=?2
             AND intent_id=?3 AND order_id=?4 AND client_order_id=?5 AND state=?6 AND filled_qty=?7)",
            params![scope.0, scope.1, id, order_id, intent.client_order_id, intent.state.as_str(), exact(filled)],
            |r| r.get(0),
        )?;
        if !order_proven {
            return Err(invalid());
        }
        let mut bill_through = 0;
        for (source, partition) in [("fills", "SPOT"), ("bills", "account")] {
            let cursor = Self::entry_settlement_cursor_sql(db, Some(scope), source, partition)?
                .ok_or_else(invalid)?;
            if cursor.generation <= 0
                || !cursor.cursor.is_empty()
                || !cursor.coverage_gaps.is_empty()
                || cursor.watermark < venue_at
            {
                return Err(StoreError::Invalid("SPOT_SALE_SOURCE_INCOMPLETE"));
            }
            if source == "bills" {
                bill_through = cursor.watermark;
            }
        }
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
             USING(installation_id,account_key,fill_id)
             WHERE f.installation_id=?1 AND f.account_key=?2 AND f.intent_id=?3)",
            params![scope.0, scope.1, id],
            |r| r.get(0),
        )?;
        if pending {
            return Err(StoreError::Invalid("SPOT_SALE_PROJECTION_PENDING"));
        }
        Self::verify_cash_sale_inventory_sql(db, scope, &intent.instrument_id, &intent.plan)?;
        let mut query = db.prepare(
            "SELECT fill_id,trade_id,exchange_order_id,time,qty,price,fee,currency,side
             FROM fills WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
             ORDER BY fill_id LIMIT 1001",
        )?;
        let mut rows = query.query(params![scope.0, scope.1, id])?;
        let mut total = Decimal::ZERO;
        let mut proof_rows = Vec::new();
        let mut bills = std::collections::BTreeSet::new();
        while let Some(row) = rows.next()? {
            if proof_rows.len() >= 1000 {
                return Err(invalid());
            }
            let fill = Fill {
                fill_id: row.get(0)?,
                trade_id: row.get(1)?,
                exchange_order_id: row.get(2)?,
                time: row.get(3)?,
                qty: decimal(row.get::<_, String>(4)?)?,
                price: decimal(row.get::<_, String>(5)?)?,
                fee: decimal(row.get::<_, String>(6)?)?,
                currency: row.get(7)?,
                side: row.get(8)?,
                instrument_id: intent.instrument_id.clone(),
                intent_id: Some(id.clone()),
            };
            if fill.time > venue_at || fill.exchange_order_id != order_id {
                return Err(invalid());
            }
            Self::verify_managed_spot_sale_fill_sql(db, scope, intent, &fill)?;
            let source_bill = Self::verified_spot_fill_bill_id_sql(
                db,
                Some(scope),
                &fill,
                Some(&intent.client_order_id),
            )?
            .ok_or_else(invalid)?;
            // An empty bill address in a signed fill does not prevent later
            // settlement. The independent, uniquely matching account bill
            // supplies the address; a supplied address must still match.
            let (bill, bill_at) = Self::cash_sale_fee_bill_sql(
                db,
                scope,
                &fill,
                &source_bill,
                bill_through,
            )?;
            if !bills.insert(bill.clone()) {
                return Err(invalid());
            }
            total = total.checked_add(fill.qty).ok_or_else(invalid)?;
            proof_rows.push((fill, bill, bill_at));
        }
        if total != filled {
            return Err(invalid());
        }
        // Additional money events for this order, including late arrivals,
        // must not be silently excluded from the fixed terminal receipt.
        let mut q = db.prepare(
            "SELECT DISTINCT o.bill_id FROM bill_order_sources o
             JOIN bills b USING(installation_id,account_key,bill_id)
             JOIN finance_entries e ON e.installation_id=b.installation_id
              AND e.account_key=b.account_key AND e.economic_event_key=b.economic_event_key
             WHERE o.installation_id=?1 AND o.account_key=?2 AND o.exchange_order_id=?3",
        )?;
        for row in q.query_map(params![scope.0, scope.1, order_id], |r| {
            r.get::<_, String>(0)
        })? {
            if !bills.contains(&row?) {
                return Err(StoreError::Invalid("SPOT_SALE_LATE_BILL_UNRECONCILED"));
            }
        }
        if filled == Decimal::ZERO {
            let any_bill: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM bill_order_sources WHERE installation_id=?1
                 AND account_key=?2 AND exchange_order_id=?3)",
                params![scope.0, scope.1, order_id],
                |r| r.get(0),
            )?;
            if any_bill {
                return Err(invalid());
            }
        }
        Ok(format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    "okx.cash-sale-terminal/v1",
                    scope,
                    id,
                    &intent.plan_hash,
                    order_id,
                    filled,
                    proof_rows,
                ))
                .map_err(|_| invalid())?
            )
        ))
    }

    /// Match the independent account bill, not a second fee derived from
    /// the fill. The exact signed amount and currency belong to this trade.
    fn cash_sale_fee_bill_sql(
        db: &Connection,
        scope: (&str, &str),
        fill: &Fill,
        source_bill: &str,
        bill_through: i64,
    ) -> StoreResult<(String, i64)> {
        let mut query = db.prepare(
            "SELECT o.bill_id,e.amount,e.currency,b.time FROM bill_order_sources o
             JOIN bills b USING(installation_id,account_key,bill_id)
             JOIN finance_entries e ON e.installation_id=b.installation_id
              AND e.account_key=b.account_key AND e.economic_event_key=b.economic_event_key
             JOIN finance_source_links l ON l.installation_id=e.installation_id
              AND l.account_key=e.account_key AND l.entry_id=e.entry_id
              AND l.source_ref='bill:'||b.bill_id
             WHERE o.installation_id=?1 AND o.account_key=?2
              AND (?3='' OR o.bill_id=?3)
              AND o.instrument_id=?4 AND o.exchange_order_id=?5 AND o.trade_id=?6
              AND b.kind='2:2' AND e.component='FEE' AND e.allocation_leg='account'
              AND e.reverses_entry_id IS NULL AND e.currency=?7 AND e.amount=?8
             ORDER BY o.bill_id LIMIT 2",
        )?;
        let mut rows = query.query(params![
            scope.0,
            scope.1,
            source_bill,
            fill.instrument_id,
            fill.exchange_order_id,
            fill.trade_id,
            fill.currency,
            exact(fill.fee),
        ])?;
        let Some(row) = rows.next()? else {
            return Err(StoreError::Invalid("SPOT_SALE_FEE_BILL_UNPROVEN"));
        };
        let bill: String = row.get(0)?;
        let amount = decimal(row.get::<_, String>(1)?)?;
        let currency: String = row.get(2)?;
        let at: i64 = row.get(3)?;
        if rows.next()?.is_some() {
            return Err(StoreError::Invalid("SPOT_SALE_FEE_BILL_AMBIGUOUS"));
        }
        if bill.is_empty() || amount != fill.fee || currency != fill.currency || at < fill.time {
            return Err(StoreError::Invalid("SPOT_SALE_FEE_BILL_CONFLICT"));
        }
        if at > bill_through {
            return Err(StoreError::Invalid("SPOT_SALE_FEE_BILL_AFTER_FRONTIER"));
        }
        Ok((bill, at))
    }

    pub(crate) fn local_terminal_close_evidence_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
        order_id: &str,
        venue_filled: Decimal,
        venue_updated_at: i64,
    ) -> StoreResult<(Decimal, u64, u64, Decimal, String)> {
        let meta = Self::entry_settlement_identity_sql(db, scope)?;
        let intent = Self::find_intent_sql(db, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("LOCAL_CLOSE_INTENT_MISSING"))?;
        let contract = crate::finance::LinearUsdtContract::parse(&intent.instrument_id)
            .ok_or(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"))?;
        let partition = contract.fill_partition();
        let dated = contract.is_dated();
        if intent.risk_increase
            || !intent.state.terminal()
            || intent.exchange_order_id.as_deref() != Some(order_id)
            || venue_filled > intent.plan.quantity
            || venue_filled <= Decimal::ZERO
            || venue_updated_at <= 0
            || (dated
                && (scope.is_none()
                    || intent.plan.inverse
                    || intent.plan.settlement_currency != "USDT"
                    || !matches!(intent.plan.operation.as_str(), "close" | "reduce")))
        {
            return Err(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"));
        }
        let receipt = Self::reservation_receipt_sql(db, scope, id, CentralReceiptView::Retained)?
            .ok_or(StoreError::Invalid("LOCAL_CLOSE_RECEIPT_MISSING"))?;
        let local_key = format!("local:{id}");
        if receipt.reservation_key != local_key
            || receipt.account_key != meta.account_key
            || receipt.plan_hash != intent.plan_hash
        {
            return Err(StoreError::Invalid("LOCAL_CLOSE_RECEIPT_MISMATCH"));
        }
        for (source, partition) in [("fills", partition), ("bills", "account")] {
            let cursor = Self::entry_settlement_cursor_sql(db, scope, source, partition)?
                .ok_or(StoreError::Invalid("LOCAL_CLOSE_SOURCE_MISSING"))?;
            if cursor.generation <= 0
                || !cursor.cursor.is_empty()
                || !cursor.coverage_gaps.is_empty()
                || cursor.watermark < venue_updated_at
            {
                return Err(StoreError::Invalid("LOCAL_CLOSE_SOURCE_INCOMPLETE"));
            }
        }
        let dated_frontier = if dated {
            let state = Self::source_capture_state_sql(db, scope)?;
            let (installation, account) =
                scope.ok_or(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"))?;
            let posted: Option<i64> = db.query_row(
                "SELECT begin_post_at FROM intents WHERE installation_id=?1
                 AND account_key=?2 AND intent_id=?3",
                params![installation, account, id],
                |r| r.get(0),
            )?;
            let posted = posted
                .filter(|at| *at > 0 && *at <= venue_updated_at)
                .ok_or(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"))?;
            Some((
                super::super::captured_fills::futures_history_frontier(&state, venue_updated_at)?,
                posted,
            ))
        } else {
            None
        };
        // Read each attributed close fill (including unmatched records) so
        // an INNER JOIN cannot silently conceal an unpaid or unlinked fee.
        let mut total = Decimal::ZERO;
        let mut proof_rows = Vec::new();
        {
            let mut q = db.prepare(if scope.is_some() {
                entry_read!(
                    "SELECT f.fill_id,f.qty,f.fee,f.currency,f.trade_id,
                        s.bill_id,s.direction
                 FROM fills f LEFT JOIN swap_fill_sources s ON s.fill_id=f.fill_id
                 WHERE f.intent_id=?3 AND f.exchange_order_id=?4
                 ORDER BY f.fill_id LIMIT 1001"
                )
            } else {
                "SELECT f.fill_id,f.qty,f.fee,f.currency,f.trade_id,
                        s.bill_id,s.direction
                 FROM fills f LEFT JOIN swap_fill_sources s ON s.fill_id=f.fill_id
                 WHERE f.intent_id=?1 AND f.exchange_order_id=?2
                 ORDER BY f.fill_id LIMIT 1001"
            })?;
            let mut rows = q.query(rusqlite::params_from_iter(entry_source_values(
                scope,
                vec![id.to_owned().into(), order_id.to_owned().into()],
            )))?;
            while let Some(row) = rows.next()? {
                if proof_rows.len() >= 1000 {
                    return Err(StoreError::Invalid("LOCAL_CLOSE_FILLS_UNBOUNDED"));
                }
                let fill_id: String = row.get(0)?;
                let qty = decimal(row.get::<_, String>(1)?)?;
                let fee = decimal(row.get::<_, String>(2)?)?;
                let currency: String = row.get(3)?;
                let trade: String = row.get(4)?;
                let bill: Option<String> = row.get(5)?;
                let direction: Option<String> = row.get(6)?;
                if qty <= Decimal::ZERO || trade.is_empty() {
                    return Err(StoreError::Invalid("LOCAL_CLOSE_FILL_OR_BILL_UNVERIFIED"));
                }
                let bill = if let Some((frontier, began_post)) = dated_frontier {
                    let (installation, account) =
                        scope.ok_or(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"))?;
                    let bound =
                        Self::bind_futures_history_fill_sql(db, installation, account, &fill_id)?;
                    if !matches!(
                        bound.effect,
                        crate::finance::FuturesHistoricalEffect::Reduce { .. }
                    ) || bound.contracts != qty
                        || bound.at_ms < began_post
                        || bound.at_ms > venue_updated_at
                        || currency != "USDT"
                    {
                        return Err(StoreError::Invalid("LOCAL_CLOSE_FILL_OR_BILL_UNVERIFIED"));
                    }
                    let (posted, reported): (i64, String) = db.query_row(
                        "SELECT b.time,s.reported_fee FROM futures_bill_sources s
                         JOIN bills b USING(installation_id,account_key,bill_id)
                         WHERE s.installation_id=?1 AND s.account_key=?2 AND s.bill_id=?3",
                        params![installation, account, bound.bill_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                    if posted < bound.at_ms
                        || posted > frontier
                        || Decimal::from_str_exact(&reported).ok() != Some(fee)
                    {
                        return Err(StoreError::Invalid("LOCAL_CLOSE_FEE_BILL_UNVERIFIED"));
                    }
                    bound.bill_id
                } else {
                    if direction.as_deref() != Some("CLOSE")
                        || bill.as_deref().is_none_or(str::is_empty)
                    {
                        return Err(StoreError::Invalid("LOCAL_CLOSE_FILL_OR_BILL_UNVERIFIED"));
                    }
                    bill.unwrap()
                };
                // Verify the separate bill's exact trade/order provenance and
                // canonical fee entry; two candidate bills never count as one.
                let mut evidence = db.prepare(if scope.is_some() {
                    entry_read!(
                        "SELECT e.amount,e.currency FROM bill_order_sources o
                     JOIN bills b ON b.bill_id=o.bill_id
                     JOIN finance_entries e ON e.economic_event_key=b.economic_event_key
                       AND e.component='FEE' AND e.allocation_leg='account'
                     WHERE o.bill_id=?3 AND o.instrument_id=?4
                       AND o.exchange_order_id=?5 AND o.trade_id=?6
                     LIMIT 2"
                    )
                } else {
                    "SELECT e.amount,e.currency FROM bill_order_sources o
                     JOIN bills b ON b.bill_id=o.bill_id
                     JOIN finance_entries e ON e.economic_event_key=b.economic_event_key
                       AND e.component='FEE' AND e.allocation_leg='account'
                     WHERE o.bill_id=?1 AND o.instrument_id=?2
                       AND o.exchange_order_id=?3 AND o.trade_id=?4
                     LIMIT 2"
                })?;
                let matched = evidence
                    .query_map(
                        rusqlite::params_from_iter(entry_source_values(
                            scope,
                            vec![
                                bill.clone().into(),
                                intent.instrument_id.clone().into(),
                                order_id.to_owned().into(),
                                trade.clone().into(),
                            ],
                        )),
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                // An explicitly reported zero FUTURES fee has no cash
                // journal row. The original paired native bill already
                // proves zero; a missing nonzero fee never passes.
                if !(dated && fee == Decimal::ZERO && matched.is_empty())
                    && (matched.len() != 1
                        || decimal(matched[0].0.clone())? != fee
                        || matched[0].1 != currency)
                {
                    return Err(StoreError::Invalid("LOCAL_CLOSE_FEE_BILL_UNVERIFIED"));
                }
                total = total
                    .checked_add(qty)
                    .ok_or(StoreError::Invalid("LOCAL_CLOSE_QUANTITY_OVERFLOW"))?;
                proof_rows.push((
                    fill_id,
                    trade,
                    bill,
                    qty.to_string(),
                    fee.to_string(),
                    currency,
                ));
            }
        }
        if proof_rows.is_empty() || total != venue_filled {
            return Err(StoreError::Invalid("LOCAL_CLOSE_FILL_SUM_MISMATCH"));
        }
        let fill_count = proof_rows.len() as u64;
        let mut fee_usdt = Decimal::ZERO;
        let mut linked_bills = std::collections::BTreeSet::new();
        for row in &proof_rows {
            fee_usdt = fee_usdt
                .checked_add(decimal(row.4.clone())?)
                .ok_or(StoreError::Invalid("LOCAL_CLOSE_FEE_OVERFLOW"))?;
            if !linked_bills.insert(row.2.clone()) {
                return Err(StoreError::Invalid("LOCAL_CLOSE_DUPLICATE_BILL"));
            }
        }
        let bill_count = linked_bills.len() as u64;
        let proof = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    "okx.local-terminal-close/v1",
                    meta.account_key.as_str(),
                    meta.installation_id.as_str(),
                    id,
                    order_id,
                    intent.plan_hash.as_str(),
                    venue_filled.to_string(),
                    proof_rows
                ))
                .map_err(|_| StoreError::Invalid("LOCAL_CLOSE_PROOF_SERIALIZATION"))?
            )
        );
        Ok((total, fill_count, bill_count, fee_usdt, proof))
    }
}
