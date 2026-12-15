//! Sole durable owner of operations created after T0. No import or implicit initialization.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};
#[cfg(test)]
#[path = "account_store_tests.rs"]
mod tests;

#[path = "account_source_state.rs"]
mod source_state;
#[path = "account_source_stops.rs"]
mod source_stops;
pub use source_state::{AccountSourceCursors, AccountSourceState};

#[path = "account_nav_projection.rs"]
mod nav_projection;
pub use nav_projection::{AccountNavSnapshot, build_account_nav_page};

#[path = "account_finance_report.rs"]
mod finance_report;
pub use finance_report::{FinanceReportQuery, FinanceReportSnapshot, FinanceReportView};
#[path = "account_capital_command.rs"]
mod capital_command;
pub use capital_command::{CapitalAssignmentCommand, CapitalAssignmentResult};
#[path = "account_reserve_source.rs"]
mod reserve_source;
pub use reserve_source::AccountReserveSource;
#[path = "account_authority_reads.rs"]
mod authority_reads;
pub use authority_reads::{AccountPolicySnapshot, CentralReceiptView};
#[path = "account_financial_admission.rs"]
mod financial_admission;
pub(crate) use self::sql::finance_installation::CURRENT_SCHEMA_VERSION;
pub use self::sql::finance_installation::{FinanceInstallationReceipt, NewFinanceInstallation};
pub use financial_admission::{
    FinancialAdmissionRequest, StrategyFinancialAdmissionLimits, instance_nav_gate,
};
#[path = "account_trade_reads.rs"]
mod trade_reads;
pub use trade_reads::{
    TradeDiagnosticSubject, TradeIntentLookup, TradeIntentReadback, TradeSubjectDiagnosticSnapshot,
};
#[path = "account_census_reads.rs"]
mod census_reads;
pub use census_reads::{
    AccountCensusRequest, AccountCensusSnapshot, AccountPositionCensus, CashSpotCensusEntry,
    CashSpotLiveCensus, RecoveryCandidate, TerminalPeerSources,
};

#[path = "account_captured_fills.rs"]
mod captured_fills;
pub use captured_fills::{CapturedFill, CapturedFillPage, FuturesFillSource};

#[path = "account_captured_bills.rs"]
mod captured_bills;
pub use captured_bills::{
    CapturedBill, CapturedBillPage, FuturesBillSource, FuturesDeliverySource,
    FuturesLifecycleAddress, FuturesLifecycleBatch, FuturesLifecycleCandidate, captured_bill_pnl,
    captured_bill_residual_component,
};

#[path = "account_futures_prices.rs"]
mod futures_prices;
pub use futures_prices::{
    FuturesEventPriceKind, FuturesEventPriceReceipt, FuturesEventPriceSource, FuturesSourceRegion,
};

/// Exact original SQL facts for a dated bill outside the admissible snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct FuturesBillCutoffEvidence {
    pub bill_at_ms: i64,
    pub snapshot_cutoff_ms: i64,
}
impl FuturesBillCutoffEvidence {
    pub const REASON_CODE: &'static str = "FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT";
}
impl std::fmt::Display for FuturesBillCutoffEvidence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(Self::REASON_CODE)
    }
}

