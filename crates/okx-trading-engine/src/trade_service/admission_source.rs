//! Original source-bound entry admission before RESERVE and BEGIN_POST.
use super::*;
pub(crate) struct ProducedReserve {
    command: RiskCommand,
    incarnation: String,
    native_loss_usd: okx_trade_execution::risk::UsdLoss,
}
pub(crate) struct ProducedPost {
    command: RiskCommand,
    strategy_finance: Option<okx_trade_execution::FinancialAdmissionRequest>,
}
impl ProducedReserve {
    pub(super) fn from_production(
        command: RiskCommand,
        incarnation: String,
        planned_loss_usd: Decimal,
    ) -> Result<Self, String> {
        if !command.valid() || !matches!(command.action, RiskCommandAction::Reserve { .. }) {
            return Err("NATIVE_RESERVE_PRODUCER_INVALID".into());
        }
        let RiskCommandAction::Reserve {
            requested_loss_usdt,
            usd_conversion,
            ..
        } = &command.action
        else {
            return Err("NATIVE_RESERVE_PRODUCER_INVALID".into());
        };
        // The legacy transport envelope has a nine-place USD limit. Native
        // admission carries the exact product separately; SQL independently
        // rederives it from the immutable plan before reserving any money.
        let native_loss = okx_trade_execution::risk::native_reserved_loss(
            planned_loss_usd,
            dec(&usd_conversion.usd_per_usdt)?,
        )
        .map_err(err)?;
        if dec(&native_loss.usdt.checked_canonical().map_err(err)?)? != dec(requested_loss_usdt)? {
            return Err("NATIVE_RESERVE_PRODUCER_LOSS_MISMATCH".into());
        }
        Ok(Self {
            command,
            incarnation,
            native_loss_usd: native_loss.usd,
        })
    }
    pub(crate) fn into_parts(self) -> (RiskCommand, String, okx_trade_execution::risk::UsdLoss) {
        (self.command, self.incarnation, self.native_loss_usd)
    }
}
impl ProducedPost {
    pub(super) fn from_production(
        command: RiskCommand,
        strategy_finance: Option<okx_trade_execution::FinancialAdmissionRequest>,
    ) -> Result<Self, String> {
        if !command.valid() || !matches!(command.action, RiskCommandAction::BeginPost { .. }) {
            return Err("NATIVE_POST_PRODUCER_INVALID".into());
        }
        Ok(Self {
            command,
            strategy_finance,
        })
    }
    pub(crate) fn into_parts(
        self,
    ) -> (
        RiskCommand,
        Option<okx_trade_execution::FinancialAdmissionRequest>,
    ) {
        (self.command, self.strategy_finance)
    }
}

// A syntactically valid Worker response does not by itself grant authority
// for this intent. Bind the actual receipt to this reservation and policy.
pub(super) fn risk_receipt_bound(
    receipt: &RiskResult,
    status: RiskDecisionStatus,
    reservation_key: &str,
    policy_revision: u64,
) -> bool {
    receipt.valid()
        && receipt.status == status
        && receipt.reservation_key.as_deref() == Some(reservation_key)
        && receipt.policy_revision == Some(policy_revision)
        && receipt
            .risk_book_sequence
            .is_some_and(|sequence| sequence > 0)
}

pub(super) fn post_receipt_bound(
    receipt: &RiskResult,
    reservation_key: &str,
    policy_revision: u64,
    expected_sequence: u64,
) -> bool {
    risk_receipt_bound(
        receipt,
        RiskDecisionStatus::PostAuthorized,
        reservation_key,
        policy_revision,
    ) && receipt
        .risk_book_sequence
        .is_some_and(|sequence| sequence > expected_sequence)
}

pub(super) struct PostFxFence<'a> {
    pub(super) owner: &'a AccountResources,
    pub(super) conversion: &'a UsdConversion,
    pub(super) order_type: &'a str,
}

