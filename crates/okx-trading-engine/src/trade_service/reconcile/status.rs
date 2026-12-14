//! Reconcile one intent from independent observations, including bounded corrective protection.
use super::*;
use okx_api::CancelOrderRequest;

type CashOrderVerifier<P> =
    fn(&StoredIntent<P>, &okx_api::TradeOrderDetails) -> Result<(IntentState, Decimal), String>;

/// A durable finance witness is only complete with an independent bill-link
/// proof.  The variants are also the unchanged public trade.status wire states.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum EntryFillEvidence {
    NotEvaluated {
        all_in_entry_cost_proven: bool,
    },
    Incomplete {
        all_in_entry_cost_proven: bool,
        reason_code: String,
    },
    NativeFillsVerifiedBillPending {
        scope: &'static str,
        all_in_entry_cost_proven: bool,
        reason_code: String,
        source: okx_trade_execution::IntentFillCostEvidence,
    },
    VerifiedNativeFillAndBillFeeSources {
        scope: &'static str,
        final_bill_and_margin_debit_proven: bool,
        all_in_entry_cost_proven: bool,
        source: okx_trade_execution::IntentFeeBillEvidence,
    },
}

impl EntryFillEvidence {
    pub(super) fn is_verified(&self) -> bool {
        matches!(self, Self::VerifiedNativeFillAndBillFeeSources { .. })
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum IncrementalEntrySettlement {
    NotApplicableZeroFillTerminal,
    VerifiedOrNoChange,
    Pending {
        reason_code: String,
        stage: entry_settlement::EntrySettlementStage,
        kind: entry_settlement::SettlementFailureKind,
        intent_id: String,
        intent_revision: i64,
    },
    NotEvaluated,
}

impl IncrementalEntrySettlement {
    fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    fn has_lost_risk_reply(&self) -> bool {
        matches!(self, Self::Pending { reason_code, .. }
            if matches!(reason_code.as_str(),
                "RISK_TRANSPORT_LOST_DO_NOT_REPLAY" | "RISK_OUTCOME_UNKNOWN_DO_NOT_REPLAY"))
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum CentralRelease {
    NotRequired {
        proof: &'static str,
    },
    Verified {
        #[serde(skip_serializing_if = "Option::is_none")]
        proof: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic_reference: Option<String>,
    },
    Pending {
        reason_code: String,
        scope: &'static str,
        next_action: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        failure: Option<unsent_release::UnsentReleaseError>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic_reference: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic: Option<Box<super::super::terminal_release::TerminalReleaseError>>,
    },
    Blocked {
        reason_code: &'static str,
    },
    NotEvaluated,
}

impl CentralRelease {
    /// Project the original terminal owner result without inventing a second
    /// release decision. Preserve the product-specific proof label and trace.
    fn from_terminal(
        intent_id: &str,
        proof: Option<&'static str>,
        result: Result<(), super::super::terminal_release::TerminalReleaseError>,
    ) -> Self {
        let diagnostic_reference = Some(super::TerminalReleaseTrace::reference(intent_id));
        match result {
            Ok(()) => Self::Verified {
                proof,
                diagnostic_reference,
            },
            Err(failure) => Self::Pending {
                reason_code: failure.reason_code.clone(),
                scope: "intent",
                next_action: "trade.status",
                failure: None,
                diagnostic_reference,
                diagnostic: Some(Box::new(failure)),
            },
        }
    }

    fn unsent_failure(failure: unsent_release::UnsentReleaseError) -> Self {
        Self::Pending {
            reason_code: failure.reason_code.clone(),
            failure: Some(failure),
            scope: "intent",
            next_action: "trade.status",
            diagnostic_reference: None,
            diagnostic: None,
        }
    }

    pub(super) fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    pub(super) fn is_verified(&self) -> bool {
        matches!(self, Self::Verified { .. })
    }

    pub(super) fn is_settled(&self) -> bool {
        matches!(self, Self::Verified { .. } | Self::NotRequired { .. })
    }

    pub(super) fn reason_code(&self) -> Option<&str> {
        match self {
            Self::Pending { reason_code, .. } => Some(reason_code),
            Self::Blocked { reason_code } => Some(reason_code),
            _ => None,
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ProtectionRemediation {
    NotEvaluated,
    Pending { reason_code: String },
    VerifiedFlatNoOrphans { source_digest: String },
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
enum ProtectionAdjustment {
    Shrink(super::super::protection_resize::ProtectionResizeReadback),
    HistoricalTerminal {
        state: &'static str,
        source_digest: String,
        no_second_post: bool,
    },
    Blocked {
        state: &'static str,
        reason_code: String,
        retry_amend: bool,
        next_action: &'static str,
    },
    NotApplicable {
        state: &'static str,
    },
}

impl ProtectionAdjustment {
    fn is_blocked_or_pending(&self) -> bool {
        match self {
            Self::Blocked { .. } => true,
            Self::Shrink(readback) => readback.is_pending(),
            Self::HistoricalTerminal { .. } | Self::NotApplicable { .. } => false,
        }
    }
}

/// Recovery scheduling must never decode a public JSON result to decide if
/// the original SQL/risk reservation is reconciled.
#[derive(Debug)]
pub(in crate::trade_service) enum RecoveryOutcome {
    Settled,
    Pending { reason_code: Option<String> },
}

impl RecoveryOutcome {
    pub(in crate::trade_service) fn is_settled(&self) -> bool {
        matches!(self, Self::Settled)
    }

    pub(in crate::trade_service) fn reason_code(&self) -> Option<&str> {
        match self {
            Self::Settled => None,
            Self::Pending { reason_code } => reason_code.as_deref(),
        }
    }

    // This is the reservation recovery disposition, not whole-operation
    // completion. The SQL candidate set still owns the need for another turn.
    fn from_central_release(release: &CentralRelease, fallback: &'static str) -> Self {
        if release.is_settled() {
            Self::Settled
        } else {
            Self::Pending {
                reason_code: Some(release.reason_code().unwrap_or(fallback).to_owned()),
            }
        }
    }
}

#[derive(serde::Serialize)]
pub(super) struct StatusQuality {
    pub(super) execution: &'static str,
    pub(super) financial: &'static str,
    pub(super) entry_settlement: &'static str,
    pub(super) protection: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum StatusCompletion {
    Completed,
    Partial,
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct StatusReadback<T: serde::Serialize> {
    status: StatusCompletion,
    as_of_ms: i64,
    data: T,
    quality: StatusQuality,
    warnings: Vec<&'static str>,
}

pub(super) fn status_readback<T: serde::Serialize>(
    data: T,
    quality: StatusQuality,
    warning: Option<&'static str>,
    partial: bool,
) -> StatusReadback<T> {
    StatusReadback {
        status: if partial {
            StatusCompletion::Partial
        } else {
            StatusCompletion::Completed
        },
        as_of_ms: now(),
        data,
        quality,
        warnings: warning.into_iter().collect(),
    }
}

// Distinct observations preserve branch-specific null and omission.
#[derive(serde::Serialize)]
pub(in crate::trade_service) struct PreparedStatus {
    intent: StoredIntent,
    remaining_exposure: &'static str,
    entry_costs: Option<EntryCostStatus>,
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct NoSendStatus {
    intent: StoredIntent,
    send_state: &'static str,
    entry_costs: Option<EntryCostStatus>,
    rejection_origin: RejectionOrigin,
    primary_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finance_state: Option<&'static str>,
    central_release: CentralRelease,
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct ProtectionBlockedStatus {
    intent: StoredIntent,
    remaining_exposure: Option<String>,
    entry_costs: Option<EntryCostStatus>,
    entry_fill_evidence: EntryFillEvidence,
    protection_incident: bool,
    protection_source_pending: bool,
    aggregate_protection_blocker: Option<String>,
    compensation: ProtectionBeforeFinance,
    financial_complete: bool,
    central_release: CentralRelease,
    next_action: &'static str,
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct ReconciledStatus {
    intent: StoredIntent,
    remaining_exposure: Option<String>,
    entry_costs: Option<EntryCostStatus>,
    entry_fill_evidence: EntryFillEvidence,
    incremental_entry_settlement: IncrementalEntrySettlement,
    protection: Option<okx_trade_execution::ProtectionReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protection_retirement: Option<okx_trade_execution::ProtectionRetirementEvidence>,
    central_release: CentralRelease,
    protection_adjustment: ProtectionAdjustment,
    protection_remediation: ProtectionRemediation,
    financial_error: Option<String>,
    financial_complete: bool,
    protection_incident: bool,
    prior_protection_incident_unresolved: bool,
    protection_source_pending: bool,
    aggregate_protection_blocker: Option<String>,
    compensation: Option<ProtectionBeforeFinance>,
}

// Neither a pending read nor a lost POST acknowledgement permits another send.
fn cash_send_state(
    state: &IntentState,
    no_send: bool,
    order_verified: bool,
    rejection_verified: bool,
) -> &'static str {
    if no_send || matches!(state, IntentState::Prepared | IntentState::Reserved) {
        "NOT_STARTED"
    } else if order_verified {
        "VENUE_ORDER_VERIFIED"
    } else if rejection_verified {
        "VENUE_REJECTION_VERIFIED"
    } else if matches!(state, IntentState::Posting | IntentState::Unknown) {
        "OUTCOME_UNKNOWN_NO_RESUBMIT"
    } else {
        "NOT_EVALUATED"
    }
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct CashSpotStatus {
    intent: Box<StoredIntent<okx_trade_execution::CashSpotIntentPlan>>,
    send_state: &'static str,
    venue_order: Option<okx_api::TradeOrderDetails>,
    venue_readback_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    partial_entry_cancel_reason: Option<String>,
    incremental_entry_settlement: IncrementalEntrySettlement,
    central_release: CentralRelease,
    financial_complete: bool,
    remaining_exposure: &'static str,
    local_owned_base: Option<String>,
    local_inventory_reason: Option<String>,
    protection: super::super::cash_spot::CashSpotProtectionReadback,
    reason_code: &'static str,
}

// Facts obtained from the original owner, not inferred from response quality.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CashSaleProof {
    Unproven,
    NoReserve,
    Unsent,
    UnsentReleased,
    RejectionReleased,
    OrderVerified,
    OrderReleased,
}

impl CashSaleProof {
    fn no_send(self) -> bool {
        matches!(self, Self::NoReserve | Self::Unsent | Self::UnsentReleased)
    }

    fn reserve_released(self) -> bool {
        matches!(
            self,
            Self::UnsentReleased | Self::RejectionReleased | Self::OrderReleased
        )
    }

    fn complete(self, inventory_verified: bool) -> bool {
        matches!(
            self,
            Self::NoReserve | Self::UnsentReleased | Self::RejectionReleased
        ) || (self == Self::OrderReleased && inventory_verified)
    }
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum CashSalePendingStage {
    AwaitingSend,
    UnsentRelease,
    RejectionReceipts,
    OrderReadback,
    SourceCapture,
    TerminalRelease,
    InventoryReadback,
    OrderNotTerminal,
}

#[derive(serde::Serialize)]
pub(in crate::trade_service) struct CashSpotSaleStatus {
    intent: Box<StoredIntent<okx_trade_execution::CashSpotSaleIntentPlan>>,
    send_state: &'static str,
    venue_order: Option<okx_api::TradeOrderDetails>,
    venue_rejection_code: Option<String>,
    reason_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_stage: Option<CashSalePendingStage>,
    financial_complete: bool,
    local_owned_base: Option<String>,
    local_reserve_released: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(in crate::trade_service) enum StatusOutcome {
    CashSpotSale(Box<StatusReadback<CashSpotSaleStatus>>),
    CashSpot(Box<StatusReadback<CashSpotStatus>>),
    Prepared(Box<CompletedTradeReadback<PreparedStatus>>),
    NoSend(Box<CompletedTradeReadback<NoSendStatus>>),
    ProtectionBlocked(Box<StatusReadback<ProtectionBlockedStatus>>),
    Reconciled(Box<StatusReadback<ReconciledStatus>>),
}

impl StatusOutcome {
    pub(in crate::trade_service) fn require_strategy_dispatch_completion(
        &self,
    ) -> Result<(), StrategyTurnFailure> {
        let pending = || {
            StrategyTurnFailure::new(
                StrategyFailureKind::ReconciliationPending,
                "STRATEGY_DISPATCH_RECONCILIATION_PENDING",
            )
        };
        match self {
            Self::NoSend(report) => Err(report.data.rejection_origin.strategy_failure()),
            Self::CashSpot(report) if report.data.financial_complete => {
                Err(RejectionOrigin::Local.strategy_failure())
            }
            Self::CashSpot(_)
            | Self::CashSpotSale(_)
            | Self::Prepared(_)
            | Self::ProtectionBlocked(_) => Err(pending()),
            Self::Reconciled(report) => {
                if report.data.intent.state == IntentState::Unknown {
                    return Err(StrategyTurnFailure::new(
                        StrategyFailureKind::Unknown,
                        "STRATEGY_DISPATCH_UNKNOWN",
                    ));
                }
                if self.is_partial() || !report.data.financial_complete {
                    return Err(pending());
                }
                match &report.data.intent.state {
                    IntentState::Filled => Ok(()),
                    IntentState::Rejected => Err(StrategyTurnFailure::new(
                        StrategyFailureKind::ExchangeRejected,
                        "STRATEGY_EXCHANGE_REJECTED",
                    )),
                    IntentState::Cancelled => Err(StrategyTurnFailure::new(
                        StrategyFailureKind::Cancelled,
                        "STRATEGY_DISPATCH_CANCELLED",
                    )),
                    _ => Err(pending()),
                }
            }
        }
    }

    pub(in crate::trade_service) fn is_partial(&self) -> bool {
        match self {
            Self::CashSpot(report) => report.status == StatusCompletion::Partial,
            Self::CashSpotSale(report) => report.status == StatusCompletion::Partial,
            Self::Prepared(_) | Self::ProtectionBlocked(_) => true,
            Self::NoSend(report) => !report.data.central_release.is_settled(),
            Self::Reconciled(report) => report.status == StatusCompletion::Partial,
        }
    }
}

// Financial completeness is not an exchange ACK, nor a terminal release
// receipt. Use the same actual completion decision for JSON and IPC quality.
fn unresolved_terminal_or_compensation(
    state: &IntentState,
    release: &CentralRelease,
    compensation: Option<&ProtectionBeforeFinance>,
) -> Option<&'static str> {
    if state.terminal() && !release.is_settled() {
        Some("TERMINAL_RELEASE_PENDING")
    } else if compensation.is_some_and(|action| match action {
        ProtectionBeforeFinance::Blocked { .. } => true,
        ProtectionBeforeFinance::Attempted { action, .. } => action.outcome.is_partial(),
    }) {
        Some("PROTECTION_COMPENSATION_PENDING")
    } else {
        None
    }
}

#[derive(Debug, Serialize)]
pub(in crate::trade_service) struct SourceBoundCloseReadback {
    pub(super) kind: &'static str,
    pub(super) intent_id: String,
    pub(super) signed_position: String,
    pub(super) sql_owned_quantity: String,
    pub(super) cancel_verified: bool,
    // Native Close outcome, not a financial settlement receipt.
    pub(super) outcome: TradeOutcome,
}

impl TradeService {
    pub(super) async fn find_intent(
        &self,
        r: &AccountResources,
        reference: &str,
    ) -> Result<StoredIntent, String> {
        let reference = reference.to_owned();
        r.execution
            .store
            .lookup_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::Reference(reference),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
            .ok_or("INTENT_NOT_FOUND".into())
    }
    /// Observe one original order through the real adapter and persist only a
    /// verified readback. Does not capture finance, release risk or resend.
    pub(crate) async fn observe_intent_order(
        &self,
        r: &Arc<AccountResources>,
        mut i: StoredIntent,
    ) -> Result<(StoredIntent, Option<okx_api::TradeOrderDetails>), String> {
        let order = if matches!(i.state, IntentState::Rejected) && i.exchange_order_id.is_none() {
            None
        } else {
            match r
                .execution
                .trade
                .order_by_client_id_until(&i.instrument_id, &i.client_order_id, deadline())
                .await
            {
                Ok(o) => Some(o),
                Err(_error) => {
                    // Test-only causal classification at the exact failure
                    // boundary: a local admission defer, missing signed raw
                    // GET, protocol response or deadline must never collapse
                    // into the same test diagnosis. No public identity, raw
                    // payload or credential is emitted. Production remains
                    // fail-closed with the same UNKNOWN/no-resubmit result.

                    return Err("ORDER_READBACK_INCOMPLETE_NO_RESUBMIT".into());
                }
            }
        };
        if let Some(o) = &order {
            let filled = verified_order_readback(&i, o)?;
            let state = verified_contract_order_state(&i, o, filled)?;
            verify_real_short_order_terms(r.configuration.account_key.environment, &i, o)?;
            let id = i.intent_id.clone();
            let order_id = o.order_id.clone();
            // The original SQL owner also verifies terminal replay quantity.
            // Exact replay is read-only and cannot reopen the reservation.
            r.execution
                .store
                .record_order_readback(deadline(), id, order_id, state, filled)
                .await
                .map_err(err)?;
            i = self.find_intent(r, &i.intent_id).await?;
        }
        Ok((i, order))
    }

    pub(in crate::trade_service) async fn status_intent(
        &self,
        r: &Arc<AccountResources>,
        reference: &str,
        invocation: Option<crate::diagnostics::ProtectionCleanupInvocation<'_>>,
    ) -> Result<TradeOutcome, String> {
        self.status_intent_with_recovery(r, reference, invocation)
            .await
            .map(|(wire, _recovery)| wire)
    }

    // One ordinary cash order observation path. Product-specific terms
    // are verified before the existing SQL owner records the readback.
    // No send permission or financial completion is derived here.
    async fn observe_cash_order<P>(
        &self,
        r: &AccountResources,
        intent: &StoredIntent<P>,
        verify: CashOrderVerifier<P>,
    ) -> Result<(okx_api::TradeOrderDetails, IntentState, Decimal), String> {
        let read = r
            .execution
            .trade
            .order_by_client_id_until(&intent.instrument_id, &intent.client_order_id, deadline())
            .await
            .map_err(|_| "ORDER_READBACK_INCOMPLETE_NO_RESUBMIT".to_owned())?;
        let (state, filled) = verify(intent, &read)?;
        r.execution
            .store
            .record_order_readback(
                deadline(),
                intent.intent_id.clone(),
                read.order_id.clone(),
                state,
                filled,
            )
            .await
            .map_err(err)?;
        Ok((read, state, filled))
    }

    async fn status_cash_spot(
        &self,
        r: &Arc<AccountResources>,
        mut intent: Box<StoredIntent<okx_trade_execution::CashSpotIntentPlan>>,
    ) -> Result<(TradeOutcome, RecoveryOutcome), String> {
        if matches!(intent.state, IntentState::Prepared | IntentState::Reserved)
            && now() >= intent.deadline
        {
            r.execution
                .store
                .reject_unsent(
                    deadline(),
                    intent.intent_id.clone(),
                    "COMMAND_EXPIRED".into(),
                )
                .await
                .map_err(err)?;
            let saved = r
                .execution
                .store
                .lookup_product_intent(
                    deadline(),
                    crate::execution_store::IntentLookup::new(
                        okx_trade_execution::TradeIntentLookup::IntentId(intent.intent_id.clone()),
                    )
                    .map_err(err)?,
                )
                .await
                .map_err(err)?;
            let Some(okx_trade_execution::TradeIntentReadback::CashSpot(saved)) = saved else {
                return Err("SPOT_PREPARED_INTENT_MISSING".into());
            };
            intent = saved;
        }
        let before_reserve = intent.state == IntentState::Rejected
            && r.execution
                .store
                .unsent_before_reserve(deadline(), intent.intent_id.clone())
                .await
                .map_err(err)?;
        let declined_reserve = intent.state == IntentState::Rejected
            && r.execution
                .store
                .declined_reserve(deadline(), intent.intent_id.clone())
                .await
                .map_err(err)?;
        let reserved_no_send = !before_reserve
            && !declined_reserve
            && intent.state == IntentState::Rejected
            && r.execution
                .store
                .unsent_release_receipt(deadline(), intent.intent_id.clone())
                .await
                .map_err(err)?
                .is_some();
        let central_release = if declined_reserve {
            CentralRelease::NotRequired {
                proof: "RESERVE_DENIED",
            }
        } else if before_reserve {
            CentralRelease::NotRequired {
                proof: "PRE_RESERVE_SQL",
            }
        } else if reserved_no_send {
            match self.release_unsent(r, &*intent).await {
                Ok(unsent_release::UnsentReleaseOutcome::CentralAcknowledged) => {
                    CentralRelease::Verified {
                        proof: Some("SQL_NO_SEND"),
                        diagnostic_reference: None,
                    }
                }
                Ok(_) => CentralRelease::Blocked {
                    reason_code: "SPOT_NATIVE_RELEASE_UNPROVEN",
                },
                Err(failure) => CentralRelease::unsent_failure(failure),
            }
        } else {
            CentralRelease::NotEvaluated
        };
        let no_send = before_reserve || declined_reserve || reserved_no_send;
        let financial_complete = no_send && central_release.is_settled();
        let (mut venue_order, venue_readback_reason) = if !no_send
            && matches!(
                intent.state,
                IntentState::Posting
                    | IntentState::Unknown
                    | IntentState::Acknowledged
                    | IntentState::PartiallyFilled
                    | IntentState::Filled
                    | IntentState::Cancelled
            ) {
            match self
                .observe_cash_order(r, &intent, super::super::cash_spot::verify_cash_order)
                .await
            {
                Ok((order, _, _)) => {
                    if !intent.state.terminal() {
                        let saved = r
                            .execution
                            .store
                            .lookup_product_intent(
                                deadline(),
                                crate::execution_store::IntentLookup::new(
                                    okx_trade_execution::TradeIntentLookup::IntentId(
                                        intent.intent_id.clone(),
                                    ),
                                )
                                .map_err(err)?,
                            )
                            .await
                            .map_err(err)?;
                        let Some(okx_trade_execution::TradeIntentReadback::CashSpot(saved)) = saved
                        else {
                            return Err("SPOT_PREPARED_INTENT_MISSING".into());
                        };
                        intent = saved;
                    }
                    (Some(order), None)
                }
                Err(reason) => (None, Some(reason)),
            }
        } else {
            (None, None)
        };
        // A live partial cash entry has acquired exposure but has not yet
        // reached the existing terminal settlement boundary for protection.
        // Retire only the unfilled remainder through the common one-send
        // safety cancellation. The signed terminal read, never the ACK,
        // determines the final cumulative fill and permits protection.
        let mut partial_entry_cancel_reason: Option<String> = None;
        if venue_order.is_some() && intent.state == IntentState::PartiallyFilled {
            let result = if self.cash_submission_accepted()
                && r.configuration.account_key.environment
                    == okx_ipc_contracts::accounts::Environment::Real
            {
                async {
                    self.verify_runtime_finance_route(r)?;
                    let generation = r.private_ws.status().await.connection_generation;
                    if generation == 0 || !r.source_identity_ready().await {
                        return Err("SPOT_PARTIAL_ENTRY_SOURCE_UNVERIFIED".into());
                    }
                    let (read, _) = self
                        .cancel_unprotected_entry_once(r, &intent, |i, read| {
                            super::super::cash_spot::verify_cash_order(i, read)
                                .map(|(_, filled)| filled)
                        })
                        .await?;
                    if r.private_ws.status().await.connection_generation != generation
                        || !r.source_identity_ready().await
                    {
                        return Err("SPOT_PARTIAL_ENTRY_SOURCE_CHANGED".into());
                    }
                    Ok::<_, String>(read)
                }
                .await
            } else {
                Err("SPOT_PARTIAL_ENTRY_CANCEL_NOT_ACCEPTED".into())
            };
            match result {
                Ok(read) => {
                    let (state, filled) =
                        super::super::cash_spot::verify_cash_order(&intent, &read)?;
                    r.execution
                        .store
                        .record_order_readback(
                            deadline(),
                            intent.intent_id.clone(),
                            read.order_id.clone(),
                            state,
                            filled,
                        )
                        .await
                        .map_err(err)?;
                    let saved = r
                        .execution
                        .store
                        .lookup_product_intent(
                            deadline(),
                            crate::execution_store::IntentLookup::new(
                                okx_trade_execution::TradeIntentLookup::IntentId(
                                    intent.intent_id.clone(),
                                ),
                            )
                            .map_err(err)?,
                        )
                        .await
                        .map_err(err)?;
                    let Some(okx_trade_execution::TradeIntentReadback::CashSpot(saved)) = saved
                    else {
                        return Err("SPOT_PREPARED_INTENT_MISSING".into());
                    };
                    intent = saved;
                    venue_order = Some(read);
                }
                Err(reason) => partial_entry_cancel_reason = Some(reason),
            }
        }
        let order_verified = venue_order.is_some();
        if order_verified && intent.state.terminal() {
            Self::confirm_safety_cancel_terminal(r, &intent).await?;
        }
        // Recover an existing stop before capture: its child may already
        // have executed, and the original source writer must know the link.
        let previous_protection = if order_verified
            && matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
        {
            self.recover_cash_stop(r, &intent, deadline()).await
        } else {
            super::super::cash_spot::CashSpotProtectionReadback::NotEvaluated
        };
        let incremental_entry = match venue_order.as_ref() {
            Some(order)
                if matches!(
                    intent.state,
                    IntentState::PartiallyFilled | IntentState::Filled | IntentState::Cancelled
                ) && (intent.state == IntentState::Cancelled
                    || dec(&order.accumulated_fill_size)? > Decimal::ZERO) =>
            {
                let capture = crate::source_capture::capture_account_sources(
                    &r.observer,
                    &r.private_ws,
                    &r.execution,
                )
                .await;
                match capture {
                    Ok(_) => match entry_settlement::settle_cash_entry(
                        &r.configuration.account_key,
                        &intent,
                        order,
                        &r.execution.store,
                        &self.risk,
                        &self.governance,
                        deadline,
                    )
                    .await
                    {
                        Ok(entry_settlement::EntrySettlementOutcome::NotApplicable) => {
                            IncrementalEntrySettlement::NotEvaluated
                        }
                        Ok(_) => IncrementalEntrySettlement::VerifiedOrNoChange,
                        Err(reason) => IncrementalEntrySettlement::Pending {
                            reason_code: reason.reason_code,
                            stage: reason.stage,
                            kind: reason.kind,
                            intent_id: reason.intent_id,
                            intent_revision: reason.intent_revision,
                        },
                    },
                    Err(reason) => IncrementalEntrySettlement::Pending {
                        reason_code: crate::diagnostics::safe_code(
                            &reason.to_string(),
                            "SPOT_FINANCIAL_CAPTURE_UNAVAILABLE",
                        ),
                        stage: entry_settlement::EntrySettlementStage::SourceCoverage,
                        kind: entry_settlement::SettlementFailureKind::Unavailable,
                        intent_id: intent.intent_id.clone(),
                        intent_revision: intent.revision,
                    },
                }
            }
            _ => IncrementalEntrySettlement::NotEvaluated,
        };
        let entry_quality = match &incremental_entry {
            IncrementalEntrySettlement::VerifiedOrNoChange => "verified",
            IncrementalEntrySettlement::Pending { .. } => "pending",
            _ => "not_evaluated",
        };
        let zero_fill_proven = matches!(
            incremental_entry,
            IncrementalEntrySettlement::VerifiedOrNoChange
        ) && intent.state == IntentState::Cancelled
            && venue_order.as_ref().is_some_and(|order| {
                dec(&order.accumulated_fill_size).is_ok_and(|filled| filled == Decimal::ZERO)
            });
        let central_release = if zero_fill_proven {
            let order = venue_order.as_ref().ok_or("SPOT_ORDER_READBACK_PENDING")?;
            CentralRelease::from_terminal(
                &intent.intent_id,
                Some("SPOT_ZERO_FILL_TERMINAL"),
                self.release_cash_terminal(r, &intent, order).await,
            )
        } else {
            central_release
        };
        let financial_complete =
            financial_complete || (zero_fill_proven && central_release.is_settled());
        // Expose only what the original lot projector has actually recorded.
        // A positive order fill is not itself a verified available balance.
        let (local_owned_base, local_inventory_reason) = if zero_fill_proven && financial_complete {
            (Some("0".into()), None)
        } else if order_verified
            && matches!(
                incremental_entry,
                IncrementalEntrySettlement::VerifiedOrNoChange
            )
            && !zero_fill_proven
        {
            match r
                .execution
                .store
                .active_lots(deadline(), intent.instrument_id.clone())
                .await
                .and_then(|lots| {
                    okx_trade_execution::finance::cash_spot_owned_base(
                        &intent.instrument_id,
                        &intent.intent_id,
                        &lots,
                    )
                }) {
                Ok(quantity) if quantity >= Decimal::ZERO => (Some(exact(quantity)), None),
                Ok(_) => (None, Some("SPOT_OWNED_LOTS_PENDING".into())),
                Err(error) => (None, Some(err(error))),
            }
        } else {
            (None, None)
        };
        let protection = if let Some(reason) = &partial_entry_cancel_reason {
            super::super::cash_spot::CashSpotProtectionReadback::Pending {
                reason_code: reason.clone(),
            }
        } else {
            self.settle_cash_stop_readback(r, previous_protection, deadline())
                .await
        };
        let protection = if order_verified
            && matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
            && !zero_fill_proven
            && matches!(
                incremental_entry,
                IncrementalEntrySettlement::VerifiedOrNoChange
            )
            && local_owned_base.as_deref().is_some_and(|qty| qty != "0")
        {
            self.ensure_cash_stop_after_capture(r, &intent, deadline(), protection)
                .await
        } else {
            protection
        };
        let flat_candidate = !zero_fill_proven
            && order_verified
            && matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
            && matches!(
                incremental_entry,
                IncrementalEntrySettlement::VerifiedOrNoChange
            )
            && local_owned_base.as_deref() == Some("0");
        let sub_minimum = matches!(
            &protection,
            super::super::cash_spot::CashSpotProtectionReadback::Pending { reason_code }
                if reason_code == "SPOT_STOP_OWNED_BELOW_MINIMUM"
        );
        let central_release = if sub_minimum {
            CentralRelease::Blocked {
                reason_code: "SPOT_STOP_OWNED_BELOW_MINIMUM",
            }
        } else if flat_candidate && self.cash_submission_accepted() {
            let order = venue_order.as_ref().ok_or("SPOT_ORDER_READBACK_PENDING")?;
            CentralRelease::from_terminal(
                &intent.intent_id,
                Some("SPOT_FULL_CLOSE_TERMINAL"),
                self.release_cash_terminal(r, &intent, order).await,
            )
        } else {
            central_release
        };
        let financial_complete =
            financial_complete || (flat_candidate && central_release.is_settled());
        let reason = if declined_reserve {
            "SPOT_RESERVE_DENIED"
        } else if before_reserve {
            "SPOT_NO_SEND_BEFORE_RESERVE"
        } else if no_send && financial_complete {
            "SPOT_NO_SEND_RESERVE_RELEASED"
        } else if zero_fill_proven && financial_complete {
            "SPOT_ZERO_FILL_RELEASED"
        } else if flat_candidate && financial_complete {
            "SPOT_FULL_CLOSE_RELEASED"
        } else if sub_minimum {
            "SPOT_STOP_OWNED_BELOW_MINIMUM"
        } else if flat_candidate {
            "SPOT_FULL_CLOSE_CENTRAL_RISK_PENDING"
        } else if reserved_no_send {
            "SPOT_NO_SEND_RELEASE_PENDING"
        } else if matches!(intent.state, IntentState::Prepared | IntentState::Reserved) {
            "SPOT_AWAITING_SEND"
        } else if venue_readback_reason.is_some() {
            "SPOT_ORDER_READBACK_PENDING"
        } else if partial_entry_cancel_reason.is_some() {
            "SPOT_PARTIAL_ENTRY_CANCEL_PENDING"
        } else if incremental_entry.is_pending() {
            "SPOT_ENTRY_SETTLEMENT_PENDING"
        } else if zero_fill_proven {
            "SPOT_ZERO_FILL_RELEASE_PENDING"
        } else if matches!(
            &protection,
            super::super::cash_spot::CashSpotProtectionReadback::TerminalWithoutChild { .. }
        ) {
            "SPOT_STOP_TERMINAL_WITHOUT_CHILD_EXPOSURE_REMAINS"
        } else if matches!(
            &protection,
            super::super::cash_spot::CashSpotProtectionReadback::TriggeredSaleSettled { .. }
        ) {
            "SPOT_STOP_SALE_SETTLED_CENTRAL_RISK_PENDING"
        } else if matches!(
            &protection,
            super::super::cash_spot::CashSpotProtectionReadback::TriggeredOrderVerified { .. }
        ) {
            "SPOT_STOP_TRIGGER_FINANCIAL_SETTLEMENT_PENDING"
        } else if matches!(
            &protection,
            super::super::cash_spot::CashSpotProtectionReadback::LiveOrderVerified { .. }
        ) {
            "SPOT_STOP_LIVE_TRIGGER_SETTLEMENT_PENDING"
        } else {
            "SPOT_EXPOSURE_AND_PROTECTION_UNPROVEN"
        };
        let recovery = if no_send || zero_fill_proven || flat_candidate {
            RecoveryOutcome::from_central_release(&central_release, reason)
        } else {
            RecoveryOutcome::Pending {
                reason_code: Some(match &incremental_entry {
                    IncrementalEntrySettlement::Pending { reason_code, .. } => reason_code.clone(),
                    _ => venue_readback_reason
                        .clone()
                        .unwrap_or_else(|| reason.into()),
                }),
            }
        };
        let financial_quality = if before_reserve || declined_reserve {
            "not_applicable"
        } else if financial_complete {
            "verified"
        } else if reserved_no_send || zero_fill_proven || flat_candidate || sub_minimum {
            "pending"
        } else {
            "not_evaluated"
        };
        let send_state = cash_send_state(&intent.state, no_send, order_verified, false);
        Ok((
            TradeOutcome::Status(StatusOutcome::CashSpot(Box::new(status_readback(
                CashSpotStatus {
                    intent,
                    send_state,
                    venue_order,
                    venue_readback_reason,
                    partial_entry_cancel_reason,
                    incremental_entry_settlement: incremental_entry,
                    central_release,
                    financial_complete,
                    remaining_exposure: if (zero_fill_proven || flat_candidate)
                        && financial_complete
                    {
                        "zero"
                    } else if local_owned_base.is_some() {
                        "local_owned_unverified_at_venue"
                    } else {
                        "not_evaluated"
                    },
                    local_owned_base,
                    local_inventory_reason,
                    protection,
                    reason_code: reason,
                },
                StatusQuality {
                    execution: if no_send || reason == "SPOT_AWAITING_SEND" {
                        "not_started"
                    } else if order_verified {
                        "verified"
                    } else {
                        "not_evaluated"
                    },
                    financial: financial_quality,
                    entry_settlement: entry_quality,
                    protection: if (zero_fill_proven || flat_candidate) && financial_complete {
                        "not_applicable"
                    } else {
                        "not_evaluated"
                    },
                },
                (!financial_complete).then_some(reason),
                !financial_complete,
            )))),
            recovery,
        ))
    }

    /// Use the same signed order, capture, and local receipt owner as other
    /// reductions. A verified execution is not a verified financial release.
    async fn status_cash_sale(
        &self,
        r: &Arc<AccountResources>,
        mut intent: Box<StoredIntent<okx_trade_execution::CashSpotSaleIntentPlan>>,
    ) -> Result<(TradeOutcome, RecoveryOutcome), String> {
        let id = intent.intent_id.clone();
        let reload = || async {
            match r
                .execution
                .store
                .lookup_product_intent(
                    deadline(),
                    crate::execution_store::IntentLookup::new(
                        okx_trade_execution::TradeIntentLookup::IntentId(id.clone()),
                    )
                    .map_err(err)?,
                )
                .await
                .map_err(err)?
            {
                Some(okx_trade_execution::TradeIntentReadback::CashSpotSale(saved)) => Ok(saved),
                _ => Err("SPOT_SALE_INTENT_MISSING".to_owned()),
            }
        };
        if matches!(intent.state, IntentState::Prepared | IntentState::Reserved)
            && now() >= intent.deadline
        {
            r.execution
                .store
                .reject_unsent(deadline(), id.clone(), "COMMAND_EXPIRED".into())
                .await
                .map_err(err)?;
            intent = reload().await?;
        }
        let (owner, account) = r.execution.store.scope();
        let mut order = None;
        let mut reason = "SPOT_SALE_AWAITING_SEND".to_owned();
        let mut proof = CashSaleProof::Unproven;
        let mut stage = CashSalePendingStage::AwaitingSend;
        let mut owned = None;
        let mut venue_rejection_code = None;
        if intent.state == IntentState::Rejected {
            if r.execution
                .store
                .unsent_before_reserve(deadline(), id.clone())
                .await
                .map_err(err)?
            {
                proof = CashSaleProof::NoReserve;
                reason = "SPOT_SALE_NO_SEND".into();
            } else if r
                .execution
                .store
                .unsent_release_receipt(deadline(), id.clone())
                .await
                .map_err(err)?
                .is_some()
            {
                proof = CashSaleProof::Unsent;
                stage = CashSalePendingStage::UnsentRelease;
                match self.release_unsent(r, &*intent).await {
                    Ok(unsent_release::UnsentReleaseOutcome::LocalAcknowledged) => {
                        proof = CashSaleProof::UnsentReleased;
                        reason = "SPOT_SALE_UNSENT_RELEASED".into();
                    }
                    Ok(_) => reason = "SPOT_SALE_RELEASE_UNPROVEN".into(),
                    Err(failure) => reason = failure.reason_code,
                }
            } else {
                let store = &r.execution.store;
                stage = CashSalePendingStage::RejectionReceipts;
                let operation_id = |key| crate::execution_store::OperationId::new(key).map_err(err);
                let terminal = store
                    .operation(deadline(), operation_id(format!("terminal:{id}"))?)
                    .await
                    .map_err(err)?;
                let release = store
                    .operation(
                        deadline(),
                        operation_id(format!("local-terminal-release:{id}"))?,
                    )
                    .await
                    .map_err(err)?;
                if let (Some(terminal), Some(release)) = (terminal, release)
                    && terminal.kind == "TERMINAL"
                    && release.kind == "LOCAL_TERMINAL_RELEASE"
                    && terminal.request_hash == intent.request_hash
                    && release.request_hash == intent.request_hash
                    && terminal.result_ref == release.result_ref
                    && let Some(code) = terminal
                        .result_ref
                        .strip_prefix("exchange-explicit-rejection:")
                    && okx_trade_execution::finance::cash_sale_definitive_rejection(code)
                {
                    venue_rejection_code = Some(code.to_owned());
                    proof = CashSaleProof::RejectionReleased;
                    reason = "SPOT_SALE_EXCHANGE_REJECTED_RELEASED".into();
                } else {
                    reason = "SPOT_SALE_REJECTION_RECONCILIATION_PENDING".into();
                }
            }
        } else if !matches!(intent.state, IntentState::Prepared | IntentState::Reserved) {
            stage = CashSalePendingStage::OrderReadback;
            let observed = self
                .observe_cash_order(r, &intent, super::super::cash_spot::verify_cash_sale_order)
                .await;
            match observed {
                Err(cause) => reason = cause,
                Ok((read, state, filled)) => {
                    intent = reload().await?;
                    order = Some(read);
                    proof = CashSaleProof::OrderVerified;
                    let reconcile = async {
                        stage = CashSalePendingStage::SourceCapture;
                        crate::source_capture::capture_account_sources(
                            &r.observer,
                            &r.private_ws,
                            &r.execution,
                        )
                        .await
                        .map_err(|error| crate::source_capture::failure_code(&error).to_owned())?;
                        if state.terminal() {
                            stage = CashSalePendingStage::TerminalRelease;
                            let read = order.as_ref().ok_or("SPOT_SALE_ORDER_MISSING")?;
                            let at = terminal_order_update_time(Some(read))?
                                .ok_or("TERMINAL_ORDER_UPDATE_TIME_INVALID")?;
                            owner
                                .acknowledge_local_terminal_close(
                                    deadline(),
                                    account.to_owned(),
                                    id.clone(),
                                    read.order_id.clone(),
                                    filled,
                                    at,
                                )
                                .await
                                .map_err(err)?;
                            // The committed release remains a fact even if
                            // the subsequent inventory read cannot complete.
                            proof = CashSaleProof::OrderReleased;
                        }
                        stage = CashSalePendingStage::InventoryReadback;
                        let lots = r
                            .execution
                            .store
                            .active_lots(deadline(), intent.instrument_id.clone())
                            .await
                            .map_err(err)?;
                        okx_trade_execution::finance::cash_spot_owned_base(
                            &intent.instrument_id,
                            &intent.plan.original_intent_id,
                            &lots,
                        )
                        .map_err(err)
                    }
                    .await;
                    match reconcile {
                        Ok(quantity) => {
                            owned = Some(exact(quantity));
                            reason = if state.terminal() {
                                "SPOT_SALE_TERMINAL_VERIFIED"
                            } else {
                                stage = CashSalePendingStage::OrderNotTerminal;
                                "SPOT_SALE_OPEN"
                            }
                            .into();
                        }
                        Err(cause) => reason = cause,
                    }
                }
            }
        }
        let complete = proof.complete(owned.is_some());
        let execution_quality = if order.is_some() || venue_rejection_code.is_some() {
            "verified"
        } else if proof.no_send() {
            "not_started"
        } else {
            "not_evaluated"
        };
        let recovery = if complete {
            RecoveryOutcome::Settled
        } else {
            RecoveryOutcome::Pending {
                reason_code: Some(reason.clone()),
            }
        };
        let send_state = cash_send_state(
            &intent.state,
            proof.no_send(),
            order.is_some(),
            venue_rejection_code.is_some(),
        );
        Ok((
            TradeOutcome::Status(StatusOutcome::CashSpotSale(Box::new(status_readback(
                CashSpotSaleStatus {
                    intent,
                    send_state,
                    venue_order: order,
                    venue_rejection_code,
                    reason_code: reason,
                    pending_stage: (!complete).then_some(stage),
                    financial_complete: complete,
                    local_owned_base: owned,
                    local_reserve_released: proof.reserve_released(),
                },
                StatusQuality {
                    execution: execution_quality,
                    financial: if complete { "verified" } else { "pending" },
                    entry_settlement: "not_applicable",
                    protection: "not_evaluated",
                },
                (!complete).then_some("SPOT_SALE_RECONCILIATION_PENDING"),
                !complete,
            )))),
            recovery,
        ))
    }

    pub(in crate::trade_service) async fn status_intent_with_recovery(
        &self,
        r: &Arc<AccountResources>,
        reference: &str,
        invocation: Option<crate::diagnostics::ProtectionCleanupInvocation<'_>>,
    ) -> Result<(TradeOutcome, RecoveryOutcome), String> {
        let product = r
            .execution
            .store
            .lookup_product_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::Reference(reference.to_owned()),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
            .ok_or("INTENT_NOT_FOUND")?;
        let mut i = match product {
            okx_trade_execution::TradeIntentReadback::Contract(intent) => *intent,
            okx_trade_execution::TradeIntentReadback::CashSpot(intent) => {
                return self.status_cash_spot(r, intent).await;
            }
            okx_trade_execution::TradeIntentReadback::CashSpotSale(intent) => {
                return self.status_cash_sale(r, intent).await;
            }
        };
        // Historical fee/notional is a recorded fact, not an authorized entry.
        let entry_costs = if i.risk_increase
            && r.configuration.account_key.environment
                == okx_ipc_contracts::accounts::Environment::Real
        {
            let id = i.intent_id.clone();
            let (quote, admission) = r
                .execution
                .store
                .entry_cost_evidence(deadline(), id)
                .await
                .map_err(err)?;
            Some(entry_cost_status(quote, admission)?)
        } else {
            None
        };
        // Persisted incidents remain safety-active even when a later algo GET
        // reports live. An observed flat venue position is not an SQL resolution.
        let prior_protection_incident =
            protection_incident_still_unresolved(i.incident.as_deref(), false);
        let mut protection_failed = false;
        let mut protection_failure_observed_at = None;
        let mut protection_source_pending = false;
        let mut protection_retirement = None;
        let mut aggregate_protection_blocker: Option<String> = None;
        let mut venue_flat_verified = false;
        let mut signed_position_qty = None;
        if matches!(i.state, IntentState::Prepared | IntentState::Reserved) {
            if now() >= i.deadline {
                let id = i.intent_id.clone();
                r.execution
                    .store
                    .reject_unsent(deadline(), id, "COMMAND_EXPIRED".into())
                    .await
                    .map_err(err)?;
                i = self.find_intent(r, &i.intent_id).await?;
            } else {
                return Ok((
                    TradeOutcome::Status(StatusOutcome::Prepared(Box::new(completed_readback(
                        PreparedStatus {
                            intent: i,
                            remaining_exposure: "not_evaluated",
                            entry_costs,
                        },
                    )))),
                    RecoveryOutcome::Pending { reason_code: None },
                ));
            }
        }
        let id = i.intent_id.clone();
        let declined_reserve = r
            .execution
            .store
            .declined_reserve(deadline(), id)
            .await
            .map_err(err)?;
        if declined_reserve {
            return Ok((
                TradeOutcome::Status(StatusOutcome::NoSend(Box::new(completed_readback(
                    NoSendStatus {
                        intent: i.clone(),
                        send_state: "NOT_STARTED",
                        entry_costs,
                        rejection_origin: RejectionOrigin::Central,
                        primary_reason: i.incident.clone(),
                        finance_state: None,
                        central_release: CentralRelease::NotRequired {
                            proof: "RESERVE_DENIED",
                        },
                    },
                )))),
                RecoveryOutcome::Settled,
            ));
        }
        // F1: no risk command was ever attempted. The SQL terminal receipt
        // and absent reserve marker jointly prove no-send / no central risk;
        // skip unrelated venue and financial I/O.
        let id = i.intent_id.clone();
        let unsent_before_reserve = r
            .execution
            .store
            .unsent_before_reserve(deadline(), id)
            .await
            .map_err(err)?;
        if unsent_before_reserve {
            return Ok((
                TradeOutcome::Status(StatusOutcome::NoSend(Box::new(completed_readback(
                    NoSendStatus {
                        intent: i.clone(),
                        send_state: "NOT_STARTED",
                        entry_costs,
                        rejection_origin: RejectionOrigin::Local,
                        primary_reason: i.incident.clone(),
                        finance_state: Some("NOT_APPLICABLE"),
                        central_release: CentralRelease::NotRequired {
                            proof: "PRE_RESERVE_SQL",
                        },
                    },
                )))),
                RecoveryOutcome::Settled,
            ));
        }
        // A durable SQL REJECTED_UNSENT can release its central reservation
        // independently of exchange history/fees. Other rejected intents
        // still require the full authoritative reconciliation below.
        let id = i.intent_id.clone();
        let no_send = r
            .execution
            .store
            .unsent_release_receipt(deadline(), id)
            .await
            .map_err(err)?
            .is_some();
        if no_send {
            // A completed native SQL REJECTED_UNSENT receipt is proof that
            // this intent never touched venue. It needs neither a fills
            // backfill nor an account-wide finance snapshot for release.
            let central_release = match self.release_unsent(r, &i).await {
                Ok(_) => CentralRelease::Verified {
                    proof: Some("SQL_NO_SEND"),
                    diagnostic_reference: None,
                },
                Err(failure) => CentralRelease::unsent_failure(failure),
            };
            let recovery = RecoveryOutcome::from_central_release(
                &central_release,
                "UNSENT_RELEASE_NOT_EVALUATED",
            );
            return Ok((
                TradeOutcome::Status(StatusOutcome::NoSend(Box::new(completed_readback(
                    NoSendStatus {
                        intent: i.clone(),
                        send_state: "NOT_STARTED",
                        entry_costs,
                        rejection_origin: RejectionOrigin::Local,
                        primary_reason: i.incident.clone(),
                        finance_state: Some("NOT_APPLICABLE"),
                        central_release,
                    },
                )))),
                recovery,
            ));
        }
        let original_id = i.intent_id.clone();
        let (observed_intent, order) = match self.observe_intent_order(r, i).await {
            Ok(observed) => observed,
            Err(reason)
                if matches!(
                    reason.as_str(),
                    "SHORT_ENTRY_ORDER_TERMS_MISMATCH"
                        | "ORDER_READBACK_STATE_QUANTITY_MISMATCH"
                        | "ORDER_READBACK_TERMINAL_STATE_CONFLICT"
                        | "ORDER_READBACK_TERMINAL_CONFLICT"
                ) =>
            {
                // A contradictory order cannot prove a terminal transition,
                // replacement or release. It also must not suppress the
                // independent signed fill/bill and position capture: actual
                // economics belong to the same original financial owner.
                // Preserve the mismatch even when capture fails; neither
                // result authorizes a new Create or speculative safety Close.
                let financial = crate::source_capture::capture_account_sources(
                    &r.observer,
                    &r.private_ws,
                    &r.execution,
                )
                .await;
                tracing::warn!(
                    intent_id = %original_id,
                    financial_capture_complete = financial.is_ok(),
                    reason_code = %reason,
                    "contract order reconciliation remains pending"
                );
                return Ok((
                    uncertain(&original_id, &reason),
                    RecoveryOutcome::Pending {
                        reason_code: Some(reason),
                    },
                ));
            }
            Err(reason)
                if matches!(
                    reason.as_str(),
                    "ORDER_READBACK_INCOMPLETE_NO_RESUBMIT" | "EXCHANGE_ORDER_STATE_UNKNOWN"
                ) =>
            {
                return Ok((
                    uncertain(&original_id, &reason),
                    RecoveryOutcome::Pending {
                        reason_code: Some(reason),
                    },
                ));
            }
            Err(reason) => return Err(reason),
        };
        i = observed_intent;
        if let Some(o) = &order {
            let filled = verified_order_readback(&i, o)?;
            // Both entry and reduction status must reconcile against fresh
            // authenticated account facts. A private GET may be deferred by
            // the existing per-user RateBudget without ever reaching OKX.
            // Wait only for that LOCAL no-send read admission, within the
            // existing finite status deadline. No venue mutation is retried,
            // no stale snapshot is substituted, and terminal release still
            // requires independent finance/census proof.
            let snapshot = r.observer.snapshot_until(deadline()).await.map_err(err)?;
            let position_qty = verified_intent_position_quantity(
                &i.plan.position_side,
                snapshot
                    .positions
                    .iter()
                    .filter(|p| p.instrument_id == i.instrument_id)
                    .map(|p| (p.position_side.as_str(), p.position.as_str())),
            )?;
            signed_position_qty = Some(position_qty);
            let exposed = position_qty > Decimal::ZERO;
            // A reduction's local terminal marker is not discharged by an
            // order ACK. Require an authenticated flat-instrument readback.
            venue_flat_verified = verify_instrument_is_flat(
                &i.instrument_id,
                snapshot
                    .positions
                    .iter()
                    .map(|p| (p.instrument_id.as_str(), p.position.as_str())),
            )
            .is_ok();
            protection_cleanup::cleanup_flat_protection(
                protection_cleanup::CleanupDependencies {
                    store: &r.execution.store,
                    observer: &r.observer,
                    trade: &r.execution.trade,
                    clock: &r.execution.clock,
                    mutation_capacity: &r.mutation_capacity,
                    verified_uid: &r.configuration.account_key.verified_uid,
                    trace: &r.protection_operation_trace,
                },
                protection_cleanup::CleanupOrderFacts {
                    intent_id: &i.intent_id,
                    client_order_id: &i.client_order_id,
                    instrument_id: &i.instrument_id,
                    risk_increase: i.risk_increase,
                    signed_exposed: exposed,
                    venue_order_state: &o.state,
                    invocation,
                },
            )
            .await?;
            // An Add ACK with zero executed contracts does NOT own the
            // previously protected position observed on this net-mode
            // instrument. The pre-POST signed full-cohort census verified
            // that earlier exposure and its live stops. An unfilled Add
            // must retain its central reservation, but its attached stop
            // is not yet an active stop against the old lots. Never
            // emergency-cancel an unrelated managed position because a
            // new limit order has not filled.
            if i.risk_increase && exposed && filled > Decimal::ZERO && !prior_protection_incident {
                // Gross entry fills are historical; after a separately
                // proven partial Reduce the ONLY permitted smaller stop is
                // the still-owned SQL lot quantity with a verified durable
                // single-send amendment receipt. An unsigned/synthetic
                // smaller live stop is always rejected.
                let effective = r
                    .execution
                    .store
                    .effective_protection(deadline(), i.intent_id.clone(), filled)
                    .await
                    .map_err(err)?;
                if let okx_trade_execution::EffectiveProtection::Live(effective_protected) =
                    effective
                {
                    let algo_client = i
                        .client_order_id
                        .get(..31)
                        .map(|client| format!("s{client}"))
                        .ok_or("PROTECTION_CLIENT_ID_INVALID")?;
                    let p = r
                        .execution
                        .trade
                        .algo_order_by_client_id(&algo_client)
                        .await;
                    match p {
                        Ok(p)
                            if signed_position_below_sql_lot_with_live_old_stop(
                                &i,
                                effective_protected,
                                position_qty,
                                &p,
                            ) =>
                        {
                            // Position GET has moved ahead of the SQL lot
                            // projection (for example, after signed Reduce
                            // execution but before its native finance ingest).
                            // The exact original stop is still live. Remain
                            // fail-closed and retry after source convergence;
                            // do NOT create an irreversible incident merely
                            // because these independently owned observations
                            // have different timestamps.
                            protection_source_pending = true;
                        }
                        Ok(p)
                            if verified_live_protection(&i, effective_protected, &p).is_ok()
                                && protection_covers_managed_increment(
                                    &i.plan.side,
                                    &p.side,
                                    effective_protected,
                                    position_qty,
                                    &p.size,
                                ) =>
                        {
                            let source_digest = digest(&p)?;
                            let protection = okx_trade_execution::ProtectionReceipt {
                                intent_id: i.intent_id.clone(),
                                algo_id: p.algo_order_id,
                                side: p.side,
                                quantity: effective_protected,
                                trigger_price: i.plan.stop_price.ok_or("STOP_PRICE_MISSING")?,
                                trigger_basis: "mark".into(),
                                verified_at: now(),
                                source_digest,
                            };
                            r.execution
                                .store
                                .verify_protection(deadline(), protection)
                                .await
                                .map_err(err)?;
                            // If the live venue quantity exceeds this intent's
                            // fill, the previous position MUST still be covered by
                            // its own SQL lots, distinct venue stop(s) and active
                            // RiskBook reservation. Reuse the sole full-cohort
                            // signed census, never simply subtract the old qty.
                            if position_qty > effective_protected {
                                let aggregate_result =
                                    match self.governance.read().await.snapshot().cloned() {
                                        Some(state) => self
                                            .census_for_managed_protection_until(&state, deadline())
                                            .await
                                            .map(|_| ()),
                                        None => Err(
                                            super::execute::ManagedProtectionCensusError::Denied(
                                                "AUTHORITY_UNAVAILABLE".into(),
                                            ),
                                        ),
                                    };
                                match aggregate_result {
                                Ok(()) => {}
                                Err(
                                    super::execute::ManagedProtectionCensusError::SourceBeforeLedgerFill,
                                ) => {
                                    // A signed venue position older than an already
                                    // committed SQL fill cannot prove a missing stop
                                    // or authorize an emergency Close. New-risk
                                    // census still fails closed until fresh source.
                                    protection_source_pending = true;
                                    eprintln!(
                                        "MANAGED_AGGREGATE_SOURCE_PENDING_V1:POSITION_BEFORE_SQL_FILL"
                                    );
                                }
                                Err(super::execute::ManagedProtectionCensusError::PendingPeerPost) => {
                                    // Another SQL intent is POSTING/UNKNOWN. Its venue
                                    // outcome and any attached protection are unresolved,
                                    // not a verified failure of this intent's live stop.
                                    // Keep the global new-risk census fail-closed, report
                                    // source pending, and do not create a speculative
                                    // safety_close for a different owned position.
                                    protection_source_pending = true;
                                    eprintln!(
                                        "MANAGED_AGGREGATE_SOURCE_PENDING_V1:COHORT_UNRESOLVED_POST_OUTCOME"
                                    );
                                }
                                Err(super::execute::ManagedProtectionCensusError::Denied(reason))
                                    if reason == "UNATTRIBUTED_EXCHANGE_POSITION" => {
                                    // This branch already verified this intent's exact
                                    // live stop and committed its protection receipt.
                                    // Additional, unowned venue exposure still denies
                                    // the complete new-risk census. It is not evidence
                                    // that this particular stop disappeared, and cannot
                                    // authorize a safety close of these owned lots.
                                    aggregate_protection_blocker = Some(reason);
                                }
                                Err(super::execute::ManagedProtectionCensusError::Denied(reason)) => {
                                    eprintln!("MANAGED_AGGREGATE_CENSUS_DENIAL_V1:{reason}");
                                    protection_failed = true;
                                    protection_failure_observed_at = Some(Instant::now());
                                    let id = i.intent_id.clone();
                                    r.execution
                                        .store
                                        .protection_incident(deadline(),id,"MANAGED_AGGREGATE_PROTECTION_UNVERIFIED".into())
                                        .await
                                        .map_err(err)?;
                                }
                            }
                            }
                        }
                        _ => {
                            protection_failed = true;
                            protection_failure_observed_at = Some(Instant::now());
                            let id = i.intent_id.clone();
                            r.execution
                                .store
                                .protection_incident(
                                    deadline(),
                                    id,
                                    "PROTECTION_PENDING_OR_FAILED".into(),
                                )
                                .await
                                .map_err(err)?;
                        }
                    }
                } else if let okx_trade_execution::EffectiveProtection::Retired(evidence) =
                    effective
                {
                    protection_retirement = Some(evidence);
                }
            }
        }
        // A confirmed failure of the attached stop must start the protective
        // policy BEFORE any possibly slow/failed finance capture. The durable
        // incident already blocks new risk. The only pre-finance venue mutation
        // allowed is a single ACK-bound cancel of this exact entry order.
        // A reduce/Close needs independently captured signed fills and SQL lots.
        let previously_unprotected_exposure = prior_protection_incident
            && signed_position_qty.is_some_and(|quantity| quantity > Decimal::ZERO);
        let protective = if protection_failed || previously_unprotected_exposure {
            Some(
                bounded_protection_before_finance(
                    protection_failure_observed_at.unwrap_or_else(Instant::now),
                    Duration::from_secs(2),
                    self.emergency_protection_before_finance(
                        r,
                        &i,
                        signed_position_qty.ok_or("EMERGENCY_SIGNED_POSITION_MISSING")?,
                    ),
                )
                .await,
            )
        } else {
            None
        };
        // No proven owned quantity or unresolved network outcome authorizes
        // any further mutation. Return the durable incident and an explicit
        // protective blocker immediately; the account background source
        // owner continues capture independently. A later trade.status may
        // perform a source-backed Close, never retry an unknown POST.
        if protective
            .as_ref()
            .is_some_and(ProtectionBeforeFinance::is_blocked)
        {
            let action = protective.expect("blocked protective outcome exists");
            eprintln!(
                "T10_08_PROTECTIVE_BLOCKER_V1:{}",
                json!({
                    "intent_id":i.intent_id,
                    "elapsed_ms":action.elapsed_ms(),
                    "reason_code":action.reason_code(),
                    "phase":"before_financial_capture",
                    "retry_create":false
                })
            );
            let result = status_readback(
                ProtectionBlockedStatus {
                    intent: i,
                    remaining_exposure: None,
                    entry_costs,
                    entry_fill_evidence: EntryFillEvidence::NotEvaluated {
                        all_in_entry_cost_proven: false,
                    },
                    protection_incident: true,
                    protection_source_pending,
                    aggregate_protection_blocker,
                    compensation: action,
                    financial_complete: false,
                    central_release: CentralRelease::Blocked {
                        reason_code: "PROTECTION_INCIDENT_UNRESOLVED",
                    },
                    next_action: "trade.status",
                },
                StatusQuality {
                    execution: "authenticated_readback",
                    financial: "incomplete",
                    entry_settlement: "pending",
                    protection: "incident",
                },
                Some("EMERGENCY_PROTECTION_UNRESOLVED"),
                true,
            );
            return Ok((
                TradeOutcome::Status(StatusOutcome::ProtectionBlocked(Box::new(result))),
                RecoveryOutcome::Pending {
                    reason_code: Some("PROTECTION_INCIDENT_UNRESOLVED".to_owned()),
                },
            ));
        }
        // Even when a source-backed protective Close was attempted above,
        // settlement/central release remain subject to the ordinary signed
        // financial capture. Never interpret Close ACK as a finance proof.
        let financial_capture = crate::source_capture::capture_account_sources(
            &r.observer,
            &r.private_ws,
            &r.execution,
        )
        .await;
        let financial_error = financial_capture.as_ref().err().map(ToString::to_string);
        let financial = financial_capture.is_ok();
        let compensation = protective;
        // Count every independently captured partial fill + linked fee bill
        // against the original frozen admission before a terminal release.
        // A missing bill is PENDING, never zero or an invented risk refund.
        // This uses the same SQLite owner and central SETTLE_ENTRY command.
        let verified_zero_cancel = i.state == IntentState::Cancelled
            && order.as_ref().is_some_and(|venue| {
                verified_terminal_order_update_time(&i, Some(venue)).is_ok()
                    && verified_order_readback(&i, venue) == Ok(Decimal::ZERO)
            });
        let incremental_entry = if financial && i.risk_increase && verified_zero_cancel {
            // The terminal zero-fee proof and central settlement are owned
            // exclusively by release_terminal; a missing partial fill cannot
            // be treated as an incremental settlement failure.
            IncrementalEntrySettlement::NotApplicableZeroFillTerminal
        } else if financial
            && i.risk_increase
            && matches!(
                i.state,
                IntentState::PartiallyFilled | IntentState::Filled | IntentState::Cancelled
            )
        {
            match entry_settlement::settle_incremental_entry(
                &r.configuration.account_key,
                &i,
                order.as_ref(),
                &r.execution.store,
                &self.risk,
                &self.governance,
                deadline,
            )
            .await
            {
                Ok(_) => IncrementalEntrySettlement::VerifiedOrNoChange,
                Err(reason) => IncrementalEntrySettlement::Pending {
                    reason_code: reason.reason_code,
                    stage: reason.stage,
                    kind: reason.kind,
                    intent_id: reason.intent_id,
                    intent_revision: reason.intent_revision,
                },
            }
        } else {
            IncrementalEntrySettlement::NotEvaluated
        };
        let filled_reduce = financial
            && !i.risk_increase
            && i.plan.operation == "reduce"
            && i.state == IntentState::Filled;
        let historical_reduce = if filled_reduce {
            let venue = order.as_ref().ok_or("REDUCE_VENUE_READBACK_MISSING")?;
            let filled = verified_order_readback(&i, venue)?;
            let venue_at = verified_terminal_order_update_time(&i, Some(venue))?;
            let (owner, account) = r.execution.store.scope();
            owner
                .verified_reduce_terminal_receipt(
                    deadline(),
                    account.into(),
                    i.intent_id.clone(),
                    venue.order_id.clone(),
                    filled,
                    venue_at,
                )
                .await
                .map_err(err)?
        } else {
            None
        };
        let protection_adjustment = if let Some(source_digest) = historical_reduce {
            ProtectionAdjustment::HistoricalTerminal {
                state: "historical_terminal",
                source_digest,
                no_second_post: true,
            }
        } else if filled_reduce && signed_position_qty.is_some_and(|qty| qty > Decimal::ZERO) {
            match self
                .shrink_stop_after_reduce(
                    r,
                    &i,
                    order.as_ref().ok_or("REDUCE_VENUE_READBACK_MISSING")?,
                    signed_position_qty.ok_or("REDUCE_SIGNED_POSITION_MISSING")?,
                )
                .await
            {
                Ok(state) => ProtectionAdjustment::Shrink(state),
                Err(reason) => ProtectionAdjustment::Blocked {
                    state: "blocked",
                    reason_code: reason,
                    retry_amend: false,
                    next_action: "trade.status",
                },
            }
        } else {
            ProtectionAdjustment::NotApplicable {
                state: "not_applicable",
            }
        };
        // Only a lost Worker settlement reply with a VERIFIED, still-unacked
        // immutable SQL revision may defer terminal RELEASE. A generic pending
        // source/finance state is NOT enough (T09.6/T10-09 regression).
        // This is one read-only query against the original account SQL owner.
        let settlement_reply_lost = incremental_entry.has_lost_risk_reply();
        let original_partial_unacked =
            if i.risk_increase && i.state.terminal() && financial && settlement_reply_lost {
                let id = i.intent_id.clone();
                r.execution
                    .store
                    .partial_entry_ack_pending(deadline(), id)
                    .await
                    .map_err(err)?
            } else {
                false
            };
        let verified_reduce_position = match &protection_adjustment {
            ProtectionAdjustment::Shrink(readback) if !readback.is_pending() => signed_position_qty,
            _ => None,
        };
        let central_release = if original_partial_unacked {
            CentralRelease::Pending {
                reason_code: "ENTRY_PARTIAL_SQL_ACK_PENDING".into(),
                scope: "intent",
                next_action: "trade.status",
                failure: None,
                diagnostic_reference: None,
                diagnostic: None,
            }
        } else if financial
            && protection_retirement.is_some()
            && signed_position_qty.is_some_and(|qty| qty > Decimal::ZERO)
        {
            // The original owner has proved retirement, not financial
            // release. The existing terminal RiskBook gate requires the
            // instrument flat; don't launch a knowingly impossible RELEASE.
            CentralRelease::Pending {
                reason_code: "TERMINAL_INSTRUMENT_EXPOSURE_REMAINS".into(),
                scope: "intent",
                next_action: "trade.status",
                failure: None,
                diagnostic_reference: None,
                diagnostic: None,
            }
        } else if matches!(
            &protection_adjustment,
            ProtectionAdjustment::HistoricalTerminal { .. }
        ) {
            CentralRelease::Verified {
                proof: Some("LOCAL_REDUCE_TERMINAL_RELEASE"),
                diagnostic_reference: None,
            }
        } else if i.state.terminal() && financial {
            CentralRelease::from_terminal(
                &i.intent_id,
                verified_reduce_position.map(|_| "LOCAL_REDUCE_TERMINAL_RELEASE"),
                self.release_terminal(
                    r,
                    &i,
                    order.as_ref(),
                    venue_flat_verified,
                    verified_reduce_position,
                    invocation,
                )
                .await,
            )
        } else {
            CentralRelease::NotEvaluated
        };
        let instrument = i.instrument_id.clone();
        let lots = r
            .execution
            .store
            .active_lots(deadline(), instrument)
            .await
            .map_err(err)?;
        let exposure = lots
            .iter()
            .filter(|l| l.intent_id.as_deref() == Some(&i.intent_id))
            .fold(Decimal::ZERO, |s, l| s + l.remaining_qty);
        let protection = if protection_retirement.is_some() {
            // Historical positive stop is retained in SQL; it is not a
            // current protection receipt for this exhausted opening.
            None
        } else {
            r.execution
                .store
                .protection(deadline(), i.intent_id.clone())
                .await
                .map_err(err)?
        };
        // Expose the immutable, cursor-covered source ledger for this intent,
        // not an estimate from venue order status or a permission to settle
        // central USD entry spend. Missing coverage remains explicitly blocked.
        let entry_fill_evidence = if financial && i.risk_increase {
            let evidence_id = i.intent_id.clone();
            let source_result = async {
                let partition =
                    okx_trade_execution::finance::LinearUsdtContract::parse(&i.instrument_id)
                        .ok_or(okx_trade_execution::StoreError::Invalid(
                            "ENTRY_FILL_COVERAGE_UNPROVEN",
                        ))?
                        .fill_partition();
                let cursor = r
                    .execution
                    .store
                    .cursor(deadline(), "fills".into(), partition.into())
                    .await?
                    .ok_or(okx_trade_execution::StoreError::Invalid(
                        "ENTRY_FILL_COVERAGE_UNPROVEN",
                    ))?;
                r.execution
                    .store
                    .intent_fill_cost_evidence(deadline(), evidence_id, cursor.watermark)
                    .await
            }
            .await;
            match source_result {
                Ok(source) => match order.as_ref() {
                    Some(observed) => match verify_venue_fill_coverage(&i, &source, observed) {
                        Ok(()) => {
                            // The independent venue order proves the
                            // filled quantity, not that the venue has
                            // published its final fee bill. Cross-check
                            // each raw fill's fee with the SAME account
                            // finance event linked by a real bill.
                            let bill_id = i.intent_id.clone();
                            let through = source.covered_through;
                            match r
                                .execution
                                .store
                                .intent_fee_bill_evidence(deadline(), bill_id, through)
                                .await
                            {
                                Ok(billed) => {
                                    EntryFillEvidence::VerifiedNativeFillAndBillFeeSources {
                                        scope: "USDT_fee_bill_source_link_only",
                                        final_bill_and_margin_debit_proven: false,
                                        all_in_entry_cost_proven: false,
                                        source: billed,
                                    }
                                }
                                Err(reason) => EntryFillEvidence::NativeFillsVerifiedBillPending {
                                    scope: "USDT_fill_notional_and_fee_only",
                                    all_in_entry_cost_proven: false,
                                    reason_code: err(reason),
                                    source,
                                },
                            }
                        }
                        Err(reason) => EntryFillEvidence::Incomplete {
                            all_in_entry_cost_proven: false,
                            reason_code: reason,
                        },
                    },
                    None => EntryFillEvidence::Incomplete {
                        all_in_entry_cost_proven: false,
                        reason_code: "ENTRY_FILL_VENUE_ORDER_UNAVAILABLE".into(),
                    },
                },
                Err(reason) => EntryFillEvidence::Incomplete {
                    all_in_entry_cost_proven: false,
                    reason_code: err(reason),
                },
            }
        } else {
            EntryFillEvidence::NotEvaluated {
                all_in_entry_cost_proven: false,
            }
        };
        let entry_fill_pending =
            entry_fill_finance_pending(i.risk_increase, verified_zero_cancel, &entry_fill_evidence);
        let settlement_pending =
            incremental_entry.is_pending() || central_release.is_pending() || entry_fill_pending;
        // A verified flat position alone cannot retire the durable SQL risk
        // stop. Final remediation requires independently complete finance,
        // Worker release, ZERO native lots and a NEW flat+orphan-free venue
        // readback, committed together by the SQL owner.
        let mut remediation_committed = false;
        let mut protection_remediation = ProtectionRemediation::NotEvaluated;
        if prior_protection_incident
            && venue_flat_verified
            && financial
            && !settlement_pending
            && exposure == Decimal::ZERO
            && central_release.is_verified()
        {
            // Bracket the signed risk-algo census with two account snapshots.
            // A changing position/order during this I/O interval cannot prove
            // stable flat state; a mismatched UID or incomplete algo page denies.
            let first = r.observer.snapshot_until(deadline()).await;
            let algos = r.observer.pending_derivative_risk_algos().await;
            let last = r.observer.snapshot_until(deadline()).await;
            match (first, algos, last) {
                (Ok(first), Ok(algos), Ok(last))
                    if first.account_uid_fingerprint == last.account_uid_fingerprint
                        && first.positions == last.positions
                        && first.pending_orders == last.pending_orders
                        && first
                            .balance
                            .same_values_ignoring_update_times(&last.balance)
                        && verify_instrument_is_flat(
                            &i.instrument_id,
                            last.positions
                                .iter()
                                .map(|p| (p.instrument_id.as_str(), p.position.as_str())),
                        )
                        .is_ok()
                        && algos.complete_within_bound
                        && !algos
                            .samples
                            .iter()
                            .any(|a| a.instrument_id == i.instrument_id) =>
                {
                    // This is a persistent SQL proof preimage.  The historical
                    // fields were serde_json::Value maps (canonical sorted
                    // keys). Preserve that order at the *digest serialization
                    // boundary*, while all financial decisions stay typed.
                    let fill_digest_wire =
                        serde_json::to_value(&entry_fill_evidence).map_err(err)?;
                    let release_digest_wire =
                        serde_json::to_value(&central_release).map_err(err)?;
                    let source_digest = digest(&(
                        "protection-flat-source-proof/v1",
                        &i.intent_id,
                        &i.plan_hash,
                        &first.account_uid_fingerprint,
                        &last.account_uid_fingerprint,
                        &algos.samples,
                        &order,
                        &fill_digest_wire,
                        &release_digest_wire,
                        now(),
                    ))?;
                    let id = i.intent_id.clone();
                    let proof = source_digest.clone();
                    let committed = r
                        .execution
                        .store
                        .resolve_protection_incident_after_flat(deadline(), id, proof)
                        .await
                        .map_err(err)?;
                    if committed {
                        i = self.find_intent(r, &i.intent_id).await?;
                        remediation_committed = true;
                        protection_remediation =
                            ProtectionRemediation::VerifiedFlatNoOrphans { source_digest };
                    }
                }
                _ => {
                    protection_remediation = ProtectionRemediation::Pending {
                        reason_code: "FLAT_OR_ALGO_SOURCE_UNVERIFIED".into(),
                    };
                }
            }
        }
        let prior_protection_incident_unresolved =
            protection_incident_still_unresolved(i.incident.as_deref(), remediation_committed);
        let live_protection_incident = protection_failed || prior_protection_incident_unresolved;
        let financial_complete = financial && !settlement_pending;
        let warning = if live_protection_incident {
            Some("PROTECTION_INCIDENT_REMEDIATION_UNVERIFIED")
        } else if protection_source_pending {
            Some("PROTECTION_SOURCE_BEFORE_SQL_FILL")
        } else if aggregate_protection_blocker.is_some() {
            Some("UNATTRIBUTED_EXCHANGE_POSITION")
        } else if !financial || entry_fill_pending {
            Some("FINANCIAL_BACKFILL_PENDING")
        } else if settlement_pending {
            Some("ENTRY_SETTLEMENT_PENDING")
        } else if protection_adjustment.is_blocked_or_pending() {
            Some("PROTECTION_ADJUSTMENT_PENDING")
        } else {
            unresolved_terminal_or_compensation(&i.state, &central_release, compensation.as_ref())
        };
        let quality = StatusQuality {
            execution: "authenticated_readback",
            financial: if financial_complete {
                "complete"
            } else {
                "incomplete"
            },
            entry_settlement: if settlement_pending {
                "pending"
            } else {
                "evaluated"
            },
            protection: if live_protection_incident {
                "incident"
            } else if protection_source_pending {
                "pending_source_coherence"
            } else if aggregate_protection_blocker.is_some() {
                "own_verified_cohort_blocked"
            } else if protection_retirement.is_some() {
                "original_stop_retired"
            } else {
                "evaluated"
            },
        };
        let recovery = RecoveryOutcome::from_central_release(
            &central_release,
            warning.unwrap_or(if i.state.terminal() {
                "TERMINAL_RELEASE_NOT_EVALUATED"
            } else {
                "ORDER_NOT_TERMINAL"
            }),
        );
        let result = status_readback(
            ReconciledStatus {
                intent: i,
                remaining_exposure: financial.then(|| exact(exposure)),
                entry_costs,
                entry_fill_evidence,
                incremental_entry_settlement: incremental_entry,
                protection,
                protection_retirement,
                central_release,
                protection_adjustment,
                protection_remediation,
                financial_error,
                financial_complete,
                protection_incident: live_protection_incident,
                prior_protection_incident_unresolved,
                protection_source_pending,
                aggregate_protection_blocker,
                compensation,
            },
            quality,
            warning,
            warning.is_some(),
        );
        Ok((
            TradeOutcome::Status(StatusOutcome::Reconciled(Box::new(result))),
            recovery,
        ))
    }
    /// Public Status, Execute rejection and maintenance share this operation.
    pub(in crate::trade_service) async fn release_unsent<P>(
        &self,
        r: &AccountResources,
        i: &StoredIntent<P>,
    ) -> Result<unsent_release::UnsentReleaseOutcome, unsent_release::UnsentReleaseError> {
        unsent_release::release_unsent(
            r.configuration.account_key.environment,
            i,
            unsent_release::UnsentReleaseDependencies {
                store: &r.execution.store,
                governance: &self.governance,
                sql_deadline: deadline,
            },
        )
        .await
    }
    // A later independent terminal read may arrive after an ambiguous ACK,
    // a still-live readback or a restart. Complete the original claim only;
    // a terminal observation without a prior claim creates no cancel record.
    async fn confirm_safety_cancel_terminal<P>(
        r: &AccountResources,
        i: &StoredIntent<P>,
    ) -> Result<(), String> {
        let key = crate::execution_store::OperationId::new(format!(
            "safety_cancel_{}",
            i.client_order_id
        ))
        .map_err(err)?;
        let hash = digest(&(i.intent_id.clone(), "unprotected_entry_cancel"))?;
        let Some(prior) = r
            .execution
            .store
            .operation(deadline(), key.clone())
            .await
            .map_err(err)?
        else {
            return Ok(());
        };
        if prior.kind != "safety_cancel" || prior.request_hash != hash {
            return Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into());
        }
        match prior.result_ref.as_str() {
            "TERMINAL_VERIFIED" => Ok(()),
            "POSTING" => {
                r.execution
                    .store
                    .operation_receipt(
                        deadline(),
                        key,
                        hash,
                        "safety_cancel".into(),
                        "TERMINAL_VERIFIED".into(),
                    )
                    .await
                    .map_err(err)?;
                Ok(())
            }
            _ => Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into()),
        }
    }

    /// One durable cancellation claim for the unfilled part of an exact
    /// already verified entry, regardless of product. Only independently
    /// verified terminal order evidence can complete this operation.
    async fn cancel_unprotected_entry_once<P>(
        &self,
        r: &AccountResources,
        i: &StoredIntent<P>,
        verify: impl FnOnce(&StoredIntent<P>, &okx_api::TradeOrderDetails) -> Result<Decimal, String>,
    ) -> Result<(okx_api::TradeOrderDetails, Decimal), String> {
        let permit = r
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        let key = crate::execution_store::OperationId::new(format!(
            "safety_cancel_{}",
            i.client_order_id
        ))
        .map_err(err)?;
        let hash = digest(&(i.intent_id.clone(), "unprotected_entry_cancel"))?;
        if let Some(prior) = r
            .execution
            .store
            .operation(deadline(), key.clone())
            .await
            .map_err(err)?
        {
            if prior.kind != "safety_cancel" || prior.request_hash != hash {
                return Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into());
            }
            return Err("SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
        }
        let request = CancelOrderRequest {
            instrument_id: i.instrument_id.clone(),
            client_order_id: i.client_order_id.clone(),
        };
        // LOCAL no-send admission precedes the durable possible-POST
        // claim. A timeout AFTER BEGIN must never authorize a retry.
        let timing = r
            .execution
            .clock
            .clock_evidence()
            .await
            .map_err(err)?
            .mutation_timing(5000)
            .map_err(err)?;
        let rate = r
            .execution
            .trade
            .admit_cancel_order(&request)
            .map_err(err)?;
        let fresh = r
            .execution
            .store
            .begin_operation(
                deadline(),
                key.clone(),
                hash.clone(),
                "safety_cancel".into(),
            )
            .await
            .map_err(err)?;
        if !fresh {
            return Err("SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
        }
        let response = r
            .execution
            .trade
            .cancel_order_after_admission(&request, &timing, &rate)
            .await
            .map_err(|_| "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT")?;
        if !response.top_level_success() || response.data.len() != 1 || !response.data[0].accepted()
        {
            return Err("SAFETY_CANCEL_NOT_CONFIRMED_NO_RESUBMIT".into());
        }
        let read = r
            .execution
            .trade
            .order_by_client_id(&i.instrument_id, &i.client_order_id)
            .await
            .map_err(err)?;
        let filled = verify(i, &read)?;
        if !matches!(read.state.as_str(), "filled" | "canceled" | "mmp_canceled") {
            return Err("SAFETY_CANCEL_READBACK_PENDING_NO_RESUBMIT".into());
        }
        r.execution
            .store
            .operation_receipt(
                deadline(),
                key,
                hash,
                "safety_cancel".into(),
                "TERMINAL_VERIFIED".into(),
            )
            .await
            .map_err(err)?;
        drop(permit);
        Ok((read, filled))
    }

    /// Protect an already opened exact SQL intent independently of the full
    /// financial capture. For a pending entry, cancel its own venue order once
    /// (durable operation claim). For a filled/terminal entry, skip cancel.
    /// In both cases, any reduce uses the SINGLE existing public Close owner,
    /// with source-backed SQL lot quantity and signed venue position. Failure
    /// of those source/identity checks is an explicit bounded blocker.
    async fn emergency_protection_before_finance(
        &self,
        r: &Arc<AccountResources>,
        i: &StoredIntent,
        signed_position: Decimal,
    ) -> Result<SourceBoundCloseReadback, String> {
        let current = r
            .execution
            .trade
            .order_by_client_id(&i.instrument_id, &i.client_order_id)
            .await
            .map_err(err)?;
        let mut venue_filled = verified_order_readback(i, &current)?;
        let mut canceled = false;
        if !matches!(
            current.state.as_str(),
            "filled" | "canceled" | "mmp_canceled"
        ) {
            if !matches!(current.state.as_str(), "live" | "partially_filled") {
                return Err("SAFETY_CANCEL_ORDER_STATE_UNVERIFIED".into());
            }
            let (_, filled) = self
                .cancel_unprotected_entry_once(r, i, verified_order_readback)
                .await?;
            venue_filled = filled;
            canceled = true;
        } else {
            Self::confirm_safety_cancel_terminal(r, i).await?;
        }
        // Signed fill evidence was committed to SQL by the one financial
        // owner. A venue fill or net-mode position by itself is NOT an
        // attributed quantity and must not authorize a reduce.
        let instrument = i.instrument_id.clone();
        let intent_id = i.intent_id.clone();
        let owned_lots = r
            .execution
            .store
            .active_lots(deadline(), instrument)
            .await
            .map_err(err)?
            .into_iter()
            .filter(|lot| lot.intent_id.as_deref() == Some(&intent_id))
            .map(|lot| (lot.side, lot.remaining_qty))
            .collect::<Vec<_>>();
        let owned = verified_emergency_owned_exposure(
            i,
            venue_filled,
            signed_position,
            owned_lots
                .iter()
                .map(|(side, quantity)| (side.as_str(), *quantity)),
        )?;
        let key = format!("safety_close_{}", i.client_order_id);
        let outcome = Box::pin(self.close(r, &key, &i.intent_id, 2000, None, None)).await?;
        Ok(SourceBoundCloseReadback {
            kind: "source_bound_close",
            intent_id: i.intent_id.clone(),
            signed_position: exact(signed_position),
            sql_owned_quantity: exact(owned),
            cancel_verified: canceled,
            outcome,
        })
    }
}

#[cfg(test)]
mod wire_tests {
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
            unresolved_terminal_or_compensation(
                &IntentState::Filled,
                &verified,
                Some(&compensation),
            ),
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
}
