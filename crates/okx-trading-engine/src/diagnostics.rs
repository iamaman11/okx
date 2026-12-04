//! Read-only diagnostics project actual owners; they never change access or replay an intent.
mod aggregate;
pub(crate) mod native_intent;
mod protection_trace;
mod trade_subject;
pub(crate) use protection_trace::{
    ProtectionCleanupInvocation, ProtectionOperationTrace, ProtectionTraceEvent,
};

use crate::query::DispatchContext;
use aggregate::{default_report, diagnostics_inner, finance_diagnostics, storage_diagnostics};
use okx_ipc_contracts::trading::{DiagnosticsRequest, DiagnosticsView};
#[cfg(test)]
use serde_json::{Value, json};

// Operation diagnostics carry the original observation until the IPC boundary.
#[derive(serde::Serialize)]
struct OperationTraceReport<T> {
    schema: &'static str,
    account: String,
    reference: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<&'static str>,
    state: &'static str,
    operation: T,
    quality: &'static str,
    read_only: bool,
    central_budget: DiagnosticBudget,
}

#[derive(serde::Serialize)]
struct DiagnosticBudget {
    state: &'static str,
    reason_code: &'static str,
}

impl<T> OperationTraceReport<T> {
    fn new(
        account: String,
        reference: &str,
        family: Option<&'static str>,
        state: &'static str,
        operation: T,
    ) -> Self {
        Self {
            schema: "okx.operation-diagnostics/v1",
            account,
            reference: reference.to_owned(),
            family,
            state,
            operation,
            quality: "partial",
            read_only: true,
            central_budget: DiagnosticBudget {
                state: "NOT_EVALUATED",
                reason_code: "DIAGNOSTICS_ONLY",
            },
        }
    }
}

#[derive(serde::Serialize)]
struct UnavailableProtectionReport {
    schema: &'static str,
    account: String,
    reference: String,
    state: &'static str,
    reason_code: &'static str,
    quality: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    send_and_ack_history: Option<&'static str>,
    trace_health: protection_trace::TraceHealth,
    next_action: &'static str,
    read_only: bool,
}

/// Diagnostics are observations only. Each variant contains the existing
/// operation-owned report, without a dynamic intermediate representation.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum DiagnosticBody {
    Header(aggregate::ReportHeader),
    Default(Box<aggregate::DefaultReport>),
    Storage(Box<aggregate::StorageReport>),
    Finance(Box<aggregate::FinanceReport>),
    Intent(Box<native_intent::NativeIntentReport>),
    Subject(Box<trade_subject::SubjectDiagnostic>),
    Terminal(Box<OperationTraceReport<crate::trade_service::TerminalReleaseRead>>),
    Protection(Box<OperationTraceReport<protection_trace::ProtectionRead>>),
    ProtectionUnavailable(Box<UnavailableProtectionReport>),
}

#[derive(serde::Serialize)]
#[serde(transparent)]
pub struct DiagnosticResult(DiagnosticBody);

impl DiagnosticResult {
    pub(crate) fn quality(&self) -> okx_ipc_contracts::DataQuality {
        use okx_ipc_contracts::DataQuality;
        let partial = match &self.0 {
            DiagnosticBody::Header(report) => report.is_partial(),
            DiagnosticBody::Finance(report) => report.is_partial(),
            // These reports explicitly lack current central budget or venue
            // evidence. A successful read does not prove complete evidence.
            DiagnosticBody::Default(_)
            | DiagnosticBody::Storage(_)
            | DiagnosticBody::Intent(_)
            | DiagnosticBody::Subject(_)
            | DiagnosticBody::Terminal(_)
            | DiagnosticBody::Protection(_)
            | DiagnosticBody::ProtectionUnavailable(_) => true,
        };
        if partial {
            DataQuality::Degraded
        } else {
            DataQuality::Fresh
        }
    }

    #[cfg(test)]
    pub(crate) fn into_wire(self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|_| "SERIALIZATION_FAILED".into())
    }
}

