//! Product dispatcher; explicit account routing and bounded native responses.
use crate::finance_dispatch::FinanceDispatch;
use jiff::Timestamp;
use okx_ipc_contracts::{
    AGENT_RESPONSE_SCHEMA_V1, AgentFailure, AgentOperation, AgentRequest, AgentResponse,
    AgentResponseStatus, DataQuality, account_governance::CentralGovernanceSnapshot,
    trading::DiagnosticsView,
};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::str::FromStr;
use tracing::Instrument;
#[derive(Clone)]
pub struct DispatchContext {
    pub finance: FinanceDispatch,
}

// Product results have operation-owned shapes even though AgentResponse keeps
// its versioned, JSON-valued envelope. Do not change nullable monetary fields
// to omitted fields: callers already receive explicit JSON nulls.
#[derive(serde::Serialize)]
struct AccountSummaryCurrency {
    currency: String,
    equity: String,
    available: Option<String>,
}

#[derive(serde::Serialize)]
struct AccountSummaryResult {
    account: String,
    source_received_at: String,
    total_equity_usd: String,
    initial_margin_usd: Option<String>,
    notional_usd: Option<String>,
    position_count: usize,
    pending_order_count: usize,
    currencies: Vec<AccountSummaryCurrency>,
}

#[derive(serde::Serialize)]
struct MailboxTelemetryResult {
    contract: &'static str,
    installation_id: String,
}

#[cfg(test)]
#[path = "query_dispatch_tests.rs"]
mod public_dispatch_tests;
pub async fn dispatch(ctx: &DispatchContext, r: &AgentRequest) -> AgentResponse {
    dispatch_with_governance(ctx, r, None).await
}
pub async fn dispatch_with_governance(
    ctx: &DispatchContext,
    r: &AgentRequest,
    g: Option<&CentralGovernanceSnapshot>,
) -> AgentResponse {
    let span = tracing::info_span!(
        "product_invocation",
        invocation_id = r.request_id.as_str(),
        owner = "agent_dispatch"
    );
    let result = match r.validate() {
        Ok(()) => execute(ctx, r, g).instrument(span).await,
        Err(_) => Err("INVALID_COMMAND".into()),
    };
    response_for_operation(&r.request_id, result, &r.operation)
}

// Each operation carries its actual owner result to the single IPC boundary.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum OperationResult {
    Connect(Box<okx_ipc_contracts::accounts::VerifiedAccountConfig>),
    Trade(crate::trade_service::TradeResult),
    Strategies(crate::trade_service::StrategyResult),
    Portfolio(crate::portfolio::PortfolioResult),
    Diagnostics(Box<crate::diagnostics::DiagnosticResult>),
    AccountSummary(Box<AccountSummaryResult>),
    MailboxTelemetry(MailboxTelemetryResult),
}

impl OperationResult {
    fn quality(&self) -> DataQuality {
        match self {
            Self::Trade(report) => report.quality(),
            Self::Strategies(report) => report.quality(),
            Self::Portfolio(report) => report.quality(),
            Self::Diagnostics(report) => report.quality(),
            Self::Connect(_) | Self::AccountSummary(_) | Self::MailboxTelemetry(_) => {
                DataQuality::Fresh
            }
        }
    }
}

fn response_for_operation(
    id: &str,
    result: Result<OperationResult, String>,
    operation: &AgentOperation,
) -> AgentResponse {
    let mut reply = response(id, result);
    // A deferred source read may be retried, but a financial mutation with an
    // uncertain outcome must never acquire retry permission from an error's
    // text. In particular, neither Trade nor ConnectAccount is resubmitted.
    if !operation.direct_transport_read_only()
        && let Some(failure) = reply.failure.as_mut()
    {
        failure.retryable = false;
    }
    reply
}
/// Only reviewed, fixed owner reason codes may cross the public Agent boundary.
/// Owner errors are still strings internally (including third-party IO, SQL and
/// exchange errors); they must never become public code *or* public message.
#[derive(Clone, Copy)]
struct PublicFailure {
    code: &'static str,
    retryable: bool,
}