/// First failing boundary of the original campaign readiness receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "boundary", rename_all = "snake_case")]
pub enum CampaignReadinessEvidence {
    Origin {
        recorded_ms: i64,
        required_ms: i64,
    },
    CoverageAhead {
        covered_ms: i64,
        target_ms: i64,
    },
    CoverageAge {
        covered_ms: i64,
        target_ms: i64,
    },
    EconomicRevision {
        recorded: i64,
        current: i64,
    },
    /// Fixed source order: SPOT, MARGIN, SWAP, FUTURES, OPTION, bills.
    /// None means the persisted generation field was absent or malformed.
    SourceGenerations {
        recorded: [Option<i64>; 6],
        current: [i64; 6],
    },
}
impl CampaignReadinessEvidence {
    pub const REASON_CODE: &'static str = "CAMPAIGN_READINESS_STALE";
}
impl std::fmt::Display for CampaignReadinessEvidence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(Self::REASON_CODE)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("ACCOUNT_STORAGE_UNAVAILABLE: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("ACCOUNT_STORAGE_UNAVAILABLE: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    FuturesBillCutoff(FuturesBillCutoffEvidence),
    #[error("{0}")]
    // Only the refusal path allocates; keep every successful StoreResult small.
    CampaignReadiness(Box<CampaignReadinessEvidence>),
}
impl StoreError {
    /// A source refusal is not an unavailable SQL or IO owner.
    pub fn invalid_reason(&self) -> Option<&'static str> {
        match self {
            Self::Invalid(reason) => Some(*reason),
            Self::FuturesBillCutoff(_) => Some(FuturesBillCutoffEvidence::REASON_CODE),
            Self::CampaignReadiness(_) => Some(CampaignReadinessEvidence::REASON_CODE),
            Self::Sql(_) | Self::Io(_) => None,
        }
    }

    /// Attach an operation phase only to a SQLite progress-handler interruption.
    /// Other storage errors retain their original error owner and diagnostics.
    pub fn with_interruption_stage(self, stage: &'static str) -> Self {
        match self {
            Self::Sql(rusqlite::Error::SqliteFailure(code, _))
                if code.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                Self::Invalid(stage)
            }
            other => other,
        }
    }
}
pub type StoreResult<T> = Result<T, StoreError>;
/// Wall-independent timings for the existing immediate ingestion transaction.
#[derive(Debug, Clone, Copy)]
pub struct IngestTransactionTiming {
    pub begin_us: u64,
    pub body_us: u64,
    pub commit_us: u64,
    pub commit_succeeded: bool,
}
/// Existing SQL-owner WAL maintenance observation. No SQL text or account facts.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct WalMaintenanceObservation {
    pub wal_before_bytes: Option<u64>,
    pub wal_after_bytes: Option<u64>,
    pub checkpoint_mode: &'static str,
    pub checkpoint_attempted: bool,
    pub checkpoint_busy: Option<i64>,
    pub log_frames: Option<i64>,
    pub checkpointed_frames: Option<i64>,
    pub checkpoint_elapsed_us: Option<u64>,
}

