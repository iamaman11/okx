//! Operation-owned wire projection of the durable native intent snapshot.
//! No venue readback, permission, or reconstructed causal history.
use okx_trade_execution::{
    CentralReceipt, EntryAdmissionEvidence, EntryQuoteEvidence, IntentState, ProtectionReceipt,
    SourceCursor, StoredIntent, UnsentSqlReceipt,
    account_worker::{
        NativeBudgetDenial, NativeEntrySourceFailure, NativeIntentDiagnosticSnapshot,
    },
};
use rust_decimal::Decimal;
use serde::Serialize;

#[derive(Clone, Copy)]
enum IncidentEvidence {
    FeeSource,
    BudgetDenied,
    Other,
}

fn incident_evidence(incident: Option<&str>) -> IncidentEvidence {
    match incident {
        Some(
            "ENTRY_FEE_SOURCE_STALE"
            | "ENTRY_FEE_EXCHANGE_TIME_STALE"
            | "ENTRY_FEE_SOURCE_TIME_INVALID"
            | "ENTRY_FEE_EXCHANGE_TIME_INVALID"
            | "ENTRY_FEE_SOURCE_SCOPE_MISMATCH"
            | "ENTRY_FEE_GENERATION_INVALID",
        ) => IncidentEvidence::FeeSource,
        Some(
            "ENTRY_BUDGET_EXCEEDED"
            | "STRATEGY_BUDGET_EXCEEDED"
            | "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED"
            | "CAMPAIGN_LOSS_BUDGET_EXHAUSTED",
        ) => IncidentEvidence::BudgetDenied,
        _ => IncidentEvidence::Other,
    }
}

#[derive(Serialize)]
pub(in crate::diagnostics) struct NativeIntentReport {
    schema: &'static str,
    family: &'static str,
    account: String,
    installation_id: String,
    reference: String,
    owner: &'static str,
    state: &'static str,
    quality: &'static str,
    stage: &'static str,
    read_only: bool,
    network_calls: u32,
    send_permission: &'static str,
    durable_receipt: DurableReceipt,
    causal_history: &'static str,
    next_action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    missing_evidence: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) origin_request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) resolved_intent_reference: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    snapshot: Option<SnapshotEvidence>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    intent: Option<IntentEvidence>,
}

impl NativeIntentReport {
    pub(super) fn new(account: String, installation_id: &str, reference: &str) -> Self {
        Self {
            schema: "okx.operation-diagnostics/v1",
            family: "native_intent",
            account,
            installation_id: installation_id.to_owned(),
            reference: reference.to_owned(),
            owner: "execution.unified_finance",
            state: "NOT_EVALUATED",
            quality: "partial",
            stage: "DIAGNOSTIC_READ",
            read_only: true,
            network_calls: 0,
            send_permission: "NOT_GRANTED",
            durable_receipt: DurableReceipt::NotInferred {
                reason_code: "RECEIPT_NOT_READ_IN_THIS_SNAPSHOT",
            },
            causal_history: "NOT_RECONSTRUCTED",
            next_action: "retry_read_only_diagnostic",
            reason_code: None,
            missing_evidence: None,
            origin_request_id: None,
            resolved_intent_reference: None,
            snapshot: None,
            intent: None,
        }
    }

    pub(super) fn unavailable(&mut self, reason: impl Into<String>, missing: &'static str) {
        self.reason_code = Some(reason.into());
        self.missing_evidence = Some(vec![missing]);
    }

    pub(super) fn failed_at(
        &mut self,
        state: &'static str,
        stage: &'static str,
        reason: &'static str,
        missing: &'static str,
        next: &'static str,
    ) {
        self.state = state;
        self.stage = stage;
        self.next_action = next;
        self.unavailable(reason, missing);
    }

    #[cfg(test)]
    pub(super) fn into_wire(self) -> Result<serde_json::Value, String> {
        serde_json::to_value(self).map_err(|_| "SERIALIZATION_FAILED".into())
    }

