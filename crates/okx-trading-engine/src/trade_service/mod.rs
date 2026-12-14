//! Native one-command orchestrator. SQL commits precede every exchange mutation.
use crate::{
    accounts::{AccountResources, AccountRuntimeRegistry},
    risk_bridge::NativeRiskClient,
};
use jiff::Timestamp;
use okx_ipc_contracts::{
    account_governance::{AccountControl, CentralGovernanceSnapshot},
    risk_authority::*,
    trading::*,
};
use okx_market_runtime::PublicWsHandle;
use okx_trade_execution::{
    CentralReceipt, Decision, IntentPlan, IntentState, NewIntent, StoredIntent, StrategyInstance,
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, RwLock};
mod admission_source;
mod cash_spot;
mod census;
mod entry_budget;
pub(crate) use admission_source::{ProducedPost, ProducedReserve};
mod entry_settlement;
mod entry_source_failure;
mod execute;

// Only the recorded positive interleaving test uses this boundary. It pauses
// before new authenticated observations, never while a shared source lock is
// held or after a source timestamp has been sampled.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RecordedPostHeldGate {
    pub(crate) entered: tokio::sync::Notify,
    pub(crate) release: tokio::sync::Notify,
    entered_once: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl RecordedPostHeldGate {
    async fn before_observation(&self, until: Instant) -> Result<(), String> {
        if self
            .entered_once
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return Ok(());
        }
        self.entered.notify_one();
        tokio::time::timeout_at(until.into(), self.release.notified())
            .await
            .map_err(|_| "COMMAND_EXPIRED".to_owned())
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static RECORDED_POST_HELD_GATE: Arc<RecordedPostHeldGate>;
}

mod opening_source;
pub(crate) use opening_source::ProducedOpening;
mod order_terms;
mod plan;
mod protection_cleanup;
mod protection_resize;
mod reconcile;
mod recovery;
mod strategies;
pub(crate) use strategies::StrategyResult;
mod strategy_plan;
mod strategy_signal;
mod submission;
mod terminal_release;
mod terminal_release_trace;
pub(crate) use terminal_release_trace::{TerminalReleaseRead, TerminalReleaseTrace};
mod unsent_release;

// The existing governance lock owns delivery state as well as the frame.
// A confirmed policy receipt is not a reservation or venue-send grant.
enum GovernanceState {
    Unavailable,
    Observed(CentralGovernanceSnapshot),
    Applied(CentralGovernanceSnapshot),
}
impl GovernanceState {
    fn snapshot(&self) -> Option<&CentralGovernanceSnapshot> {
        match self {
            Self::Unavailable => None,
            Self::Observed(snapshot) | Self::Applied(snapshot) => Some(snapshot),
        }
    }

    fn applied(&self) -> bool {
        matches!(self, Self::Applied(_))
    }

    fn same_applied_content(&self, snapshot: &CentralGovernanceSnapshot) -> bool {
        matches!(self, Self::Applied(current) if current.state == snapshot.state)
    }
}

pub struct TradeService {
    accounts: Arc<AccountRuntimeRegistry>,
    public_ws: PublicWsHandle,
    risk: NativeRiskClient,
    #[cfg(test)]
    recorded_cash_submission: bool,
    governance: RwLock<GovernanceState>,
    live_source: RwLock<Option<okx_market_runtime::live_source::LiveCandleSource>>,
    /// Non-authoritative polling schedule only; SQLite and RiskBook retain
    /// all decision, reservation, order, and financial state.
    recovery_schedule: Mutex<RecoverySchedule>,
    /// Read-only, bounded observations of the current process's live turns.
    /// Financial decisions and durable receipts remain exclusively in SQL.
    strategy_observations: Mutex<HashMap<(String, String), StrategyTurnObservation>>,
}

struct StrategyTurnObservation {
    policy_revision: i64,
    last_attempt_ms: i64,
    last_success_ms: Option<i64>,
    last_turn_ok: bool,
    last_failure_reason: Option<String>,
    last_failure_kind: Option<StrategyFailureKind>,
    last_failure_ms: Option<i64>,
    next_log_at: Instant,
}

#[derive(Default)]
struct RecoverySchedule {
    pages: HashMap<String, usize>,
    attempts: HashMap<(String, String), RecoveryAttempt>,
}
struct RecoveryAttempt {
    count: u8,
    due: Instant,
    incident_emitted: bool,
}
const RECOVERY_DELAYS_SECONDS: [u64; 6] = [1, 2, 4, 8, 16, 30];
// One maintenance turn reads at most 16 native intents per account.
// The SQL API itself supports bounded pages up to 100, without full scans.
const RECOVERY_BATCH: usize = 16;
impl RecoverySchedule {
    fn page(&self, account: &str) -> usize {
        *self.pages.get(account).unwrap_or(&0)
    }

    fn advance_page(&mut self, account: &str, offset: usize, len: usize) {
        self.pages.insert(
            account.to_owned(),
            if len == RECOVERY_BATCH && offset < 100_000 - RECOVERY_BATCH {
                offset + RECOVERY_BATCH
            } else {
                0
            },
        );
    }

    fn due(&mut self, account: &str, intent: &str, clock: Instant) -> bool {
        let key = (account.to_owned(), intent.to_owned());
        // Scheduling metadata is bounded; a pruned entry only causes an
        // earlier safe readback, never another risk grant or venue POST.
        if self.attempts.len() >= 16_384 && !self.attempts.contains_key(&key) {
            self.attempts.retain(|_, value| value.due > clock);
            if self.attempts.len() >= 16_384 {
                self.attempts.clear();
            }
        }
        let attempt = self.attempts.entry(key).or_insert(RecoveryAttempt {
            count: 0,
            due: clock,
            incident_emitted: false,
        });
        if clock < attempt.due {
            return false;
        }
        let seconds = RECOVERY_DELAYS_SECONDS[usize::from(attempt.count.min(5))];
        // Stable bounded jitter distributes same-second account recovery
        // across workers without requiring a new RNG or a persistence layer.
        let key_digest = Sha256::digest(format!("{account}:{intent}").as_bytes());
        let jitter_ms = u64::from(key_digest[0]) % 251;
        attempt.due = clock + Duration::from_millis(seconds * 1_000 + jitter_ms);
        attempt.count = attempt.count.saturating_add(1);
        true
    }

    fn observe_campaign_opening(&mut self, campaign: &str, result: &Result<(), String>) {
        // The next original source capture may complete a normal pending
        // window. Exponential backoff is for failures, not a moving frontier.
        // This changes scheduling only: every turn must prove fresh SQL
        // coverage and identity before it can install or refresh readiness.
        if result.is_ok()
            || matches!(result, Err(reason) if reason == "ENTRY_BASELINE_CAPTURE_PENDING")
        {
            self.finish("campaign-opening", campaign);
        }
    }

    fn finish(&mut self, account: &str, intent: &str) {
        self.attempts
            .remove(&(account.to_owned(), intent.to_owned()));
    }

    fn overdue_incident(
        &mut self,
        account: &str,
        intent: &str,
        deadline_ms: i64,
        now_ms: i64,
    ) -> bool {
        if now_ms.saturating_sub(deadline_ms) < 30_000 {
            return false;
        }
        let Some(attempt) = self
            .attempts
            .get_mut(&(account.to_owned(), intent.to_owned()))
        else {
            return false;
        };
        if attempt.incident_emitted {
            return false;
        }
        attempt.incident_emitted = true;
        true
    }
}
#[cfg(test)]
mod recovery_schedule_tests {
    use super::*;
    #[test]
    fn pending_campaign_capture_keeps_next_turn_due_but_failures_back_off() {
        let mut schedule = RecoverySchedule::default();
        let start = Instant::now();
        let campaign = "campaign";
        for turn in 0..8 {
            let at = start + Duration::from_secs(turn);
            assert!(schedule.due("campaign-opening", campaign, at));
            schedule
                .observe_campaign_opening(campaign, &Err("ENTRY_BASELINE_CAPTURE_PENDING".into()));
        }

        let at = start + Duration::from_secs(8);
        assert!(schedule.due("campaign-opening", campaign, at));
        schedule.observe_campaign_opening(
            campaign,
            &Err("ENTRY_OPENING_FINANCE_PROVENANCE_UNSEALED".into()),
        );
        assert!(!schedule.due("campaign-opening", campaign, at));
        let next = at + Duration::from_secs(2);
        assert!(schedule.due("campaign-opening", campaign, next));
        schedule.observe_campaign_opening(campaign, &Ok(()));
        assert!(schedule.due("campaign-opening", campaign, next));
    }

