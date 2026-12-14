//! Original admission writes in either legacy or installation-scoped SQL.
use super::super::*;
impl AccountStore {
    fn admission_begin_post_at_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
    ) -> StoreResult<Option<i64>> {
        Ok(match scope {
            Some((i,a))=>db.query_row("SELECT begin_post_at FROM intents WHERE intent_id=?1 AND installation_id=?2 AND account_key=?3",params![id,i,a],|r|r.get(0))?,
            None=>db.query_row("SELECT begin_post_at FROM intents WHERE intent_id=?1",[id],|r|r.get(0))?,
        })
    }
    pub(crate) fn bind_entry_quote_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        quote: &EntryQuoteEvidence,
    ) -> StoreResult<()> {
        let intent = Self::verified_stored_entry_quote_sql(db, scope, quote)?;
        if intent.state != IntentState::Prepared {
            return Err(StoreError::Invalid("ENTRY_QUOTE_INTENT_STATE_INVALID"));
        }
        let name = format!("entry-quote:{}", intent.intent_id);
        let encoded = serde_json::to_string(quote)
            .map_err(|_| StoreError::Invalid("ENTRY_QUOTE_SERIALIZATION_FAILED"))?;
        if let Some(prior) = Self::operation_sql(db, scope, &name)? {
            if prior.kind != "ENTRY_QUOTE_UNPROVEN"
                || prior.request_hash != intent.plan_hash
                || prior.result_ref != encoded
            {
                return Err(StoreError::Invalid("ENTRY_QUOTE_IDEMPOTENCY_CONFLICT"));
            }
            return Ok(());
        }
        match scope {
            Some((i, a)) => {
                db.execute("INSERT INTO operation_receipts(installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,?2,?3,'ENTRY_QUOTE_UNPROVEN',?4,?5,?6)",params![i,a,name,intent.plan_hash,encoded,quote.observed_at])?;
            }
            None => {
                db.execute("INSERT INTO operation_receipts(operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,'ENTRY_QUOTE_UNPROVEN',?2,?3,?4)",params![name,intent.plan_hash,encoded,quote.observed_at])?;
            }
        }
        Ok(())
    }
    pub(crate) fn bind_entry_admission_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        proof: &EntryAdmissionEvidence,
    ) -> StoreResult<()> {
        Self::verified_entry_admission_sql(db, scope, proof)?;
        let key = format!("entry-admission:{}", proof.intent_id);
        let body = serde_json::to_string(proof)
            .map_err(|_| StoreError::Invalid("ENTRY_ADMISSION_SERIALIZATION_FAILED"))?;
        if let Some(prior) = Self::operation_sql(db, scope, &key)? {
            if prior.kind != "ENTRY_ADMISSION_PROVEN"
                || prior.request_hash != proof.plan_hash
                || prior.result_ref != body
                || prior.committed_at != proof.observed_at
            {
                return Err(StoreError::Invalid("ENTRY_ADMISSION_IDEMPOTENCY_CONFLICT"));
            }
            return Ok(());
        }
        let intent = Self::find_intent_sql(db, scope, "intent_id", &proof.intent_id)?
            .ok_or(StoreError::Invalid("ENTRY_ADMISSION_INTENT_MISSING"))?;
        if intent.state != IntentState::Prepared {
            return Err(StoreError::Invalid("ENTRY_ADMISSION_INTENT_STATE_INVALID"));
        }
        match scope {
            Some((i, a)) => {
                db.execute("INSERT INTO operation_receipts(installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,?2,?3,'ENTRY_ADMISSION_PROVEN',?4,?5,?6)",params![i,a,key,proof.plan_hash,body,proof.observed_at])?;
            }
            None => {
                db.execute("INSERT INTO operation_receipts(operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,'ENTRY_ADMISSION_PROVEN',?2,?3,?4)",params![key,proof.plan_hash,body,proof.observed_at])?;
            }
        }
        Ok(())
    }
    pub(crate) fn mark_reserve_attempt_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        key: &str,
        now: i64,
    ) -> StoreResult<()> {
        if key.is_empty() || key.len() > 512 {
            return Err(StoreError::Invalid("INVALID_RESERVE_IDENTITY"));
        }
        // The attempt marker binds the original immutable request, not
        // derivative-specific quantities. Decode the actual product plan;
        // a cash sale uses its local reduction receipt instead.
        let product = Self::find_product_intent_sql(tx, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
        let (state, request_hash) = match product {
            TradeIntentReadback::Contract(intent) => (intent.state, intent.request_hash),
            TradeIntentReadback::CashSpot(intent) => (intent.state, intent.request_hash),
            TradeIntentReadback::CashSpotSale(_) => {
                return Err(StoreError::Invalid("SPOT_SALE_IS_NOT_ENTRY"));
            }
        };
        if state != IntentState::Prepared
            || Self::admission_begin_post_at_sql(tx, scope, id)?.is_some()
        {
            return Err(StoreError::Invalid("INVALID_RESERVE_ATTEMPT_STATE"));
        }
        let name = format!("risk-reserve:{id}");
        if let Some(previous) = Self::operation_sql(tx, scope, &name)? {
            if previous.kind != "RISK_RESERVE_ATTEMPT"
                || previous.request_hash != request_hash
                || previous.result_ref != key
            {
                return Err(StoreError::Invalid("RESERVE_ATTEMPT_IDEMPOTENCY_CONFLICT"));
            }
        } else {
            match scope {
                Some((i, a)) => {
                    tx.execute("INSERT INTO operation_receipts(installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,?2,?3,'RISK_RESERVE_ATTEMPT',?4,?5,?6)",params![i,a,name,request_hash,key,now])?;
                }
                None => {
                    tx.execute(
                        "INSERT INTO operation_receipts VALUES(?1,'RISK_RESERVE_ATTEMPT',?2,?3,?4)",
                        params![name, request_hash, key, now],
                    )?;
                }
            }
        }
        Ok(())
    }
    pub(crate) fn reject_unsent_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        reason: &str,
        now: i64,
        proven_not_reserved: bool,
    ) -> StoreResult<bool> {
        if reason.is_empty() {
            return Err(StoreError::Invalid("UNSENT_REASON_REQUIRED"));
        }
        let product = Self::find_product_intent_sql(tx, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
        let (state, request_hash) = match product {
            TradeIntentReadback::Contract(intent) => (intent.state, intent.request_hash),
            TradeIntentReadback::CashSpotSale(intent) => {
                let (installation, account) =
                    scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?;
                let receipt: Option<(String, String, i64, String)> = tx
                    .query_row(
                        "SELECT reservation_key,plan_hash,policy_revision,state
                         FROM risk_receipts WHERE installation_id=?1
                         AND account_key=?2 AND intent_id=?3",
                        params![installation, account, id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?;
                let central: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM risk_entries
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                     OR EXISTS(SELECT 1 FROM operation_receipts
                     WHERE installation_id=?1 AND account_key=?2
                     AND operation_id='risk-reserve:'||?3)",
                    params![installation, account, id],
                    |r| r.get(0),
                )?;
                let admissible = match (intent.state, receipt) {
                    (IntentState::Prepared | IntentState::Rejected, None) => true,
                    (state, Some((key, hash, revision, receipt_state))) => {
                        key == format!("local:{id}")
                            && hash == intent.plan_hash
                            && revision == intent.policy_revision
                            && match state {
                                IntentState::Reserved => receipt_state == "HELD",
                                IntentState::Rejected => {
                                    matches!(
                                        receipt_state.as_str(),
                                        "UNSENT_PENDING_CENTRAL" | "RELEASED"
                                    )
                                }
                                _ => false,
                            }
                    }
                    _ => false,
                };
                if !admissible
                    || central
                    || proven_not_reserved
                    || intent.exchange_order_id.is_some()
                {
                    return Err(StoreError::Invalid("SPOT_SALE_UNSENT_RESERVE_UNRESOLVED"));
                }
                (intent.state, intent.request_hash)
            }
            TradeIntentReadback::CashSpot(intent) => {
                let (installation, account) =
                    scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?;
                // An absent reserve or the exact original joint HELD reserve
                // can be rejected without a POST. An ambiguous attempt cannot.
                // The native owner may confirm an explicit reserve denial
                // only with the original attempt marker and absence of BOTH
                // financial records. An ambiguous timeout never qualifies.
                let denied = if proven_not_reserved {
                    let marker = Self::operation_sql(tx, scope, &format!("risk-reserve:{id}"))?;
                    let no_reservation: bool = tx.query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM risk_receipts
                         WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                         AND NOT EXISTS(SELECT 1 FROM risk_entries
                         WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)",
                        params![installation, account, id],
                        |r| r.get(0),
                    )?;
                    let marker_matches = marker.is_some_and(|receipt| {
                        receipt.request_hash == intent.request_hash
                            && !receipt.result_ref.is_empty()
                            && match intent.state {
                                IntentState::Prepared => receipt.kind == "RISK_RESERVE_ATTEMPT",
                                IntentState::Rejected => receipt.kind == "RISK_RESERVE_DENIED",
                                _ => false,
                            }
                    });
                    no_reservation
                        && marker_matches
                        && (intent.state != IntentState::Rejected
                            || intent.incident.as_deref() == Some(reason))
                } else {
                    false
                };
                let reserve_evidence: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM risk_receipts
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                     OR EXISTS(SELECT 1 FROM risk_entries
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                     OR EXISTS(SELECT 1 FROM operation_receipts
                     WHERE installation_id=?1 AND account_key=?2
                       AND operation_id='risk-reserve:'||?3)",
                    params![installation, account, id],
                    |r| r.get(0),
                )?;
                let held: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM risk_receipts r JOIN risk_entries e
                       ON e.installation_id=r.installation_id AND e.account_key=r.account_key
                       AND e.intent_id=r.intent_id AND e.reservation_key=r.reservation_key
                       AND e.plan_sha256=r.plan_hash AND e.policy_revision=r.policy_revision
                     JOIN account_policy p
                       ON p.installation_id=e.installation_id AND p.account_key=e.account_key
                       AND p.campaign_id=e.campaign_id AND p.singleton=1
                     WHERE r.installation_id=?1 AND r.account_key=?2 AND r.intent_id=?3
                       AND r.plan_hash=?4 AND r.policy_revision=?5
                       AND r.state='HELD' AND e.state='HELD')",
                    params![
                        installation,
                        account,
                        id,
                        intent.plan_hash,
                        intent.policy_revision
                    ],
                    |r| r.get(0),
                )?;
                let admissible = match intent.state {
                    IntentState::Prepared => !reserve_evidence,
                    IntentState::Rejected => {
                        !reserve_evidence
                            || Self::unsent_release_receipt_sql(
                                tx,
                                Some(installation),
                                account,
                                id,
                            )?
                            .is_some()
                    }
                    IntentState::Reserved => held,
                    _ => false,
                };
                if !(if proven_not_reserved {
                    denied
                } else {
                    admissible
                }) || intent.exchange_order_id.is_some()
                {
                    return Err(StoreError::Invalid("SPOT_UNSENT_RESERVE_UNRESOLVED"));
                }
                (intent.state, intent.request_hash)
            }
        };
        if Self::admission_begin_post_at_sql(tx, scope, id)?.is_some() {
            return Err(StoreError::Invalid("POST_OUTCOME_REQUIRES_RECONCILIATION"));
        }
        let first = state != IntentState::Rejected;
        if first {
            if !matches!(state, IntentState::Prepared | IntentState::Reserved) {
                return Err(StoreError::Invalid("INVALID_INTENT_TRANSITION"));
            }
            match scope {
                Some((i, a)) => {
                    tx.execute("UPDATE intents SET state='REJECTED',incident=?2,updated_at=?3,revision=revision+1 WHERE intent_id=?1 AND installation_id=?4 AND account_key=?5",params![id,reason,now,i,a])?;
                    tx.execute("UPDATE risk_receipts SET state='UNSENT_PENDING_CENTRAL' WHERE intent_id=?1 AND installation_id=?2 AND account_key=?3",params![id,i,a])?;
                    tx.execute("INSERT INTO operation_receipts(installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at) VALUES(?1,?2,?3,'REJECTED_UNSENT',?4,?5,?6)",params![i,a,format!("terminal:{id}"),request_hash,reason,now])?;
                }
                None => {
                    tx.execute("UPDATE intents SET state='REJECTED',incident=?2,updated_at=?3,revision=revision+1 WHERE intent_id=?1",params![id,reason,now])?;
                    tx.execute("UPDATE risk_receipts SET state='UNSENT_PENDING_CENTRAL' WHERE intent_id=?1",[id])?;
                    tx.execute(
                        "INSERT INTO operation_receipts VALUES(?1,'REJECTED_UNSENT',?2,?3,?4)",
                        params![format!("terminal:{id}"), request_hash, reason, now],
                    )?;
                }
            }
        }
        if proven_not_reserved {
            let original = Self::operation_sql(tx, scope, &format!("terminal:{id}"))?;
            if original
                .as_ref()
                .is_none_or(|v| v.kind != "REJECTED_UNSENT" || v.request_hash != request_hash)
            {
                return Err(StoreError::Invalid("UNSENT_TERMINAL_RECEIPT_MISSING"));
            }
            let operation = format!("risk-reserve:{id}");
            let changed=match scope {
                Some((i,a))=>tx.execute("UPDATE operation_receipts SET kind='RISK_RESERVE_DENIED' WHERE operation_id=?1 AND kind IN('RISK_RESERVE_ATTEMPT','RISK_RESERVE_DENIED') AND installation_id=?2 AND account_key=?3",params![operation,i,a])?,
                None=>tx.execute("UPDATE operation_receipts SET kind='RISK_RESERVE_DENIED' WHERE operation_id=?1 AND kind IN('RISK_RESERVE_ATTEMPT','RISK_RESERVE_DENIED')",[operation])?,
            };
            if changed != 1 {
                return Err(StoreError::Invalid("RESERVE_ATTEMPT_MARKER_MISSING"));
            }
        }
        Ok(first)
    }
    /// The caller consumed the original in-memory claim. Never erase the
    /// committed POST fence; seal a distinct original no-send receipt.
    /// Verify the original local or central reservation before recording.
    pub(crate) fn reject_claimed_unsent_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        plan: &str,
        now: i64,
    ) -> StoreResult<()> {
        let original = Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
        let (operation_matches, plan_hash, state, exchange_id, request_hash) = match original {
            TradeIntentReadback::Contract(intent) => (
                if intent.risk_increase {
                    matches!(intent.plan.operation.as_str(), "open" | "add" | "replace")
                } else {
                    matches!(intent.plan.operation.as_str(), "close" | "reduce")
                },
                intent.plan_hash,
                intent.state,
                intent.exchange_order_id,
                intent.request_hash,
            ),
            TradeIntentReadback::CashSpot(intent) => (
                intent.risk_increase,
                intent.plan_hash,
                intent.state,
                intent.exchange_order_id,
                intent.request_hash,
            ),
            TradeIntentReadback::CashSpotSale(intent) => (
                !intent.risk_increase,
                intent.plan_hash,
                intent.state,
                intent.exchange_order_id,
                intent.request_hash,
            ),
        };
        if !operation_matches
            || plan_hash != plan
            || state != IntentState::Posting
            || exchange_id.is_some()
        {
            return Err(StoreError::Invalid("POST_UNSENT_UNPROVEN"));
        }
        let proved: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN risk_receipts r
             USING(installation_id,account_key,intent_id)
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
               AND i.state='POSTING' AND i.begin_post_at>0 AND i.exchange_order_id IS NULL
               AND r.state='POSTED'
               AND r.plan_hash=i.plan_hash AND r.policy_revision=i.policy_revision
               AND ((i.risk_increase=0 AND r.reservation_key='local:'||i.intent_id
                   AND NOT EXISTS(SELECT 1 FROM risk_entries e WHERE e.installation_id=i.installation_id
                       AND e.account_key=i.account_key AND e.intent_id=i.intent_id)
                   AND NOT EXISTS(SELECT 1 FROM operation_receipts a WHERE a.installation_id=i.installation_id
                       AND a.account_key=i.account_key AND a.operation_id='risk-reserve:'||i.intent_id))
                 OR (i.risk_increase=1 AND EXISTS(
                     SELECT 1 FROM risk_entries e JOIN account_policy p
                       ON p.installation_id=e.installation_id AND p.account_key=e.account_key
                       AND p.campaign_id=e.campaign_id AND p.singleton=1
                     WHERE e.installation_id=i.installation_id AND e.account_key=i.account_key
                       AND e.intent_id=i.intent_id AND e.reservation_key=r.reservation_key
                       AND e.plan_sha256=i.plan_hash AND e.policy_revision=i.policy_revision
                       AND e.state='POSTED' AND e.post_sequence>e.book_sequence
                       AND e.post_authorized_at_ms>0 AND e.entry_settlement_revision=0
                       AND e.entry_settled_usd='0' AND e.entry_settlement_digest='')) )
               AND NOT EXISTS(SELECT 1 FROM orders o WHERE o.installation_id=i.installation_id
                   AND o.account_key=i.account_key AND o.intent_id=i.intent_id)
               AND NOT EXISTS(SELECT 1 FROM fills f WHERE f.installation_id=i.installation_id
                   AND f.account_key=i.account_key AND f.intent_id=i.intent_id))",
            params![scope.0, scope.1, id],
            |row| row.get(0),
        )?;
        if !proved {
            return Err(StoreError::Invalid("POST_UNSENT_UNPROVEN"));
        }
        let reason = "POST_PREFLIGHT_FAILED";
        let changed = tx.execute(
            "UPDATE intents SET state='REJECTED',incident=?4,updated_at=?5,revision=revision+1
             WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3 AND state='POSTING'",
            params![scope.0, scope.1, id, reason, now],
        )?;
        let receipt = tx.execute(
            "UPDATE risk_receipts SET state='UNSENT_PENDING_CENTRAL'
             WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3 AND state='POSTED'",
            params![scope.0, scope.1, id],
        )?;
        if changed != 1 || receipt != 1 {
            return Err(StoreError::Invalid("POST_UNSENT_CAS_FAILED"));
        }
        tx.execute(
            "INSERT INTO operation_receipts(installation_id,account_key,operation_id,kind,
             request_hash,result_ref,committed_at) VALUES(?1,?2,?3,'REJECTED_POST_UNSENT',?4,?5,?6)",
            params![
                scope.0,
                scope.1,
                format!("terminal:{id}"),
                request_hash,
                reason,
                now
            ],
        )?;
        Ok(())
    }

    pub(crate) fn unsent_before_reserve_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
    ) -> StoreResult<bool> {
        if let Some((i, a)) = scope {
            Self::verify_source_account_sql(db, i, a)?;
        }
        let legacy = "SELECT EXISTS(SELECT 1 FROM intents i JOIN operation_receipts t ON t.operation_id='terminal:'||i.intent_id WHERE i.intent_id=?1 AND i.state='REJECTED' AND i.begin_post_at IS NULL AND i.exchange_order_id IS NULL AND t.kind='REJECTED_UNSENT' AND t.request_hash=i.request_hash AND t.result_ref=i.incident AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.intent_id=i.intent_id) AND NOT EXISTS(SELECT 1 FROM operation_receipts a WHERE a.operation_id='risk-reserve:'||i.intent_id))";
        let scoped = "SELECT EXISTS(SELECT 1 FROM intents i JOIN operation_receipts t ON t.operation_id='terminal:'||i.intent_id AND t.installation_id=i.installation_id AND t.account_key=i.account_key WHERE i.intent_id=?1 AND i.installation_id=?2 AND i.account_key=?3 AND i.state='REJECTED' AND i.begin_post_at IS NULL AND i.exchange_order_id IS NULL AND t.kind='REJECTED_UNSENT' AND t.request_hash=i.request_hash AND t.result_ref=i.incident AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.intent_id=i.intent_id AND r.installation_id=i.installation_id AND r.account_key=i.account_key) AND NOT EXISTS(SELECT 1 FROM risk_entries e WHERE e.intent_id=i.intent_id AND e.installation_id=i.installation_id AND e.account_key=i.account_key) AND NOT EXISTS(SELECT 1 FROM operation_receipts a WHERE a.operation_id='risk-reserve:'||i.intent_id AND a.installation_id=i.installation_id AND a.account_key=i.account_key))";
        Ok(match scope {
            Some((i, a)) => db.query_row(scoped, params![id, i, a], |r| r.get(0))?,
            None => db.query_row(legacy, [id], |r| r.get(0))?,
        })
    }
}
