//! Final venue submission: verify sources, consume the original claim once,
//! and record the bound outcome before independent reconciliation.
use super::{
    AccountResources, Arc, CentralGovernanceSnapshot, Instant, IntentPlan, IntentState,
    OrderConstraints, PositionSide, RiskResult, StoredIntent, TradeOutcome, TradeService,
    admission_source::{PostHeldSelected, verify_post_held_selected},
    deadline, err, exact,
    execute::completed_bound_exchange_rejection,
    now, uncertain,
};
use okx_api::{
    ApiOrderSide, ApiOrderType, ApiPositionSide, ApiTradeMode, ApiTriggerPriceType,
    AttachedAlgoOrderRequest, PlaceOrderRequest,
};

/// Evidence captured on the current authorization attempt. Cash uses the
/// actual re-observation submitted to SQL, never the older planning snapshot.
pub(super) enum SendSources<'a> {
    Contract {
        plan: &'a IntentPlan,
        selected: Option<&'a PostHeldSelected>,
    },
    Cash {
        generation: u64,
        sources: &'a okx_trade_execution::CashSpotPlanSources,
    },
}

struct OutcomeOwner<'a> {
    owner: &'a okx_trade_execution::account_worker::UnifiedFinanceHandle,
    account: String,
}
impl OutcomeOwner<'_> {
    async fn record(&self, outcome: okx_trade_execution::IntentOutcome) -> Result<(), String> {
        self.owner
            .record_intent_outcome(self.account.clone(), outcome)
            .await
            .map_err(err)
    }
}
/// The caller still owns the non-cloneable capability and has performed
/// only observations/validation. Consuming it here makes a later POST
/// impossible. The original owner resolves the reservation atomically.
pub(super) async fn reject_preflight<P>(
    owner: &okx_trade_execution::account_worker::UnifiedFinanceHandle,
    installation: &str,
    account: &str,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
) -> Result<(), String> {
    if owner.installation_id() != installation
        || !claim.matches(installation, account, &intent.intent_id, &intent.plan_hash)
    {
        return Err("POST_CLAIM_IDENTITY_MISMATCH".into());
    }
    owner
        .abandon_preflight(
            Instant::now() + std::time::Duration::from_secs(10),
            account.to_owned(),
            intent.intent_id.clone(),
            intent.plan_hash.clone(),
            claim,
        )
        .await
        .map_err(err)
}

/// Only for cancellable observations before the one-shot capability moves
/// into transport. The caller still owns the claim and must resolve refusal.
pub(super) async fn preflight_until<T>(
    until: Instant,
    read: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    if Instant::now() >= until {
        return Err("COMMAND_EXPIRED_BEFORE_SEND".into());
    }
    let value = tokio::time::timeout_at(until.into(), read)
        .await
        .map_err(|_| "COMMAND_EXPIRED_BEFORE_SEND")??;
    if Instant::now() >= until {
        return Err("COMMAND_EXPIRED_BEFORE_SEND".into());
    }
    Ok(value)
}

