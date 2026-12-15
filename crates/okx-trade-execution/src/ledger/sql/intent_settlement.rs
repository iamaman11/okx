//! Intent-bound settlement receipts and acknowledgements in the original SQL owner.
use super::super::*;
impl AccountStore {
    /// A source-complete venue cancellation with ZERO executed quantity.
    /// No data absence is inferred from a venue ACK: both history streams
    /// must be fully captured beyond the terminal update and SQL must contain
    /// no fill, order-linked fee, or unclassified bill in the causal window.
    /// Later independently sourced fees are still charged by the normal
    /// append-only late-settlement revision.
    pub fn bind_zero_fill_terminal_entry_settlement(
        &mut self,
        id: &str,
        venue_updated_at: i64,
        covered_through: i64,
    ) -> StoreResult<EntrySettlementEvidence> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::bind_zero_fill_terminal_entry_settlement_sql(
            &tx,
            None,
            id,
            venue_updated_at,
            covered_through,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// E1.4 final source: only a terminal, independently read-back exchange
    /// order whose complete fills and fee bills exist in the sole SQL owner
    /// can produce a cumulative USD charge. Partial/zero-fill or stale pages
    /// do NOT create a terminal accounting claim. The up-front source-bound
    /// Frozen admission FX and separately verified entry fees come from the SAME durable admission
    /// used for Worker RESERVE; no observed spot FX is promoted here.
    pub fn bind_terminal_entry_settlement(
        &mut self,
        id: &str,
        venue_updated_at: i64,
        venue_filled_quantity: Decimal,
        covered_through: i64,
    ) -> StoreResult<EntrySettlementEvidence> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::bind_terminal_entry_settlement_sql(
            &tx,
            None,
            id,
            venue_updated_at,
            venue_filled_quantity,
            covered_through,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// Incremental fills and their independently linked bills are settled
    /// BEFORE terminal release. No new journal, scheduler or funding formula:
    /// this is the same admission FX and source ledger as terminal settlement.
    pub fn bind_partial_entry_settlement(
        &mut self,
        id: &str,
        venue_updated_at: i64,
        venue_filled_quantity: Decimal,
        covered_through: i64,
    ) -> StoreResult<EntrySettlementEvidence> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::bind_partial_entry_settlement_sql(
            &tx,
            None,
            id,
            venue_updated_at,
            venue_filled_quantity,
            covered_through,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// Existing original AccountStore partial-entry receipt. v5 and v6
    /// share the same verification rule, with the exact owner identity
    /// selected by the source SQLite scope.
    pub fn partial_entry_settlement_receipt(
        &self,
        id: &str,
    ) -> StoreResult<Option<EntrySettlementEvidence>> {
        let result = Self::partial_entry_settlement_receipt_sql(
            &self.connection,
            None,
            &self.meta.account_key,
            id,
        )?;
        if result.is_some() {
            self.partial_entry_ack_pending(id)?;
        }
        Ok(result)
    }

    /// Original immutable entry/fee/fill source-linked revision readback,
    /// performed ON THE CALLER'S SQLite transaction for installation v6.
    /// Every join and operation ID is scoped to both installation+account:
    /// external IDs/intent IDs from a second account can never authorize
    /// settlement in this one. Read-only; source receipts are constructed
    /// by the original AccountStore fill/bill producer, never by caller flags.
    pub(crate) fn partial_entry_settlement_receipt_sql(
        db: &rusqlite::Connection,
        installation: Option<&str>,
        account: &str,
        id: &str,
    ) -> StoreResult<Option<EntrySettlementEvidence>> {
        use rusqlite::{params_from_iter, types::Value};
        if account.is_empty() || id.is_empty() || installation.is_some_and(str::is_empty) {
            return Err(StoreError::Invalid(
                "ENTRY_PARTIAL_SQL_SOURCE_SCOPE_INVALID",
            ));
        }
        let read_operation =
            |operation_id: String| -> StoreResult<Option<(String, String, String)>> {
                let mut args = vec![Value::Text(operation_id)];
                if let Some(scope) = installation {
                    args.push(Value::Text(scope.to_owned()));
                    args.push(Value::Text(account.to_owned()));
                }
                db.query_row(
                    if installation.is_some() {
                        "SELECT kind,request_hash,result_ref FROM operation_receipts
                     WHERE operation_id=?1 AND installation_id=?2 AND account_key=?3"
                    } else {
                        "SELECT kind,request_hash,result_ref FROM operation_receipts
                     WHERE operation_id=?1"
                    },
                    params_from_iter(args.iter()),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(StoreError::from)
            };
        let Some(head) = read_operation(format!("entry-partial-head:{id}"))? else {
            return Ok(None);
        };
        let proof: EntrySettlementEvidence = serde_json::from_str(&head.2)
            .map_err(|_| StoreError::Invalid("ENTRY_PARTIAL_HEAD_CORRUPT"))?;
        let immutable =
            read_operation(format!("entry-partial:{id}:r{}", proof.settlement_revision,))?
                .ok_or(StoreError::Invalid("ENTRY_PARTIAL_REVISION_MISSING"))?;
        let mut args = vec![Value::Text(id.to_owned())];
        if let Some(scope) = installation {
            args.extend([
                Value::Text(scope.to_owned()),
                Value::Text(account.to_owned()),
            ]);
        }
        let intent: Option<(String, Option<String>)> = db
            .query_row(
                if installation.is_some() {
                    "SELECT plan_hash,exchange_order_id FROM intents
                 WHERE intent_id=?1 AND installation_id=?2 AND account_key=?3"
                } else {
                    "SELECT plan_hash,exchange_order_id FROM intents WHERE intent_id=?1"
                },
                params_from_iter(args.iter()),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (plan, order_id) = intent.ok_or(StoreError::Invalid("ENTRY_PARTIAL_INTENT_MISSING"))?;
        let reservation: Option<(String, String)> = db
            .query_row(
                if installation.is_some() {
                    "SELECT reservation_key,account_key FROM risk_receipts
                 WHERE intent_id=?1 AND installation_id=?2 AND account_key=?3"
                } else {
                    "SELECT reservation_key,account_key FROM risk_receipts WHERE intent_id=?1"
                },
                params_from_iter(args.iter()),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let (reservation_key, reservation_account) =
            reservation.ok_or(StoreError::Invalid("ENTRY_PARTIAL_RESERVATION_MISSING"))?;
        if proof.schema != "okx.entry-partial-settlement/v1"
            || proof.account_key != account
            || proof.intent_id != id
            || proof.plan_hash != plan
            || proof.reservation_key != reservation_key
            || proof.account_key != reservation_account
            || proof.venue_order_id.is_empty()
            || order_id.as_deref() != Some(proof.venue_order_id.as_str())
            || proof.settlement_revision == 0
            || proof.cumulative_entry_usd <= Decimal::ZERO
            || proof.source_digest.len() != 64
            || !proof
                .source_digest
                .bytes()
                .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
            || head.0 != "ENTRY_PARTIAL_HEAD"
            || head.1 != proof.plan_hash
            || immutable.0 != "ENTRY_PARTIAL_SETTLEMENT_PROVEN"
            || immutable.1 != proof.plan_hash
            || immutable.2 != head.2
        {
            return Err(StoreError::Invalid("ENTRY_PARTIAL_SOURCE_UNPROVEN"));
        }
        // An ACK is not required for a first financial debit, but a
        // conflicting or forged ACK can never authorize an additional debit.
        if let Some(ack) = read_operation(format!(
            "entry-partial-settled:{id}:r{}",
            proof.settlement_revision,
        ))? && (ack.0 != "ENTRY_PARTIAL_SETTLED"
            || ack.1 != proof.plan_hash
            || ack.2 != proof.source_digest)
        {
            return Err(StoreError::Invalid("PARTIAL_ENTRY_ACK_CONFLICT"));
        }
        Ok(Some(proof))
    }

    /// Read the ORIGINAL immutable terminal/late SQL money producer on the
    /// same scoped financial snapshot. The caller supplies ONLY the address
    /// and kind, never a debit amount, fake fee, zero-fill flag or JSON proof.
    /// A late revision is bound to the original terminal receipt and its
    /// immutable revision; mutable head pointers cannot mint new money.
    pub(crate) fn final_entry_settlement_receipt_sql(
        db: &rusqlite::Connection,
        installation: &str,
        account: &str,
        id: &str,
        late: bool,
    ) -> StoreResult<Option<EntrySettlementEvidence>> {
        if installation.is_empty() || account.is_empty() || id.is_empty() {
            return Err(StoreError::Invalid("UNIFIED_FINAL_SOURCE_SCOPE_INVALID"));
        }
        let read = |operation: &str| -> StoreResult<Option<(String, String, String, i64)>> {
            db.query_row(
                "SELECT kind,request_hash,result_ref,committed_at
                 FROM operation_receipts
                 WHERE installation_id=?1 AND account_key=?2 AND operation_id=?3",
                params![installation, account, operation],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(StoreError::from)
        };
        let terminal_operation = format!("entry-settlement:{id}");
        let Some(terminal_row) = read(&terminal_operation)? else {
            return Ok(None);
        };
        let terminal: EntrySettlementEvidence = serde_json::from_str(&terminal_row.2)
            .map_err(|_| StoreError::Invalid("UNIFIED_TERMINAL_SOURCE_CORRUPT"))?;
        if terminal_row.0 != "ENTRY_SETTLEMENT_PROVEN"
            || terminal.schema != "okx.entry-terminal-settlement/v1"
            || terminal.account_key != account
            || terminal.intent_id != id
            || terminal_row.1 != terminal.plan_hash
            || terminal_row.3 != terminal.venue_update_ms
            || terminal.settlement_revision == 0
            || terminal.source_covered_through_ms < terminal.venue_update_ms
            || terminal.cumulative_entry_usd < Decimal::ZERO
        {
            return Err(StoreError::Invalid("UNIFIED_TERMINAL_SOURCE_INVALID"));
        }
        let (proof, head, immutable) = if late {
            let Some(head) = read(&format!("entry-late-head:{id}"))? else {
                return Ok(None);
            };
            let proof: EntrySettlementEvidence = serde_json::from_str(&head.2)
                .map_err(|_| StoreError::Invalid("UNIFIED_LATE_HEAD_CORRUPT"))?;
            let immutable = read(&format!("entry-late:{id}:r{}", proof.settlement_revision))?
                .ok_or(StoreError::Invalid("UNIFIED_LATE_REVISION_MISSING"))?;
            if head.0 != "ENTRY_LATE_HEAD"
                || immutable.0 != "ENTRY_LATE_SETTLEMENT_PROVEN"
                || proof.schema != "okx.entry-late-settlement/v1"
                || head.1 != terminal.plan_hash
                || immutable.1 != head.1
                || immutable.2 != head.2
                || immutable.3 != proof.source_covered_through_ms
                || head.3 != proof.source_covered_through_ms
                || proof.account_key != terminal.account_key
                || proof.intent_id != terminal.intent_id
                || proof.plan_hash != terminal.plan_hash
                || proof.reservation_key != terminal.reservation_key
                || proof.venue_order_id != terminal.venue_order_id
                || proof.venue_update_ms != terminal.venue_update_ms
                || proof.venue_filled_quantity != terminal.venue_filled_quantity
                || proof.settlement_revision <= terminal.settlement_revision
                || proof.source_covered_through_ms <= terminal.source_covered_through_ms
                || proof.cumulative_entry_usd <= terminal.cumulative_entry_usd
            {
                return Err(StoreError::Invalid("UNIFIED_LATE_SOURCE_INVALID"));
            }
            (proof, head, immutable)
        } else {
            (terminal.clone(), terminal_row.clone(), terminal_row)
        };
        if head.2 != immutable.2
            || proof.account_key != account
            || proof.intent_id != id
            || proof.reservation_key.is_empty()
            || proof.reservation_key.starts_with("local:")
            || proof.venue_order_id.is_empty()
            || proof.venue_update_ms <= 0
            || proof.source_covered_through_ms < proof.venue_update_ms
            || proof.settlement_revision == 0
            || proof.source_digest.len() != 64
            || !proof
                .source_digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || proof.plan_hash.len() != 64
            || !proof
                .plan_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(StoreError::Invalid("UNIFIED_FINAL_SOURCE_INVALID"));
        }
        let intent: Option<(String, Option<String>, String, i64)> = db
            .query_row(
                "SELECT plan_hash,exchange_order_id,state,risk_increase
                 FROM intents
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
                params![installation, account, id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let receipt: Option<(String, String)> = db
            .query_row(
                "SELECT reservation_key,plan_hash FROM risk_receipts
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
                params![installation, account, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if !matches!(
            intent,
            Some((ref plan, Some(ref venue), ref state, 1))
                if *plan == proof.plan_hash
                    && *venue == proof.venue_order_id
                    && matches!(state.as_str(), "FILLED" | "CANCELLED")
        ) || !matches!(receipt,
            Some((ref reservation, ref plan))
                if *reservation == proof.reservation_key && *plan == proof.plan_hash)
        {
            return Err(StoreError::Invalid("UNIFIED_FINAL_INTENT_SOURCE_UNPROVEN"));
        }
        Ok(Some(proof))
    }

    /// The RiskBook debit and this ORIGINAL native ACK live in the SAME
    /// installation transaction. A late fee cannot clear a newer pending
    /// bill marker by merely updating the old SQL head.
    pub(crate) fn acknowledge_unified_final_entry_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        accepted: &EntrySettlementEvidence,
        late: bool,
    ) -> StoreResult<()> {
        let stored = Self::final_entry_settlement_receipt_sql(
            tx,
            installation,
            account,
            &accepted.intent_id,
            late,
        )?
        .ok_or(StoreError::Invalid("UNIFIED_FINAL_ACK_SOURCE_MISSING"))?;
        if stored != *accepted {
            return Err(StoreError::Invalid("UNIFIED_FINAL_ACK_SOURCE_CHANGED"));
        }
        let state: String = tx.query_row(
            "SELECT state FROM risk_receipts
             WHERE installation_id=?1 AND account_key=?2
               AND intent_id=?3 AND plan_hash=?4 AND reservation_key=?5",
            params![
                installation,
                account,
                &accepted.intent_id,
                &accepted.plan_hash,
                &accepted.reservation_key
            ],
            |row| row.get(0),
        )?;
        if (late && !matches!(state.as_str(), "LATE_SETTLEMENT_PENDING" | "RELEASED"))
            || (!late
                && !matches!(
                    state.as_str(),
                    "OPEN" | "POSTED" | "UNKNOWN" | "TERMINAL_PENDING_CENTRAL" | "RELEASED"
                ))
        {
            return Err(StoreError::Invalid("UNIFIED_FINAL_ACK_STATE_INVALID"));
        }
        let (operation, kind) = if late {
            (
                format!(
                    "entry-late-settled:{}:r{}",
                    accepted.intent_id, accepted.settlement_revision
                ),
                "ENTRY_LATE_SETTLED",
            )
        } else {
            (
                format!(
                    "entry-terminal-settled:{}:r{}",
                    accepted.intent_id, accepted.settlement_revision
                ),
                "ENTRY_TERMINAL_SETTLED",
            )
        };
        tx.execute(
            "INSERT INTO operation_receipts(
                 installation_id,account_key,operation_id,kind,
                 request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",
            params![
                installation,
                account,
                &operation,
                kind,
                &accepted.plan_hash,
                &accepted.source_digest,
                wall_time_ms()
            ],
        )?;
        let observed: (String, String, String) = tx.query_row(
            "SELECT kind,request_hash,result_ref FROM operation_receipts
             WHERE installation_id=?1 AND account_key=?2 AND operation_id=?3",
            params![installation, account, &operation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if observed
            != (
                kind.to_owned(),
                accepted.plan_hash.clone(),
                accepted.source_digest.clone(),
            )
        {
            return Err(StoreError::Invalid("UNIFIED_FINAL_ACK_CONFLICT"));
        }
        // The original post-release late marker is cleared only if the
        // campaign itself is ALREADY released in this same transaction.
        // A pending terminal exposure can never be discharged by a fee ACK.
        if late && state == "LATE_SETTLEMENT_PENDING" {
            let entry: Option<String> = tx
                .query_row(
                    "SELECT state FROM risk_entries
                     WHERE installation_id=?1 AND account_key=?2
                       AND intent_id=?3 AND plan_sha256=?4
                       AND reservation_key=?5",
                    params![
                        installation,
                        account,
                        &accepted.intent_id,
                        &accepted.plan_hash,
                        &accepted.reservation_key
                    ],
                    |row| row.get(0),
                )
                .optional()?;
            if entry.as_deref() == Some("RELEASED") {
                tx.execute(
                    "UPDATE risk_receipts SET state='RELEASED'
                     WHERE installation_id=?1 AND account_key=?2
                       AND intent_id=?3 AND state='LATE_SETTLEMENT_PENDING'",
                    params![installation, account, &accepted.intent_id],
                )?;
            }
        }
        Ok(())
    }

    /// The ORIGINAL AccountStore ACK is written in the SAME installation
    /// SQL transaction as the RiskBook budget debit. The existing immutable
    /// source/head/intent/receipt verification is rerun on this same snapshot,
    /// and any ACK conflict fails the entire caller-owned transaction.
    /// The legacy two-SQL method remains only for the pre-cutover owner.
    pub(crate) fn acknowledge_unified_partial_entry_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        accepted: &EntrySettlementEvidence,
    ) -> StoreResult<()> {
        if installation.is_empty() || account.is_empty() || accepted.account_key != account {
            return Err(StoreError::Invalid("UNIFIED_PARTIAL_ACK_IDENTITY_INVALID"));
        }
        let stored = Self::partial_entry_settlement_receipt_sql(
            tx,
            Some(installation),
            account,
            &accepted.intent_id,
        )?
        .ok_or(StoreError::Invalid("UNIFIED_PARTIAL_ACK_SOURCE_MISSING"))?;
        if stored != *accepted || stored.reservation_key.starts_with("local:") {
            return Err(StoreError::Invalid("UNIFIED_PARTIAL_ACK_SOURCE_MISMATCH"));
        }
        let state: Option<String> = tx
            .query_row(
                "SELECT state FROM risk_receipts
             WHERE installation_id=?1 AND account_key=?2
               AND intent_id=?3 AND plan_hash=?4 AND reservation_key=?5",
                rusqlite::params![
                    installation,
                    account,
                    &accepted.intent_id,
                    &accepted.plan_hash,
                    &accepted.reservation_key,
                ],
                |row| row.get(0),
            )
            .optional()?;
        // A lost venue ACK leaves this original receipt UNKNOWN, even when
        // independently captured immutable fills/bills prove a real partial
        // debit. Preserve the risk obligation and accept only that exact
        // AccountStore source revision; UNKNOWN itself grants no second POST.
        if !matches!(state.as_deref(), Some("OPEN" | "POSTED" | "UNKNOWN")) {
            // A cash IOC can be canceled after a positive partial execution.
            // Its original reservation remains held in TERMINAL_PENDING_CENTRAL.
            // Acknowledge only the existing exact debit, not a release or POST.
            let scope = Some((installation, account));
            let cash_cancelled = matches!(
                Self::find_product_intent_sql(tx, scope, "intent_id", &accepted.intent_id)?,
                Some(TradeIntentReadback::CashSpot(intent))
                    if intent.state == IntentState::Cancelled && intent.risk_increase
            );
            if state.as_deref() != Some("TERMINAL_PENDING_CENTRAL") || !cash_cancelled {
                return Err(StoreError::Invalid("UNIFIED_PARTIAL_ACK_RESERVATION_STATE"));
            }
            let filled: Option<String> = tx
                .query_row(
                    "SELECT filled_qty FROM orders
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
                       AND order_id=?4 AND state='CANCELLED'",
                    rusqlite::params![
                        installation,
                        account,
                        &accepted.intent_id,
                        &accepted.venue_order_id
                    ],
                    |row| row.get(0),
                )
                .optional()?;
            if accepted.venue_filled_quantity <= Decimal::ZERO
                || filled
                    .map(decimal)
                    .transpose()?
                    .is_none_or(|qty| qty < accepted.venue_filled_quantity)
            {
                return Err(StoreError::Invalid("UNIFIED_PARTIAL_ACK_RESERVATION_STATE"));
            }
        }
        let operation = format!(
            "entry-partial-settled:{}:r{}",
            accepted.intent_id, accepted.settlement_revision,
        );
        tx.execute(
            "INSERT INTO operation_receipts(
                 installation_id,account_key,operation_id,kind,
                 request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,'ENTRY_PARTIAL_SETTLED',?4,?5,?6)
             ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",
            rusqlite::params![
                installation,
                account,
                &operation,
                &accepted.plan_hash,
                &accepted.source_digest,
                wall_time_ms(),
            ],
        )?;
        let ack: (String, String, String) = tx.query_row(
            "SELECT kind,request_hash,result_ref FROM operation_receipts
             WHERE installation_id=?1 AND account_key=?2 AND operation_id=?3",
            rusqlite::params![installation, account, &operation],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if ack
            != (
                "ENTRY_PARTIAL_SETTLED".to_owned(),
                accepted.plan_hash.clone(),
                accepted.source_digest.clone(),
            )
        {
            return Err(StoreError::Invalid("UNIFIED_PARTIAL_ACK_CONFLICT"));
        }
        Ok(())
    }

    /// Read-only check of the latest durable partial settlement. A lost
    /// Worker reply must not let a terminal release overtake the ORIGINAL
    /// immutable SQL revision. No head means no partial claim to reconcile.
    /// A corrupted head/revision/ACK never becomes permission to release.
    pub fn partial_entry_ack_pending(&self, id: &str) -> StoreResult<bool> {
        Self::partial_entry_ack_pending_sql(&self.connection, None, id)
    }

    /// The sole Native SQL owner records the exact cumulative revision only
    /// AFTER the persisted Worker RiskBook has accepted SETTLE_ENTRY.  This
    /// is an ACK of the original immutable venue/bill/FX witness, not a second
    /// monetary producer. Crashes before ACK remain fail closed and replayable.
    pub fn acknowledge_partial_entry_settlement(
        &mut self,
        accepted: &EntrySettlementEvidence,
    ) -> StoreResult<()> {
        if accepted.schema != "okx.entry-partial-settlement/v1"
            || accepted.settlement_revision == 0
            || accepted.account_key != self.meta.account_key
            || accepted.source_digest.len() != 64
            || !accepted
                .source_digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(StoreError::Invalid("PARTIAL_ENTRY_ACK_IDENTITY_INVALID"));
        }
        let revision_key = format!(
            "entry-partial:{}:r{}",
            accepted.intent_id, accepted.settlement_revision
        );
        let immutable = self
            .operation(&revision_key)?
            .ok_or(StoreError::Invalid("PARTIAL_ENTRY_ACK_SOURCE_MISSING"))?;
        let saved: EntrySettlementEvidence = serde_json::from_str(&immutable.result_ref)
            .map_err(|_| StoreError::Invalid("PARTIAL_ENTRY_ACK_SOURCE_CORRUPT"))?;
        let i = self
            .intent(&accepted.intent_id)?
            .ok_or(StoreError::Invalid("PARTIAL_ENTRY_ACK_INTENT_MISSING"))?;
        let r = self
            .central_receipt(&accepted.intent_id)?
            .ok_or(StoreError::Invalid("PARTIAL_ENTRY_ACK_RESERVATION_MISSING"))?;
        let receipt_state: String = self
            .connection
            .query_row(
                "SELECT state FROM risk_receipts WHERE intent_id=?1 AND plan_hash=?2",
                params![accepted.intent_id, accepted.plan_hash],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::Invalid(
                "PARTIAL_ENTRY_ACK_RESERVATION_STATE_MISSING",
            ))?;
        if saved != *accepted
            || immutable.kind != "ENTRY_PARTIAL_SETTLEMENT_PROVEN"
            || immutable.request_hash != accepted.plan_hash
            || i.plan_hash != accepted.plan_hash
            || i.exchange_order_id.as_deref() != Some(accepted.venue_order_id.as_str())
            || r.plan_hash != accepted.plan_hash
            || r.reservation_key != accepted.reservation_key
            || r.reservation_key.starts_with("local:")
            || !matches!(receipt_state.as_str(), "OPEN" | "POSTED")
        {
            return Err(StoreError::Invalid("PARTIAL_ENTRY_ACK_SOURCE_MISMATCH"));
        }
        let key = format!(
            "entry-partial-settled:{}:r{}",
            accepted.intent_id, accepted.settlement_revision
        );
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO operation_receipts
                (operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,'ENTRY_PARTIAL_SETTLED',?2,?3,?4)
             ON CONFLICT(operation_id) DO NOTHING",
            params![
                key,
                accepted.plan_hash,
                accepted.source_digest,
                wall_time_ms()
            ],
        )?;
        let verified: (String, String, String) = tx.query_row(
            "SELECT kind,request_hash,result_ref FROM operation_receipts
             WHERE operation_id=?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if verified
            != (
                "ENTRY_PARTIAL_SETTLED".into(),
                accepted.plan_hash.clone(),
                accepted.source_digest.clone(),
            )
        {
            return Err(StoreError::Invalid("PARTIAL_ENTRY_ACK_CONFLICT"));
        }
        tx.commit()?;
        Ok(())
    }

    /// One additional authenticated order-fee bill after terminal RELEASE.
    /// The first terminal receipt is immutable; every later fee grows an
    /// independent append-only cumulative revision under the SAME reserve.
    pub fn bind_late_entry_settlement(
        &mut self,
        id: &str,
        venue_updated_at: i64,
        venue_filled_quantity: Decimal,
        covered_through: i64,
    ) -> StoreResult<EntrySettlementEvidence> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::bind_late_entry_settlement_sql(
            &tx,
            None,
            id,
            venue_updated_at,
            venue_filled_quantity,
            covered_through,
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// One indexed read for the existing maintenance owner. The marker is
    /// installed atomically with a previously unseen independent fee bill.
    pub fn entry_late_pending(&self, id: &str) -> StoreResult<bool> {
        Self::entry_late_pending_sql(&self.connection, None, id)
    }

    /// Only after central SETTLE_ENTRY has accepted this exact revision can
    /// SQL clear the pending late-fee marker. A lost ACK retries without a
    /// second debit or an exchange POST.
    pub fn acknowledge_late_entry_settlement(
        &mut self,
        settlement: &EntrySettlementEvidence,
    ) -> StoreResult<()> {
        let head = self
            .operation(&format!("entry-late-head:{}", settlement.intent_id))?
            .ok_or(StoreError::Invalid("LATE_ENTRY_HEAD_MISSING"))?;
        let saved: EntrySettlementEvidence = serde_json::from_str(&head.result_ref)
            .map_err(|_| StoreError::Invalid("LATE_ENTRY_HEAD_CORRUPT"))?;
        if saved != *settlement {
            return Err(StoreError::Invalid("LATE_ENTRY_ACK_SOURCE_CHANGED"));
        }
        // Source capture can add ANOTHER independent fee between the native
        // proof and central SETTLE_ENTRY response. Do not clear the account
        // maintenance marker for a newer unbooked bill or lost cursor.
        let current = self
            .cursor("bills", "account")?
            .ok_or(StoreError::Invalid("LATE_ENTRY_BILLS_UNCOVERED"))?;
        let (accepted_fee, _) = self.intent_additional_entry_fee_evidence(
            &settlement.intent_id,
            settlement.source_covered_through_ms,
        )?;
        let (latest_fee, _) =
            self.intent_additional_entry_fee_evidence(&settlement.intent_id, current.watermark)?;
        if latest_fee > accepted_fee {
            return Err(StoreError::Invalid("LATE_ENTRY_NEW_BILL_PENDING"));
        }
        let key = format!(
            "entry-late-settled:{}:r{}",
            settlement.intent_id, settlement.settlement_revision
        );
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO operation_receipts(operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,'ENTRY_LATE_SETTLED',?2,?3,?4)
             ON CONFLICT(operation_id) DO NOTHING",
            params![
                key,
                settlement.plan_hash,
                settlement.source_digest,
                wall_time_ms()
            ],
        )?;
        let proof: (String, String, String) = tx.query_row(
            "SELECT kind,request_hash,result_ref FROM operation_receipts WHERE operation_id=?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if proof
            != (
                "ENTRY_LATE_SETTLED".into(),
                settlement.plan_hash.clone(),
                settlement.source_digest.clone(),
            )
        {
            return Err(StoreError::Invalid("LATE_ENTRY_ACK_CONFLICT"));
        }
        tx.execute(
            "UPDATE risk_receipts SET state='RELEASED'
             WHERE intent_id=?1 AND state IN ('LATE_SETTLEMENT_PENDING','RELEASED')",
            [&settlement.intent_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}
