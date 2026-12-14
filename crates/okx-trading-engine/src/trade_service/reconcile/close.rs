//! Close only the verified remaining lots belonging to the original intent.
use super::*;

impl TradeService {
    async fn close_cash_spot(
        &self,
        r: &Arc<AccountResources>,
        key: &str,
        body_hash: String,
        original: &StoredIntent<okx_trade_execution::CashSpotIntentPlan>,
        expires: u64,
        governance: Option<&CentralGovernanceSnapshot>,
    ) -> Result<TradeOutcome, String> {
        use super::super::cash_spot::cash_sale_venue_terms;
        use okx_trade_execution::{CashSpotSaleIntentPlan, finance::cash_spot_sell_quantity};
        self.verify_runtime_finance_route(r)?;
        if r.configuration.account_key.environment != okx_ipc_contracts::accounts::Environment::Real
        {
            return Err("SPOT_MANUAL_REAL_CLOSE_REQUIRED".into());
        }
        let until = Instant::now() + Duration::from_millis(expires);
        let capacity = r
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        let (state, _) = self.authority(r, governance, until).await?;
        // The owner retains this explicit Close even before a sale can be
        // prepared. Status cannot rearm during the same command's handoff.
        let (owner, account) = r.execution.store.scope();
        let expires_at = owner
            .bind_cash_close_request(
                until,
                account.to_owned(),
                original.intent_id.clone(),
                digest(&key)?,
                body_hash.clone(),
                now() + until.saturating_duration_since(Instant::now()).as_millis() as i64,
            )
            .await
            .map_err(err)?;
        let remaining =
            u64::try_from(expires_at.saturating_sub(now())).map_err(|_| "COMMAND_EXPIRED")?;
        if remaining == 0 {
            return Err("COMMAND_EXPIRED".into());
        }
        let until = until.min(Instant::now() + Duration::from_millis(remaining));
        if self.clear_cash_stop_for_close(r, original, until).await? {
            drop(capacity);
            return self.status_intent(r, &original.intent_id, None).await;
        }
        let generation = r.private_ws.status().await.connection_generation;
        let (input, sources, limit_price, tick_size) = self
            .observe_cash_sale(r, original, Decimal::ZERO, until)
            .await?;
        let client_id = body_hash[..32].to_owned();
        let id = format!("intent_{client_id}");
        let plan = CashSpotSaleIntentPlan {
            original_intent_id: original.intent_id.clone(),
            original_plan_hash: original.plan_hash.clone(),
            order_type: okx_trade_execution::risk::CashSpotOrderType::Ioc,
            limit_price,
            tick_size,
            quote: cash_spot_sell_quantity(&input).map_err(err)?,
            input,
            strategy_definition_version: original.plan.strategy_definition_version.clone(),
            strategy_parameters_digest: original.plan.strategy_parameters_digest.clone(),
            sources,
        };
        let mut intent = NewIntent {
            intent_id: id.clone(),
            idempotency_key: key.to_owned(),
            request_hash: body_hash.clone(),
            client_order_id: client_id.clone(),
            deadline: expires_at
                .min(now() + until.saturating_duration_since(Instant::now()).as_millis() as i64),
            plan_hash: String::new(),
            policy_revision: state.state.revision as i64,
            risk_increase: false,
            instrument_id: original.instrument_id.clone(),
            plan,
        };
        intent.plan_hash = intent
            .cash_sale_plan_hash(owner.installation_id(), account)
            .map_err(err)?;
        let decision = Decision {
            decision_id: format!("decision_{client_id}"),
            instance_id: None,
            decision_at: now(),
            input_digest: digest(&(body_hash, &intent.plan))?,
            policy_revision: intent.policy_revision,
            code_version: crate::accounts::build_release().into(),
        };
        let prepared = owner
            .prepare_cash_spot_sale_admission(until, account.to_owned(), decision, intent)
            .await
            .map_err(err)?;
        if prepared.state != IntentState::Prepared {
            drop(capacity);
            return self.status_intent(r, &prepared.intent_id, None).await;
        }
        let id = prepared.intent_id.clone();
        let venue = cash_sale_venue_terms(&prepared.instrument_id, &prepared.plan)?
            .with_client_order_id(&prepared.client_order_id)
            .map_err(err)?;
        let requested = prepared.plan.input.requested_base_debit;
        let mut held_confirmed = false;
        let authorization = async {
            let (current, sources, _, tick) = self
                .observe_cash_sale(r, original, requested, until)
                .await?;
            if tick != prepared.plan.tick_size
                || r.private_ws.status().await.connection_generation != generation
            {
                return Err("SPOT_SALE_SOURCE_CHANGED".into());
            }
            owner
                .reserve_cash_spot_sale(until, account.to_owned(), id.clone(), current, sources)
                .await
                .map_err(err)?;
            held_confirmed = true;
            let (current, sources, limit, tick) = self
                .observe_cash_sale(r, original, requested, until)
                .await?;
            if tick != prepared.plan.tick_size
                || limit > prepared.plan.limit_price
                || r.private_ws.status().await.connection_generation != generation
            {
                return Err("SPOT_SALE_SOURCE_CHANGED".into());
            }
            let clock = super::super::submission::preflight_until(until, async {
                r.execution.clock.clock_evidence().await.map_err(err)
            })
            .await?;
            let timing = clock
                .mutation_timing(
                    until
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(crate::config::ACCOUNT_MAX_AGE_MS as u128) as u64,
                )
                .map_err(err)?;
            let claim = owner
                .claim_cash_spot_sale_send(
                    until,
                    account.to_owned(),
                    id.clone(),
                    prepared.plan_hash.clone(),
                    prepared.policy_revision,
                    current,
                    sources.clone(),
                )
                .await
                .map_err(err)?
                .ok_or("SPOT_SALE_CLAIM_UNPROVEN")?;
            Ok::<_, String>((claim, timing, sources))
        }
        .await;
        let (claim, timing, sources) = match authorization {
            Ok(authorized) => authorized,
            Err(reason) => {
                // A proven HELD reservation is rejected and released by the
                // original owner in one transaction. If BEGIN_POST committed
                // but its reply was lost, that transaction refuses the
                // rejection; Status must reconcile the possible send.
                let rejected = if held_confirmed {
                    owner
                        .reject_and_release_unsent(
                            deadline(),
                            account.to_owned(),
                            id.clone(),
                            prepared.plan_hash.clone(),
                            reason,
                        )
                        .await
                        .map_err(err)
                } else {
                    r.execution
                        .store
                        .reject_unsent(deadline(), id.clone(), reason)
                        .await
                        .map(|_| ())
                        .map_err(err)
                };
                if let Err(failure) = rejected {
                    tracing::warn!(
                        owner = "trade.spot.close",
                        reason_code = %crate::diagnostics::safe_code(
                            &failure,
                            "SPOT_SALE_UNSENT_RECONCILIATION_PENDING"
                        ),
                    );
                }
                drop(capacity);
                return self.status_intent(r, &id, None).await;
            }
        };
        // After the claim only its consuming preflight or transport owner
        // may classify no-send. Never run the pre-claim rejection again.
        let result = if r.private_ws.status().await.connection_generation != generation
            || !r.source_identity_ready().await
        {
            super::super::submission::reject_preflight(
                owner,
                owner.installation_id(),
                account,
                &prepared,
                claim,
            )
            .await
            .and(Err("SPOT_SALE_POST_SOURCE_CHANGED".into()))
        } else {
            self.send_claimed_order(
                r,
                &prepared,
                (&venue).into(),
                &timing,
                until,
                claim,
                super::super::submission::SendSources::Cash {
                    generation,
                    sources: &sources,
                },
            )
            .await
        };
        match result {
            Ok(response) => {
                drop(capacity);
                self.finish_execute_outcome(r, &id, &prepared.client_order_id, response, None, true)
                    .await
            }
            Err(reason) => {
                tracing::warn!(
                    owner = "trade.spot.close",
                    reason_code = %crate::diagnostics::safe_code(
                        &reason,
                        "SPOT_SALE_POST_RECONCILIATION_PENDING"
                    ),
                );
                drop(capacity);
                self.status_intent(r, &id, None).await
            }
        }
    }

