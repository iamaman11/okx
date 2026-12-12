use super::{order_terms::quantize_executable_price, *};
use okx_api::MarginMode;
#[cfg(test)]
use okx_trade_execution::instance_nav_gate;
use std::str::FromStr;

/// The retry category is assigned only at the source that observed it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PlanningError {
    Source(PlanningSourceFailure),
    Other(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PlanningSourceFailure {
    AccountGenerationUnverified,
    AccountEvidenceExpired,
    FinancialIncompleteOrStale,
    InstanceNavIncomplete,
    PrivateGenerationChanged,
    PublicGenerationChanged,
}

impl PlanningError {
    pub(super) fn retryable_source(&self) -> bool {
        matches!(self, Self::Source(_))
    }

    pub(super) fn into_reason(self) -> String {
        match self {
            Self::Other(reason) => reason,
            Self::Source(source) => match source {
                PlanningSourceFailure::AccountGenerationUnverified => {
                    "ACCOUNT_SOURCE_GENERATION_UNVERIFIED"
                }
                PlanningSourceFailure::AccountEvidenceExpired => {
                    "ACCOUNT_EVIDENCE_EXPIRED_DURING_PLAN"
                }
                PlanningSourceFailure::FinancialIncompleteOrStale => {
                    "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE"
                }
                PlanningSourceFailure::InstanceNavIncomplete => "INSTANCE_NAV_INCOMPLETE",
                PlanningSourceFailure::PrivateGenerationChanged => {
                    "PRIVATE_SOURCE_GENERATION_CHANGED"
                }
                PlanningSourceFailure::PublicGenerationChanged => {
                    "PUBLIC_SOURCE_GENERATION_CHANGED"
                }
            }
            .to_owned(),
        }
    }
}

impl From<String> for PlanningError {
    fn from(reason: String) -> Self {
        Self::Other(reason)
    }
}

impl From<&str> for PlanningError {
    fn from(reason: &str) -> Self {
        Self::Other(reason.to_owned())
    }
}

// The financial owner exposes this source failure as a typed store error.
fn financial_admission_error(error: okx_trade_execution::StoreError) -> PlanningError {
    match error {
        okx_trade_execution::StoreError::Invalid("FINANCIAL_SOURCE_INCOMPLETE_OR_STALE") => {
            PlanningError::Source(PlanningSourceFailure::FinancialIncompleteOrStale)
        }
        okx_trade_execution::StoreError::Invalid("INSTANCE_NAV_INCOMPLETE") => {
            PlanningError::Source(PlanningSourceFailure::InstanceNavIncomplete)
        }
        other => PlanningError::Other(err(other)),
    }
}

/// Verify the dimensional unit of contract value before using qty*ct*price.
/// OKX SWAP reference payloads may omit baseCcy/quoteCcy; ctValCcy is
/// material and must match the base asset in the authenticated instId.
/// This is NOT an all-in fee/FX/margin proof and grants no exchange POST.
pub(super) fn verify_linear_usdt_entry_units(
    instrument: &str,
    contract_value_currency: Option<&str>,
) -> Result<(), &'static str> {
    let contract = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .ok_or("ENTRY_CONTRACT_UNIT_UNVERIFIED")?;
    if contract_value_currency != Some(contract.base_asset()) {
        return Err("ENTRY_CONTRACT_UNIT_UNVERIFIED");
    }
    Ok(())
}

/// The same authenticated contract specification is used at planning,
/// reservation and the final pre-POST boundary. A symbol alone is not proof.
pub(super) fn verify_linear_usdt_reference(
    rules: &okx_observation::InstrumentRulesSnapshot,
    instrument: &str,
) -> Result<(), String> {
    use okx_observation::{FundingRequirement, InstrumentType};
    use okx_trade_execution::finance::LinearUsdtContract;
    let invalid = || "ENTRY_INSTRUMENT_SOURCE_CHANGED".to_owned();
    let spec = &rules.instrument;
    let address = LinearUsdtContract::parse(instrument).ok_or_else(invalid)?;
    if spec.instrument_id != instrument
        || spec.state != "live"
        || spec.settle_currency.as_deref() != Some("USDT")
        || spec.contract_type.as_deref() != Some("linear")
    {
        return Err(invalid());
    }
    verify_linear_usdt_entry_units(instrument, spec.contract_value_currency.as_deref())
        .map_err(str::to_owned)?;
    match (spec.instrument_type, address.expiry()) {
        (InstrumentType::Swap, None) => Ok(()),
        (InstrumentType::Futures, Some(suffix)) => {
            // The currently verified lifecycle source covers ordinary
            // BTC/ETH linear expiry contracts, not XPERP or other products.
            let family = format!("{}-USDT", address.base_asset());
            if !matches!(address.base_asset(), "BTC" | "ETH")
                || spec.instrument_family.as_deref() != Some(family.as_str())
                || spec.underlying.as_deref() != Some(family.as_str())
                || spec.rule_type.as_deref() != Some("normal")
                || spec.funding_requirement != FundingRequirement::NotApplicable
            {
                return Err("ENTRY_FUTURES_LIFECYCLE_UNSUPPORTED".into());
            }
            let expiry = spec
                .expiry_time_ms
                .as_deref()
                .and_then(|value| value.parse::<i64>().ok())
                .filter(|value| *value > now() && value.rem_euclid(86_400_000) == 28_800_000)
                .ok_or("ENTRY_FUTURES_EXPIRY_UNVERIFIED")?;
            let date = jiff::Timestamp::from_millisecond(expiry)
                .map_err(|_| "ENTRY_FUTURES_EXPIRY_UNVERIFIED")?
                .to_zoned_datetime(jiff::tz::TimeZone::UTC);
            let expected = format!(
                "{:02}{:02}{:02}",
                date.year() % 100,
                date.month(),
                date.day()
            );
            if suffix != expected {
                return Err("ENTRY_FUTURES_EXPIRY_UNVERIFIED".into());
            }
            Ok(())
        }
        _ => Err(invalid()),
    }
}