    #[test]
    fn bounded_exponential_backoff_and_one_incident() {
        let mut r = RecoverySchedule::default();
        let start = Instant::now();
        assert!(r.due("account", "intent", start));
        assert!(!r.due("account", "intent", start));
        let mut tick = start;
        for seconds in RECOVERY_DELAYS_SECONDS {
            tick += Duration::from_millis(seconds * 1_000 + 251);
            assert!(r.due("account", "intent", tick));
        }
        assert!(!r.overdue_incident("account", "intent", 50_000, 79_999));
        assert!(r.overdue_incident("account", "intent", 50_000, 80_000));
        assert!(!r.overdue_incident("account", "intent", 50_000, 90_000));
        r.advance_page("account", 0, RECOVERY_BATCH);
        assert_eq!(r.page("account"), RECOVERY_BATCH);
        r.advance_page("account", RECOVERY_BATCH, 3);
        assert_eq!(r.page("account"), 0);
        r.finish("account", "intent");
        assert!(r.due("account", "intent", tick));
    }
}
fn now() -> i64 {
    Timestamp::now().as_millisecond()
}
fn digest(v: &impl serde::Serialize) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).map_err(err)?)
    ))
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn dec(v: &str) -> Result<Decimal, String> {
    Decimal::from_str(v).map_err(|_| "INVALID_EXACT_DECIMAL".into())
}
fn exact(v: Decimal) -> String {
    v.normalize().to_string()
}
/// Shared RiskCommand construction; never clone authentication/fencing rules.
pub(super) fn build_risk_command(
    state: &CentralGovernanceSnapshot,
    id: String,
    action: RiskCommandAction,
) -> RiskCommand {
    RiskCommand {
        schema: RISK_COMMAND_SCHEMA_V1.into(),
        command_id: id,
        installation_id: state.state.installation_id.clone(),
        action,
    }
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
#[derive(Serialize)]
struct CompletedTradeReadback<T: Serialize> {
    status: &'static str,
    as_of_ms: i64,
    data: T,
    quality: UnevaluatedQuality,
    warnings: [&'static str; 0],
}

#[derive(Serialize)]
struct UnevaluatedQuality {
    state: &'static str,
}

#[derive(Serialize)]
struct UnknownTradeReadback {
    status: &'static str,
    intent_id: String,
    reason_code: String,
    scope: &'static str,
    retryable: bool,
    next_action: &'static str,
    as_of_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    unsent_resolution: Option<UnsentResolutionReadback>,
}

#[derive(Serialize)]
struct UnsentResolutionReadback {
    state: &'static str,
    reason_code: String,
    send_permission: &'static str,
}

/// Closed native outcome of a mutating Trade command or its Status readback.
/// Nested protective actions carry the same outcome, never an opaque JSON
/// map. The larger variant payloads are boxed by their owning modules.
#[derive(Serialize)]
#[serde(untagged)]
enum TradeOutcome {
    Execute(execute::ExecuteOutcome),
    Status(reconcile::status::StatusOutcome),
    Unknown(UnknownTradeReadback),
}

impl std::fmt::Debug for TradeOutcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Execute(_) => "TradeOutcome::Execute",
            Self::Status(_) => "TradeOutcome::Status",
            Self::Unknown(_) => "TradeOutcome::Unknown",
        })
    }
}

/// A closed classification at the strategy boundary. A financial rejection
/// requires a typed owner receipt; an opaque dispatch error is not proof of
/// no-send. This is diagnostic only and never grants another POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(in crate::trade_service) enum StrategyFailureKind {
    Error,
    Unknown,
    RiskRejected,
    LocalRejected,
    ExchangeRejected,
    ReconciliationPending,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::trade_service) struct StrategyTurnFailure {
    kind: StrategyFailureKind,
    reason: String,
}

impl StrategyTurnFailure {
    fn new(kind: StrategyFailureKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
        }
    }

    fn unknown_dispatch(reason: String) -> Self {
        Self::new(StrategyFailureKind::Unknown, reason)
    }
}

impl From<String> for StrategyTurnFailure {
    fn from(reason: String) -> Self {
        Self::new(StrategyFailureKind::Error, reason)
    }
}

impl From<&str> for StrategyTurnFailure {
    fn from(reason: &str) -> Self {
        Self::new(StrategyFailureKind::Error, reason)
    }
}

/// Shared finite no-send origin for both Execute and replayed Status.
#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(in crate::trade_service) enum RejectionOrigin {
    Central,
    Local,
}

impl RejectionOrigin {
    fn strategy_failure(&self) -> StrategyTurnFailure {
        let (kind, reason) = match self {
            Self::Central => (
                StrategyFailureKind::RiskRejected,
                "STRATEGY_CENTRAL_REJECTED",
            ),
            Self::Local => (
                StrategyFailureKind::LocalRejected,
                "STRATEGY_LOCAL_REJECTED",
            ),
        };
        StrategyTurnFailure::new(kind, reason)
    }
}

impl TradeOutcome {
    // A transport-level Ok is not proof of financial completion. This is
    // an observation only: SQL and the recovery lane own all durable effects.
    fn require_strategy_dispatch_completion(&self) -> Result<(), StrategyTurnFailure> {
        match self {
            Self::Unknown(_) => Err(StrategyTurnFailure::new(
                StrategyFailureKind::Unknown,
                "STRATEGY_DISPATCH_UNKNOWN",
            )),
            Self::Execute(outcome) => outcome.require_strategy_dispatch_completion(),
            Self::Status(outcome) => outcome.require_strategy_dispatch_completion(),
        }
    }

    fn is_partial(&self) -> bool {
        match self {
            Self::Unknown(_) => true,
            Self::Execute(outcome) => outcome.is_partial(),
            Self::Status(outcome) => outcome.is_partial(),
        }
    }

    #[cfg(test)]
    fn into_wire(self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(err)
    }
}

fn completed_readback<T: Serialize>(data: T) -> CompletedTradeReadback<T> {
    CompletedTradeReadback {
        status: "completed",
        as_of_ms: now(),
        data,
        quality: UnevaluatedQuality {
            state: "not_evaluated",
        },
        warnings: [],
    }
}

#[cfg(test)]
fn completed_checked(data: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(completed_readback(data)).map_err(err)
}

fn uncertain(intent: &str, reason: &str) -> TradeOutcome {
    TradeOutcome::Unknown(unknown_trade_readback(intent, reason))
}

fn unknown_trade_readback(intent: &str, reason: &str) -> UnknownTradeReadback {
    UnknownTradeReadback {
        status: "unknown",
        intent_id: intent.to_owned(),
        reason_code: reason.to_owned(),
        scope: "intent",
        retryable: false,
        next_action: "trade.status",
        as_of_ms: now(),
        unsent_resolution: None,
    }
}

fn uncertain_with_unproved_unsent_resolution(
    intent: &str,
    reason: &str,
    resolution_reason: &str,
) -> TradeOutcome {
    let mut readback = unknown_trade_readback(intent, reason);
    readback.unsent_resolution = Some(UnsentResolutionReadback {
        state: "NOT_PROVEN",
        reason_code: resolution_reason.to_owned(),
        send_permission: "NOT_GRANTED",
    });
    TradeOutcome::Unknown(readback)
}

/// A finite SQL-policy readback. The unavailable variant intentionally omits
/// observed SQL fields rather than synthesizing a revision or campaign.
#[derive(Serialize)]
#[serde(untagged)]
enum SqlPolicyReceipt {
    Observed {
        schema: &'static str,
        source: &'static str,
        revision: i64,
        paused: bool,
        campaign_id: String,
        campaign_limit_usd: String,
        matches_governance: bool,
        state: &'static str,
    },
    Unavailable {
        schema: &'static str,
        source: &'static str,
        state: &'static str,
        reason_code: &'static str,
        matches_governance: bool,
    },
}

impl SqlPolicyReceipt {
    fn matches_governance(&self) -> bool {
        matches!(
            self,
            Self::Observed {
                matches_governance: true,
                ..
            }
        )
    }

    fn unavailable() -> Self {
        Self::Unavailable {
            schema: "okx.native-policy-sql-receipt/v1",
            source: "account_sql",
            state: "unavailable",
            reason_code: "NATIVE_SQL_POLICY_UNAVAILABLE",
            matches_governance: false,
        }
    }
}

/// Internal status keeps the policy decision typed; existing diagnostics still
/// serialize the exact versioned JSON shape at the public response boundary.
#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum DiagnosticAccess {
    Configured {
        state: &'static str,
        enabled: bool,
        explicit_pause: bool,
        policy_revision: u64,
        revision: u64,
        limits: Box<okx_ipc_contracts::account_governance::AccountLimits>,
        issued_at_ms: u64,
        session_generation: u64,
    },
    NotEvaluated {
        state: &'static str,
        reason_code: &'static str,
    },
    Busy {
        state: &'static str,
        reason_code: &'static str,
        quality: &'static str,
    },
}

