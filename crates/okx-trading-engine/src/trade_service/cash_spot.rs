//! Cash SPOT purchase planning. Shared order terms, one TradeService and no send grant.
use super::{
    TradeService, dec, err, exact, now,
    order_terms::{enforced_entry_ceiling, quantize_executable_price, verified_entry_fee_rate},
};
use crate::accounts::AccountResources;
use jiff::Timestamp;
use okx_api::{ApiOrderSide, ApiOrderType, CashPlaceOrderTerms};
use okx_ipc_contracts::{
    account_governance::AccountControl,
    trading::{OrderConstraints, Protection, Sizing},
};
use okx_trade_execution::{
    CashSpotIntentPlan, CashSpotPlanSources, CashSpotSaleIntentPlan, IntentState,
    finance::{
        CashSpotSellInput, CashSpotStopClaim, CashSpotStopLimits, cash_spot_sell_quantity,
        cash_spot_stop_client_id,
    },
    risk::{CashSpotBuyPlan, CashSpotOrderType},
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Serialize;
use std::time::Instant;

// Remove this explicit acceptance fence only when native owned-sale and
// protection/recovery have passed the original end-to-end contract.
pub(super) const CASH_EXECUTION_ACCEPTED: bool = false;

/// Only selects a candidate address; the exact public instrument response
/// must still prove SPOT, base asset and quote asset.
pub(super) fn cash_pair_address(instrument: &str) -> bool {
    okx_trade_execution::finance::CashSpotPair::parse(instrument).is_some()
}

struct CashBuyTerms {
    budget_usd: Decimal,
    order_type: CashSpotOrderType,
    limit_price: Option<Decimal>,
    max_entry_usd: Option<Decimal>,
    max_slippage_bps: u32,
}

impl CashBuyTerms {
    fn parse(sizing: &Sizing, order: &OrderConstraints) -> Result<Self, String> {
        let Sizing::EntryBudgetUsd { entry_budget_usd } = sizing else {
            return Err("SPOT_PREVIEW_REQUIRES_ENTRY_BUDGET_USD".into());
        };
        Ok(Self {
            budget_usd: dec(entry_budget_usd)?,
            order_type: CashSpotOrderType::parse(&order.order_type).map_err(err)?,
            limit_price: order.limit_price.as_deref().map(dec).transpose()?,
            max_entry_usd: order.max_entry_usd.as_deref().map(dec).transpose()?,
            max_slippage_bps: order.max_slippage_bps,
        })
    }
}

/// Observational phases in the existing request tracing span. A phase log
/// cannot grant permission or become an authoritative financial receipt.
#[derive(Debug, Clone, Copy)]
enum PreviewStage {
    Policy,
    Terms,
    Market,
    OwnFunds,
    Fee,
    Freshness,
    PeerDebits,
    Sizing,
    Protection,
}

struct PreviewTrace {
    stage: PreviewStage,
    started: Instant,
    phase_started: Instant,
}

impl PreviewTrace {
    fn new() -> Self {
        let started = Instant::now();
        Self {
            stage: PreviewStage::Policy,
            started,
            phase_started: started,
        }
    }

    fn advance(&mut self, next: PreviewStage) {
        tracing::debug!(
            owner = "trade.spot.preview",
            stage = ?self.stage,
            elapsed_ms = self.phase_started.elapsed().as_millis() as u64,
            outcome = "passed",
        );
        self.stage = next;
        self.phase_started = Instant::now();
    }

    fn finish(&self, result: &Result<CashSpotPreview, String>) {
        let phase_ms = self.phase_started.elapsed().as_millis() as u64;
        let total_ms = self.started.elapsed().as_millis() as u64;
        match result {
            Ok(_) => tracing::info!(
                owner = "trade.spot.preview",
                stage = ?self.stage,
                phase_ms,
                total_ms,
                outcome = "preview_only",
                ready_for_post = false,
            ),
            Err(reason) => tracing::warn!(
                owner = "trade.spot.preview",
                stage = ?self.stage,
                phase_ms,
                total_ms,
                reason_code = %crate::diagnostics::safe_code(reason, "SPOT_PREVIEW_FAILED"),
                ready_for_post = false,
                side_effects = "none",
            ),
        }
    }
}

#[derive(Serialize)]
struct SourceAges {
    reference_ms: i64,
    quote_receipt_ms: i64,
    quote_exchange_ms: i64,
    funds_ms: i64,
    fee_receipt_ms: i64,
    fee_exchange_ms: i64,
}

impl SourceAges {
    fn check(sources: &CashSpotPlanSources, at: i64) -> Result<Self, String> {
        let account_max = crate::config::ACCOUNT_MAX_AGE_MS;
        let quote_max = crate::config::QUOTE_MAX_AGE_MS as i64;
        Ok(Self {
            reference_ms: source_age(
                sources.reference_received_at_ms,
                at,
                account_max,
                "SPOT_REFERENCE_STALE",
            )?,
            quote_receipt_ms: source_age(
                sources.quote_received_at_ms,
                at,
                quote_max,
                "SPOT_QUOTE_RECEIPT_STALE",
            )?,
            quote_exchange_ms: source_age(
                sources.quote_exchange_at_ms,
                at,
                quote_max,
                "SPOT_QUOTE_EXCHANGE_STALE",
            )?,
            funds_ms: source_age(
                sources.funds_received_at_ms,
                at,
                account_max,
                "SPOT_OWN_FUNDS_STALE",
            )?,
            fee_receipt_ms: source_age(
                sources.fee_received_at_ms,
                at,
                account_max,
                "ENTRY_FEE_SOURCE_STALE",
            )?,
            fee_exchange_ms: source_age(
                sources.fee_exchange_at_ms,
                at,
                account_max,
                "ENTRY_FEE_EXCHANGE_TIME_STALE",
            )?,
        })
    }
}

fn source_age(at: i64, now: i64, max_age: i64, reason: &'static str) -> Result<i64, String> {
    if at <= 0 || !crate::config::evidence_fresh(at, now, max_age) {
        return Err(reason.into());
    }
    Ok(now - at)
}

/// The signed venue observations for sizing or rechecking a fixed order.
struct CashSpotObservation {
    quote_currency: String,
    available_quote: Decimal,
    usd_per_quote: Decimal,
    fee_rate: Decimal,
    fee_currency: okx_trade_execution::risk::SpotBuyFeeCurrency,
    tick: Decimal,
    lot: Decimal,
    min_base: Decimal,
    max_base: Decimal,
    max_notional_usd: Decimal,
    max_stop_size: Option<String>,
    max_market_size: Option<String>,
    max_market_amount: Option<String>,
    last: String,
    best_ask: String,
    best_ask_size: String,
    best_bid: String,
    quote_exchange_timestamp_ms: String,
    sources: CashSpotPlanSources,
}

impl CashSpotObservation {
    fn sell_input(
        &self,
        owned: Decimal,
        requested: Decimal,
        max_base: Decimal,
    ) -> CashSpotSellInput {
        CashSpotSellInput {
            requested_base_debit: if requested == Decimal::ZERO {
                owned
            } else {
                requested
            },
            owned_base: owned,
            available_base: self.available_quote,
            peer_base_debit: Decimal::ZERO,
            lot_size: self.lot,
            min_base: self.min_base,
            max_base,
            fee_rate: self.fee_rate,
            // Reserve the worst-case base fee; actual fees are signed fills/bills.
            fee_in_base: true,
        }
    }

    fn stop_limits(&self, trigger: Decimal) -> Result<CashSpotStopLimits, String> {
        if self.quote_currency != "USDT" {
            return Err("SPOT_STOP_USDT_REQUIRED".into());
        }
        let last = dec(&self.last)?;
        let ask = dec(&self.best_ask)?;
        let bid = dec(&self.best_bid)?;
        if trigger <= Decimal::ZERO
            || last <= trigger
            || ask <= Decimal::ZERO
            || bid <= Decimal::ZERO
            || bid > ask
        {
            return Err("SPOT_STOP_TRIGGER_OR_MARKET_UNVERIFIED".into());
        }
        Ok(CashSpotStopLimits {
            max_stop_usdt: dec(self
                .max_stop_size
                .as_deref()
                .ok_or("SPOT_STOP_MAX_STOP_MISSING")?)?,
            max_market_usdt: dec(self
                .max_market_size
                .as_deref()
                .ok_or("SPOT_STOP_MAX_MARKET_MISSING")?)?,
            max_market_usd: dec(self
                .max_market_amount
                .as_deref()
                .ok_or("SPOT_STOP_MAX_USD_MISSING")?)?,
            observed_base_usdt: ask.max(last),
            observed_base_usd: self.usd_per_quote,
            tick_size: self.tick,
        })
    }

    fn buy_input(
        &self,
        budget_usd: Decimal,
        limit_price: Decimal,
    ) -> Result<okx_trade_execution::risk::CashSpotBuyInput, String> {
        let quote_budget = budget_usd
            .checked_div(self.usd_per_quote)
            .ok_or("SPOT_BUY_FX_RANGE")?
            .round_dp_with_strategy(9, RoundingStrategy::ToZero);
        Ok(okx_trade_execution::risk::CashSpotBuyInput {
            quote_budget,
            available_quote: self.available_quote,
            limit_price,
            tick_size: self.tick,
            lot_size: self.lot,
            min_base: self.min_base,
            max_base: self.max_base,
            max_notional_usd: self.max_notional_usd,
            usd_per_quote: self.usd_per_quote,
            fee_rate: self.fee_rate,
            fee_currency: self.fee_currency,
        })
    }
}

#[derive(Serialize)]
pub(super) struct CashSpotPreview {
    pub(super) intent_plan: CashSpotIntentPlan,
    calculation_digest: String,
    venue_order_terms: CashPlaceOrderTerms,
    policy_revision: u64,
    requested_budget_usd: String,
    effective_budget_usd: String,
    available_quote: String,
    observed_usd_per_quote: String,
    fee_rate: String,
    fee_currency: okx_trade_execution::risk::SpotBuyFeeCurrency,
    best_ask: String,
    best_ask_size: String,
    quote_exchange_timestamp_ms: String,
    source_ages: SourceAges,
    reservation_estimate: okx_trade_execution::risk::CashSpotReservationEstimate,
    native_risk_currency: &'static str,
    local_peer_holds: okx_trade_execution::CashSpotPeerDebits,
    admission: &'static str,
    ready_for_post: bool,
    side_effects: &'static str,
    protection_state: &'static str,
    liquidity_state: &'static str,
}

impl TradeService {
    /// The original preview route uses actual signed account/fee observations,
    /// the existing applied SQL policy and native public cash ticker.
    #[allow(clippy::too_many_arguments)] // The existing typed Preview fields.
    pub(super) async fn preview_cash_spot_buy(
        &self,
        resource: &AccountResources,
        control: &AccountControl,
        policy_revision: u64,
        instrument: &str,
        sizing: &Sizing,
        order: &OrderConstraints,
        protection: Option<&Protection>,
        until: Instant,
    ) -> Result<CashSpotPreview, String> {
        let mut trace = PreviewTrace::new();
        let result = self
            .preview_cash_spot_buy_inner(
                resource,
                control,
                policy_revision,
                instrument,
                sizing,
                order,
                protection,
                until,
                &mut trace,
            )
            .await;
        trace.finish(&result);
        result
    }

    /// Reobserve the exact fixed buy, rather than recalculate its quantity.
    /// The original financial owner independently validates this observation.
    pub(super) async fn reobserve_cash_buy(
        &self,
        resource: &AccountResources,
        plan: &CashSpotIntentPlan,
        until: Instant,
    ) -> Result<
        (
            okx_trade_execution::risk::CashSpotBuyInput,
            CashSpotPlanSources,
        ),
        String,
    > {
        let generation = resource.private_ws.status().await.connection_generation;
        if generation == 0 || !resource.source_identity_ready().await {
            return Err("SPOT_ACCOUNT_SOURCE_UNVERIFIED".into());
        }
        let mut trace = PreviewTrace::new();
        let observed = self
            .observe_cash_spot(
                resource,
                plan.purchase.instrument_id(),
                false,
                until,
                &mut trace,
            )
            .await?;
        if resource.private_ws.status().await.connection_generation != generation
            || !resource.source_identity_ready().await
        {
            return Err("SPOT_ACCOUNT_SOURCE_CHANGED".into());
        }
        // A fresh quote is also a fresh executable-price check. Preserve
        // the immutable price, user slippage and size; never amend an intent
        // to fit changed market conditions.
        let limit = plan.purchase.limit_price();
        let executable = quantize_executable_price(
            dec(&observed.best_ask)?,
            Some(limit),
            plan.max_slippage_bps,
            observed.tick,
            true,
            plan.purchase.order_type().as_str(),
        )?;
        if executable != limit {
            return Err("SPOT_RESERVE_INSTRUMENT_RULES_CHANGED".into());
        }
        let current = observed.buy_input(plan.effective_entry_cap_usd, limit)?;
        SourceAges::check(&observed.sources, now())?;
        Ok((current, observed.sources))
    }

    /// Observe the actual market, signed own funds and fee schedule once.
    /// No sizing, SQL reservation, or send authority is produced here.
    async fn observe_cash_spot(
        &self,
        resource: &AccountResources,
        instrument: &str,
        sell: bool,
        until: Instant,
        trace: &mut PreviewTrace,
    ) -> Result<CashSpotObservation, String> {
        trace.advance(PreviewStage::Market);
        let market = self
            .public_ws
            .spot_quote_until(instrument, until)
            .await
            .map_err(err)?;
        let spec = &market.reference.instrument;
        let base = spec
            .base_currency
            .as_deref()
            .ok_or("SPOT_BASE_CURRENCY_MISSING")?;
        let currency = spec
            .quote_currency
            .as_deref()
            .ok_or("SPOT_QUOTE_CURRENCY_MISSING")?;
        if spec.instrument_type != okx_observation::InstrumentType::Spot
            || spec.state != "live"
            || instrument != format!("{base}-{currency}")
            || spec.contract_value.is_some()
            || spec.contract_type.is_some()
        {
            return Err("SPOT_BUY_REFERENCE_INVALID".into());
        }
        let reference_at = market
            .reference
            .acquired_at_ms
            .parse::<i64>()
            .map_err(err)?;
        let rules = okx_observation::InstrumentRulesSnapshot {
            reference_generation: market.reference.reference_generation.clone(),
            source_received_at: Timestamp::from_millisecond(reference_at)
                .map_err(err)?
                .to_string(),
            instrument: spec.clone(),
        };
        trace.advance(PreviewStage::OwnFunds);
        let funds_currency = if sell { base } else { currency };
        let funds = resource
            .observer
            .spot_cash_funds_until(
                &resource.configuration.account_key.verified_uid,
                funds_currency,
                until,
            )
            .await
            .map_err(err)?;
        trace.advance(PreviewStage::Fee);
        let fees = resource
            .observer
            .fee_schedule_until(&rules, until)
            .await
            .map_err(err)?;
        trace.advance(PreviewStage::Freshness);
        let observed_at = now();
        let quote_at = market.acquired_at_ms.parse::<i64>().map_err(err)?;
        let exchange_at = market
            .ticker
            .exchange_timestamp_ms
            .parse::<i64>()
            .map_err(err)?;
        if Instant::now() >= until {
            return Err("SPOT_PREVIEW_DEADLINE_EXCEEDED".into());
        }
        if funds.quote_currency != funds_currency {
            return Err("SPOT_FUNDS_CURRENCY_MISMATCH".into());
        }
        let sources = CashSpotPlanSources {
            reference_generation: rules.reference_generation.clone(),
            fee_generation: fees.fee_generation.clone(),
            reference_received_at_ms: reference_at,
            quote_received_at_ms: quote_at,
            quote_exchange_at_ms: exchange_at,
            funds_received_at_ms: funds.observed_at_ms,
            fee_received_at_ms: fees
                .source_received_at
                .parse::<Timestamp>()
                .map_err(|_| "ENTRY_FEE_SOURCE_TIME_INVALID")?
                .as_millisecond(),
            fee_exchange_at_ms: fees
                .exchange_timestamp_ms
                .parse::<i64>()
                .map_err(|_| "ENTRY_FEE_EXCHANGE_TIME_INVALID")?,
            observed_at_ms: observed_at,
        };
        SourceAges::check(&sources, observed_at)?;
        let fee_rate =
            verified_entry_fee_rate(&fees, instrument, &rules.reference_generation, observed_at)?;
        Ok(CashSpotObservation {
            quote_currency: currency.to_owned(),
            available_quote: funds.available_quote,
            usd_per_quote: funds.usd_per_quote,
            fee_rate,
            fee_currency: funds.fee_currency,
            tick: dec(&spec.tick_size)?,
            lot: dec(&spec.lot_size)?,
            min_base: dec(&spec.min_size)?,
            max_base: dec(spec
                .max_limit_size
                .as_deref()
                .ok_or("SPOT_BUY_MAX_SIZE_MISSING")?)?,
            max_notional_usd: dec(spec
                .max_limit_amount
                .as_deref()
                .ok_or("SPOT_BUY_MAX_USD_AMOUNT_MISSING")?)?,
            max_stop_size: spec.max_stop_size.clone(),
            max_market_size: spec.max_market_size.clone(),
            max_market_amount: spec.max_market_amount.clone(),
            last: market.ticker.last,
            best_ask: market.ticker.best_ask,
            best_ask_size: market.ticker.best_ask_size,
            best_bid: market.ticker.best_bid,
            quote_exchange_timestamp_ms: market.ticker.exchange_timestamp_ms,
            sources,
        })
    }

    /// Use the same signed observer for base inventory, never derivative positions.
    async fn observe_cash_reduction(
        &self,
        resource: &AccountResources,
        original: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        until: Instant,
    ) -> Result<(CashSpotObservation, Decimal), String> {
        let generation = resource.private_ws.status().await.connection_generation;
        if generation == 0 || !resource.source_identity_ready().await {
            return Err("SPOT_ACCOUNT_SOURCE_UNVERIFIED".into());
        }
        let mut trace = PreviewTrace::new();
        let observed = self
            .observe_cash_spot(resource, &original.instrument_id, true, until, &mut trace)
            .await?;
        let lots = resource
            .execution
            .store
            .active_lots(until, original.instrument_id.clone())
            .await
            .map_err(err)?;
        let owned = okx_trade_execution::finance::cash_spot_owned_base(
            &original.instrument_id,
            &original.intent_id,
            &lots,
        )
        .map_err(err)?;
        if resource.private_ws.status().await.connection_generation != generation
            || !resource.source_identity_ready().await
        {
            return Err("SPOT_ACCOUNT_SOURCE_CHANGED".into());
        }
        SourceAges::check(&observed.sources, now())?;
        Ok((observed, owned))
    }

    pub(super) async fn observe_cash_sale(
        &self,
        resource: &AccountResources,
        original: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        requested: Decimal,
        until: Instant,
    ) -> Result<(CashSpotSellInput, CashSpotPlanSources, Decimal, Decimal), String> {
        let (observed, owned) = self
            .observe_cash_reduction(resource, original, until)
            .await?;
        let input = observed.sell_input(owned, requested, observed.max_base);
        let bid = dec(&observed.best_bid)?;
        let limit = quantize_executable_price(bid, None, 10, observed.tick, false, "ioc")?;
        let quote = cash_spot_sell_quantity(&input).map_err(err)?;
        let usd_notional = quote
            .order_base
            .checked_mul(observed.usd_per_quote)
            .ok_or("SPOT_SALE_NOTIONAL_RANGE")?;
        if usd_notional > observed.max_notional_usd {
            return Err("SPOT_SALE_MAX_NOTIONAL_EXCEEDED".into());
        }
        Ok((input, observed.sources, limit, observed.tick))
    }

    #[allow(clippy::too_many_arguments)] // Existing request and source scope; no second owner.
    async fn preview_cash_spot_buy_inner(
        &self,
        resource: &AccountResources,
        control: &AccountControl,
        policy_revision: u64,
        instrument: &str,
        sizing: &Sizing,
        order: &OrderConstraints,
        protection: Option<&Protection>,
        until: Instant,
        trace: &mut PreviewTrace,
    ) -> Result<CashSpotPreview, String> {
        if !control.access_enabled() {
            return Err("ACCOUNT_NEW_RISK_PAUSED".into());
        }
        if !control
            .limits
            .allowed_instruments
            .iter()
            .any(|id| id == instrument)
        {
            return Err("INSTRUMENT_NOT_ALLOWED".into());
        }
        trace.advance(PreviewStage::Terms);
        let terms = CashBuyTerms::parse(sizing, order)?;
        let requested = terms.budget_usd;
        if requested <= Decimal::ZERO {
            return Err("SPOT_BUY_BUDGET_INVALID".into());
        }
        let ceiling = enforced_entry_ceiling(
            true,
            control.environment == okx_ipc_contracts::account_governance::AccountEnvironment::Real,
            control
                .limits
                .max_entry_usd
                .as_deref()
                .map(dec)
                .transpose()?,
            terms.max_entry_usd,
        )?;
        let effective = ceiling.map_or(requested, |cap| cap.min(requested));
        let observed = self
            .observe_cash_spot(resource, instrument, false, until, trace)
            .await?;
        let mut sources = observed.sources.clone();
        let currency = observed.quote_currency.as_str();
        trace.advance(PreviewStage::PeerDebits);
        let peers = resource
            .execution
            .store
            .cash_spot_peer_debits(until, currency.to_owned(), sources.funds_received_at_ms)
            .await
            .map_err(err)?;
        let checked_at = now();
        if Instant::now() >= until {
            return Err("SPOT_PREVIEW_DEADLINE_EXCEEDED".into());
        }
        if checked_at < sources.observed_at_ms {
            return Err("SPOT_PREVIEW_CLOCK_REGRESSION".into());
        }
        SourceAges::check(&sources, checked_at)?;
        // Size against peer obligations, but preserve the actual observed
        // balance for the independent reservation calculation.
        trace.advance(PreviewStage::Sizing);
        let tick = observed.tick;
        let limit_price = quantize_executable_price(
            dec(&observed.best_ask)?,
            terms.limit_price,
            terms.max_slippage_bps,
            tick,
            true,
            terms.order_type.as_str(),
        )?;
        let current = observed.buy_input(effective, limit_price)?;
        let mut input = current.clone();
        input.available_quote = current
            .available_quote
            .checked_sub(peers.pending_quote_debit)
            .filter(|value| *value > Decimal::ZERO)
            .ok_or("SPOT_RESERVE_OWN_FUNDS_INSUFFICIENT")?;
        let plan = CashSpotBuyPlan::calculate(instrument, terms.order_type, &input).map_err(err)?;
        if plan.modeled_total_cost_usd() > effective {
            return Err("SPOT_BUY_ROUNDING_EXCEEDS_LIMIT".into());
        }
        trace.advance(PreviewStage::Protection);
        let stop = match protection {
            Some(Protection::Price { stop_price }) => dec(stop_price)?,
            Some(Protection::Distance { stop_distance_bps }) => {
                let fraction = Decimal::new(i64::from(*stop_distance_bps), 4);
                limit_price
                    .checked_mul(Decimal::ONE - fraction)
                    .ok_or("SPOT_PROTECTION_PRICE_RANGE")?
            }
            None => return Err("SPOT_PROTECTION_REQUIRED".into()),
        };
        let stop = stop
            .checked_div(tick)
            .and_then(|v| v.floor().checked_mul(tick))
            .ok_or("SPOT_PROTECTION_PRICE_RANGE")?;
        let reservation_estimate = plan
            .reservation_estimate(
                &current,
                peers.pending_quote_debit,
                stop,
                terms.max_slippage_bps,
                effective,
            )
            .map_err(err)?;
        let venue_order_terms = cash_buy_venue_terms(&plan)?;
        let calculation_digest = plan.calculation_digest().map_err(err)?;
        let definition = {
            let (owner, account) = resource.execution.store.scope();
            owner
                .plan_definition(until, account.to_owned(), "manual".into(), false)
                .await
                .map_err(err)?
        };
        let completed_at = now();
        if Instant::now() >= until {
            return Err("SPOT_PREVIEW_DEADLINE_EXCEEDED".into());
        }
        if completed_at < checked_at {
            return Err("SPOT_PREVIEW_CLOCK_REGRESSION".into());
        }
        sources.observed_at_ms = completed_at;
        let source_ages = SourceAges::check(&sources, completed_at)?;
        let intent_plan = CashSpotIntentPlan::manual_buy(
            plan,
            definition,
            stop,
            terms.max_slippage_bps,
            effective,
            sources,
        )
        .map_err(err)?;
        Ok(CashSpotPreview {
            calculation_digest,
            venue_order_terms,
            intent_plan,
            policy_revision,
            requested_budget_usd: exact(requested),
            effective_budget_usd: exact(effective),
            available_quote: exact(observed.available_quote),
            observed_usd_per_quote: exact(observed.usd_per_quote),
            fee_rate: exact(observed.fee_rate),
            fee_currency: observed.fee_currency,
            best_ask: observed.best_ask,
            best_ask_size: observed.best_ask_size,
            quote_exchange_timestamp_ms: observed.quote_exchange_timestamp_ms,
            source_ages,
            reservation_estimate,
            native_risk_currency: if currency == "USDT" {
                "USDT"
            } else {
                "usdt_conversion_required"
            },
            local_peer_holds: peers,
            admission: "preview_only",
            ready_for_post: false,
            side_effects: "none",
            protection_state: "modeled_not_verified",
            liquidity_state: "top_of_book_only",
        })
    }
}

/// Live order evidence is not a guarantee of trigger execution, funds at
/// the trigger or realized sale proceeds. Status reports the exact terms.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum CashSpotProtectionReadback {
    NotEvaluated,
    NotClaimed,
    Pending {
        reason_code: String,
    },
    TriggeredOrderVerified {
        bindings: Vec<okx_trade_execution::finance::CashSpotStopTrigger>,
        venue_orders: Vec<okx_api::TradeOrderDetails>,
        reason_code: &'static str,
    },
    TerminalWithoutChild {
        proof: okx_trade_execution::finance::CashSpotStopNoChild,
        reason_code: &'static str,
    },
    TriggeredSaleSettled {
        settlement: okx_trade_execution::finance::CashSpotStopSettlement,
        central_risk_release: &'static str,
    },
    LiveOrderVerified {
        receipt: okx_trade_execution::ProtectionReceipt,
        upper_base_debit: String,
        modeled_owned_remainder: String,
    },
}

