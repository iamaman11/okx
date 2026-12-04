//! Typed read-only reports for the four aggregate diagnostic operations.
//! Owner snapshots remain typed until the public JSON response.
use super::{DiagnosticBudget, account_snapshot_fresh_at, safe_code, storage_failure_code};
use crate::{
    accounts::{AccountResources, SourceCaptureHealth},
    finance_trace::Readback,
    finance_window::{FinanceWindowSummary, LatencySummary},
    query::DispatchContext,
    trade_service::DiagnosticAccess,
};
use futures_util::{StreamExt, stream};
use jiff::Timestamp;
use okx_ipc_contracts::trading::DiagnosticsRequest;
use okx_market_runtime::{PrivateConnectionState, PrivateWsStatus};
use okx_trade_execution::{
    StoredIntent,
    account_worker::{
        AccountMaintenanceTimingV1, AccountSqlTimingV1, AccountStorageReadback,
        NativeAccountDiagnosticSnapshot,
    },
};
use serde::Serialize;
#[cfg(test)]
use serde_json::Value;
use std::{
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(test)]
fn wire(report: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(report).map_err(|_| "SERIALIZATION_FAILED".into())
}

#[derive(Serialize)]
pub(super) struct ReportHeader {
    stage: String,
    reason_code: String,
    scope: String,
    blockers: Vec<String>,
    retryable: bool,
    next_action: String,
    as_of_ms: i64,
    quality: &'static str,
}

impl ReportHeader {
    pub(super) fn is_partial(&self) -> bool {
        !self.blockers.is_empty()
    }

    pub(super) fn new(
        stage: &str,
        reason: &str,
        scope: &str,
        blockers: Vec<String>,
        retryable: bool,
        next: &str,
    ) -> Self {
        let quality = if blockers.is_empty() {
            "complete"
        } else {
            "partial"
        };
        Self {
            stage: stage.into(),
            reason_code: reason.into(),
            scope: scope.into(),
            blockers,
            retryable,
            next_action: next.into(),
            as_of_ms: Timestamp::now().as_millisecond(),
            quality,
        }
    }
}

#[derive(Serialize)]
pub(super) struct CentralBudget {
    state: &'static str,
    reason_code: &'static str,
    quality: &'static str,
    source: &'static str,
    external_calls: bool,
}

impl CentralBudget {
    pub(super) fn not_evaluated() -> Self {
        Self {
            state: "NOT_EVALUATED",
            reason_code: "NO_LOCAL_RISKBOOK_SNAPSHOT",
            quality: "partial",
            source: "none",
            external_calls: false,
        }
    }
}

fn diagnostic_only() -> DiagnosticBudget {
    DiagnosticBudget {
        state: "NOT_EVALUATED",
        reason_code: "DIAGNOSTICS_ONLY",
    }
}

/// The observed variant is a concrete owner projection, never arbitrary JSON.
/// Busy is distinct from observed fields with null values.
#[derive(Serialize)]
#[serde(untagged)]
enum Observation<T> {
    Observed(T),
    Busy {
        state: &'static str,
        reason_code: &'static str,
    },
}

impl<T> Observation<T> {
    fn from_option(value: Option<T>, reason_code: &'static str) -> Self {
        match value {
            Some(value) => Self::Observed(value),
            None => Self::Busy {
                state: "NOT_EVALUATED",
                reason_code,
            },
        }
    }
}

#[derive(Serialize)]
struct PrivateObservation {
    connection_state: PrivateConnectionState,
    connection_generation: u64,
    logged_in: bool,
    subscriptions_complete: bool,
    last_inbound_ms: Option<u64>,
    last_error_present: bool,
}

impl From<PrivateWsStatus> for PrivateObservation {
    fn from(status: PrivateWsStatus) -> Self {
        Self {
            connection_state: status.connection_state,
            connection_generation: status.connection_generation,
            logged_in: status.logged_in,
            subscriptions_complete: status.subscriptions_complete,
            last_inbound_ms: status.last_inbound_ms,
            last_error_present: status.last_error.is_some(),
        }
    }
}

#[derive(Serialize)]
struct SourceObservation {
    account_as_of_ms: Option<i64>,
    account_fresh: bool,
}

