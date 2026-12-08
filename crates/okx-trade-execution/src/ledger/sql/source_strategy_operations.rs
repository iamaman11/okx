//! Original strategy projections and decision journal on one account-scoped snapshot.
use super::super::*;
use crate::account_worker::{
    StrategyCloseOrigin, StrategyDecisionClaimCommand, StrategyOpenOrigin,
};

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct OpenBinding {
    decision_id: String,
    timeframe_ms: u64,
    last_closed_ms: u64,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct CloseBinding {
    decision_id: String,
    original_intent_id: String,
    predecessor_intent_id: Option<String>,
    timeframe_ms: u64,
    last_closed_ms: u64,
}

impl From<&StrategyCloseOrigin> for CloseBinding {
    fn from(origin: &StrategyCloseOrigin) -> Self {
        Self {
            decision_id: origin.claimed_decision_id.clone(),
            original_intent_id: origin.original_intent_id.clone(),
            predecessor_intent_id: origin.predecessor_intent_id.clone(),
            timeframe_ms: origin.claim.timeframe_ms,
            last_closed_ms: origin.claim.last_closed_ms,
        }
    }
}

impl AccountStore {
    pub(crate) fn verify_strategy_activation_sql(
        db: &Connection,
        scope: (&str, &str),
        instance_id: &str,
        activation_revision: i64,
    ) -> StoreResult<()> {
        let current = Self::instance_sql(db, Some(scope), instance_id)?
            .ok_or(StoreError::Invalid("STRATEGY_INSTANCE_NOT_FOUND"))?;
        if !current.enabled {
            return Err(StoreError::Invalid("STRATEGY_STOPPED"));
        }
        if current.policy_revision != activation_revision {
            return Err(StoreError::Invalid("STRATEGY_ACTIVATION_CHANGED"));
        }
        Ok(())
    }

    /// A later bar or a restarted process cannot prepare another automatic
    /// order over an unresolved strategy transition. Existing exact-intent
    /// replay is handled by the ledger, not treated as a new transition.
    pub(crate) fn require_strategy_transition_clear_sql(
        db: &Connection,
        scope: (&str, &str),
        instance_id: &str,
        instrument: &str,
        intent_id: &str,
        allow_proven_reduction: bool,
    ) -> StoreResult<()> {
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN decisions d
               USING(installation_id,account_key,decision_id)
               WHERE i.installation_id=?1 AND i.account_key=?2 AND d.instance_id=?3
                 AND i.instrument_id=?4 AND i.intent_id<>?5
                 AND i.state NOT IN('FILLED','CANCELLED','REJECTED'))
             OR EXISTS(SELECT 1 FROM risk_receipts r JOIN intents i
               USING(installation_id,account_key,intent_id)
               WHERE r.installation_id=?1 AND r.account_key=?2 AND r.instance_id=?3
                 AND i.instrument_id=?4 AND i.intent_id<>?5
                 AND r.state NOT IN('OPEN','RELEASED')
                 AND NOT (?6 AND i.risk_increase=0
                   AND i.state IN('FILLED','CANCELLED')
                   AND r.state='TERMINAL_PENDING_CENTRAL'
                   AND r.reservation_key='local:'||i.intent_id
                   AND EXISTS(SELECT 1 FROM operation_receipts proof
                     WHERE proof.installation_id=i.installation_id
                       AND proof.account_key=i.account_key
                       AND proof.operation_id='local-close-evidence:'||i.intent_id
                       AND proof.kind='LOCAL_CLOSE_TERMINAL_EVIDENCE'
                       AND proof.request_hash=i.request_hash
                       AND length(proof.result_ref)=64)))
             OR EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
               USING(installation_id,account_key,fill_id)
               WHERE p.installation_id=?1 AND p.account_key=?2 AND f.instrument_id=?4)",
            params![
                scope.0,
                scope.1,
                instance_id,
                instrument,
                intent_id,
                allow_proven_reduction
            ],
            |row| row.get(0),
        )?;
        if pending {
            return Err(StoreError::Invalid(
                "STRATEGY_TRANSITION_RECONCILIATION_PENDING",
            ));
        }
        Ok(())
    }

    pub(crate) fn verify_strategy_open_origin_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        origin: &StrategyOpenOrigin,
        decision: &Decision,
        intent: &NewIntent,
        now: i64,
    ) -> StoreResult<()> {
        let claim = &origin.claim;
        Self::verify_strategy_claim_binding_sql(tx, scope, claim)?;
        claim.require_fresh_boundary(now)?;
        let base = format!(
            "strategy:{}:{}:{}",
            claim.instance_id, claim.expected_version, claim.decision_key
        );
        let (id, digest, revision, _) = Self::latest_strategy_claim_sql(tx, Some(scope), &base)?
            .ok_or(StoreError::Invalid("STRATEGY_CLAIM_MISSING"))?;
        if id != origin.claimed_decision_id
            || id != decision.decision_id
            || digest != claim.input_digest
            || digest != decision.input_digest
            || revision != claim.policy_revision
            || revision != intent.policy_revision
            || decision.instance_id.as_deref() != Some(claim.instance_id.as_str())
        {
            return Err(StoreError::Invalid("STRATEGY_OPEN_CLAIM_CHANGED"));
        }
        if !intent.risk_increase
            || intent.plan.operation != "open"
            || intent.plan.strategy_instance != claim.instance_id
            || intent.plan.strategy_definition_version != claim.expected_version
            || intent.instrument_id != claim.instrument
            || intent.idempotency_key != claim.decision_key
        {
            return Err(StoreError::Invalid("STRATEGY_OPEN_BINDING_MISMATCH"));
        }
        if Self::operation_sql(tx, Some(scope), &format!("strategy-no-trade:{id}"))?.is_some()
            || Self::operation_sql(tx, Some(scope), &format!("strategy-target-flat:{id}"))?
                .is_some()
        {
            return Err(StoreError::Invalid("STRATEGY_OPEN_CLAIM_TERMINAL"));
        }
        // A reversal must not rely on the Engine's earlier lot snapshot.
        // Old open reservations can survive zero lots until verified venue
        // flatness, protection cleanup and settlement have committed.
        let exposure_pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM position_lots
               WHERE installation_id=?1 AND account_key=?2 AND instance_id=?3
                 AND instrument_id=?4 AND remaining_qty<>'0')
             OR EXISTS(SELECT 1 FROM risk_receipts r JOIN intents i
               USING(installation_id,account_key,intent_id)
               WHERE r.installation_id=?1 AND r.account_key=?2 AND r.instance_id=?3
                 AND i.instrument_id=?4 AND r.state<>'RELEASED')",
            params![scope.0, scope.1, claim.instance_id, claim.instrument],
            |row| row.get(0),
        )?;
        if exposure_pending {
            return Err(StoreError::Invalid(
                "STRATEGY_OPEN_PREVIOUS_EXPOSURE_PENDING",
            ));
        }
        Ok(())
    }

    pub(crate) fn bind_strategy_open_origin_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        origin: &StrategyOpenOrigin,
        stored: &StoredIntent,
        now: i64,
    ) -> StoreResult<()> {
        let operation = format!("strategy-open-origin:{}", stored.intent_id);
        let reference = serde_json::to_string(&OpenBinding {
            decision_id: origin.claimed_decision_id.clone(),
            timeframe_ms: origin.claim.timeframe_ms,
            last_closed_ms: origin.claim.last_closed_ms,
        })
        .map_err(|_| StoreError::Invalid("STRATEGY_OPEN_ORIGIN_ENCODE"))?;
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &operation)? {
            if prior.kind != "STRATEGY_OPEN_ORIGIN"
                || prior.request_hash != stored.request_hash
                || prior.result_ref != reference
            {
                return Err(StoreError::Invalid("STRATEGY_OPEN_ORIGIN_CONFLICT"));
            }
            return Ok(());
        }
        Self::insert_strategy_receipt_sql(
            tx,
            Some(scope),
            &operation,
            "STRATEGY_OPEN_ORIGIN",
            &stored.request_hash,
            &reference,
            now,
        )
    }

    /// Follow the deterministic chain through the indexed idempotency
    /// keys. An unresolved, zero-fill or unproven predecessor is replayed,
    /// not replaced. Every successful step consumes a positive execution.
    pub(crate) fn next_strategy_close_origin_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        mut origin: StrategyCloseOrigin,
    ) -> StoreResult<StrategyCloseOrigin> {
        Self::verify_strategy_claim_binding_sql(tx, scope, &origin.claim)?;
        origin.predecessor_intent_id = None;
        let mut visited = std::collections::BTreeSet::new();
        loop {
            let key = origin.close_key()?;
            let Some(prior) = Self::find_intent_sql(tx, Some(scope), "idempotency_key", &key)?
            else {
                return Ok(origin);
            };
            if !visited.insert(prior.intent_id.clone()) {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_CHAIN_CYCLE"));
            }
            if prior.risk_increase
                || prior.plan.operation != "close"
                || prior.plan.strategy_instance != origin.claim.instance_id
                || prior.instrument_id != origin.claim.instrument
            {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_CHAIN_MISMATCH"));
            }
            let Some(receipt) = Self::operation_sql(
                tx,
                Some(scope),
                &format!("strategy-close-origin:{}", prior.intent_id),
            )?
            else {
                // Older exact key remains replay-only; no successor may
                // be inferred from an intent without an origin receipt.
                return Ok(origin);
            };
            if receipt.kind != "STRATEGY_CLOSE_ORIGIN" || receipt.request_hash != prior.request_hash
            {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CONFLICT"));
            }
            let binding: CloseBinding = serde_json::from_str(&receipt.result_ref)
                .map_err(|_| StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CORRUPT"))?;
            if binding != CloseBinding::from(&origin) {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CONFLICT"));
            }
            if !matches!(prior.state, IntentState::Filled | IntentState::Cancelled) {
                return Ok(origin);
            }
            let proven = Self::operation_sql(
                tx,
                Some(scope),
                &format!("local-close-evidence:{}", prior.intent_id),
            )?;
            if !proven.is_some_and(|proof| {
                proof.kind == "LOCAL_CLOSE_TERMINAL_EVIDENCE"
                    && proof.request_hash == prior.request_hash
                    && proof.result_ref.len() == 64
            }) {
                return Ok(origin);
            }
            origin.predecessor_intent_id = Some(prior.intent_id);
        }
    }

    pub(crate) fn verify_strategy_close_origin_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        origin: &crate::account_worker::StrategyCloseOrigin,
        intent: &NewIntent,
        now: i64,
    ) -> StoreResult<()> {
        let claim = &origin.claim;
        Self::verify_strategy_claim_binding_sql(tx, scope, claim)?;
        claim.require_fresh_boundary(now)?;
        let base = format!(
            "strategy:{}:{}:{}",
            claim.instance_id, claim.expected_version, claim.decision_key
        );
        let (id, digest, revision, _) = Self::latest_strategy_claim_sql(tx, Some(scope), &base)?
            .ok_or(StoreError::Invalid("STRATEGY_CLAIM_MISSING"))?;
        if id != origin.claimed_decision_id
            || digest != claim.input_digest
            || revision != claim.policy_revision
            || revision != intent.policy_revision
        {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_CLAIM_CHANGED"));
        }
        if Self::operation_sql(tx, Some(scope), &format!("strategy-no-trade:{id}"))?.is_some()
            || Self::operation_sql(tx, Some(scope), &format!("strategy-target-flat:{id}"))?
                .is_some()
            || Self::strategy_has_intent_sql(tx, Some(scope), &claim.decision_key)?
        {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_CLAIM_TERMINAL"));
        }
        if intent.risk_increase
            || intent.plan.operation != "close"
            || intent.plan.strategy_instance != claim.instance_id
            || intent.plan.strategy_definition_version != claim.expected_version
            || intent.instrument_id != claim.instrument
            || intent.idempotency_key != origin.close_key()?
        {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_BINDING_MISMATCH"));
        }
        let selected = Self::next_strategy_close_origin_sql(tx, scope, origin.clone())?;
        if selected.predecessor_intent_id != origin.predecessor_intent_id {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_SUCCESSOR_CHANGED"));
        }
        let original =
            Self::find_intent_sql(tx, Some(scope), "intent_id", &origin.original_intent_id)?
                .ok_or(StoreError::Invalid("STRATEGY_CLOSE_ORIGINAL_MISSING"))?;
        if !original.risk_increase
            || original.plan.strategy_instance != claim.instance_id
            || original.instrument_id != claim.instrument
            || original.plan.position_side != intent.plan.position_side
        {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_ORIGINAL_MISMATCH"));
        }
        let mut query = tx.prepare(
            "SELECT remaining_qty,side FROM position_lots
             WHERE installation_id=?1 AND account_key=?2 AND instance_id=?3
               AND instrument_id=?4 AND intent_id=?5 AND remaining_qty<>'0'",
        )?;
        let mut rows = query.query(params![
            scope.0,
            scope.1,
            claim.instance_id,
            claim.instrument,
            origin.original_intent_id
        ])?;
        let mut total = Decimal::ZERO;
        while let Some(row) = rows.next()? {
            let quantity = decimal(row.get::<_, String>(0)?)?;
            let side: String = row.get(1)?;
            if quantity <= Decimal::ZERO || side != intent.plan.position_side {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_LOT_MISMATCH"));
            }
            total = total
                .checked_add(quantity)
                .ok_or(StoreError::Invalid("STRATEGY_CLOSE_QUANTITY_OVERFLOW"))?;
        }
        if total <= Decimal::ZERO || total != intent.plan.quantity {
            return Err(StoreError::Invalid("STRATEGY_CLOSE_QUANTITY_CHANGED"));
        }
        if let Some(predecessor) = &origin.predecessor_intent_id {
            let prior = Self::find_intent_sql(tx, Some(scope), "intent_id", predecessor)?
                .ok_or(StoreError::Invalid("STRATEGY_CLOSE_PREDECESSOR_MISSING"))?;
            if total >= prior.plan.quantity {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_REMAINDER_NOT_REDUCED"));
            }
        }
        Ok(())
    }

    /// The child intent is prepared in the same transaction as this origin
    /// receipt. Parent decisions retain their existing one-open-intent rule.
    pub(crate) fn bind_strategy_close_origin_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        origin: &crate::account_worker::StrategyCloseOrigin,
        stored: &StoredIntent,
        now: i64,
    ) -> StoreResult<()> {
        let operation = format!("strategy-close-origin:{}", stored.intent_id);
        let reference = serde_json::to_string(&CloseBinding::from(origin))
            .map_err(|_| StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_ENCODE"))?;
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &operation)? {
            if prior.kind != "STRATEGY_CLOSE_ORIGIN"
                || prior.request_hash != stored.request_hash
                || prior.result_ref != reference
            {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CONFLICT"));
            }
            return Ok(());
        }
        Self::insert_strategy_receipt_sql(
            tx,
            Some(scope),
            &operation,
            "STRATEGY_CLOSE_ORIGIN",
            &stored.request_hash,
            &reference,
            now,
        )
    }

    pub(crate) fn bind_strategy_send_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        intent: &StoredIntent,
        activation_revision: i64,
        now: i64,
    ) -> StoreResult<()> {
        let operation = format!("strategy-send:{}", intent.intent_id);
        Self::insert_strategy_receipt_sql(
            tx,
            Some(scope),
            &operation,
            "STRATEGY_SEND_ACTIVATION",
            &intent.request_hash,
            &activation_revision.to_string(),
            now,
        )
    }

    pub(crate) fn verify_strategy_send_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        intent_id: &str,
        now: i64,
    ) -> StoreResult<()> {
        let operation = format!("strategy-send:{intent_id}");
        let Some(receipt) = Self::operation_sql(tx, Some(scope), &operation)? else {
            return Ok(());
        };
        let (instance, hash): (String, String) = tx.query_row(
            "SELECT p.strategy_instance,i.request_hash FROM intent_plans p
             JOIN intents i USING(installation_id,account_key,intent_id)
             WHERE p.installation_id=?1 AND p.account_key=?2 AND p.intent_id=?3",
            params![scope.0, scope.1, intent_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if receipt.kind != "STRATEGY_SEND_ACTIVATION" || receipt.request_hash != hash {
            return Err(StoreError::Invalid("STRATEGY_SEND_ACTIVATION_CORRUPT"));
        }
        let activation_revision = receipt
            .result_ref
            .parse()
            .map_err(|_| StoreError::Invalid("STRATEGY_SEND_ACTIVATION_CORRUPT"))?;
        Self::verify_strategy_activation_sql(tx, scope, &instance, activation_revision)?;
        if let Some(origin) = Self::operation_sql(
            tx,
            Some(scope),
            &format!("strategy-open-origin:{intent_id}"),
        )? {
            if origin.kind != "STRATEGY_OPEN_ORIGIN" || origin.request_hash != hash {
                return Err(StoreError::Invalid("STRATEGY_OPEN_ORIGIN_CONFLICT"));
            }
            let binding: OpenBinding = serde_json::from_str(&origin.result_ref)
                .map_err(|_| StoreError::Invalid("STRATEGY_OPEN_ORIGIN_CORRUPT"))?;
            StrategyDecisionClaimCommand::require_boundary(
                binding.timeframe_ms,
                binding.last_closed_ms,
                now,
            )?;
        }
        if let Some(origin) = Self::operation_sql(
            tx,
            Some(scope),
            &format!("strategy-close-origin:{intent_id}"),
        )? {
            if origin.kind != "STRATEGY_CLOSE_ORIGIN" || origin.request_hash != hash {
                return Err(StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CONFLICT"));
            }
            let binding: CloseBinding = serde_json::from_str(&origin.result_ref)
                .map_err(|_| StoreError::Invalid("STRATEGY_CLOSE_ORIGIN_CORRUPT"))?;
            StrategyDecisionClaimCommand::require_boundary(
                binding.timeframe_ms,
                binding.last_closed_ms,
                now,
            )?;
        }
        Ok(())
    }

    pub(crate) fn strategy_status_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        id: &str,
        now: i64,
    ) -> StoreResult<StrategyStatusResult> {
        let instance = Self::instance_sql(db, scope, id)?
            .ok_or(StoreError::Invalid("STRATEGY_INSTANCE_NOT_FOUND"))?;
        let mut values = vec![rusqlite::types::Value::from(id.to_owned())];
        if let Some((i, a)) = scope {
            values.push(i.to_owned().into());
            values.push(a.to_owned().into());
        }
        let mut q = db.prepare(match scope {
            None => "SELECT lot_id,intent_id,fill_id,instrument_id,side,remaining_qty,cost,opened_at FROM position_lots WHERE instance_id=?1 AND remaining_qty<>'0' ORDER BY instrument_id,side,opened_at,lot_id LIMIT 51",
            Some(_) => "SELECT lot_id,intent_id,fill_id,instrument_id,side,remaining_qty,cost,opened_at FROM position_lots WHERE instance_id=?1 AND installation_id=?2 AND account_key=?3 AND remaining_qty<>'0' ORDER BY instrument_id,side,opened_at,lot_id LIMIT 51",
        })?;
        let mut positions = q
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            })?
            .map(|row| {
                let (lot_id, intent_id, fill_id, instrument_id, side, qty, cost, opened_at) = row?;
                Ok(StoredLot {
                    lot_id,
                    instance_id: Some(id.into()),
                    intent_id,
                    fill_id,
                    instrument_id,
                    side,
                    remaining_qty: decimal(qty)?,
                    cost: decimal(cost)?,
                    opened_at,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let partial = positions.len() > 50;
        positions.truncate(50);
        let initialized_at = Self::source_capture_state_sql(db, scope)?.initialized_at;
        let definition = Self::strategy_definition_sql(db, scope, id)?;
        let nav = Self::nav_summary_sql(
            db,
            scope,
            initialized_at,
            now,
            &[id.into()],
            &["USD".into()],
        )?;
        let risk =
            Self::financial_risk_sql(db, scope, now, if id == "manual" { None } else { Some(id) })?;
        let account = scope.filter(|_| id != "manual").map(|(_, account)| account);
        let configuration_digest = account
            .map(|account| instance.configuration_digest(account))
            .transpose()?;
        Ok(StrategyStatusResult {
            limits: StrategyStatusLimits {
                allocated_budget_usd: instance.budget,
                policy_revision: instance.policy_revision,
            },
            instance,
            definition,
            positions,
            positions_partial: partial,
            nav,
            capital_scope: if id == "manual" {
                StrategyCapitalScope::Account
            } else {
                StrategyCapitalScope::Strategy
            },
            risk,
            account: account.map(str::to_owned),
            configuration_digest,
        })
    }
    fn latest_strategy_claim_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        base: &str,
    ) -> StoreResult<Option<(String, String, i64, i64)>> {
        let mut values = vec![rusqlite::types::Value::from(base.to_owned())];
        if let Some((i, a)) = scope {
            values.push(i.to_owned().into());
            values.push(a.to_owned().into());
        }
        Ok(db.query_row(match scope {
            None=>"SELECT decision_id,input_digest,policy_revision,rowid FROM decisions WHERE decision_id=?1 OR (decision_id >= (?1 || ':retry:') AND decision_id < (?1 || ':retry;')) ORDER BY rowid DESC LIMIT 1",
            Some(_)=>"SELECT decision_id,input_digest,policy_revision,rowid FROM decisions WHERE installation_id=?2 AND account_key=?3 AND (decision_id=?1 OR (decision_id >= (?1 || ':retry:') AND decision_id < (?1 || ':retry;'))) ORDER BY rowid DESC LIMIT 1",
        },rusqlite::params_from_iter(values),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?)
    }
    fn strategy_has_intent_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        key: &str,
    ) -> StoreResult<bool> {
        Ok(match scope {
            None=>db.query_row("SELECT EXISTS(SELECT 1 FROM intents WHERE idempotency_key=?1)",[key],|r|r.get(0))?,
            Some((i,a))=>db.query_row("SELECT EXISTS(SELECT 1 FROM intents WHERE installation_id=?1 AND account_key=?2 AND idempotency_key=?3)",params![i,a,key],|r|r.get(0))?,
        })
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep SQL scope, original proof and CAS fields explicit at this bounded boundary."
    )]
    fn insert_strategy_decision_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        instance: &str,
        digest: &str,
        revision: i64,
        now: i64,
        reason: &str,
    ) -> StoreResult<()> {
        match scope {
            None => tx.execute(
                "INSERT INTO decisions VALUES(?1,?2,?3,?4,?5,?6)",
                params![id, instance, now, digest, revision, reason],
            )?,
            Some((i, a)) => tx.execute(
                "INSERT INTO decisions VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![i, a, id, instance, now, digest, revision, reason],
            )?,
        };
        Ok(())
    }
    fn insert_strategy_receipt_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        id: &str,
        kind: &str,
        digest: &str,
        result: &str,
        now: i64,
    ) -> StoreResult<()> {
        match scope {
            None => tx.execute(
                "INSERT INTO operation_receipts VALUES(?1,?2,?3,?4,?5)",
                params![id, kind, digest, result, now],
            )?,
            Some((i, a)) => tx.execute(
                "INSERT INTO operation_receipts VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![i, a, id, kind, digest, result, now],
            )?,
        };
        Ok(())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep SQL scope, original proof and CAS fields explicit at this bounded boundary."
    )]
    pub(crate) fn claim_strategy_decision_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        instance_id: &str,
        decision_key: &str,
        input_digest: &str,
        policy_revision: i64,
        expected_version: Option<&str>,
        now: i64,
    ) -> StoreResult<Option<String>> {
        if policy_revision < 1 {
            return Err(StoreError::Invalid("STRATEGY_POLICY_REVISION_INVALID"));
        }
        let version = Self::strategy_definition_sql(tx, scope, instance_id)?.version;
        if expected_version.is_some_and(|v| v != version) {
            return Err(StoreError::Invalid("STRATEGY_VERSION_CHANGED"));
        }
        let instance = Self::instance_sql(tx, scope, instance_id)?
            .ok_or(StoreError::Invalid("STRATEGY_INSTANCE_NOT_FOUND"))?;
        if !instance.enabled {
            return Err(StoreError::Invalid("STRATEGY_STOPPED"));
        }
        let base = format!("strategy:{instance_id}:{version}:{decision_key}");
        if let Some((prior_id, prior_digest, prior_revision, prior_row)) =
            Self::latest_strategy_claim_sql(tx, scope, &base)?
        {
            if prior_digest != input_digest {
                return Err(StoreError::Invalid("STRATEGY_DECISION_INPUT_CONFLICT"));
            }
            let terminal =
                Self::operation_sql(tx, scope, &format!("strategy-no-trade:{prior_id}"))?.is_some()
                    || Self::operation_sql(tx, scope, &format!("strategy-target-flat:{prior_id}"))?
                        .is_some();
            if Self::strategy_has_intent_sql(tx, scope, decision_key)? || terminal {
                return Ok(None);
            }
            if prior_revision == policy_revision {
                return Ok(Some(prior_id));
            }
            if policy_revision < prior_revision {
                return Err(StoreError::Invalid("STRATEGY_POLICY_REVISION_REGRESSION"));
            }
            let successor = format!("{base}:retry:{prior_row}:policy:{policy_revision}");
            Self::insert_strategy_decision_sql(
                tx,
                scope,
                &successor,
                instance_id,
                input_digest,
                policy_revision,
                now,
                "strategy-bar/policy-retry-v1",
            )?;
            Self::insert_strategy_receipt_sql(
                tx,
                scope,
                &format!("strategy-policy-retry:{prior_id}"),
                "strategy_policy_retry",
                input_digest,
                &successor,
                now,
            )?;
            return Ok(Some(successor));
        }
        Self::insert_strategy_decision_sql(
            tx,
            scope,
            &base,
            instance_id,
            input_digest,
            policy_revision,
            now,
            "strategy-bar/v1",
        )?;
        Ok(Some(base))
    }
    pub(crate) fn verify_strategy_claim_binding_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        claim: &crate::account_worker::StrategyDecisionClaimCommand,
    ) -> StoreResult<()> {
        use crate::account_worker::StrategyDecisionClaimCommand;
        Self::verify_strategy_activation_sql(
            tx,
            scope,
            &claim.instance_id,
            claim.activation_revision,
        )?;
        let instance = Self::instance_sql(tx, Some(scope), &claim.instance_id)?
            .ok_or(StoreError::Invalid("STRATEGY_INSTANCE_NOT_FOUND"))?;
        if instance.definition_version != claim.expected_version {
            return Err(StoreError::Invalid("STRATEGY_VERSION_CHANGED"));
        }
        claim.require_fresh_boundary(claim.time)?;
        if claim.instrument.is_empty()
            || StrategyDecisionClaimCommand::key_for(
                scope.1,
                &instance,
                &claim.instrument,
                claim.timeframe_ms,
                claim.last_closed_ms,
            )? != claim.decision_key
        {
            return Err(StoreError::Invalid("STRATEGY_DECISION_BINDING_MISMATCH"));
        }
        Ok(())
    }

    /// Only the exact latest claim of the still-active configuration can
    /// complete. In particular a delayed turn cannot finish a successor
    /// created after a policy change or a stop/start.
    pub(crate) fn finish_claimed_strategy_decision_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        command: &crate::account_worker::StrategyDecisionCompletionCommand,
    ) -> StoreResult<()> {
        use crate::account_worker::StrategyDecisionCompletion;
        let claim = &command.claim;
        Self::verify_strategy_claim_binding_sql(tx, scope, claim)?;
        let version = &claim.expected_version;
        let base = format!(
            "strategy:{}:{}:{}",
            claim.instance_id, version, claim.decision_key
        );
        let (id, digest, revision, _) = Self::latest_strategy_claim_sql(tx, Some(scope), &base)?
            .ok_or(StoreError::Invalid("STRATEGY_CLAIM_MISSING"))?;
        if id != command.claimed_decision_id
            || digest != claim.input_digest
            || revision != claim.policy_revision
        {
            return Err(StoreError::Invalid("STRATEGY_COMPLETION_CLAIM_CHANGED"));
        }
        let no_trade = format!("strategy-no-trade:{id}");
        let flat = format!("strategy-target-flat:{id}");
        let (operation, other) = match &command.completion {
            StrategyDecisionCompletion::NoTrade => (&no_trade, &flat),
            StrategyDecisionCompletion::Flat => (&flat, &no_trade),
        };
        if Self::operation_sql(tx, Some(scope), other)?.is_some() {
            return Err(StoreError::Invalid("STRATEGY_COMPLETION_CONFLICT"));
        }
        if Self::operation_sql(tx, Some(scope), operation)?.is_some() {
            return Ok(());
        }
        claim.require_fresh_boundary(command.time)?;
        match &command.completion {
            StrategyDecisionCompletion::NoTrade => Self::finish_strategy_no_trade_sql(
                tx,
                Some(scope),
                &claim.instance_id,
                &claim.decision_key,
                Some(version),
                command.time,
            ),
            StrategyDecisionCompletion::Flat => {
                if Self::strategy_has_intent_sql(tx, Some(scope), &claim.decision_key)? {
                    return Err(StoreError::Invalid("STRATEGY_FLAT_COMPLETION_INVALID"));
                }
                // This receipt proves zero *owned SQL exposure* and no known
                // unresolved intents or pending fill projection. It is not
                // a fresh venue position or full account settlement proof.
                let pending: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM position_lots
                       WHERE installation_id=?1 AND account_key=?2 AND instance_id=?3
                         AND instrument_id=?4 AND remaining_qty<>'0')
                     OR EXISTS(SELECT 1 FROM intents i JOIN decisions d
                       USING(installation_id,account_key,decision_id)
                       WHERE i.installation_id=?1 AND i.account_key=?2 AND d.instance_id=?3
                         AND i.instrument_id=?4 AND i.state NOT IN('FILLED','CANCELLED','REJECTED'))
                     OR EXISTS(SELECT 1 FROM risk_receipts r JOIN intents i
                       USING(installation_id,account_key,intent_id)
                       WHERE r.installation_id=?1 AND r.account_key=?2 AND r.instance_id=?3
                         AND i.instrument_id=?4 AND r.state<>'RELEASED')
                     OR EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
                       USING(installation_id,account_key,fill_id)
                       WHERE p.installation_id=?1 AND p.account_key=?2 AND f.instrument_id=?4)",
                    params![scope.0, scope.1, claim.instance_id, claim.instrument],
                    |row| row.get(0),
                )?;
                if pending {
                    return Err(StoreError::Invalid("STRATEGY_FLAT_RECONCILIATION_PENDING"));
                }
                Self::insert_strategy_receipt_sql(
                    tx,
                    Some(scope),
                    operation,
                    "strategy_target_flat",
                    &digest,
                    "TARGET_FLAT_SQL_OBSERVED",
                    command.time,
                )?;
                tx.execute(
                    "UPDATE strategy_instances SET last_decision_key=?1
                     WHERE installation_id=?2 AND account_key=?3 AND instance_id=?4",
                    params![claim.decision_key, scope.0, scope.1, claim.instance_id],
                )?;
                Ok(())
            }
        }
    }

    pub(crate) fn finish_strategy_no_trade_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        instance_id: &str,
        decision_key: &str,
        expected_version: Option<&str>,
        now: i64,
    ) -> StoreResult<()> {
        let version = Self::strategy_definition_sql(tx, scope, instance_id)?.version;
        if expected_version.is_some_and(|v| v != version) {
            return Err(StoreError::Invalid("STRATEGY_VERSION_CHANGED"));
        }
        let base = format!("strategy:{instance_id}:{version}:{decision_key}");
        let (id, digest, _, _) = Self::latest_strategy_claim_sql(tx, scope, &base)?
            .ok_or(StoreError::Invalid("STRATEGY_CLAIM_MISSING"))?;
        if Self::strategy_has_intent_sql(tx, scope, decision_key)? {
            return Err(StoreError::Invalid("STRATEGY_ALREADY_HAS_INTENT"));
        }
        let operation = format!("strategy-no-trade:{id}");
        if Self::operation_sql(tx, scope, &operation)?.is_none() {
            Self::insert_strategy_receipt_sql(
                tx,
                scope,
                &operation,
                "strategy_no_trade",
                &digest,
                "NO_TRADE",
                now,
            )?;
        }
        match scope {
            None=>tx.execute("UPDATE strategy_instances SET last_decision_key=?2 WHERE instance_id=?1",params![instance_id,decision_key])?,
            Some((i,a))=>tx.execute("UPDATE strategy_instances SET last_decision_key=?2 WHERE instance_id=?1 AND installation_id=?3 AND account_key=?4",params![instance_id,decision_key,i,a])?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn database() -> Connection {
        initialize_database(Connection::open_in_memory().unwrap())
    }

    fn initialize_database(db: Connection) -> Connection {
        db.execute_batch(include_str!("../../../schema/finance-unified-v1.sql"))
            .unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        for account in ["strategy-A", "strategy-B"] {
            db.execute(
                "INSERT INTO account_meta VALUES(1,?1,'installation',2,1,'test','init','test')",
                [account],
            )
            .unwrap();
            db.execute(
                "INSERT INTO account_policy VALUES('installation',?1,1,1,0,'campaign','20','0')",
                [account],
            )
            .unwrap();
        }
        db
    }
    fn create(tx: &rusqlite::Transaction<'_>, account: &str) -> StrategyInstance {
        let instance = StrategyInstance {
            instance_id: "same-instance".into(),
            definition_id: "no_trade".into(),
            definition_version: "1".into(),
            parameters: "{}".into(),
            enabled: true,
            policy_revision: 1,
            budget: Decimal::ONE,
            last_decision_key: None,
        };
        let receipt = AccountStore::mutate_instance_sql(
            tx,
            Some(("installation", account)),
            "same-create",
            "create-hash",
            "create",
            &instance,
            None,
            2,
        )
        .unwrap();
        serde_json::from_str(&receipt.result_ref).unwrap()
    }
    #[test]
    fn native_strategy_contract_mutation_replay_conflict_revision_and_status_are_scoped() {
        let mut db = database();
        let tx = db.transaction().unwrap();
        let a = create(&tx, "strategy-A");
        let b = create(&tx, "strategy-B");
        assert_eq!(a.definition_version, b.definition_version);
        let scope = Some(("installation", "strategy-A"));
        let changes = tx.total_changes();
        let replay = AccountStore::mutate_instance_sql(
            &tx,
            scope,
            "same-create",
            "create-hash",
            "create",
            &a,
            None,
            3,
        )
        .unwrap();
        assert_eq!(tx.total_changes(), changes);
        assert_eq!(
            serde_json::from_str::<StrategyInstance>(&replay.result_ref)
                .unwrap()
                .definition_version,
            a.definition_version
        );
        assert!(matches!(
            AccountStore::mutate_instance_sql(
                &tx,
                scope,
                "same-create",
                "different",
                "create",
                &a,
                None,
                3
            ),
            Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"))
        ));
        let mut updated = a.clone();
        updated.parameters = "{\"fast\":3}".into();
        updated.policy_revision = 2;
        let changes = tx.total_changes();
        assert!(matches!(
            AccountStore::mutate_instance_sql(
                &tx,
                scope,
                "update",
                "update-hash",
                "update",
                &updated,
                Some(1),
                4,
            ),
            Err(StoreError::Invalid("STRATEGY_UPDATE_REQUIRES_STOPPED"))
        ));
        assert_eq!(tx.total_changes(), changes);
        assert!(
            AccountStore::operation_sql(&tx, scope, "update")
                .unwrap()
                .is_none()
        );

        let mut stopped = a.clone();
        stopped.policy_revision = 2;
        let receipt = AccountStore::mutate_instance_sql(
            &tx,
            scope,
            "stop",
            "stop-hash",
            "stop",
            &stopped,
            Some(1),
            5,
        )
        .unwrap();
        let stopped: StrategyInstance = serde_json::from_str(&receipt.result_ref).unwrap();
        assert!(!stopped.enabled);
        assert_eq!(stopped.definition_version, a.definition_version);

        updated.enabled = stopped.enabled;
        updated.policy_revision = 3;
        let receipt = AccountStore::mutate_instance_sql(
            &tx,
            scope,
            "update",
            "update-hash",
            "update",
            &updated,
            Some(stopped.policy_revision),
            6,
        )
        .unwrap();
        let updated: StrategyInstance = serde_json::from_str(&receipt.result_ref).unwrap();
        assert_ne!(updated.definition_version, a.definition_version);
        assert!(matches!(
            AccountStore::mutate_instance_sql(
                &tx,
                scope,
                "stale-update",
                "hash",
                "update",
                &updated,
                Some(stopped.policy_revision),
                7
            ),
            Err(StoreError::Invalid("INSTANCE_REVISION_CONFLICT"))
        ));
        for index in 0..51 {
            tx.execute("INSERT INTO position_lots VALUES('installation','strategy-A',?1,'same-instance',NULL,NULL,'BTC-USDT-SWAP','long','1','100',5)",[format!("lot-{index:03}")]).unwrap();
        }
        tx.execute("INSERT INTO position_lots VALUES('installation','strategy-B','lot-000','same-instance',NULL,NULL,'ETH-USDT-SWAP','short','2','200',5)",[]).unwrap();
        let status = AccountStore::strategy_status_sql(&tx, scope, &a.instance_id, 6).unwrap();
        assert!(!status.instance.enabled);
        assert_eq!(status.positions.len(), 50);
        assert!(status.positions_partial);
        assert!(
            status
                .positions
                .iter()
                .all(|position| position.instrument_id == "BTC-USDT-SWAP")
        );
        assert_eq!(status.instance.policy_revision, 3);
        assert_eq!(status.definition.version, updated.definition_version);
        assert_eq!(status.account.as_deref(), Some("strategy-A"));
        assert!(status.configuration_digest.is_some());
        let other = AccountStore::strategy_status_sql(
            &tx,
            Some(("installation", "strategy-B")),
            &a.instance_id,
            6,
        )
        .unwrap();
        assert!(other.instance.enabled);
        assert_eq!(other.positions.len(), 1);
        assert!(!other.positions_partial);
        assert_eq!(other.positions[0].instrument_id, "ETH-USDT-SWAP");
        assert_eq!(other.instance.policy_revision, 1);
        assert_eq!(other.definition.version, b.definition_version);
        tx.commit().unwrap();
    }
    #[test]
    fn native_strategy_contract_claim_retry_and_no_trade_are_exact_and_scoped() {
        let mut db = database();
        let tx = db.transaction().unwrap();
        let a = create(&tx, "strategy-A");
        create(&tx, "strategy-B");
        let scope = Some(("installation", "strategy-A"));
        let other = Some(("installation", "strategy-B"));
        let claim = |tx: &rusqlite::Transaction<'_>, scope, rev, digest| {
            AccountStore::claim_strategy_decision_sql(
                tx,
                scope,
                "same-instance",
                "same-bar",
                digest,
                rev,
                Some(&a.definition_version),
                7,
            )
        };
        let first = claim(&tx, scope, 1, "inputs").unwrap().unwrap();
        assert_eq!(claim(&tx, scope, 1, "inputs").unwrap(), Some(first.clone()));
        assert!(matches!(
            claim(&tx, scope, 1, "different"),
            Err(StoreError::Invalid("STRATEGY_DECISION_INPUT_CONFLICT"))
        ));
        let second = claim(&tx, scope, 2, "inputs").unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(
            AccountStore::operation_sql(&tx, scope, &format!("strategy-policy-retry:{first}"))
                .unwrap()
                .unwrap()
                .result_ref,
            second
        );
        assert!(matches!(
            claim(&tx, scope, 1, "inputs"),
            Err(StoreError::Invalid("STRATEGY_POLICY_REVISION_REGRESSION"))
        ));
        assert!(matches!(
            AccountStore::claim_strategy_decision_sql(
                &tx,
                scope,
                "same-instance",
                "same-bar",
                "inputs",
                2,
                Some("stale-version"),
                7
            ),
            Err(StoreError::Invalid("STRATEGY_VERSION_CHANGED"))
        ));
        // Identical account-local instance, bar and decision IDs remain independent.
        assert_eq!(claim(&tx, other, 1, "inputs").unwrap(), Some(first));
        AccountStore::finish_strategy_no_trade_sql(
            &tx,
            scope,
            "same-instance",
            "same-bar",
            Some(&a.definition_version),
            8,
        )
        .unwrap();
        let receipt =
            AccountStore::operation_sql(&tx, scope, &format!("strategy-no-trade:{second}"))
                .unwrap()
                .unwrap();
        assert_eq!(receipt.kind, "strategy_no_trade");
        assert_eq!(receipt.request_hash, "inputs");
        assert_eq!(receipt.result_ref, "NO_TRADE");
        AccountStore::finish_strategy_no_trade_sql(
            &tx,
            scope,
            "same-instance",
            "same-bar",
            Some(&a.definition_version),
            9,
        )
        .unwrap();
        assert_eq!(
            AccountStore::operation_sql(&tx, scope, &format!("strategy-no-trade:{second}"))
                .unwrap()
                .unwrap()
                .committed_at,
            8
        );
        assert!(claim(&tx, scope, 3, "inputs").unwrap().is_none());
        assert!(claim(&tx, other, 1, "inputs").unwrap().is_some());
        assert!(
            AccountStore::operation_sql(&tx, other, &format!("strategy-no-trade:{second}"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            AccountStore::instance_sql(&tx, scope, "same-instance")
                .unwrap()
                .unwrap()
                .last_decision_key
                .as_deref(),
            Some("same-bar")
        );
        assert_eq!(
            AccountStore::instance_sql(&tx, other, "same-instance")
                .unwrap()
                .unwrap()
                .last_decision_key,
            None
        );
        tx.commit().unwrap();
    }
    #[test]
    fn claimed_completion_fences_superseded_claims_and_flat_requires_zero_owned_exposure() {
        use crate::account_worker::{
            StrategyDecisionClaimCommand, StrategyDecisionCompletion,
            StrategyDecisionCompletionCommand,
        };
        let mut db = database();
        let tx = db.transaction().unwrap();
        let a = create(&tx, "strategy-A");
        create(&tx, "strategy-B");
        let scope = ("installation", "strategy-A");
        let mut claim = StrategyDecisionClaimCommand {
            instance_id: a.instance_id.clone(),
            decision_key: StrategyDecisionClaimCommand::key_for(
                scope.1,
                &a,
                "BTC-USDT-SWAP",
                60_000,
                60_000,
            )
            .unwrap(),
            instrument: "BTC-USDT-SWAP".into(),
            timeframe_ms: 60_000,
            last_closed_ms: 60_000,
            input_digest: "inputs".into(),
            policy_revision: 1,
            expected_version: a.definition_version.clone(),
            activation_revision: a.policy_revision,
            time: 60_001,
        };
        let claim_sql = |claim: &StrategyDecisionClaimCommand| {
            AccountStore::claim_strategy_decision_sql(
                &tx,
                Some(scope),
                &claim.instance_id,
                &claim.decision_key,
                &claim.input_digest,
                claim.policy_revision,
                Some(&claim.expected_version),
                claim.time,
            )
            .unwrap()
            .unwrap()
        };
        let first = claim_sql(&claim);
        let mut command = StrategyDecisionCompletionCommand {
            claim: claim.clone(),
            claimed_decision_id: first,
            completion: StrategyDecisionCompletion::NoTrade,
            time: 60_002,
        };
        claim.policy_revision = 2;
        let latest = claim_sql(&claim);
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command),
            Err(StoreError::Invalid("STRATEGY_COMPLETION_CLAIM_CHANGED"))
        ));
        command.claim = claim;
        command.claimed_decision_id = latest.clone();
        command.completion = StrategyDecisionCompletion::Flat;
        let mut wrong_instrument = command.clone();
        wrong_instrument.claim.instrument = "ETH-USDT-SWAP".into();
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &wrong_instrument),
            Err(StoreError::Invalid("STRATEGY_DECISION_BINDING_MISMATCH"))
        ));
        let mut expired = command.clone();
        expired.time = 120_001;
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &expired),
            Err(StoreError::Invalid("STRATEGY_SIGNAL_EXPIRED_OR_NONCAUSAL"))
        ));
        tx.execute(
            "INSERT INTO position_lots VALUES('installation','strategy-A','lot',
                'same-instance',NULL,NULL,'BTC-USDT-SWAP','long','1','10',7)",
            [],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command),
            Err(StoreError::Invalid("STRATEGY_FLAT_RECONCILIATION_PENDING"))
        ));
        tx.execute("DELETE FROM position_lots WHERE lot_id='lot'", [])
            .unwrap();
        tx.execute(
            "INSERT INTO intents(installation_id,account_key,intent_id,idempotency_key,
                request_hash,decision_id,state,revision,client_order_id,deadline,plan_hash,
                policy_revision,risk_increase,instrument_id,created_at,updated_at)
             VALUES('installation','strategy-A','pending','old-bar','hash',?1,
                'UNKNOWN',1,'client',100,'plan',2,1,'BTC-USDT-SWAP',7,7)",
            [&latest],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command),
            Err(StoreError::Invalid("STRATEGY_FLAT_RECONCILIATION_PENDING"))
        ));
        // A new decision on the next bar cannot bypass unresolved native
        // intent state; the SQL owner must admit only after reconciliation.
        assert!(matches!(
            AccountStore::require_strategy_transition_clear_sql(
                &tx,
                scope,
                &a.instance_id,
                "BTC-USDT-SWAP",
                "next-bar-intent",
                false,
            ),
            Err(StoreError::Invalid(
                "STRATEGY_TRANSITION_RECONCILIATION_PENDING"
            ))
        ));
        AccountStore::require_strategy_transition_clear_sql(
            &tx,
            scope,
            &a.instance_id,
            "BTC-USDT-SWAP",
            "pending",
            false,
        )
        .unwrap();
        AccountStore::require_strategy_transition_clear_sql(
            &tx,
            ("installation", "strategy-B"),
            &a.instance_id,
            "BTC-USDT-SWAP",
            "next-bar-intent",
            false,
        )
        .unwrap();
        AccountStore::require_strategy_transition_clear_sql(
            &tx,
            scope,
            &a.instance_id,
            "ETH-USDT-SWAP",
            "next-bar-intent",
            false,
        )
        .unwrap();
        tx.execute(
            "UPDATE intents SET state='PARTIALLY_FILLED' WHERE intent_id='pending'",
            [],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::require_strategy_transition_clear_sql(
                &tx,
                scope,
                &a.instance_id,
                "BTC-USDT-SWAP",
                "next-bar-intent",
                false,
            ),
            Err(StoreError::Invalid(
                "STRATEGY_TRANSITION_RECONCILIATION_PENDING"
            ))
        ));
        tx.execute(
            "UPDATE intents SET state='CANCELLED' WHERE intent_id='pending'",
            [],
        )
        .unwrap();
        AccountStore::require_strategy_transition_clear_sql(
            &tx,
            scope,
            &a.instance_id,
            "BTC-USDT-SWAP",
            "next-bar-intent",
            false,
        )
        .unwrap();
        tx.execute(
            "INSERT INTO position_lots VALUES('installation','strategy-B','other-lot',
                'same-instance',NULL,NULL,'BTC-USDT-SWAP','long','1','10',7)",
            [],
        )
        .unwrap();
        AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command).unwrap();
        let receipt = AccountStore::operation_sql(
            &tx,
            Some(scope),
            &format!("strategy-target-flat:{latest}"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(receipt.result_ref, "TARGET_FLAT_SQL_OBSERVED");
        let changes = tx.total_changes();
        AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command).unwrap();
        assert_eq!(tx.total_changes(), changes);
        command.completion = StrategyDecisionCompletion::NoTrade;
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command),
            Err(StoreError::Invalid("STRATEGY_COMPLETION_CONFLICT"))
        ));
        tx.execute(
            "UPDATE strategy_instances SET enabled=0 WHERE account_key='strategy-A'",
            [],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::finish_claimed_strategy_decision_sql(&tx, scope, &command),
            Err(StoreError::Invalid("STRATEGY_STOPPED"))
        ));
        tx.commit().unwrap();
    }

    #[test]
    fn native_strategy_close_origin_binds_owned_lot_and_durable_parent() {
        use crate::account_worker::{StrategyCloseOrigin, StrategyDecisionClaimCommand};
        let path = std::env::temp_dir().join(format!(
            "okx-strategy-close-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut db = initialize_database(Connection::open(&path).unwrap());
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        db.pragma_update(None, "synchronous", "FULL").unwrap();
        let tx = db.transaction().unwrap();
        let a = create(&tx, "strategy-A");
        create(&tx, "strategy-B");
        let scope = ("installation", "strategy-A");
        let definition =
            AccountStore::strategy_definition_sql(&tx, Some(scope), &a.instance_id).unwrap();
        let opening = NewIntent {
            plan: IntentPlan {
                strategy_definition_id: definition.definition_id,
                strategy_definition_version: definition.version,
                strategy_parameters_digest: definition.parameters_digest,
                operation: "open".into(),
                side: "buy".into(),
                quantity: Decimal::from(2),
                limit_price: Decimal::from(100),
                stop_price: Some(Decimal::from(99)),
                strategy_instance: a.instance_id.clone(),
                planned_loss_usd: Decimal::ONE,
                source_generation: 1,
                position_side: "long".into(),
                private_source_generation: 1,
                contract_value: Decimal::ONE,
                inverse: false,
                settlement_currency: "USDT".into(),
            },
            intent_id: "original".into(),
            idempotency_key: "open-request".into(),
            request_hash: "open-hash".into(),
            client_order_id: "open-client".into(),
            deadline: 120_000,
            plan_hash: "open-plan".into(),
            policy_revision: 1,
            risk_increase: true,
            instrument_id: "BTC-USDT-SWAP".into(),
        };
        let mut child = Decision {
            decision_id: "opening-decision".into(),
            instance_id: Some(a.instance_id.clone()),
            decision_at: 60_001,
            input_digest: "opening-input".into(),
            policy_revision: 1,
            code_version: "test".into(),
        };
        AccountStore::prepare_sql_transaction(&tx, Some(scope), &child, &opening).unwrap();
        tx.execute(
            "UPDATE intents SET state='FILLED' WHERE intent_id='original'",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO position_lots VALUES('installation','strategy-A','owned',
                'same-instance','original',NULL,'BTC-USDT-SWAP','long','2','100',60001)",
            [],
        )
        .unwrap();
        let claim = StrategyDecisionClaimCommand {
            instance_id: a.instance_id.clone(),
            decision_key: StrategyDecisionClaimCommand::key_for(
                scope.1,
                &a,
                "BTC-USDT-SWAP",
                60_000,
                60_000,
            )
            .unwrap(),
            instrument: "BTC-USDT-SWAP".into(),
            timeframe_ms: 60_000,
            last_closed_ms: 60_000,
            input_digest: "close-input".into(),
            policy_revision: 1,
            expected_version: a.definition_version.clone(),
            activation_revision: a.policy_revision,
            time: 60_002,
        };
        let parent = AccountStore::claim_strategy_decision_sql(
            &tx,
            Some(scope),
            &claim.instance_id,
            &claim.decision_key,
            &claim.input_digest,
            claim.policy_revision,
            Some(&claim.expected_version),
            claim.time,
        )
        .unwrap()
        .unwrap();
        let open_origin = StrategyOpenOrigin {
            claim: claim.clone(),
            claimed_decision_id: parent.clone(),
        };
        let mut automatic_open = NewIntent {
            intent_id: "automatic-open".into(),
            idempotency_key: claim.decision_key.clone(),
            request_hash: "automatic-open-hash".into(),
            client_order_id: "automatic-open-client".into(),
            plan: opening.plan.clone(),
            deadline: opening.deadline,
            plan_hash: opening.plan_hash.clone(),
            policy_revision: opening.policy_revision,
            risk_increase: opening.risk_increase,
            instrument_id: opening.instrument_id.clone(),
        };
        let opening_decision = Decision {
            decision_id: parent.clone(),
            instance_id: Some(a.instance_id.clone()),
            decision_at: 60_002,
            input_digest: claim.input_digest.clone(),
            policy_revision: 1,
            code_version: "test".into(),
        };
        assert!(matches!(
            AccountStore::verify_strategy_open_origin_sql(
                &tx,
                scope,
                &open_origin,
                &opening_decision,
                &automatic_open,
                60_003,
            ),
            Err(StoreError::Invalid(
                "STRATEGY_OPEN_PREVIOUS_EXPOSURE_PENDING"
            ))
        ));
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0' WHERE lot_id='owned'",
            [],
        )
        .unwrap();
        AccountStore::verify_strategy_open_origin_sql(
            &tx,
            scope,
            &open_origin,
            &opening_decision,
            &automatic_open,
            60_003,
        )
        .unwrap();
        tx.execute(
            "UPDATE position_lots SET remaining_qty='2' WHERE lot_id='owned'",
            [],
        )
        .unwrap();
        automatic_open.instrument_id = "ETH-USDT-SWAP".into();
        assert!(matches!(
            AccountStore::verify_strategy_open_origin_sql(
                &tx,
                scope,
                &open_origin,
                &opening_decision,
                &automatic_open,
                60_003,
            ),
            Err(StoreError::Invalid("STRATEGY_OPEN_BINDING_MISMATCH"))
        ));
        let origin = StrategyCloseOrigin {
            claim,
            claimed_decision_id: parent.clone(),
            original_intent_id: "original".into(),
            predecessor_intent_id: None,
        };
        let mut close = opening;
        close.plan.operation = "close".into();
        close.plan.side = "sell".into();
        close.plan.stop_price = None;
        close.plan.planned_loss_usd = Decimal::ZERO;
        close.intent_id = "close".into();
        close.idempotency_key = origin.close_key().unwrap();
        close.request_hash = "close-hash".into();
        close.client_order_id = "close-client".into();
        close.plan_hash = "close-plan".into();
        close.risk_increase = false;
        AccountStore::verify_strategy_close_origin_sql(&tx, scope, &origin, &close, 60_003)
            .unwrap();
        let mut wrong = origin.clone();
        wrong.claimed_decision_id = "foreign-claim".into();
        assert!(matches!(
            AccountStore::verify_strategy_close_origin_sql(&tx, scope, &wrong, &close, 60_003),
            Err(StoreError::Invalid("STRATEGY_CLOSE_CLAIM_CHANGED"))
        ));
        close.plan.quantity = Decimal::ONE;
        assert!(matches!(
            AccountStore::verify_strategy_close_origin_sql(&tx, scope, &origin, &close, 60_003),
            Err(StoreError::Invalid("STRATEGY_CLOSE_QUANTITY_CHANGED"))
        ));
        close.plan.quantity = Decimal::from(2);
        child.decision_id = "closing-decision".into();
        child.input_digest = "child-input".into();
        AccountStore::prepare_sql_transaction(&tx, Some(scope), &child, &close).unwrap();
        let stored = AccountStore::find_intent_sql(&tx, Some(scope), "intent_id", "close")
            .unwrap()
            .unwrap();
        AccountStore::bind_strategy_close_origin_sql(&tx, scope, &origin, &stored, 60_003).unwrap();
        let changes = tx.total_changes();
        AccountStore::bind_strategy_close_origin_sql(&tx, scope, &origin, &stored, 60_004).unwrap();
        assert_eq!(changes, tx.total_changes());
        let receipt = AccountStore::operation_sql(&tx, Some(scope), "strategy-close-origin:close")
            .unwrap()
            .unwrap();
        assert_eq!(receipt.kind, "STRATEGY_CLOSE_ORIGIN");
        let binding: CloseBinding = serde_json::from_str(&receipt.result_ref).unwrap();
        assert_eq!(binding.decision_id, parent);
        assert_eq!(binding.original_intent_id, "original");
        assert!(binding.predecessor_intent_id.is_none());
        // A terminal local reservation remains financially unresolved.
        // The narrow reducing-only gate must require the exact proof.
        tx.execute(
            "INSERT INTO risk_receipts VALUES('local:close','close','strategy-A',
               'installation','same-instance','close-plan',1,'receipt','0','fx',
               'TERMINAL_PENDING_CENTRAL')",
            [],
        )
        .unwrap();
        let transition = |tx: &rusqlite::Transaction<'_>, reduction| {
            AccountStore::require_strategy_transition_clear_sql(
                tx,
                scope,
                &a.instance_id,
                "BTC-USDT-SWAP",
                "residual",
                reduction,
            )
        };
        // UNKNOWN or an unproven terminal state keeps the same key.
        for state in ["UNKNOWN", "PARTIALLY_FILLED", "CANCELLED"] {
            tx.execute(
                "UPDATE intents SET state=?1 WHERE intent_id='close'",
                [state],
            )
            .unwrap();
            let next =
                AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
            assert_eq!(next.close_key().unwrap(), close.idempotency_key);
            assert!(matches!(
                transition(&tx, true),
                Err(StoreError::Invalid(
                    "STRATEGY_TRANSITION_RECONCILIATION_PENDING"
                ))
            ));
        }
        // Close and reopen the database at the unresolved boundary.
        // Neither the chain nor its replay key may depend on process memory.
        tx.commit().unwrap();
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        let tx = db.transaction().unwrap();
        let replay =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(replay.close_key().unwrap(), close.idempotency_key);
        // This synthetic receipt represents the independently tested
        // fill/bill proof boundary. It is not a venue acceptance witness.
        AccountStore::insert_strategy_receipt_sql(
            &tx,
            Some(scope),
            "local-close-evidence:close",
            "LOCAL_CLOSE_TERMINAL_EVIDENCE",
            &close.request_hash,
            &"a".repeat(64),
            60_004,
        )
        .unwrap();
        let next =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(next.predecessor_intent_id.as_deref(), Some("close"));
        assert_ne!(next.close_key().unwrap(), close.idempotency_key);
        transition(&tx, true).unwrap();
        assert!(matches!(
            transition(&tx, false),
            Err(StoreError::Invalid(
                "STRATEGY_TRANSITION_RECONCILIATION_PENDING"
            ))
        ));
        // Neither the receipt alone nor a cancelled status with a
        // different request hash grants a new reducing order.
        tx.execute(
            "UPDATE operation_receipts SET request_hash='other'
             WHERE operation_id='local-close-evidence:close'",
            [],
        )
        .unwrap();
        assert!(transition(&tx, true).is_err());
        let replay =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(replay.close_key().unwrap(), close.idempotency_key);
        tx.execute(
            "UPDATE operation_receipts SET request_hash=?1
             WHERE operation_id='local-close-evidence:close'",
            [&close.request_hash],
        )
        .unwrap();
        tx.execute(
            "UPDATE intents SET state='UNKNOWN' WHERE intent_id='close'",
            [],
        )
        .unwrap();
        assert!(transition(&tx, true).is_err());
        tx.execute(
            "UPDATE intents SET state='CANCELLED' WHERE intent_id='close'",
            [],
        )
        .unwrap();
        transition(&tx, true).unwrap();
        let mut residual = close;
        residual.idempotency_key = next.close_key().unwrap();
        residual.intent_id = "residual".into();
        assert!(matches!(
            AccountStore::verify_strategy_close_origin_sql(&tx, scope, &next, &residual, 60_005),
            Err(StoreError::Invalid("STRATEGY_CLOSE_REMAINDER_NOT_REDUCED"))
        ));
        tx.execute(
            "UPDATE position_lots SET remaining_qty='1' WHERE lot_id='owned'",
            [],
        )
        .unwrap();
        residual.plan.quantity = Decimal::ONE;
        AccountStore::verify_strategy_close_origin_sql(&tx, scope, &next, &residual, 60_005)
            .unwrap();
        AccountStore::bind_strategy_send_sql(&tx, scope, &stored, a.policy_revision, 60_004)
            .unwrap();
        AccountStore::verify_strategy_send_sql(&tx, scope, "close", 60_005).unwrap();
        assert!(matches!(
            AccountStore::verify_strategy_send_sql(&tx, scope, "close", 120_001),
            Err(StoreError::Invalid("STRATEGY_SIGNAL_EXPIRED_OR_NONCAUSAL"))
        ));
        assert!(
            AccountStore::operation_sql(
                &tx,
                Some(("installation", "strategy-B")),
                "strategy-close-origin:close",
            )
            .unwrap()
            .is_none()
        );
        tx.commit().unwrap();
        drop(db);
        let mut db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        let tx = db.transaction().unwrap();
        let recovered =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(recovered.close_key().unwrap(), residual.idempotency_key);
        AccountStore::verify_strategy_close_origin_sql(&tx, scope, &recovered, &residual, 60_005)
            .unwrap();

        // Persist the second reducing intent, not just its admissibility.
        // A second partial terminal fill must advance from this intent,
        // never from the first close or a caller-supplied predecessor.
        residual.client_order_id = "residual-client".into();
        residual.request_hash = "residual-hash".into();
        residual.plan_hash = "residual-plan".into();
        child.decision_id = "residual-decision".into();
        child.input_digest = "residual-input".into();
        AccountStore::prepare_sql_transaction(&tx, Some(scope), &child, &residual).unwrap();
        let stored = AccountStore::find_intent_sql(&tx, Some(scope), "intent_id", "residual")
            .unwrap()
            .unwrap();
        AccountStore::bind_strategy_close_origin_sql(&tx, scope, &recovered, &stored, 60_005)
            .unwrap();
        tx.execute(
            "UPDATE intents SET state='CANCELLED' WHERE intent_id='residual'",
            [],
        )
        .unwrap();
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0.5' WHERE lot_id='owned'",
            [],
        )
        .unwrap();
        let replay =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(replay.close_key().unwrap(), residual.idempotency_key);
        // Same SQL proof boundary as above; signed venue capture is covered
        // separately. An unproved terminal remainder cannot advance.
        AccountStore::insert_strategy_receipt_sql(
            &tx,
            Some(scope),
            "local-close-evidence:residual",
            "LOCAL_CLOSE_TERMINAL_EVIDENCE",
            &residual.request_hash,
            &"b".repeat(64),
            60_006,
        )
        .unwrap();
        tx.commit().unwrap();
        drop(db);

        let mut db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        let tx = db.transaction().unwrap();
        let third =
            AccountStore::next_strategy_close_origin_sql(&tx, scope, origin.clone()).unwrap();
        assert_eq!(third.predecessor_intent_id.as_deref(), Some("residual"));
        assert_ne!(third.close_key().unwrap(), residual.idempotency_key);
        assert_ne!(third.close_key().unwrap(), origin.close_key().unwrap());
        residual.idempotency_key = third.close_key().unwrap();
        residual.intent_id = "third-close".into();
        residual.plan.quantity = Decimal::new(5, 1);
        AccountStore::verify_strategy_close_origin_sql(&tx, scope, &third, &residual, 60_007)
            .unwrap();
        // An older predecessor must not authorize the same residual exposure.
        let mut stale = third.clone();
        stale.predecessor_intent_id = Some("close".into());
        residual.idempotency_key = stale.close_key().unwrap();
        assert!(matches!(
            AccountStore::verify_strategy_close_origin_sql(&tx, scope, &stale, &residual, 60_007),
            Err(StoreError::Invalid("STRATEGY_CLOSE_SUCCESSOR_CHANGED"))
        ));
        // Reversal uses the same original claim, but its next opening has
        // the opposite side. A proven reducing predecessor grants only
        // another reduction, not permission to increase risk.
        automatic_open.instrument_id = origin.claim.instrument.clone();
        automatic_open.plan.side = "sell".into();
        automatic_open.plan.position_side = "short".into();
        automatic_open.plan.stop_price = Some(Decimal::from(101));
        let reversal = |tx: &rusqlite::Transaction<'_>| {
            AccountStore::verify_strategy_open_origin_sql(
                tx,
                scope,
                &open_origin,
                &opening_decision,
                &automatic_open,
                60_008,
            )
        };
        assert!(matches!(
            reversal(&tx),
            Err(StoreError::Invalid(
                "STRATEGY_OPEN_PREVIOUS_EXPOSURE_PENDING"
            ))
        ));
        // SQL-state fixture only: represent venue-flat exposure with the
        // original central reservation and local close marker still held.
        // The shipping terminal-release witness independently tests the
        // signed source proofs required to retire these receipts.
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0' WHERE lot_id='owned'",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO risk_receipts VALUES('central:original','original','strategy-A',
               'installation','same-instance','open-plan',1,'receipt','1','fx','OPEN')",
            [],
        )
        .unwrap();
        assert!(matches!(
            reversal(&tx),
            Err(StoreError::Invalid(
                "STRATEGY_OPEN_PREVIOUS_EXPOSURE_PENDING"
            ))
        ));
        tx.commit().unwrap();
        drop(db);

        let mut db = Connection::open(&path).unwrap();
        db.pragma_update(None, "foreign_keys", "ON").unwrap();
        let tx = db.transaction().unwrap();
        assert!(reversal(&tx).is_err());
        tx.execute(
            "UPDATE risk_receipts SET state='RELEASED' WHERE intent_id='close'",
            [],
        )
        .unwrap();
        assert!(matches!(
            reversal(&tx),
            Err(StoreError::Invalid(
                "STRATEGY_OPEN_PREVIOUS_EXPOSURE_PENDING"
            ))
        ));
        // Central release is a separate necessary condition even after
        // all lots reach zero and the local marker has been retired.
        tx.execute(
            "UPDATE risk_receipts SET state='RELEASED' WHERE intent_id='original'",
            [],
        )
        .unwrap();
        reversal(&tx).unwrap();
        AccountStore::require_strategy_transition_clear_sql(
            &tx,
            scope,
            &a.instance_id,
            &origin.claim.instrument,
            &automatic_open.intent_id,
            false,
        )
        .unwrap();
        // This is admissibility at the strategy-origin fence only.
        // The independent venue quote and central reservation are NOT
        // proven by these synthetic SQL rows; no Short send is authorized.
        assert!(
            AccountStore::find_intent_sql(
                &tx,
                Some(scope),
                "intent_id",
                &automatic_open.intent_id,
            )
            .unwrap()
            .is_none()
        );
        tx.commit().unwrap();
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn native_strategy_contract_existing_intent_blocks_reclaim_and_no_trade_only_in_its_account() {
        let mut db = database();
        let tx = db.transaction().unwrap();
        let a = create(&tx, "strategy-A");
        create(&tx, "strategy-B");
        let scope = Some(("installation", "strategy-A"));
        let other = Some(("installation", "strategy-B"));
        let first = AccountStore::claim_strategy_decision_sql(
            &tx,
            scope,
            "same-instance",
            "same-bar",
            "inputs",
            1,
            Some(&a.definition_version),
            7,
        )
        .unwrap()
        .unwrap();
        tx.execute("INSERT INTO intents(installation_id,account_key,intent_id,idempotency_key,request_hash,decision_id,state,revision,client_order_id,deadline,plan_hash,policy_revision,risk_increase,instrument_id,created_at,updated_at) VALUES('installation','strategy-A','same-intent','same-bar','hash',?1,'PREPARED',1,'client',100,'plan',1,1,'BTC-USDT-SWAP',7,7)",[first]).unwrap();
        assert!(
            AccountStore::claim_strategy_decision_sql(
                &tx,
                scope,
                "same-instance",
                "same-bar",
                "inputs",
                2,
                Some(&a.definition_version),
                8
            )
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            AccountStore::finish_strategy_no_trade_sql(
                &tx,
                scope,
                "same-instance",
                "same-bar",
                Some(&a.definition_version),
                8
            ),
            Err(StoreError::Invalid("STRATEGY_ALREADY_HAS_INTENT"))
        ));
        assert!(
            AccountStore::claim_strategy_decision_sql(
                &tx,
                other,
                "same-instance",
                "same-bar",
                "inputs",
                1,
                Some(&a.definition_version),
                8
            )
            .unwrap()
            .is_some()
        );
        AccountStore::finish_strategy_no_trade_sql(
            &tx,
            other,
            "same-instance",
            "same-bar",
            Some(&a.definition_version),
            9,
        )
        .unwrap();
        tx.commit().unwrap();
    }
}