/// A complete authenticated account census must prove the exact algo is
/// absent. Both terminal-without-child and terminal-child paths use it.
async fn verified_cash_stop_absence(
    resource: &AccountResources,
    algo_id: &str,
    client_id: &str,
    floor: i64,
    generation: u64,
    until: Instant,
) -> Result<okx_api::PendingAccountAlgoRiskInventory, String> {
    if generation == 0 || !resource.source_identity_ready().await {
        return Err("SPOT_STOP_ACCOUNT_SOURCE_UNVERIFIED".into());
    }
    let inventory = resource
        .observer
        .pending_account_algo_risk_until(until)
        .await
        .map_err(err)?;
    if !inventory.complete_within_bound
        || inventory.rows != inventory.samples.len()
        || inventory
            .samples
            .iter()
            .any(|row| row.algo_order_id == algo_id || row.client_order_id == client_id)
    {
        return Err("SPOT_STOP_TERMINAL_INVENTORY_UNPROVEN".into());
    }
    let at =
        i64::try_from(inventory.received_at_ms).map_err(|_| "SPOT_STOP_TERMINAL_INVENTORY_TIME")?;
    if at < floor
        || resource.private_ws.status().await.connection_generation != generation
        || !resource.source_identity_ready().await
        || Instant::now() >= until
        || !crate::config::evidence_fresh(at, now(), crate::config::ACCOUNT_MAX_AGE_MS)
    {
        return Err("SPOT_STOP_TERMINAL_SOURCE_CHANGED".into());
    }
    Ok(inventory)
}