fn public_failure(owner_reason: &str) -> PublicFailure {
    // This exact producer prefix identifies an OKX admission deferral. Never
    // search for it inside arbitrary strings: doing so can misclassify an
    // unrelated failure as safe to retry. Do not forward its variable detail.
    if owner_reason.starts_with("OKX rate/backpressure defer:")
        || owner_reason.starts_with("public OKX market API error: OKX rate/backpressure defer:")
    {
        return PublicFailure {
            code: "MARKET_SOURCE_RETRYABLE",
            retryable: true,
        };
    }

    // Account connection may wrap a trusted fixed code inside the owner error
    // display. Strip only the known wrapper, then require an exact code match.
    let owner_reason = owner_reason
        .strip_prefix("native financial evidence capture task failed: ")
        .or_else(|| owner_reason.strip_prefix("account storage error: "))
        .unwrap_or(owner_reason);

    // StoreError::Sql/Io includes a platform error after this fixed prefix.
    // Expose the fixed classification, not a pathname or database error text.
    if owner_reason.starts_with("ACCOUNT_STORAGE_UNAVAILABLE:") {
        return PublicFailure {
            code: "ACCOUNT_STORAGE_UNAVAILABLE",
            retryable: false,
        };
    }

    // This is a recovery instruction to retry the *same* operation identity,
    // never permission for an automated financial request resubmission.
    if owner_reason
        .starts_with("ACCOUNT_CONNECTION_CATALOG_PUBLICATION_PENDING_RETRY_SAME_OPERATION:")
    {
        return PublicFailure {
            code: "ACCOUNT_CONNECTION_CATALOG_PUBLICATION_PENDING_RETRY_SAME_OPERATION",
            retryable: false,
        };
    }

    let code = match owner_reason {
        // Agent validation, product ownership, account evidence and summaries.
        "INVALID_COMMAND" => "INVALID_COMMAND",
        "EXPLICIT_ACCOUNT_REQUIRED" => "EXPLICIT_ACCOUNT_REQUIRED",
        "RESEARCH_OWNER_REQUIRED" => "RESEARCH_OWNER_REQUIRED",
        "SERIALIZATION_FAILED" => "SERIALIZATION_FAILED",
        "MARKET_SOURCE_RETRYABLE" => "MARKET_SOURCE_RETRYABLE",
        "ACCOUNT_UNAVAILABLE" => "ACCOUNT_UNAVAILABLE",
        "WAITING_ACCOUNT_EVIDENCE" => "WAITING_ACCOUNT_EVIDENCE",
        "ACCOUNT_SOURCE_TIME_INVALID" => "ACCOUNT_SOURCE_TIME_INVALID",
        // Native Finance bootstrap and availability.
        "FINANCE_INSTALLATION_NOT_INITIALIZED" => "FINANCE_INSTALLATION_NOT_INITIALIZED",
        "FINANCE_AUTHORITY_INVALID" => "FINANCE_AUTHORITY_INVALID",
        "FINANCE_STOPPED" => "FINANCE_STOPPED",
        "FINANCE_AUTHORITY_UNAVAILABLE" => "FINANCE_AUTHORITY_UNAVAILABLE",
        "FINANCE_FILE_FORMAT_UNKNOWN" => "FINANCE_FILE_FORMAT_UNKNOWN",
        "FINANCE_INSTALLATION_IDENTITY_MISMATCH" => "FINANCE_INSTALLATION_IDENTITY_MISMATCH",
        "FINANCE_CAMPAIGN_IDENTITY_MISMATCH" => "FINANCE_CAMPAIGN_IDENTITY_MISMATCH",
        "FINANCE_EXPECTED_CAMPAIGN_REQUIRED" => "FINANCE_EXPECTED_CAMPAIGN_REQUIRED",
        "FINANCE_STOPPED_CATALOG_COHORT_INVALID" => "FINANCE_STOPPED_CATALOG_COHORT_INVALID",
        "FINANCE_STOPPED_MANIFEST_INVALID" => "FINANCE_STOPPED_MANIFEST_INVALID",
        "FINANCE_STOPPED_ACCOUNT_CONNECTION_DISABLED" => {
            "FINANCE_STOPPED_ACCOUNT_CONNECTION_DISABLED"
        }
        "FINANCE_STORAGE_BUSY" => "FINANCE_STORAGE_BUSY",
        "FINANCE_STORAGE_CORRUPT" => "FINANCE_STORAGE_CORRUPT",
        "UNIFIED_FINANCE_WRITER_BUSY" => "UNIFIED_FINANCE_WRITER_BUSY",
        "ACCOUNT_CATALOG_INVALID" => "ACCOUNT_CATALOG_INVALID",
        "ACCOUNT_STORAGE_UNAVAILABLE" => "ACCOUNT_STORAGE_UNAVAILABLE",
        "ACCOUNT_STORAGE_BACKPRESSURE" => "ACCOUNT_STORAGE_BACKPRESSURE",
        "ACCOUNT_STORAGE_DEADLINE" => "ACCOUNT_STORAGE_DEADLINE",
        "ACCOUNT_QUEUE_DEADLINE" => "ACCOUNT_QUEUE_DEADLINE",
        "ACCOUNT_WRITER_ALREADY_RUNNING" => "ACCOUNT_WRITER_ALREADY_RUNNING",
        "ACCOUNT_ALREADY_CONNECTED" => "ACCOUNT_ALREADY_CONNECTED",
        "ACCOUNT_IDENTITY_MISMATCH" => "ACCOUNT_IDENTITY_MISMATCH",
        "ACCOUNT_CONNECTION_CATALOG_PUBLICATION_PENDING_RETRY_SAME_OPERATION" => {
            "ACCOUNT_CONNECTION_CATALOG_PUBLICATION_PENDING_RETRY_SAME_OPERATION"
        }
        "ACCOUNT_CREDENTIAL_IDENTITY_OR_PERMISSIONS_INVALID" => {
            "ACCOUNT_CREDENTIAL_IDENTITY_OR_PERMISSIONS_INVALID"
        }
        "ACCOUNT_NOT_CONNECTED" => "ACCOUNT_NOT_CONNECTED",
        "ACCOUNT_NEW_RISK_PAUSED" => "ACCOUNT_NEW_RISK_PAUSED",
        "ACCOUNT_SOURCE_GENERATION_UNVERIFIED" => "ACCOUNT_SOURCE_GENERATION_UNVERIFIED",
        "NATIVE_QUEUE_FULL" => "NATIVE_QUEUE_FULL",
        "NATIVE_DIAGNOSTICS_BUSY" => "NATIVE_DIAGNOSTICS_BUSY",
        // Owner diagnostics and account-bound read-only portfolio views.
        "INVALID_DIAGNOSTICS_VIEW" => "INVALID_DIAGNOSTICS_VIEW",
        "OPERATION_REFERENCE_REQUIRED" => "OPERATION_REFERENCE_REQUIRED",
        "ACCOUNT_REQUIRED" => "ACCOUNT_REQUIRED",
        "ACCOUNT_ROUTE_MISMATCH" => "ACCOUNT_ROUTE_MISMATCH",
        "ACCOUNT_ROUTING_BUSY" => "ACCOUNT_ROUTING_BUSY",
        "INVALID_DIAGNOSTICS_LIMIT" => "INVALID_DIAGNOSTICS_LIMIT",
        "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT" => "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT",
        "CURSOR_SNAPSHOT_CHANGED" => "CURSOR_SNAPSHOT_CHANGED",
        "RANGE_OVERFLOW" => "RANGE_OVERFLOW",
        "DUPLICATE_ACCOUNT" => "DUPLICATE_ACCOUNT",
        "INVALID_CURSOR" => "INVALID_CURSOR",
        "CURSOR_QUERY_MISMATCH" => "CURSOR_QUERY_MISMATCH",
        "HISTORY_ROW_TOO_LARGE" => "HISTORY_ROW_TOO_LARGE",
        "SUMMARY_ROW_TOO_LARGE" => "SUMMARY_ROW_TOO_LARGE",
        "MONEY_OVERFLOW" => "MONEY_OVERFLOW",
        "ANALYTICS_SOURCE_NOT_READY" => "ANALYTICS_SOURCE_NOT_READY",
        // Native financial authority and preflight barriers.
        "AUTHORITY_UNAVAILABLE" => "AUTHORITY_UNAVAILABLE",
        "CENTRAL_BUDGET_MISSING" => "CENTRAL_BUDGET_MISSING",
        "ACCOUNT_ACCESS_MISSING" => "ACCOUNT_ACCESS_MISSING",
        "ACCOUNT_ACCESS_UNAVAILABLE" => "ACCOUNT_ACCESS_UNAVAILABLE",
        "PREVIEW_AUTHORITY_NOT_APPLIED" => "PREVIEW_AUTHORITY_NOT_APPLIED",
        "NATIVE_SQL_POLICY_NOT_APPLIED" => "NATIVE_SQL_POLICY_NOT_APPLIED",
        "NATIVE_SQL_POLICY_UNAVAILABLE" => "NATIVE_SQL_POLICY_UNAVAILABLE",
        "INVALID_TRADE_REQUEST" => "INVALID_TRADE_REQUEST",
        "INVALID_EXACT_DECIMAL" => "INVALID_EXACT_DECIMAL",
        "INVALID_STRATEGY_REQUEST" => "INVALID_STRATEGY_REQUEST",
        "INVALID_BUDGET" => "INVALID_BUDGET",
        "INVALID_CAMPAIGN_BUDGET" => "INVALID_CAMPAIGN_BUDGET",
        "INVALID_CAPITAL_AMOUNT" => "INVALID_CAPITAL_AMOUNT",
        "INSTRUMENT_RULES_UNAVAILABLE" => "INSTRUMENT_RULES_UNAVAILABLE",
        "INSTALLATION_POLICY_MISMATCH" => "INSTALLATION_POLICY_MISMATCH",
        "POLICY_REVISION_CONFLICT" => "POLICY_REVISION_CONFLICT",
        "INSTANCE_REVISION_CONFLICT" => "INSTANCE_REVISION_CONFLICT",
        "INSTANCE_REVISION_OVERFLOW" => "INSTANCE_REVISION_OVERFLOW",
        "CAPITAL_AUTHORITY_REVISION_INVALID" => "CAPITAL_AUTHORITY_REVISION_INVALID",
        "STRATEGY_CONFIGURATION_DIGEST_MISMATCH" => "STRATEGY_CONFIGURATION_DIGEST_MISMATCH",
        "STRATEGY_UPDATE_REQUIRES_STOPPED" => "STRATEGY_UPDATE_REQUIRES_STOPPED",
        "CAPITAL_AUTHORITY_REVISION_MISMATCH" => "CAPITAL_AUTHORITY_REVISION_MISMATCH",
        "STRATEGY_CONFIGURATION_CORRUPT" => "STRATEGY_CONFIGURATION_CORRUPT",
        "STRATEGY_CONFIGURATION_INVALID" => "STRATEGY_CONFIGURATION_INVALID",
        "STRATEGY_EXECUTION_POLICY_REQUIRED" => "STRATEGY_EXECUTION_POLICY_REQUIRED",
        "STRATEGY_EXECUTION_POLICY_INVALID" => "STRATEGY_EXECUTION_POLICY_INVALID",
        "STRATEGY_DEFINITION_UNSUPPORTED" => "STRATEGY_DEFINITION_UNSUPPORTED",
        "STRATEGY_HISTORY_UNAVAILABLE" => "STRATEGY_HISTORY_UNAVAILABLE",
        "STRATEGY_PARAMETERS_INVALID" => "STRATEGY_PARAMETERS_INVALID",
        "STRATEGY_POLICY_REVISION_INVALID" => "STRATEGY_POLICY_REVISION_INVALID",
        "STRATEGY_RECEIPT_CORRUPT" => "STRATEGY_RECEIPT_CORRUPT",
        "STRATEGY_RESTORE_REVISION_INVALID" => "STRATEGY_RESTORE_REVISION_INVALID",
        "STRATEGY_VERSION_CHANGED" => "STRATEGY_VERSION_CHANGED",
        "STRATEGY_MUTATION_REQUIRED" => "STRATEGY_MUTATION_REQUIRED",
        "STRATEGY_INSTANCE_NOT_FOUND" => "STRATEGY_INSTANCE_NOT_FOUND",
        "INTENT_NOT_FOUND" => "INTENT_NOT_FOUND",
        "COMMAND_EXPIRED" => "COMMAND_EXPIRED",
        "COMMAND_EXPIRED_BEFORE_SEND" => "COMMAND_EXPIRED_BEFORE_SEND",
        "IDEMPOTENCY_CONFLICT" => "IDEMPOTENCY_CONFLICT",
        "ACCOUNT_MUTATION_BUSY" => "ACCOUNT_MUTATION_BUSY",
        "BASELINE_RECONCILIATION_REQUIRED" => "BASELINE_RECONCILIATION_REQUIRED",
        "EXECUTE_REQUIRED" => "EXECUTE_REQUIRED",
        "POLICY_CHANGED" => "POLICY_CHANGED",
        "POLICY_CHANGED_BEFORE_SEND" => "POLICY_CHANGED_BEFORE_SEND",
        "RESERVATION_KEY_MISSING" => "RESERVATION_KEY_MISSING",
        "RESERVATION_SEQUENCE_MISSING" => "RESERVATION_SEQUENCE_MISSING",
        "ACCOUNT_MUTATION_BUSY_STATUS_NOT_EVALUATED_NO_RESUBMIT" => {
            "ACCOUNT_MUTATION_BUSY_STATUS_NOT_EVALUATED_NO_RESUBMIT"
        }
        "POST_FENCE_OUTCOME_UNKNOWN_NO_POST" => "POST_FENCE_OUTCOME_UNKNOWN_NO_POST",
        "EXCHANGE_ACK_UNVERIFIED_NO_REPOST" => "EXCHANGE_ACK_UNVERIFIED_NO_REPOST",
        "EXCHANGE_POST_OUTCOME_UNKNOWN" => "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "NATIVE_RESERVE_OUTCOME_UNKNOWN" => "NATIVE_RESERVE_OUTCOME_UNKNOWN",
        "NATIVE_SEND_CLAIM_MISSING_NO_POST" => "NATIVE_SEND_CLAIM_MISSING_NO_POST",
        "PRE_RESERVE_LOCAL_REJECTION_UNCONFIRMED_NO_RESUBMIT" => {
            "PRE_RESERVE_LOCAL_REJECTION_UNCONFIRMED_NO_RESUBMIT"
        }
        "NATIVE_RESERVE_DENIAL_COMMIT_UNCONFIRMED_NO_RESUBMIT" => {
            "NATIVE_RESERVE_DENIAL_COMMIT_UNCONFIRMED_NO_RESUBMIT"
        }
        // Exact safety/evidence codes used by financial execution. None of
        // these implies permission to repeat a potentially delivered order.
        "EMERGENCY_EXPOSURE_SOURCE_UNVERIFIED" => "EMERGENCY_EXPOSURE_SOURCE_UNVERIFIED",
        "EMERGENCY_EXPOSURE_SQL_VENUE_MISMATCH" => "EMERGENCY_EXPOSURE_SQL_VENUE_MISMATCH",
        "EMERGENCY_SIGNED_POSITION_MISSING" => "EMERGENCY_SIGNED_POSITION_MISSING",
        "ENTRY_ACCOUNT_CAP_MISSING" => "ENTRY_ACCOUNT_CAP_MISSING",
        "ENTRY_ADMISSION_QUOTE_SERIALIZATION_FAILED" => {
            "ENTRY_ADMISSION_QUOTE_SERIALIZATION_FAILED"
        }
        "ENTRY_ADMISSION_READBACK_MISMATCH" => "ENTRY_ADMISSION_READBACK_MISMATCH",
        "ENTRY_ALL_IN_COST_UNPROVEN" => "ENTRY_ALL_IN_COST_UNPROVEN",
        "ENTRY_BUDGET_BOUND_BREACH_INVALID" => "ENTRY_BUDGET_BOUND_BREACH_INVALID",
        "ENTRY_CAMPAIGN_LIMIT_MISSING" => "ENTRY_CAMPAIGN_LIMIT_MISSING",
        "ENTRY_CAMPAIGN_ORIGIN_INVALID" => "ENTRY_CAMPAIGN_ORIGIN_INVALID",
        "ENTRY_CAMPAIGN_ORIGIN_MISMATCH" => "ENTRY_CAMPAIGN_ORIGIN_MISMATCH",
        "ENTRY_CAMPAIGN_ORIGIN_UNPROVEN" => "ENTRY_CAMPAIGN_ORIGIN_UNPROVEN",
        "ENTRY_FEE_EXCHANGE_TIME_INVALID" => "ENTRY_FEE_EXCHANGE_TIME_INVALID",
        "ENTRY_FILL_VENUE_IDENTITY_MISMATCH" => "ENTRY_FILL_VENUE_IDENTITY_MISMATCH",
        "ENTRY_FILL_VENUE_QUANTITY_MISMATCH" => "ENTRY_FILL_VENUE_QUANTITY_MISMATCH",
        "ENTRY_FILL_VENUE_STATE_UNKNOWN" => "ENTRY_FILL_VENUE_STATE_UNKNOWN",
        "ENTRY_FILL_VENUE_TIME_UNCOVERED" => "ENTRY_FILL_VENUE_TIME_UNCOVERED",
        "ENTRY_FILL_VENUE_TIME_UNVERIFIED" => "ENTRY_FILL_VENUE_TIME_UNVERIFIED",
        "ENTRY_INSTRUMENT_RULES_UNAVAILABLE" => "ENTRY_INSTRUMENT_RULES_UNAVAILABLE",
        "ENTRY_OPENING_BILL_UNPROVEN" => "ENTRY_OPENING_BILL_UNPROVEN",
        "ENTRY_OPENING_CAPTURE_PENDING" => "ENTRY_OPENING_CAPTURE_PENDING",
        "ENTRY_OPENING_CENTRAL_BUDGET_MISSING" => "ENTRY_OPENING_CENTRAL_BUDGET_MISSING",
        "ENTRY_OPENING_CENTRAL_SUMMARY_UNAVAILABLE" => "ENTRY_OPENING_CENTRAL_SUMMARY_UNAVAILABLE",
        "ENTRY_OPENING_COHORT_INVALID" => "ENTRY_OPENING_COHORT_INVALID",
        "ENTRY_OPENING_COHORT_UNAVAILABLE" => "ENTRY_OPENING_COHORT_UNAVAILABLE",
        "ENTRY_OPENING_CUTOFF_INVALID" => "ENTRY_OPENING_CUTOFF_INVALID",
        "ENTRY_OPENING_DUPLICATE_VENUE_ID" => "ENTRY_OPENING_DUPLICATE_VENUE_ID",
        "ENTRY_OPENING_IDENTITY_UNVERIFIED" => "ENTRY_OPENING_IDENTITY_UNVERIFIED",
        "ENTRY_OPENING_INVALID_FILL" => "ENTRY_OPENING_INVALID_FILL",
        "ENTRY_OPENING_ORDER_UNPROVEN" => "ENTRY_OPENING_ORDER_UNPROVEN",
        "ENTRY_OPENING_SOURCE_INVALID" => "ENTRY_OPENING_SOURCE_INVALID",
        "ENTRY_OPENING_STANDALONE_BILL_UNCLASSIFIED" => {
            "ENTRY_OPENING_STANDALONE_BILL_UNCLASSIFIED"
        }
        "ENTRY_OPENING_TIME_INVALID" => "ENTRY_OPENING_TIME_INVALID",
        "ENTRY_OPENING_UNSUPPORTED_OR_UNCLASSIFIED_MONEY" => {
            "ENTRY_OPENING_UNSUPPORTED_OR_UNCLASSIFIED_MONEY"
        }
        "ENTRY_PROOF_COMPONENTS_UNVERIFIED" => "ENTRY_PROOF_COMPONENTS_UNVERIFIED",
        "ENTRY_QUOTE_EXCEEDS_ACCOUNT_CAP" => "ENTRY_QUOTE_EXCEEDS_ACCOUNT_CAP",
        "ENTRY_QUOTE_READBACK_MISMATCH" => "ENTRY_QUOTE_READBACK_MISMATCH",
        "EXCHANGE_ORDER_STATE_UNKNOWN" => "EXCHANGE_ORDER_STATE_UNKNOWN",
        "NATIVE_RESERVE_DURABLE_RECEIPT_MISMATCH" => "NATIVE_RESERVE_DURABLE_RECEIPT_MISMATCH",
        "ORDER_READBACK_FILLED_SIZE_INVALID" => "ORDER_READBACK_FILLED_SIZE_INVALID",
        "ORDER_READBACK_IDENTITY_MISMATCH" => "ORDER_READBACK_IDENTITY_MISMATCH",
        "ORDER_READBACK_INCOMPLETE_NO_RESUBMIT" => "ORDER_READBACK_INCOMPLETE_NO_RESUBMIT",
        "ORDER_READBACK_PLAN_MISMATCH" => "ORDER_READBACK_PLAN_MISMATCH",
        "POST_ACCOUNT_POSITION_MODE_UNVERIFIED" => "POST_ACCOUNT_POSITION_MODE_UNVERIFIED",
        "POST_ENTRY_ACCOUNT_CHANGED" => "POST_ENTRY_ACCOUNT_CHANGED",
        "POST_ENTRY_CONTRACT_VALUE_MISSING" => "POST_ENTRY_CONTRACT_VALUE_MISSING",
        "POST_FENCE_RECEIPT_BINDING_MISMATCH" => "POST_FENCE_RECEIPT_BINDING_MISMATCH",
        "POST_HELD_ACCOUNT_EVIDENCE_STALE" => "POST_HELD_ACCOUNT_EVIDENCE_STALE",
        "POST_HELD_ACCOUNT_IDENTITY_CHANGED" => "POST_HELD_ACCOUNT_IDENTITY_CHANGED",
        "POST_HELD_CAUSAL_TIME_INVALID" => "POST_HELD_CAUSAL_TIME_INVALID",
        "POST_HELD_SELECTED_WITNESS_MISSING" => "POST_HELD_SELECTED_WITNESS_MISSING",
        "POST_HELD_SOURCE_GENERATION_CHANGED" => "POST_HELD_SOURCE_GENERATION_CHANGED",
        "POST_HELD_SOURCE_GENERATION_UNVERIFIED" => "POST_HELD_SOURCE_GENERATION_UNVERIFIED",
        "POST_HELD_SOURCE_TIME_INVALID" => "POST_HELD_SOURCE_TIME_INVALID",
        "SAFETY_CANCEL_NOT_CONFIRMED_NO_RESUBMIT" => "SAFETY_CANCEL_NOT_CONFIRMED_NO_RESUBMIT",
        "SAFETY_CANCEL_ORDER_STATE_UNVERIFIED" => "SAFETY_CANCEL_ORDER_STATE_UNVERIFIED",
        "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT" => "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT",
        "SAFETY_CANCEL_READBACK_PENDING_NO_RESUBMIT" => {
            "SAFETY_CANCEL_READBACK_PENDING_NO_RESUBMIT"
        }
        "CLOSE_LOT_MIXED_DIRECTIONS" => "CLOSE_LOT_MIXED_DIRECTIONS",
        "CLOSE_LOT_QUANTITY_OVERFLOW" => "CLOSE_LOT_QUANTITY_OVERFLOW",
        "CLOSE_LOT_QUANTITY_UNVERIFIED" => "CLOSE_LOT_QUANTITY_UNVERIFIED",
        "CLOSE_LOT_SIDE_UNATTESTED" => "CLOSE_LOT_SIDE_UNATTESTED",
        "NO_ATTRIBUTED_POSITION_TO_CLOSE" => "NO_ATTRIBUTED_POSITION_TO_CLOSE",
        "POSITION_QUANTITY_UNVERIFIED" => "POSITION_QUANTITY_UNVERIFIED",
        "PROTECTION_CLIENT_ID_INVALID" => "PROTECTION_CLIENT_ID_INVALID",
        "PROTECTION_LIVE_SOURCE_UNVERIFIED" => "PROTECTION_LIVE_SOURCE_UNVERIFIED",
        "PROTECTION_STILL_REQUIRED" => "PROTECTION_STILL_REQUIRED",
        "REDUCE_SIGNED_POSITION_MISSING" => "REDUCE_SIGNED_POSITION_MISSING",
        "REDUCE_VENUE_READBACK_MISSING" => "REDUCE_VENUE_READBACK_MISSING",
        "REPLACE_CANCELED_READBACK_UNPROVEN" => "REPLACE_CANCELED_READBACK_UNPROVEN",
        "REPLACE_PARTIAL_FILL_REQUIRES_EXPLICIT_CLOSE" => {
            "REPLACE_PARTIAL_FILL_REQUIRES_EXPLICIT_CLOSE"
        }
        "STOP_PRICE_MISSING" => "STOP_PRICE_MISSING",
        "TERMINAL_ORDER_IDENTITY_MISMATCH" => "TERMINAL_ORDER_IDENTITY_MISMATCH",
        "TERMINAL_ORDER_IDENTITY_OR_SIZE_UNVERIFIED" => {
            "TERMINAL_ORDER_IDENTITY_OR_SIZE_UNVERIFIED"
        }
        "TERMINAL_ORDER_READBACK_MISSING" => "TERMINAL_ORDER_READBACK_MISSING",
        "TERMINAL_ORDER_STATE_UNVERIFIED" => "TERMINAL_ORDER_STATE_UNVERIFIED",
        "TERMINAL_ORDER_UPDATE_TIME_INVALID" => "TERMINAL_ORDER_UPDATE_TIME_INVALID",
        "VENUE_POSITION_QUANTITY_OVERFLOW" => "VENUE_POSITION_QUANTITY_OVERFLOW",
        "VENUE_POSITION_QUANTITY_UNVERIFIED" => "VENUE_POSITION_QUANTITY_UNVERIFIED",
        "VENUE_POSITION_SIDE_QUANTITY_MISMATCH" => "VENUE_POSITION_SIDE_QUANTITY_MISMATCH",
        "VENUE_POSITION_SIDE_UNVERIFIED" => "VENUE_POSITION_SIDE_UNVERIFIED",
        "PROTECTION_SHRINK_REDUCTION_UNVERIFIED" => "PROTECTION_SHRINK_REDUCTION_UNVERIFIED",
        "PROTECTION_SHRINK_REDUCE_FILL_UNVERIFIED" => "PROTECTION_SHRINK_REDUCE_FILL_UNVERIFIED",
        "PROTECTION_SHRINK_CLIENT_ID_INVALID" => "PROTECTION_SHRINK_CLIENT_ID_INVALID",
        "PROTECTION_SHRINK_STOP_ID_MISMATCH" => "PROTECTION_SHRINK_STOP_ID_MISMATCH",
        "PROTECTION_SHRINK_VERIFIED_RECEIPT_MISMATCH" => {
            "PROTECTION_SHRINK_VERIFIED_RECEIPT_MISMATCH"
        }
        "PROTECTION_SHRINK_OPERATION_CONFLICT" => "PROTECTION_SHRINK_OPERATION_CONFLICT",
        "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT" => {
            "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT"
        }
        "PROTECTION_SHRINK_ORIGINAL_STOP_PRICE_MISSING" => {
            "PROTECTION_SHRINK_ORIGINAL_STOP_PRICE_MISSING"
        }
        "PROTECTION_SHRINK_ORIGINAL_VOLUME_MISMATCH" => {
            "PROTECTION_SHRINK_ORIGINAL_VOLUME_MISMATCH"
        }
        "PROTECTION_SHRINK_ACK_UNVERIFIED_NO_RESUBMIT" => {
            "PROTECTION_SHRINK_ACK_UNVERIFIED_NO_RESUBMIT"
        }
        "POST_CLAIM_IDENTITY_MISMATCH" => "POST_CLAIM_IDENTITY_MISMATCH",
        "ENTRY_COLLATERAL_INSUFFICIENT" => "ENTRY_COLLATERAL_INSUFFICIENT",
        "ENTRY_BUDGET_EXCEEDED" => "ENTRY_BUDGET_EXCEEDED",
        "ENTRY_BUDGET_INVALID" => "ENTRY_BUDGET_INVALID",
        "ENTRY_BUDGET_REQUIRES_INCREASE" => "ENTRY_BUDGET_REQUIRES_INCREASE",
        "ENTRY_AVAILABLE_BALANCE_UNPROVEN" => "ENTRY_AVAILABLE_BALANCE_UNPROVEN",
        "INSUFFICIENT_MARGIN" => "INSUFFICIENT_MARGIN",
        "INSTRUMENT_NOT_ALLOWED" => "INSTRUMENT_NOT_ALLOWED",
        "NO_EXECUTABLE_PRICE_WITHIN_SLIPPAGE" => "NO_EXECUTABLE_PRICE_WITHIN_SLIPPAGE",
        "QUANTITY_NOT_ON_VENUE_LOT" => "QUANTITY_NOT_ON_VENUE_LOT",
        "COHORT_EVIDENCE_INCOMPLETE" => "COHORT_EVIDENCE_INCOMPLETE",
        "COHORT_UNRESOLVED_POST_OUTCOME" => "COHORT_UNRESOLVED_POST_OUTCOME",
        "COHORT_UNRESOLVED_RESERVE_ATTEMPT" => "COHORT_UNRESOLVED_RESERVE_ATTEMPT",
        "COHORT_UNMANAGED_EXTERNAL_EXPOSURE" => "COHORT_UNMANAGED_EXTERNAL_EXPOSURE",
        "COHORT_SOURCE_GENERATION_CHANGED" => "COHORT_SOURCE_GENERATION_CHANGED",
        "STORAGE_RECOVERY_INCOMPLETE" => "STORAGE_RECOVERY_INCOMPLETE",
        "STORAGE_RECOVERY_RESERVATION_UNRESOLVED" => "STORAGE_RECOVERY_RESERVATION_UNRESOLVED",
        // An unrecognized owner reason is untrusted even if it looks like a
        // well-formed SCREAMING_SNAKE_CASE code.
        _ => "OWNER_FAILURE",
    };
    PublicFailure {
        code,
        retryable: false,
    }
}

