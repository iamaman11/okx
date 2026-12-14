//! Typed admission operations on the single installation SQL writer.
//! Every mutation retains the real activation gate and original ledger rules.
use super::*;
use crate::{
    AccountStore, CashSpotIntentPlan, Decision, EntryAdmissionEvidence, EntryQuoteEvidence,
    NewIntent, StoreError, StoreResult, StoredIntent, StrategyDefinitionVersion,
};
use std::time::Instant;

pub struct AdmissionContext {
    pub activation_revision: Option<i64>,
    pub request_id: Option<String>,
    pub close_origin: Option<StrategyCloseOrigin>,
    pub open_origin: Option<StrategyOpenOrigin>,
}

impl UnifiedFinanceHandle {
    pub async fn prepare_admission(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent,
    ) -> StoreResult<StoredIntent> {
        self.prepare_admission_with_activation(deadline, account, decision, intent, None)
            .await
    }
    pub async fn prepare_admission_with_activation(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent,
        activation_revision: Option<i64>,
    ) -> StoreResult<StoredIntent> {
        self.prepare_admission_with_invocation(
            deadline,
            account,
            decision,
            intent,
            activation_revision,
            None,
        )
        .await
    }
    /// An observational Edge request identity is committed atomically with
    /// PREPARE. It never supplies an admission or an idempotency permission.
    pub async fn prepare_admission_with_invocation(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent,
        activation_revision: Option<i64>,
        request_id: Option<String>,
    ) -> StoreResult<StoredIntent> {
        self.prepare_admission_with_context(
            deadline,
            account,
            decision,
            intent,
            AdmissionContext {
                activation_revision,
                request_id,
                close_origin: None,
                open_origin: None,
            },
        )
        .await
    }

