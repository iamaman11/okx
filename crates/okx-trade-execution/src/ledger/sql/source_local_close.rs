//! Original local Close fill and separate billed-fee proof, namespace scoped.
use super::super::*;
use super::source_entry_costs::{entry_read, entry_source_values};
use sha2::{Digest, Sha256};

struct CashSaleSources {
    rows: Vec<(Fill, String, i64)>,
    base_debit: Decimal,
    quote_credit: Decimal,
}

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
        let (proof, request_hash) = match product {
            TradeIntentReadback::CashSpotSale(intent) => (
                Self::cash_sale_terminal_proof_sql(
                    tx,
                    scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?,
                    &intent,
                    order_id,
                    filled,
                    venue_at,
                )?
                .0,
                intent.request_hash,
            ),
            TradeIntentReadback::Contract(intent) => {
                let proof = Self::local_terminal_close_evidence_sql(
                    tx, scope, id, order_id, filled, venue_at,
                )?
                .4;
                Self::require_local_contract_flat_sql(tx, scope, &intent)?;
                (proof, intent.request_hash)
            }
            TradeIntentReadback::CashSpot(_) => {
                return Err(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"));
            }
        };
        Self::acknowledge_local_terminal_proof_sql(tx, scope, id, &request_hash, &proof, now)
    }

    /// Flat completion must be proved again inside the original SQL write
    /// transaction for both contract products. A venue snapshot observed by
    /// Engine before this transaction cannot exclude a newly projected lot.
    fn require_local_contract_flat_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        intent: &StoredIntent,
    ) -> StoreResult<()> {
        let dated = crate::finance::LinearUsdtContract::parse(&intent.instrument_id)
            .is_some_and(crate::finance::LinearUsdtContract::is_dated);
        let reason = if dated {
            "LOCAL_CLOSE_FUTURES_POSITION_UNRECONCILED"
        } else {
            "LOCAL_CLOSE_POSITION_UNRECONCILED"
        };
        let lots = Self::active_lots_sql(tx, scope, &intent.instrument_id)?;
        if intent.plan.operation == "reduce"
            && lots.iter().any(|lot| lot.remaining_qty > Decimal::ZERO)
        {
            return Err(StoreError::Invalid("LOCAL_REDUCE_PROTECTION_REQUIRED"));
        }
        if lots.iter().any(|lot| lot.remaining_qty != Decimal::ZERO) {
            return Err(StoreError::Invalid(reason));
        }
        if let Some((installation, account)) = scope {
            let unresolved: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
                 USING(installation_id,account_key,fill_id)
                 WHERE p.installation_id=?1 AND p.account_key=?2 AND f.instrument_id=?3)
                 OR EXISTS(SELECT 1 FROM position_lots
                 WHERE installation_id=?1 AND account_key=?2 AND instrument_id=?3
                 AND remaining_qty<>'0')",
                params![installation, account, intent.instrument_id],
                |r| r.get(0),
            )?;
            if unresolved {
                return Err(StoreError::Invalid(reason));
            }
        } else if dated {
            return Err(StoreError::Invalid("LOCAL_CLOSE_TERMINAL_PROOF_INVALID"));
        }
        Ok(())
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
    ) -> StoreResult<(String, Decimal)> {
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
        Self::verify_cash_sale_inventory_sql(db, scope, &intent.instrument_id, &intent.plan)?;
        let sources = Self::cash_sale_sources_sql(
            db,
            scope,
            &intent.instrument_id,
            order_id,
            Some(id),
            &intent.client_order_id,
            filled,
            venue_at,
            |fill| Self::verify_managed_spot_sale_fill_sql(db, scope, intent, fill),
        )?;
        let digest = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    "okx.cash-sale-terminal/v1",
                    scope,
                    id,
                    &intent.plan_hash,
                    order_id,
                    filled,
                    sources.rows,
                ))
                .map_err(|_| invalid())?
            )
        );
        Ok((digest, sources.base_debit))
    }

    /// The same native coverage, projected fills and independent fee bills
    /// prove both manual and protective sales. The caller supplies only the
    /// product-specific immutable ownership and quantity check.
    #[expect(
        clippy::too_many_arguments,
        reason = "Bind exact native sale source identity."
    )]
    fn cash_sale_sources_sql(
        db: &Connection,
        scope: (&str, &str),
        instrument: &str,
        order_id: &str,
        id: Option<&String>,
        client: &str,
        filled: Decimal,
        venue_at: i64,
        verify: impl Fn(&Fill) -> StoreResult<()>,
    ) -> StoreResult<CashSaleSources> {
        let invalid = || StoreError::Invalid("SPOT_SALE_TERMINAL_PROOF_UNPROVEN");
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
             WHERE f.installation_id=?1 AND f.account_key=?2
             AND (f.exchange_order_id=?3 OR (?4 IS NOT NULL AND f.intent_id=?4)))",
            params![scope.0, scope.1, order_id, id],
            |r| r.get(0),
        )?;
        if pending {
            return Err(StoreError::Invalid("SPOT_SALE_PROJECTION_PENDING"));
        }
        let mut query = db.prepare(
            "SELECT fill_id,trade_id,exchange_order_id,time,qty,price,fee,currency,side,intent_id,instrument_id
             FROM fills WHERE installation_id=?1 AND account_key=?2
             AND (exchange_order_id=?3 OR (?4 IS NOT NULL AND intent_id=?4))
             ORDER BY fill_id LIMIT 1001",
        )?;
        let mut rows = query.query(params![scope.0, scope.1, order_id, id])?;
        let mut total = Decimal::ZERO;
        let mut debit = Decimal::ZERO;
        let mut credit = Decimal::ZERO;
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
                intent_id: row.get(9)?,
                instrument_id: row.get(10)?,
            };
            if fill.time > venue_at
                || fill.exchange_order_id != order_id
                || fill.instrument_id != instrument
                || fill.intent_id.as_ref() != id
            {
                return Err(invalid());
            }
            verify(&fill)?;
            let source_bill =
                Self::verified_spot_fill_bill_id_sql(db, Some(scope), &fill, Some(client))?
                    .ok_or(StoreError::Invalid("SPOT_SALE_FILL_BILL_UNVERIFIED"))?;
            let (bill, bill_at) =
                Self::cash_sale_fee_bill_sql(db, scope, &fill, &source_bill, bill_through)?;
            if !bills.insert(bill.clone()) {
                return Err(invalid());
            }
            let effect = crate::finance::cash_spot_fill_effect(&fill)?;
            total = total.checked_add(fill.qty).ok_or_else(invalid)?;
            debit = debit.checked_sub(effect.base_delta).ok_or_else(invalid)?;
            credit = credit.checked_add(effect.quote_delta).ok_or_else(invalid)?;
            proof_rows.push((fill, bill, bill_at));
        }
        if total != filled {
            return Err(StoreError::Invalid("SPOT_SALE_FILL_TOTAL_MISMATCH"));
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
        Ok(CashSaleSources {
            rows: proof_rows,
            base_debit: debit,
            quote_credit: credit,
        })
    }

    /// Recompute exact terminal stop settlement from retained native facts.
    /// No new order, risk grant, or central release is performed here.
    fn cash_stop_terminal_proof_sql(
        db: &Connection,
        scope: (&str, &str),
        terminals: &[crate::finance::CashSpotStopTerminal],
    ) -> StoreResult<crate::finance::CashSpotStopSettlement> {
        let invalid = || StoreError::Invalid("SPOT_STOP_TERMINAL_PROOF_UNPROVEN");
        let first = &terminals.first().ok_or_else(invalid)?.binding;
        let claim = Self::cash_stop_claim_by_client_sql(
            db,
            scope,
            &first.original_intent_id,
            &first.stop_client_id,
        )?;
        let bindings = Self::cash_stop_trigger_set_sql(db, scope, &claim)?;
        let mut terminals = terminals.to_vec();
        terminals.sort_by(|a, b| a.binding.order_id.cmp(&b.binding.order_id));
        if bindings.len() != terminals.len() {
            return Err(invalid());
        }
        let mut debit = Decimal::ZERO;
        let mut credit = Decimal::ZERO;
        let mut proof_rows = Vec::new();
        for (t, terminal) in bindings.iter().zip(&terminals) {
            if t != &terminal.binding
                || !matches!(terminal.state, IntentState::Filled | IntentState::Cancelled)
                || terminal.filled_base < Decimal::ZERO
                || terminal.filled_base > t.order_base
                || (terminal.state == IntentState::Filled && terminal.filled_base != t.order_base)
                || terminal.venue_updated_at_ms < t.order_created_at_ms
            {
                return Err(invalid());
            }
            let sources = Self::cash_sale_sources_sql(
                db,
                scope,
                &t.instrument_id,
                &t.order_id,
                None,
                &t.order_client_id,
                terminal.filled_base,
                terminal.venue_updated_at_ms,
                |fill| Self::verify_cash_stop_fill_sql(db, scope, t, &claim, fill),
            )?;
            debit = debit.checked_add(sources.base_debit).ok_or_else(invalid)?;
            credit = credit
                .checked_add(sources.quote_credit)
                .ok_or_else(invalid)?;
            proof_rows.push(sources.rows);
        }
        let remaining = claim
            .input
            .owned_base
            .checked_sub(debit)
            .ok_or_else(invalid)?;
        if remaining < Decimal::ZERO || debit > claim.quote.upper_base_debit {
            return Err(invalid());
        }
        let source_digest = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&("okx.cash-stop-terminal/v2", scope, &terminals, proof_rows))
                    .map_err(|_| invalid())?,
            )
        );
        Ok(crate::finance::CashSpotStopSettlement {
            stop_client_id: claim.client_order_id,
            terminals,
            base_debit: debit,
            net_quote_credit: credit,
            remaining_base: remaining,
            source_digest,
        })
    }

    pub(crate) fn settle_cash_stop_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        terminals: &[crate::finance::CashSpotStopTerminal],
        now: i64,
    ) -> StoreResult<crate::finance::CashSpotStopSettlement> {
        let t = &terminals
            .first()
            .ok_or(StoreError::Invalid("SPOT_STOP_TERMINAL_PROOF_UNPROVEN"))?
            .binding;
        if terminals
            .iter()
            .any(|child| now < child.venue_updated_at_ms)
        {
            return Err(StoreError::Invalid("SPOT_STOP_TERMINAL_TIME_INVALID"));
        }
        let key = format!("cash-stop-terminal:{}", t.stop_client_id);
        let proof = Self::cash_stop_terminal_proof_sql(tx, scope, terminals)?;
        let body = serde_json::to_string(&proof)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_TERMINAL_ENCODING"))?;
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &key)? {
            if prior.kind != "CASH_SPOT_STOP_TERMINAL"
                || prior.request_hash != t.original_plan_hash
                || prior.result_ref != body
            {
                return Err(StoreError::Invalid("SPOT_STOP_TERMINAL_CONFLICT"));
            }
            return Ok(proof);
        }
        // Only the first commit requires the exact immediate residual.
        let owned = Self::verify_cash_owned_inventory_sql(
            tx,
            scope,
            &t.instrument_id,
            &t.original_intent_id,
            &t.original_plan_hash,
        )?;
        if owned != proof.remaining_base {
            return Err(StoreError::Invalid("SPOT_STOP_TERMINAL_LOTS_MISMATCH"));
        }
        tx.execute(
            "INSERT INTO operation_receipts
             (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,'CASH_SPOT_STOP_TERMINAL',?4,?5,?6)",
            params![scope.0, scope.1, key, t.original_plan_hash, body, now],
        )?;
        Ok(proof)
    }

    fn verify_cash_stop_no_child_sql(
        db: &Connection,
        scope: (&str, &str),
        proof: &crate::finance::CashSpotStopNoChild,
        at: i64,
    ) -> StoreResult<()> {
        let id = &proof.original_intent_id;
        let denied = || StoreError::Invalid("SPOT_STOP_NO_CHILD_PROOF_UNVERIFIED");
        let claim = Self::cash_stop_claim_by_client_sql(db, scope, id, &proof.stop_client_id)?;
        let valid_state = match proof.state.as_str() {
            "canceled" => matches!(proof.failure_code.as_str(), "" | "0"),
            "order_failed" => proof.failure_code.parse::<u32>().is_ok_and(|code| code > 0),
            _ => false,
        };
        if !valid_state
            || proof.original_plan_hash != claim.original_plan_hash
            || proof.instrument_id != claim.instrument_id
            || proof.stop_client_id != claim.client_order_id
            || proof.algo_id.is_empty()
            || !proof.algo_id.bytes().all(|b| b.is_ascii_digit())
            || proof.venue_updated_at_ms < claim.claimed_at_ms
            || proof.inventory_read_at_ms < proof.venue_updated_at_ms
            || at < proof.inventory_read_at_ms
            || proof.source_digest.len() != 64
            || !proof.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
            || Self::operation_sql(
                db,
                Some(scope),
                &format!("cash-stop-trigger:{}", claim.client_order_id),
            )?
            .is_some()
            || Self::operation_sql(
                db,
                Some(scope),
                &format!("cash-stop-terminal:{}", claim.client_order_id),
            )?
            .is_some()
        {
            return Err(denied());
        }
        Self::verify_cash_stop_algo_owner_sql(db, scope, &claim.client_order_id, &proof.algo_id)?;
        if Self::cash_spot_stop_claim_sql(db, scope, id)?.as_ref() == Some(&claim)
            && let Some(live) = Self::protection_sql(db, Some(scope), id)?
            && (live.algo_id != proof.algo_id || live.verified_at > proof.inventory_read_at_ms)
        {
            return Err(denied());
        }
        Ok(())
    }

    /// Persist no-child evidence before source capture so an external sale
    /// is no longer mistaken for a possible child of this terminal stop.
    /// The sale reservation still requires complete financial coverage.
    pub(crate) fn record_cash_stop_no_child_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        proof: &crate::finance::CashSpotStopNoChild,
        now: i64,
    ) -> StoreResult<crate::finance::CashSpotStopNoChild> {
        Self::verify_cash_stop_no_child_sql(tx, scope, proof, now)?;
        let key = format!("cash-stop-no-child:{}", proof.stop_client_id);
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &key)? {
            let saved: crate::finance::CashSpotStopNoChild =
                serde_json::from_str(&prior.result_ref)
                    .map_err(|_| StoreError::Invalid("SPOT_STOP_NO_CHILD_CORRUPT"))?;
            let mut same = proof.clone();
            same.source_digest = saved.source_digest.clone();
            same.inventory_read_at_ms = saved.inventory_read_at_ms;
            if prior.kind != "CASH_SPOT_STOP_NO_CHILD"
                || prior.request_hash != proof.original_plan_hash
                || saved != same
                || proof.inventory_read_at_ms < saved.inventory_read_at_ms
            {
                return Err(StoreError::Invalid("SPOT_STOP_NO_CHILD_CONFLICT"));
            }
            return Ok(saved);
        }
        let owned = Self::verify_cash_owned_inventory_sql(
            tx,
            scope,
            &proof.instrument_id,
            &proof.original_intent_id,
            &proof.original_plan_hash,
        )?;
        let claim = Self::cash_spot_stop_claim_sql(tx, scope, &proof.original_intent_id)?
            .ok_or(StoreError::Invalid("SPOT_STOP_CLAIM_MISSING"))?;
        if claim.client_order_id != proof.stop_client_id || owned != claim.input.owned_base {
            return Err(StoreError::Invalid("SPOT_STOP_NO_CHILD_LOTS_MISMATCH"));
        }
        let body = serde_json::to_string(proof)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_NO_CHILD_ENCODING"))?;
        tx.execute(
            "INSERT INTO operation_receipts
             (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,'CASH_SPOT_STOP_NO_CHILD',?4,?5,?6)",
            params![scope.0, scope.1, key, proof.original_plan_hash, body, now],
        )?;
        Ok(proof.clone())
    }

    fn cash_stop_no_child_released_sql(
        db: &Connection,
        scope: (&str, &str),
        claim: &crate::finance::CashSpotStopClaim,
        funds_at: i64,
    ) -> StoreResult<Option<String>> {
        let Some(prior) = Self::operation_sql(
            db,
            Some(scope),
            &format!("cash-stop-no-child:{}", claim.client_order_id),
        )?
        else {
            return Ok(None);
        };
        let saved: crate::finance::CashSpotStopNoChild = serde_json::from_str(&prior.result_ref)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_NO_CHILD_CORRUPT"))?;
        if prior.kind != "CASH_SPOT_STOP_NO_CHILD"
            || prior.request_hash != saved.original_plan_hash
            || saved.original_intent_id != claim.original_intent_id
            || saved.stop_client_id != claim.client_order_id
            || funds_at <= prior.committed_at
        {
            return Ok(None);
        }
        Self::verify_cash_stop_no_child_sql(db, scope, &saved, prior.committed_at)?;
        for (source, partition) in [("fills", "SPOT"), ("bills", "account")] {
            let Some(cursor) =
                Self::entry_settlement_cursor_sql(db, Some(scope), source, partition)?
            else {
                return Ok(None);
            };
            if cursor.generation <= 0
                || !cursor.cursor.is_empty()
                || !cursor.coverage_gaps.is_empty()
                || cursor.watermark < saved.inventory_read_at_ms
            {
                return Ok(None);
            }
        }
        Ok(Some(saved.source_digest))
    }

    /// A later sale may reuse only a terminal marker revalidated against
    /// all retained fills/bills and a strictly newer signed balance.
    pub(super) fn cash_stop_terminal_released_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
        funds_at: i64,
    ) -> StoreResult<bool> {
        let claims = Self::cash_stop_claims_sql(db, scope, id)?;
        if claims.is_empty() {
            return Ok(false);
        }
        for claim in &claims {
            if Self::cash_stop_attempt_release_sql(db, scope, claim, funds_at)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A terminal attempt contributes exactly its own actual asset debit.
    /// A canceled no-child attempt contributes zero, never a modeled sale.
    fn cash_stop_attempt_release_sql(
        db: &Connection,
        scope: (&str, &str),
        claim: &crate::finance::CashSpotStopClaim,
        funds_at: i64,
    ) -> StoreResult<Option<(Decimal, String)>> {
        let Some(prior) = Self::operation_sql(
            db,
            Some(scope),
            &format!("cash-stop-terminal:{}", claim.client_order_id),
        )?
        else {
            return Ok(
                Self::cash_stop_no_child_released_sql(db, scope, claim, funds_at)?
                    .map(|digest| (Decimal::ZERO, digest)),
            );
        };
        let saved: crate::finance::CashSpotStopSettlement = serde_json::from_str(&prior.result_ref)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_TERMINAL_CORRUPT"))?;
        if prior.kind != "CASH_SPOT_STOP_TERMINAL"
            || prior.request_hash != claim.original_plan_hash
            || saved.stop_client_id != claim.client_order_id
            || saved.terminals.is_empty()
            || saved.terminals.iter().any(|child| {
                child.binding.original_intent_id != claim.original_intent_id
                    || child.binding.stop_client_id != claim.client_order_id
                    || prior.committed_at < child.venue_updated_at_ms
            })
            || funds_at <= prior.committed_at
            || Self::operation_sql(
                db,
                Some(scope),
                &format!("cash-stop-no-child:{}", claim.client_order_id),
            )?
            .is_some()
        {
            return Ok(None);
        }
        if Self::cash_stop_terminal_proof_sql(db, scope, &saved.terminals)? != saved {
            return Ok(None);
        }
        Ok(Some((saved.base_debit, saved.source_digest)))
    }

    /// Re-attest the immutable purchase and its current covered fee/bill
    /// evidence without writing a new settlement or accepting late costs.
    /// Both active protected exposure and final release need this proof.
    pub(crate) fn verify_cash_entry_settlement_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        entry: &EntrySettlementEvidence,
        reason: &'static str,
    ) -> StoreResult<()> {
        let denied = || StoreError::Invalid(reason);
        let mut frontier = i64::MAX;
        for (source, partition) in [("fills", "SPOT"), ("bills", "account")] {
            let cursor = Self::entry_settlement_cursor_sql(tx, Some(scope), source, partition)?
                .ok_or_else(denied)?;
            if cursor.generation <= 0
                || !cursor.cursor.is_empty()
                || !cursor.coverage_gaps.is_empty()
            {
                return Err(denied());
            }
            frontier = frontier.min(cursor.watermark);
        }
        let changes = tx.total_changes();
        if Self::bind_terminal_entry_settlement_sql(
            tx,
            Some(scope),
            id,
            entry.venue_update_ms,
            entry.venue_filled_quantity,
            frontier,
        )? != *entry
            || tx.total_changes() != changes
        {
            return Err(denied());
        }
        // Also check the latest covered frontier, not just the frozen entry
        // receipt: later unmatched cash fees invalidate the proof.
        let current = Self::intent_fee_bill_evidence_sql(tx, Some(scope), id, frontier)?;
        if current.fill.filled_quantity != entry.venue_filled_quantity
            || current
                .fill
                .gross_notional_usdt
                .checked_add(current.conservative_verified_fee_usdt)
                != Some(entry.booked_notional_and_fee_usdt)
        {
            return Err(denied());
        }
        Ok(())
    }

    /// Before releasing a positive SPOT entry, prove conservation of its
    /// native BASE against every reducing execution and immutable receipt.
    /// No empty/missing lot, derivative position census, or stale ACK can
    /// substitute for the original signed purchase and sale facts.
    pub(crate) fn cash_spot_flat_close_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        entry: &EntrySettlementEvidence,
        read_floor: i64,
    ) -> StoreResult<String> {
        let denied = || StoreError::Invalid("SPOT_CENTRAL_FLAT_UNPROVEN");
        let Some(TradeIntentReadback::CashSpot(buy)) =
            Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?
        else {
            return Err(denied());
        };
        if !matches!(buy.state, IntentState::Filled | IntentState::Cancelled)
            || entry.intent_id != id
            || entry.account_key != scope.1
            || entry.plan_hash != buy.plan_hash
            || entry.venue_filled_quantity <= Decimal::ZERO
            || buy.exchange_order_id.as_deref() != Some(entry.venue_order_id.as_str())
            || read_floor <= entry.venue_update_ms
            || Self::entry_late_pending_sql(tx, Some(scope), id)?
            || Self::verify_cash_owned_inventory_sql(
                tx,
                scope,
                &buy.instrument_id,
                id,
                &buy.plan_hash,
            )? != Decimal::ZERO
        {
            return Err(denied());
        }
        Self::verify_cash_entry_settlement_sources_sql(
            tx,
            scope,
            id,
            entry,
            "SPOT_CENTRAL_FLAT_UNPROVEN",
        )?;
        let mut acquired = Decimal::ZERO;
        let mut gross = Decimal::ZERO;
        let mut query = tx.prepare(
            "SELECT fill_id,trade_id,exchange_order_id,time,qty,price,fee,currency,side
             FROM fills WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
             ORDER BY fill_id",
        )?;
        let mut rows = query.query(params![scope.0, scope.1, id])?;
        while let Some(row) = rows.next()? {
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
                instrument_id: buy.instrument_id.clone(),
                intent_id: Some(id.into()),
            };
            Self::verify_managed_spot_buy_fill_sql(tx, scope, &buy, &fill)?;
            Self::verified_spot_fill_bill_id_sql(
                tx,
                Some(scope),
                &fill,
                Some(&buy.client_order_id),
            )?
            .ok_or_else(denied)?;
            let effect = crate::finance::cash_spot_fill_effect(&fill)?;
            acquired = acquired.checked_add(effect.base_delta).ok_or_else(denied)?;
            gross = gross.checked_add(fill.qty).ok_or_else(denied)?;
        }
        if gross != entry.venue_filled_quantity || acquired <= Decimal::ZERO {
            return Err(denied());
        }
        let mut debited = Decimal::ZERO;
        let mut proofs = Vec::new();
        let claims = Self::cash_stop_claims_sql(tx, scope, id)?;
        if claims.is_empty() && Self::protection_sql(tx, Some(scope), id)?.is_some() {
            return Err(denied());
        }
        for claim in &claims {
            // Distinguish a valid stop receipt awaiting a later census from
            // missing or inconsistent ownership. Do not waive the strict
            // post-commit source frontier used by the release verifier.
            if let Some(terminal) = Self::operation_sql(
                tx,
                Some(scope),
                &format!("cash-stop-terminal:{}", claim.client_order_id),
            )? && terminal.kind == "CASH_SPOT_STOP_TERMINAL"
                && terminal.request_hash == claim.original_plan_hash
                && read_floor <= terminal.committed_at
            {
                return Err(StoreError::Invalid(
                    "SPOT_STOP_TERMINAL_CENSUS_PRECEDES_RECEIPT",
                ));
            }
            let (debit, digest) =
                Self::cash_stop_attempt_release_sql(tx, scope, claim, read_floor)?
                    .ok_or_else(denied)?;
            debited = debited.checked_add(debit).ok_or_else(denied)?;
            proofs.push(digest);
        }
        let mut sales = tx.prepare(
            "SELECT i.intent_id FROM intents i JOIN intent_plans p
             USING(installation_id,account_key,intent_id)
             WHERE i.installation_id=?1 AND i.account_key=?2 AND p.product='spot'
             AND p.operation='close' AND json_extract(p.cash_plan,'$.original_intent_id')=?3
             ORDER BY i.intent_id LIMIT 1001",
        )?;
        let mut count = 0;
        for row in sales.query_map(params![scope.0, scope.1, id], |r| r.get::<_, String>(0))? {
            count += 1;
            if count > 1000 {
                return Err(denied());
            }
            let sale_id = row?;
            let Some(TradeIntentReadback::CashSpotSale(sale)) =
                Self::find_product_intent_sql(tx, Some(scope), "intent_id", &sale_id)?
            else {
                return Err(denied());
            };
            if sale.plan.original_plan_hash != buy.plan_hash
                || sale.instrument_id != buy.instrument_id
            {
                return Err(denied());
            }
            if sale.exchange_order_id.is_none() {
                let unsent: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM intents i WHERE i.installation_id=?1
                     AND i.account_key=?2 AND i.intent_id=?3 AND i.begin_post_at IS NULL
                     AND i.state IN('PREPARED','REJECTED')
                     AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.installation_id=i.installation_id
                       AND r.account_key=i.account_key AND r.intent_id=i.intent_id AND r.state<>'RELEASED')
                     AND NOT EXISTS(SELECT 1 FROM orders o WHERE o.installation_id=i.installation_id
                       AND o.account_key=i.account_key AND o.intent_id=i.intent_id)
                     AND NOT EXISTS(SELECT 1 FROM fills f WHERE f.installation_id=i.installation_id
                       AND f.account_key=i.account_key AND f.intent_id=i.intent_id))",
                    params![scope.0, scope.1, sale_id],
                    |r| r.get(0),
                )?;
                if unsent {
                    continue;
                }
                // A proven post-claim abandonment has no venue execution.
                // Keep the original BEGIN_POST history and verify the exact
                // local release before excluding it from sold-base totals.
                if let Some(proof) =
                    Self::unsent_release_receipt_sql(tx, Some(scope.0), scope.1, &sale_id)?
                {
                    let receipt = Self::reservation_receipt_sql(
                        tx,
                        Some(scope),
                        &sale_id,
                        CentralReceiptView::Retained,
                    )?
                    .ok_or_else(denied)?;
                    let release = Self::operation_sql(
                        tx,
                        Some(scope),
                        &format!("central-release:{}", proof.reservation_key),
                    )?
                    .ok_or_else(denied)?;
                    let encoded = serde_json::to_vec(&proof).map_err(|_| denied())?;
                    let expected = format!("local-unsent-sql:{:x}", Sha256::digest(encoded));
                    let released: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM risk_receipts WHERE installation_id=?1
                         AND account_key=?2 AND intent_id=?3 AND state='RELEASED'
                         AND reservation_key='local:'||intent_id)",
                        params![scope.0, scope.1, sale_id],
                        |row| row.get(0),
                    )?;
                    if !released
                        || proof.reservation_key != format!("local:{sale_id}")
                        || receipt.reservation_key != proof.reservation_key
                        || release.kind != "CENTRAL_RELEASE"
                        || release.request_hash != receipt.receipt_hash
                        || release.result_ref != expected
                        || release.committed_at >= read_floor
                    {
                        return Err(denied());
                    }
                    continue;
                }
                let terminal =
                    Self::operation_sql(tx, Some(scope), &format!("terminal:{sale_id}"))?
                        .ok_or_else(denied)?;
                let release = Self::operation_sql(
                    tx,
                    Some(scope),
                    &format!("local-terminal-release:{sale_id}"),
                )?
                .ok_or_else(denied)?;
                Self::verify_cash_sale_rejection_sql(tx, scope, &sale_id, &terminal.result_ref)?;
                if sale.state != IntentState::Rejected
                    || terminal.kind != "TERMINAL"
                    || release.kind != "LOCAL_TERMINAL_RELEASE"
                    || release.request_hash != sale.request_hash
                    || terminal.request_hash != sale.request_hash
                    || release.result_ref != terminal.result_ref
                    || release.committed_at >= read_floor
                {
                    return Err(denied());
                }
                continue;
            }
            let order_id = sale.exchange_order_id.as_deref().ok_or_else(denied)?;
            let release = Self::operation_sql(
                tx,
                Some(scope),
                &format!("local-terminal-release:{sale_id}"),
            )?
            .ok_or_else(denied)?;
            let released: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM risk_receipts WHERE installation_id=?1 AND account_key=?2
                 AND intent_id=?3 AND state='RELEASED' AND reservation_key='local:'||intent_id)",
                params![scope.0, scope.1, sale_id], |r| r.get(0),
            )?;
            if !released
                || release.kind != "LOCAL_TERMINAL_RELEASE"
                || release.request_hash != sale.request_hash
                || release.committed_at >= read_floor
            {
                return Err(denied());
            }
            let filled: String = tx.query_row(
                "SELECT filled_qty FROM orders WHERE installation_id=?1 AND account_key=?2
                 AND intent_id=?3 AND order_id=?4",
                params![scope.0, scope.1, sale_id, order_id],
                |r| r.get(0),
            )?;
            let (digest, debit) = Self::cash_sale_terminal_proof_sql(
                tx,
                scope,
                &sale,
                order_id,
                decimal(filled)?,
                release.committed_at,
            )?;
            if release.result_ref != digest {
                return Err(denied());
            }
            debited = debited.checked_add(debit).ok_or_else(denied)?;
            proofs.push(digest);
        }
        if proofs.is_empty() || acquired != debited {
            return Err(denied());
        }
        Ok(format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    "okx.cash-flat-close/v1",
                    scope,
                    id,
                    &entry.source_digest,
                    acquired,
                    debited,
                    proofs
                ))
                .map_err(|_| denied())?,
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