/// Transport failures before dispatch have no operation result to serialize.
pub(crate) fn rejected_response(id: &str, reason: &str) -> AgentResponse {
    response(id, Err(reason.to_owned()))
}

fn response(id: &str, result: Result<OperationResult, String>) -> AgentResponse {
    seal_response(
        id,
        result.and_then(|report| {
            let quality = report.quality();
            serde_json::to_value(report)
                .map(|wire| (wire, quality))
                .map_err(|_| "SERIALIZATION_FAILED".into())
        }),
    )
}

fn seal_response(id: &str, result: Result<(Value, DataQuality), String>) -> AgentResponse {
    let (status, data, failure, quality) = match result {
        Ok((v, quality)) => (AgentResponseStatus::Completed, Some(v), None, quality),
        Err(owner_reason) => {
            let public = public_failure(&owner_reason);
            (
                AgentResponseStatus::Rejected,
                None,
                Some(AgentFailure {
                    message: public.code.into(),
                    code: public.code.into(),
                    retryable: public.retryable,
                }),
                DataQuality::NotReady,
            )
        }
    };
    AgentResponse {
        schema: AGENT_RESPONSE_SCHEMA_V1.into(),
        request_id: id.into(),
        status,
        generated_at: Timestamp::now().to_string(),
        quality,
        result_schema: Some("okx.product/v1".into()),
        result: data,
        failure,
        warnings: vec![],
    }
}
async fn execute(
    ctx: &DispatchContext,
    r: &AgentRequest,
    g: Option<&CentralGovernanceSnapshot>,
) -> Result<OperationResult, String> {
    let account = r.account.as_deref();
    if r.operation.requires_account() && account.is_none() {
        return Err("EXPLICIT_ACCOUNT_REQUIRED".into());
    }
    match &r.operation {
        AgentOperation::ConnectAccount {
            credential_ref,
            alias,
            operation_id,
            request_digest,
        } => {
            let c = ctx
                .finance
                .accounts()?
                .connect(credential_ref, alias, operation_id, request_digest)
                .await
                .map_err(|e| e.to_string())?;
            Ok(OperationResult::Connect(Box::new(c)))
        }
        AgentOperation::MarketCapabilities
        | AgentOperation::MarketMicrostructure { .. }
        | AgentOperation::FindInstruments { .. }
        | AgentOperation::MarketOverview { .. } => Err("RESEARCH_OWNER_REQUIRED".into()),
        AgentOperation::Trade { request } => ctx
            .finance
            .trade()?
            .trade_with_invocation(
                account.unwrap_or_default(),
                request,
                g,
                Some(crate::trade_service::TradeInvocation {
                    request_id: &r.request_id,
                    origin: if matches!(
                        request,
                        okx_ipc_contracts::trading::TradeRequest::Status { .. }
                    ) {
                        "agent_request.trade.status"
                    } else {
                        "agent_request.trade"
                    },
                }),
            )
            .await
            .map(OperationResult::Trade),
        AgentOperation::Strategies { request } => ctx
            .finance
            .trade()?
            .strategy_result(account.unwrap_or_default(), request, g)
            .await
            .map(OperationResult::Strategies),
        AgentOperation::Portfolio { request } => {
            crate::portfolio::portfolio(ctx.finance.accounts()?, request, ctx.finance.trade()?)
                .await
                .map(OperationResult::Portfolio)
        }
        AgentOperation::Diagnostics { request }
            if request.view == Some(DiagnosticsView::Research) =>
        {
            Err("RESEARCH_OWNER_REQUIRED".into())
        }
        AgentOperation::Diagnostics { request } => {
            crate::diagnostics::diagnostics(ctx, request, account)
                .await
                .map(|report| OperationResult::Diagnostics(Box::new(report)))
        }
        AgentOperation::AccountSummary => {
            let a = ctx
                .finance
                .accounts()?
                .resolve(account.unwrap_or_default())
                .await
                .ok_or("ACCOUNT_UNAVAILABLE")?;
            let snapshot = a
                .latest_snapshot
                .read()
                .await
                .clone()
                .ok_or("WAITING_ACCOUNT_EVIDENCE")?;
            let observed = jiff::Timestamp::from_str(&snapshot.source_received_at)
                .map_err(|_| "ACCOUNT_SOURCE_TIME_INVALID")?
                .as_millisecond();
            let now = Timestamp::now().as_millisecond();
            if !crate::config::evidence_fresh(observed, now, crate::config::ACCOUNT_MAX_AGE_MS) {
                return Err("WAITING_ACCOUNT_EVIDENCE".into());
            }
            let result = AccountSummaryResult {
                account: a.configuration.account_key.wire(),
                source_received_at: snapshot.source_received_at.clone(),
                total_equity_usd: snapshot.balance.total_equity_usd.clone(),
                initial_margin_usd: snapshot.balance.initial_margin_requirement_usd.clone(),
                notional_usd: snapshot.balance.notional_usd.clone(),
                position_count: snapshot.positions.len(),
                pending_order_count: snapshot.pending_orders.len(),
                currencies: snapshot
                    .balance
                    .details
                    .iter()
                    .take(16)
                    .map(|detail| AccountSummaryCurrency {
                        currency: detail.currency.clone(),
                        equity: detail.equity.clone(),
                        available: detail.available_equity.clone(),
                    })
                    .collect(),
            };
            Ok(OperationResult::AccountSummary(Box::new(result)))
        }
        AgentOperation::MailboxTelemetry => {
            Ok(OperationResult::MailboxTelemetry(MailboxTelemetryResult {
                contract: "okx.product/v1",
                installation_id: ctx.finance.accounts()?.installation_id().to_owned(),
            }))
        }
        // In `cargo check --all-targets`, Cargo can unify the test-only IPC
        // feature into an ordinary library build even though `cfg(test)` is
        // false for that target. Reject only the retired Research variants;
        // this arm MUST remain last, after Trade/Strategies/Diagnostics.
        #[allow(unreachable_patterns)]
        _ => Err("RESEARCH_OWNER_REQUIRED".into()),
    }
}