    pub async fn prepare_admission_with_context(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent,
        context: AdmissionContext,
    ) -> StoreResult<StoredIntent> {
        let installation = self.installation.clone();
        self.submit_write_before(deadline, "write.Prepare", move |db, phases| {
            let tx = phases.begin(db)?;
            phases.authorize(|| super::finance_authority::require_preparation_authority(&tx, &installation))?;
            let scope = (installation.as_str(), account.as_str());
            let AdmissionContext {
                activation_revision,
                request_id,
                close_origin,
                open_origin,
            } = context;
            if open_origin.is_some() && close_origin.is_some() {
                return Err(StoreError::Invalid("STRATEGY_ADMISSION_ORIGIN_CONFLICT"));
            }
            if let Some(origin) = open_origin.as_ref() {
                if activation_revision != Some(origin.claim.activation_revision) {
                    return Err(StoreError::Invalid("STRATEGY_OPEN_ACTIVATION_MISMATCH"));
                }
                AccountStore::verify_strategy_open_origin_sql(
                    &tx,
                    scope,
                    origin,
                    &decision,
                    &intent,
                    super::opening_ingress::owner_now_ms()?,
                )?;
            }
            if let Some(origin) = close_origin.as_ref() {
                if activation_revision != Some(origin.claim.activation_revision) {
                    return Err(StoreError::Invalid("STRATEGY_CLOSE_ACTIVATION_MISMATCH"));
                }
                AccountStore::verify_strategy_close_origin_sql(
                    &tx,
                    scope,
                    origin,
                    &intent,
                    super::opening_ingress::owner_now_ms()?,
                )?;
            }
            if let Some(revision) = activation_revision {
                AccountStore::verify_strategy_activation_sql(
                    &tx,
                    scope,
                    &intent.plan.strategy_instance,
                    revision,
                )?;
                AccountStore::require_strategy_transition_clear_sql(
                    &tx,
                    scope,
                    &intent.plan.strategy_instance,
                    &intent.instrument_id,
                    &intent.intent_id,
                    close_origin.is_some(),
                )?;
            }
            if intent.plan.strategy_instance == "manual" {
                AccountStore::ensure_manual_instance_sql(
                    &tx,
                    Some((&installation, &account)),
                    super::opening_ingress::owner_now_ms()?,
                )?;
            }
            let decision_at = decision.decision_at;
            let receipt = apply_original_unified_finance_transaction(
                &tx,
                &installation,
                UnifiedFinanceWrite::Prepare {
                    account: account.clone(),
                    decision,
                    intent,
                },
            )?;
            let UnifiedFinanceWriteReceipt::Prepared {
                intent_id,
                inserted,
            } = receipt
            else {
                return Err(StoreError::Invalid("UNIFIED_PREPARE_RECEIPT_UNEXPECTED"));
            };
            let stored = AccountStore::find_intent_sql(
                &tx,
                Some((&installation, &account)),
                "intent_id",
                &intent_id,
            )?
            .ok_or(StoreError::Invalid("UNIFIED_PREPARED_INTENT_MISSING"))?;
            if let (true, Some(revision)) = (inserted, activation_revision) {
                AccountStore::bind_strategy_send_sql(&tx, scope, &stored, revision, decision_at)?;
            }
            if let Some(origin) = open_origin.as_ref() {
                AccountStore::bind_strategy_open_origin_sql(
                    &tx,
                    scope,
                    origin,
                    &stored,
                    decision_at,
                )?;
            }
            if let Some(origin) = close_origin.as_ref() {
                AccountStore::bind_strategy_close_origin_sql(
                    &tx,
                    scope,
                    origin,
                    &stored,
                    decision_at,
                )?;
            }
            if let Some(request_id) = request_id {
                if !valid_edge_request_reference(&request_id) {
                    return Err(StoreError::Invalid("INVALID_EDGE_REQUEST_ORIGIN"));
                }
                let key = format!("edge-request:{request_id}");
                tx.execute(
                    "INSERT INTO operation_receipts(
                     installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
                     VALUES(?1,?2,?3,'EDGE_TRADE_PREPARE_ORIGIN',?4,?5,?6)
                     ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",
                    rusqlite::params![installation, account, key, stored.request_hash,
                        stored.intent_id, super::opening_ingress::owner_now_ms()?],
                )?;
                let bound = AccountStore::operation_sql(&tx, Some(scope), &key)?
                    .ok_or(StoreError::Invalid("EDGE_REQUEST_ORIGIN_MISSING"))?;
                if bound.kind != "EDGE_TRADE_PREPARE_ORIGIN"
                    || bound.request_hash != stored.request_hash
                    || bound.result_ref != stored.intent_id
                {
                    return Err(StoreError::Invalid("EDGE_REQUEST_ORIGIN_CONFLICT"));
                }
            }
            phases.commit(tx)?;
            Ok(stored)
        })
        .await
    }
    /// Cash preparation uses the same installation FIFO and immutable
    /// decision/plan write. A completed retry returns the original intent.
    /// No authenticated reserve or POST capability is produced here.
    pub async fn prepare_cash_spot_admission(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent<CashSpotIntentPlan>,
    ) -> StoreResult<StoredIntent<CashSpotIntentPlan>> {
        let installation = self.installation.clone();
        self.submit_write_before(deadline, "write.PrepareCashSpot", move |db, phases| {
            let tx = phases.begin(db)?;
            let scope = (installation.as_str(), account.as_str());
            phases.authorize(|| {
                super::finance_authority::require_preparation_authority(&tx, &installation)
            })?;
            AccountStore::verify_source_account_sql(&tx, scope.0, scope.1)?;
            if intent.plan.strategy_instance != "manual"
                || decision.instance_id.is_some()
                || !account.starts_with("okx:real:")
            {
                return Err(StoreError::Invalid("SPOT_MANUAL_REAL_PREPARE_REQUIRED"));
            }
            if let Some(saved) =
                AccountStore::read_cash_spot_intent_sql(&tx, scope, &intent.idempotency_key)?
            {
                if saved.request_hash != intent.request_hash {
                    return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"));
                }
                return Ok(saved);
            }
            let now = super::opening_ingress::owner_now_ms()?;
            if intent.deadline <= now || decision.decision_at > now {
                return Err(StoreError::Invalid("COMMAND_EXPIRED"));
            }
            intent.plan.verify_prepare_at(now)?;
            let policy = AccountStore::account_policy_sql(&tx, Some(scope))?;
            if policy.revision != intent.policy_revision || policy.paused {
                return Err(StoreError::Invalid("SPOT_PREPARE_POLICY_CHANGED"));
            }
            AccountStore::ensure_manual_instance_sql(&tx, Some(scope), now)?;
            let key = intent.idempotency_key.clone();
            let receipt = apply_original_unified_finance_transaction(
                &tx,
                &installation,
                UnifiedFinanceWrite::PrepareCashSpot {
                    account: account.clone(),
                    decision,
                    intent: Box::new(intent),
                },
            )?;
            let UnifiedFinanceWriteReceipt::Prepared { intent_id, .. } = receipt else {
                return Err(StoreError::Invalid("UNIFIED_PREPARE_RECEIPT_UNEXPECTED"));
            };
            let saved = AccountStore::read_cash_spot_intent_sql(&tx, scope, &key)?
                .ok_or(StoreError::Invalid("SPOT_PREPARED_INTENT_MISSING"))?;
            if saved.intent_id != intent_id {
                return Err(StoreError::Invalid("SPOT_PREPARED_INTENT_ID_MISMATCH"));
            }
            phases.commit(tx)?;
            Ok(saved)
        })
        .await
    }