/// Copy only the published fields, without cloning internal sample history.
#[derive(Serialize)]
struct CaptureObservation {
    last_attempt_ms: Option<i64>,
    last_success_ms: Option<i64>,
    last_failure_ms: Option<i64>,
    reason_code: Option<String>,
    last_capture_duration_ms: Option<u64>,
    last_snapshot_age_at_publish_ms: Option<i64>,
    last_observer_and_cursors_ms: Option<u64>,
    last_history_and_ingest_ms: Option<u64>,
    last_nav_reconciliation_ms: Option<u64>,
    last_nav_sql_queue_wait_ms: Option<u64>,
    last_nav_sql_owner_ms: Option<u64>,
}

impl From<&SourceCaptureHealth> for CaptureObservation {
    fn from(h: &SourceCaptureHealth) -> Self {
        Self {
            last_attempt_ms: h.last_attempt_ms,
            last_success_ms: h.last_success_ms,
            last_failure_ms: h.last_failure_ms,
            reason_code: h.reason_code.clone(),
            last_capture_duration_ms: h.last_capture_duration_ms,
            last_snapshot_age_at_publish_ms: h.last_snapshot_age_at_publish_ms,
            last_observer_and_cursors_ms: h.last_observer_and_cursors_ms,
            last_history_and_ingest_ms: h.last_history_and_ingest_ms,
            last_nav_reconciliation_ms: h.last_nav_reconciliation_ms,
            last_nav_sql_queue_wait_ms: h.last_nav_sql_queue_wait_ms,
            last_nav_sql_owner_ms: h.last_nav_sql_owner_ms,
        }
    }
}

#[derive(Serialize)]
pub(super) struct StorageReport {
    schema: &'static str,
    owner: &'static str,
    account: String,
    state: &'static str,
    quality: &'static str,
    read_only: bool,
    history: &'static str,
    storage: AccountStorageReadback,
    snapshot_age_ms: Option<i64>,
    snapshot_semantics: &'static str,
    source_identity_verified: Option<bool>,
    private_ws: Observation<PrivateObservation>,
    sources: Observation<SourceObservation>,
    source_capture: Observation<CaptureObservation>,
    access: DiagnosticAccess,
    central_budget: CentralBudget,
    next_action: &'static str,
}

/// This operation intentionally exposes a subset of FinanceWindowSummary.
/// The detailed account report retains the complete summary.
#[derive(Serialize)]
struct FinanceAcceptanceWindow {
    state: &'static str,
    samples: usize,
    successes: usize,
    failures: usize,
    source_age_violations: usize,
    tick_gaps: usize,
    source_generation_changes: usize,
    capture_attempt_latency: LatencySummary,
    successful_nav_sql_owner_latency: LatencySummary,
    successful_nav_sql_queue_latency: LatencySummary,
    backup_evidence: &'static str,
}

impl From<FinanceWindowSummary> for FinanceAcceptanceWindow {
    fn from(w: FinanceWindowSummary) -> Self {
        Self {
            state: w.state,
            samples: w.samples,
            successes: w.successes,
            failures: w.failures,
            source_age_violations: w.source_age_violations,
            tick_gaps: w.tick_gaps,
            source_generation_changes: w.source_generation_changes,
            capture_attempt_latency: w.capture_attempt_latency,
            successful_nav_sql_owner_latency: w.successful_nav_sql_owner_latency,
            successful_nav_sql_queue_latency: w.successful_nav_sql_queue_latency,
            backup_evidence: w.backup_evidence,
        }
    }
}

#[derive(Serialize)]
struct OperationalFindings {
    sql_maintenance: AccountMaintenanceTimingV1,
    maintenance_overlap_ids: Vec<u64>,
}

#[derive(Serialize)]
pub(super) struct FinanceReport {
    schema: &'static str,
    quality: &'static str,
    account: String,
    state: &'static str,
    trace: Readback,
    acceptance_window: Observation<FinanceAcceptanceWindow>,
    operational_findings: OperationalFindings,
    current_readiness: DiagnosticBudget,
    central_budget: DiagnosticBudget,
    next_action: &'static str,
}

impl FinanceReport {
    pub(super) fn is_partial(&self) -> bool {
        self.quality == "partial"
    }
}

#[derive(Serialize)]
pub(super) struct DefaultHeader {
    #[serde(flatten)]
    report: ReportHeader,
    central_budget: CentralBudget,
}

fn default_header(
    stage: &str,
    reason: &str,
    scope: &str,
    blockers: Vec<String>,
    retryable: bool,
    next: &str,
) -> DefaultHeader {
    DefaultHeader {
        report: ReportHeader::new(stage, reason, scope, blockers, retryable, next),
        central_budget: CentralBudget::not_evaluated(),
    }
}