/// Re-check exact venue contract and price quantization against the
/// immutable intent plan. This check is used before risk reservation and
/// again after HELD. It never grants entry-cost authority by itself.
pub(super) fn verify_entry_rules_match(
    rules: &okx_observation::InstrumentRulesSnapshot,
    instrument: &str,
    plan: &IntentPlan,
) -> Result<(), String> {
    verify_linear_usdt_reference(rules, instrument)?;
    let ct = dec(rules
        .instrument
        .contract_value
        .as_deref()
        .ok_or("ENTRY_CONTRACT_VALUE_UNAVAILABLE")?)?;
    let lot = dec(&rules.instrument.lot_size)?;
    let minimum = dec(&rules.instrument.min_size)?;
    let tick = dec(&rules.instrument.tick_size)?;
    if ct <= Decimal::ZERO
        || ct != plan.contract_value
        || lot <= Decimal::ZERO
        || minimum <= Decimal::ZERO
        || tick <= Decimal::ZERO
        || plan.quantity < minimum
        || (plan.quantity / lot).fract() != Decimal::ZERO
        || (plan.limit_price / tick).fract() != Decimal::ZERO
        || plan.limit_price <= Decimal::ZERO
    {
        return Err("ENTRY_VENUE_RULES_OR_PRECISION_CHANGED".into());
    }
    if let Some(max) = &rules.instrument.max_limit_size
        && plan.quantity > dec(max)?
    {
        return Err("ENTRY_VENUE_MAX_SIZE_CHANGED".into());
    }
    Ok(())
}

/// The manual strategy is an execution/attribution label for account capital,
/// not a separately capitalized investment portfolio. All account-level finance,
/// limits and STOP checks still apply to manual orders.
pub(super) fn requires_independent_strategy_nav(instance: &str) -> bool {
    instance != "manual"
}

/// Read-only position count from the actual account snapshot. Malformed sizes must
/// not be interpreted as a flat account; algos and unknown intents are separate.
pub(super) fn visible_nonzero_position_count<'a>(
    positions: impl IntoIterator<Item = &'a str>,
) -> Result<usize, String> {
    positions.into_iter().try_fold(0_usize, |count, quantity| {
        let value = dec(quantity)?;
        Ok(count + usize::from(value != Decimal::ZERO))
    })
}