/// One selected-account production source assessment, captured strictly after
/// the central HELD receipt. The same authenticated bytes serve the immutable
/// entry/margin assessment, the selected-account census and the final mode
/// check. CAS retry constructs another witness; no process-wide or stale cache.
pub(super) struct PostHeldSelected {
    pub(super) account_key: String,
    pub(super) snapshot: okx_observation::AccountSnapshot,
    pub(super) executor_config: okx_api::AccountConfig,
    pub(super) private_generation: u64,
    pub(super) started_after_held_ms: u64,
    pub(super) completed_after_held_ms: u64,
}

pub(super) fn verify_post_held_selected(
    witness: &PostHeldSelected,
    account_key: &str,
    verified_uid: &str,
    generation: u64,
    now_ms: i64,
) -> Result<(), String> {
    if witness.account_key != account_key
        || witness.snapshot.account_uid_fingerprint != verified_uid
        || okx_api::account_uid_fingerprint(&witness.executor_config.uid) != verified_uid
    {
        return Err("POST_HELD_ACCOUNT_IDENTITY_CHANGED".into());
    }
    if generation == 0 || witness.private_generation != generation {
        return Err("POST_HELD_SOURCE_GENERATION_CHANGED".into());
    }
    if witness.completed_after_held_ms < witness.started_after_held_ms {
        return Err("POST_HELD_CAUSAL_TIME_INVALID".into());
    }
    let received = jiff::Timestamp::from_str(&witness.snapshot.source_received_at)
        .map_err(|_| "POST_HELD_SOURCE_TIME_INVALID")?
        .as_millisecond();
    if received > now_ms
        || !crate::config::evidence_fresh(received, now_ms, crate::config::ACCOUNT_MAX_AGE_MS)
    {
        let age_ms = now_ms.saturating_sub(received);
        tracing::warn!(
            owner = "engine",
            stage = "verify_post_held_selected",
            code = "POST_HELD_ACCOUNT_EVIDENCE_STALE",
            age_ms,
            max_age_ms = crate::config::ACCOUNT_MAX_AGE_MS,
            started_after_held_ms = witness.started_after_held_ms,
            completed_after_held_ms = witness.completed_after_held_ms,
            "post-HELD account evidence rejected"
        );
        #[cfg(test)]
        eprintln!(
            "POST_HELD_ACCOUNT_EVIDENCE_STALE age_ms={age_ms} max_age_ms={} started_after_held_ms={} completed_after_held_ms={}",
            crate::config::ACCOUNT_MAX_AGE_MS,
            witness.started_after_held_ms,
            witness.completed_after_held_ms
        );
        return Err("POST_HELD_ACCOUNT_EVIDENCE_STALE".into());
    }
    if witness.executor_config.position_mode != witness.snapshot.position_mode
        || !matches!(
            witness.snapshot.position_mode.as_str(),
            "net_mode" | "long_short_mode"
        )
    {
        return Err("POST_ACCOUNT_POSITION_MODE_UNVERIFIED".into());
    }
    Ok(())
}

