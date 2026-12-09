//! Cash SPOT purchase planning. Shared order terms, one TradeService and no send grant.
use super::{
    TradeService, dec, err, exact, now,
    order_terms::{enforced_entry_ceiling, quantize_executable_price, verified_entry_fee_rate},
};
use crate::accounts::AccountResources;
use jiff::Timestamp;
use okx_ipc_contracts::{
    account_governance::AccountControl,
    trading::{OrderConstraints, Sizing},
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Serialize;
use std::time::Instant;

/// Only selects a candidate address; the exact public instrument response
/// must still prove SPOT, base asset and quote asset.
pub(super) fn cash_pair_address(instrument: &str) -> bool {
    okx_trade_execution::finance::CashSpotPair::parse(instrument).is_some()
}

/// Only these venue order types are supported by the cash purchase preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CashBuyOrder {
    Limit,
    Fok,
    Ioc,
}

impl CashBuyOrder {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "limit" => Ok(Self::Limit),
            "fok" => Ok(Self::Fok),
            "ioc" => Ok(Self::Ioc),
            _ => Err("SPOT_PREVIEW_REQUIRES_BOUNDED_LIMIT".into()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Fok => "fok",
            Self::Ioc => "ioc",
        }
    }
}

struct CashBuyTerms {
    budget_usd: Decimal,
    order_type: CashBuyOrder,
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
            order_type: CashBuyOrder::parse(&order.order_type)?,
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
    Sizing,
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
pub(super) struct CashSpotPreview {
    instrument: String,
    base_currency: String,
    quote_currency: String,
    policy_revision: u64,
    order_type: String,
    limit_price: String,
    requested_budget_usd: String,
    effective_budget_usd: String,
    available_quote: String,
    observed_usd_per_quote: String,
    fee_rate: String,
    fee_currency: okx_trade_execution::risk::SpotBuyFeeCurrency,
    best_ask: String,
    best_ask_size: String,
    quote_exchange_timestamp_ms: String,
    reference_generation: String,
    fee_generation: String,
    estimate: okx_trade_execution::risk::CashSpotBuyQuote,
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
                until,
                &mut trace,
            )
            .await;
        trace.finish(&result);
        result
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
        let funds = resource
            .observer
            .spot_cash_funds_until(
                &resource.configuration.account_key.verified_uid,
                currency,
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
        let fresh = crate::config::evidence_fresh;
        if Instant::now() >= until
            || !fresh(
                funds.observed_at_ms,
                observed_at,
                crate::config::ACCOUNT_MAX_AGE_MS,
            )
            || !fresh(reference_at, observed_at, crate::config::ACCOUNT_MAX_AGE_MS)
            || !fresh(
                quote_at,
                observed_at,
                crate::config::QUOTE_MAX_AGE_MS as i64,
            )
            || !fresh(
                exchange_at,
                observed_at,
                crate::config::QUOTE_MAX_AGE_MS as i64,
            )
            || funds.quote_currency != currency
        {
            return Err("SPOT_BUY_SOURCE_STALE_OR_SCOPE_MISMATCH".into());
        }
        let fee_rate =
            verified_entry_fee_rate(&fees, instrument, &rules.reference_generation, observed_at)?;
        trace.advance(PreviewStage::Sizing);
        let tick = dec(&spec.tick_size)?;
        let limit_price = quantize_executable_price(
            dec(&market.ticker.best_ask)?,
            terms.limit_price,
            terms.max_slippage_bps,
            tick,
            true,
            terms.order_type.as_str(),
        )?;
        let quote_budget = effective
            .checked_div(funds.usd_per_quote)
            .ok_or("SPOT_BUY_FX_RANGE")?
            .round_dp_with_strategy(9, RoundingStrategy::ToZero);
        let input = okx_trade_execution::risk::CashSpotBuyInput {
            quote_budget,
            available_quote: funds.available_quote,
            limit_price,
            tick_size: tick,
            lot_size: dec(&spec.lot_size)?,
            min_base: dec(&spec.min_size)?,
            max_base: dec(spec
                .max_limit_size
                .as_deref()
                .ok_or("SPOT_BUY_MAX_SIZE_MISSING")?)?,
            max_notional_usd: dec(spec
                .max_limit_amount
                .as_deref()
                .ok_or("SPOT_BUY_MAX_USD_AMOUNT_MISSING")?)?,
            usd_per_quote: funds.usd_per_quote,
            fee_rate,
            fee_currency: funds.fee_currency,
        };
        let estimate = okx_trade_execution::risk::cash_spot_buy_estimate(&input).map_err(err)?;
        if estimate.modeled_total_cost_usd > effective {
            return Err("SPOT_BUY_ROUNDING_EXCEEDS_LIMIT".into());
        }
        Ok(CashSpotPreview {
            instrument: instrument.to_owned(),
            base_currency: base.to_owned(),
            quote_currency: currency.to_owned(),
            policy_revision,
            order_type: terms.order_type.as_str().to_owned(),
            limit_price: exact(limit_price),
            requested_budget_usd: exact(requested),
            effective_budget_usd: exact(effective),
            available_quote: exact(funds.available_quote),
            observed_usd_per_quote: exact(funds.usd_per_quote),
            fee_rate: exact(fee_rate),
            fee_currency: funds.fee_currency,
            best_ask: market.ticker.best_ask,
            best_ask_size: market.ticker.best_ask_size,
            quote_exchange_timestamp_ms: market.ticker.exchange_timestamp_ms,
            reference_generation: rules.reference_generation,
            fee_generation: fees.fee_generation,
            estimate,
            admission: "preview_only",
            ready_for_post: false,
            side_effects: "none",
            protection_state: "not_evaluated",
            liquidity_state: "top_of_book_only",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn cash_order_types_are_closed() {
        assert_eq!(CashBuyOrder::parse("fok").unwrap(), CashBuyOrder::Fok);
        assert!(CashBuyOrder::parse("market").is_err());
        assert!(CashBuyOrder::parse("post_only").is_err());
    }
}