    /// The same preparation owner; sale preparation never acquires a
    /// reservation or authorizes a real order.
    pub async fn prepare_cash_spot_sale_admission(
        &self,
        deadline: Instant,
        account: String,
        decision: Decision,
        intent: NewIntent<crate::CashSpotSaleIntentPlan>,
    ) -> StoreResult<StoredIntent<crate::CashSpotSaleIntentPlan>> {
        let installation = self.installation.clone();
        self.submit_write_before(deadline, "write.PrepareCashSpotSale", move |db, phases| {
            let tx = phases.begin(db)?;
            let scope = (installation.as_str(), account.as_str());
            phases.authorize(|| {
                super::finance_authority::require_preparation_authority(&tx, &installation)
            })?;
            AccountStore::verify_source_account_sql(&tx, scope.0, scope.1)?;
            if decision.instance_id.is_some() || !account.starts_with("okx:real:") {
                return Err(StoreError::Invalid("SPOT_MANUAL_REAL_PREPARE_REQUIRED"));
            }
            if let Some(saved) =
                AccountStore::read_cash_spot_sale_intent_sql(&tx, scope, &intent.idempotency_key)?
            {
                if saved.request_hash != intent.request_hash {
                    return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"));
                }
                return Ok(saved);
            }
            let now = super::opening_ingress::owner_now_ms()?;
            if intent.deadline <= now
                || decision.decision_at > now
                || intent.plan.sources.observed_at_ms <= 0
                || intent.plan.sources.observed_at_ms > now
                || now - intent.plan.sources.observed_at_ms > 2_000
            {
                return Err(StoreError::Invalid("COMMAND_EXPIRED"));
            }
            let policy = AccountStore::account_policy_sql(&tx, Some(scope))?;
            if policy.revision != intent.policy_revision {
                return Err(StoreError::Invalid("SPOT_PREPARE_POLICY_CHANGED"));
            }
            AccountStore::ensure_manual_instance_sql(&tx, Some(scope), now)?;
            let key = intent.idempotency_key.clone();
            let receipt = apply_original_unified_finance_transaction(
                &tx,
                &installation,
                UnifiedFinanceWrite::PrepareCashSpotSale {
                    account: account.clone(),
                    decision,
                    intent: Box::new(intent),
                },
            )?;
            let UnifiedFinanceWriteReceipt::Prepared { intent_id, .. } = receipt else {
                return Err(StoreError::Invalid("UNIFIED_PREPARE_RECEIPT_UNEXPECTED"));
            };
            let saved = AccountStore::read_cash_spot_sale_intent_sql(&tx, scope, &key)?
                .ok_or(StoreError::Invalid("SPOT_SALE_PREPARED_INTENT_MISSING"))?;
            if saved.intent_id != intent_id {
                return Err(StoreError::Invalid("SPOT_SALE_PREPARED_INTENT_MISMATCH"));
            }
            phases.commit(tx)?;
            Ok(saved)
        })
        .await
    }