/// Native already owns the durable account claim. Consuming that first-COMMIT
/// value avoids a second begin_post CAS; a read-only POSTING cannot call this.
#[allow(clippy::too_many_arguments)] // Immutable identity, claim and two distinct phases.
pub(crate) async fn post_committed_native<P, T, G, Guard, F, Fut>(
    owner: &okx_trade_execution::account_worker::UnifiedFinanceHandle,
    installation: &str,
    account: &str,
    intent: &StoredIntent<P>,
    claim: okx_trade_execution::CommittedVenueSend,
    until: Instant,
    guard: G,
    send: F,
) -> Result<Option<T>, String>
where
    G: FnOnce() -> Guard,
    Guard: std::future::Future<Output = Result<(), String>>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    if owner.installation_id() != installation
        || !claim.matches(installation, account, &intent.intent_id, &intent.plan_hash)
    {
        return Err("POST_CLAIM_IDENTITY_MISMATCH".into());
    }
    // Only the pre-transport phase may establish definite no-send.
    // The guard is evaluated while the exclusive capability still exists.
    let refusal = if Instant::now() >= until {
        Some("COMMAND_EXPIRED".into())
    } else {
        preflight_until(until, guard()).await.err()
    };
    if let Some(reason) = refusal {
        reject_preflight(owner, installation, account, intent, claim).await?;
        return Err(reason);
    }
    match claim.send(send).await {
        Ok(v) => Ok(Some(v)),
        // No transport error string proves that a request was not sent.
        Err(_) => {
            OutcomeOwner {
                owner,
                account: account.into(),
            }
            .record(okx_trade_execution::IntentOutcome {
                intent_id: intent.intent_id.clone(),
                state: IntentState::Unknown,
                exchange_order_id: None,
                evidence: "exchange-post-outcome-unknown".into(),
                observed_at: now(),
            })
            .await
            .map_err(err)?;
            Ok(None)
        }
    }
}

// A venue reply after POST is authoritative only for the exact submitted
// client order. Malformed, empty or differently addressed replies remain
// UNKNOWN until independent venue readback; none is a proved rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaceAckVerdict {
    Accepted,
    ExplicitRejected,
    Unknown,
}

pub(super) fn place_ack_verdict(
    reply: &okx_api::TradeResponse<okx_api::OrderOperationAck>,
    client_order_id: &str,
) -> PlaceAckVerdict {
    // A single-order failure can use the all-failed envelope (code=1).
    // It is never acceptance, but an exact bound nonzero sCode can still
    // prove rejection. Arbitrary envelope errors remain unknown.
    if !matches!(reply.code.as_str(), "0" | "1") || reply.data.len() != 1 {
        return PlaceAckVerdict::Unknown;
    }
    let ack = &reply.data[0];
    if ack.client_order_id != client_order_id {
        return PlaceAckVerdict::Unknown;
    }
    if ack.accepted() {
        if !reply.top_level_success() || ack.order_id.is_empty() {
            PlaceAckVerdict::Unknown
        } else {
            PlaceAckVerdict::Accepted
        }
    } else if ack.status_code.is_empty() {
        PlaceAckVerdict::Unknown
    } else {
        PlaceAckVerdict::ExplicitRejected
    }
}

pub(super) fn completion_ack_verdict(
    reply: &okx_api::TradeResponse<okx_api::OrderOperationAck>,
    client_order_id: &str,
    cash_sale: bool,
) -> PlaceAckVerdict {
    let verdict = place_ack_verdict(reply, client_order_id);
    if cash_sale && verdict == PlaceAckVerdict::ExplicitRejected {
        let ack = &reply.data[0];
        if !ack.order_id.is_empty()
            || !okx_trade_execution::finance::cash_sale_definitive_rejection(&ack.status_code)
        {
            return PlaceAckVerdict::Unknown;
        }
    }
    verdict
}