impl TradeService {
    // A transient source capture may be retried only inside the original
    // admission deadline. This phase cannot prepare SQL, reserve risk or POST.
    #[allow(clippy::too_many_arguments)] // The typed Execute fields are one admission command.
    pub(super) async fn plan_execute_until(
        &self,
        r: &AccountResources,
        control: &AccountControl,
        operation: TradeOperation,
        strategy_instance: &str,
        instrument: &str,
        side: PositionSide,
        sizing: &Sizing,
        order: &OrderConstraints,
        protection: Option<&Protection>,
        until: Instant,
    ) -> Result<IntentPlan, String> {
        let mut last_capture_failure: Option<String> = None;
        let mut last_capture_succeeded = false;
        let mut capture_attempts = 0_u32;
        loop {
            match self
                .plan(
                    r,
                    control,
                    operation,
                    strategy_instance,
                    instrument,
                    side,
                    sizing,
                    order,
                    protection,
                    until,
                    true,
                )
                .await
            {
                Ok(plan) => {
                    if capture_attempts > 0 {
                        tracing::debug!(
                            owner = "engine.planning",
                            capture_attempts,
                            last_capture_succeeded,
                            last_capture_failure =
                                last_capture_failure.as_deref().unwrap_or("NONE"),
                            "plan verified after source refresh"
                        );
                    }
                    return Ok(plan);
                }
                Err(reason)
                    if Instant::now() + Duration::from_millis(100) < until
                        && reason.retryable_source() =>
                {
                    let remaining = until.saturating_duration_since(Instant::now());
                    capture_attempts = capture_attempts.saturating_add(1);
                    match tokio::time::timeout(
                        remaining,
                        crate::source_capture::capture_account_sources(
                            &r.observer,
                            &r.private_ws,
                            &r.execution,
                        ),
                    )
                    .await
                    {
                        Ok(Ok(_)) => last_capture_succeeded = true,
                        Ok(Err(error)) => {
                            last_capture_succeeded = false;
                            last_capture_failure =
                                Some(crate::source_capture::failure_code(&error).to_owned());
                        }
                        Err(_) => {
                            last_capture_succeeded = false;
                            last_capture_failure = Some("PLAN_SOURCE_CAPTURE_DEADLINE".to_owned());
                        }
                    }
                }
                Err(reason) => {
                    let source_refusal = reason.retryable_source();
                    let reason = reason.into_reason();
                    if capture_attempts > 0 {
                        tracing::warn!(
                            owner = "engine.planning",
                            stage = "source_refresh",
                            capture_attempts,
                            last_capture_succeeded,
                            planning_reason = if source_refusal {
                                reason.as_str()
                            } else {
                                "PLAN_OTHER_REFUSAL"
                            },
                            last_capture_failure =
                                last_capture_failure.as_deref().unwrap_or("NONE"),
                            "plan refused after source refresh"
                        );
                    }
                    return Err(reason);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // Explicit typed command fields share one admission path.
    pub(super) async fn plan(
        &self,
        r: &AccountResources,
        c: &AccountControl,
        operation: TradeOperation,
        instance: &str,
        instrument: &str,
        side: PositionSide,
        sizing: &Sizing,
        order: &OrderConstraints,
        protection: Option<&Protection>,
        until: Instant,
        record_risk_state: bool,
    ) -> Result<IntentPlan, PlanningError> {
        let increase = matches!(
            operation,
            TradeOperation::Open | TradeOperation::Add | TradeOperation::Replace
        );
        if increase && !c.access_enabled() {
            return Err("ACCOUNT_NEW_RISK_PAUSED".into());
        }
        if !c.limits.allowed_instruments.iter().any(|s| s == instrument) && increase {
            return Err("INSTRUMENT_NOT_ALLOWED".into());
        }
        // Instrument updates are event-driven, not a periodic freshness feed.
        // Acquire real public REST evidence when the reference snapshot ages;
        // a changed specification must rebuild the coherent market generation.
        let rules = if increase {
            Some(
                self.public_ws
                    .ensure_fresh_instrument_rules(instrument, until)
                    .await
                    .map_err(err)?,
            )
        } else {
            // A restarted owner has no reference yet. Acquire it once for
            // reductions, without refreshing an already available stale source.
            self.public_ws
                .ensure_reference_available(until)
                .await
                .map_err(err)?;
            None
        };
        // Subscribe before the first predicate read: an observation arriving
        // between that read and the wait must remain visible. The existing
        // market version wakes this planner; no 50ms polling or extra GET.
        let mut market_updates = self.public_ws.subscribe_market_updates();
        self.public_ws
            .demand_instrument(instrument)
            .await
            .map_err(err)?;
        let market = loop {
            match self
                .public_ws
                .risk_fresh_snapshot(
                    instrument,
                    now() as u64,
                    crate::config::QUOTE_MAX_AGE_MS,
                    crate::config::DERIVATIVE_CONTEXT_MAX_AGE_MS,
                    Timestamp::now().to_string(),
                )
                .await
            {
                Ok(m) => break m,
                Err(_) if Instant::now() < until => {
                    tokio::time::timeout_at(until.into(), market_updates.changed())
                        .await
                        .map_err(|_| "PRICE_FRESHNESS_DEADLINE")?
                        .map_err(|_| "PUBLIC_MARKET_UPDATES_CLOSED")?;
                }
                _ => return Err("PRICE_FRESHNESS_DEADLINE".into()),
            }
        };
        // Closing existing exposure retains the original reduction admission:
        // it must not wait on a new-risk metadata refresh or a public REST
        // outage. Its live position, lot, precision and source gates still run.
        let rules = match rules {
            Some(rules) => rules,
            None => self
                .public_ws
                .instrument_rules(instrument)
                .await
                .ok_or("INSTRUMENT_RULES_UNAVAILABLE")?,
        };
        if rules.reference_generation != market.market.reference_generation
            || rules.instrument.state != "live"
            || rules.instrument.settle_currency.as_deref() != Some("USDT")
            || rules.instrument.contract_type.as_deref() != Some("linear")
        {
            return Err("INSTRUMENT_RULES_OR_GENERATION_UNSUPPORTED".into());
        }
        if increase && !r.source_identity_ready().await {
            return Err(PlanningError::Source(
                PlanningSourceFailure::AccountGenerationUnverified,
            ));
        }
        let private_generation = r.private_ws.status().await.connection_generation;
        // One caller-owned read deadline for BOTH admission and read-only
        // preview. Local/no-send REST admission may wait, but the exact same
        // authenticated fields and freshness checks below remain mandatory.
        let snap = r.observer.snapshot_until(until).await.map_err(err)?;
        let received = jiff::Timestamp::from_str(&snap.source_received_at)
            .map_err(err)?
            .as_millisecond();
        if !crate::config::evidence_fresh(received, now(), crate::config::ACCOUNT_MAX_AGE_MS)
            || received > now()
            || snap.account_uid_fingerprint != r.configuration.account_key.verified_uid
            || !matches!(snap.position_mode.as_str(), "long_short_mode" | "net_mode")
        {
            return Err("ACCOUNT_EVIDENCE_STALE_OR_MISMATCHED".into());
        }
        if snap.account_level == "1" {
            return Err("DERIVATIVE_ACCOUNT_MODE_REQUIRED".into());
        }
        let side_name = if side == PositionSide::Long {
            "long"
        } else {
            "short"
        };
        let buy = if increase {
            side == PositionSide::Long
        } else {
            side == PositionSide::Short
        };
        let quote = dec(if buy {
            &market.market.ticker.best_ask
        } else {
            &market.market.ticker.best_bid
        })?;
        let tick = dec(&rules.instrument.tick_size)?;
        let lot = dec(&rules.instrument.lot_size)?;
        let minimum = dec(&rules.instrument.min_size)?;
        if increase {
            verify_linear_usdt_reference(&rules, instrument)?;
        }
        let ct = dec(rules
            .instrument
            .contract_value
            .as_deref()
            .ok_or("CONTRACT_VALUE_UNAVAILABLE")?)?;
        if [tick, lot, minimum, ct, quote]
            .iter()
            .any(|v| *v <= Decimal::ZERO)
        {
            return Err("INVALID_INSTRUMENT_RULES".into());
        }
        let explicit_limit = order.limit_price.as_ref().map(|p| dec(p)).transpose()?;
        let price = quantize_executable_price(
            quote,
            explicit_limit,
            order.max_slippage_bps,
            tick,
            buy,
            &order.order_type,
        )?;
        let slip = Decimal::from(order.max_slippage_bps) / Decimal::from(10_000_u32);
        let stop = match protection {
            Some(Protection::Price { stop_price }) => Some(dec(stop_price)?),
            Some(Protection::Distance { stop_distance_bps }) => Some(
                price
                    * if side == PositionSide::Long {
                        Decimal::ONE - Decimal::from(*stop_distance_bps) / Decimal::from(10000)
                    } else {
                        Decimal::ONE + Decimal::from(*stop_distance_bps) / Decimal::from(10000)
                    },
            ),
            None => None,
        }
        .map(|v| {
            if side == PositionSide::Long {
                (v / tick).floor() * tick
            } else {
                (v / tick).ceil() * tick
            }
        });
        if increase
            && stop.is_none_or(|s| {
                s <= Decimal::ZERO
                    || (side == PositionSide::Long && s >= price)
                    || (side == PositionSide::Short && s <= price)
            })
        {
            return Err("PROTECTION_INVALID".into());
        }
        let fee_rate = if increase {
            let fee = r
                .observer
                .fee_schedule_until(&rules, until)
                .await
                .map_err(err)?;
            order_terms::verified_entry_fee_rate(
                &fee,
                instrument,
                &rules.reference_generation,
                now(),
            )?
        } else {
            Decimal::ZERO
        };
        // Includes both fee legs, configured slippage and a funding/gap reserve. Profit is never risk capacity.
        let per_contract = ct
            * ((price - stop.unwrap_or(price)).abs()
                + price * (fee_rate * Decimal::from(2) + slip + Decimal::new(1, 3)));
        let fx = if increase {
            let conversion = Self::usd_conversion(&snap)?;
            dec(&conversion.usd_per_usdt)?
        } else {
            Decimal::ONE
        };
        let entry_ceiling = order_terms::enforced_entry_ceiling(
            increase,
            c.environment == okx_ipc_contracts::account_governance::AccountEnvironment::Real,
            c.limits.max_entry_usd.as_deref().map(dec).transpose()?,
            order.max_entry_usd.as_deref().map(dec).transpose()?,
        )?;
        let budgeted = entry_budget::size_order(
            sizing,
            increase,
            lot,
            minimum,
            ct,
            price,
            per_contract,
            fx,
            fee_rate,
            entry_ceiling,
        )?;
        let qty = budgeted.quantity;
        if let Some(v) = &rules.instrument.max_limit_size
            && qty > dec(v)?
        {
            return Err("ORDER_SIZE_VENUE_LIMIT".into());
        }
        let notional = budgeted.notional_usdt;
        if increase {
            if let Some(v) = &c.limits.max_notional_usdt
                && notional > dec(v)?
            {
                return Err("ORDER_NOTIONAL_LIMIT".into());
            }
            let leverage = dec(&r
                .observer
                .configured_leverage_until(instrument, MarginMode::Cross, side_name, until)
                .await
                .map_err(err)?)?;
            if leverage <= Decimal::ZERO
                || c.limits
                    .max_leverage
                    .as_ref()
                    .map(|v| dec(v))
                    .transpose()?
                    .is_some_and(|cap| leverage > cap)
            {
                return Err("LEVERAGE_LIMIT".into());
            }
            let available = dec(snap
                .balance
                .details
                .iter()
                .find(|b| b.currency == "USDT")
                .and_then(|b| {
                    b.available_equity
                        .as_deref()
                        .or(b.available_balance.as_deref())
                })
                .ok_or("AVAILABLE_MARGIN_UNAVAILABLE")?)?;
            if available < notional / leverage + qty * per_contract {
                return Err("INSUFFICIENT_MARGIN".into());
            }
        } else {
            let position = snap
                .positions
                .iter()
                .filter(|p| p.instrument_id == instrument)
                .try_fold(Decimal::ZERO, |sum, p| {
                    let normalized = super::reconcile::verified_venue_position_direction(
                        &p.position_side,
                        &p.position,
                    )?;
                    let amount = normalized
                        .filter(|(direction, _)| *direction == side_name)
                        .map_or(Decimal::ZERO, |(_, quantity)| quantity);
                    sum.checked_add(amount)
                        .ok_or_else(|| "POSITION_QUANTITY_OVERFLOW".to_owned())
                })?;
            if qty > position {
                return Err("REDUCE_WOULD_INCREASE_OR_REVERSE".into());
            }
            let inst = instrument.to_owned();
            let owned_instance = instance.to_owned();
            let owned = r
                .execution
                .store
                .active_lots(deadline(), inst)
                .await
                .map_err(err)?
                .into_iter()
                .filter(|l| {
                    l.instance_id.as_deref() == Some(&owned_instance) && l.side == side_name
                })
                .fold(Decimal::ZERO, |n, l| n + l.remaining_qty);
            if qty > owned {
                return Err("REDUCE_EXCEEDS_INSTANCE_OWNED_LOTS".into());
            }
        }
        let loss = if increase {
            (qty * per_contract * fx)
                .round_dp_with_strategy(9, RoundingStrategy::ToPositiveInfinity)
        } else {
            Decimal::ZERO
        };
        if increase {
            let request =
                Self::financial_admission_request(c, instance, &snap, loss, record_risk_state)?;
            Self::financial_admission(r, request, until).await?;
        }
        if increase && qty * per_contract > dec(&c.limits.max_order_loss_usdt)? {
            return Err("MAX_ORDER_LOSS_EXCEEDED".into());
        }
        let instance_id = instance.to_owned();
        let instances = r
            .execution
            .store
            .strategy_instances(deadline())
            .await
            .map_err(err)?;
        if instance != "manual" {
            let i = instances
                .iter()
                .find(|i| i.instance_id == instance)
                .ok_or("STRATEGY_INSTANCE_NOT_FOUND")?;
            if increase && loss > i.budget {
                return Err("STRATEGY_BUDGET_EXCEEDED".into());
            }
        }
        if increase && r.private_ws.status().await.connection_generation != private_generation {
            return Err(PlanningError::Source(
                PlanningSourceFailure::PrivateGenerationChanged,
            ));
        }
        let fresh = self
            .market_at_execution_boundary(instrument, "plan_final", until)
            .await?;
        if fresh.generation != market.generation
            || fresh.market.reference_generation != rules.reference_generation
        {
            return Err(PlanningError::Source(
                PlanningSourceFailure::PublicGenerationChanged,
            ));
        }
        if !crate::config::evidence_fresh(received, now(), crate::config::ACCOUNT_MAX_AGE_MS) {
            return Err(PlanningError::Source(
                PlanningSourceFailure::AccountEvidenceExpired,
            ));
        }
        if Instant::now() >= until {
            return Err("COMMAND_EXPIRED".into());
        }
        let binding_id = instance_id.clone();
        let definition = {
            let (owner, account) = r.execution.store.scope();

            owner
                .plan_definition(until, account.to_owned(), binding_id, record_risk_state)
                .await
                .map_err(err)?
        };
        Ok(IntentPlan {
            strategy_definition_id: definition.definition_id,
            strategy_definition_version: definition.version,
            strategy_parameters_digest: definition.parameters_digest,
            operation: format!("{operation:?}").to_lowercase(),
            side: if buy { "buy" } else { "sell" }.into(),
            quantity: qty,
            limit_price: price,
            stop_price: stop,
            strategy_instance: instance_id,
            planned_loss_usd: loss,
            source_generation: market.generation as i64,
            position_side: side_name.into(),
            private_source_generation: private_generation as i64,
            contract_value: ct,
            inverse: false,
            settlement_currency: "USDT".into(),
        })
    }
    async fn financial_admission(
        r: &AccountResources,
        request: okx_trade_execution::FinancialAdmissionRequest,
        until: Instant,
    ) -> Result<(), PlanningError> {
        let until = until.min(deadline());
        // A named strategy needs both the account NAV and its matching
        // strategy projection. Do not inspect a source turn halfway through
        // those original SQL commits. Release the existing capture permit
        // before any outer planning retry or exchange operation.
        let _capture = if request.record_risk_state && request.strategy_instance != "manual" {
            Some(
                crate::source_capture::capture_source_permit_until(
                    &r.execution.source_capture_serial,
                    until,
                )
                .await
                .map_err(err)?,
            )
        } else {
            None
        };
        let decision = {
            let (owner, account) = r.execution.store.scope();

            owner
                .check_financial_admission(until, account.to_owned(), request)
                .await
                .map_err(financial_admission_error)?
        };
        if let Some(reason) = decision {
            return Err(reason.into());
        }
        Ok(())
    }
    pub(super) fn financial_admission_request(
        control: &AccountControl,
        instance: &str,
        snapshot: &okx_observation::AccountSnapshot,
        candidate: Decimal,
        record_risk_state: bool,
    ) -> Result<okx_trade_execution::FinancialAdmissionRequest, PlanningError> {
        let rate = dec(&Self::usd_conversion(snapshot)?.usd_per_usdt)?;
        let daily = dec(control
            .limits
            .max_daily_realized_loss_usdt
            .as_deref()
            .ok_or("DAILY_LOSS_LIMIT_UNCONFIGURED")?)?
            * rate;
        let drawdown = dec(control
            .limits
            .max_drawdown_ratio
            .as_deref()
            .ok_or("DRAWDOWN_LIMIT_UNCONFIGURED")?)?;
        let strategy_limits = if instance == "manual" {
            None
        } else {
            match control
                .strategies
                .iter()
                .find(|strategy| strategy.id == instance)
            {
                Some(strategy) if strategy.enabled => {
                    let usd = |amount: &str| {
                        dec(amount)?
                            .checked_mul(rate)
                            .ok_or_else(|| "MONEY_OVERFLOW".to_owned())
                    };
                    Some(okx_trade_execution::StrategyFinancialAdmissionLimits {
                        daily_loss_limit_usd: usd(strategy
                            .max_daily_realized_loss_usdt
                            .as_deref()
                            .ok_or("STRATEGY_DAILY_LOSS_LIMIT_UNCONFIGURED")?)?,
                        max_drawdown_ratio: dec(strategy
                            .max_drawdown_ratio
                            .as_deref()
                            .ok_or("STRATEGY_DRAWDOWN_LIMIT_UNCONFIGURED")?)?,
                        max_modelled_loss_usd: usd(&strategy.max_modelled_loss_usdt)?,
                        allocated_capital_usd: usd(&strategy.allocated_capital_usdt)?,
                    })
                }
                _ if record_risk_state => {
                    return Err("STRATEGY_RISK_LIMITS_UNCONFIGURED".into());
                }
                _ => None,
            }
        };
        Ok(okx_trade_execution::FinancialAdmissionRequest {
            daily_loss_limit_usd: daily,
            max_drawdown_ratio: drawdown,
            candidate_loss_usd: candidate,
            strategy_instance: instance.to_owned(),
            strategy_limits,
            record_risk_state,
        })
    }

    pub(super) fn usd_conversion(
        snapshot: &okx_observation::AccountSnapshot,
    ) -> Result<UsdConversion, String> {
        let usdt = snapshot
            .balance
            .details
            .iter()
            .find(|d| d.currency == "USDT")
            .ok_or("USD_CONVERSION_SOURCE_UNAVAILABLE")?;
        let equity = dec(&usdt.equity)?;
        let usd = dec(usdt
            .equity_usd
            .as_deref()
            .ok_or("USD_CONVERSION_SOURCE_UNAVAILABLE")?)?;
        if equity <= Decimal::ZERO || usd <= Decimal::ZERO {
            return Err("USD_CONVERSION_SOURCE_INVALID".into());
        }
        let rate = (usd / equity).round_dp_with_strategy(9, RoundingStrategy::ToPositiveInfinity);
        Ok(UsdConversion {
            usd_per_usdt: exact(rate),
            source_digest: digest(&(
                snapshot.account_uid_fingerprint.clone(),
                snapshot.account_generation.clone(),
                usdt,
            ))?,
            observed_at_ms: jiff::Timestamp::from_str(&snapshot.source_received_at)
                .map_err(err)?
                .as_millisecond() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn planning_retry_categories_preserve_codes_and_reject_unrelated_text() {
        use super::{PlanningError, PlanningSourceFailure as Source, financial_admission_error};
        let causes = [
            (
                Source::AccountGenerationUnverified,
                "ACCOUNT_SOURCE_GENERATION_UNVERIFIED",
            ),
            (
                Source::AccountEvidenceExpired,
                "ACCOUNT_EVIDENCE_EXPIRED_DURING_PLAN",
            ),
            (
                Source::FinancialIncompleteOrStale,
                "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE",
            ),
            (Source::InstanceNavIncomplete, "INSTANCE_NAV_INCOMPLETE"),
            (
                Source::PrivateGenerationChanged,
                "PRIVATE_SOURCE_GENERATION_CHANGED",
            ),
            (
                Source::PublicGenerationChanged,
                "PUBLIC_SOURCE_GENERATION_CHANGED",
            ),
        ];
        for (cause, code) in causes {
            let error = PlanningError::Source(cause);
            assert!(error.retryable_source());
            assert_eq!(error.into_reason(), code);
            for unrelated in [code.to_owned(), format!("unrelated: {code}")] {
                let error = PlanningError::from(unrelated.clone());
                assert!(!error.retryable_source());
                assert_eq!(error.into_reason(), unrelated);
            }
        }
        let error = financial_admission_error(okx_trade_execution::StoreError::Invalid(
            "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE",
        ));
        assert!(error.retryable_source());
        assert_eq!(error.into_reason(), "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE");
        let error = financial_admission_error(okx_trade_execution::StoreError::Invalid(
            "INSTANCE_NAV_INCOMPLETE",
        ));
        assert!(error.retryable_source());
        assert_eq!(error.into_reason(), "INSTANCE_NAV_INCOMPLETE");
        for reason in [
            "unrelated: FINANCIAL_SOURCE_INCOMPLETE_OR_STALE",
            "unrelated: INSTANCE_NAV_INCOMPLETE",
            "STRATEGY_RISK_NAV_PROJECTION_CONFLICT",
            "STRATEGY_RISK_LIMITS_UNCONFIGURED",
        ] {
            let error = financial_admission_error(okx_trade_execution::StoreError::Invalid(reason));
            assert!(!error.retryable_source());
            assert_eq!(error.into_reason(), reason);
        }
    }

    #[test]
    fn exposure_count_never_guesses_flat_on_malformed_size() {
        assert_eq!(
            visible_nonzero_position_count(["0", "0.00", "0.01", "-2"]).unwrap(),
            2
        );
        assert!(visible_nonzero_position_count(["", "0"]).is_err());
        assert!(visible_nonzero_position_count(["NaN"]).is_err());
    }

    use super::*;

    #[test]
    fn e1_changed_venue_rules_never_reuse_original_entry_plan() {
        let spec = okx_observation::InstrumentSpec {
            instrument_id: "BTC-USDT-SWAP".into(),
            instrument_type: okx_observation::InstrumentType::Swap,
            instrument_family: None,
            underlying: None,
            state: "live".into(),
            rule_type: None,
            funding_requirement: okx_observation::FundingRequirement::Unknown,
            base_currency: Some("BTC".into()),
            quote_currency: Some("USDT".into()),
            settle_currency: Some("USDT".into()),
            tick_size: "0.1".into(),
            lot_size: "0.01".into(),
            min_size: "0.01".into(),
            max_limit_size: Some("10".into()),
            max_market_size: None,
            max_limit_amount: None,
            max_market_amount: None,
            max_stop_size: None,
            contract_type: Some("linear".into()),
            contract_value: Some("0.01".into()),
            contract_value_currency: Some("BTC".into()),
            fee_group_id: None,
            max_leverage: None,
            list_time_ms: None,
            expiry_time_ms: None,
            initial_price_limit_pct: None,
            floating_price_limit_pct: None,
            maximum_price_limit_pct: None,
            upcoming_rule_changes: Vec::new(),
        };
        let mut rules = okx_observation::InstrumentRulesSnapshot {
            reference_generation: "reference-a".into(),
            source_received_at: "2026-10-30T00:00:00Z".into(),
            instrument: spec,
        };
        let mut plan = IntentPlan {
            contract_value: dec("0.01").unwrap(),
            quantity: dec("0.02").unwrap(),
            limit_price: dec("50000.1").unwrap(),
            ..Default::default()
        };
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_ok());
        rules.instrument.contract_value_currency = Some("USDT".into());
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_err());
        rules.instrument.contract_value_currency = Some("BTC".into());
        rules.instrument.lot_size = "0.03".into();
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_err());
        rules.instrument.lot_size = "0.01".into();
        rules.instrument.tick_size = "0.2".into();
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_err());
        rules.instrument.tick_size = "0.1".into();
        rules.instrument.min_size = "0.03".into();
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_err());
        rules.instrument.min_size = "0.01".into();
        rules.instrument.max_limit_size = Some("0.01".into());
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_err());
        rules.instrument.max_limit_size = Some("10".into());
        plan.quantity = dec("0.01").unwrap();
        assert!(verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan).is_ok());
    }