    pub async fn ensure_manual_instance(
        &self,
        deadline: Instant,
        account: String,
    ) -> StoreResult<StrategyDefinitionVersion> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            super::finance_authority::require_preparation_authority(&tx, &installation)?;
            let result = AccountStore::ensure_manual_instance_sql(
                &tx,
                Some((&installation, &account)),
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(result)
        })
        .await
    }
    pub async fn bind_entry_evidence(
        &self,
        deadline: Instant,
        account: String,
        quote: EntryQuoteEvidence,
        admission: Option<EntryAdmissionEvidence>,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_write_before(deadline, "write.BindEntryEvidence", move |db, phases| {
            let tx = phases.begin(db)?;
            phases.authorize(|| {
                super::finance_authority::require_preparation_authority(&tx, &installation)
            })?;
            if admission
                .as_ref()
                .is_some_and(|proof| quote.intent_id != proof.intent_id)
            {
                return Err(StoreError::Invalid("ENTRY_ADMISSION_INTENT_MISMATCH"));
            }
            let scope = Some((installation.as_str(), account.as_str()));
            AccountStore::bind_entry_quote_sql(&tx, scope, &quote)?;
            if let Some(proof) = admission {
                AccountStore::bind_entry_admission_sql(&tx, scope, &proof)?;
            }
            phases.commit(tx)?;
            Ok(())
        })
        .await
    }
    pub async fn mark_reserve_attempt(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        reservation_key: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            super::finance_authority::require_preparation_authority(&tx, &installation)?;
            AccountStore::mark_reserve_attempt_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                &reservation_key,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }
    pub async fn reject_unsent(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        reason: String,
    ) -> StoreResult<bool> {
        let installation = self.installation.clone();
        self.submit_write_before(deadline, "write.RejectUnsent", move |db, phases| {
            let tx = phases.begin(db)?;
            phases.authorize(|| {
                super::finance_authority::require_preparation_authority(&tx, &installation)
            })?;
            let result = AccountStore::reject_unsent_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                &reason,
                super::opening_ingress::owner_now_ms()?,
                false,
            )?;
            phases.commit(tx)?;
            Ok(result)
        })
        .await
    }
    pub async fn reject_denied_reserve(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        reason: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline),move |db| {
            let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            super::finance_authority::require_preparation_authority(&tx,&installation)?;
            // Native denial is independently addressable in the SAME SQL;
            // a caller-supplied reason cannot deny an existing reservation.
            let reserved:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM risk_entries WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)",rusqlite::params![installation,account,intent],|r|r.get(0))?;
            if reserved {return Err(StoreError::Invalid("NATIVE_RESERVE_DENIAL_UNPROVEN"));}
            AccountStore::reject_unsent_sql(&tx,Some((&installation,&account)),&intent,&reason,super::opening_ingress::owner_now_ms()?,true)?;
            tx.commit().map_err(|_|StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY"))?;
            Ok(())
        }).await
    }
    pub async fn unsent_before_reserve(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
    ) -> StoreResult<bool> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::unsent_before_reserve_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }
    pub async fn strategy_instances(
        &self,
        deadline: Instant,
        account: String,
    ) -> StoreResult<Vec<crate::StrategyInstance>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::instances_sql(&tx, Some((&installation, &account)))?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }
    /// One scoped snapshot for PLAN. A manual definition is deterministic
    /// before its first use. PREPARE creates and checks it in the same
    /// transaction as the intent, so failed planning cannot leave it behind.
    pub async fn planning_strategy(
        &self,
        deadline: Instant,
        account: String,
        instance: String,
        execution: bool,
    ) -> StoreResult<(StrategyDefinitionVersion, Option<rust_decimal::Decimal>)> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            if execution {
                super::finance_authority::require_preparation_authority(&tx, &installation)?;
            }
            let scope = Some((installation.as_str(), account.as_str()));
            let budget = if instance == "manual" {
                None
            } else {
                Some(
                    AccountStore::instance_sql(&tx, scope, &instance)?
                        .ok_or(StoreError::Invalid("STRATEGY_INSTANCE_NOT_FOUND"))?
                        .budget,
                )
            };
            let definition = AccountStore::plan_definition_sql(
                &tx,
                scope,
                &instance,
                false,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit()?;
            Ok((definition, budget))
        })
        .await
    }

    pub async fn plan_definition(
        &self,
        deadline: Instant,
        account: String,
        instance: String,
        record_risk_state: bool,
    ) -> StoreResult<StrategyDefinitionVersion> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let behavior = if record_risk_state && instance == "manual" {
                rusqlite::TransactionBehavior::Immediate
            } else {
                rusqlite::TransactionBehavior::Deferred
            };
            let tx = db.transaction_with_behavior(behavior)?;
            if record_risk_state {
                super::finance_authority::require_preparation_authority(&tx, &installation)?;
            }
            let result = AccountStore::plan_definition_sql(
                &tx,
                Some((&installation, &account)),
                &instance,
                record_risk_state,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(result)
        })
        .await
    }
}

/// Keep enough space for the `request:` prefix in DiagnosticsRequest (128 bytes).
pub(super) fn valid_edge_request_reference(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