impl DiagnosticAccess {
    fn allows_preflight_access(&self) -> bool {
        matches!(
            self,
            Self::Configured {
                enabled: true,
                explicit_pause: false,
                ..
            }
        )
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum ExecutorConfigReadback {
    Observed {
        state: &'static str,
        source: &'static str,
        as_of_ms: i64,
        read: bool,
        trade: bool,
        withdraw: bool,
        uid_match: bool,
    },
    Unavailable {
        state: &'static str,
        source: &'static str,
        reason_code: &'static str,
    },
}

impl ExecutorConfigReadback {
    fn verified(&self) -> bool {
        matches!(
            self,
            Self::Observed {
                state: "verified",
                ..
            }
        )
    }
}

#[derive(Serialize)]
struct CapabilitiesObserverReadback {
    source: &'static str,
    permissions: Option<Vec<String>>,
    source_received_at: Option<String>,
}

#[derive(Serialize)]
struct CapabilitiesReadback {
    schema: &'static str,
    account: String,
    order_types: [&'static str; 5],
    operations: [&'static str; 5],
    protection: [&'static str; 2],
    account_level: Option<String>,
    position_mode: Option<String>,
    api_key_permissions: Option<Vec<String>>,
    observer: CapabilitiesObserverReadback,
    executor: ExecutorConfigReadback,
    account_source_received_at: Option<String>,
    account_source_fresh: bool,
    governance: DiagnosticAccess,
    native_sql_policy: SqlPolicyReceipt,
    quality: &'static str,
    admission_state: &'static str,
    ready_for_post: bool,
    reason_code: &'static str,
}

#[derive(Serialize)]
struct PreflightReadback {
    schema: &'static str,
    account: String,
    state: &'static str,
    ready_for_new_risk: bool,
    reason_code: &'static str,
    blockers: Vec<&'static str>,
    account_source_fresh: bool,
    identity_verified: bool,
    financial_risk: okx_trade_execution::FinancialRisk,
    stops: usize,
    central_budget: Option<RiskBudgetSnapshot>,
    side_effects: &'static str,
    quality: &'static str,
}

/// Preview observations are finite and non-authoritative; a typed readback
/// cannot be mistaken for an admission or permission to send a venue order.
#[derive(Serialize)]
struct PreviewEntryCostsReadback {
    price_bound_usdt: String,
    notional_usdt: String,
    entry_fee_usdt: String,
    entry_total_usdt: String,
    entry_total_usd: String,
    usd_per_usdt: String,
    admission_fx_snapshot_state: &'static str,
    entry_total_usd_basis: &'static str,
    fee_rate: String,
    fee_model_currency: &'static str,
    actual_fee_settlement_currency: Option<&'static str>,
    actual_fee_settlement_currency_state: &'static str,
    fee_rounding: &'static str,
    entry_cap_usd: Option<String>,
    account_entry_cap_usd: Option<String>,
    price_enforcement: &'static str,
    remaining_cap_for_unproven_costs_usd: Option<String>,
    all_in_entry_cost_proven: bool,
    entry_budget_upper_reporting: Option<String>,
    entry_cost_proof_schema: &'static str,
    entry_cost_reason_codes: Vec<&'static str>,
    other_costs: &'static str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum PreviewCensusReadback {
    Verified {
        state: &'static str,
        source: &'static str,
        generated_at_ms: u64,
        complete: bool,
    },
    Blocked {
        state: &'static str,
        reason_code: String,
    },
    NotEvaluated {
        state: &'static str,
    },
}

#[derive(Serialize)]
struct PreviewExposureReadback {
    source: &'static str,
    state: &'static str,
    source_received_at: String,
    nonzero_positions: usize,
    pending_ordinary_orders: usize,
    pending_algo_orders: Option<usize>,
    unknown_intents: Option<usize>,
    flat_verified: bool,
    reason_code: &'static str,
}

#[derive(Serialize)]
struct PreviewFinancialAdmissionReadback {
    state: &'static str,
    reason_code: Option<&'static str>,
    ready_for_post: bool,
    instance_nav_complete: Option<bool>,
    capital_scope: &'static str,
}

#[derive(Serialize)]
struct PreviewOperationReadback {
    plan: IntentPlan,
    entry_costs: Option<PreviewEntryCostsReadback>,
    access: bool,
    policy_revision: u64,
    admission: &'static str,
    side_effects: &'static str,
    census: PreviewCensusReadback,
    account_exposure: PreviewExposureReadback,
    financial_admission: PreviewFinancialAdmissionReadback,
}
/// Operation-owned result carried to the IPC boundary, including the original
/// observation and any financial uncertainty. No erased JSON variant.
#[derive(Serialize)]
#[serde(untagged)]
enum TradeResultBody {
    Capabilities(Box<CapabilitiesReadback>),
    Preflight(Box<PreflightReadback>),
    Preview(Box<CompletedTradeReadback<PreviewOperationReadback>>),
    CashSpotPreview(Box<CompletedTradeReadback<cash_spot::CashSpotPreview>>),
    Outcome(Box<TradeOutcome>),
}

#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct TradeResult(TradeResultBody);

impl TradeResult {
    pub(crate) fn quality(&self) -> okx_ipc_contracts::DataQuality {
        use okx_ipc_contracts::DataQuality;
        let partial = match &self.0 {
            TradeResultBody::Capabilities(value) => {
                !value.account_source_fresh
                    || !value.native_sql_policy.matches_governance()
                    || !value.executor.verified()
                    || matches!(&value.governance, DiagnosticAccess::Busy { .. })
            }
            TradeResultBody::Preflight(_)
            | TradeResultBody::Preview(_)
            | TradeResultBody::CashSpotPreview(_) => true,
            TradeResultBody::Outcome(value) => value.is_partial(),
        };
        if partial {
            DataQuality::Degraded
        } else {
            DataQuality::Fresh
        }
    }

    fn from_outcome(value: TradeOutcome) -> Self {
        Self(TradeResultBody::Outcome(Box::new(value)))
    }
}

/// Observational context supplied by the public dispatcher.
#[derive(Clone, Copy)]
pub(crate) struct TradeInvocation<'a> {
    pub(crate) request_id: &'a str,
    pub(crate) origin: &'static str,
}

fn trace_trade<'a, F: std::future::Future + Send + 'a>(
    invocation: Option<TradeInvocation<'a>>,
    future: F,
) -> impl std::future::Future<Output = F::Output> + Send + 'a {
    use tracing::Instrument;
    let request_id = invocation
        .map(|v| v.request_id)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 128
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        })
        .unwrap_or("unavailable");
    let origin = invocation.map_or("direct", |v| v.origin);
    future.instrument(tracing::info_span!(
        "trade",
        request_id,
        origin,
        intent_id = tracing::field::Empty
    ))
}

/// Keep timing in the trade span. An Ok reply may still carry a denied
/// reservation or an uncertain outcome. Never log the payload or error.
async fn measure_admission<T, E>(
    stage: &'static str,
    until: Instant,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let start = Instant::now();
    let result = work.await;
    let end = Instant::now();
    tracing::debug!(
        owner = "execution.admission",
        stage,
        elapsed_us = end.duration_since(start).as_micros() as u64,
        remaining_us = until.saturating_duration_since(end).as_micros() as u64,
        expired = end >= until,
        returned_error = result.is_err(),
        "trade admission stage completed"
    );
    result
}

impl TradeService {
    /// Final reads remain fail-closed. On refusal only, collect the existing
    /// owner diagnostic; its subsequent observation never authorizes a send.
    async fn market_at_execution_boundary(
        &self,
        instrument: &str,
        stage: &'static str,
        until: Instant,
    ) -> Result<okx_observation::LiveMarketSnapshot, String> {
        let shared = self.public_ws.state();
        let state = tokio::time::timeout_at(until.into(), shared.read())
            .await
            .map_err(|_| "COMMAND_EXPIRED")?;
        if Instant::now() >= until {
            return Err("COMMAND_EXPIRED".into());
        }
        // Sample time after acquiring the read lock: coordinator contention
        // must age the quote just like an HTTP or SQL wait.
        let checked_at = now() as u64;
        let result = state.risk_fresh_snapshot(
            instrument,
            checked_at,
            crate::config::QUOTE_MAX_AGE_MS,
            crate::config::DERIVATIVE_CONTEXT_MAX_AGE_MS,
            Timestamp::now().to_string(),
        );
        drop(state);
        if let Err(ref failure) = result {
            let observed_at = now() as u64;
            // Diagnostics must not wait on a busy coordinator or spend
            // any remaining admission deadline.
            let quality = shared.try_read().ok().and_then(|state| {
                state
                    .risk_quality_snapshot(
                        instrument,
                        observed_at,
                        crate::config::QUOTE_MAX_AGE_MS,
                        crate::config::DERIVATIVE_CONTEXT_MAX_AGE_MS,
                    )
                    .ok()
            });
            if let Some(quality) = quality {
                tracing::warn!(
                    owner = "execution.market",
                    stage,
                    instrument,
                    checked_at,
                    observed_at,
                    remaining_ms = until.saturating_duration_since(Instant::now()).as_millis() as u64,
                    reason = %quality.reason,
                    readiness = ?quality.quality,
                    connection_generation = quality.connection_generation,
                    reference_generation = %quality.reference_generation,
                    reference_received_at = %quality.reference_source_received_at,
                    oldest_receive_ms = ?quality.oldest_required_receive_ms,
                    sequence_continuity = quality.sequence_continuity_proven,
                    book_seq = ?quality.order_book_seq_id,
                    error = %failure,
                    "market admission refused; subsequent source diagnostic"
                );
            } else {
                tracing::warn!(
                    owner = "execution.market",
                    stage,
                    instrument,
                    checked_at,
                    error = %failure,
                    "market admission refused; source diagnostic unavailable"
                );
            }
        }
        result.map_err(err)
    }