async fn operation_diagnostics(
    ctx: &DispatchContext,
    request: &DiagnosticsRequest,
    route: Option<&str>,
) -> Result<DiagnosticBody, String> {
    if request.limit.is_some() || request.cycle_id.is_some() {
        return Err("INVALID_DIAGNOSTICS_VIEW".into());
    }
    let reference = request
        .reference
        .as_deref()
        .ok_or("OPERATION_REFERENCE_REQUIRED")?;
    let requested = request
        .account
        .as_deref()
        .or(route)
        .ok_or("ACCOUNT_REQUIRED")?;
    let account = ctx
        .finance
        .accounts()?
        .resolve(requested)
        .await
        .ok_or("ACCOUNT_UNAVAILABLE")?;
    if let Some(route) = route {
        let selected = ctx
            .finance
            .accounts()?
            .resolve(route)
            .await
            .ok_or("ACCOUNT_UNAVAILABLE")?;
        if selected.configuration.account_key != account.configuration.account_key {
            return Err("ACCOUNT_ROUTE_MISMATCH".into());
        }
    }
    if reference.starts_with("intent:") || reference.starts_with("request:") {
        return Ok(DiagnosticBody::Intent(Box::new(
            native_intent::read(
                &account,
                ctx.finance.accounts()?.installation_id(),
                reference,
            )
            .await,
        )));
    }
    if reference.starts_with("cancel:")
        || reference.starts_with("close:")
        || reference.starts_with("replace:")
    {
        return Ok(DiagnosticBody::Subject(Box::new(
            trade_subject::read(
                &account,
                ctx.finance.accounts()?.installation_id(),
                reference,
            )
            .await,
        )));
    }
    let account_key = account.configuration.account_key.wire();
    if let Some(intent) = reference.strip_prefix("terminal_release:") {
        let operation = account.terminal_release_trace.read_projection(intent);
        return Ok(DiagnosticBody::Terminal(Box::new(
            OperationTraceReport::new(
                account_key,
                reference,
                Some("terminal_release"),
                operation.state(),
                operation,
            ),
        )));
    }
    match account
        .protection_operation_trace
        .read_projection(reference)
    {
        Ok(operation) if operation.is_observed() => Ok(DiagnosticBody::Protection(Box::new(
            OperationTraceReport::new(account_key, reference, None, "OBSERVED", operation),
        ))),
        Ok(operation) => Ok(DiagnosticBody::ProtectionUnavailable(Box::new(
            UnavailableProtectionReport {
                schema: "okx.operation-diagnostics/v1",
                account: account_key,
                reference: reference.to_owned(),
                state: "NOT_OBSERVED",
                reason_code: "VOLATILE_PROJECTION_UNAVAILABLE",
                quality: "partial",
                send_and_ack_history: Some("UNKNOWN_AFTER_RESTART_OR_EVICTION"),
                trace_health: operation.into_health(),
                next_action: "trade.status",
                read_only: true,
            },
        ))),
        Err(code) => Ok(DiagnosticBody::ProtectionUnavailable(Box::new(
            UnavailableProtectionReport {
                schema: "okx.operation-diagnostics/v1",
                account: account_key,
                reference: reference.to_owned(),
                state: "NOT_EVALUATED",
                reason_code: code,
                quality: "partial",
                send_and_ack_history: None,
                trace_health: account.protection_operation_trace.health(),
                next_action: "retry_read_only_diagnostic",
                read_only: true,
            },
        ))),
    }
}

fn report(
    stage: &str,
    reason: &str,
    scope: &str,
    blockers: Vec<String>,
    retryable: bool,
    next: &str,
) -> DiagnosticBody {
    DiagnosticBody::Header(aggregate::ReportHeader::new(
        stage, reason, scope, blockers, retryable, next,
    ))
}
fn safe_code(message: &str, fallback: &str) -> String {
    let code = message.split(':').next().unwrap_or("");
    if !code.is_empty()
        && code.len() <= 96
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        code.into()
    } else {
        fallback.into()
    }
}
fn account_snapshot_fresh_at(source_as_of: Option<i64>, observed_now: i64) -> bool {
    source_as_of.is_some_and(|t| observed_now >= t && observed_now - t <= 5000)
}

