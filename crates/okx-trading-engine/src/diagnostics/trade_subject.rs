//! Durable *subject* diagnostics for cancel/close/replace. These operations
//! have distinct SQL identities; none is an alias for an Edge request-id.
//! A returned local receipt is not a venue readback or send authorization.
use crate::accounts::AccountResources;
use okx_trade_execution::{TradeDiagnosticSubject, TradeSubjectDiagnosticSnapshot};
#[cfg(test)]
use serde_json::Value;
use std::time::Instant;

fn parse(reference: &str) -> Option<(TradeDiagnosticSubject, &str, &'static str)> {
    for (prefix, subject, family) in [
        ("cancel:", TradeDiagnosticSubject::Cancel, "cancel"),
        ("close:", TradeDiagnosticSubject::Close, "close"),
        ("replace:", TradeDiagnosticSubject::Replace, "replace"),
    ] {
        if let Some(key) = reference.strip_prefix(prefix) {
            return Some((subject, key, family));
        }
    }
    None
}

// Preserve distinct SQL facts and explicit unknowns without a mutable JSON
// object. In particular a missing field is not the same as a null candidate.
#[derive(serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ObservationState {
    NotObserved,
    NotEvaluated,
    Observed,
}

#[derive(serde::Serialize)]
struct Observation {
    observed_at_ms: i64,
}

#[derive(serde::Serialize)]
struct CancelOperation {
    operation_id: String,
    kind: &'static str,
    committed_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_intent_id: Option<String>,
}

#[derive(serde::Serialize)]
struct TargetIntent {
    intent_id: String,
    state: okx_trade_execution::IntentState,
    client_order_id: String,
}

#[derive(serde::Serialize)]
struct CloseIntent {
    intent_id: String,
    idempotency_key: String,
    operation: &'static str,
    state: okx_trade_execution::IntentState,
    client_order_id: String,
    incident: Option<String>,
}

#[derive(serde::Serialize)]
struct ReplacementIntent {
    intent_id: String,
    idempotency_key: String,
    state: okx_trade_execution::IntentState,
    client_order_id: String,
}

#[derive(serde::Serialize)]
struct CancelCandidate {
    operation_id: String,
    kind: String,
    state: &'static str,
    causal_link: &'static str,
    committed_at_ms: i64,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum SubjectEvidence {
    None {},
    CancelStarted {
        operation: CancelOperation,
    },
    CancelRecorded {
        operation: CancelOperation,
        target_intent: TargetIntent,
    },
    Close {
        intent: CloseIntent,
    },
    Replace {
        candidate_new_intent: ReplacementIntent,
        cancel_candidate: Option<CancelCandidate>,
        causal_link: &'static str,
    },
}

#[derive(serde::Serialize)]
struct SubjectProjection {
    state: ObservationState,
    observed_stage: &'static str,
    first_unproven_fact: &'static str,
    reason_code: String,
    next_action: &'static str,
    history: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation: Option<Observation>,
    #[serde(flatten)]
    evidence: SubjectEvidence,
}

impl SubjectProjection {
    fn new(
        state: ObservationState,
        observed_stage: &'static str,
        first_unproven_fact: &'static str,
        reason_code: impl Into<String>,
        next_action: &'static str,
    ) -> Self {
        Self {
            state,
            observed_stage,
            first_unproven_fact,
            reason_code: reason_code.into(),
            next_action,
            history: "UNKNOWN",
            observation: None,
            evidence: SubjectEvidence::None {},
        }
    }