    pub fn new(
        accounts: Arc<AccountRuntimeRegistry>,
        public_ws: PublicWsHandle,
        risk: NativeRiskClient,
    ) -> Self {
        Self {
            accounts,
            public_ws,
            risk,
            #[cfg(test)]
            recorded_cash_submission: false,
            governance: RwLock::new(GovernanceState::Unavailable),
            live_source: RwLock::new(None),
            recovery_schedule: Mutex::new(RecoverySchedule::default()),
            strategy_observations: Mutex::new(HashMap::new()),
        }
    }
    // Only the isolated recorded-source witness can opt into the existing
    // cash purchase, protection and sale submission before full product acceptance. Not compiled in releases.
    #[cfg(test)]
    pub(crate) fn enable_recorded_cash_submission(&mut self) {
        self.recorded_cash_submission = true;
    }

    fn cash_submission_accepted(&self) -> bool {
        #[cfg(test)]
        if self.recorded_cash_submission {
            return true;
        }
        cash_spot::CASH_EXECUTION_ACCEPTED
    }

    pub async fn set_live_source(&self, source: okx_market_runtime::live_source::LiveCandleSource) {
        *self.live_source.write().await = Some(source);
    }
    pub async fn update_governance(
        &self,
        snapshot: &CentralGovernanceSnapshot,
    ) -> Result<(), String> {
        self.update_governance_until(deadline(), snapshot).await
    }

    async fn update_governance_until(
        &self,
        until: Instant,
        snapshot: &CentralGovernanceSnapshot,
    ) -> Result<(), String> {
        if !snapshot.valid() || snapshot.state.installation_id != self.accounts.installation_id() {
            return Err("INSTALLATION_POLICY_MISMATCH".into());
        }
        let mut latest = tokio::time::timeout_at(until.into(), self.governance.write())
            .await
            .map_err(|_| "COMMAND_EXPIRED")?;
        if latest.snapshot().is_some_and(|v| {
            v.state.revision > snapshot.state.revision
                || (v.state.revision == snapshot.state.revision && v.state != snapshot.state)
        }) {
            return Err("POLICY_REVISION_CONFLICT".into());
        }
        // Identical content already acknowledged by the sole SQL owner.
        // Reconnect metadata may change without creating a new policy epoch.
        if self.risk.is_active() && latest.same_applied_content(snapshot) {
            *latest = GovernanceState::Applied(snapshot.clone());
            return Ok(());
        }
        // A new policy can have committed even if its acknowledgement
        // is lost. Retain the previous observation, but do not claim it
        // remains applied until the SQL owner confirms the current revision.
        if let GovernanceState::Applied(current) = &*latest {
            *latest = GovernanceState::Observed(current.clone());
        }
        let observation = self
            .risk
            .observe_required_governance(snapshot, until)
            .await?;
        *latest = match observation {
            crate::native_finance_risk::NativePolicyObservation::WaitingForAccounts => {
                eprintln!(
                    "OKX_NATIVE_POLICY_V1 state=WAITING_FOR_ACCOUNTS reason=NATIVE_CAMPAIGN_ACCOUNTS_NOT_CONNECTED"
                );
                GovernanceState::Observed(snapshot.clone())
            }
            crate::native_finance_risk::NativePolicyObservation::Applied => {
                GovernanceState::Applied(snapshot.clone())
            }
        };
        Ok(())
    }

    // Only a retained, not-yet-applied policy needs a strict application.
    // Recheck under the original lock so maintenance and Execute cannot
    // submit two applications of the same pending frame.
    async fn require_applied_governance(
        &self,
        until: Instant,
    ) -> Result<CentralGovernanceSnapshot, String> {
        {
            let latest = tokio::time::timeout_at(until.into(), self.governance.read())
                .await
                .map_err(|_| "COMMAND_EXPIRED")?;
            if self.risk.is_active() && latest.applied() {
                return latest
                    .snapshot()
                    .cloned()
                    .ok_or("AUTHORITY_UNAVAILABLE".into());
            }
        }
        let mut latest = tokio::time::timeout_at(until.into(), self.governance.write())
            .await
            .map_err(|_| "COMMAND_EXPIRED")?;
        let snapshot = latest.snapshot().cloned().ok_or("AUTHORITY_UNAVAILABLE")?;
        if !self.risk.is_active() || !latest.applied() {
            self.risk
                .apply_required_governance(&snapshot, until)
                .await?;
            *latest = GovernanceState::Applied(snapshot.clone());
        }
        Ok(snapshot)
    }

    pub async fn diagnostic_access(&self, key: &str) -> Value {
        json!(self.diagnostic_access_typed(key).await)
    }
    pub(crate) async fn diagnostic_access_typed(&self, key: &str) -> DiagnosticAccess {
        let latest = self.governance.read().await;
        Self::diagnostic_access_snapshot(latest.snapshot(), key)
    }
    pub(crate) fn diagnostic_access_now(&self, key: &str) -> DiagnosticAccess {
        match self.governance.try_read() {
            Ok(latest) => Self::diagnostic_access_snapshot(latest.snapshot(), key),
            Err(_) => DiagnosticAccess::Busy {
                state: "not_evaluated",
                reason_code: "AUTHORITY_SNAPSHOT_BUSY",
                quality: "partial",
            },
        }
    }
    fn diagnostic_access_snapshot(
        latest: Option<&CentralGovernanceSnapshot>,
        key: &str,
    ) -> DiagnosticAccess {
        let Some(snapshot) = latest else {
            return DiagnosticAccess::NotEvaluated {
                state: "not_evaluated",
                reason_code: "AUTHORITY_UNAVAILABLE",
            };
        };
        match snapshot
            .state
            .accounts
            .iter()
            .find(|a| a.account_key == key || a.id == key)
        {
            Some(a) => DiagnosticAccess::Configured {
                state: "configured",
                enabled: a.enabled,
                explicit_pause: a.explicit_pause,
                policy_revision: a.policy_revision,
                revision: snapshot.state.revision,
                limits: Box::new(a.limits.clone()),
                issued_at_ms: snapshot.issued_at_ms,
                session_generation: snapshot.session_generation,
            },
            None => DiagnosticAccess::NotEvaluated {
                state: "not_evaluated",
                reason_code: "ACCOUNT_ACCESS_MISSING",
            },
        }
    }
    pub async fn risk_summary(&self) -> Result<RiskBudgetSnapshot, String> {
        let snapshot = self
            .governance
            .read()
            .await
            .snapshot()
            .cloned()
            .ok_or("AUTHORITY_UNAVAILABLE")?;
        let response = self
            .risk
            .request(self.risk_command(
                &snapshot,
                format!("summary_{}", now()),
                RiskCommandAction::Summary {},
            ))
            .await
            .map_err(str::to_owned)?;
        if response.status != RiskDecisionStatus::Observed {
            return Err(response
                .reason
                .unwrap_or("CENTRAL_BUDGET_UNAVAILABLE".into()));
        }
        response
            .budget
            .ok_or_else(|| "CENTRAL_BUDGET_MISSING".into())
    }
    async fn resources(&self, account: &str) -> Result<Arc<AccountResources>, String> {
        self.accounts
            .resolve(account)
            .await
            .ok_or_else(|| "ACCOUNT_NOT_CONNECTED".into())
    }
    async fn authority(
        &self,
        r: &AccountResources,
        supplied: Option<&CentralGovernanceSnapshot>,
        until: Instant,
    ) -> Result<(CentralGovernanceSnapshot, AccountControl), String> {
        self.verify_runtime_finance_route(r)?;
        if let Some(s) = supplied {
            self.update_governance_until(until, s).await?;
        }
        let state = tokio::time::timeout_at(until.into(), self.governance.read())
            .await
            .map_err(|_| "COMMAND_EXPIRED")?
            .snapshot()
            .cloned()
            .ok_or("AUTHORITY_UNAVAILABLE")?;
        let account = state
            .state
            .accounts
            .iter()
            .find(|a| a.account_key == r.configuration.account_key.wire())
            .cloned()
            .ok_or("ACCOUNT_ACCESS_MISSING")?;

        let applied = self.require_applied_governance(until).await?;
        if applied.state != state.state {
            return Err("POLICY_CHANGED".into());
        }
        self.verify_applied_account_policy(
            r,
            &applied,
            until.min(Instant::now() + Duration::from_secs(2)),
        )
        .await?;
        Ok((applied, account))
    }
    fn verify_runtime_finance_route(&self, resource: &AccountResources) -> Result<(), String> {
        {
            // Production has exactly one account-scoped financial owner.
            let (owner, account) = resource.execution.store.scope();
            let risk_owner = self.risk.finance_owner();
            if owner.installation_id() == self.accounts.installation_id()
                && risk_owner.installation_id() == owner.installation_id()
                && account == resource.configuration.account_key.wire()
            {
                Ok(())
            } else {
                Err("NATIVE_RUNTIME_FINANCE_ROUTE_MISMATCH".into())
            }
        }
    }
    /// A preview observes an already-applied governance revision; only the
    /// policy delivery and execution owners may write policy to account SQL.
    async fn preview_authority(
        &self,
        r: &AccountResources,
        supplied: Option<&CentralGovernanceSnapshot>,
    ) -> Result<(CentralGovernanceSnapshot, AccountControl), String> {
        let state = self
            .governance
            .read()
            .await
            .snapshot()
            .cloned()
            .ok_or("AUTHORITY_UNAVAILABLE")?;
        if supplied.is_some_and(|proof| !proof.valid() || proof.state != state.state) {
            return Err("PREVIEW_AUTHORITY_NOT_APPLIED".into());
        }
        let account = state
            .state
            .accounts
            .iter()
            .find(|a| a.account_key == r.configuration.account_key.wire())
            .cloned()
            .ok_or("ACCOUNT_ACCESS_MISSING")?;
        self.verify_applied_account_policy(r, &state, deadline())
            .await?;
        Ok((state, account))
    }