impl TradeService {
    /// Every protection attempt uses the same account capacity, fresh
    /// observations, durable claim and signed TradeApi as the manual sale.
    /// A successor must name the exact predecessor observed at Status.
    async fn submit_cash_stop(
        &self,
        resource: &AccountResources,
        intent: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        until: Instant,
        predecessor: Option<&str>,
    ) -> Result<CashSpotStopClaim, String> {
        self.verify_runtime_finance_route(resource)?;
        if resource.configuration.account_key.environment
            != okx_ipc_contracts::accounts::Environment::Real
        {
            return Err("SPOT_MANUAL_REAL_STOP_REQUIRED".into());
        }
        let _capacity = resource
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        self.authority(resource, None).await?;
        let (owner, account) = resource.execution.store.scope();
        let latest = owner
            .cash_spot_stop_claim(until, account.to_owned(), intent.intent_id.clone())
            .await
            .map_err(err)?;
        let attempt = match latest {
            Some(claim) if predecessor == Some(claim.client_order_id.as_str()) => claim
                .attempt
                .checked_add(1)
                .ok_or("SPOT_STOP_ATTEMPT_RANGE")?,
            // A concurrent Status already advanced this attempt. Read the
            // current claim, never create a second successor from stale evidence.
            Some(claim) => return Ok(claim),
            None if predecessor.is_none() => 1,
            None => return Err("SPOT_STOP_PREDECESSOR_MISSING".into()),
        };
        let generation = resource.private_ws.status().await.connection_generation;
        let clock = resource
            .execution
            .clock
            .clock_evidence()
            .await
            .map_err(err)?;
        let (observed, owned) = self.observe_cash_reduction(resource, intent, until).await?;
        // Distinguish a known sub-minimum owned balance from a temporary
        // shortage of available funds or a failed source. No claim or POST
        // is possible for this residual, and it is not a flat position.
        if owned > Decimal::ZERO && owned < observed.min_base {
            return Err("SPOT_STOP_OWNED_BELOW_MINIMUM".into());
        }
        // Market-stop maximum is not the ordinary limit-order BASE maximum.
        let input = observed.sell_input(owned, owned, owned);
        let limits = observed.stop_limits(intent.plan.stop_price)?;
        let quote = cash_spot_sell_quantity(&input).map_err(err)?;
        limits.verify(intent.plan.stop_price, &quote).map_err(err)?;
        let client = cash_spot_stop_client_id(
            (owner.installation_id(), account),
            &intent.intent_id,
            &intent.plan_hash,
            attempt,
        )
        .map_err(err)?;
        let request = okx_api::CashStopOrderRequest::new(
            &intent.instrument_id,
            &client,
            quote.order_base,
            intent.plan.stop_price,
        )
        .map_err(err)?;
        let timing = clock
            .mutation_timing(
                until
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(crate::config::ACCOUNT_MAX_AGE_MS as u128) as u64,
            )
            .map_err(err)?;
        let rate = resource
            .execution
            .trade
            .admit_cash_stop_order(&request)
            .map_err(err)?;
        let sources = observed.sources;
        SourceAges::check(&sources, now())?;
        if generation == 0
            || resource.private_ws.status().await.connection_generation != generation
            || !resource.source_identity_ready().await
            || Instant::now() >= until
        {
            return Err("SPOT_STOP_ACCOUNT_SOURCE_CHANGED".into());
        }
        let Some(claim) = owner
            .claim_cash_spot_stop(
                until,
                account.to_owned(),
                intent.intent_id.clone(),
                attempt,
                input,
                limits,
                sources,
            )
            .await
            .map_err(err)?
        else {
            // Another caller already owns the claim. Read it, never POST.
            return owner
                .cash_spot_stop_claim(until, account.to_owned(), intent.intent_id.clone())
                .await
                .map_err(err)?
                .ok_or("SPOT_STOP_CLAIM_MISSING".into());
        };
        if claim.attempt != attempt
            || claim.client_order_id != client
            || claim.quote != quote
            || claim.trigger_price != intent.plan.stop_price
        {
            return Err("SPOT_STOP_CLAIM_CONFLICT_NO_RESUBMIT".into());
        }
        if resource.private_ws.status().await.connection_generation != generation
            || !resource.source_identity_ready().await
            || Instant::now() >= until
            || SourceAges::check(&claim.sources, now()).is_err()
        {
            return Err("SPOT_STOP_POST_SOURCE_CHANGED_NO_RESUBMIT".into());
        }
        let reply = tokio::time::timeout_at(
            until.into(),
            resource
                .execution
                .trade
                .place_cash_stop_order_after_admission(&request, &timing, &rate),
        )
        .await
        .map_err(|_| "SPOT_STOP_OUTCOME_UNKNOWN_NO_RESUBMIT")?
        .map_err(|_| "SPOT_STOP_OUTCOME_UNKNOWN_NO_RESUBMIT")?;
        verify_cash_stop_ack(&request, &reply)?;
        Ok(claim)
    }