/// Fixed-label VM counters for one prepared statement; no SQL or bound values.
#[derive(Debug, Clone, Copy)]
pub struct AccountSqlStatementStat {
    pub statement_id: &'static str,
    pub elapsed_us: u64,
    pub rows: u64,
    pub vm_steps: u64,
    pub fullscan_steps: u64,
    pub sorts: u64,
    pub succeeded: bool,
}
/// Exact economic-event partition by strategy owner (None = unattributed), currency and component.
pub type FinanceAttribution = std::collections::BTreeMap<(Option<String>, String, String), Decimal>;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountMeta {
    pub initialize_operation_id: String,
    pub release_id: String,
    pub account_key: String,
    pub installation_id: String,
    pub initialized_at: i64,
    pub opening_source: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Decision {
    pub decision_id: String,
    pub instance_id: Option<String>,
    pub decision_at: i64,
    pub input_digest: String,
    pub policy_revision: i64,
    pub code_version: String,
}
/// One intent identity and lifecycle for every product. The plan parameter
/// carries the actual product mechanics; a contract plan remains the
/// concrete type accepted by today's executable path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewIntent<P = IntentPlan> {
    pub plan: P,
    pub intent_id: String,
    pub idempotency_key: String,
    pub request_hash: String,
    pub client_order_id: String,
    pub deadline: i64,
    pub plan_hash: String,
    pub policy_revision: i64,
    pub risk_increase: bool,
    pub instrument_id: String,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IntentState {
    Prepared,
    Reserved,
    Posting,
    Unknown,
    Acknowledged,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
}
impl IntentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "PREPARED",
            Self::Reserved => "RESERVED",
            Self::Posting => "POSTING",
            Self::Unknown => "UNKNOWN",
            Self::Acknowledged => "ACKNOWLEDGED",
            Self::PartiallyFilled => "PARTIALLY_FILLED",
            Self::Filled => "FILLED",
            Self::Cancelled => "CANCELLED",
            Self::Rejected => "REJECTED",
        }
    }
    pub fn terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled | Self::Rejected)
    }
    fn parse(s: &str) -> StoreResult<Self> {
        Ok(match s {
            "PREPARED" => Self::Prepared,
            "RESERVED" => Self::Reserved,
            "POSTING" => Self::Posting,
            "UNKNOWN" => Self::Unknown,
            "ACKNOWLEDGED" => Self::Acknowledged,
            "PARTIALLY_FILLED" => Self::PartiallyFilled,
            "FILLED" => Self::Filled,
            "CANCELLED" => Self::Cancelled,
            "REJECTED" => Self::Rejected,
            _ => return Err(StoreError::Invalid("CORRUPT_INTENT_STATE")),
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredIntent<P = IntentPlan> {
    pub plan: P,
    pub intent_id: String,
    pub idempotency_key: String,
    pub request_hash: String,
    pub client_order_id: String,
    pub state: IntentState,
    pub revision: i64,
    pub deadline: i64,
    pub plan_hash: String,
    pub policy_revision: i64,
    pub risk_increase: bool,
    pub instrument_id: String,
    pub exchange_order_id: Option<String>,
    pub incident: Option<String>,
}
impl StoredIntent<()> {
    fn with_plan<P>(self, plan: P) -> StoredIntent<P> {
        StoredIntent {
            plan,
            intent_id: self.intent_id,
            idempotency_key: self.idempotency_key,
            request_hash: self.request_hash,
            client_order_id: self.client_order_id,
            state: self.state,
            revision: self.revision,
            deadline: self.deadline,
            plan_hash: self.plan_hash,
            policy_revision: self.policy_revision,
            risk_increase: self.risk_increase,
            instrument_id: self.instrument_id,
            exchange_order_id: self.exchange_order_id,
            incident: self.incident,
        }
    }
}

/// Exact durable SQL witness that no local POST claim was ever committed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnsentSqlReceipt {
    pub reservation_key: String,
    pub account_key: String,
    pub intent_id: String,
    pub plan_hash: String,
    pub request_hash: String,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CentralReceipt {
    pub reservation_key: String,
    pub account_key: String,
    pub installation_id: String,
    pub instance_id: Option<String>,
    pub intent_id: String,
    pub plan_hash: String,
    pub policy_revision: i64,
    pub receipt_hash: String,
    pub requested_loss_usd: Decimal,
    pub conversion_digest: String,
}
/// A durable *known* price-bound fee/notional quote. This does NOT prove
/// all-in margin, borrow, FX upper bound or the opening campaign balance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntryQuoteEvidence {
    pub schema: String,
    pub account_key: String,
    pub installation_id: String,
    pub intent_id: String,
    pub plan_hash: String,
    pub policy_revision: i64,
    pub instrument_id: String,
    pub quantity: Decimal,
    pub limit_price: Decimal,
    pub contract_value: Decimal,
    pub fee_rate: Decimal,
    /// Raw authenticated tariff components, required to recompute the
    /// reference-bound fee_generation on the sole SQL owner.
    /// Preserve the venue strings verbatim; normalized Decimal formatting
    /// can change the authenticated canonical fee_generation bytes.
    pub maker_rate: String,
    pub taker_rate: String,
    pub fee_level: String,
    pub fee_exchange_at: i64,
    pub usd_per_usdt: Decimal,
    pub notional_usdt: Decimal,
    pub fee_usdt: Decimal,
    pub total_usdt: Decimal,
    pub total_usd: Decimal,
    pub fee_generation: String,
    pub reference_generation: String,
    pub fee_received_at: i64,
    pub conversion_digest: String,
    pub conversion_received_at: i64,
    pub observed_at: i64,
}

/// Durable native-to-Worker entry authorization envelope. The Rust Engine
/// creates this ONLY after its independently sourced EntryCostProof verifies
/// the immutable SQL quote and all mandatory costs. This is stored in the
/// existing operation_receipts journal, not a second financial ledger.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntryAdmissionEvidence {
    pub schema: String,
    pub account_key: String,
    pub installation_id: String,
    pub intent_id: String,
    pub plan_hash: String,
    pub quote_digest: String,
    /// Frozen USD per USDT rate at final admission; not a future rate maximum.
    pub admission_usd_per_usdt: Decimal,
    /// All independently classified extra entry debit outside quote USDT.
    pub other_entry_costs_upper_usd: Decimal,
    pub entry_upper_usd: Decimal,
    pub entry_proof_digest: String,
    pub observed_at: i64,
}

/// Native single-owner terminal financial witness. This is conservative
/// USD ENTRY consumption, not an account NAV or an arbitrary MCP input.
/// An immutable operation receipt makes lost Worker replies replayable.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EntrySettlementEvidence {
    pub schema: String,
    pub account_key: String,
    pub intent_id: String,
    pub plan_hash: String,
    pub reservation_key: String,
    pub venue_order_id: String,
    pub venue_update_ms: i64,
    /// Original SQL cursor cut-off for deterministic receipt replay.
    pub source_covered_through_ms: i64,
    pub venue_filled_quantity: Decimal,
    pub booked_notional_and_fee_usdt: Decimal,
    pub cumulative_entry_usd: Decimal,
    pub settlement_revision: u64,
    pub source_digest: String,
}