    // Current policy remains a physical read, not an in-memory permission.
    // PREPARE/RESERVE/BEGIN_POST still perform their own atomic SQL guards.
    async fn verify_applied_account_policy(
        &self,
        r: &AccountResources,
        state: &CentralGovernanceSnapshot,
        until: Instant,
    ) -> Result<(), String> {
        let policy = r.execution.store.account_policy(until).await.map_err(err)?;
        if !Self::sql_policy_receipt(&policy, Some(state), &r.configuration.account_key.wire())
            .matches_governance()
        {
            return Err("NATIVE_SQL_POLICY_NOT_APPLIED".into());
        }
        Ok(())
    }
    fn sql_policy_receipt(
        policy: &okx_trade_execution::AccountPolicySnapshot,
        governance: Option<&CentralGovernanceSnapshot>,
        account_key: &str,
    ) -> SqlPolicyReceipt {
        let matched = governance.is_some_and(|snapshot| {
            let Some(account) = snapshot
                .state
                .accounts
                .iter()
                .find(|account| account.account_key == account_key)
            else {
                return false;
            };
            snapshot.valid()
                && i64::try_from(snapshot.state.revision).ok() == Some(policy.revision)
                && policy.paused != account.access_enabled()
                && policy.campaign_id == snapshot.state.campaign_id
                && dec(&snapshot.state.campaign_loss_limit_usd)
                    .is_ok_and(|value| policy.campaign_limit == value)
        });
        SqlPolicyReceipt::Observed {
            schema: "okx.native-policy-sql-receipt/v1",
            source: "account_sql",
            revision: policy.revision,
            paused: policy.paused,
            campaign_id: policy.campaign_id.clone(),
            campaign_limit_usd: exact(policy.campaign_limit),
            matches_governance: matched,
            state: if matched { "applied" } else { "mismatch" },
        }
    }

    #[cfg(test)]
    pub(crate) fn trade<'a>(
        &'a self,
        account: &'a str,
        request: &'a TradeRequest,
        governance: Option<&'a CentralGovernanceSnapshot>,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send + 'a {
        // Contract witnesses inspect the real final wire representation. The
        // boxed future keeps their stack budget independent of trade internals.
        Box::pin(async move {
            let result = self
                .trade_with_invocation(account, request, governance, None)
                .await?;
            serde_json::to_value(result).map_err(err)
        })
    }