pub(super) fn validate_generation(expected: i64, observed: i64) -> Result<(), String> {
    if expected <= 0 || expected != observed {
        Err("SOURCE_GENERATION_CHANGED".into())
    } else {
        Ok(())
    }
}
impl TradeService {
    // Final native source and governance fence before the one and only venue
    // POST. The one-shot CommittedVenueSend is moved into the existing native
    // finance owner, never copied or manufactured by this phase. The Real
    // selected-account snapshot comes from strictly after HELD; reductions
    // instead re-read their own authenticated account witness.
    #[allow(clippy::too_many_arguments)] // Source identity and claim belong to one immutable SQL intent.
    pub(super) async fn send_committed_venue_order(
        &self,
        r: &AccountResources,
        state: &CentralGovernanceSnapshot,
        plan: &IntentPlan,
        prepared: &StoredIntent,
        instrument: &str,
        order: &OrderConstraints,
        side: PositionSide,
        increase: bool,
        until: Instant,
        client_id: &str,
        post_held_selected: Option<&PostHeldSelected>,
        native_send_claim: Option<okx_trade_execution::CommittedVenueSend>,
    ) -> Result<Option<okx_api::TradeResponse<okx_api::OrderOperationAck>>, String> {
        let claim = native_send_claim.ok_or("NATIVE_SEND_CLAIM_MISSING_NO_POST")?;
        // Everything inside this block is observation, validation or local
        // admission. No function here can submit a venue mutation.
        let preparation = preflight_until(until, async {
            let revision = self
                .governance
                .read()
                .await
                .snapshot()
                .ok_or("AUTHORITY_UNAVAILABLE")?
                .state
                .revision;
            if revision != state.state.revision {
                return Err("POLICY_CHANGED".into());
            }
            let market = self
                .market_at_execution_boundary(instrument, "before_venue_send", until)
                .await?;
            validate_generation(plan.source_generation, market.generation as i64)?;
            if increase
                && (!r.source_identity_ready().await
                    || r.private_ws.status().await.connection_generation as i64
                        != plan.private_source_generation)
            {
                return Err("ACCOUNT_SOURCE_GENERATION_UNVERIFIED".into());
            }
            if Instant::now() >= until {
                return Err("COMMAND_EXPIRED".into());
            }
            let clock = r.execution.clock.clock_evidence().await.map_err(err)?;
            let timing = clock
                .mutation_timing(
                    until
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(crate::config::ACCOUNT_MAX_AGE_MS as u128) as u64,
                )
                .map_err(err)?;
            let attached = plan
                .stop_price
                .map(|stop| AttachedAlgoOrderRequest {
                    client_order_id: format!("s{}", &client_id[..31]),
                    take_profit_trigger_price: String::new(),
                    take_profit_trigger_price_type: ApiTriggerPriceType::Mark,
                    take_profit_order_price: String::new(),
                    stop_loss_trigger_price: exact(stop),
                    stop_loss_trigger_price_type: ApiTriggerPriceType::Mark,
                    stop_loss_order_price: "-1".into(),
                })
                .into_iter()
                .collect();
            // Real risk increases already obtained fresh Executor config and
            // observer snapshot after HELD. Reusing exactly the selected witness
            // removes two redundant private GET sequences; no pre-HELD snapshot
            // or cache may cross the distributed reservation boundary.
            let (post_account, post_snapshot) = if increase
                && r.configuration.account_key.environment
                    == okx_ipc_contracts::accounts::Environment::Real
            {
                let witness = post_held_selected.ok_or("POST_HELD_SELECTED_WITNESS_MISSING")?;
                verify_post_held_selected(
                    witness,
                    &r.configuration.account_key.wire(),
                    &r.configuration.account_key.verified_uid,
                    r.private_ws.status().await.connection_generation,
                    now(),
                )?;
                if Instant::now() >= until {
                    return Err("COMMAND_EXPIRED_BEFORE_SEND".into());
                }
                (witness.executor_config.clone(), witness.snapshot.clone())
            } else {
                // Reduction has no central HELD and remains independently
                // fail-closed on fresh Executor and Observer signed responses.
                let config = r
                    .execution
                    .account
                    .config_wait(until.saturating_duration_since(Instant::now()))
                    .await
                    .map_err(err)?;
                let snapshot = r.observer.snapshot_until(until).await.map_err(err)?;
                (config, snapshot)
            };
            if post_account.position_mode != post_snapshot.position_mode
                || post_snapshot.account_uid_fingerprint != r.configuration.account_key.verified_uid
                || !matches!(
                    post_snapshot.position_mode.as_str(),
                    "net_mode" | "long_short_mode"
                )
            {
                return Err("POST_ACCOUNT_POSITION_MODE_UNVERIFIED".into());
            }
            let net_mode = post_snapshot.position_mode == "net_mode";
            let venue = PlaceOrderRequest {
                instrument_id: instrument.to_owned(),
                trade_mode: ApiTradeMode::Cross,
                client_order_id: client_id.to_owned(),
                side: if plan.side == "buy" {
                    ApiOrderSide::Buy
                } else {
                    ApiOrderSide::Sell
                },
                position_side: if net_mode {
                    ApiPositionSide::Net
                } else if side == PositionSide::Long {
                    ApiPositionSide::Long
                } else {
                    ApiPositionSide::Short
                },
                reduce_only: if net_mode && !increase {
                    Some(true)
                } else {
                    None
                },
                order_type: match order.order_type.as_str() {
                    "limit" => ApiOrderType::Limit,
                    "post_only" => ApiOrderType::PostOnly,
                    "ioc" | "market" => ApiOrderType::Ioc,
                    _ => ApiOrderType::Fok,
                },
                size: exact(plan.quantity),
                price: exact(plan.limit_price),
                attached_algo_orders: if increase { attached } else { Vec::new() },
            };
            Ok((venue, timing))
        })
        .await;
        let (venue, timing) = match preparation {
            Ok(ready) => ready,
            Err(reason) => {
                let owner = self.risk.finance_owner();
                reject_preflight(
                    &owner,
                    self.accounts.installation_id(),
                    &r.configuration.account_key.wire(),
                    prepared,
                    claim,
                )
                .await?;
                return Err(reason);
            }
        };
        self.send_claimed_order(
            r,
            prepared,
            (&venue).into(),
            &timing,
            until,
            claim,
            SendSources::Contract {
                plan,
                selected: post_held_selected,
            },
        )
        .await
    }