    fn with_evidence(mut self, evidence: SubjectEvidence) -> Self {
        self.evidence = evidence;
        self
    }
}

fn project(
    snapshot: TradeSubjectDiagnosticSnapshot,
    subject: TradeDiagnosticSubject,
) -> SubjectProjection {
    use ObservationState::{NotEvaluated, NotObserved, Observed};
    let TradeSubjectDiagnosticSnapshot {
        observed_at_ms,
        operation,
        intent,
        unverified_cancel_candidate,
    } = snapshot;
    let mut projection = match subject {
        TradeDiagnosticSubject::Cancel => match operation {
            None => SubjectProjection::new(
                NotObserved,
                "CANCEL_RECEIPT_LOOKUP",
                "DURABLE_CANCEL_OPERATION_RECEIPT",
                "CANCEL_RECEIPT_NOT_RECORDED",
                "verify_original_cancel_identity_do_not_resend",
            ),
            Some(receipt) if receipt.result_ref == "POSTING" => SubjectProjection::new(
                Observed,
                "CANCEL_STARTED_SQL_ONLY",
                "CANCEL_VENUE_ACK_AND_FINAL_STATE",
                "CANCEL_POSTING_OUTCOME_UNKNOWN",
                "inspect_original_order_status_do_not_resend",
            )
            .with_evidence(SubjectEvidence::CancelStarted {
                operation: CancelOperation {
                    operation_id: receipt.operation_id,
                    kind: "cancel",
                    committed_at_ms: receipt.committed_at,
                    target_intent_id: None,
                },
            }),
            Some(receipt) => match intent {
                None => SubjectProjection::new(
                    NotEvaluated,
                    "CANCEL_RECEIPT_INTENT_LOOKUP",
                    "ACCOUNT_SCOPED_CANCEL_TARGET",
                    "CANCEL_RECEIPT_INTENT_MISSING",
                    "retry_read_only_diagnostic",
                ),
                // A local receipt is not a venue ACK, even when completed.
                Some(linked) => SubjectProjection::new(
                    Observed,
                    "CANCEL_LOCAL_RECEIPT_RECORDED",
                    "CANCEL_VENUE_OR_DURABLE_UNSENT_PROOF",
                    "LOCAL_CANCEL_RECEIPT_NOT_VENUE_PROOF",
                    "trade.status",
                )
                .with_evidence(SubjectEvidence::CancelRecorded {
                    operation: CancelOperation {
                        operation_id: receipt.operation_id,
                        kind: "cancel",
                        committed_at_ms: receipt.committed_at,
                        target_intent_id: Some(linked.intent_id.clone()),
                    },
                    target_intent: TargetIntent {
                        intent_id: linked.intent_id,
                        state: linked.state,
                        client_order_id: linked.client_order_id,
                    },
                }),
            },
        },
        TradeDiagnosticSubject::Close => match intent {
            None => SubjectProjection::new(
                NotObserved,
                "CLOSE_INTENT_LOOKUP",
                "DURABLE_CLOSE_INTENT",
                "CLOSE_INTENT_NOT_RECORDED",
                "verify_original_close_identity_do_not_resend",
            ),
            Some(intent) => SubjectProjection::new(
                Observed,
                intent.state.as_str(),
                "ORIGINAL_CLOSE_TARGET_AND_CURRENT_VENUE_STATE",
                "DURABLE_CLOSE_INTENT_ONLY",
                "trade.status",
            )
            .with_evidence(SubjectEvidence::Close {
                intent: CloseIntent {
                    intent_id: intent.intent_id,
                    idempotency_key: intent.idempotency_key,
                    operation: "close",
                    state: intent.state,
                    client_order_id: intent.client_order_id,
                    incident: intent.incident,
                },
            }),
        },
        TradeDiagnosticSubject::Replace => match intent {
            None => SubjectProjection::new(
                NotObserved,
                "REPLACEMENT_INTENT_LOOKUP",
                "DURABLE_REPLACEMENT_INTENT_AND_CANCELLATION",
                "REPLACE_INTENT_NOT_RECORDED",
                "inspect_original_order_status_do_not_resend",
            ),
            Some(intent) => {
                // A normalized open intent and a key-derived cancellation
                // candidate do not establish the original replace relation.
                let cancel_candidate = unverified_cancel_candidate.map(|receipt| CancelCandidate {
                    operation_id: receipt.operation_id,
                    kind: receipt.kind,
                    state: if receipt.result_ref == "POSTING" {
                        "STARTED_SQL_ONLY"
                    } else {
                        "LOCAL_RECEIPT_ONLY"
                    },
                    causal_link: "UNVERIFIED",
                    committed_at_ms: receipt.committed_at,
                });
                SubjectProjection::new(
                    NotEvaluated,
                    "IDEMPOTENCY_KEY_INTENT_OBSERVED",
                    "REPLACE_COMMAND_AND_ORIGINAL_REFERENCE_BINDING",
                    "REPLACE_ORIGIN_UNVERIFIED",
                    "inspect_original_and_replacement_status_do_not_resend",
                )
                .with_evidence(SubjectEvidence::Replace {
                    candidate_new_intent: ReplacementIntent {
                        intent_id: intent.intent_id,
                        idempotency_key: intent.idempotency_key,
                        state: intent.state,
                        client_order_id: intent.client_order_id,
                    },
                    cancel_candidate,
                    causal_link: "UNVERIFIED",
                })
            }
        },
    };
    projection.observation = Some(Observation { observed_at_ms });
    projection
}

#[derive(serde::Serialize)]
pub(super) struct SubjectDiagnostic {
    schema: &'static str,
    owner: &'static str,
    account: String,
    installation_id: String,
    reference: String,
    reference_kind: &'static str,
    quality: &'static str,
    read_only: bool,
    network_calls: u32,
    send_permission: &'static str,
    causal_history: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<&'static str>,
    #[serde(flatten)]
    projection: SubjectProjection,
}

impl SubjectDiagnostic {
    fn new(account: String, installation_id: &str, reference: &str) -> Self {
        Self {
            schema: "okx.operation-diagnostics/v1",
            owner: "execution.unified_finance",
            account,
            installation_id: installation_id.to_owned(),
            reference: reference.to_owned(),
            reference_kind: "idempotency_key",
            quality: "partial",
            read_only: true,
            network_calls: 0,
            send_permission: "NOT_GRANTED",
            causal_history: "NOT_RECONSTRUCTED",
            family: None,
            projection: SubjectProjection::new(
                ObservationState::NotEvaluated,
                "REFERENCE_VALIDATION",
                "VALID_TRADE_SUBJECT_REFERENCE",
                "INVALID_TRADE_SUBJECT_REFERENCE",
                "supply_original_idempotency_key_do_not_resend",
            ),
        }
    }