    pub(super) fn apply_snapshot(&mut self, snapshot: NativeIntentDiagnosticSnapshot) {
        let NativeIntentDiagnosticSnapshot {
            observed_at_ms,
            intent,
            protection,
            reservation,
            account_source,
            begin_post_at_ms,
            receipt_state,
            unsent,
            budget_denial,
            entry_quote,
            entry_admission,
            entry_source_failure,
        } = snapshot;
        self.snapshot = Some(SnapshotEvidence {
            observed_at_ms,
            entry_source_failure: EntryFailure::from_fact(entry_source_failure),
            entry_source: EntrySource::from_quote(entry_quote, entry_admission),
            budget_denial: BudgetDenial::from_fact(budget_denial),
        });
        let Some(intent) = intent else {
            self.failed_at(
                "NOT_FOUND",
                "INTENT_LOOKUP",
                "INTENT_NOT_FOUND_IN_ACCOUNT_SQL",
                "ORIGINAL_ACCOUNT_SCOPED_INTENT",
                "verify_account_and_original_intent_identity",
            );
            return;
        };

        self.state = intent.state.as_str();
        self.stage = intent.state.as_str();
        let uncertain_send = matches!(intent.state, IntentState::Posting | IntentState::Unknown);
        self.reason_code = Some(if uncertain_send {
            "AUTHORITATIVE_ORDER_READBACK_REQUIRED".into()
        } else {
            intent
                .incident
                .clone()
                .unwrap_or_else(|| "DURABLE_INTENT_STATE_OBSERVED".into())
        });
        let incident = incident_evidence(intent.incident.as_deref());
        let (missing, next) = if uncertain_send {
            (
                vec!["AUTHORITATIVE_VENUE_ORDER_READBACK"],
                "request_explicit_status_for_original_identity_do_not_resend",
            )
        } else {
            match incident {
                IncidentEvidence::FeeSource => (
                    vec![
                        "FRESH_AUTHENTICATED_INSTRUMENT_TARIFF",
                        "NEW_PLAN_AND_ADMISSION_REQUIRED",
                    ],
                    "capture_fresh_tariff_then_create_new_plan_do_not_reuse_original_permission",
                ),
                IncidentEvidence::BudgetDenied => (
                    vec!["CURRENT_BUDGET_AND_NEW_ADMISSION"],
                    "inspect_current_budget_then_create_new_plan_and_admission",
                ),
                IncidentEvidence::Other => (
                    vec!["CURRENT_VENUE_STATE_NOT_QUERIED"],
                    "inspect_original_identity_before_any_action",
                ),
            }
        };
        self.missing_evidence = Some(missing);
        self.next_action = next;
        self.durable_receipt = DurableReceipt::from_receipt(reservation);
        self.intent = Some(IntentEvidence {
            send_state: if begin_post_at_ms.is_some() {
                "POTENTIAL_SEND_COMMITTED"
            } else {
                "NOT_STARTED_IN_SQL"
            },
            begin_post_at_ms,
            recorded_incident: intent.incident.clone(),
            recorded_incident_quality: "DURABLE_INTENT_INCIDENT_NOT_VENUE_CONFIRMATION",
            reservation_state: receipt_state,
            unsent_proof: UnsentProof::from_receipt(unsent),
            intent: IntentIdentity::from(intent),
            source_as_of: AccountSource::from_cursor(account_source),
            protection: Protection::from_receipt(protection),
        });
    }
}