    // One typed venue transport and durable send/outcome path for every product.
    #[allow(clippy::too_many_arguments)] // Typed order, evidence and its exclusive claim.
    pub(super) async fn send_claimed_order<P>(
        &self,
        r: &AccountResources,
        prepared: &StoredIntent<P>,
        venue: okx_api::trade::VenuePlaceOrder<'_>,
        timing: &okx_api::MutationTiming,
        until: Instant,
        claim: okx_trade_execution::CommittedVenueSend,
        evidence: SendSources<'_>,
    ) -> Result<Option<okx_api::TradeResponse<okx_api::OrderOperationAck>>, String> {
        let rate = match r.execution.trade.admit_place_order(venue) {
            Ok(rate) => rate,
            Err(error) => {
                let owner = self.risk.finance_owner();
                reject_preflight(
                    &owner,
                    self.accounts.installation_id(),
                    &r.configuration.account_key.wire(),
                    prepared,
                    claim,
                )
                .await?;
                return Err(err(error));
            }
        };
        let guard = || async {
            // The clock GET, account reads and SQL work can outlive
            // the quote checked at the start of preparation. Sample live
            // sources again while a refusal is still provably unsent.
            match evidence {
                SendSources::Cash {
                    generation,
                    sources,
                } => {
                    if r.try_verified_generation() != Some(generation) {
                        return Err("SPOT_POST_SOURCE_CHANGED_NO_RESUBMIT".into());
                    }
                    super::cash_spot::SourceAges::check(sources, now())?;
                }
                SendSources::Contract { plan, selected } => {
                    let market = self
                        .market_at_execution_boundary(
                            &prepared.instrument_id,
                            "final_venue_guard",
                            until,
                        )
                        .await?;
                    validate_generation(plan.source_generation, market.generation as i64)?;
                    if let Some(witness) = selected {
                        verify_post_held_selected(
                            witness,
                            &r.configuration.account_key.wire(),
                            &r.configuration.account_key.verified_uid,
                            r.try_verified_generation()
                                .ok_or("ACCOUNT_SOURCE_GENERATION_UNVERIFIED")?,
                            now(),
                        )?;
                    }
                }
            }
            // No waiting between the last fresh evidence and the policy fence.
            if self
                .governance
                .try_read()
                .map_err(|_| "AUTHORITY_UNAVAILABLE")?
                .snapshot()
                .is_none_or(|v| v.state.revision != prepared.policy_revision as u64)
            {
                return Err("POLICY_CHANGED_BEFORE_SEND".into());
            }
            Ok(())
        };
        let send = || async {
            r.execution
                .trade
                .place_order_after_admission(venue, timing, &rate)
                .await
                .map_err(err)
        };
        let owner = self.risk.finance_owner();
        post_committed_native(
            &owner,
            self.accounts.installation_id(),
            &r.configuration.account_key.wire(),
            prepared,
            claim,
            until,
            guard,
            send,
        )
        .await
    }