    pub(in crate::trade_service) async fn close(
        &self,
        r: &Arc<AccountResources>,
        key: &str,
        reference: &str,
        expires: u64,
        governance: Option<&CentralGovernanceSnapshot>,
        activation: Option<(
            okx_trade_execution::account_worker::StrategyCloseOrigin,
            okx_ipc_contracts::trading::StrategyExecutionPolicy,
        )>,
    ) -> Result<TradeOutcome, String> {
        if activation
            .as_ref()
            .is_some_and(|(_, policy)| !policy.valid() || expires != policy.expires_in_ms)
        {
            return Err("STRATEGY_EXECUTION_POLICY_INVALID".into());
        }
        let public = TradeRequest::Close {
            idempotency_key: key.into(),
            reference: reference.into(),
            expires_in_ms: expires,
        };
        let bound_hash = digest(&(r.configuration.account_key.wire(), &public))?;
        let k = key.to_owned();
        if let Some(prior) = r
            .execution
            .store
            .lookup_product_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::IdempotencyKey(k),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
        {
            let (intent_id, request_hash) = match prior {
                okx_trade_execution::TradeIntentReadback::Contract(intent) => {
                    (intent.intent_id, intent.request_hash)
                }
                okx_trade_execution::TradeIntentReadback::CashSpot(intent) => {
                    (intent.intent_id, intent.request_hash)
                }
                okx_trade_execution::TradeIntentReadback::CashSpotSale(intent) => {
                    (intent.intent_id, intent.request_hash)
                }
            };
            if request_hash != bound_hash {
                return Err("IDEMPOTENCY_CONFLICT".into());
            }
            return self
                .replay_bound_intent(r, &intent_id, r.mutation_capacity.try_acquire().ok())
                .await;
        }
        let original = r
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
        let original = match original {
            okx_trade_execution::TradeIntentReadback::Contract(intent) => *intent,
            okx_trade_execution::TradeIntentReadback::CashSpotSale(_) => {
                return Err("SPOT_CLOSE_ORIGINAL_BUY_REQUIRED".into());
            }
            okx_trade_execution::TradeIntentReadback::CashSpot(intent) => {
                if activation.is_some() {
                    return Err("SPOT_MANUAL_CLOSE_REQUIRED".into());
                }
                if !matches!(intent.state, IntentState::Filled | IntentState::Cancelled) {
                    return Err("SPOT_CLOSE_ENTRY_NOT_TERMINAL".into());
                }
                if !self.cash_submission_accepted() {
                    return Err("SPOT_CLOSE_EXECUTION_NOT_IMPLEMENTED".into());
                }
                return self
                    .close_cash_spot(r, key, bound_hash, &intent, expires, governance)
                    .await;
            }
        };
        if activation.as_ref().is_some_and(|(origin, _)| {
            origin.claim.instance_id != original.plan.strategy_instance
                || origin.original_intent_id != original.intent_id
        }) {
            return Err("STRATEGY_OWNER_MISMATCH".into());
        }
        let instrument = original.instrument_id.clone();
        let lots = r
            .execution
            .store
            .active_lots(deadline(), instrument)
            .await
            .map_err(err)?;
        let mine = lots
            .iter()
            .filter(|l| l.intent_id.as_deref() == Some(&original.intent_id))
            .collect::<Vec<_>>();
        let (side, quantity) = verified_close_lot_exposure(
            mine.iter()
                .map(|lot| (lot.side.as_str(), lot.remaining_qty)),
        )?;
        let command = TradeRequest::Execute {
            idempotency_key: key.into(),
            operation: TradeOperation::Close,
            strategy_instance: original.plan.strategy_instance,
            instrument: original.instrument_id,
            side,
            sizing: Sizing::Contracts {
                contracts: exact(quantity),
            },
            order: OrderConstraints {
                order_type: activation
                    .as_ref()
                    .map_or("ioc", |(_, policy)| policy.exit_order_type())
                    .into(),
                limit_price: None,
                reference: None,
                max_entry_usd: None,
                max_slippage_bps: activation
                    .as_ref()
                    .map_or(10, |(_, policy)| policy.exit_slippage_bps),
            },
            protection: None,
            expires_in_ms: expires,
        };
        let strategy =
            activation.map(
                |(origin, _)| crate::trade_service::execute::StrategyDispatch {
                    revision: origin.claim.activation_revision,
                    definition_version: origin.claim.expected_version.clone(),
                    opening_claim: None,
                    close_origin: Some(origin),
                },
            );
        self.execute_inner(r, &command, governance, Some(bound_hash), strategy, None)
            .await
    }

    /// Protect an already opened exact SQL intent independently of the full
    /// financial capture. For a pending entry, cancel its own venue order once
    /// (durable operation claim). For a filled/terminal entry, skip cancel.
    /// In both cases, any reduce uses the SINGLE existing public Close owner,
    /// with source-backed SQL lot quantity and signed venue position. Failure
    /// of those source/identity checks is an explicit bounded blocker.
    pub(super) async fn emergency_protection_before_finance(
        &self,
        r: &Arc<AccountResources>,
        i: &StoredIntent,
        signed_position: Decimal,
    ) -> Result<status::SourceBoundCloseReadback, String> {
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
        Ok(status::SourceBoundCloseReadback {
            kind: "source_bound_close",
            intent_id: i.intent_id.clone(),
            signed_position: exact(signed_position),
            sql_owned_quantity: exact(owned),
            cancel_verified: canceled,
            outcome,
        })
    }
}
