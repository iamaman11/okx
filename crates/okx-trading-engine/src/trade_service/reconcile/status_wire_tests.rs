use super::*;

#[test]
fn no_send_receipt_does_not_hide_unsettled_central_release() {
    let intent = StoredIntent {
        intent_id: "intent-a".into(),
        client_order_id: "client-a".into(),
        instrument_id: "BTC-USDT-SWAP".into(),
        plan_hash: "a".repeat(64),
        idempotency_key: "key-a".into(),
        request_hash: "b".repeat(64),
        state: IntentState::Rejected,
        revision: 2,
        deadline: 20,
        policy_revision: 1,
        risk_increase: true,
        exchange_order_id: None,
        incident: None,
        plan: IntentPlan::default(),
    };
    let report = |central_release, rejection_origin| {
        StatusOutcome::NoSend(Box::new(completed_readback(NoSendStatus {
            intent: intent.clone(),
            send_state: "NOT_STARTED",
            entry_costs: None,
            rejection_origin,
            primary_reason: None,
            finance_state: Some("NOT_APPLICABLE"),
            central_release,
        })))
    };
    let pending = report(
        CentralRelease::Pending {
            reason_code: "RISK_OUTCOME_UNKNOWN_DO_NOT_REPLAY".into(),
            scope: "intent",
            next_action: "trade.status",
            failure: None,
            diagnostic_reference: None,
            diagnostic: None,
        },
        RejectionOrigin::Local,
    );
    assert!(pending.is_partial());
    assert_eq!(
        pending
            .require_strategy_dispatch_completion()
            .unwrap_err()
            .kind,
        StrategyFailureKind::LocalRejected
    );
    let wire = serde_json::to_value(pending).unwrap();
    assert_eq!(wire["status"], "completed");
    assert_eq!(wire["data"]["central_release"]["state"], "pending");
    let verified = report(
        CentralRelease::Verified {
            proof: Some("SQL_NO_SEND"),
            diagnostic_reference: None,
        },
        RejectionOrigin::Local,
    );
    assert!(!verified.is_partial());
    let central = report(
        CentralRelease::NotRequired {
            proof: "RESERVE_DENIED",
        },
        RejectionOrigin::Central,
    );
    assert_eq!(
        central
            .require_strategy_dispatch_completion()
            .unwrap_err()
            .kind,
        StrategyFailureKind::RiskRejected
    );
    assert_eq!(
        serde_json::to_value(central).unwrap()["data"]["rejection_origin"],
        "CENTRAL"
    );
}

#[test]
fn terminal_release_projection_preserves_owner_reason_and_trace() {
    use super::super::super::terminal_release::{TerminalReleaseError, TerminalReleaseStage};
    let failure = TerminalReleaseError {
        stage: TerminalReleaseStage::FillCoverage,
        reason_code: "TERMINAL_FILL_SOURCE_PENDING".into(),
        account: "account-a".into(),
        intent_id: "intent-a".into(),
        intent_revision: 3,
        reservation_key: None,
    };
    let pending = CentralRelease::from_terminal("intent-a", None, Err(failure));
    let recovery = RecoveryOutcome::from_central_release(&pending, "FALLBACK");
    assert!(!recovery.is_settled());
    assert_eq!(recovery.reason_code(), Some("TERMINAL_FILL_SOURCE_PENDING"));
    let wire = serde_json::to_value(pending).unwrap();
    assert_eq!(wire["state"], "pending");
    assert_eq!(wire["diagnostic"]["stage"], "fill_coverage");
    assert_eq!(wire["diagnostic"]["intent_revision"], 3);
    assert!(wire.get("failure").is_none());
    let release =
        CentralRelease::from_terminal("intent-a", Some("SPOT_ZERO_FILL_TERMINAL"), Ok(()));
    assert!(RecoveryOutcome::from_central_release(&release, "FALLBACK").is_settled());
    let verified = serde_json::to_value(release).unwrap();
    assert_eq!(verified["proof"], "SPOT_ZERO_FILL_TERMINAL");
    assert_eq!(
        verified["diagnostic_reference"],
        wire["diagnostic_reference"]
    );
    let missing = RecoveryOutcome::from_central_release(
        &CentralRelease::NotEvaluated,
        "FINANCIAL_BACKFILL_PENDING",
    );
    assert!(!missing.is_settled());
    assert_eq!(missing.reason_code(), Some("FINANCIAL_BACKFILL_PENDING"));
}

