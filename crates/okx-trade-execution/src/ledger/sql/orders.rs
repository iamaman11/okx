use super::super::*;
impl AccountStore {
    // Exchange readback is authoritative; a timeout or negative lookup is UNKNOWN.
    pub fn record_outcome(
        &mut self,
        id: &str,
        state: IntentState,
        exchange_order_id: Option<&str>,
        evidence: &str,
        now: i64,
    ) -> StoreResult<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::record_outcome_sql_transaction(
            &tx,
            None,
            id,
            state,
            exchange_order_id,
            evidence,
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Original state transition + venue readback + terminal receipt, using
    /// the same typed source decoder and ONE caller-owned SQL COMMIT.
    /// Scope every SQL row on installation-v6; no venue call occurs here.
    /// Returns false for an exact terminal replay, without another write.
    pub(crate) fn record_outcome_sql_transaction(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        state: IntentState,
        exchange_order_id: Option<&str>,
        evidence: &str,
        now: i64,
    ) -> StoreResult<bool> {
        // Validate the full immutable product plan before applying the
        // shared state transition. Outcome identity is product-independent.
        let original = Self::find_product_intent_sql(tx, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
        let cash = matches!(
            &original,
            TradeIntentReadback::CashSpot(_) | TradeIntentReadback::CashSpotSale(_)
        );
        let cash_sale_rejected = matches!(&original, TradeIntentReadback::CashSpotSale(_))
            && state == IntentState::Rejected;
        let (original_state, original_exchange_id, risk_increase, request_hash) = match original {
            TradeIntentReadback::Contract(intent) => (
                intent.state,
                intent.exchange_order_id,
                intent.risk_increase,
                intent.request_hash,
            ),
            TradeIntentReadback::CashSpot(intent) => (
                intent.state,
                intent.exchange_order_id,
                intent.risk_increase,
                intent.request_hash,
            ),
            TradeIntentReadback::CashSpotSale(intent) => (
                intent.state,
                intent.exchange_order_id,
                intent.risk_increase,
                intent.request_hash,
            ),
        };
        let allowed = match original_state {
            IntentState::Posting | IntentState::Unknown => matches!(
                state,
                IntentState::Unknown
                    | IntentState::Acknowledged
                    | IntentState::PartiallyFilled
                    | IntentState::Filled
                    | IntentState::Cancelled
                    | IntentState::Rejected
            ),
            IntentState::Acknowledged => matches!(
                state,
                IntentState::Acknowledged
                    | IntentState::PartiallyFilled
                    | IntentState::Filled
                    | IntentState::Cancelled
            ),
            IntentState::PartiallyFilled => matches!(
                state,
                IntentState::PartiallyFilled | IntentState::Filled | IntentState::Cancelled
            ),
            _ => original_state == state,
        };
        if !allowed || evidence.is_empty() {
            return Err(StoreError::Invalid("INVALID_INTENT_TRANSITION"));
        }
        if original_exchange_id
            .as_deref()
            .is_some_and(|old| Some(old) != exchange_order_id)
        {
            return Err(StoreError::Invalid("EXCHANGE_ID_CONFLICT"));
        }
        // A signed fill can arrive before the POST response or order GET.
        // Never bind its intent to a different ordinary order or accept a
        // rejection contradicting executed quantity. A missing ordId on an
        // explicit rejection is NOT proof that the signed fill did not occur.
        // UNKNOWN without an ID remains a valid uncertain outcome.
        let rejected = state == IntentState::Rejected;
        if rejected || exchange_order_id.is_some() {
            let order_id = if rejected { None } else { exchange_order_id };
            let conflict: bool = match scope {
                Some((installation, account)) => tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM fills
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
                     AND (?4 IS NULL OR exchange_order_id<>?4))",
                    params![installation, account, id, order_id],
                    |row| row.get(0),
                )?,
                None if cash => return Err(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID")),
                None => tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM fills
                     WHERE intent_id=?1 AND (?2 IS NULL OR exchange_order_id<>?2))",
                    params![id, order_id],
                    |row| row.get(0),
                )?,
            };
            if conflict {
                return Err(StoreError::Invalid(if rejected {
                    "ORDER_REJECTION_CONFLICTS_WITH_SIGNED_FILL"
                } else if cash {
                    "SPOT_ORDER_READBACK_FILL_IDENTITY_CONFLICT"
                } else {
                    "ORDER_READBACK_FILL_IDENTITY_CONFLICT"
                }));
            }
        }
        // A generic outcome string cannot replace the original one-shot
        // capability or create the dedicated post-claim no-send proof.
        if evidence == "owner-confirmed-unsent:POST_PREFLIGHT_FAILED" {
            return Err(StoreError::Invalid(
                "POST_PREFLIGHT_REQUIRES_ORIGINAL_CLAIM",
            ));
        }
        if cash_sale_rejected {
            let native = scope.ok_or(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"))?;
            if exchange_order_id.is_some() {
                return Err(StoreError::Invalid("SPOT_SALE_REJECTION_UNPROVEN"));
            }
            Self::verify_cash_sale_rejection_sql(tx, native, id, evidence)?;
            if original_state == IntentState::Rejected {
                let terminal = Self::operation_sql(tx, scope, &format!("terminal:{id}"))?;
                let release =
                    Self::operation_sql(tx, scope, &format!("local-terminal-release:{id}"))?;
                if terminal.is_some_and(|v| {
                    v.kind == "TERMINAL"
                        && v.request_hash == request_hash
                        && v.result_ref == evidence
                }) && release.is_some_and(|v| {
                    v.kind == "LOCAL_TERMINAL_RELEASE"
                        && v.request_hash == request_hash
                        && v.result_ref == evidence
                }) {
                    return Ok(false);
                }
                return Err(StoreError::Invalid("SPOT_SALE_REJECTION_RECEIPT_CONFLICT"));
            }
        }
        if original_state.terminal() {
            // A terminal outcome already owns its durable identity and
            // evidence. Exact replay cannot move revision, time or risk state.
            let terminal = Self::operation_sql(tx, scope, &format!("terminal:{id}"))?;
            if original_exchange_id.as_deref() != exchange_order_id
                || !terminal.is_some_and(|receipt| {
                    receipt.kind == "TERMINAL"
                        && receipt.request_hash == request_hash
                        && receipt.result_ref == evidence
                })
            {
                return Err(StoreError::Invalid("UNIFIED_TERMINAL_RECEIPT_CONFLICT"));
            }
            return Ok(false);
        }
        let changed = match scope {
            Some((installation, account)) => tx.execute(
                "UPDATE intents SET state=?2,exchange_order_id=COALESCE(exchange_order_id,?3),
                 updated_at=?4,revision=revision+1
                 WHERE intent_id=?1 AND installation_id=?5 AND account_key=?6",
                params![
                    id,
                    state.as_str(),
                    exchange_order_id,
                    now,
                    installation,
                    account
                ],
            )?,
            None => tx.execute(
                "UPDATE intents SET state=?2,exchange_order_id=COALESCE(exchange_order_id,?3),
                 updated_at=?4,revision=revision+1 WHERE intent_id=?1",
                params![id, state.as_str(), exchange_order_id, now],
            )?,
        };
        if changed != 1 {
            return Err(StoreError::Invalid("ACCOUNT_OUTCOME_INTENT_CAS_FAILED"));
        }
        let risk_state = if state == IntentState::Unknown {
            "UNKNOWN"
        } else if risk_increase
            && matches!(state, IntentState::Filled | IntentState::PartiallyFilled)
        {
            "OPEN"
        } else if state.terminal() {
            "TERMINAL_PENDING_CENTRAL"
        } else {
            "OPEN"
        };
        let risk_rows = match scope {
            Some((installation, account)) => tx.execute(
                "UPDATE risk_receipts SET state=?2
                 WHERE intent_id=?1 AND installation_id=?3 AND account_key=?4",
                params![id, risk_state, installation, account],
            )?,
            None => tx.execute(
                "UPDATE risk_receipts SET state=?2 WHERE intent_id=?1",
                params![id, risk_state],
            )?,
        };
        // A v6 increase with no ORIGINAL AccountStore risk receipt must never
        // acknowledge an order while the campaign budget is unproven.
        if scope.is_some() && risk_increase && risk_rows != 1 {
            return Err(StoreError::Invalid("UNIFIED_OUTCOME_RISK_RECEIPT_MISSING"));
        }
        if state.terminal() {
            let operation = format!("terminal:{id}");
            match scope {
                Some((installation, account)) => {
                    let previous: Option<(String, String, String)> = tx
                        .query_row(
                            "SELECT kind,request_hash,result_ref FROM operation_receipts
                         WHERE installation_id=?1 AND account_key=?2 AND operation_id=?3",
                            params![installation, account, operation],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    if let Some((kind, hash, result)) = previous {
                        if kind != "TERMINAL" || hash != request_hash || result != evidence {
                            return Err(StoreError::Invalid("UNIFIED_TERMINAL_RECEIPT_CONFLICT"));
                        }
                    } else {
                        tx.execute(
                            "INSERT INTO operation_receipts(
                             installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
                             VALUES(?1,?2,?3,'TERMINAL',?4,?5,?6)",
                            params![
                                installation, account, operation,
                                request_hash, evidence, now
                            ],
                        )?;
                    }
                }
                None => {
                    tx.execute(
                        "INSERT INTO operation_receipts VALUES(?1,'TERMINAL',?2,?3,?4)
                         ON CONFLICT(operation_id) DO NOTHING",
                        params![operation, request_hash, evidence, now],
                    )?;
                }
            }
        }
        if cash_sale_rejected {
            Self::acknowledge_local_terminal_proof_sql(
                tx,
                scope,
                id,
                &request_hash,
                evidence,
                now,
            )?;
        }
        Ok(true)
    }

    pub fn verify_protection(&mut self, p: &ProtectionReceipt) -> StoreResult<()> {
        Self::verify_protection_sql(&self.connection, None, p)
    }

    /// Read-only proof of a signed, completely billed partial reducing IOC.
    /// No account-wide position assumption, reservation release, or test
    /// money mutation. The terminal venue quantity is compared to EVERY
    /// attributed finance row, with a separate exact signed bill per fill.
    /// A positive remaining position requires the separate verified-stop
    /// acknowledgement before its local marker can be completed.
    pub fn prove_local_partial_reduce(
        &self,
        id: &str,
        order_id: &str,
        venue_qty: Decimal,
        venue_at: i64,
    ) -> StoreResult<(Decimal, u64, String)> {
        Self::prove_local_partial_reduce_sql(
            &self.connection,
            None,
            id,
            order_id,
            venue_qty,
            venue_at,
        )
    }
    pub fn protection(&self, id: &str) -> StoreResult<Option<ProtectionReceipt>> {
        Self::protection_sql(&self.connection, None, id)
    }
    pub(crate) fn protection_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
    ) -> StoreResult<Option<ProtectionReceipt>> {
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(db, installation, account)?;
        }
        let (sql, args) = match scope {
            None => (
                "SELECT algo_id,side,quantity,trigger_price,trigger_basis,verified_at,source_digest FROM protection_receipts WHERE intent_id=?1",
                vec![rusqlite::types::Value::from(id.to_owned())],
            ),
            Some((i, a)) => (
                "SELECT algo_id,side,quantity,trigger_price,trigger_basis,verified_at,source_digest FROM protection_receipts WHERE intent_id=?1 AND installation_id=?2 AND account_key=?3",
                vec![
                    id.to_owned().into(),
                    i.to_owned().into(),
                    a.to_owned().into(),
                ],
            ),
        };
        let raw = db
            .query_row(sql, rusqlite::params_from_iter(args), |r| {
                Ok((
                    ProtectionReceipt {
                        intent_id: id.into(),
                        algo_id: r.get(0)?,
                        side: r.get(1)?,
                        quantity: Decimal::ZERO,
                        trigger_price: Decimal::ZERO,
                        trigger_basis: r.get(4)?,
                        verified_at: r.get(5)?,
                        source_digest: r.get(6)?,
                    },
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .optional()?;
        raw.map(|(mut p, q, t)| {
            p.quantity = decimal(q)?;
            p.trigger_price = decimal(t)?;
            Ok(p)
        })
        .transpose()
    }
    pub fn record_order_readback(
        &mut self,
        id: &str,
        order_id: &str,
        state: IntentState,
        cumulative_fill: Decimal,
        now: i64,
    ) -> StoreResult<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::record_order_readback_sql(&tx, None, id, order_id, state, cumulative_fill, now)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn record_order_readback_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        order_id: &str,
        state: IntentState,
        cumulative_fill: Decimal,
        now: i64,
    ) -> StoreResult<bool> {
        let product = Self::find_product_intent_sql(tx, scope, "intent_id", id)?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
        let (client_order_id, quantity, original_state, exchange_order_id, cash) = match product {
            TradeIntentReadback::Contract(i) => (
                i.client_order_id,
                i.plan.quantity,
                i.state,
                i.exchange_order_id,
                false,
            ),
            TradeIntentReadback::CashSpot(i) => (
                i.client_order_id,
                i.plan.purchase.estimate().gross_base,
                i.state,
                i.exchange_order_id,
                true,
            ),
            TradeIntentReadback::CashSpotSale(i) => (
                i.client_order_id,
                i.plan.quote.order_base,
                i.state,
                i.exchange_order_id,
                true,
            ),
        };
        if cumulative_fill < Decimal::ZERO || cumulative_fill > quantity || order_id.is_empty() {
            return Err(StoreError::Invalid("ORDER_READBACK_INVALID"));
        }
        if cash && scope.is_none() {
            return Err(StoreError::Invalid("SPOT_INTENT_SCOPE_INVALID"));
        }
        let (regression, fill_identity_conflict) = if cash {
            (
                "SPOT_ORDER_READBACK_FILL_REGRESSION",
                "SPOT_ORDER_READBACK_FILL_IDENTITY_CONFLICT",
            )
        } else {
            (
                "ORDER_READBACK_FILL_REGRESSION",
                "ORDER_READBACK_FILL_IDENTITY_CONFLICT",
            )
        };
        let prior: Option<(String, String, String, String)> = match scope {
            Some((installation, account)) => tx
                .query_row(
                    "SELECT intent_id,client_order_id,filled_qty,state FROM orders
                     WHERE installation_id=?1 AND account_key=?2 AND order_id=?3",
                    params![installation, account, order_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
            None => tx
                .query_row(
                    "SELECT intent_id,client_order_id,filled_qty,state FROM orders
                     WHERE order_id=?1",
                    [order_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
        };
        if exchange_order_id
            .as_deref()
            .is_some_and(|id| id != order_id)
        {
            return Err(StoreError::Invalid(if cash {
                "SPOT_ORDER_READBACK_IDENTITY_CONFLICT"
            } else {
                "ORDER_READBACK_IDENTITY_CONFLICT"
            }));
        }
        if cash {
            let valid = match state {
                IntentState::Acknowledged => cumulative_fill == Decimal::ZERO,
                IntentState::PartiallyFilled => {
                    cumulative_fill > Decimal::ZERO && cumulative_fill < quantity
                }
                IntentState::Filled => cumulative_fill == quantity,
                IntentState::Cancelled => cumulative_fill < quantity,
                _ => false,
            };
            if !valid {
                return Err(StoreError::Invalid("SPOT_ORDER_READBACK_FILL_INVALID"));
            }
        }
        if original_state.terminal() {
            // Terminal readback is verification only for every product.
            // Neither quantity nor the original settlement may be rewritten.
            let conflict = if cash {
                "SPOT_ORDER_READBACK_TERMINAL_CONFLICT"
            } else {
                "ORDER_READBACK_TERMINAL_CONFLICT"
            };
            let Some((owner, client, filled, saved_state)) = prior else {
                return Err(StoreError::Invalid(conflict));
            };
            if original_state != state
                || exchange_order_id.as_deref() != Some(order_id)
                || owner != id
                || client != client_order_id
                || decimal(filled)? != cumulative_fill
                || saved_state != state.as_str()
            {
                return Err(StoreError::Invalid(conflict));
            }
            return Ok(false);
        }
        // Every ordinary order shares the same monotonic cumulative-fill
        // rule. Neither a stale signed GET nor the same nonterminal state
        // can erase a previously observed or independently captured fill.
        if let Some((_, _, filled, _)) = prior
            && cumulative_fill < decimal(filled)?
        {
            return Err(StoreError::Invalid(regression));
        }
        {
            let sql = match scope {
                Some(_) => {
                    "SELECT exchange_order_id,qty FROM fills
                     WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3"
                }
                None => "SELECT exchange_order_id,qty FROM fills WHERE intent_id=?1",
            };
            let mut query = tx.prepare(sql)?;
            let read_fill =
                |r: &rusqlite::Row<'_>| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?));
            let rows = match scope {
                Some((installation, account)) => {
                    query.query_map(params![installation, account, id], read_fill)?
                }
                None => query.query_map([id], read_fill)?,
            };
            let mut captured = Decimal::ZERO;
            for row in rows {
                let (fill_order, qty) = row?;
                if fill_order != order_id {
                    return Err(StoreError::Invalid(fill_identity_conflict));
                }
                captured = captured
                    .checked_add(decimal(qty)?)
                    .ok_or(StoreError::Invalid("MONEY_OVERFLOW"))?;
            }
            if cumulative_fill < captured {
                return Err(StoreError::Invalid(regression));
            }
        }
        let changed=match scope {
            Some((installation,account))=>tx.execute("INSERT INTO orders VALUES(?1,?2,?3,?3,?4,?5,NULL,?6,?7) ON CONFLICT(installation_id,account_key,order_id) DO UPDATE SET filled_qty=excluded.filled_qty,state=excluded.state WHERE intent_id=excluded.intent_id AND client_order_id=excluded.client_order_id",params![installation,account,order_id,id,client_order_id,exact(cumulative_fill),state.as_str()])?,
            None=>tx.execute("INSERT INTO orders VALUES(?1,?1,?2,?3,NULL,?4,?5) ON CONFLICT(order_id) DO UPDATE SET filled_qty=excluded.filled_qty,state=excluded.state WHERE intent_id=excluded.intent_id AND client_order_id=excluded.client_order_id",params![order_id,id,client_order_id,exact(cumulative_fill),state.as_str()])?,
        };
        if changed != 1 {
            return Err(StoreError::Invalid("ORDER_READBACK_IDENTITY_CONFLICT"));
        }
        Self::record_outcome_sql_transaction(
            tx,
            scope,
            id,
            state,
            Some(order_id),
            "authenticated-order-readback",
            now,
        )?;
        Ok(true)
    }
    /// Resolve a durable protection stop only after the caller has independently
    /// verified fresh flat venue state, complete finance/central settlement and
    /// zero pending algos on this instrument. Require the SAME original central
    /// release receipt and zero SQL lots in the transaction that clears stop,
    /// intent incident and seals immutable recovery evidence.
    pub fn resolve_protection_incident_after_flat(
        &mut self,
        id: &str,
        digest: &str,
        now: i64,
    ) -> StoreResult<bool> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::resolve_protection_incident_after_flat_sql(&tx, None, id, digest, now)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn protection_incident(&mut self, id: &str, reason: &str, now: i64) -> StoreResult<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::protection_incident_sql(&tx, None, id, reason, now)?;
        tx.commit()?;
        Ok(())
    }
}