    // POST acknowledgment is not a retry grant. Persist the exact bound
    // outcome first; only an independently verified acceptance can advance
    // through Status. In particular a missing/mismatched ack remains UNKNOWN.
    pub(super) async fn finish_execute_outcome(
        &self,
        r: &Arc<AccountResources>,
        id: &str,
        client_order_id: &str,
        result: Option<okx_api::TradeResponse<okx_api::OrderOperationAck>>,
        central: Option<RiskResult>,
        cash_sale: bool,
    ) -> Result<TradeOutcome, String> {
        match result {
            Some(response) => match completion_ack_verdict(&response, client_order_id, cash_sale) {
                PlaceAckVerdict::Accepted => {
                    let order_id = response.data[0].order_id.clone();
                    self.record_execute_outcome(
                        r,
                        okx_trade_execution::IntentOutcome {
                            intent_id: id.to_owned(),
                            state: IntentState::Acknowledged,
                            exchange_order_id: Some(order_id),
                            evidence: "exchange-ack".into(),
                            observed_at: now(),
                        },
                    )
                    .await?;
                    self.status_intent(r, id, None).await
                }
                PlaceAckVerdict::ExplicitRejected => {
                    self.record_execute_outcome(
                        r,
                        okx_trade_execution::IntentOutcome {
                            intent_id: id.to_owned(),
                            state: IntentState::Rejected,
                            exchange_order_id: None,
                            evidence: if cash_sale {
                                format!(
                                    "exchange-explicit-rejection:{}",
                                    response.data[0].status_code
                                )
                            } else {
                                "exchange-explicit-rejection".into()
                            },
                            observed_at: now(),
                        },
                    )
                    .await?;
                    // code=0 describes the envelope, not this rejected
                    // order. Preserve its exact bound sCode for callers.
                    completed_bound_exchange_rejection(
                        id,
                        &response.data[0].status_code,
                        central.as_ref(),
                    )
                }
                PlaceAckVerdict::Unknown => {
                    self.record_execute_outcome(
                        r,
                        okx_trade_execution::IntentOutcome {
                            intent_id: id.to_owned(),
                            state: IntentState::Unknown,
                            exchange_order_id: None,
                            evidence: "exchange-ack-unverified".into(),
                            observed_at: now(),
                        },
                    )
                    .await?;
                    Ok(uncertain(id, "EXCHANGE_ACK_UNVERIFIED_NO_REPOST"))
                }
            },
            None => Ok(uncertain(id, "EXCHANGE_POST_OUTCOME_UNKNOWN")),
        }
    }

    async fn record_execute_outcome(
        &self,
        resource: &AccountResources,
        outcome: okx_trade_execution::IntentOutcome,
    ) -> Result<(), String> {
        // The required route check already binds account and RiskBook owner
        // to the same installation, without a second optional owner probe.
        self.verify_runtime_finance_route(resource)?;
        resource
            .execution
            .store
            .record_intent_outcome(deadline(), outcome)
            .await
            .map_err(err)
    }
}

#[cfg(test)]
#[path = "submission_native_contract_tests.rs"]
mod native_contract_tests;