    /// Dispatcher entry preserving the public request identity for diagnostics.
    /// The identity is observational only; it does not alter trade idempotency.
    pub(crate) fn trade_with_invocation<'a>(
        &'a self,
        account: &'a str,
        request: &'a TradeRequest,
        governance: Option<&'a CentralGovernanceSnapshot>,
        invocation: Option<TradeInvocation<'a>>,
    ) -> std::pin::Pin<
        Box<impl std::future::Future<Output = Result<TradeResult, String>> + Send + 'a>,
    > {
        // Bound the state embedded in callers. Otherwise every composed caller
        // inherits the largest trade branch's future layout; even an unpolled
        // campaign can overflow a standard Windows thread stack. One allocation
        // at the command boundary isolates that layout without changing effects.
        Box::pin(trace_trade(invocation, async move {
            if !request.valid() {
                return Err("INVALID_TRADE_REQUEST".into());
            }
            let r = self.resources(account).await?;
            match request {
                TradeRequest::Capabilities {} => {
                    let access = self
                        .diagnostic_access_typed(&r.configuration.account_key.wire())
                        .await;
                    let snapshot = r.latest_snapshot.read().await.clone();
                    let fresh = snapshot
                        .as_ref()
                        .and_then(|v| jiff::Timestamp::from_str(&v.source_received_at).ok())
                        .is_some_and(|t| {
                            crate::config::evidence_fresh(
                                t.as_millisecond(),
                                now(),
                                crate::config::ACCOUNT_MAX_AGE_MS,
                            )
                        });
                    // A live capabilities readback is independently sourced from
                    // the native account-local SQLite owner. It proves the current
                    // governance revision was physically applied; the cached Worker
                    // snapshot alone is insufficient evidence.
                    let sql = r.execution.store.account_policy(deadline()).await;
                    let governance = self.governance.read().await;
                    let sql_receipt = match sql {
                        Ok(policy) => Self::sql_policy_receipt(
                            &policy,
                            governance.snapshot(),
                            &r.configuration.account_key.wire(),
                        ),
                        Err(_) => SqlPolicyReceipt::unavailable(),
                    };
                    let policy_applied = sql_receipt.matches_governance();
                    drop(governance);
                    // Query the actual Executor key, not the Observer-only account snapshot.
                    // Never return key material, passphrase, or exchange UID.
                    let executor = match r.execution.account.config().await {
                        Ok(config) => {
                            let permissions = config
                                .perm
                                .split(',')
                                .map(str::trim)
                                .filter(|p| !p.is_empty())
                                .collect::<Vec<_>>();
                            let read = permissions.contains(&"read_only");
                            let trade = permissions.contains(&"trade");
                            let withdraw = permissions.contains(&"withdraw");
                            let uid_match = okx_api::account_uid_fingerprint(&config.uid)
                                == r.configuration.account_key.verified_uid;
                            ExecutorConfigReadback::Observed {
                                state: if permissions.len() == 2
                                    && read
                                    && trade
                                    && !withdraw
                                    && uid_match
                                {
                                    "verified"
                                } else {
                                    "blocked"
                                },
                                source: "executor_okx_account_config",
                                as_of_ms: now(),
                                read,
                                trade,
                                withdraw,
                                uid_match,
                            }
                        }
                        Err(_) => ExecutorConfigReadback::Unavailable {
                            state: "unavailable",
                            source: "executor_okx_account_config",
                            reason_code: "EXECUTOR_CONFIG_UNAVAILABLE",
                        },
                    };
                    let executor_verified = executor.verified();
                    let report = CapabilitiesReadback {
                        schema: "okx.trade.capabilities/v1",
                        account: r.configuration.account_key.wire(),
                        order_types: ["limit", "market", "post_only", "ioc", "fok"],
                        operations: ["open", "add", "reduce", "close", "replace"],
                        protection: ["stop_price", "stop_distance_bps"],
                        account_level: snapshot.as_ref().map(|s| s.account_level.clone()),
                        position_mode: snapshot.as_ref().map(|s| s.position_mode.clone()),
                        api_key_permissions: snapshot
                            .as_ref()
                            .map(|s| s.api_key_permissions.clone()),
                        observer: CapabilitiesObserverReadback {
                            source: "observer_account_snapshot",
                            permissions: snapshot.as_ref().map(|s| s.api_key_permissions.clone()),
                            source_received_at: snapshot
                                .as_ref()
                                .map(|s| s.source_received_at.clone()),
                        },
                        executor,
                        account_source_received_at: snapshot
                            .as_ref()
                            .map(|s| s.source_received_at.clone()),
                        account_source_fresh: fresh,
                        governance: access,
                        native_sql_policy: sql_receipt,
                        quality: if fresh && policy_applied && executor_verified {
                            "complete"
                        } else {
                            "partial"
                        },
                        admission_state: "not_evaluated",
                        ready_for_post: false,
                        reason_code: if !policy_applied {
                            "NATIVE_SQL_POLICY_NOT_APPLIED"
                        } else if !executor_verified {
                            "EXECUTOR_PERMISSION_NOT_VERIFIED"
                        } else {
                            "VENUE_PER_INSTRUMENT_ADMISSION_REQUIRES_TRADE_PLAN"
                        },
                    };
                    Ok(TradeResult(TradeResultBody::Capabilities(Box::new(report))))
                }
                TradeRequest::Preflight {} => {
                    let access = self
                        .diagnostic_access_typed(&r.configuration.account_key.wire())
                        .await;
                    let identity = r.source_identity_ready().await;
                    let snapshot = r.latest_snapshot.read().await.clone();
                    let fresh = snapshot
                        .as_ref()
                        .and_then(|s| jiff::Timestamp::from_str(&s.source_received_at).ok())
                        .is_some_and(|t| {
                            crate::config::evidence_fresh(
                                t.as_millisecond(),
                                now(),
                                crate::config::ACCOUNT_MAX_AGE_MS,
                            )
                        });
                    let (financial, stops) = r
                        .execution
                        .store
                        .financial_readiness(deadline(), None)
                        .await
                        .map_err(err)?;
                    let budget = self.risk_summary().await;
                    let mut blockers = Vec::new();
                    if !access.allows_preflight_access() {
                        blockers.push("ACCOUNT_ACCESS_UNAVAILABLE");
                    }
                    if !identity || !fresh {
                        blockers.push("WAITING_ACCOUNT_EVIDENCE");
                    }
                    if !financial.nav_complete {
                        blockers.push("NAV_SOURCE_INCOMPLETE");
                    }
                    if stops > 0 {
                        blockers.push("ACCOUNT_STOP");
                    }
                    if budget.is_err() {
                        blockers.push("CENTRAL_BUDGET_UNAVAILABLE");
                    }
                    let report = PreflightReadback {
                        schema: "okx.trade.preflight/v1",
                        account: r.configuration.account_key.wire(),
                        state: if blockers.is_empty() {
                            "not_evaluated"
                        } else {
                            "blocked"
                        },
                        ready_for_new_risk: false,
                        reason_code: if blockers.is_empty() {
                            "FULL_ADMISSION_REQUIRES_EXACT_TRADE_PLAN"
                        } else {
                            "READINESS_BLOCKERS"
                        },
                        blockers,
                        account_source_fresh: fresh,
                        identity_verified: identity,
                        financial_risk: financial,
                        stops,
                        central_budget: budget.ok(),
                        side_effects: "none",
                        quality: "partial",
                    };
                    Ok(TradeResult(TradeResultBody::Preflight(Box::new(report))))
                }
                TradeRequest::Status { reference } => self
                    .status_intent(
                        &r,
                        reference,
                        invocation.and_then(|v| {
                            (v.origin == "agent_request.trade.status").then_some(
                                crate::diagnostics::ProtectionCleanupInvocation {
                                    request_id: v.request_id,
                                    origin: v.origin,
                                },
                            )
                        }),
                    )
                    .await
                    .map(TradeResult::from_outcome),
                TradeRequest::Cancel {
                    idempotency_key,
                    reference,
                } => self
                    .cancel(&r, idempotency_key, reference, request)
                    .await
                    .map(TradeResult::from_outcome),
                TradeRequest::Close {
                    idempotency_key,
                    reference,
                    expires_in_ms,
                } => self
                    .close(
                        &r,
                        idempotency_key,
                        reference,
                        *expires_in_ms,
                        governance,
                        None,
                    )
                    .await
                    .map(TradeResult::from_outcome),
                TradeRequest::Preview {
                    operation,
                    strategy_instance,
                    instrument,
                    side,
                    sizing,
                    order,
                    protection,
                } => {
                    let (a, c) = self.preview_authority(&r, governance).await?;
                    let preview_until = Instant::now() + Duration::from_secs(10);
                    if cash_spot::cash_pair_address(instrument) {
                        if *operation != TradeOperation::Open
                            || *side != PositionSide::Long
                            || strategy_instance != "manual"
                        {
                            return Err("SPOT_PREVIEW_ONLY_MANUAL_BUY_SUPPORTED".into());
                        }
                        let report = Box::pin(self.preview_cash_spot_buy(
                            &r,
                            &c,
                            a.state.revision,
                            instrument,
                            sizing,
                            order,
                            protection.as_ref(),
                            preview_until,
                        ))
                        .await?;
                        return Ok(TradeResult(TradeResultBody::CashSpotPreview(Box::new(
                            completed_readback(report),
                        ))));
                    }
                    let plan = self
                        .plan(
                            &r,
                            &c,
                            *operation,
                            strategy_instance,
                            instrument,
                            *side,
                            sizing,
                            order,
                            protection.as_ref(),
                            preview_until,
                            false,
                        )
                        .await
                        .map_err(plan::PlanningError::into_reason)?;
                    // A manual trade uses account capital. For a separately funded
                    // strategy, a preview exposes missing capital without granting
                    // permission to post. Neither path is an execution admission.
                    let independent_capital =
                        plan::requires_independent_strategy_nav(strategy_instance);
                    let binding = strategy_instance.clone();
                    let instance_nav_complete = if independent_capital {
                        let instances = r
                            .execution
                            .store
                            .strategy_instances(preview_until)
                            .await
                            .map_err(err)?;
                        if instances.iter().any(|i| i.instance_id == binding) {
                            Some(
                                r.execution
                                    .store
                                    .financial_readiness(preview_until, Some(binding))
                                    .await
                                    .map_err(err)?
                                    .0
                                    .nav_complete,
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let instance_nav_blocked = instance_nav_complete == Some(false);
                    // Preview uses the same price-bounded, fee-inclusive cost model as
                    // native admission; do not silently suppress missing fee evidence.
                    // The read-only quote and its partial exposure display use
                    // the same authenticated observer snapshot. A second GET
                    // after the independent census did not authorize any trade:
                    // freshness is still checked at the time exposure is shown.
                    // Execute and its pre-/post-HELD sources remain independent.
                    let mut quote_snapshot = None;
                    let costs = if matches!(
                        operation,
                        TradeOperation::Open | TradeOperation::Add | TradeOperation::Replace
                    ) {
                        let rules = self
                            .public_ws
                            .instrument_rules(instrument)
                            .await
                            .ok_or("INSTRUMENT_RULES_UNAVAILABLE")?;
                        let source = r
                            .observer
                            .snapshot_until(preview_until)
                            .await
                            .map_err(err)?;
                        let conversion = Self::usd_conversion(&source)?;
                        let account = r
                            .execution
                            .account
                            .config_wait(preview_until.saturating_duration_since(Instant::now()))
                            .await
                            .map_err(err)?;
                        let leverage = dec(&r
                            .observer
                            .configured_leverage_until(
                                instrument,
                                okx_api::MarginMode::Cross,
                                if plan.position_side == "long" {
                                    "long"
                                } else {
                                    "short"
                                },
                                preview_until,
                            )
                            .await
                            .map_err(err)?)?;
                        // Fetch the independent signed tariff after slower
                        // snapshot/config/leverage reads. Its original exchange
                        // timestamp freshness bound is enforced by assess_order.
                        // Preview remains read-only and grants no POST permission.
                        let fees = r
                            .observer
                            .fee_schedule_until(&rules, preview_until)
                            .await
                            .map_err(err)?;
                        let (proof, fee_rate) = entry_budget::assess_order(
                            &plan,
                            entry_budget::EntryAssessmentSources {
                                instrument,
                                order_type: &order.order_type,
                                rules: &rules,
                                fees: &fees,
                                account: &account,
                                snapshot: &source,
                                conversion: &conversion,
                                leverage,
                                verified_uid: &r.configuration.account_key.verified_uid,
                                observed_at_ms: now(),
                            },
                        )?;
                        let entry = proof.quote.clone();
                        let fx = dec(&conversion.usd_per_usdt)?;
                        let entry_ceiling = order_terms::enforced_entry_ceiling(
                            true,
                            c.environment
                                == okx_ipc_contracts::account_governance::AccountEnvironment::Real,
                            c.limits.max_entry_usd.as_deref().map(dec).transpose()?,
                            order.max_entry_usd.as_deref().map(dec).transpose()?,
                        )?;
                        // Known entry fee/price is NOT an all-in cost proof. Report
                        // exact remaining capacity for still-unproven immediate
                        // costs, rather than treating them as zero.
                        let unproven_headroom = entry_budget::unproven_entry_cost_headroom(
                            entry.total_usd,
                            entry_ceiling,
                        )?;
                        let all_in_upper = proof.proven_upper_usd()?;
                        let missing = proof.missing_reasons();
                        quote_snapshot = Some(source);
                        Some(PreviewEntryCostsReadback {
                            price_bound_usdt: exact(plan.limit_price),
                            notional_usdt: exact(entry.notional_usdt),
                            entry_fee_usdt: exact(entry.fee_usdt),
                            entry_total_usdt: exact(entry.total_usdt),
                            entry_total_usd: exact(entry.total_usd),
                            usd_per_usdt: exact(fx),
                            admission_fx_snapshot_state: if all_in_upper.is_some() {
                                "SOURCE_CLASSIFIED_CANDIDATE"
                            } else {
                                "PENDING_INDEPENDENT_COST_SOURCES"
                            },
                            entry_total_usd_basis: "QUOTED_FX_PREVIEW_NOT_FROZEN_ADMISSION",
                            fee_rate: exact(fee_rate),
                            fee_model_currency: "USDT",
                            actual_fee_settlement_currency: None,
                            actual_fee_settlement_currency_state: "UNPROVEN",
                            fee_rounding: "CEIL_0.000001",
                            entry_cap_usd: entry_ceiling.map(exact),
                            account_entry_cap_usd: c.limits.max_entry_usd.clone(),
                            price_enforcement: "VENUE_LIMIT_OR_IOC_FOK",
                            remaining_cap_for_unproven_costs_usd: unproven_headroom.map(exact),
                            all_in_entry_cost_proven: all_in_upper.is_some(),
                            entry_budget_upper_reporting: all_in_upper.map(exact),
                            entry_cost_proof_schema: "okx.entry-cost-proof/v1",
                            entry_cost_reason_codes: missing,
                            other_costs: if all_in_upper.is_some() {
                                "CLASSIFIED"
                            } else {
                                "UNAVAILABLE_NOT_INCLUDED"
                            },
                        })
                    } else {
                        None
                    };
                    // This is a fresh exchange-side census, not a reservation or
                    // authorization to POST. Any gap is reported, never guessed flat.
                    let census = if r.configuration.account_key.environment
                        == okx_ipc_contracts::accounts::Environment::Real
                    {
                        match self.census(&a).await {
                            Ok(proof) => PreviewCensusReadback::Verified {
                                state: "verified",
                                source: "native_risk_census",
                                generated_at_ms: proof.generated_at_ms,
                                complete: proof.complete,
                            },
                            Err(reason) => PreviewCensusReadback::Blocked {
                                state: "blocked",
                                reason_code: reason,
                            },
                        }
                    } else {
                        PreviewCensusReadback::NotEvaluated {
                            state: "not_evaluated",
                        }
                    };
                    // The Observer's ordinary positions/orders are distinct from
                    // pending algos, open UNKNOWN intents and central reservations.
                    // Never equate zero ordinary rows with a proved flat account.
                    let exposure = if let Some(source) = quote_snapshot {
                        source
                    } else {
                        // Close/reduce previews have no entry-cost quote source.
                        r.observer
                            .snapshot_until(preview_until)
                            .await
                            .map_err(err)?
                    };
                    let exposure_fresh = jiff::Timestamp::from_str(&exposure.source_received_at)
                        .ok()
                        .is_some_and(|t| {
                            crate::config::evidence_fresh(
                                t.as_millisecond(),
                                now(),
                                crate::config::ACCOUNT_MAX_AGE_MS,
                            )
                        })
                        && exposure.account_uid_fingerprint
                            == r.configuration.account_key.verified_uid;
                    let visible_positions = plan::visible_nonzero_position_count(
                        exposure.positions.iter().map(|p| p.position.as_str()),
                    )?;
                    let account_exposure = PreviewExposureReadback {
                        source: "observer_account_snapshot",
                        state: if exposure_fresh { "partial" } else { "stale" },
                        source_received_at: exposure.source_received_at,
                        nonzero_positions: visible_positions,
                        pending_ordinary_orders: exposure.pending_orders.len(),
                        pending_algo_orders: None,
                        unknown_intents: None,
                        flat_verified: false,
                        reason_code: "ALGO_INTENTS_AND_RESERVATIONS_REQUIRE_INDEPENDENT_READBACK",
                    };
                    let report = PreviewOperationReadback {
                        plan,
                        entry_costs: costs,
                        access: c.access_enabled(),
                        policy_revision: a.state.revision,
                        admission: "preview_only",
                        side_effects: "none",
                        census,
                        account_exposure,
                        financial_admission: PreviewFinancialAdmissionReadback {
                            state: if instance_nav_blocked {
                                "blocked"
                            } else {
                                "not_evaluated"
                            },
                            reason_code: if instance_nav_blocked {
                                Some("INSTANCE_NAV_INCOMPLETE")
                            } else {
                                None
                            },
                            ready_for_post: false,
                            instance_nav_complete,
                            capital_scope: if independent_capital {
                                "strategy"
                            } else {
                                "account"
                            },
                        },
                    };
                    Ok(TradeResult(TradeResultBody::Preview(Box::new(
                        completed_readback(report),
                    ))))
                }
                TradeRequest::Execute {
                    operation: TradeOperation::Replace,
                    instrument,
                    ..
                } if !cash_spot::cash_pair_address(instrument) => self
                    .replace(&r, request, governance)
                    .await
                    .map(TradeResult::from_outcome),
                TradeRequest::Execute { .. } => self
                    .execute(
                        &r,
                        request,
                        governance,
                        invocation
                            .filter(|v| v.origin == "agent_request.trade")
                            .map(|v| v.request_id),
                    )
                    .await
                    .map(TradeResult::from_outcome),
            }
        }))
    }
}

#[cfg(test)]
mod command_future_layout_tests {
    use super::*;

    fn future_bytes<'a, F: std::future::Future>(
        _builder: impl FnOnce(&'a TradeService, &'a TradeRequest) -> F,
    ) -> usize {
        // Infer the real production future type without running a trade,
        // constructing account fixtures or dereferencing a fabricated service.
        std::mem::size_of::<F>()
    }

    #[test]
    fn trade_trace_binds_request_and_admission_failure_without_private_error() {
        use crate::admission_failure::{AdmissionFailure, AdmissionStage};
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = Capture(buffer.clone());
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            runtime.block_on(trace_trade(
                Some(TradeInvocation {
                    request_id: "request-123",
                    origin: "agent_request.trade",
                }),
                async {
                    AdmissionFailure::store(
                        AdmissionStage::ReserveOwner,
                        okx_trade_execution::StoreError::Io(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "sensitive-payload",
                        )),
                    )
                    .into_reason()
                },
            ))
        });
        let captured = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(captured.contains("request-123"), "{captured}");
        assert!(captured.contains("ReserveOwner"), "{captured}");
        assert!(
            captured.contains("NATIVE_RESERVE_OUTCOME_UNKNOWN"),
            "{captured}"
        );
        assert!(!captured.contains("sensitive-payload"), "{captured}");
    }

    #[test]
    fn trade_callers_store_a_handle_not_the_full_execution_state_machine() {
        let public = future_bytes(|service, request| service.trade("account", request, None));
        let dispatch = future_bytes(|service, request| {
            service.trade_with_invocation("account", request, None, None)
        });
        let handle_budget = 2 * std::mem::size_of::<usize>();
        assert!(
            public <= handle_budget,
            "public trade future: {public} bytes"
        );
        assert!(
            dispatch <= handle_budget,
            "dispatch trade future: {dispatch} bytes"
        );
    }
}