#[test]
fn terminal_order_and_unsettled_release_are_not_complete() {
    let missing = CentralRelease::NotEvaluated;
    let verified = CentralRelease::Verified {
        proof: None,
        diagnostic_reference: None,
    };
    assert_eq!(
        unresolved_terminal_or_compensation(&IntentState::Filled, &missing, None),
        Some("TERMINAL_RELEASE_PENDING")
    );
    assert_eq!(
        unresolved_terminal_or_compensation(&IntentState::Acknowledged, &missing, None),
        None
    );
    let compensation = ProtectionBeforeFinance::Attempted {
        phase: "close",
        elapsed_ms: 1,
        action: Box::new(SourceBoundCloseReadback {
            kind: "source_bound_close",
            intent_id: "intent".into(),
            signed_position: "2".into(),
            sql_owned_quantity: "1".into(),
            cancel_verified: false,
            outcome: uncertain("close-intent", "EXCHANGE_POST_OUTCOME_UNKNOWN"),
        }),
        retry_create: false,
    };
    assert_eq!(
        unresolved_terminal_or_compensation(&IntentState::Filled, &verified, Some(&compensation),),
        Some("PROTECTION_COMPENSATION_PENDING")
    );
    assert_eq!(
        unresolved_terminal_or_compensation(&IntentState::Filled, &verified, None),
        None
    );
}

#[test]
fn cash_sale_preserves_unsent_and_release_proofs_independently_of_completion() {
    let unsent = CashSaleProof::Unsent;
    assert!(!unsent.complete(false));
    assert!(!unsent.reserve_released());
    assert_eq!(
        cash_send_state(&IntentState::Rejected, unsent.no_send(), false, false),
        "NOT_STARTED"
    );
    let released = CashSaleProof::OrderReleased;
    assert!(released.reserve_released());
    assert!(!released.complete(false));
    assert!(released.complete(true));
    assert!(!CashSaleProof::OrderVerified.complete(true));
    assert!(CashSaleProof::NoReserve.complete(false));
    assert!(!CashSaleProof::NoReserve.reserve_released());
    assert!(CashSaleProof::UnsentReleased.complete(false));
    assert!(CashSaleProof::RejectionReleased.complete(false));
}

#[test]
fn cash_send_state_does_not_confuse_unknown_with_unsent() {
    for state in [IntentState::Posting, IntentState::Unknown] {
        assert_eq!(
            cash_send_state(&state, false, false, false),
            "OUTCOME_UNKNOWN_NO_RESUBMIT"
        );
    }
    assert_eq!(
        cash_send_state(&IntentState::Reserved, false, false, false),
        "NOT_STARTED"
    );
    assert_eq!(
        cash_send_state(&IntentState::Rejected, true, false, false),
        "NOT_STARTED"
    );
    assert_eq!(
        cash_send_state(&IntentState::Rejected, false, false, true),
        "VENUE_REJECTION_VERIFIED"
    );
    assert_eq!(
        cash_send_state(&IntentState::Filled, false, true, false),
        "VENUE_ORDER_VERIFIED"
    );
    assert_eq!(
        cash_send_state(&IntentState::Rejected, false, false, false),
        "NOT_EVALUATED"
    );
}

#[test]
fn source_bound_close_keeps_native_unknown_outcome() {
    let wire = serde_json::to_value(SourceBoundCloseReadback {
        kind: "source_bound_close",
        intent_id: "intent".into(),
        signed_position: "2".into(),
        sql_owned_quantity: "1".into(),
        cancel_verified: false,
        outcome: uncertain("close-intent", "EXCHANGE_POST_OUTCOME_UNKNOWN"),
    })
    .unwrap();
    assert_eq!(wire["kind"], "source_bound_close");
    assert_eq!(wire["intent_id"], "intent");
    assert_eq!(wire["signed_position"], "2");
    assert_eq!(wire["sql_owned_quantity"], "1");
    assert_eq!(wire["cancel_verified"], false);
    assert_eq!(wire["outcome"]["status"], "unknown");
    assert_eq!(wire["outcome"]["intent_id"], "close-intent");
    assert_eq!(wire["outcome"]["retryable"], false);
    assert_eq!(wire["outcome"]["next_action"], "trade.status");
}

#[test]
fn incremental_settlement_projection_preserves_original_owner_evidence() {
    use entry_settlement::{
        EntrySettlementError, EntrySettlementOutcome, EntrySettlementStage, SettlementFailureKind,
    };

    let pending = IncrementalEntrySettlement::from_owner(Err(EntrySettlementError {
        stage: EntrySettlementStage::RiskResponse,
        kind: SettlementFailureKind::AwaitingEvidence,
        intent_id: "intent-a".into(),
        intent_revision: 7,
        reason_code: "RISK_OUTCOME_UNKNOWN_DO_NOT_REPLAY".into(),
    }));
    assert!(pending.is_pending());
    assert!(pending.has_lost_risk_reply());
    let wire = serde_json::to_value(pending).unwrap();
    assert_eq!(
        wire,
        json!({
            "state": "pending",
            "stage": "RISK_RESPONSE",
            "kind": "AWAITING_EVIDENCE",
            "intent_id": "intent-a",
            "intent_revision": 7,
            "reason_code": "RISK_OUTCOME_UNKNOWN_DO_NOT_REPLAY"
        })
    );
    let outcome = EntrySettlementOutcome::RevisionAcknowledged;
    let verified = IncrementalEntrySettlement::from_owner(Ok(outcome));
    assert!(!verified.is_pending());
    assert!(!verified.has_lost_risk_reply());
    assert_eq!(
        serde_json::to_value(verified).unwrap(),
        json!({"state": "verified_or_no_change"})
    );
}