#[derive(Serialize)]
struct SnapshotEvidence {
    observed_at_ms: i64,
    entry_source_failure: EntryFailure,
    entry_source: EntrySource,
    budget_denial: BudgetDenial,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum EntryFailure {
    NotRecordedInAccountSql {
        failure_check: &'static str,
    },
    StoredFirstFailure {
        quality: &'static str,
        fact: Box<NativeEntrySourceFailure>,
        actual_age_ms: i64,
        required_max_age_ms: i64,
        current_validity: &'static str,
    },
}

impl EntryFailure {
    fn from_fact(fact: Option<NativeEntrySourceFailure>) -> Self {
        match fact {
            None => Self::NotRecordedInAccountSql {
                failure_check: "UNKNOWN",
            },
            Some(fact) => Self::StoredFirstFailure {
                quality: "HISTORICAL_NOT_CURRENT_HEALTH",
                actual_age_ms: fact.checked_at_ms - fact.source_at_ms,
                required_max_age_ms: fact.max_age_ms,
                fact: Box::new(fact),
                current_validity: "NOT_EVALUATED",
            },
        }
    }
}

#[derive(Serialize)]
struct QuoteFreshness {
    fee_exchange: i64,
    fee_receipt: i64,
    conversion_receipt: i64,
    maximum: i64,
}

#[derive(Serialize)]
struct AdmissionFreshness {
    actual: i64,
    maximum: i64,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum EntrySource {
    NotRecordedInAccountSql {
        failure_check: &'static str,
    },
    StoredOriginalQuote {
        quality: &'static str,
        quote: Box<EntryQuoteEvidence>,
        quote_observation_freshness_ms: QuoteFreshness,
        admission: Option<Box<EntryAdmissionEvidence>>,
        admission_quote_freshness_ms: Option<AdmissionFreshness>,
        failure_check: &'static str,
        failure_source: &'static str,
        current_validity: &'static str,
    },
}

impl EntrySource {
    fn from_quote(
        quote: Option<EntryQuoteEvidence>,
        admission: Option<EntryAdmissionEvidence>,
    ) -> Self {
        match quote {
            None => Self::NotRecordedInAccountSql {
                failure_check: "UNKNOWN",
            },
            Some(quote) => Self::StoredOriginalQuote {
                quality: "HISTORICAL_NOT_CURRENT_HEALTH",
                quote_observation_freshness_ms: QuoteFreshness {
                    fee_exchange: quote.observed_at - quote.fee_exchange_at,
                    fee_receipt: quote.observed_at - quote.fee_received_at,
                    conversion_receipt: quote.observed_at - quote.conversion_received_at,
                    maximum: crate::config::ACCOUNT_MAX_AGE_MS,
                },
                admission_quote_freshness_ms: admission.as_ref().map(|value| AdmissionFreshness {
                    actual: value.observed_at - quote.observed_at,
                    maximum: 5000,
                }),
                quote: Box::new(quote),
                admission: admission.map(Box::new),
                failure_check: "UNKNOWN",
                failure_source: "NOT_RECORDED_IN_QUOTE",
                current_validity: "NOT_EVALUATED",
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum BudgetDenial {
    NotRecordedInAccountSql {
        current_budget: &'static str,
    },
    StoredFirstDenial {
        quality: &'static str,
        current_budget: &'static str,
        account_policy_cap: &'static str,
        fact: Box<NativeBudgetDenial>,
    },
}

impl BudgetDenial {
    fn from_fact(fact: Option<NativeBudgetDenial>) -> Self {
        match fact {
            None => Self::NotRecordedInAccountSql {
                current_budget: "NOT_EVALUATED",
            },
            Some(fact) => Self::StoredFirstDenial {
                quality: "HISTORICAL_NOT_CURRENT_BUDGET",
                current_budget: "NOT_EVALUATED",
                account_policy_cap: "UNKNOWN",
                fact: Box::new(fact),
            },
        }
    }
}

#[derive(Serialize)]
struct IntentEvidence {
    send_state: &'static str,
    begin_post_at_ms: Option<i64>,
    recorded_incident: Option<String>,
    recorded_incident_quality: &'static str,
    reservation_state: Option<String>,
    unsent_proof: UnsentProof,
    intent: IntentIdentity,
    source_as_of: AccountSource,
    protection: Protection,
}

#[derive(Serialize)]
struct IntentIdentity {
    intent_id: String,
    client_order_id: String,
    exchange_order_id: Option<String>,
    instrument_id: String,
    plan_hash: String,
    request_hash: String,
    policy_revision: i64,
    revision: i64,
    deadline_ms: i64,
    incident: Option<String>,
    source_generation: i64,
    private_source_generation: i64,
}

impl From<StoredIntent> for IntentIdentity {
    fn from(intent: StoredIntent) -> Self {
        Self {
            intent_id: intent.intent_id,
            client_order_id: intent.client_order_id,
            exchange_order_id: intent.exchange_order_id,
            instrument_id: intent.instrument_id,
            plan_hash: intent.plan_hash,
            request_hash: intent.request_hash,
            policy_revision: intent.policy_revision,
            revision: intent.revision,
            deadline_ms: intent.deadline,
            incident: intent.incident,
            source_generation: intent.plan.source_generation,
            private_source_generation: intent.plan.private_source_generation,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum UnsentProof {
    NotFoundInAccountSql,
    DurableSqlNoSend {
        intent_id: String,
        plan_hash: String,
        reason_code: String,
    },
}

impl UnsentProof {
    fn from_receipt(receipt: Option<UnsentSqlReceipt>) -> Self {
        match receipt {
            None => Self::NotFoundInAccountSql,
            Some(proof) => Self::DurableSqlNoSend {
                intent_id: proof.intent_id,
                plan_hash: proof.plan_hash,
                reason_code: proof.reason,
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum DurableReceipt {
    NotInferred {
        reason_code: &'static str,
    },
    NotFoundInAccountSql {
        send_permission: &'static str,
    },
    StoredSqlReceipt {
        send_permission: &'static str,
        reservation_key: String,
        account_key: String,
        installation_id: String,
        intent_id: String,
        plan_hash: String,
        policy_revision: i64,
        receipt_hash: String,
        requested_loss_usd: Decimal,
    },
}

impl DurableReceipt {
    fn from_receipt(receipt: Option<CentralReceipt>) -> Self {
        match receipt {
            None => Self::NotFoundInAccountSql {
                send_permission: "NOT_GRANTED",
            },
            Some(receipt) => Self::StoredSqlReceipt {
                send_permission: "NOT_GRANTED",
                reservation_key: receipt.reservation_key,
                account_key: receipt.account_key,
                installation_id: receipt.installation_id,
                intent_id: receipt.intent_id,
                plan_hash: receipt.plan_hash,
                policy_revision: receipt.policy_revision,
                receipt_hash: receipt.receipt_hash,
                requested_loss_usd: receipt.requested_loss_usd,
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum AccountSource {
    NotFoundInAccountSql {
        venue_state: &'static str,
        quality: &'static str,
        missing_evidence: [&'static str; 1],
    },
    StoredSqlSource {
        source: String,
        partition: String,
        generation: i64,
        watermark_ms: i64,
        cursor: String,
        coverage_gaps: String,
        current_validity: &'static str,
        quality: &'static str,
    },
}

impl AccountSource {
    fn from_cursor(cursor: Option<SourceCursor>) -> Self {
        match cursor {
            None => Self::NotFoundInAccountSql {
                venue_state: "NOT_INFERRED",
                quality: "partial",
                missing_evidence: ["ACCOUNT_SOURCE_AS_OF"],
            },
            Some(source) => Self::StoredSqlSource {
                source: source.source,
                partition: source.stream_partition,
                generation: source.generation,
                watermark_ms: source.watermark,
                cursor: source.cursor,
                coverage_gaps: source.coverage_gaps,
                current_validity: "NOT_EVALUATED",
                quality: "durable_historical_source_not_current_health",
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum Protection {
    NotFoundInAccountSql {
        venue_state: &'static str,
    },
    StoredSqlProof {
        venue_state: &'static str,
        intent_id: String,
        algo_id: String,
        quantity: Decimal,
        verified_at_ms: i64,
        source_digest: String,
    },
}

impl Protection {
    fn from_receipt(receipt: Option<ProtectionReceipt>) -> Self {
        match receipt {
            None => Self::NotFoundInAccountSql {
                venue_state: "NOT_INFERRED",
            },
            Some(proof) => Self::StoredSqlProof {
                venue_state: "NOT_INFERRED",
                intent_id: proof.intent_id,
                algo_id: proof.algo_id,
                quantity: proof.quantity,
                verified_at_ms: proof.verified_at,
                source_digest: proof.source_digest,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(intent: Option<StoredIntent>) -> NativeIntentDiagnosticSnapshot {
        NativeIntentDiagnosticSnapshot {
            observed_at_ms: 123,
            intent,
            protection: None,
            reservation: None,
            account_source: None,
            begin_post_at_ms: None,
            receipt_state: None,
            unsent: None,
            budget_denial: None,
            entry_quote: None,
            entry_admission: None,
            entry_source_failure: None,
        }
    }

    #[test]
    fn unavailable_snapshot_does_not_invent_observations() {
        let mut report = NativeIntentReport::new("account".into(), "install", "request:abc");
        report.unavailable("SQL_BUSY", "COHERENT_ACCOUNT_SQL_SNAPSHOT");
        let wire = report.into_wire().unwrap();
        assert_eq!(
            wire,
            json!({
                "schema": "okx.operation-diagnostics/v1", "family": "native_intent",
                "account": "account", "installation_id": "install", "reference": "request:abc",
                "owner": "execution.unified_finance", "state": "NOT_EVALUATED", "quality": "partial",
                "stage": "DIAGNOSTIC_READ", "read_only": true, "network_calls": 0,
                "send_permission": "NOT_GRANTED",
                "durable_receipt": {"state": "NOT_INFERRED", "reason_code": "RECEIPT_NOT_READ_IN_THIS_SNAPSHOT"},
                "causal_history": "NOT_RECONSTRUCTED", "next_action": "retry_read_only_diagnostic",
                "reason_code": "SQL_BUSY", "missing_evidence": ["COHERENT_ACCOUNT_SQL_SNAPSHOT"]
            })
        );
    }

    #[test]
    fn missing_intent_keeps_snapshot_and_omits_intent_fields() {
        let mut report = NativeIntentReport::new("account".into(), "install", "intent:abc");
        report.apply_snapshot(snapshot(None));
        let wire = report.into_wire().unwrap();
        assert_eq!(wire["state"], "NOT_FOUND");
        assert_eq!(wire["observed_at_ms"], 123);
        assert_eq!(
            wire["entry_source"],
            json!({"state": "NOT_RECORDED_IN_ACCOUNT_SQL", "failure_check": "UNKNOWN"})
        );
        assert_eq!(wire["durable_receipt"]["state"], "NOT_INFERRED");
        assert!(wire.get("intent").is_none());
        assert!(wire.get("reservation_state").is_none());
    }

    #[test]
    fn posting_intent_retains_null_fields_and_never_grants_resend() {
        let intent = StoredIntent {
            plan: Default::default(),
            intent_id: "intent".into(),
            idempotency_key: "key".into(),
            request_hash: "request".into(),
            client_order_id: "client".into(),
            state: IntentState::Posting,
            revision: 1,
            deadline: 100,
            plan_hash: "plan".into(),
            policy_revision: 2,
            risk_increase: true,
            instrument_id: "BTC-USDT-SWAP".into(),
            exchange_order_id: None,
            incident: Some("ENTRY_BUDGET_EXCEEDED".into()),
        };
        let mut snapshot = snapshot(Some(intent));
        snapshot.begin_post_at_ms = Some(99);
        let mut report = NativeIntentReport::new("account".into(), "install", "intent:abc");
        report.apply_snapshot(snapshot);
        let wire = report.into_wire().unwrap();
        assert_eq!(wire["state"], "POSTING");
        assert_eq!(wire["reason_code"], "AUTHORITATIVE_ORDER_READBACK_REQUIRED");
        assert_eq!(wire["send_permission"], "NOT_GRANTED");
        assert_eq!(wire["send_state"], "POTENTIAL_SEND_COMMITTED");
        assert_eq!(wire["begin_post_at_ms"], 99);
        assert_eq!(wire["recorded_incident"], "ENTRY_BUDGET_EXCEEDED");
        assert_eq!(wire["reservation_state"], serde_json::Value::Null);
        assert!(wire.get("reservation_state").is_some());
        assert_eq!(wire["intent"]["exchange_order_id"], serde_json::Value::Null);
        assert_eq!(
            wire["durable_receipt"],
            json!({"state": "NOT_FOUND_IN_ACCOUNT_SQL", "send_permission": "NOT_GRANTED"})
        );
        assert_eq!(
            wire["missing_evidence"],
            json!(["AUTHORITATIVE_VENUE_ORDER_READBACK"])
        );
        assert_eq!(
            wire["next_action"],
            "request_explicit_status_for_original_identity_do_not_resend"
        );
    }
}
