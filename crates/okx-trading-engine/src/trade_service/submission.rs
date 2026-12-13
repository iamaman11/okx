//! The single durable claim before a possible venue send.
use super::{Instant, IntentState, StoredIntent, err, now};

struct OutcomeOwner<'a> {
    owner: &'a okx_trade_execution::account_worker::UnifiedFinanceHandle,
    account: String,
}
impl OutcomeOwner<'_> {
    async fn record(&self, outcome: okx_trade_execution::IntentOutcome) -> Result<(), String> {
        self.owner
            .record_intent_outcome(self.account.clone(), outcome)
            .await
            .map_err(err)
    }
}
/// The caller still owns the non-cloneable capability and has performed
/// only observations/validation. Consuming it here makes a later POST
/// impossible. Financial release remains the original reconciliation duty.
pub(super) async fn reject_contract_preflight<P>(
    owner: &okx_trade_execution::account_worker::UnifiedFinanceHandle,
    installation: &str,
    account: &str,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
) -> Result<(), String> {
    if owner.installation_id() != installation
        || !claim.matches(installation, account, &intent.intent_id, &intent.plan_hash)
    {
        return Err("POST_CLAIM_IDENTITY_MISMATCH".into());
    }
    drop(claim);
    OutcomeOwner {
        owner,
        account: account.into(),
    }
    .record(okx_trade_execution::IntentOutcome {
        intent_id: intent.intent_id.clone(),
        state: IntentState::Rejected,
        exchange_order_id: None,
        evidence: "owner-confirmed-unsent:POST_PREFLIGHT_FAILED".into(),
        observed_at: now(),
    })
    .await
}

/// Native already owns the durable account claim. Consuming that first-COMMIT
/// value avoids a second begin_post CAS; a read-only POSTING cannot call this.
pub(crate) async fn post_committed_native<P, T, F, Fut>(
    owner: &okx_trade_execution::account_worker::UnifiedFinanceHandle,
    installation: &str,
    account: &str,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
    until: Instant,
    send: F,
) -> Result<Option<T>, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    if owner.installation_id() != installation
        || !claim.matches(installation, account, &intent.intent_id, &intent.plan_hash)
    {
        return Err("POST_CLAIM_IDENTITY_MISMATCH".into());
    }
    send_committed(
        OutcomeOwner {
            owner,
            account: account.into(),
        },
        intent,
        claim,
        until,
        send,
    )
    .await
}
async fn send_committed<P, T, F, Fut>(
    owner: OutcomeOwner<'_>,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
    until: Instant,
    send: F,
) -> Result<Option<T>, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    if Instant::now() >= until {
        let id = intent.intent_id.clone();
        owner
            .record(okx_trade_execution::IntentOutcome {
                intent_id: id,
                state: IntentState::Rejected,
                exchange_order_id: None,
                evidence: "monotonic-deadline-expired-owner-confirmed-unsent".into(),
                observed_at: now(),
            })
            .await
            .map_err(err)?;
        return Err("COMMAND_EXPIRED".into());
    }
    match claim.send(send).await {
        Ok(v) => Ok(Some(v)),
        Err(reason)
            if reason == "COMMAND_EXPIRED_BEFORE_SEND"
                || reason == "POLICY_CHANGED_BEFORE_SEND" =>
        {
            let id = intent.intent_id.clone();
            let proof = reason.clone();
            owner
                .record(okx_trade_execution::IntentOutcome {
                    intent_id: id,
                    state: IntentState::Rejected,
                    exchange_order_id: None,
                    evidence: format!("owner-confirmed-unsent:{proof}"),
                    observed_at: now(),
                })
                .await
                .map_err(err)?;
            Err(reason)
        }
        Err(_) => {
            let id = intent.intent_id.clone();
            owner
                .record(okx_trade_execution::IntentOutcome {
                    intent_id: id,
                    state: IntentState::Unknown,
                    exchange_order_id: None,
                    evidence: "exchange-post-outcome-unknown".into(),
                    observed_at: now(),
                })
                .await
                .map_err(err)?;
            Ok(None)
        }
    }
}

#[cfg(test)]
#[path = "submission_native_contract_tests.rs"]
mod native_contract_tests;