    #[cfg(test)]
    fn into_wire(self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|_| "SERIALIZATION_FAILED".into())
    }
}

pub(super) async fn read(
    account: &AccountResources,
    installation: &str,
    reference: &str,
) -> SubjectDiagnostic {
    let mut result = SubjectDiagnostic::new(
        account.configuration.account_key.wire(),
        installation,
        reference,
    );
    let Some((subject, key, family)) = parse(reference) else {
        return result;
    };
    result.family = Some(family);
    if !(8..=128).contains(&key.len())
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return result;
    }
    let (owner, scope) = account.execution.store.scope();
    if owner.installation_id() != installation || scope != result.account {
        result.projection = SubjectProjection::new(
            ObservationState::NotEvaluated,
            "SCOPE_CHECK",
            "MATCHING_ACCOUNT_AND_INSTALLATION",
            "ACCOUNT_IDENTITY_MISMATCH",
            "verify_account_and_installation_identity",
        );
        return result;
    }
    let until = Instant::now() + super::native_intent::READ_BUDGET;
    result.projection = match super::native_intent::bounded_snapshot(
        until,
        owner.inspect_trade_subject(until, scope.to_owned(), subject, key.to_owned()),
    )
    .await
    {
        Ok(snapshot) => project(snapshot, subject),
        Err(reason) => SubjectProjection::new(
            ObservationState::NotEvaluated,
            "ACCOUNT_SCOPED_SQL_SNAPSHOT",
            "COHERENT_ACCOUNT_SQL_SNAPSHOT",
            reason,
            "retry_read_only_diagnostic",
        ),
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn subjects_are_explicit_not_request_or_intent_aliases() {
        assert_eq!(parse("request:abc"), None);
        assert_eq!(parse("intent:abc"), None);
        assert_eq!(
            parse("cancel:key12345").unwrap().0,
            TradeDiagnosticSubject::Cancel
        );
        assert_eq!(
            parse("close:key12345").unwrap().0,
            TradeDiagnosticSubject::Close
        );
        assert_eq!(
            parse("replace:key12345").unwrap().0,
            TradeDiagnosticSubject::Replace
        );
    }

    #[test]
    fn missing_receipts_cannot_prove_absence_of_financial_effects() {
        for subject in [
            TradeDiagnosticSubject::Cancel,
            TradeDiagnosticSubject::Close,
            TradeDiagnosticSubject::Replace,
        ] {
            let snapshot = TradeSubjectDiagnosticSnapshot {
                observed_at_ms: 123,
                operation: None,
                intent: None,
                unverified_cancel_candidate: None,
            };
            let value = serde_json::to_value(project(snapshot, subject)).unwrap();
            assert_eq!(value["state"], "NOT_OBSERVED");
            assert!(
                value["next_action"]
                    .as_str()
                    .unwrap()
                    .ends_with("do_not_resend")
            );
        }
    }

    #[test]
    fn posting_receipt_is_not_venue_evidence_and_preserves_wire() {
        let snapshot = TradeSubjectDiagnosticSnapshot {
            observed_at_ms: 123,
            operation: Some(okx_trade_execution::OperationReceipt {
                operation_id: "cancel-123".into(),
                kind: "cancel".into(),
                request_hash: "original".into(),
                result_ref: "POSTING".into(),
                committed_at: 100,
            }),
            intent: None,
            unverified_cancel_candidate: None,
        };
        let mut response = SubjectDiagnostic::new("account".into(), "installation", "cancel:123");
        response.family = Some("cancel");
        response.projection = project(snapshot, TradeDiagnosticSubject::Cancel);
        assert_eq!(
            response.into_wire().unwrap(),
            serde_json::json!({
                "schema": "okx.operation-diagnostics/v1",
                "owner": "execution.unified_finance",
                "account": "account",
                "installation_id": "installation",
                "reference": "cancel:123",
                "reference_kind": "idempotency_key",
                "family": "cancel",
                "state": "OBSERVED",
                "quality": "partial",
                "read_only": true,
                "network_calls": 0,
                "send_permission": "NOT_GRANTED",
                "history": "UNKNOWN",
                "causal_history": "NOT_RECONSTRUCTED",
                "observed_stage": "CANCEL_STARTED_SQL_ONLY",
                "first_unproven_fact": "CANCEL_VENUE_ACK_AND_FINAL_STATE",
                "reason_code": "CANCEL_POSTING_OUTCOME_UNKNOWN",
                "operation": {"operation_id": "cancel-123", "kind": "cancel", "committed_at_ms": 100},
                "next_action": "inspect_original_order_status_do_not_resend",
                "observation": {"observed_at_ms": 123}
            })
        );
    }

    #[test]
    fn invalid_reference_has_no_observation_or_subject_evidence() {
        let value = SubjectDiagnostic::new("account".into(), "installation", "invalid")
            .into_wire()
            .unwrap();
        assert_eq!(value["reason_code"], "INVALID_TRADE_SUBJECT_REFERENCE");
        assert_eq!(value["send_permission"], "NOT_GRANTED");
        assert!(value.get("family").is_none());
        assert!(value.get("operation").is_none());
        assert!(value.get("observation").is_none());
    }

    #[tokio::test]
    async fn busy_owner_finance_fifo_has_a_bounded_unknown_diagnostic() {
        let result = super::super::native_intent::bounded_snapshot::<(), _>(
            Instant::now(),
            std::future::pending(),
        )
        .await;
        assert_eq!(result, Err("UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT".to_owned()));
        assert_eq!(
            super::super::native_intent::READ_BUDGET,
            Duration::from_millis(250)
        );
    }
}
