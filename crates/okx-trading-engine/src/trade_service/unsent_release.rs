//! Reject/release a never-sent intent through the sole financial owner.
use super::{
    GovernanceState, RejectionOrigin, TradeOutcome, TradeService, deadline, err,
    execute::{ExecuteRiskReleaseState, completed_no_send_rejection},
    uncertain, uncertain_with_unproved_unsent_resolution,
};
use crate::{accounts::AccountResources, execution_store::ExecutionStore};
use okx_ipc_contracts::accounts::Environment;
use okx_trade_execution::StoredIntent;
use serde::Serialize;
use std::time::Instant;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum UnsentReleaseStage {
    Authority,
    Release,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct UnsentReleaseError {
    pub stage: UnsentReleaseStage,
    pub reason_code: String,
    pub intent_id: String,
    pub reservation_key: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnsentReleaseOutcome {
    NotApplicable,
    LocalAcknowledged,
    CentralAcknowledged,
}
pub(super) struct UnsentReleaseDependencies<'a> {
    pub store: &'a ExecutionStore,
    pub governance: &'a RwLock<GovernanceState>,
    pub sql_deadline: fn() -> Instant,
}
pub(super) async fn release_unsent<P>(
    environment: Environment,
    intent: &StoredIntent<P>,
    deps: UnsentReleaseDependencies<'_>,
) -> Result<UnsentReleaseOutcome, UnsentReleaseError> {
    if environment != Environment::Real {
        return Ok(UnsentReleaseOutcome::NotApplicable);
    }
    let failure = |stage, reason_code: String| UnsentReleaseError {
        stage,
        reason_code,
        intent_id: intent.intent_id.clone(),
        reservation_key: None,
    };
    let (owner, account) = deps.store.scope();
    let state = deps
        .governance
        .read()
        .await
        .snapshot()
        .cloned()
        .ok_or_else(|| {
            failure(
                UnsentReleaseStage::Authority,
                "AUTHORITY_UNAVAILABLE".into(),
            )
        })?;
    if state.state.installation_id != owner.installation_id() {
        return Err(failure(
            UnsentReleaseStage::Authority,
            "NATIVE_UNSENT_AUTHORITY_MISMATCH".into(),
        ));
    }
    // Source, current sequence, release and receipt belong to one COMMIT.
    owner
        .release_unsent_status(
            (deps.sql_deadline)(),
            account.into(),
            intent.intent_id.clone(),
            intent.plan_hash.clone(),
        )
        .await
        .map(|local| {
            if local {
                UnsentReleaseOutcome::LocalAcknowledged
            } else {
                UnsentReleaseOutcome::CentralAcknowledged
            }
        })
        .map_err(|e| failure(UnsentReleaseStage::Release, e.to_string()))
}
impl TradeService {
    /// Public Status, Execute rejection and maintenance share this operation.
    pub(in crate::trade_service) async fn release_unsent<P>(
        &self,
        r: &AccountResources,
        i: &StoredIntent<P>,
    ) -> Result<UnsentReleaseOutcome, UnsentReleaseError> {
        release_unsent(
            r.configuration.account_key.environment,
            i,
            UnsentReleaseDependencies {
                store: &r.execution.store,
                governance: &self.governance,
                sql_deadline: deadline,
            },
        )
        .await
    }

    /// Every refusal after PREPARE but before RESERVE needs an original
    /// terminal no-send proof, including unsupported entry-cost dimensions.
    /// A failed owner commit remains UNKNOWN, never permission to resubmit.
    pub(super) async fn reject_pre_reserve_no_send<P>(
        r: &AccountResources,
        prepared: &StoredIntent<P>,
        reason: &str,
    ) -> Result<TradeOutcome, String> {
        let rejected = prepared.intent_id.clone();
        let rejection = async {
            r.execution
                .store
                .reject_unsent(deadline(), rejected.clone(), reason.to_owned())
                .await?;
            if !r
                .execution
                .store
                .unsent_before_reserve(deadline(), rejected)
                .await?
            {
                return Err(okx_trade_execution::StoreError::Invalid(
                    "PRE_RESERVE_SQL_NO_SEND_PROOF_MISSING",
                ));
            }
            Ok(())
        }
        .await;
        if rejection.is_err() {
            return Ok(uncertain(
                &prepared.intent_id,
                "PRE_RESERVE_LOCAL_REJECTION_UNCONFIRMED_NO_RESUBMIT",
            ));
        }
        completed_no_send_rejection(
            Some(&prepared.intent_id),
            RejectionOrigin::Local,
            reason,
            ExecuteRiskReleaseState::NotReserved,
        )
    }

    /// Only a definite denial from the original financial owner reaches
    /// this path. Its transaction rejects if a reservation actually exists.
    pub(super) async fn reject_denied_reservation<P>(
        r: &AccountResources,
        prepared: &StoredIntent<P>,
        reason: &str,
    ) -> Result<TradeOutcome, String> {
        let (owner, account) = r.execution.store.scope();
        if owner
            .reject_denied_reserve(
                deadline(),
                account.to_owned(),
                prepared.intent_id.clone(),
                reason.to_owned(),
            )
            .await
            .is_err()
        {
            return Ok(uncertain(
                &prepared.intent_id,
                "NATIVE_RESERVE_DENIAL_COMMIT_UNCONFIRMED_NO_RESUBMIT",
            ));
        }
        tracing::warn!(owner="execution.unified_finance", stage="reserve",
            outcome="rejected", code=%reason, "reserve rejected");
        completed_no_send_rejection(
            Some(&prepared.intent_id),
            RejectionOrigin::Local,
            reason,
            ExecuteRiskReleaseState::NotReserved,
        )
    }

    /// The original SQL owner alone proves absence of BEGIN_POST and releases
    /// HELD atomically. A committed claim wins the same writer order; a lost
    /// reply remains UNKNOWN and never authorizes another POST.
    pub(super) async fn reject_held_before_send<P>(
        r: &AccountResources,
        prepared: &StoredIntent<P>,
        reason: &str,
    ) -> Result<TradeOutcome, String> {
        let (owner, account) = r.execution.store.scope();
        match owner
            .reject_and_release_unsent(
                deadline(),
                account.to_owned(),
                prepared.intent_id.clone(),
                prepared.plan_hash.clone(),
                reason.to_owned(),
            )
            .await
        {
            Ok(_) => completed_no_send_rejection(
                Some(&prepared.intent_id),
                RejectionOrigin::Local,
                reason,
                ExecuteRiskReleaseState::Released,
            ),
            Err(error) => Ok(uncertain_with_unproved_unsent_resolution(
                &prepared.intent_id,
                reason,
                &err(error),
            )),
        }
    }
}

#[cfg(test)]
#[path = "unsent_release_tests.rs"]
mod tests;
