//! One account-scoped durable SQL snapshot; no venue or recovery execution.
use crate::accounts::AccountResources;
mod projection;
use projection::NativeIntentReport;
use serde_json::Value;
use std::time::{Duration, Instant};

// #512 S0 fixed read-only diagnostic budget; no financial operation is canceled.
pub(super) const READ_BUDGET: Duration = Duration::from_millis(250);

// Read-only diagnostics must finish even when the writer cannot start the
// queued read. The financial owner's start deadline does not bound reply wait.
// Canceling this read grants no permission and cancels no financial command.
pub(super) async fn bounded_snapshot<T, F>(until: Instant, read: F) -> Result<T, String>
where
    F: std::future::Future<Output = okx_trade_execution::StoreResult<T>>,
{
    tokio::time::timeout_at(until.into(), read)
        .await
        .map_err(|_| "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT".to_owned())?
        .map_err(|error| super::storage_failure_code(&error))
}

pub(crate) async fn read(
    account: &AccountResources,
    installation: &str,
    reference: &str,
) -> Result<Value, String> {
    let key = account.configuration.account_key.wire();
    let mut result = NativeIntentReport::new(key.clone(), installation, reference);
    let (owner, scope) = account.execution.store.scope();
    if owner.installation_id() != installation || scope != key {
        result.failed_at(
            "NOT_EVALUATED",
            "SCOPE_CHECK",
            "ACCOUNT_IDENTITY_MISMATCH",
            "MATCHING_ACCOUNT_AND_INSTALLATION",
            "verify_account_and_installation_identity",
        );
        return result.into_wire();
    }
    let until = Instant::now() + READ_BUDGET;
    let id = if let Some(request_id) = reference.strip_prefix("request:") {
        if request_id.is_empty()
            || request_id.len() > 120
            || !request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            result.failed_at(
                "NOT_EVALUATED",
                "REFERENCE_VALIDATION",
                "INVALID_EDGE_REQUEST_ORIGIN",
                "VALID_EDGE_REQUEST_REFERENCE",
                "supply_original_request_reference",
            );
            return result.into_wire();
        }
        result.origin_request_id = Some(request_id);
        let resolved = bounded_snapshot(
            until,
            owner.resolve_request_intent(until, scope.into(), request_id.into()),
        )
        .await;
        match resolved {
            Ok(Some(id)) => {
                result.resolved_intent_reference = Some(format!("intent:{id}"));
                id
            }
            Ok(None) => {
                result.failed_at(
                    "NOT_OBSERVED",
                    "REQUEST_ORIGIN_LOOKUP",
                    "REQUEST_ORIGIN_NOT_RECORDED",
                    "DURABLE_REQUEST_TO_INTENT_RECEIPT",
                    "inspect_original_idempotency_receipt_do_not_resend",
                );
                return result.into_wire();
            }
            Err(error) => {
                result.unavailable(error, "ACCOUNT_SCOPED_REQUEST_ORIGIN_SNAPSHOT");
                return result.into_wire();
            }
        }
    } else if let Some(id) = reference.strip_prefix("intent:").filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }) {
        id.to_owned()
    } else {
        result.failed_at(
            "NOT_EVALUATED",
            "REFERENCE_VALIDATION",
            "INVALID_INTENT_REFERENCE",
            "VALID_INTENT_REFERENCE",
            "supply_original_intent_reference",
        );
        return result.into_wire();
    };
    match bounded_snapshot(
        until,
        owner.inspect_intent_operation(until, scope.into(), id),
    )
    .await
    {
        Ok(snapshot) => result.apply_snapshot(snapshot),
        Err(error) => result.unavailable(error, "COHERENT_ACCOUNT_SQL_SNAPSHOT"),
    }
    result.into_wire()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn risk_book_contract_native_diagnostic_busy_read_has_bounded_unknown_result() {
        let result = bounded_snapshot::<(), _>(Instant::now(), std::future::pending()).await;
        assert!(matches!(result, Err(reason) if reason == "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT"));
    }

    #[tokio::test(start_paused = true)]
    async fn logical_diagnostic_deadline_waits_until_boundary_without_real_sleep() {
        let until = Instant::now() + READ_BUDGET;
        let read = tokio::spawn(bounded_snapshot::<(), _>(until, std::future::pending()));
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(!read.is_finished());
        tokio::time::advance(Duration::from_millis(150)).await;
        assert_eq!(
            read.await.unwrap(),
            Err("UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT".into())
        );
        assert_eq!(
            bounded_snapshot(until, std::future::ready(Ok(()))).await,
            Ok(())
        );
    }
}