    /// Close holds the account mutation lease. Use the existing single-send
    /// protection cancellation, then read independent exchange evidence.
    /// The ACK alone never releases BASE or authorizes an ordinary sale.
    pub(super) async fn clear_cash_stop_for_close(
        &self,
        resource: &AccountResources,
        intent: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        until: Instant,
    ) -> Result<bool, String> {
        use super::protection_cleanup::{
            ProtectionCleanupStep, protection_cleanup_step, send_protection_cleanup_after_admission,
        };
        let generation = resource.private_ws.status().await.connection_generation;
        if generation == 0 || !resource.source_identity_ready().await {
            return Err("SPOT_STOP_ACCOUNT_SOURCE_UNVERIFIED".into());
        }
        let mut readback = self.recover_cash_stop(resource, intent, until).await;
        if let CashSpotProtectionReadback::LiveOrderVerified { receipt, .. } = &readback {
            let request = okx_api::CancelAlgoOrderRequest {
                instrument_id: intent.instrument_id.clone(),
                algo_order_id: receipt.algo_id.clone(),
            };
            let key = format!("cash-stop-cancel:{}", receipt.algo_id);
            let hash = super::digest(&(&intent.intent_id, &intent.plan_hash, &request))?;
            let timing = resource
                .execution
                .clock
                .clock_evidence()
                .await
                .map_err(err)?
                .mutation_timing(
                    until
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(crate::config::ACCOUNT_MAX_AGE_MS as u128) as u64,
                )
                .map_err(err)?;
            let rate = resource
                .execution
                .trade
                .admit_cancel_algo_order(&request)
                .map_err(err)?;
            if resource.private_ws.status().await.connection_generation != generation
                || !resource.source_identity_ready().await
                || Instant::now() >= until
                || !crate::config::evidence_fresh(
                    receipt.verified_at,
                    now(),
                    crate::config::ACCOUNT_MAX_AGE_MS,
                )
            {
                return Err("SPOT_STOP_CANCEL_SOURCE_CHANGED".into());
            }
            match protection_cleanup_step(&resource.execution.store, &key, &hash, until).await? {
                ProtectionCleanupStep::SendOnce => {
                    if resource.private_ws.status().await.connection_generation != generation
                        || !resource.source_identity_ready().await
                        || Instant::now() >= until
                    {
                        return Err("SPOT_STOP_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
                    }
                    let outcome = tokio::time::timeout_at(
                        until.into(),
                        send_protection_cleanup_after_admission(
                            &resource.execution.trade,
                            &request,
                            &timing,
                            &rate,
                        ),
                    )
                    .await;
                    if !matches!(outcome, Ok(Ok(()))) {
                        tracing::warn!(
                            owner = "trade.spot.close",
                            reason_code = "SPOT_STOP_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT",
                        );
                    }
                }
                ProtectionCleanupStep::Inspect | ProtectionCleanupStep::Confirmed => {}
            }
            readback = self.recover_cash_stop(resource, intent, until).await;
        }
        match &readback {
            CashSpotProtectionReadback::NotClaimed => return Ok(false),
            CashSpotProtectionReadback::TerminalWithoutChild { .. }
            | CashSpotProtectionReadback::TriggeredOrderVerified { .. } => {}
            CashSpotProtectionReadback::Pending { reason_code } => {
                return Err(reason_code.clone());
            }
            _ => return Err("SPOT_STOP_CANCEL_READBACK_PENDING_NO_RESUBMIT".into()),
        }
        // The child link is bound before capture. The existing sale reserve
        // separately rechecks complete cursors and a newer signed balance.
        tokio::time::timeout_at(
            until.into(),
            crate::source_capture::capture_account_sources(
                &resource.observer,
                &resource.private_ws,
                &resource.execution,
            ),
        )
        .await
        .map_err(|_| "SPOT_STOP_CANCEL_CAPTURE_DEADLINE")?
        .map_err(err)?;
        if resource.private_ws.status().await.connection_generation != generation
            || !resource.source_identity_ready().await
            || Instant::now() >= until
        {
            return Err("SPOT_STOP_CANCEL_SOURCE_CHANGED".into());
        }
        match self
            .settle_cash_stop_readback(resource, readback, until)
            .await
        {
            CashSpotProtectionReadback::TerminalWithoutChild { .. } => Ok(false),
            CashSpotProtectionReadback::TriggeredSaleSettled { settlement, .. } => {
                Ok(settlement.remaining_base == Decimal::ZERO)
            }
            CashSpotProtectionReadback::Pending { reason_code } => Err(reason_code),
            _ => Err("SPOT_STOP_CHILD_EXECUTION_PENDING".into()),
        }
    }

    /// Called after the existing source capture. A terminal order is not
    /// itself a financial proof. Do not retry POST or release central risk.
    pub(super) async fn settle_cash_stop_readback(
        &self,
        resource: &AccountResources,
        result: CashSpotProtectionReadback,
        until: Instant,
    ) -> CashSpotProtectionReadback {
        let CashSpotProtectionReadback::TriggeredOrderVerified {
            bindings,
            venue_orders,
            ..
        } = &result
        else {
            return result;
        };
        if venue_orders
            .iter()
            .any(|order| !matches!(order.state.as_str(), "filled" | "canceled"))
        {
            return result;
        }
        let proof: Result<_, String> = async {
            let first = bindings.first().ok_or("SPOT_STOP_TRIGGER_MISSING")?;
            if bindings.len() != venue_orders.len() {
                return Err("SPOT_STOP_CHILD_SET_CONFLICT".into());
            }
            let mut terminals = Vec::with_capacity(bindings.len());
            let mut floor = 0;
            for (binding, order) in bindings.iter().zip(venue_orders) {
                if binding.order_id != order.order_id {
                    return Err("SPOT_STOP_CHILD_SET_CONFLICT".into());
                }
                let venue_at = order
                    .update_time_ms
                    .parse::<i64>()
                    .map_err(|_| "SPOT_STOP_CHILD_TIME_INVALID")?;
                floor = floor.max(venue_at);
                terminals.push(okx_trade_execution::finance::CashSpotStopTerminal {
                    binding: binding.clone(),
                    state: if order.state == "filled" {
                        IntentState::Filled
                    } else {
                        IntentState::Cancelled
                    },
                    filled_base: dec(&order.accumulated_fill_size)?,
                    venue_updated_at_ms: venue_at,
                });
            }
            // Every child must be terminal and the parent independently
            // absent before the original reservation can be reduced.
            let generation = resource.private_ws.status().await.connection_generation;
            verified_cash_stop_absence(
                resource,
                &first.algo_id,
                &first.stop_client_id,
                floor,
                generation,
                until,
            )
            .await?;
            let (owner, account) = resource.execution.store.scope();
            owner
                .settle_cash_stop(until, account.to_owned(), terminals)
                .await
                .map_err(err)
        }
        .await;
        match proof {
            Ok(settlement) => CashSpotProtectionReadback::TriggeredSaleSettled {
                settlement,
                central_risk_release: "not_evaluated",
            },
            Err(reason) => CashSpotProtectionReadback::Pending {
                reason_code: crate::diagnostics::safe_code(
                    &reason,
                    "SPOT_STOP_TERMINAL_PROOF_UNPROVEN",
                ),
            },
        }
    }

    /// Called only after entry settlement and source capture. An unresolved
    /// child or ambiguous POST is readback-only. A known venue failure is
    /// not an automatic retry loop. The original SQL owner still verifies
    /// every predecessor and excludes pending ordinary sale reservations.
    pub(super) async fn ensure_cash_stop_after_capture(
        &self,
        resource: &AccountResources,
        intent: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        until: Instant,
        readback: CashSpotProtectionReadback,
    ) -> CashSpotProtectionReadback {
        if !self.cash_submission_accepted() {
            return readback;
        }
        let predecessor = match &readback {
            CashSpotProtectionReadback::NotClaimed => None,
            CashSpotProtectionReadback::TerminalWithoutChild { proof, .. }
                if proof.state == "canceled" =>
            {
                Some(proof.stop_client_id.as_str())
            }
            CashSpotProtectionReadback::TriggeredSaleSettled { settlement, .. }
                if settlement.remaining_base > Decimal::ZERO =>
            {
                Some(settlement.stop_client_id.as_str())
            }
            _ => return readback,
        };
        match self
            .submit_cash_stop(resource, intent, until, predecessor)
            .await
        {
            Ok(_) => self.recover_cash_stop(resource, intent, until).await,
            Err(reason) => CashSpotProtectionReadback::Pending {
                reason_code: crate::diagnostics::safe_code(&reason, "SPOT_STOP_REARM_PENDING"),
            },
        }
    }

    /// Previously claimed stop recovery is read-only at the venue.
    /// The signed exchange source must independently match the durable claim.
    pub(super) async fn recover_cash_stop(
        &self,
        resource: &AccountResources,
        intent: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
        until: Instant,
    ) -> CashSpotProtectionReadback {
        let result: Result<CashSpotProtectionReadback, String> = async {
            let (owner, account) = resource.execution.store.scope();
            let claim = match owner
                .cash_spot_stop_claim(until, account.to_owned(), intent.intent_id.clone())
                .await
                .map_err(err)?
            {
                Some(claim) => claim,
                None => return Ok(CashSpotProtectionReadback::NotClaimed),
            };
            let generation = resource.private_ws.status().await.connection_generation;
            if generation == 0 || !resource.source_identity_ready().await {
                return Err("SPOT_STOP_ACCOUNT_SOURCE_UNVERIFIED".into());
            }
            let request = okx_api::CashStopOrderRequest::new(
                &claim.instrument_id,
                &claim.client_order_id,
                claim.quote.order_base,
                claim.trigger_price,
            )
            .map_err(err)?;
            let source = tokio::time::timeout_at(
                until.into(),
                resource
                    .execution
                    .trade
                    .algo_order_by_client_id(&claim.client_order_id),
            )
            .await
            .map_err(|_| "SPOT_STOP_READBACK_DEADLINE")?
            .map_err(|_| "SPOT_STOP_READBACK_PENDING_NO_RESUBMIT")?;
            if matches!(source.state.as_str(), "effective" | "partially_failed") {
                let mut ids = request.triggered_order_ids(&source).map_err(err)?.to_vec();
                ids.sort();
                let triggered_at = source
                    .trigger_time_ms
                    .parse::<i64>()
                    .map_err(|_| "SPOT_STOP_TRIGGER_TIME_INVALID")?;
                let parent_at = if source.update_time_ms.is_empty() {
                    triggered_at
                } else {
                    source
                        .update_time_ms
                        .parse::<i64>()
                        .map_err(|_| "SPOT_STOP_PARENT_TIME_INVALID")?
                };
                let inventory = verified_cash_stop_absence(
                    resource,
                    &source.algo_order_id,
                    &claim.client_order_id,
                    parent_at.max(triggered_at),
                    generation,
                    until,
                )
                .await?;
                let mut triggers = Vec::with_capacity(ids.len());
                let mut orders = Vec::with_capacity(ids.len());
                for child in ids {
                    let order = resource
                        .execution
                        .trade
                        .order_by_exchange_id_until(&claim.instrument_id, &child, until)
                        .await
                        .map_err(err)?;
                    request
                        .verify_triggered_order(&source, &order)
                        .map_err(err)?;
                    triggers.push(okx_trade_execution::finance::CashSpotStopTrigger {
                        original_intent_id: claim.original_intent_id.clone(),
                        original_plan_hash: claim.original_plan_hash.clone(),
                        instrument_id: claim.instrument_id.clone(),
                        stop_client_id: claim.client_order_id.clone(),
                        algo_id: source.algo_order_id.clone(),
                        order_id: order.order_id.clone(),
                        order_client_id: order.client_order_id.clone(),
                        order_base: dec(&order.size)?,
                        triggered_at_ms: triggered_at,
                        order_created_at_ms: order
                            .creation_time_ms
                            .parse()
                            .map_err(|_| "SPOT_STOP_CHILD_TIME_INVALID")?,
                        source_digest: super::digest(&(&source, &order, &inventory))?,
                    });
                    orders.push(order);
                }
                if resource.private_ws.status().await.connection_generation != generation
                    || !resource.source_identity_ready().await
                    || Instant::now() >= until
                {
                    return Err("SPOT_STOP_ACCOUNT_SOURCE_CHANGED".into());
                }
                let bindings = owner
                    .bind_cash_spot_stop_triggers(until, account.to_owned(), triggers)
                    .await
                    .map_err(err)?;
                return Ok(CashSpotProtectionReadback::TriggeredOrderVerified {
                    bindings,
                    venue_orders: orders,
                    reason_code: "SPOT_STOP_TRIGGER_FINANCIAL_SETTLEMENT_PENDING",
                });
            }
            if matches!(source.state.as_str(), "canceled" | "order_failed") {
                let venue_at = request.verify_no_child_terminal(&source).map_err(err)?;
                let inventory = verified_cash_stop_absence(
                    resource,
                    &source.algo_order_id,
                    &claim.client_order_id,
                    venue_at,
                    generation,
                    until,
                )
                .await?;
                let inventory_at = i64::try_from(inventory.received_at_ms)
                    .map_err(|_| "SPOT_STOP_TERMINAL_INVENTORY_TIME")?;
                let proof = okx_trade_execution::finance::CashSpotStopNoChild {
                    original_intent_id: claim.original_intent_id,
                    original_plan_hash: claim.original_plan_hash,
                    instrument_id: claim.instrument_id,
                    stop_client_id: claim.client_order_id,
                    algo_id: source.algo_order_id.clone(),
                    state: source.state.clone(),
                    failure_code: source.failure_code.clone(),
                    venue_updated_at_ms: venue_at,
                    inventory_read_at_ms: inventory_at,
                    source_digest: super::digest(&(&source, &inventory))?,
                };
                let proof = owner
                    .record_cash_stop_no_child(until, account.to_owned(), proof)
                    .await
                    .map_err(err)?;
                return Ok(CashSpotProtectionReadback::TerminalWithoutChild {
                    proof,
                    reason_code: "SPOT_STOP_TERMINAL_WITHOUT_CHILD_EXPOSURE_REMAINS",
                });
            }
            request.verify_live(&source).map_err(err)?;
            if resource.private_ws.status().await.connection_generation != generation
                || !resource.source_identity_ready().await
                || Instant::now() >= until
            {
                return Err("SPOT_STOP_ACCOUNT_SOURCE_CHANGED".into());
            }
            let receipt = okx_trade_execution::ProtectionReceipt {
                intent_id: intent.intent_id.clone(),
                algo_id: source.algo_order_id.clone(),
                side: "sell".into(),
                quantity: claim.quote.order_base,
                trigger_price: claim.trigger_price,
                trigger_basis: "last".into(),
                verified_at: now(),
                source_digest: super::digest(&(&claim, &source))?,
            };
            resource
                .execution
                .store
                .verify_protection(until, receipt.clone())
                .await
                .map_err(err)?;
            Ok(CashSpotProtectionReadback::LiveOrderVerified {
                receipt,
                upper_base_debit: exact(claim.quote.upper_base_debit),
                modeled_owned_remainder: exact(claim.quote.modeled_owned_remainder),
            })
        }
        .await;
        match result {
            Ok(readback) => readback,
            Err(reason) => CashSpotProtectionReadback::Pending {
                reason_code: crate::diagnostics::safe_code(
                    &reason,
                    "SPOT_STOP_READBACK_UNVERIFIED",
                ),
            },
        }
    }
}

fn verify_cash_stop_ack(
    request: &okx_api::CashStopOrderRequest,
    reply: &okx_api::TradeResponse<okx_api::PlaceAlgoOrderAck>,
) -> Result<(), String> {
    if !reply.top_level_success()
        || reply.data.len() != 1
        || reply.data[0].status_code != "0"
        || reply.data[0].client_order_id != request.client_order_id()
        || reply.data[0].algo_order_id.is_empty()
        || !reply.data[0]
            .algo_order_id
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return Err("SPOT_STOP_ACK_UNVERIFIED_NO_RESUBMIT".into());
    }
    Ok(())
}