pub(super) fn default_report(
    stage: &str,
    reason: &str,
    scope: &str,
    blockers: Vec<String>,
    retryable: bool,
    next: &str,
) -> DefaultReport {
    DefaultReport::Header(default_header(
        stage, reason, scope, blockers, retryable, next,
    ))
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum DefaultReport {
    Header(DefaultHeader),
    SearchIncomplete(SearchIncomplete),
    Aggregate(AggregateReport),
    Account(Box<AccountReport>),
}

#[derive(Serialize)]
struct UnavailableAccount {
    account: String,
    reason_code: String,
}

#[derive(Serialize)]
pub(super) struct SearchIncomplete {
    #[serde(flatten)]
    header: DefaultHeader,
    unavailable_accounts: Vec<UnavailableAccount>,
}

#[derive(Serialize)]
struct AccountRow {
    account: String,
    alias: String,
    source_identity_ready: Option<bool>,
}

#[derive(Serialize)]
pub(super) struct AggregateReport {
    #[serde(flatten)]
    header: DefaultHeader,
    accounts: Vec<AccountRow>,
    returned_accounts: usize,
    total_accounts: usize,
    omitted_accounts: usize,
    unavailable_accounts: Vec<UnavailableAccount>,
}

#[derive(Serialize)]
struct PolicyObservation {
    revision: i64,
    explicit_pause: bool,
    campaign_id: String,
    campaign_limit_usd: String,
    campaign_loss_usd: String,
}

#[derive(Serialize)]
struct StopObservation {
    id: String,
    scope: String,
    reason_code: String,
    latched_at_ms: i64,
}

#[derive(Serialize)]
struct CoverageObservation {
    source: String,
    partition: String,
    state: &'static str,
    watermark: Option<i64>,
    generation: Option<i64>,
    gaps: Option<String>,
}

#[derive(Serialize)]
struct FinancialProjection {
    owner: &'static str,
    quality: &'static str,
    checked_at_ms: i64,
    nav_complete: bool,
    coverage: Option<String>,
    source_as_of_ms: i64,
    source_age_ms: Option<i64>,
    required_max_age_ms: i64,
    send_permission: &'static str,
}

#[derive(Serialize)]
struct AccountStorageFacts {
    policy: PolicyObservation,
    stop_count: u64,
    stops: Vec<StopObservation>,
    sqlite_version: String,
    sqlite_source_id: String,
    database_bytes: Option<u64>,
    wal_bytes: Option<u64>,
    storage_size_reason: &'static str,
    maintenance_error: Option<String>,
    source_coverage: Vec<CoverageObservation>,
    financial_projection: FinancialProjection,
    account_sql_timing: AccountSqlTimingV1,
}

impl AccountStorageFacts {
    fn from_snapshot(
        facts: NativeAccountDiagnosticSnapshot,
        account_sql_timing: AccountSqlTimingV1,
    ) -> Self {
        let policy = facts.policy;
        Self {
            policy: PolicyObservation {
                revision: policy.revision,
                explicit_pause: policy.paused,
                campaign_id: policy.campaign_id,
                campaign_limit_usd: policy.campaign_limit.to_string(),
                campaign_loss_usd: policy.campaign_loss.to_string(),
            },
            stop_count: facts.stop_count,
            stops: facts
                .stops
                .into_iter()
                .map(|stop| StopObservation {
                    id: stop.id,
                    scope: stop.scope,
                    reason_code: safe_code(&stop.reason, "ACCOUNT_STOP"),
                    latched_at_ms: stop.latched_at_ms,
                })
                .collect(),
            sqlite_version: facts.sqlite_version,
            sqlite_source_id: facts.sqlite_source_id,
            database_bytes: None,
            wal_bytes: None,
            storage_size_reason: "NATIVE_FILE_BYTES_NOT_EVALUATED",
            maintenance_error: None,
            source_coverage: facts
                .source_coverage
                .into_iter()
                .map(|(source, partition, cursor)| CoverageObservation {
                    source,
                    partition,
                    state: if cursor.is_some() {
                        "observed"
                    } else {
                        "not_evaluated"
                    },
                    watermark: cursor.as_ref().map(|c| c.watermark),
                    generation: cursor.as_ref().map(|c| c.generation),
                    gaps: cursor
                        .as_ref()
                        .map(|c| c.coverage_gaps.chars().take(256).collect()),
                })
                .collect(),
            financial_projection: FinancialProjection {
                owner: "execution.unified_finance",
                quality: "CURRENT_READ_ONLY_SNAPSHOT_NOT_HISTORICAL_CAUSE",
                checked_at_ms: facts.observed_at_ms,
                nav_complete: facts.financial.nav_complete,
                coverage: facts.nav_coverage,
                source_as_of_ms: facts.financial.source_as_of,
                source_age_ms: facts
                    .observed_at_ms
                    .checked_sub(facts.financial.source_as_of)
                    .filter(|age| *age >= 0 && facts.financial.source_as_of > 0),
                required_max_age_ms: okx_trade_execution::FINANCIAL_SOURCE_MAX_AGE_MS,
                send_permission: "NOT_GRANTED",
            },
            account_sql_timing,
        }
    }
}

#[derive(Serialize)]
struct AccountIdentity {
    key: String,
    alias: String,
}

#[derive(Serialize)]
struct AccountSources {
    identity_generation_verified: bool,
    account_as_of_ms: Option<i64>,
    account_fresh: bool,
    default_ttl_ms: u64,
}

#[derive(Serialize)]
struct IntentObservation {
    intent_id: String,
    client_order_id: String,
    exchange_order_id: Option<String>,
    state: &'static str,
    instrument: String,
    risk_increase: bool,
    policy_revision: i64,
    revision: i64,
    deadline_ms: i64,
    incident: Option<String>,
}

impl From<StoredIntent> for IntentObservation {
    fn from(i: StoredIntent) -> Self {
        Self {
            intent_id: i.intent_id,
            client_order_id: i.client_order_id,
            exchange_order_id: i.exchange_order_id,
            state: i.state.as_str(),
            instrument: i.instrument_id,
            risk_increase: i.risk_increase,
            policy_revision: i.policy_revision,
            revision: i.revision,
            deadline_ms: i.deadline,
            incident: i.incident.as_ref().map(|e| safe_code(e, "INTENT_INCIDENT")),
        }
    }
}

#[derive(Serialize)]
pub(super) struct AccountReport {
    #[serde(flatten)]
    header: DefaultHeader,
    account: AccountIdentity,
    sources: AccountSources,
    private_ws: PrivateObservation,
    finance_window: FinanceWindowSummary,
    source_capture: CaptureObservation,
    storage: AccountStorageFacts,
    access: DiagnosticAccess,
    intent: Option<IntentObservation>,
}

/// Explicit snapshot semantics preserve the existing default detailed SQL view.
/// The snapshot is never used as authority for an operation or account access.
pub(super) async fn storage_diagnostics(
    ctx: &DispatchContext,
    request: &DiagnosticsRequest,
    route: Option<&str>,
) -> Result<StorageReport, String> {
    if request.reference.is_some() || request.cycle_id.is_some() || request.limit.is_some() {
        return Err("INVALID_DIAGNOSTICS_VIEW".into());
    }
    let requested = request
        .account
        .as_deref()
        .or(route)
        .ok_or("ACCOUNT_REQUIRED")?;
    // Registry locks only: no credential lookup, SQL job or source refresh.
    let resources = tokio::time::timeout(
        Duration::from_millis(20),
        ctx.finance.accounts()?.resolve(requested),
    )
    .await
    .map_err(|_| "ACCOUNT_ROUTING_BUSY")?
    .ok_or("ACCOUNT_UNAVAILABLE")?;
    if let Some(route) = route {
        let selected = tokio::time::timeout(
            Duration::from_millis(20),
            ctx.finance.accounts()?.resolve(route),
        )
        .await
        .map_err(|_| "ACCOUNT_ROUTING_BUSY")?
        .ok_or("ACCOUNT_UNAVAILABLE")?;
        if selected.configuration.account_key != resources.configuration.account_key {
            return Err("ACCOUNT_ROUTE_MISMATCH".into());
        }
    }
    let observed = resources.execution.store.diagnostic_storage_snapshot();
    let now = Timestamp::now().as_millisecond();
    let state = resources.private_ws.state();
    let private = state
        .try_read()
        .ok()
        .map(|s| PrivateObservation::from(s.status()));
    let source = resources.latest_snapshot.try_read().ok().map(|s| {
        let time = s
            .as_ref()
            .and_then(|s| jiff::Timestamp::from_str(&s.source_received_at).ok())
            .map(|t| t.as_millisecond());
        SourceObservation {
            account_as_of_ms: time,
            account_fresh: account_snapshot_fresh_at(time, now),
        }
    });
    let health = resources
        .source_capture_health
        .try_read()
        .ok()
        .map(|h| CaptureObservation::from(&*h));
    let age = observed
        .snapshot
        .as_ref()
        .map(|s| now.saturating_sub(s.observed_at_ms).max(0));
    Ok(StorageReport {
        schema: "okx.storage-diagnostics/v1",
        owner: "account_sql",
        account: resources.configuration.account_key.wire(),
        state: observed.state,
        quality: "partial",
        read_only: true,
        history: "UNKNOWN",
        storage: observed,
        snapshot_age_ms: age,
        snapshot_semantics: "last_owner_publication_not_current_sql_read",
        source_identity_verified: resources.diagnostic_source_identity(),
        private_ws: Observation::from_option(private, "PRIVATE_STATE_BUSY"),
        sources: Observation::from_option(source, "SOURCE_SNAPSHOT_BUSY"),
        source_capture: Observation::from_option(health, "HEALTH_BUSY"),
        access: ctx
            .finance
            .trade()?
            .diagnostic_access_now(&resources.configuration.account_key.wire()),
        central_budget: CentralBudget::not_evaluated(),
        next_action: "inspect_snapshot_age_and_refresh_pending",
    })
}

pub(super) async fn finance_diagnostics(
    ctx: &DispatchContext,
    request: &DiagnosticsRequest,
    route: Option<&str>,
) -> Result<FinanceReport, String> {
    if request.reference.is_some() {
        return Err("INVALID_DIAGNOSTICS_VIEW".into());
    }
    let limit = request.limit.unwrap_or(3);
    if !(1..=4).contains(&limit) {
        return Err("INVALID_DIAGNOSTICS_LIMIT".into());
    }
    let requested = request
        .account
        .as_deref()
        .or(route)
        .ok_or("ACCOUNT_REQUIRED")?;
    let resources = ctx
        .finance
        .accounts()?
        .resolve(requested)
        .await
        .ok_or("ACCOUNT_UNAVAILABLE")?;
    if let Some(route) = route {
        let routed = ctx
            .finance
            .accounts()?
            .resolve(route)
            .await
            .ok_or("ACCOUNT_UNAVAILABLE")?;
        if resources.configuration.account_key != routed.configuration.account_key {
            return Err("ACCOUNT_ROUTE_MISMATCH".into());
        }
    }
    let trace = resources
        .finance_trace
        .readback(request.cycle_id, usize::from(limit));
    let state = if trace.state == "NOT_EVALUATED" {
        "NOT_EVALUATED"
    } else if trace.selected_not_found || (trace.active.is_none() && trace.recent.is_empty()) {
        "NOT_PROVEN"
    } else {
        "OBSERVED"
    };
    // Never queue an explain behind a capture writer's health lock.
    // A busy health snapshot is NOT_EVALUATED, not a clean acceptance window.
    let window = resources
        .source_capture_health
        .try_read()
        .ok()
        .map(|health| {
            health
                .finance_window
                .summary(Timestamp::now().as_millisecond())
        });
    let mut maintenance = resources.execution.store.maintenance_timing();
    let now_ms = Timestamp::now().as_millisecond();
    let active_cycle = trace.selected.as_ref().or(trace.active.as_ref());
    let overlap_ids: Vec<_> = active_cycle
        .map(|cycle| {
            let end = cycle.finished_ms.unwrap_or(now_ms);
            maintenance
                .events
                .iter()
                .filter(|event| {
                    event.started_ms <= end
                        && event.finished_ms.unwrap_or(now_ms) >= cycle.started_ms
                })
                .take(8)
                .map(|event| event.id)
                .collect()
        })
        .unwrap_or_default();
    // Correlate across full bounded 10-minute history, then serialize only four events.
    maintenance.events.truncate(4);
    let partial = trace.state != "OBSERVED"
        || trace.selected_not_found
        || trace.selected_details_unavailable
        || window.is_none()
        || maintenance.state != "OBSERVED";
    let next_action = if trace.state == "NOT_EVALUATED" {
        "retry read-only diagnostic; finance trace is busy"
    } else if trace.selected_not_found {
        "cycle not observed; prior process or evicted history remains unknown"
    } else if trace.selected_details_unavailable {
        "inspect retained cycle summary; detailed phases are unavailable"
    } else {
        "inspect measured cycle and failing phase"
    };
    Ok(FinanceReport {
        schema: "okx.finance-diagnostics/v1",
        quality: if partial { "partial" } else { "complete" },
        account: resources.configuration.account_key.wire(),
        state,
        trace,
        acceptance_window: Observation::from_option(
            window.map(FinanceAcceptanceWindow::from),
            "HEALTH_BUSY",
        ),
        operational_findings: OperationalFindings {
            sql_maintenance: maintenance,
            maintenance_overlap_ids: overlap_ids,
        },
        current_readiness: diagnostic_only(),
        central_budget: diagnostic_only(),
        next_action,
    })
}

pub(super) async fn diagnostics_inner(
    ctx: &DispatchContext,
    request: &DiagnosticsRequest,
    account: Option<&str>,
) -> Result<DefaultReport, String> {
    let explicit = request.account.as_deref().or(account);
    if let (Some(body), Some(route)) = (request.account.as_deref(), account) {
        let a = ctx
            .finance
            .accounts()?
            .resolve(body)
            .await
            .ok_or("ACCOUNT_UNAVAILABLE")?;
        let b = ctx
            .finance
            .accounts()?
            .resolve(route)
            .await
            .ok_or("ACCOUNT_UNAVAILABLE")?;
        if a.configuration.account_key != b.configuration.account_key {
            return Err("ACCOUNT_ROUTE_MISMATCH".into());
        }
    }
    if let Some(key) = explicit {
        let Some(resources) = ctx.finance.accounts()?.resolve(key).await else {
            return Ok(default_report(
                "account",
                "ACCOUNT_UNAVAILABLE",
                key,
                vec!["ACCOUNT_UNAVAILABLE".into()],
                true,
                "the Engine retries unavailable account sources; inspect account status",
            ));
        };
        return account_diagnostics(ctx, resources, request.reference.clone()).await;
    }
    let configurations = ctx.finance.accounts()?.list().await;
    let total = configurations.len();
    if let Some(reference) = &request.reference {
        if total > 8 {
            return Ok(default_report(
                "routing",
                "ACCOUNT_REQUIRED_FOR_BOUNDED_SEARCH",
                "engine",
                vec!["MORE_THAN_EIGHT_ACCOUNTS".into()],
                false,
                "supply an explicit account alias or key",
            ));
        }
        let mut found = Vec::new();
        let mut incomplete = Vec::new();
        let reference = reference.clone();
        let accounts = ctx.finance.accounts()?;
        let matches = stream::iter(configurations.into_iter().map(|config| {
            let reference = reference.clone();
            async move {
                let key = config.account_key.wire();
                let Some(r) = accounts.resolve(&key).await else {
                    return (key, None, Some(String::from("ACCOUNT_UNAVAILABLE")));
                };
                let query = reference.clone();
                let lookup = match crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::Reference(query),
                ) {
                    Ok(lookup) => lookup,
                    Err(_) => return (key, None, Some(String::from("INVALID_INTENT_REFERENCE"))),
                };
                match r
                    .execution
                    .store
                    .lookup_intent(Instant::now() + Duration::from_secs(3), lookup)
                    .await
                {
                    Ok(Some(_)) => (key, Some(r), None),
                    Ok(None) => (key, None, None),
                    Err(_) => (key, None, Some(String::from("ACCOUNT_STORAGE_UNAVAILABLE"))),
                }
            }
        }))
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
        for (key, resource, error) in matches {
            if let Some(r) = resource {
                found.push(r)
            }
            if let Some(code) = error {
                incomplete.push(UnavailableAccount {
                    account: key,
                    reason_code: code,
                });
            }
        }
        if found.len() > 1 {
            return Ok(default_report(
                "routing",
                "REFERENCE_AMBIGUOUS",
                "engine",
                vec!["REFERENCE_MATCHES_MULTIPLE_ACCOUNTS".into()],
                false,
                "supply the account explicitly; no selected-account fallback is used",
            ));
        }
        if !incomplete.is_empty() {
            return Ok(DefaultReport::SearchIncomplete(SearchIncomplete {
                header: default_header(
                    "routing",
                    "REFERENCE_SEARCH_INCOMPLETE",
                    "engine",
                    vec!["ACCOUNT_SEARCH_UNAVAILABLE".into()],
                    true,
                    "supply an explicit account or wait for account storage recovery",
                ),
                unavailable_accounts: incomplete,
            }));
        }
        return match found.pop() {
            Some(resource) => account_diagnostics(ctx, resource, Some(reference)).await,
            None => Ok(default_report(
                "routing",
                "REFERENCE_NOT_FOUND",
                "engine",
                vec!["REFERENCE_NOT_FOUND".into()],
                false,
                "check the reference and supply an account when appropriate",
            )),
        };
    }
    let mut rows = Vec::new();
    for c in configurations.into_iter().take(8) {
        let key = c.account_key.wire();
        let ready = match ctx.finance.accounts()?.resolve(&key).await {
            Some(a) => Some(a.source_identity_ready().await),
            None => None,
        };
        rows.push(AccountRow {
            account: key,
            alias: c.alias,
            source_identity_ready: ready,
        });
    }
    let failures = ctx.finance.accounts()?.failures().await;
    let header = default_header(
        "engine",
        "OBSERVED",
        "engine",
        if failures.is_empty() {
            vec![]
        } else {
            vec!["ACCOUNTS_UNAVAILABLE".into()]
        },
        !failures.is_empty(),
        "use an account, intent/client/exchange reference, or research job ID for details",
    );
    let returned_accounts = rows.len();
    Ok(DefaultReport::Aggregate(AggregateReport {
        header,
        accounts: rows,
        returned_accounts,
        total_accounts: total,
        omitted_accounts: total.saturating_sub(returned_accounts),
        unavailable_accounts: failures
            .keys()
            .take(8)
            .map(|key| UnavailableAccount {
                account: key.clone(),
                reason_code: "ACCOUNT_UNAVAILABLE".into(),
            })
            .collect(),
    }))
}
async fn account_diagnostics(
    ctx: &DispatchContext,
    resources: Arc<AccountResources>,
    reference: Option<String>,
) -> Result<DefaultReport, String> {
    let key = resources.configuration.account_key.wire();
    let lookup_reference = reference.clone();
    let (owner, account) = resources.execution.store.scope();
    let until = Instant::now() + Duration::from_millis(250);
    let facts = tokio::time::timeout_at(
        until.into(),
        owner.account_diagnostic_snapshot(until, account.to_owned(), lookup_reference),
    )
    .await
    .unwrap_or(Err(okx_trade_execution::StoreError::Invalid(
        "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT",
    )));
    let mut facts = match facts {
        Ok(f) => f,
        Err(error) => {
            let reason = storage_failure_code(&error);
            return Ok(default_report(
                "storage",
                &reason,
                &key,
                vec![reason.clone()],
                true,
                "the Engine retries safe storage reads; do not reinitialize an existing account",
            ));
        }
    };
    // A successful capture may publish a new snapshot while this diagnostic
    // awaits the SQL owner. Read the current source AND identity after that
    // await, otherwise a stale pre-wait clone can falsely block readiness.
    // Keep the 5000ms fail-closed gate for genuinely expired evidence.
    let identity_ready = resources.source_identity_ready().await;
    let source_as_of = resources
        .latest_snapshot
        .read()
        .await
        .as_ref()
        .and_then(|s| jiff::Timestamp::from_str(&s.source_received_at).ok())
        .map(|d| d.as_millisecond());
    let fresh = account_snapshot_fresh_at(source_as_of, Timestamp::now().as_millisecond());
    let mut blockers = Vec::new();
    if !identity_ready || !fresh {
        blockers.push("WAITING_ACCOUNT_EVIDENCE".into());
    }
    if facts.policy.paused {
        blockers.push("USER_PAUSED".into());
    }
    if facts.stop_count > 0 {
        blockers.push("ACCOUNT_STOP".into());
    }
    if !facts.financial.nav_complete {
        blockers.push("FINANCIAL_SOURCE_INCOMPLETE".into());
    }
    // NativeAccountDiagnosticSnapshot does not observe maintenance errors.
    // Preserve the explicit null field, never infer a maintenance failure from absence.
    let (stage, reason, retry, next) = if let Some(i) = &facts.intent {
        match i.state {
            okx_trade_execution::IntentState::Posting
            | okx_trade_execution::IntentState::Unknown => (
                "reconciliation",
                "PENDING_EXCHANGE_READBACK",
                true,
                "the Engine reconciles this client order ID; never resubmit an unknown outcome",
            ),
            _ if i.incident.is_some() => (
                "protection",
                "INTENT_INCIDENT",
                true,
                "the Engine maintains or reconciles protection; new risk remains constrained",
            ),
            _ if i.state.terminal() => (
                "intent",
                "TERMINAL_OUTCOME",
                false,
                "inspect the final intent state and attributed financial history",
            ),
            _ => (
                "intent",
                "INTENT_OBSERVED",
                true,
                "poll the same intent reference; retain its idempotency key",
            ),
        }
    } else if reference.is_some() {
        (
            "routing",
            "REFERENCE_NOT_FOUND",
            false,
            "verify the reference for this explicit account",
        )
    } else if !blockers.is_empty() {
        (
            "account",
            "ACCOUNT_READINESS_BLOCKERS",
            true,
            "sources recover automatically; an explicit user pause requires one resume command",
        )
    } else {
        (
            "account",
            "OBSERVED",
            false,
            "no diagnostic action required",
        )
    };
    if matches!(
        reason,
        "PENDING_EXCHANGE_READBACK" | "INTENT_INCIDENT" | "REFERENCE_NOT_FOUND"
    ) {
        blockers.push(reason.into());
    }
    let header = default_header(stage, reason, &key, blockers, retry, next);
    let private_ws = PrivateObservation::from(resources.private_ws.status().await);
    // Keep the existing observation and lock order. Copy only published
    // capture fields, not the bounded finance window's internal sample history.
    let capture_health = resources.source_capture_health.read().await;
    let finance_window = capture_health
        .finance_window
        .summary(Timestamp::now().as_millisecond());
    let source_capture = CaptureObservation::from(&*capture_health);
    drop(capture_health);
    let intent = facts.intent.take().map(IntentObservation::from);
    let storage = AccountStorageFacts::from_snapshot(facts, resources.execution.store.sql_timing());
    let access = ctx.finance.trade()?.diagnostic_access_typed(&key).await;
    Ok(DefaultReport::Account(Box::new(AccountReport {
        header,
        account: AccountIdentity {
            key,
            alias: resources.configuration.alias.clone(),
        },
        sources: AccountSources {
            identity_generation_verified: identity_ready,
            account_as_of_ms: source_as_of,
            account_fresh: fresh,
            default_ttl_ms: 5000,
        },
        private_ws,
        finance_window,
        source_capture,
        storage,
        access,
        intent,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn busy_is_not_a_null_observation() {
        let busy = Observation::<SourceObservation>::from_option(None, "SOURCE_SNAPSHOT_BUSY");
        assert_eq!(
            wire(busy).unwrap(),
            json!({"state":"NOT_EVALUATED","reason_code":"SOURCE_SNAPSHOT_BUSY"})
        );
        let observed = Observation::Observed(SourceObservation {
            account_as_of_ms: None,
            account_fresh: false,
        });
        assert_eq!(
            wire(observed).unwrap(),
            json!({"account_as_of_ms":null,"account_fresh":false})
        );
    }

    #[test]
    fn capture_projection_preserves_owner_wire() {
        let health = SourceCaptureHealth {
            last_attempt_ms: Some(12),
            reason_code: Some("FIXTURE".into()),
            ..Default::default()
        };
        assert_eq!(
            wire(CaptureObservation::from(&health)).unwrap(),
            wire(&health).unwrap()
        );
    }

    #[test]
    fn aggregate_preserves_explicit_null_and_unavailable_rows() {
        let report = DefaultReport::Aggregate(AggregateReport {
            header: default_header(
                "engine",
                "OBSERVED",
                "engine",
                vec!["ACCOUNTS_UNAVAILABLE".into()],
                true,
                "inspect",
            ),
            accounts: vec![AccountRow {
                account: "account-a".into(),
                alias: "a".into(),
                source_identity_ready: None,
            }],
            returned_accounts: 1,
            total_accounts: 2,
            omitted_accounts: 1,
            unavailable_accounts: vec![UnavailableAccount {
                account: "account-b".into(),
                reason_code: "ACCOUNT_UNAVAILABLE".into(),
            }],
        });
        let value = wire(report).unwrap();
        assert_eq!(value["quality"], "partial");
        assert_eq!(value["central_budget"]["external_calls"], false);
        assert_eq!(
            value["accounts"],
            json!([{"account":"account-a","alias":"a","source_identity_ready":null}])
        );
        assert_eq!(
            value["unavailable_accounts"],
            json!([{"account":"account-b","reason_code":"ACCOUNT_UNAVAILABLE"}])
        );
        assert_eq!(value["omitted_accounts"], 1);
        assert!(value.get("intent").is_none());
    }
}