#[cfg(test)]
mod governance_sql_proof_tests {
    use super::*;
    use okx_ipc_contracts::account_governance::CentralGovernanceSnapshot;

    fn fixture() -> CentralGovernanceSnapshot {
        serde_json::from_value(json!({
            "state":{
                "schema":"okx.governance/v3","revision":2,
                "installation_id":"installation_test",
                "campaign_id":format!("sha256:{}", "a".repeat(64)),
                "campaign_loss_limit_usd":"10",
                "max_total_modelled_loss_usdt":"5",
                "accounts":[{
                    "id":"primary","label":"Primary","venue":"okx",
                    "environment":"real","uid_fingerprint":"b".repeat(64),
                    "identity_verified":true,"enabled":true,"explicit_pause":false,
                    "policy_revision":1,
                    "account_key":format!("okx:real:{}", "b".repeat(64)),
                    "limits":{
                        "max_modelled_loss_usdt":"5","max_order_loss_usdt":"2",
                        "max_notional_usdt":"100","max_leverage":"20",
                        "max_daily_realized_loss_usdt":"8","max_drawdown_ratio":"0.2",
                        "allowed_instruments":["BTC-USDT-SWAP"]
                    },"strategies":[]
                }]
            },
            "issued_at_ms":1792910000000_u64,"session_generation":673_u64
        }))
        .unwrap()
    }
    #[test]
    fn governance_redelivery_distinguishes_committed_content_from_pending_policy() {
        let policy = fixture();
        let mut reconnect = policy.clone();
        reconnect.session_generation += 1;
        reconnect.issued_at_ms += 1;
        assert!(!GovernanceState::Unavailable.same_applied_content(&policy));
        assert!(!GovernanceState::Observed(policy.clone()).same_applied_content(&policy));
        let applied = GovernanceState::Applied(policy.clone());
        assert!(applied.same_applied_content(&policy));
        assert!(applied.same_applied_content(&reconnect));
        let mut changed = policy.clone();
        changed.state.accounts[0].explicit_pause = true;
        assert!(!applied.same_applied_content(&changed));
        changed.state.revision += 1;
        assert!(!applied.same_applied_content(&changed));
    }

    #[test]
    fn physical_policy_sql_receipt_matches_account_revision_and_fails_closed() {
        let governance = fixture();
        assert!(governance.valid());
        let key = format!("okx:real:{}", "b".repeat(64));
        let original = (
            2_i64,
            false,
            format!("sha256:{}", "a".repeat(64)),
            Decimal::from(10),
            Decimal::ZERO,
        );
        let receipt = serde_json::to_value(TradeService::sql_policy_receipt(
            &original.clone().into(),
            Some(&governance),
            &key,
        ))
        .unwrap();
        assert_eq!(receipt["state"], "applied");
        assert_eq!(receipt["revision"], 2);
        assert_eq!(receipt["matches_governance"], true);
        assert_eq!(
            receipt,
            json!({
                "schema":"okx.native-policy-sql-receipt/v1",
                "source":"account_sql",
                "revision":2,
                "paused":false,
                "campaign_id":original.2.clone(),
                "campaign_limit_usd":"10",
                "matches_governance":true,
                "state":"applied"
            })
        );
        for failed in [
            (
                1_i64,
                false,
                original.2.clone(),
                Decimal::from(10),
                Decimal::ZERO,
            ),
            (
                2_i64,
                true,
                original.2.clone(),
                Decimal::from(10),
                Decimal::ZERO,
            ),
            (
                2_i64,
                false,
                original.2.clone(),
                Decimal::from(20),
                Decimal::ZERO,
            ),
            (
                2_i64,
                false,
                "sha256:wrong".into(),
                Decimal::from(10),
                Decimal::ZERO,
            ),
        ] {
            assert!(
                !TradeService::sql_policy_receipt(&failed.into(), Some(&governance), &key)
                    .matches_governance()
            );
        }
        assert!(
            !TradeService::sql_policy_receipt(&original.clone().into(), Some(&governance), "wrong")
                .matches_governance()
        );
        assert!(
            !TradeService::sql_policy_receipt(&original.clone().into(), None, &key)
                .matches_governance()
        );
        assert_eq!(
            serde_json::to_value(SqlPolicyReceipt::unavailable()).unwrap(),
            json!({
                "schema":"okx.native-policy-sql-receipt/v1",
                "source":"account_sql",
                "state":"unavailable",
                "reason_code":"NATIVE_SQL_POLICY_UNAVAILABLE",
                "matches_governance":false
            })
        );
    }