/// The same native body is produced from the validated purchase for preview
/// and from the immutable SQL purchase for actual execution/replay.
pub(super) fn cash_buy_venue_terms(plan: &CashSpotBuyPlan) -> Result<CashPlaceOrderTerms, String> {
    CashPlaceOrderTerms::new(
        plan.instrument_id(),
        ApiOrderSide::Buy,
        match plan.order_type() {
            CashSpotOrderType::Limit => ApiOrderType::Limit,
            CashSpotOrderType::Fok => ApiOrderType::Fok,
            CashSpotOrderType::Ioc => ApiOrderType::Ioc,
        },
        plan.estimate().gross_base,
        plan.limit_price(),
    )
    .map_err(err)
}

pub(super) fn cash_sale_venue_terms(
    instrument: &str,
    plan: &CashSpotSaleIntentPlan,
) -> Result<CashPlaceOrderTerms, String> {
    CashPlaceOrderTerms::new(
        instrument,
        ApiOrderSide::Sell,
        match plan.order_type {
            CashSpotOrderType::Limit => ApiOrderType::Limit,
            CashSpotOrderType::Fok => ApiOrderType::Fok,
            CashSpotOrderType::Ioc => ApiOrderType::Ioc,
        },
        plan.quote.order_base,
        plan.limit_price,
    )
    .map_err(err)
}