    // T09-SPEC Native plan gate prerequisite: a second linear-USDT symbol
    // with a different contract multiplier, tick and minimum/lot grid must
    // work through the existing plan-vs-venue check. This alone grants no
    // Worker risk admission or live exchange permission.
    #[test]
    fn b_second_linear_contract_spec_uses_existing_precision_gate() {
        let second = okx_observation::InstrumentSpec {
            instrument_id: "DOGE-USDT-SWAP".into(),
            instrument_type: okx_observation::InstrumentType::Swap,
            instrument_family: None,
            underlying: None,
            state: "live".into(),
            rule_type: None,
            funding_requirement: okx_observation::FundingRequirement::Unknown,
            base_currency: Some("DOGE".into()),
            quote_currency: Some("USDT".into()),
            settle_currency: Some("USDT".into()),
            tick_size: "0.00005".into(),
            lot_size: "0.05".into(),
            min_size: "0.10".into(),
            max_limit_size: Some("1.00".into()),
            max_market_size: None,
            max_limit_amount: None,
            max_market_amount: None,
            max_stop_size: None,
            contract_type: Some("linear".into()),
            contract_value: Some("1000".into()),
            contract_value_currency: Some("DOGE".into()),
            fee_group_id: None,
            max_leverage: None,
            list_time_ms: None,
            expiry_time_ms: None,
            initial_price_limit_pct: None,
            floating_price_limit_pct: None,
            maximum_price_limit_pct: None,
            upcoming_rule_changes: Vec::new(),
        };
        let mut rules = okx_observation::InstrumentRulesSnapshot {
            reference_generation: "doge-generation".into(),
            source_received_at: "2026-11-04T00:00:00Z".into(),
            instrument: second,
        };
        let mut plan = IntentPlan {
            contract_value: dec("1000").unwrap(),
            quantity: dec("0.10").unwrap(),
            limit_price: dec("0.04005").unwrap(),
            ..Default::default()
        };
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Ok(())
        );
        assert_eq!(
            plan.quantity * plan.contract_value * plan.limit_price,
            dec("4.005").unwrap(),
            "independent second-spec contract multiplier golden"
        );
        plan.quantity = dec("0.11").unwrap();
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Err("ENTRY_VENUE_RULES_OR_PRECISION_CHANGED".into())
        );
        plan.quantity = dec("0.05").unwrap();
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Err("ENTRY_VENUE_RULES_OR_PRECISION_CHANGED".into())
        );
        plan.quantity = dec("0.10").unwrap();
        plan.limit_price = dec("0.04001").unwrap();
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Err("ENTRY_VENUE_RULES_OR_PRECISION_CHANGED".into())
        );
        plan.limit_price = dec("0.04005").unwrap();
        plan.contract_value = dec("10").unwrap();
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Err("ENTRY_VENUE_RULES_OR_PRECISION_CHANGED".into())
        );
        plan.contract_value = dec("1000").unwrap();
        rules.instrument.contract_value_currency = Some("BTC".into());
        assert_eq!(
            verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan),
            Err("ENTRY_CONTRACT_UNIT_UNVERIFIED".into())
        );
        rules.instrument.contract_value_currency = Some("DOGE".into());
        assert_eq!(
            verify_entry_rules_match(&rules, "BTC-USDT-SWAP", &plan),
            Err("ENTRY_INSTRUMENT_SOURCE_CHANGED".into())
        );
        assert!(verify_entry_rules_match(&rules, "DOGE-USDT-SWAP", &plan).is_ok());
    }

    #[test]
    fn e1_linear_swap_contract_value_unit_is_not_guessed_from_empty_base_fields() {
        assert_eq!(
            verify_linear_usdt_entry_units("DOGE-USDT-SWAP", Some("DOGE")),
            Ok(())
        );
        assert_eq!(
            verify_linear_usdt_entry_units("BTC-USDT-SWAP", Some("USDT")),
            Err("ENTRY_CONTRACT_UNIT_UNVERIFIED")
        );
        assert_eq!(
            verify_linear_usdt_entry_units("BTC-USDT-SWAP", None),
            Err("ENTRY_CONTRACT_UNIT_UNVERIFIED")
        );
        assert_eq!(
            verify_linear_usdt_entry_units("BTC-USD-SWAP", Some("BTC")),
            Err("ENTRY_CONTRACT_UNIT_UNVERIFIED")
        );
        assert_eq!(
            verify_linear_usdt_entry_units("DOGE-USDT-SWAP", Some("BTC")),
            Err("ENTRY_CONTRACT_UNIT_UNVERIFIED")
        );
        // Unit verification is independent of the product's live expiry.
        assert_eq!(
            verify_linear_usdt_entry_units("BTC-USDT-261225", Some("BTC")),
            Ok(())
        );
    }

    #[test]
    fn manual_uses_account_capital_but_independent_strategies_require_own_nav() {
        assert!(!requires_independent_strategy_nav("manual"));
        assert!(requires_independent_strategy_nav("ema_cross"));
        assert!(requires_independent_strategy_nav("manual-copy"));
        // Unknown strategy capital is never accepted for a real increase.
        assert_eq!(
            instance_nav_gate(false, true),
            Err("INSTANCE_NAV_INCOMPLETE")
        );
    }

    #[test]
    fn missing_instance_nav_allows_only_non_authorizing_preview_projection() {
        assert_eq!(instance_nav_gate(false, false), Ok(false));
        assert_eq!(
            instance_nav_gate(false, true),
            Err("INSTANCE_NAV_INCOMPLETE")
        );
        assert_eq!(instance_nav_gate(true, false), Ok(true));
        assert_eq!(instance_nav_gate(true, true), Ok(true));
    }

    fn d(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    #[test]
    fn auto_fok_buy_rounds_inside_slippage() {
        let price =
            quantize_executable_price(d("100.01"), None, 5, d("0.01"), true, "fok").unwrap();
        assert_eq!(price, d("100.06"));
        assert!(price <= d("100.01") * d("1.0005"));
    }

    #[test]
    fn auto_fok_sell_rounds_inside_slippage() {
        let price =
            quantize_executable_price(d("100.01"), None, 5, d("0.01"), false, "fok").unwrap();
        assert_eq!(price, d("99.96"));
        assert!(price >= d("100.01") * d("0.9995"));
    }

    #[test]
    fn exact_tick_bound_unchanged() {
        assert_eq!(
            quantize_executable_price(d("100"), None, 10, d("0.1"), true, "ioc").unwrap(),
            d("100.1")
        );
    }

    #[test]
    fn coarse_tick_no_marketable_price() {
        let result = quantize_executable_price(d("100.01"), None, 0, d("1"), true, "fok");
        assert_eq!(result.unwrap_err(), "NO_EXECUTABLE_PRICE_WITHIN_SLIPPAGE");
    }

    #[test]
    fn explicit_limit_never_worsened() {
        let price =
            quantize_executable_price(d("100.01"), Some(d("100.065")), 10, d("0.01"), true, "fok")
                .unwrap();
        assert_eq!(price, d("100.06"));
        assert!(price <= d("100.065"));
    }

    #[test]
    fn close_price_respects_limit() {
        // Closing a long sells; its lower limit must remain intact after rounding.
        let price = quantize_executable_price(
            d("100.01"),
            Some(d("99.959995")),
            5,
            d("0.01"),
            false,
            "ioc",
        )
        .unwrap();
        assert_eq!(price, d("99.96"));
        assert!(price >= d("99.959995"));
    }

    #[test]
    fn post_only_does_not_cross() {
        let result = quantize_executable_price(
            d("100.01"),
            Some(d("100.015")),
            10,
            d("0.01"),
            true,
            "post_only",
        );
        assert_eq!(result.unwrap_err(), "POST_ONLY_WOULD_CROSS");
    }
}