fn storage_failure_code(error: &okx_trade_execution::StoreError) -> String {
    safe_code(&error.to_string(), "ACCOUNT_STORAGE_UNAVAILABLE")
}
#[cfg(test)]
fn central_budget_not_evaluated() -> Value {
    json!(aggregate::CentralBudget::not_evaluated())
}
pub async fn diagnostics(
    ctx: &DispatchContext,
    request: &DiagnosticsRequest,
    account: Option<&str>,
) -> Result<DiagnosticResult, String> {
    if request.view == Some(DiagnosticsView::Storage) {
        return storage_diagnostics(ctx, request, account)
            .await
            .map(|report| DiagnosticResult(DiagnosticBody::Storage(Box::new(report))));
    }
    if request.view == Some(DiagnosticsView::Operation) {
        return Ok(DiagnosticResult(
            operation_diagnostics(ctx, request, account)
                .await
                .unwrap_or_else(|reason| {
                    report(
                        "operation",
                        &safe_code(&reason, "DIAGNOSTICS_UNAVAILABLE"),
                        request.account.as_deref().or(account).unwrap_or("engine"),
                        vec![safe_code(&reason, "DIAGNOSTICS_UNAVAILABLE")],
                        false,
                        "supply an authorized account and operation reference",
                    )
                }),
        ));
    }
    // Finance evidence must be readable without SQL-owner or central RiskBook.
    if request.view == Some(DiagnosticsView::Finance) {
        return Ok(DiagnosticResult(
            finance_diagnostics(ctx, request, account)
                .await
                .map(|report| DiagnosticBody::Finance(Box::new(report)))
                .unwrap_or_else(|reason| {
                    report(
                        "finance",
                        &safe_code(&reason, "DIAGNOSTICS_UNAVAILABLE"),
                        request.account.as_deref().or(account).unwrap_or("engine"),
                        vec![safe_code(&reason, "DIAGNOSTICS_UNAVAILABLE")],
                        false,
                        "supply an authorized account and valid finance cycle",
                    )
                }),
        ));
    }
    if request.cycle_id.is_some() || request.limit.is_some() {
        return Ok(DiagnosticResult(report(
            "finance",
            "INVALID_DIAGNOSTICS_VIEW",
            "engine",
            vec!["INVALID_DIAGNOSTICS_VIEW".into()],
            false,
            "use view=finance",
        )));
    }
    // Diagnostics are read-only and bounded. In particular, do not send a
    // RiskCommandAction::Summary over WSS here: the Engine has no local cached
    // RiskBook projection, so central risk remains explicitly unevaluated.
    let out = match diagnostics_inner(ctx, request, account).await {
        Ok(value) => value,
        Err(code) => default_report(
            "routing",
            &safe_code(&code, "DIAGNOSTICS_UNAVAILABLE"),
            request.account.as_deref().or(account).unwrap_or("engine"),
            vec![safe_code(&code, "DIAGNOSTICS_UNAVAILABLE")],
            false,
            "supply an explicit valid account and reference",
        ),
    };
    Ok(DiagnosticResult(DiagnosticBody::Default(Box::new(out))))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts,
        query::{self, DispatchContext},
        trade_service::TradeService,
    };
    use okx_api::{OkxEnvironment, RateBudget, Region};
    use okx_ipc_contracts::{
        AgentOperation, AgentRequest,
        trading::{DiagnosticsRequest, DiagnosticsView},
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    #[tokio::test]
    async fn public_operation_diagnostic_survives_busy_sources_and_unknown_history() {
        use std::time::Duration;

        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "okx-operation-explain-{:032x}",
            u128::from_le_bytes(nonce)
        ));
        accounts::initialize_installation(&root, "installation-operation-diagnostic-test").unwrap();
        let initial_owner =
            okx_trade_execution::account_worker::UnifiedFinanceHandle::initialize_new(
                root.clone(),
                okx_trade_execution::NewFinanceInstallation {
                    installation_id: "installation-operation-diagnostic-test".into(),
                    initialize_request_id: "initialize_operation_diagnostic_001".into(),
                    source_tree: "a".repeat(40),
                },
            )
            .await
            .unwrap();
        let mut initial_closed = initial_owner.termination_signal();
        drop(initial_owner);
        tokio::time::timeout(Duration::from_secs(3), initial_closed.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        let budget = RateBudget::new();
        let (registry, owner) =
            accounts::tests::open_native_test_registry(&root, budget.clone()).await;
        let registry = Arc::new(registry);
        let feed_a = Arc::new(accounts::recorded_support::RecordedAccountHttp::default());
        let feed_b = Arc::new(accounts::recorded_support::RecordedAccountHttp::default());
        let (config_a, clients_a) =
            accounts::recorded_support::prepared("a", feed_a.clone(), budget.clone());
        let (config_b, clients_b) =
            accounts::recorded_support::prepared("b", feed_b.clone(), budget.clone());
        registry
            .connect_prepared(config_a, clients_a)
            .await
            .unwrap();
        registry
            .connect_prepared(config_b, clients_b)
            .await
            .unwrap();
        registry.shutdown().await;

        let account = registry.resolve("fixture-a").await.unwrap();
        let account_b = registry.resolve("fixture-b").await.unwrap();
        account.protection_operation_trace.record_with_invocation(
            "cleanup_diagnostic_001",
            "intent-diagnostic-001",
            "client-diagnostic-001",
            Some(ProtectionCleanupInvocation {
                request_id: "status-diagnostic-001",
                origin: "agent_request.trade.status",
            }),
            ProtectionTraceEvent::Begin,
        );
        account.protection_operation_trace.record(
            "cleanup_diagnostic_001",
            "intent-diagnostic-001",
            "client-diagnostic-001",
            ProtectionTraceEvent::AdapterInvoked,
        );
        account.protection_operation_trace.record(
            "cleanup_diagnostic_001",
            "intent-diagnostic-001",
            "client-diagnostic-001",
            ProtectionTraceEvent::Ack,
        );
        account.protection_operation_trace.record(
            "cleanup_diagnostic_001",
            "intent-diagnostic-001",
            "client-diagnostic-001",
            ProtectionTraceEvent::Sources {
                inventory_at_ms: 1_800_000_000_001,
                position_at_ms: 1_800_000_000_002,
            },
        );
        account.protection_operation_trace.record(
            "cleanup_diagnostic_001",
            "intent-diagnostic-001",
            "client-diagnostic-001",
            ProtectionTraceEvent::Unproven("PROTECTION_CANCEL_READBACK_STALE".into()),
        );

        let environment = OkxEnvironment::new(Region::Global, false);
        let reference =
            okx_observation::ReferenceRegistry::from_public("2026-10-31T00:00:00Z", vec![])
                .unwrap();
        let (_public, public_ws) = okx_market_runtime::PublicWsCoordinator::new_with_connector(
            environment,
            reference,
            budget,
            Arc::new(accounts::recorded_support::OfflineSocket),
        );
        let trade = Arc::new(TradeService::new(
            registry.clone(),
            public_ws,
            crate::risk_bridge::NativeRiskClient::local(
                crate::native_finance_risk::NativeFinanceRisk::from_owner(owner.clone()),
            ),
        ));
        let ctx = DispatchContext {
            finance: crate::finance_dispatch::FinanceDispatch::ready(registry.clone(), trade),
        };
        let make_request = |request_id: &str, body_account: &str, reference: &str| AgentRequest {
            schema: okx_ipc_contracts::AGENT_REQUEST_SCHEMA_V1.into(),
            request_id: request_id.into(),
            account: Some("fixture-a".into()),
            operation: AgentOperation::Diagnostics {
                request: DiagnosticsRequest {
                    account: Some(body_account.into()),
                    reference: Some(reference.into()),
                    view: Some(DiagnosticsView::Operation),
                    cycle_id: None,
                    limit: None,
                },
            },
        };

        // Public projection must not queue on SQL or source locks. The real
        // busy FIFO deadline is covered by the unified owner diagnostic test.
        let _source_snapshot = account.latest_snapshot.write().await;
        let _source_health = account.source_capture_health.write().await;
        let sql_before = account.execution.store.sql_timing().observed_jobs;
        let http_a_before = (
            feed_a.requests.lock().unwrap().clone(),
            feed_a.outbound_posts.lock().unwrap().clone(),
            feed_a.denied_routes.lock().unwrap().clone(),
        );
        let http_b_before = (
            feed_b.requests.lock().unwrap().clone(),
            feed_b.outbound_posts.lock().unwrap().clone(),
            feed_b.denied_routes.lock().unwrap().clone(),
        );

        let request = make_request(
            "operation-explain-001",
            "fixture-a",
            "intent-diagnostic-001",
        );
        request.validate().unwrap();
        let response =
            tokio::time::timeout(Duration::from_millis(100), query::dispatch(&ctx, &request))
                .await
                .expect("public operation diagnostic must not wait for busy owners");
        let result = response.result.unwrap();
        assert_eq!(result["state"], "OBSERVED");
        assert_eq!(result["account"], account.configuration.account_key.wire());
        assert_eq!(result["reference"], "intent-diagnostic-001");
        assert_eq!(
            result["operation"]["snapshot"]["operation_id"],
            "cleanup_diagnostic_001"
        );
        assert_eq!(
            result["operation"]["snapshot"]["intent_id"],
            "intent-diagnostic-001"
        );
        assert_eq!(
            result["operation"]["snapshot"]["client_order_id"],
            "client-diagnostic-001"
        );
        assert_eq!(
            result["operation"]["snapshot"]["parent_invocation"],
            "status-diagnostic-001"
        );
        assert_eq!(
            result["operation"]["snapshot"]["stage"],
            "OUTCOME_OR_READBACK_UNPROVEN"
        );
        assert_eq!(result["operation"]["snapshot"]["venue_ack"], "OBSERVED");
        assert_eq!(
            result["operation"]["snapshot"]["reason_code"],
            "PROTECTION_CANCEL_READBACK_STALE"
        );
        assert_eq!(
            result["operation"]["snapshot"]["inventory_received_at_ms"],
            1_800_000_000_001u64
        );
        assert_eq!(
            result["operation"]["snapshot"]["position_received_at_ms"],
            1_800_000_000_002i64
        );
        assert_eq!(
            result["operation"]["snapshot"]["first_unproven_boundary"],
            "POST_ACK_READBACK"
        );
        assert_eq!(result["operation"]["trading_side_effects"], false);
        assert_eq!(result["read_only"], true);
        assert_eq!(result["central_budget"]["state"], "NOT_EVALUATED");

        let mismatch = make_request(
            "operation-explain-mismatch-001",
            "fixture-b",
            "intent-diagnostic-001",
        );
        let mismatch = query::dispatch(&ctx, &mismatch).await;
        assert_eq!(
            mismatch.result.unwrap()["reason_code"],
            "ACCOUNT_ROUTE_MISMATCH"
        );

        let cold = make_request(
            "operation-explain-cold-001",
            "fixture-a",
            "unknown-after-restart",
        );
        let cold = query::dispatch(&ctx, &cold).await.result.unwrap();
        assert_eq!(cold["state"], "NOT_OBSERVED");
        assert_eq!(
            cold["send_and_ack_history"],
            "UNKNOWN_AFTER_RESTART_OR_EVICTION"
        );
        assert_eq!(cold["trace_health"]["history_complete"], "UNKNOWN");
        assert!(cold.get("operation").is_none());
        assert!(cold.get("family").is_none());
        assert!(cold.get("central_budget").is_none());

        let terminal = make_request(
            "operation-explain-terminal-001",
            "fixture-a",
            "terminal_release:unknown-after-restart",
        );
        let terminal = query::dispatch(&ctx, &terminal).await.result.unwrap();
        assert_eq!(terminal["family"], "terminal_release");
        assert_eq!(terminal["state"], "NOT_OBSERVED");
        assert_eq!(terminal["operation"]["state"], terminal["state"]);
        assert_eq!(
            terminal["operation"]["reason_code"],
            "VOLATILE_PROJECTION_UNAVAILABLE"
        );
        assert_eq!(
            terminal["operation"]["trace_health"]["history_complete"],
            "UNKNOWN"
        );
        assert!(terminal["operation"].get("snapshot").is_none());
        assert!(terminal["operation"].get("required_evidence").is_none());
        assert_eq!(terminal["read_only"], true);
        assert_eq!(terminal["central_budget"]["state"], "NOT_EVALUATED");

        assert_eq!(feed_a.requests.lock().unwrap().clone(), http_a_before.0);
        assert_eq!(
            feed_a.outbound_posts.lock().unwrap().clone(),
            http_a_before.1
        );
        assert_eq!(
            feed_a.denied_routes.lock().unwrap().clone(),
            http_a_before.2
        );
        assert_eq!(feed_b.requests.lock().unwrap().clone(), http_b_before.0);
        assert_eq!(
            feed_b.outbound_posts.lock().unwrap().clone(),
            http_b_before.1
        );
        assert_eq!(
            feed_b.denied_routes.lock().unwrap().clone(),
            http_b_before.2
        );
        drop(_source_health);
        drop(_source_snapshot);
        assert_eq!(
            account.execution.store.sql_timing().observed_jobs,
            sql_before
        );
        // Unlike the volatile protection trace above, an Engine request lookup
        // intentionally performs a bounded read of the existing SQL owner.
        let request_origin = make_request(
            "operation-request-origin-read-001",
            "fixture-a",
            "request:req_unrecorded_trade",
        );
        let origin = query::dispatch(&ctx, &request_origin).await.result.unwrap();
        assert_eq!(origin["state"], "NOT_OBSERVED");
        assert_eq!(origin["reason_code"], "REQUEST_ORIGIN_NOT_RECORDED");
        assert_eq!(origin["origin_request_id"], "req_unrecorded_trade");
        assert!(origin["resolved_intent_reference"].is_null());
        assert_eq!(origin["read_only"], true);
        let account_request = AgentRequest {
            schema: okx_ipc_contracts::AGENT_REQUEST_SCHEMA_V1.into(),
            request_id: "account-financial-explain-001".into(),
            account: Some("fixture-a".into()),
            operation: AgentOperation::Diagnostics {
                request: DiagnosticsRequest {
                    account: Some("fixture-a".into()),
                    reference: None,
                    view: None,
                    cycle_id: None,
                    limit: None,
                },
            },
        };
        account_request.validate().unwrap();
        let explained = query::dispatch(&ctx, &account_request)
            .await
            .result
            .unwrap();
        let financial = &explained["storage"]["financial_projection"];
        assert_eq!(financial["owner"], "execution.unified_finance");
        assert!(financial["nav_complete"].is_boolean());
        assert!(financial["checked_at_ms"].as_i64().unwrap() > 0);
        assert_eq!(
            financial["required_max_age_ms"],
            okx_trade_execution::FINANCIAL_SOURCE_MAX_AGE_MS
        );
        assert_eq!(financial["send_permission"], "NOT_GRANTED");
        assert_eq!(
            explained["storage"]["source_coverage"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert_eq!(feed_a.requests.lock().unwrap().clone(), http_a_before.0);
        assert_eq!(
            feed_a.outbound_posts.lock().unwrap().clone(),
            http_a_before.1
        );
        let mut terminated = owner.termination_signal();
        registry.shutdown().await;
        drop(account_b);
        drop(account);
        drop(ctx);
        drop(registry);
        drop(_public);
        drop(owner);
        tokio::time::timeout(Duration::from_secs(5), terminated.wait_for(|done| *done))
            .await
            .unwrap()
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_diagnostics_never_claims_a_remote_risk_summary() {
        let budget = central_budget_not_evaluated();
        assert_eq!(budget["state"], "NOT_EVALUATED");
        assert_eq!(budget["reason_code"], "NO_LOCAL_RISKBOOK_SNAPSHOT");
        assert_eq!(budget["source"], "none");
        assert_eq!(budget["external_calls"], false);
        let result = DiagnosticResult(DiagnosticBody::Default(Box::new(aggregate::default_report(
            "test",
            "OBSERVED",
            "engine",
            vec![],
            false,
            "inspect",
        ))));
        assert_eq!(result.quality(), okx_ipc_contracts::DataQuality::Degraded);
        let wire = result.into_wire().unwrap();
        assert_eq!(wire["quality"], "complete");
        assert_eq!(wire["central_budget"], budget);
    }

    #[test]
    fn operation_projection_reads_are_local_bounded_and_isolated() {
        let a = ProtectionOperationTrace::default();
        let b = ProtectionOperationTrace::default();
        a.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Begin,
        );
        a.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::AdapterInvoked,
        );
        a.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Unproven("PROTECTION_CANCEL_OUTCOME_UNKNOWN".into()),
        );
        let unproven = a.read("intent-a").unwrap();
        assert_eq!(unproven["snapshot"]["durable_state"], "POSTING");
        assert_eq!(
            unproven["snapshot"]["adapter_attempt"],
            "INVOKED_OUTBOUND_UNPROVEN"
        );
        assert_eq!(unproven["snapshot"]["venue_ack"], "NOT_OBSERVED");
        let absent = b.read("intent-a").unwrap();
        assert_eq!(absent["state"], "NOT_OBSERVED");
        assert_eq!(absent["trace_health"]["history_complete"], "UNKNOWN");
        a.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Verified,
        );
        let verified = a.read("cleanup_a").unwrap();
        assert_eq!(verified["snapshot"]["durable_state"], "VERIFIED_CANCELED");
        assert!(verified["snapshot"]["missing_evidence"].is_null());
        let mut samples = Vec::new();
        for _ in 0..1_000 {
            let start = Instant::now();
            assert_eq!(a.read("intent-a").unwrap()["state"], "OBSERVED");
            samples.push(start.elapsed());
        }
        let raw_sample_ns = samples
            .iter()
            .map(|sample| sample.as_nanos())
            .collect::<Vec<_>>();
        samples.sort();
        println!(
            "PROTECTION_PROJECTION_BENCHMARK={}",
            json!({
                "scope": "local_projection_read_only_not_public_dispatch",
                "samples_ns": raw_sample_ns,
                "p95_ns": samples[949].as_nanos(),
                "build": if cfg!(debug_assertions) { "debug" } else { "release" },
                "arch": std::env::consts::ARCH,
                "os": std::env::consts::OS,
                "external_calls": 0,
                "mutations": 0
            })
        );
        assert!(
            samples[949] <= Duration::from_millis(100),
            "1,000 warm local reads must have P95 <=100ms"
        );
    }
    #[test]
    fn repeated_inspect_retains_locally_observed_ack_and_precise_missing_proof() {
        let trace = ProtectionOperationTrace::default();
        trace.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Begin,
        );
        trace.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::AdapterInvoked,
        );
        trace.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Ack,
        );
        trace.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Unproven("PROTECTION_CANCEL_READBACK_STALE".into()),
        );
        let before = trace.read("cleanup_a").unwrap();
        assert_eq!(before["snapshot"]["venue_ack"], "OBSERVED");
        assert_eq!(
            before["snapshot"]["first_unproven_boundary"],
            "POST_ACK_READBACK"
        );
        trace.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Inspect,
        );
        let after = trace.read("cleanup_a").unwrap();
        assert_eq!(after["snapshot"]["venue_ack"], "OBSERVED");
        assert_eq!(
            after["snapshot"]["adapter_attempt"],
            "INVOKED_OUTBOUND_UNPROVEN"
        );
        assert_eq!(
            after["snapshot"]["first_unproven_boundary"],
            "POST_BEGIN_READBACK"
        );
        assert_eq!(
            after["snapshot"]["missing_evidence"],
            "SIGNED_EMPTY_ALGO_AND_FLAT_POSITION"
        );
        assert_eq!(after["trading_side_effects"], false);

        // Without this process' own ACK event, even a persisted BEGIN may
        // have reached the venue: never invent an ACK from the SQL receipt.
        let restarted = ProtectionOperationTrace::default();
        restarted.record(
            "cleanup_a",
            "intent-a",
            "client-a",
            ProtectionTraceEvent::Inspect,
        );
        let unknown = restarted.read("cleanup_a").unwrap();
        assert_eq!(unknown["snapshot"]["venue_ack"], "UNKNOWN_PRIOR_CALL");
        assert_eq!(unknown["snapshot"]["adapter_attempt"], "UNKNOWN_PRIOR_CALL");
    }

    #[test]
    fn diagnostics_operation_variant_roundtrip() {
        let v: DiagnosticsView = serde_json::from_str(r#""operation""#).unwrap();
        assert_eq!(v, DiagnosticsView::Operation);
        assert_eq!(serde_json::to_string(&v).unwrap(), r#""operation""#);
    }

    #[test]
    fn diagnostic_freshness_is_evaluated_at_response_not_before_sql_wait() {
        let sampled_at = 1_000_000_i64;
        assert!(account_snapshot_fresh_at(
            Some(sampled_at),
            sampled_at + 5_000
        ));
        assert!(!account_snapshot_fresh_at(
            Some(sampled_at),
            sampled_at + 5_001
        ));
        assert!(!account_snapshot_fresh_at(Some(sampled_at), sampled_at - 1));
        assert!(!account_snapshot_fresh_at(None, sampled_at));
        // A snapshot can be fresh when a SQL query is enqueued, but old
        // when the same request returns after the owner was blocked.
        assert!(account_snapshot_fresh_at(
            Some(sampled_at),
            sampled_at + 2_000
        ));
        assert!(!account_snapshot_fresh_at(
            Some(sampled_at),
            sampled_at + 7_000
        ));
    }

    #[tokio::test]
    async fn refreshed_snapshot_after_sql_wait_avoids_false_stale_without_weakening_ttl() {
        let published = tokio::sync::RwLock::new(Some(1_000_000_i64));
        let sampled_before_wait = *published.read().await;
        // Finance publishes a newer source while a diagnostic is queued.
        *published.write().await = Some(1_006_000);
        let sampled_after_wait = *published.read().await;
        assert!(!account_snapshot_fresh_at(sampled_before_wait, 1_007_000));
        assert!(account_snapshot_fresh_at(sampled_after_wait, 1_007_000));
        // A genuinely expired source must still fail closed.
        assert!(!account_snapshot_fresh_at(sampled_after_wait, 1_011_001));
    }

    #[test]
    fn distinguish_sql_queue_deadlines_from_real_storage_outages() {
        use okx_trade_execution::StoreError;
        assert_eq!(
            storage_failure_code(&StoreError::Invalid("ACCOUNT_QUEUE_DEADLINE")),
            "ACCOUNT_QUEUE_DEADLINE"
        );
        assert_eq!(
            storage_failure_code(&StoreError::Invalid("ACCOUNT_STORAGE_DEADLINE")),
            "ACCOUNT_STORAGE_DEADLINE"
        );
        assert_eq!(
            storage_failure_code(&StoreError::Invalid("ACCOUNT_STORAGE_BACKPRESSURE")),
            "ACCOUNT_STORAGE_BACKPRESSURE"
        );
        assert_eq!(
            storage_failure_code(&StoreError::Io(std::io::Error::other("disk detail"))),
            "ACCOUNT_STORAGE_UNAVAILABLE"
        );
    }

    #[test]
    fn common_failure_fields_and_no_secret_debug_dump() {
        let r = serde_json::to_value(report(
            "reconciliation",
            "PENDING_EXCHANGE_READBACK",
            "intent:fixture",
            vec!["POSSIBLE_EXPOSURE".into()],
            true,
            "poll the same intent",
        ))
        .unwrap();
        assert_eq!(r["stage"], "reconciliation");
        assert_eq!(r["quality"], "partial");
        assert_eq!(r["retryable"], true);
        assert!(r["as_of_ms"].as_i64().unwrap() > 0);
        assert_eq!(
            safe_code(
                "api secret-key should never be included",
                "SOURCE_UNAVAILABLE"
            ),
            "SOURCE_UNAVAILABLE"
        );
        assert_eq!(
            safe_code("CANDLE_RANGE_INCOMPLETE: detail", "SOURCE_UNAVAILABLE"),
            "CANDLE_RANGE_INCOMPLETE"
        );
    }
}