/// The reserved known quote is source-bound but NOT an all-in debit proof.
/// If any source changes after HELD, do not reuse the prior risk grant. Fail
/// rather than silently refresh the amount/cost or issue a second venue POST.
pub(super) fn verify_post_held_entry_sources(
    quote: &okx_trade_execution::EntryQuoteEvidence,
    fee: &okx_observation::FeeScheduleSnapshot,
    reference_generation: &str,
    contract_value: Decimal,
    fx: &UsdConversion,
    observed_at_ms: i64,
) -> Result<(), String> {
    let current_fee = order_terms::verified_entry_fee_rate(
        fee,
        &quote.instrument_id,
        reference_generation,
        observed_at_ms,
    )?;
    if quote.contract_value != contract_value
        || quote.reference_generation != reference_generation
        || quote.fee_generation != fee.fee_generation
        || quote.maker_rate != fee.maker_rate
        || quote.taker_rate != fee.taker_rate
        || quote.fee_level != fee.level
        || quote.fee_rate != current_fee
    {
        return Err("POST_ENTRY_FEE_OR_SPEC_CHANGED".into());
    }
    if !crate::config::evidence_fresh(
        quote.observed_at,
        observed_at_ms,
        crate::config::ACCOUNT_MAX_AGE_MS,
    ) {
        return Err("POST_ENTRY_QUOTE_EXPIRED".into());
    }
    if !fx.valid() {
        return Err("POST_ENTRY_FX_SOURCE_INVALID".into());
    }
    let fx_timestamp =
        i64::try_from(fx.observed_at_ms).map_err(|_| "POST_ENTRY_FX_TIMESTAMP_INVALID")?;
    if !crate::config::evidence_fresh(
        fx_timestamp,
        observed_at_ms,
        crate::config::ACCOUNT_MAX_AGE_MS,
    ) {
        return Err("POST_ENTRY_FX_STALE".into());
    }
    if quote.usd_per_usdt != dec(&fx.usd_per_usdt)? {
        return Err("POST_ENTRY_FX_CHANGED".into());
    }
    // The historical quote keeps its original source digest in SQL.
    // The authenticated post-HELD read can legitimately have a new account
    // generation: its FX source must be valid/fresh and its exact observed
    // conversion must still match the originally reserved rate.
    Ok(())
}

/// Bind the same immutable plan, reservation and causal census for every
/// central BEGIN_POST command. Product owners still verify their own terms.
pub(super) fn begin_post_command(
    state: &CentralGovernanceSnapshot,
    client_order_id: &str,
    plan_hash: &str,
    reservation_key: &str,
    sequence: u64,
    census: NativeRiskCensus,
    causal_proof: CausalPostProof,
) -> Result<RiskCommand, String> {
    Ok(build_risk_command(
        state,
        format!("fence_{client_order_id}"),
        RiskCommandAction::BeginPost {
            reservation_key: reservation_key.to_owned(),
            plan_sha256: plan_hash.to_owned(),
            policy_revision: state.state.revision,
            expected_risk_book_sequence: sequence,
            source_proof_sha256: digest(&census)?,
            census,
            causal_proof,
        },
    ))
}