    #[test]
    fn typed_diagnostic_access_and_trade_envelopes_keep_exact_wire() {
        let governance = fixture();
        let key = format!("okx:real:{}", "b".repeat(64));
        let access = TradeService::diagnostic_access_snapshot(Some(&governance), &key);
        assert!(access.allows_preflight_access());
        let access_wire = serde_json::to_value(access).unwrap();
        assert_eq!(access_wire["state"], "configured");
        assert_eq!(
            access_wire["limits"],
            serde_json::to_value(&governance.state.accounts[0].limits).unwrap()
        );
        assert_eq!(access_wire["revision"], 2);
        assert!(access_wire.get("reason_code").is_none());
        let unavailable = TradeService::diagnostic_access_snapshot(None, &key);
        assert!(!unavailable.allows_preflight_access());
        assert_eq!(
            serde_json::to_value(unavailable).unwrap(),
            json!({"state":"not_evaluated","reason_code":"AUTHORITY_UNAVAILABLE"})
        );
        let wire = completed_checked(json!({"operation":"preview"})).unwrap();
        let at = wire["as_of_ms"].as_i64().unwrap();
        assert_eq!(
            wire,
            json!({
                "status":"completed",
                "as_of_ms":at,
                "data":{"operation":"preview"},
                "quality":{"state":"not_evaluated"},
                "warnings":[]
            })
        );
        let unknown = TradeResult::from_outcome(uncertain("intent-1", "VENUE_REPLY_UNKNOWN"));
        assert_eq!(unknown.quality(), okx_ipc_contracts::DataQuality::Degraded);
        let wire = serde_json::to_value(unknown).unwrap();
        let at = wire["as_of_ms"].as_i64().unwrap();
        assert_eq!(
            wire,
            json!({
                "status":"unknown",
                "intent_id":"intent-1",
                "reason_code":"VENUE_REPLY_UNKNOWN",
                "scope":"intent",
                "retryable":false,
                "next_action":"trade.status",
                "as_of_ms":at
            })
        );
    }

    #[test]
    fn preview_typed_optional_evidence_preserves_explicit_nulls() {
        let costs = PreviewEntryCostsReadback {
            price_bound_usdt: "100".into(),
            notional_usdt: "10".into(),
            entry_fee_usdt: "0.01".into(),
            entry_total_usdt: "10.01".into(),
            entry_total_usd: "10.01".into(),
            usd_per_usdt: "1".into(),
            admission_fx_snapshot_state: "PENDING_INDEPENDENT_COST_SOURCES",
            entry_total_usd_basis: "QUOTED_FX_PREVIEW_NOT_FROZEN_ADMISSION",
            fee_rate: "0.001".into(),
            fee_model_currency: "USDT",
            actual_fee_settlement_currency: None,
            actual_fee_settlement_currency_state: "UNPROVEN",
            fee_rounding: "CEIL_0.000001",
            entry_cap_usd: None,
            account_entry_cap_usd: None,
            price_enforcement: "VENUE_LIMIT_OR_IOC_FOK",
            remaining_cap_for_unproven_costs_usd: None,
            all_in_entry_cost_proven: false,
            entry_budget_upper_reporting: None,
            entry_cost_proof_schema: "okx.entry-cost-proof/v1",
            entry_cost_reason_codes: vec!["UNPROVEN_COST_SOURCE"],
            other_costs: "UNAVAILABLE_NOT_INCLUDED",
        };
        assert_eq!(
            serde_json::to_value(costs).unwrap(),
            json!({
                "price_bound_usdt":"100",
                "notional_usdt":"10",
                "entry_fee_usdt":"0.01",
                "entry_total_usdt":"10.01",
                "entry_total_usd":"10.01",
                "usd_per_usdt":"1",
                "admission_fx_snapshot_state":"PENDING_INDEPENDENT_COST_SOURCES",
                "entry_total_usd_basis":"QUOTED_FX_PREVIEW_NOT_FROZEN_ADMISSION",
                "fee_rate":"0.001",
                "fee_model_currency":"USDT",
                "actual_fee_settlement_currency":null,
                "actual_fee_settlement_currency_state":"UNPROVEN",
                "fee_rounding":"CEIL_0.000001",
                "entry_cap_usd":null,
                "account_entry_cap_usd":null,
                "price_enforcement":"VENUE_LIMIT_OR_IOC_FOK",
                "remaining_cap_for_unproven_costs_usd":null,
                "all_in_entry_cost_proven":false,
                "entry_budget_upper_reporting":null,
                "entry_cost_proof_schema":"okx.entry-cost-proof/v1",
                "entry_cost_reason_codes":["UNPROVEN_COST_SOURCE"],
                "other_costs":"UNAVAILABLE_NOT_INCLUDED"
            })
        );
        assert_eq!(
            serde_json::to_value(PreviewCensusReadback::NotEvaluated {
                state: "not_evaluated",
            })
            .unwrap(),
            json!({"state":"not_evaluated"})
        );
        assert_eq!(
            serde_json::to_value(PreviewFinancialAdmissionReadback {
                state: "not_evaluated",
                reason_code: None,
                ready_for_post: false,
                instance_nav_complete: None,
                capital_scope: "account",
            })
            .unwrap(),
            json!({
                "state":"not_evaluated",
                "reason_code":null,
                "ready_for_post":false,
                "instance_nav_complete":null,
                "capital_scope":"account"
            })
        );
    }

    #[test]
    fn capabilities_and_preflight_typed_readbacks_do_not_invent_permission() {
        let access = DiagnosticAccess::NotEvaluated {
            state: "not_evaluated",
            reason_code: "AUTHORITY_UNAVAILABLE",
        };
        let capabilities = CapabilitiesReadback {
            schema: "okx.trade.capabilities/v1",
            account: "account".into(),
            order_types: ["limit", "market", "post_only", "ioc", "fok"],
            operations: ["open", "add", "reduce", "close", "replace"],
            protection: ["stop_price", "stop_distance_bps"],
            account_level: None,
            position_mode: None,
            api_key_permissions: None,
            observer: CapabilitiesObserverReadback {
                source: "observer_account_snapshot",
                permissions: None,
                source_received_at: None,
            },
            executor: ExecutorConfigReadback::Unavailable {
                state: "unavailable",
                source: "executor_okx_account_config",
                reason_code: "EXECUTOR_CONFIG_UNAVAILABLE",
            },
            account_source_received_at: None,
            account_source_fresh: false,
            governance: access,
            native_sql_policy: SqlPolicyReceipt::unavailable(),
            quality: "partial",
            admission_state: "not_evaluated",
            ready_for_post: false,
            reason_code: "NATIVE_SQL_POLICY_NOT_APPLIED",
        };
        let wire = serde_json::to_value(capabilities).unwrap();
        assert_eq!(wire["account_level"], Value::Null);
        assert_eq!(wire["position_mode"], Value::Null);
        assert_eq!(wire["api_key_permissions"], Value::Null);
        assert_eq!(wire["account_source_received_at"], Value::Null);
        assert_eq!(wire["observer"]["permissions"], Value::Null);
        assert_eq!(wire["observer"]["source_received_at"], Value::Null);
        assert_eq!(wire["executor"]["state"], "unavailable");
        assert_eq!(wire["native_sql_policy"]["state"], "unavailable");
        assert!(wire["native_sql_policy"].get("revision").is_none());
        assert_eq!(wire["ready_for_post"], false);
        assert_eq!(wire["reason_code"], "NATIVE_SQL_POLICY_NOT_APPLIED");

        let financial = okx_trade_execution::FinancialRisk {
            daily_loss_usd: Decimal::ZERO,
            drawdown_ratio: Decimal::ZERO,
            nav_complete: false,
            source_as_of: 1,
        };
        let preflight = PreflightReadback {
            schema: "okx.trade.preflight/v1",
            account: "account".into(),
            state: "blocked",
            ready_for_new_risk: false,
            reason_code: "READINESS_BLOCKERS",
            blockers: vec!["ACCOUNT_ACCESS_UNAVAILABLE", "NAV_SOURCE_INCOMPLETE"],
            account_source_fresh: false,
            identity_verified: false,
            financial_risk: financial,
            stops: 0,
            central_budget: None,
            side_effects: "none",
            quality: "partial",
        };
        let wire = serde_json::to_value(preflight).unwrap();
        assert_eq!(
            wire["blockers"],
            json!(["ACCOUNT_ACCESS_UNAVAILABLE", "NAV_SOURCE_INCOMPLETE"])
        );
        assert_eq!(wire["central_budget"], Value::Null);
        assert_eq!(wire["financial_risk"]["nav_complete"], false);
        assert_eq!(wire["ready_for_new_risk"], false);
        assert_eq!(wire["side_effects"], "none");
    }
}