/// Existing durable contract plan. Its persisted schema and hash are
/// derivative-specific. A cash asset pair must never be represented using
/// fictitious contract value, inverse flag or long/short position side.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntentPlan {
    pub strategy_definition_id: String,
    pub strategy_definition_version: String,
    pub strategy_parameters_digest: String,
    pub contract_value: Decimal,
    pub inverse: bool,
    pub settlement_currency: String,
    pub position_side: String,
    pub private_source_generation: i64,
    pub operation: String,
    pub side: String,
    pub quantity: Decimal,
    pub limit_price: Decimal,
    pub stop_price: Option<Decimal>,
    pub strategy_instance: String,
    pub planned_loss_usd: Decimal,
    pub source_generation: i64,
}
/// Conservative read of outstanding local cash purchase debits. Not a
/// reservation, venue balance certificate or permission to submit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CashSpotPeerDebits {
    pub quote_currency: String,
    pub pending_quote_debit: Decimal,
    pub peer_count: usize,
    pub balance_observed_at_ms: i64,
    pub read_at_ms: i64,
}

/// Captured source identifiers and local receipt times. They must be
/// independently authenticated at admission; a plan hash alone is not proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotPlanSources {
    pub reference_generation: String,
    pub fee_generation: String,
    pub reference_received_at_ms: i64,
    pub quote_received_at_ms: i64,
    pub quote_exchange_at_ms: i64,
    pub funds_received_at_ms: i64,
    pub fee_received_at_ms: i64,
    pub fee_exchange_at_ms: i64,
    pub observed_at_ms: i64,
}

/// Immutable cash purchase plan. The protected-loss model and the economic
/// entry cap are different values. Neither authorizes a venue mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotIntentPlan {
    pub purchase: crate::risk::CashSpotBuyPlan,
    pub strategy_instance: String,
    pub strategy_definition_id: String,
    pub strategy_definition_version: String,
    pub strategy_parameters_digest: String,
    pub planned_loss_usd: Decimal,
    pub stop_price: Decimal,
    pub max_slippage_bps: u32,
    pub effective_entry_cap_usd: Decimal,
    pub sources: CashSpotPlanSources,
}

/// An immutable reduction of one original cash purchase. Both the fixed
/// order and its maximum base debit are recomputed from the stored inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CashSpotSaleIntentPlan {
    pub original_intent_id: String,
    pub original_plan_hash: String,
    pub order_type: crate::risk::CashSpotOrderType,
    pub limit_price: Decimal,
    pub tick_size: Decimal,
    pub input: crate::finance::CashSpotSellInput,
    pub quote: crate::finance::CashSpotSellQuote,
    pub strategy_definition_version: String,
    pub strategy_parameters_digest: String,
    pub sources: CashSpotPlanSources,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtectionReceipt {
    pub intent_id: String,
    pub algo_id: String,
    pub side: String,
    pub quantity: Decimal,
    pub trigger_price: Decimal,
    pub trigger_basis: String,
    pub verified_at: i64,
    pub source_digest: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationReceipt {
    pub operation_id: String,
    pub kind: String,
    pub request_hash: String,
    pub result_ref: String,
    pub committed_at: i64,
}
/// Authenticated reduction observations, not a financial or send grant.
#[derive(Debug, Clone)]
pub struct ProtectionResizeRequest {
    pub reduction_id: String,
    pub order_id: String,
    pub filled: Decimal,
    pub venue_at: i64,
    pub position_qty: Decimal,
}

/// Independent signed cancellation, inventory and position observations.
/// This proves retirement of a stop, never release of reserved capital.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionRetirementEvidence {
    pub original_intent_id: String,
    pub algo_id: String,
    pub venue_updated_at_ms: i64,
    pub detail_observed_at_ms: i64,
    pub inventory_observed_at_ms: i64,
    pub position_observed_at_ms: i64,
    pub source_digest: String,
}

/// The protection of this original intent, not the net account exposure
/// or a permission to release its reservation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveProtection {
    Live(Decimal),
    Retired(ProtectionRetirementEvidence),
    Released,
}