impl TradeService {
    // PREPARED is already durable when this phase starts. Only native,
    // authenticated price/fee/funds sources may produce the immutable quote
    // and the corresponding verified USD reservation upper. An incomplete
    // cost proof is persisted as Unknown (not zero), and the caller must
    // terminate the SQL intent as unsent before attempting central RESERVE.
    #[allow(clippy::too_many_arguments)] // The quote binds one original Execute request.
    pub(super) async fn bind_real_entry_quote(
        &self,
        r: &AccountResources,
        control: &AccountControl,
        plan: &IntentPlan,
        prepared: &StoredIntent,
        instrument: &str,
        order: &OrderConstraints,
        until: Instant,
    ) -> Result<Option<(Decimal, String)>, String> {
        // Native SQL PREPARED already exists. Transient LOCAL/NO-SEND
        // private-GET admission must wait inside this ORIGINAL Execute,
        // not escape as Err to a caller which might replay the mutation
        // under the same idempotency key. A sent GET, exchange error or
        // expired command still fails closed; no POST retry is introduced.
        let quote_snapshot = r.observer.snapshot_until(until).await.map_err(err)?;
        let fx = Self::usd_conversion(&quote_snapshot)?;
        let account = r
            .execution
            .account
            .config_wait(until.saturating_duration_since(Instant::now()))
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
                until,
            )
            .await
            .map_err(err)?)?;
        // PREPARE and the private reads may consume the reference's TTL.
        // Reobserve actual instrument rules through the existing owner
        // after those reads, and reject any incompatible immutable plan.
        // A refresh is an independent GET, never a new intent or timestamp
        // assigned to cached evidence.
        let rules = self
            .public_ws
            .ensure_fresh_instrument_rules(instrument, until)
            .await
            .map_err(err)?;
        plan::verify_entry_rules_match(&rules, instrument, plan)?;
        // Read the independently signed fee LAST, bound to those rules.
        // The original deadline and all source age gates still apply.
        let fees = r
            .observer
            .fee_schedule_until(&rules, until)
            .await
            .map_err(err)?;
        let (entry_cost_proof, rate) = entry_budget::assess_order(
            plan,
            entry_budget::EntryAssessmentSources {
                instrument,
                order_type: &order.order_type,
                rules: &rules,
                fees: &fees,
                account: &account,
                snapshot: &quote_snapshot,
                conversion: &fx,
                leverage,
                verified_uid: &r.configuration.account_key.verified_uid,
                observed_at_ms: now(),
            },
        )?;
        let quote = entry_cost_proof.quote.clone();
        let ceiling = order_terms::enforced_entry_ceiling(
            true,
            true,
            control
                .limits
                .max_entry_usd
                .as_deref()
                .map(dec)
                .transpose()?,
            order.max_entry_usd.as_deref().map(dec).transpose()?,
        )?
        .ok_or("ENTRY_ACCOUNT_CAP_MISSING")?;
        if quote.total_usd > ceiling {
            return Err("ENTRY_QUOTE_EXCEEDS_ACCOUNT_CAP".into());
        }
        if Instant::now() >= until {
            return Err("COMMAND_EXPIRED".into());
        }
        let fee_received_at = jiff::Timestamp::from_str(&fees.source_received_at)
            .map_err(err)?
            .as_millisecond();
        let entry_receipt = okx_trade_execution::EntryQuoteEvidence {
            schema: "okx.entry-known-quote/v1".into(),
            account_key: r.configuration.account_key.wire(),
            installation_id: self.accounts.installation_id().into(),
            intent_id: prepared.intent_id.clone(),
            plan_hash: prepared.plan_hash.clone(),
            policy_revision: prepared.policy_revision,
            instrument_id: instrument.to_owned(),
            quantity: plan.quantity,
            limit_price: plan.limit_price,
            contract_value: plan.contract_value,
            fee_rate: rate,
            maker_rate: fees.maker_rate.clone(),
            taker_rate: fees.taker_rate.clone(),
            fee_level: fees.level.clone(),
            fee_exchange_at: fees
                .exchange_timestamp_ms
                .parse::<i64>()
                .map_err(|_| "ENTRY_FEE_EXCHANGE_TIME_INVALID")?,
            usd_per_usdt: dec(&fx.usd_per_usdt)?,
            notional_usdt: quote.notional_usdt,
            fee_usdt: quote.fee_usdt,
            total_usdt: quote.total_usdt,
            total_usd: quote.total_usd,
            fee_generation: fees.fee_generation.clone(),
            reference_generation: rules.reference_generation.clone(),
            fee_received_at,
            conversion_digest: fx.source_digest.clone(),
            conversion_received_at: fx.observed_at_ms as i64,
            observed_at: now(),
        };
        // The source-backed assessment above is the only bridge from
        // authenticated venue/account sources to SQL and RiskBook.
        // No separate sizing/fee formula or unsupported dimension is
        // promoted into POST authority here.
        let verified_entry =
            entry_budget::reserve_entry_evidence(&entry_cost_proof, &entry_receipt, ceiling)?;
        let cost_components = entry_cost_proof.verified_fx_and_entry_fees()?;
        if verified_entry.is_some() != cost_components.is_some() {
            return Err("ENTRY_PROOF_COMPONENTS_UNVERIFIED".into());
        }
        // The native source attestation and its Worker RESERVE upper
        // must survive a crash together with the same immutable quote.
        // No admission operation receipt exists for an Unknown cost.
        let entry_admission = verified_entry
            .as_ref()
            .zip(cost_components)
            .map(|((upper, source_digest), (fx_upper, fixed_upper))| {
                let serialized = serde_json::to_vec(&entry_receipt)
                    .map_err(|_| "ENTRY_ADMISSION_QUOTE_SERIALIZATION_FAILED")?;
                Ok::<okx_trade_execution::EntryAdmissionEvidence, String>(
                    okx_trade_execution::EntryAdmissionEvidence {
                        schema: "okx.entry-admission/v2".into(),
                        account_key: entry_receipt.account_key.clone(),
                        installation_id: entry_receipt.installation_id.clone(),
                        intent_id: entry_receipt.intent_id.clone(),
                        plan_hash: entry_receipt.plan_hash.clone(),
                        quote_digest: format!("{:x}", Sha256::digest(serialized)),
                        admission_usd_per_usdt: fx_upper,
                        other_entry_costs_upper_usd: fixed_upper,
                        entry_upper_usd: *upper,
                        entry_proof_digest: source_digest.clone(),
                        observed_at: entry_receipt.observed_at,
                    },
                )
            })
            .transpose()?;
        r.execution
            .store
            .bind_entry_evidence(until, entry_receipt, entry_admission)
            .await
            .map_err(err)?;
        Ok(verified_entry)
    }

    async fn revalidate_held_entry_quote(
        &self,
        r: &AccountResources,
        intent: &StoredIntent,
        order_type: &str,
        until: Instant,
        held_received: Instant,
    ) -> Result<PostHeldSelected, String> {
        #[cfg(test)]
        if let Ok(gate) = super::RECORDED_POST_HELD_GATE.try_with(Arc::clone) {
            gate.before_observation(until).await?;
        }
        // Begin before the first request, never synthesize an after-HELD
        // timestamp from the completion of an earlier cached observation.
        let started_after_held_ms = held_received.elapsed().as_millis() as u64;
        let generation = r.private_ws.status().await.connection_generation;
        if generation == 0 || !r.source_identity_ready().await {
            return Err("POST_HELD_SOURCE_GENERATION_UNVERIFIED".into());
        }
        let sql_started = Instant::now();
        let source = r
            .execution
            .store
            .reserve_source(until, intent.intent_id.clone())
            .await
            .map_err(err)?;
        let quote = source.quote;
        let admission = source.admission;
        let rules_started = Instant::now();
        let rules = self
            .public_ws
            .ensure_fresh_instrument_rules(&intent.instrument_id, until)
            .await
            .map_err(err)?;
        plan::verify_entry_rules_match(&rules, &intent.instrument_id, &intent.plan)?;
        let ct = dec(rules
            .instrument
            .contract_value
            .as_deref()
            .ok_or("POST_ENTRY_CONTRACT_VALUE_MISSING")?)?;
        // Snapshot first: its forced authenticated config read populates
        // the same per-account observer cache for the immediately following
        // fee source. Otherwise fee_schedule_until reads config, then the
        // required fresh snapshot invalidates it and reads config again.
        let snapshot_started = Instant::now();
        let snap = r
            .observer
            .snapshot_after_held_until(until)
            .await
            .map_err(err)?;
        let fee_started = Instant::now();
        let fee = r
            .observer
            .fee_schedule_until(&rules, until)
            .await
            .map_err(err)?;
        let fee_completed = Instant::now();
        if snap.account_uid_fingerprint != r.configuration.account_key.verified_uid {
            return Err("POST_ENTRY_ACCOUNT_CHANGED".into());
        }
        let fx = Self::usd_conversion(&snap)?;
        let checked_at = now();
        if let Err(reason) = verify_post_held_entry_sources(
            &quote,
            &fee,
            &rules.reference_generation,
            ct,
            &fx,
            checked_at,
        ) {
            if reason == "POST_ENTRY_QUOTE_EXPIRED" {
                // Source timestamps are wall time. Never use monotonic stage
                // durations to refresh the immutable quote or extend admission.
                tracing::warn!(
                    owner = "execution.admission",
                    stage = "post_held_source_check",
                    code = "POST_ENTRY_QUOTE_EXPIRED",
                    quote_age_ms = checked_at.saturating_sub(quote.observed_at),
                    max_age_ms = crate::config::ACCOUNT_MAX_AGE_MS,
                    held_elapsed_us = held_received.elapsed().as_micros() as u64,
                    reserve_read_us = rules_started.duration_since(sql_started).as_micros() as u64,
                    rules_us = snapshot_started.duration_since(rules_started).as_micros() as u64,
                    snapshot_us = fee_started.duration_since(snapshot_started).as_micros() as u64,
                    fee_us = fee_completed.duration_since(fee_started).as_micros() as u64,
                    remaining_us =
                        until.saturating_duration_since(Instant::now()).as_micros() as u64,
                    "immutable entry quote rejected"
                );
            }
            super::entry_source_failure::record(r, intent, &fee, checked_at, &reason, until).await;
            return Err(reason);
        }
        // Do not rely on the PRE-RESERVE account funds, borrowing or mode:
        // they can change while the distributed reservation is HELD.
        // Refuse the only possible POST unless the SAME production assessment
        // still proves the ORIGINAL immutable USD upper and margin capacity.
        let config = r
            .execution
            .account
            .config_wait(until.saturating_duration_since(Instant::now()))
            .await
            .map_err(err)?;
        let leverage = dec(&r
            .observer
            .configured_leverage_until(
                &intent.instrument_id,
                okx_api::MarginMode::Cross,
                if intent.plan.position_side == "long" {
                    "long"
                } else {
                    "short"
                },
                until,
            )
            .await
            .map_err(err)?)?;
        let (reassessed, _) = entry_budget::assess_order(
            &intent.plan,
            entry_budget::EntryAssessmentSources {
                instrument: &intent.instrument_id,
                order_type,
                rules: &rules,
                fees: &fee,
                account: &config,
                snapshot: &snap,
                conversion: &fx,
                leverage,
                verified_uid: &r.configuration.account_key.verified_uid,
                observed_at_ms: now(),
            },
        )?;
        reassessed.verify_held_entry_admission(&quote, &admission)?;
        if Instant::now() >= until {
            return Err("COMMAND_EXPIRED".into());
        }
        let witness = PostHeldSelected {
            account_key: r.configuration.account_key.wire(),
            snapshot: snap,
            executor_config: config,
            private_generation: generation,
            started_after_held_ms,
            completed_after_held_ms: held_received.elapsed().as_millis() as u64,
        };
        verify_post_held_selected(
            &witness,
            &r.configuration.account_key.wire(),
            &r.configuration.account_key.verified_uid,
            r.private_ws.status().await.connection_generation,
            now(),
        )?;
        Ok(witness)
    }

    pub(super) async fn fence_inspect_retry(
        &self,
        state: &CentralGovernanceSnapshot,
        held: &RiskResult,
        intent: &StoredIntent,
        until: Instant,
        held_received: Instant,
        fx: PostFxFence<'_>,
    ) -> Result<
        (
            RiskResult,
            PostHeldSelected,
            okx_trade_execution::CommittedVenueSend,
        ),
        String,
    > {
        let key = held
            .reservation_key
            .clone()
            .ok_or("RESERVATION_KEY_MISSING")?;
        let mut sequence = held
            .risk_book_sequence
            .ok_or("RESERVATION_SEQUENCE_MISSING")?;
        // One original attempt plus at most two bounded CAS retries.
        // Every attempt shares the original after-HELD five-second window.
        for _ in 0..3 {
            if Instant::now() >= until {
                return Err("COMMAND_EXPIRED".into());
            }
            // A fresh census and a valid FX fence do not revalidate tariff or
            // contract mechanics. Bind the same immutable SQL quote against
            // actual post-HELD source data on EACH CAS attempt before POST.
            let selected = measure_admission(
                "held_quote",
                until,
                self.revalidate_held_entry_quote(
                    fx.owner,
                    intent,
                    fx.order_type,
                    until,
                    held_received,
                ),
            )
            .await?;
            let (census, causal_proof) = measure_admission(
                "held_census",
                until,
                self.census_after_held(
                    state,
                    held_received,
                    until,
                    &key,
                    (&selected.account_key, &fx.conversion.usd_per_usdt),
                    Some(&selected),
                ),
            )
            .await?;
            let command = begin_post_command(
                state,
                &intent.client_order_id,
                &intent.plan_hash,
                &key,
                sequence,
                census,
                causal_proof,
            )?;

            let strategy_finance = if intent.plan.strategy_instance == "manual" {
                None
            } else {
                let control = state
                    .state
                    .accounts
                    .iter()
                    .find(|control| control.account_key == selected.account_key)
                    .ok_or("POST_STRATEGY_AUTHORITY_MISSING")?;
                Some(
                    Self::financial_admission_request(
                        control,
                        &intent.plan.strategy_instance,
                        &selected.snapshot,
                        intent.plan.planned_loss_usd,
                        true,
                    )
                    .map_err(plan::PlanningError::into_reason)?,
                )
            };
            let packet = ProducedPost::from_production(command, strategy_finance)?;
            // The final named-strategy SQL fence must see the same coherent
            // source-turn boundary as planning. Wait only within the
            // original after-HELD deadline; never replay a committed POST.
            let admission = {
                let _capture = if intent.plan.strategy_instance != "manual" {
                    Some(
                        crate::source_capture::capture_source_permit_until(
                            &fx.owner.execution.source_capture_serial,
                            until,
                        )
                        .await
                        .map_err(err)?,
                    )
                } else {
                    None
                };
                if Instant::now() >= until {
                    return Err("COMMAND_EXPIRED".into());
                }
                measure_admission("begin_post", until, self.risk.post_produced(until, packet))
                    .await
                    .map_err(|failure| failure.into_reason().to_owned())?
            };
            match admission {
                crate::native_finance_admission::PostAdmission::Authorized { result: v, claim } => {
                    if !post_receipt_bound(&v, &key, state.state.revision, sequence) {
                        return Err("POST_FENCE_RECEIPT_BINDING_MISMATCH".into());
                    }

                    return Ok((v, selected, claim));
                }
                crate::native_finance_admission::PostAdmission::Denied { result: v }
                    if v.reason.as_deref() != Some("STALE_RISK_BOOK_SEQUENCE") =>
                {
                    return Err(v.reason.unwrap_or("CENTRAL_POST_FENCE_DENIED".into()));
                }
                _ => {
                    let inspected = measure_admission(
                        "inspect_fence",
                        until,
                        self.risk.request_until(
                            until,
                            self.risk_command(
                                state,
                                format!("inspect_fence_{}", intent.client_order_id),
                                RiskCommandAction::Inspect {
                                    reservation_key: key.clone(),
                                    plan_sha256: intent.plan_hash.clone(),
                                },
                            ),
                        ),
                    )
                    .await
                    .map_err(str::to_owned)?;
                    if !risk_receipt_bound(
                        &inspected,
                        RiskDecisionStatus::Observed,
                        &key,
                        state.state.revision,
                    ) || inspected.reservation_state != Some(RiskReservationState::Held)
                    {
                        return Err("POST_FENCE_OUTCOME_UNKNOWN_NO_POST".into());
                    }
                    sequence = inspected
                        .risk_book_sequence
                        .ok_or("RESERVATION_SEQUENCE_MISSING")?;
                }
            }
        }
        Err("CENTRAL_RISK_CAS_BUSY_NO_POST".into())
    }

    // The SQL owner alone owns the durable reduction marker and its one-time
    // POST claim. Never manufacture a second grant if the existing claim was
    // consumed or its outcome cannot be proven.
    #[allow(clippy::too_many_arguments)] // All fields are bound to one SQL intent.
    pub(super) async fn claim_local_reduction_send(
        &self,
        r: &AccountResources,
        state: &CentralGovernanceSnapshot,
        plan: &IntentPlan,
        prepared: &StoredIntent,
        strategy_instance: &str,
        id: &str,
        until: Instant,
    ) -> Result<Option<okx_trade_execution::CommittedVenueSend>, String> {
        let receipt = CentralReceipt {
            reservation_key: format!("local:{}", id),
            account_key: r.configuration.account_key.wire(),
            installation_id: self.accounts.installation_id().into(),
            instance_id: Some(strategy_instance.to_owned()),
            intent_id: id.to_owned(),
            plan_hash: prepared.plan_hash.clone(),
            policy_revision: state.state.revision as i64,
            receipt_hash: digest(prepared)?,
            requested_loss_usd: plan.planned_loss_usd,
            conversion_digest: digest(plan)?,
        };
        let (owner, account) = r.execution.store.scope();
        owner
            .reserve_and_claim_local_reduction_send(until, account.to_owned(), receipt)
            .await
            .map_err(err)
    }

    pub(super) fn risk_reservation_key<P>(
        &self,
        r: &AccountResources,
        intent: &StoredIntent<P>,
    ) -> String {
        [
            "okx",
            "real",
            r.configuration.account_key.verified_uid.as_str(),
            "continuous_engine",
            intent.intent_id.as_str(),
        ]
        .iter()
        .map(|x| format!("{}:{}", x.len(), x))
        .collect::<String>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn command() -> RiskCommand {
        let uid = "a".repeat(64);
        let account = format!("okx:real:{uid}");
        RiskCommand {
            schema: RISK_COMMAND_SCHEMA_V1.into(),
            command_id: "reserve_12345678".into(),
            installation_id: "installation_test".into(),
            action: RiskCommandAction::Reserve {
                venue: "okx".into(),
                account_uid: uid,
                run_id: "run_12345678".into(),
                intent_id: "intent_12345678".into(),
                strategy_id: "momentum_A".into(),
                instrument_id: "BTC-USDT-SWAP".into(),
                plan_sha256: "c".repeat(64),
                requested_loss_usdt: "0.890109892".into(),
                requested_loss_usd: "1.000000002".into(),
                entry_upper_usd: Some("2".into()),
                entry_proof_digest: Some("b".repeat(64)),
                usd_conversion: UsdConversion {
                    usd_per_usdt: "1.123456789".into(),
                    source_digest: "a".repeat(64),
                    observed_at_ms: 1,
                },
                policy_revision: 1,
                census: NativeRiskCensus {
                    account_keys: vec![account.clone()],
                    occupied: vec![RiskAccountOccupancy {
                        account_key: account,
                        occupied_usdt: "0".into(),
                        cumulative_loss_usd: "0".into(),
                    }],
                    generated_at_ms: 1,
                    source_read_floor_ms: 1,
                    source_digest: "b".repeat(64),
                    content_digest: "c".repeat(64),
                    complete: true,
                    native_account_evidence_complete: true,
                    native_order_evidence_complete: true,
                    native_ledger_evidence_complete: true,
                },
            },
        }
    }
    #[test]
    fn native_packet_keeps_exact_product_without_loosening_wire_contract() {
        let wire = command();
        assert!(wire.valid());
        let packet = ProducedReserve::from_production(wire, "d".repeat(32), Decimal::ONE).unwrap();
        let (wire, _, native_usd) = packet.into_parts();
        assert!(wire.valid());
        assert_eq!(
            native_usd.checked_canonical().unwrap(),
            "1.000000001123456788"
        );
        let RiskCommandAction::Reserve {
            requested_loss_usd, ..
        } = wire.action
        else {
            panic!()
        };
        assert_eq!(requested_loss_usd, "1.000000002");
    }
    #[test]
    fn native_packet_cannot_size_a_different_plan_or_partial_census() {
        assert!(ProducedReserve::from_production(command(), "d".repeat(32), Decimal::TEN).is_err());
        let mut wire = command();
        if let RiskCommandAction::Reserve { census, .. } = &mut wire.action {
            census.native_ledger_evidence_complete = false;
        }
        assert!(ProducedReserve::from_production(wire, "d".repeat(32), Decimal::ONE).is_err());
    }
}
