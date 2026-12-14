use super::super::*;
impl AccountStore {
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