/// The original financial owner's coherent reduction snapshot.
/// Only targets have allocated reductions; siblings must remain untouched.
#[derive(Debug)]
pub struct ProtectionResizeBatch {
    pub targets: Vec<ProtectionResizeSource>,
    pub siblings: Vec<(StoredIntent, ProtectionReceipt)>,
    pub(crate) terminal_proof: String,
}

/// One affected original order and its exact allocation, never the net size.
#[derive(Debug)]
pub struct ProtectionResizeSource {
    pub opening: StoredIntent,
    pub old_stop: ProtectionReceipt,
    pub remaining_quantity: Decimal,
    pub reduced_quantity: Decimal,
    pub operation_key: String,
    pub request_hash: String,
    pub prior: Option<OperationReceipt>,
    pub verified: Option<OperationReceipt>,
}

/// Read-only identity projection of an existing protection-cleanup receipt.
/// A receipt records SQL state only; it does not establish a venue ACK or
/// signed readback after process restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectionCleanupOperationReceipt {
    pub operation_id: String,
    pub intent_id: Option<String>,
    pub client_order_id: Option<String>,
    pub kind: String,
    pub request_hash: String,
    pub result_ref: String,
    pub committed_at: i64,
}
/// Bounded read-only projection of existing terminal reservation SQL facts.
/// A central-release commit is a local SQL fact, never a reconstructed
/// network acknowledgment or proof of a restarted process's source readback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReleaseDiagnosticReceipt {
    pub intent_id: String,
    pub intent_revision: i64,
    pub intent_state: IntentState,
    pub reservation_key: String,
    pub policy_revision: i64,
    pub receipt_state: String,
    pub central_release_committed_at: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FillEffect {
    Open { side: String },
    Reduce,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsdConversionEvidence {
    pub observed_at: i64,
    pub source_digest: String,
    pub usd_per_currency: std::collections::BTreeMap<String, Decimal>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyInstance {
    pub instance_id: String,
    pub definition_id: String,
    pub definition_version: String,
    pub parameters: String,
    pub enabled: bool,
    pub policy_revision: i64,
    pub budget: Decimal,
    pub last_decision_key: Option<String>,
}

/// A read-only strategy projection assembled by the SQL owner. Keep its
/// business fields typed until the public Agent JSON serialization boundary.
#[derive(Debug, Clone, Serialize)]
pub struct StrategyStatusResult {
    pub instance: StrategyInstance,
    pub definition: StrategyDefinitionVersion,
    pub positions: Vec<StoredLot>,
    pub positions_partial: bool,
    pub limits: StrategyStatusLimits,
    pub nav: Vec<NavWindow>,
    pub capital_scope: StrategyCapitalScope,
    pub risk: FinancialRisk,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StrategyStatusLimits {
    pub allocated_budget_usd: Decimal,
    pub policy_revision: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StrategyCapitalScope {
    Account,
    Strategy,
}

impl StrategyInstance {
    /// Hash the persisted configuration, independent of activation state and
    /// decimal scale. The revision is confirmed separately by the SQL CAS.
    pub fn configuration_digest(&self, account_key: &str) -> StoreResult<String> {
        use sha2::{Digest, Sha256};
        let parameters: serde_json::Value = serde_json::from_str(&self.parameters)
            .map_err(|_| StoreError::Invalid("STRATEGY_CONFIGURATION_CORRUPT"))?;
        let canonical = serde_json::to_vec(&(
            "okx.strategy-configuration/v1",
            account_key,
            &self.instance_id,
            &self.definition_id,
            &self.definition_version,
            parameters,
            exact(self.budget),
        ))
        .map_err(|_| StoreError::Invalid("STRATEGY_CONFIGURATION_DIGEST_FAILED"))?;
        Ok(format!("{:x}", Sha256::digest(canonical)))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyDefinitionVersion {
    pub definition_id: String,
    pub version: String,
    pub parameters: String,
    pub parameters_digest: String,
    pub created_at: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinanceEntry {
    pub entry_id: String,
    pub economic_event_key: String,
    pub component: String,
    pub allocation_leg: String,
    pub amount: Decimal,
    pub currency: String,
    pub instance_id: Option<String>,
    pub source_ref: String,
    pub time: i64,
    pub reverses_entry_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fill {
    pub side: String,
    pub fill_id: String,
    pub instrument_id: String,
    pub trade_id: String,
    pub exchange_order_id: String,
    pub intent_id: Option<String>,
    pub time: i64,
    pub qty: Decimal,
    pub price: Decimal,
    pub fee: Decimal,
    pub currency: String,
}
/// Bounded, immutable per-intent evidence derived from authenticated venue
/// fills. NOT an all-in USD entry cost, campaign opening balance, or POST grant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentFillCostEvidence {
    pub intent_id: String,
    pub plan_hash: String,
    /// Physical exchange order and central reservation must both be durable
    /// before any cumulative native settlement evidence is available.
    pub exchange_order_id: String,
    pub reservation_key: String,
    pub fill_count: u64,
    /// Exact sum of immutable native fill quantities for the bound venue order.
    /// The independent venue readback must match before this can be labelled
    /// covered; a valid SQL fills cursor alone cannot prove complete execution.
    pub filled_quantity: Decimal,
    pub covered_through: i64,
    pub gross_notional_usdt: Decimal,
    /// Rebates are counted as nonnegative costs, never credited as capacity.
    pub conservative_fee_usdt: Decimal,
    pub source_digest: String,
}
/// Authenticated immutable fill fee cross-checked against an actual venue
/// bill and the existing canonical finance event. This is not proof of
/// final margin debit, future bills, FX upper bound, or a central settlement.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentFeeBillEvidence {
    pub fill: IntentFillCostEvidence,
    pub linked_bill_count: u64,
    pub bills_covered_through: i64,
    pub conservative_verified_fee_usdt: Decimal,
    pub source_digest: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bill {
    pub bill_id: String,
    pub kind: String,
    pub time: i64,
    pub amount: Decimal,
    pub currency: String,
    pub economic_event_key: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceCursor {
    pub source: String,
    pub stream_partition: String,
    pub cursor: String,
    pub watermark: i64,
    pub generation: i64,
    pub coverage_gaps: String,
}
/// Authenticated venue bill -> exact previously POSTed order. The SQL
/// ingester independently verifies the immutable bill, fee finance entry,
/// order identity and owner in the SAME capture transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntryOrderFeeLink {
    pub bill_id: String,
    pub intent_id: String,
    pub exchange_order_id: String,
    pub instrument_id: String,
    pub bill_at: i64,
    pub fee_usdt: Decimal,
}

/// The raw authenticated account-bill -> venue-order identity.
/// Persisted before the bills source cursor advances. This does NOT assert
/// that a bill is a fee, entry turnover, or an owned native intent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BillOrderSource {
    pub bill_id: String,
    pub instrument_id: String,
    pub exchange_order_id: String,
    pub trade_id: String,
}

/// A raw venue SWAP fill label, retained atomically with its source cursor.
/// It is NOT itself an event-time contract specification or USD valuation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SwapFillSource {
    pub fill_id: String,
    pub bill_id: String,
    pub sub_type: String,
    pub position_side: String,
    pub direction: String,
}

/// Only authenticated open/close labels can classify a hedged SWAP fill.
/// Net-mode buys/sells and system events cannot prove opening notional alone.
pub fn swap_fill_direction(
    sub_type: &str,
    side: &str,
    position_side: &str,
) -> StoreResult<&'static str> {
    match (sub_type, side, position_side) {
        ("3", "buy", "long") | ("4", "sell", "short") => Ok("OPEN"),
        ("5", "sell", "long") | ("6", "buy", "short") => Ok("CLOSE"),
        ("3" | "4" | "5" | "6", _, _) => Err(StoreError::Invalid("SWAP_FILL_DIRECTION_CONFLICT")),
        ("1", "buy", "net") | ("2", "sell", "net") => Ok("NET_UNRESOLVED"),
        _ => Ok("UNCLASSIFIED"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct IngestPage {
    pub funding_events: Vec<FundingEvent>,
    pub attributed_funding_ids: Vec<String>,
    pub fills: Vec<Fill>,
    #[serde(default)]
    pub swap_fill_sources: Vec<SwapFillSource>,
    pub bills: Vec<Bill>,
    #[serde(default)]
    pub bill_order_sources: Vec<BillOrderSource>,
    pub entry_order_fee_links: Vec<EntryOrderFeeLink>,
    pub finance: Vec<FinanceEntry>,
    pub cash_flows: Vec<CashFlow>,
    pub allocations: Vec<Allocation>,
    pub lots: Vec<StoredLot>,
    pub nav: Vec<NavPoint>,
    pub projected_fill_ids: Vec<String>,
    pub cursor: Option<SourceCursor>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FundingEvent {
    pub event_id: String,
    pub instrument_id: String,
    pub time: i64,
    pub amount: Decimal,
    pub currency: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VenueMark {
    pub instrument_id: String,
    pub price: Decimal,
    pub source_ref: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashFlow {
    pub event_id: String,
    pub kind: String,
    pub currency: String,
    pub amount: Decimal,
    pub time: i64,
    pub source_ref: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Allocation {
    pub event_id: String,
    pub instance_id: String,
    pub delta: Decimal,
    pub currency: String,
    pub time: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredLot {
    pub lot_id: String,
    pub instance_id: Option<String>,
    pub intent_id: Option<String>,
    pub fill_id: Option<String>,
    pub instrument_id: String,
    pub side: String,
    pub remaining_qty: Decimal,
    pub cost: Decimal,
    pub opened_at: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavPoint {
    pub scope_id: String,
    pub time: i64,
    pub source_version: String,
    pub equity: Decimal,
    pub pnl: Decimal,
    pub flows: Decimal,
    pub currency: String,
    pub coverage: String,
    pub mark_source: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpeningSnapshot {
    pub opening_equity_usd: Decimal,
    pub source_ref: String,
    pub observed_at: i64,
    pub positions: usize,
    pub orders: usize,
    pub conditional_orders: usize,
    pub liabilities: Decimal,
    pub balances: Vec<(String, Decimal)>,
}
pub const FINANCIAL_SOURCE_MAX_AGE_MS: i64 = 5000;

/// First failed boundary of the account NAV read, evaluated in the same SQL
/// snapshot as FinancialRisk. This is diagnostic evidence, not a send grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountNavReadiness {
    Missing,
    CoverageIncomplete,
    SourceTimeAhead,
    SourceStale,
    FuturesProjectionPending,
    Complete,
}

impl AccountNavReadiness {
    pub fn reason_code(self) -> &'static str {
        match self {
            Self::Missing => "NAV_MISSING",
            Self::CoverageIncomplete => "NAV_COVERAGE_INCOMPLETE",
            Self::SourceTimeAhead => "NAV_SOURCE_TIME_AHEAD",
            Self::SourceStale => "NAV_SOURCE_STALE",
            Self::FuturesProjectionPending => "NAV_FUTURES_PROJECTION_PENDING",
            Self::Complete => "NAV_COMPLETE",
        }
    }

    pub(crate) fn from_observation(
        nav: Option<(i64, bool)>,
        now: i64,
        futures_pending: bool,
    ) -> Self {
        match nav {
            None => Self::Missing,
            Some((_, false)) => Self::CoverageIncomplete,
            Some((time, true)) if time > now => Self::SourceTimeAhead,
            Some((time, true)) if now - time > FINANCIAL_SOURCE_MAX_AGE_MS => Self::SourceStale,
            Some(_) if futures_pending => Self::FuturesProjectionPending,
            Some(_) => Self::Complete,
        }
    }
}

pub(crate) struct StrategyRiskNav {
    pub(crate) drawdown_ratio: Decimal,
    pub(crate) equity_usd: Decimal,
    pub(crate) principal_usd: Decimal,
    pub(crate) as_of: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinancialRisk {
    pub daily_loss_usd: Decimal,
    pub drawdown_ratio: Decimal,
    pub nav_complete: bool,
    pub source_as_of: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverySnapshot {
    pub required: bool,
    pub backup_at: Option<i64>,
    pub coverage_complete: bool,
    pub active_receipts: Vec<CentralReceipt>,
    pub unresolved_intents: bool,
    pub cumulative_loss_usd: Decimal,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavWindow {
    pub scope_id: String,
    pub currency: String,
    pub opening_equity: Option<Decimal>,
    pub current_equity: Option<Decimal>,
    pub flows: Option<Decimal>,
    pub pnl: Option<Decimal>,
    pub opening_as_of: Option<i64>,
    pub current_as_of: Option<i64>,
    pub coverage: String,
}

/// A book allocation of existing account equity; not an OKX transfer and not a risk budget.
/// The application authority boundary must authenticate this request before calling SQL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorizedCapitalAssignment {
    pub account_key: String,
    pub installation_id: String,
    pub nav_source_ref: String,
    pub operation_id: String,
    pub request_hash: String,
    pub instance_id: String,
    pub delta_usd: Decimal,
    pub authority_revision: i64,
    pub authority_receipt: String,
    pub time: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountCapitalState {
    pub account_nav_usd: Decimal,
    pub assigned_usd: Decimal,
    pub unattributed_residual_usd: Decimal,
    pub strategy_principal_usd: std::collections::BTreeMap<String, Decimal>,
    pub nav_source_as_of: i64,
    pub nav_source_ref: String,
    pub coverage: String,
    pub reason_code: Option<String>,
}

/// Venue net position and mark observed with the same authenticated account
/// snapshot as account NAV. Signed contracts reflect OKX net/long/short mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValuationPosition {
    pub instrument_id: String,
    pub signed_contracts: Decimal,
    pub mark_price: Decimal,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyValuationEvidence {
    pub account_key: String,
    pub account_nav_source: String,
    pub as_of: i64,
    pub conversion: UsdConversionEvidence,
    pub venue_positions: Vec<ValuationPosition>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyValuation {
    pub instance_id: String,
    pub capital_usd: Decimal,
    pub realized_usd: Decimal,
    pub unrealized_usd: Decimal,
    pub equity_usd: Decimal,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrategyValuationReconciliation {
    pub account_nav_usd: Decimal,
    pub attributed_usd: Decimal,
    pub unattributed_usd: Decimal,
    pub as_of: i64,
    pub source_ref: String,
    pub strategies: Vec<StrategyValuation>,
    pub coverage: String,
}

/// One exclusive writer lifetime. The owning AccountStore drops its SQLite
/// connection before this field (Rust field declaration order), then explicitly
/// unlocks before closing the lock handle. No other SQL writer may overlap.
#[derive(Debug)]
struct WriterLease(std::fs::File);

impl Drop for WriterLease {
    fn drop(&mut self) {
        // Drop cannot return an I/O error. Closing the file remains the
        // platform fallback if explicit unlock fails.
        let _ = self.0.unlock();
    }
}

/// Connection stays on its owning blocking worker. It is never a network transaction.
#[derive(Debug)]
pub struct AccountStore {
    connection: Connection,
    path: PathBuf,
    meta: AccountMeta,
    _lease: WriterLease,
    maintenance_error: Option<String>,
    // Derived memory-only views. SQLite remains the sole durable source;
    // both are rebuilt after reopen and invalidated only after COMMIT.
    cash_flow_totals_cache:
        std::cell::RefCell<Option<std::collections::BTreeMap<(String, String), Decimal>>>,
    latest_capital_assignment_time: std::cell::RefCell<Option<Option<i64>>>,
}
#[path = "account_storage_snapshot.rs"]
mod storage_snapshot;
pub use storage_snapshot::{
    AccountStorageCoverage, AccountStoragePolicy, AccountStorageSnapshot, AccountStorageStop,
};

impl AccountStore {
    /// An existing, stopped r4 finance import must pass the SAME original
    /// 47-table ledger/RiskBook verification before a shared SQL owner can
    /// even open it. This never grants cutover or venue authority.
    pub(crate) fn inspect_offline_finance_import(
        db: &Connection,
        installation: &str,
        accounts: &[&str],
        campaigns: &[&str],
    ) -> StoreResult<()> {
        sql::unified_financial::importer::inspect_stopped_finance_import(
            db,
            &sql::unified_financial::importer::ExpectedFinanceInventory {
                installation,
                accounts,
                campaigns,
            },
        )?;
        Ok(())
    }
}

#[cfg(test)]
impl AccountStore {
    pub(crate) fn run_before_deadline<T>(
        &mut self,
        deadline: std::time::Instant,
        operation: impl FnOnce(&mut Self) -> StoreResult<T>,
    ) -> StoreResult<T> {
        self.connection
            .progress_handler(1000, Some(move || std::time::Instant::now() >= deadline))?;
        let result = operation(self);
        self.connection.progress_handler(0, None::<fn() -> bool>)?;
        match result {
            Err(StoreError::Sql(rusqlite::Error::SqliteFailure(e, _)))
                if e.code == rusqlite::ErrorCode::OperationInterrupted
                    && std::time::Instant::now() >= deadline =>
            {
                Err(StoreError::Invalid("ACCOUNT_STORAGE_DEADLINE"))
            }
            other => other,
        }
    }
}
pub fn exact(value: Decimal) -> String {
    value.normalize().to_string()
}
fn decimal(value: String) -> StoreResult<Decimal> {
    Decimal::from_str(&value).map_err(|_| StoreError::Invalid("INVALID_EXACT_DECIMAL"))
}
#[path = "ledger/sql/mod.rs"]
mod sql;

fn wall_time_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|v| v.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}
