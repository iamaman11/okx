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
/// impossible. The original owner resolves the reservation atomically.
pub(super) async fn reject_preflight<P>(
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
    owner
        .abandon_preflight(
            Instant::now() + std::time::Duration::from_secs(10),
            account.to_owned(),
            intent.intent_id.clone(),
            intent.plan_hash.clone(),
            claim,
        )
        .await
        .map_err(err)
}

/// Native already owns the durable account claim. Consuming that first-COMMIT
/// value avoids a second begin_post CAS; a read-only POSTING cannot call this.
#[allow(clippy::too_many_arguments)] // Immutable identity, claim and two distinct phases.
pub(crate) async fn post_committed_native<P, T, G, Guard, F, Fut>(
    owner: &okx_trade_execution::account_worker::UnifiedFinanceHandle,
    installation: &str,
    account: &str,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
    until: Instant,
    guard: G,
    send: F,
) -> Result<Option<T>, String>
where
    G: FnOnce() -> Guard,
    Guard: std::future::Future<Output = Result<(), String>>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    if owner.installation_id() != installation
        || !claim.matches(installation, account, &intent.intent_id, &intent.plan_hash)
    {
        return Err("POST_CLAIM_IDENTITY_MISMATCH".into());
    }
    // Only the pre-transport phase may establish definite no-send.
    // The guard is evaluated while the exclusive capability still exists.
    let refusal = if Instant::now() >= until {
        Some("COMMAND_EXPIRED".into())
    } else {
        match guard().await {
            Err(reason) => Some(reason),
            Ok(()) if Instant::now() >= until => Some("COMMAND_EXPIRED_BEFORE_SEND".into()),
            Ok(()) => None,
        }
    };
    if let Some(reason) = refusal {
        reject_preflight(owner, installation, account, intent, claim).await?;
        return Err(reason);
    }
    match claim.send(send).await {
        Ok(v) => Ok(Some(v)),
        // No transport error string proves that a request was not sent.
        Err(_) => {
            OutcomeOwner {
                owner,
                account: account.into(),
            }
            .record(okx_trade_execution::IntentOutcome {
                intent_id: intent.intent_id.clone(),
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