/// Cash readback: terminal no-send requires the original financial release proof.
/// Validate the actual bounded cash order, not a derivative position.
pub(super) fn verify_cash_order(
    intent: &okx_trade_execution::StoredIntent<CashSpotIntentPlan>,
    order: &okx_api::TradeOrderDetails,
) -> Result<(IntentState, Decimal), String> {
    let plan = &intent.plan.purchase;
    verify_cash_order_terms(
        intent,
        order,
        "buy",
        plan.estimate().gross_base,
        plan.limit_price(),
        plan.order_type(),
    )
}

pub(super) fn verify_cash_sale_order(
    intent: &okx_trade_execution::StoredIntent<CashSpotSaleIntentPlan>,
    order: &okx_api::TradeOrderDetails,
) -> Result<(IntentState, Decimal), String> {
    verify_cash_order_terms(
        intent,
        order,
        "sell",
        intent.plan.quote.order_base,
        intent.plan.limit_price,
        intent.plan.order_type,
    )
}

fn verify_cash_order_terms<P>(
    intent: &okx_trade_execution::StoredIntent<P>,
    order: &okx_api::TradeOrderDetails,
    side: &str,
    quantity: Decimal,
    limit: Decimal,
    order_type: CashSpotOrderType,
) -> Result<(IntentState, Decimal), String> {
    if order.order_id.is_empty()
        || order.client_order_id != intent.client_order_id
        || order.instrument_id != intent.instrument_id
        || order.side != side
        || order.trade_mode != "cash"
        || !matches!(order.position_side.as_str(), "" | "net")
        || intent
            .exchange_order_id
            .as_deref()
            .is_some_and(|id| id != order.order_id)
    {
        return Err("SPOT_ORDER_READBACK_IDENTITY_MISMATCH".into());
    }
    if dec(&order.size)? != quantity
        || dec(&order.price)? != limit
        || order.order_type != order_type.as_str()
    {
        return Err("SPOT_ORDER_READBACK_PLAN_MISMATCH".into());
    }
    let filled = dec(&order.accumulated_fill_size)?;
    let state = match order.state.as_str() {
        "live" if filled == Decimal::ZERO => IntentState::Acknowledged,
        "partially_filled" if filled > Decimal::ZERO && filled < quantity => {
            IntentState::PartiallyFilled
        }
        "filled" if filled == quantity => IntentState::Filled,
        "canceled" | "mmp_canceled" if filled >= Decimal::ZERO && filled < quantity => {
            IntentState::Cancelled
        }
        _ => return Err("SPOT_ORDER_READBACK_FILL_INVALID".into()),
    };
    if filled > Decimal::ZERO {
        let price = dec(&order.average_fill_price)?;
        if price <= Decimal::ZERO
            || (side == "buy" && price > limit)
            || (side == "sell" && price < limit)
        {
            return Err("SPOT_ORDER_READBACK_FILL_INVALID".into());
        }
    }
    Ok((state, filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_stop_ack_cannot_authorize_resubmit_or_replace_live_evidence() {
        let request = okx_api::CashStopOrderRequest::new(
            "BTC-USDT",
            "cashstop001",
            Decimal::ONE,
            Decimal::from(100),
        )
        .unwrap();
        let reply = okx_api::TradeResponse {
            code: "0".into(),
            message: String::new(),
            data: vec![okx_api::PlaceAlgoOrderAck {
                algo_order_id: "123".into(),
                client_order_id: "cashstop001".into(),
                status_code: "0".into(),
                status_message: String::new(),
            }],
            in_time_us: String::new(),
            out_time_us: String::new(),
        };
        verify_cash_stop_ack(&request, &reply).unwrap();
        let mut bad = reply.clone();
        bad.data[0].client_order_id = "foreign".into();
        assert!(verify_cash_stop_ack(&request, &bad).is_err());
        bad = reply.clone();
        bad.data[0].algo_order_id.clear();
        assert!(verify_cash_stop_ack(&request, &bad).is_err());
        bad = reply.clone();
        bad.data[0].status_code = "51008".into();
        assert!(verify_cash_stop_ack(&request, &bad).is_err());
        bad = reply.clone();
        bad.code = "1".into();
        assert!(verify_cash_stop_ack(&request, &bad).is_err());
        bad = reply.clone();
        bad.data.push(reply.data[0].clone());
        assert!(verify_cash_stop_ack(&request, &bad).is_err());
    }

    #[test]
    fn cash_preview_address_is_not_a_derivative_or_same_asset() {
        assert!(cash_pair_address("BTC-USDT"));
        assert!(cash_pair_address("ETH-EUR"));
        for id in [
            "BTC-USDT-SWAP",
            "BTC-USDT-261225",
            "BTC-BTC",
            "BTC-",
            "-USDT",
        ] {
            assert!(!cash_pair_address(id));
        }
    }

    #[test]
    fn cash_venue_body_is_derived_from_the_immutable_purchase() {
        use okx_trade_execution::risk::{CashSpotBuyInput, SpotBuyFeeCurrency};
        let input = CashSpotBuyInput {
            quote_budget: Decimal::from(101),
            available_quote: Decimal::from(100),
            limit_price: Decimal::from(100),
            tick_size: Decimal::new(1, 1),
            lot_size: Decimal::new(1, 2),
            min_base: Decimal::new(1, 2),
            max_base: Decimal::from(10),
            max_notional_usd: Decimal::from(1000),
            usd_per_quote: Decimal::ONE,
            fee_rate: Decimal::new(1, 3),
            fee_currency: SpotBuyFeeCurrency::Base,
        };
        let plan = CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &input).unwrap();
        let body = serde_json::to_value(
            cash_buy_venue_terms(&plan)
                .unwrap()
                .with_client_order_id("cashintent001")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "instId":"BTC-USDT","tdMode":"cash","side":"buy","ordType":"fok",
                "sz":"1","px":"100","tradeQuoteCcy":"USDT","pxAmendType":"0",
                "clOrdId":"cashintent001"
            })
        );
    }

    #[test]
    fn cash_source_receipt_is_rechecked_at_completion() {
        let mut sources = CashSpotPlanSources {
            reference_generation: "reference".into(),
            fee_generation: "fee".into(),
            reference_received_at_ms: 10_000,
            quote_received_at_ms: 10_000,
            quote_exchange_at_ms: 10_000,
            funds_received_at_ms: 10_000,
            fee_received_at_ms: 10_000,
            fee_exchange_at_ms: 10_000,
            observed_at_ms: 10_000,
        };
        assert_eq!(
            SourceAges::check(&sources, 10_000)
                .unwrap()
                .quote_exchange_ms,
            0
        );
        let quote_max = crate::config::QUOTE_MAX_AGE_MS as i64;
        sources.quote_exchange_at_ms = 9_999;
        assert_eq!(
            SourceAges::check(&sources, 10_000 + quote_max).err(),
            Some("SPOT_QUOTE_EXCHANGE_STALE".into())
        );
        sources.quote_exchange_at_ms = 10_000;
        sources.fee_exchange_at_ms = 10_001;
        assert_eq!(
            SourceAges::check(&sources, 10_000).err(),
            Some("ENTRY_FEE_EXCHANGE_TIME_STALE".into())
        );
    }

    #[test]
    fn cash_source_age_reports_the_exact_expired_source() {
        assert_eq!(source_age(900, 1000, 100, "STALE").unwrap(), 100);
        for at in [0, 899, 1001] {
            assert_eq!(
                source_age(at, 1000, 100, "SPOT_OWN_FUNDS_STALE"),
                Err("SPOT_OWN_FUNDS_STALE".into())
            );
        }
    }
}
