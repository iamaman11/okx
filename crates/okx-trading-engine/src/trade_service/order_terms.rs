//! Product-independent order terms. No source IO, inventory or SQL mutation.
use super::dec;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use std::str::FromStr;

/// Select the actual venue price before calculating stop, size or reserving risk.
///
/// A limit is a hard adverse-price bound.  Rounding it in the adverse direction
/// (the old behaviour) can silently turn an otherwise valid command into a
/// price outside that bound.  We instead select the best tick that remains
/// inside the bound and require it to still cross the current quote for orders
/// which must be immediately executable.
pub(super) fn quantize_executable_price(
    quote: Decimal,
    explicit_limit: Option<Decimal>,
    max_slippage_bps: u32,
    tick: Decimal,
    buy: bool,
    order_type: &str,
) -> Result<Decimal, String> {
    if quote <= Decimal::ZERO || tick <= Decimal::ZERO {
        return Err("INVALID_INSTRUMENT_RULES".into());
    }
    let slip = Decimal::from(max_slippage_bps) / Decimal::from(10_000_u32);
    let market_bound = quote
        * if buy {
            Decimal::ONE + slip
        } else {
            Decimal::ONE - slip
        };
    let bound = match (buy, explicit_limit) {
        (true, Some(limit)) if limit > market_bound => return Err("ORDER_SLIPPAGE_LIMIT".into()),
        (false, Some(limit)) if limit < market_bound => {
            return Err("ORDER_SLIPPAGE_LIMIT".into());
        }
        (true, Some(limit)) => limit.min(market_bound),
        (false, Some(limit)) => limit.max(market_bound),
        (_, None) => market_bound,
    };

    // Post-only is deliberately not made marketable: it must keep the user's
    // price constraint and must not cross the current book after quantization.
    if order_type == "post_only" {
        let limit = explicit_limit.ok_or("POST_ONLY_LIMIT_REQUIRED")?;
        let price = if buy {
            (limit / tick).floor() * tick
        } else {
            (limit / tick).ceil() * tick
        };
        if (buy && price >= quote) || (!buy && price <= quote) {
            return Err("POST_ONLY_WOULD_CROSS".into());
        }
        return Ok(price);
    }

    // For a buy, floor the upper bound; for a sell, ceil the lower bound.  Both
    // choices preserve the requested slippage and any explicit limit.
    let price = if buy {
        (bound / tick).floor() * tick
    } else {
        (bound / tick).ceil() * tick
    };
    if price <= Decimal::ZERO
        || (buy && (price > bound || price < quote))
        || (!buy && (price < bound || price > quote))
    {
        return Err("NO_EXECUTABLE_PRICE_WITHIN_SLIPPAGE".into());
    }
    Ok(price)
}

pub(super) fn verified_entry_fee_rate(
    fee: &okx_observation::FeeScheduleSnapshot,
    instrument: &str,
    reference_generation: &str,
    observed_at_ms: i64,
) -> Result<Decimal, String> {
    if fee.schema != okx_observation::FEE_SCHEDULE_SCHEMA_V1
        || fee.instrument_id != instrument
        || !fee.exact_for_instrument
        || fee.reference_generation != reference_generation
    {
        return Err("ENTRY_FEE_SOURCE_SCOPE_MISMATCH".into());
    }
    let source_time = jiff::Timestamp::from_str(&fee.source_received_at)
        .map_err(|_| "ENTRY_FEE_SOURCE_TIME_INVALID")?
        .as_millisecond();
    if source_time <= 0
        || source_time > observed_at_ms
        || !crate::config::evidence_fresh(
            source_time,
            observed_at_ms,
            crate::config::ACCOUNT_MAX_AGE_MS,
        )
    {
        return Err("ENTRY_FEE_SOURCE_STALE".into());
    }
    let exchange_time = fee
        .exchange_timestamp_ms
        .parse::<i64>()
        .map_err(|_| "ENTRY_FEE_EXCHANGE_TIME_INVALID")?;
    if exchange_time <= 0 || exchange_time > observed_at_ms {
        return Err("ENTRY_FEE_EXCHANGE_TIME_INVALID".into());
    }
    if !crate::config::evidence_fresh(
        exchange_time,
        observed_at_ms,
        crate::config::ACCOUNT_MAX_AGE_MS,
    ) {
        return Err("ENTRY_FEE_EXCHANGE_TIME_STALE".into());
    }
    let canonical = serde_json::to_vec(&(
        &fee.instrument_id,
        &fee.reference_generation,
        &fee.level,
        &fee.maker_rate,
        &fee.taker_rate,
        fee.exact_for_instrument,
    ))
    .map_err(|_| "ENTRY_FEE_GENERATION_INVALID")?;
    let generation = format!("sha256:{:x}", Sha256::digest(canonical));
    if fee.fee_generation != generation {
        return Err("ENTRY_FEE_GENERATION_INVALID".into());
    }
    let maker = dec(&fee.maker_rate)?;
    let taker = dec(&fee.taker_rate)?;
    Ok(maker.abs().max(taker.abs()))
}

pub(super) fn enforced_entry_ceiling(
    increase: bool,
    real: bool,
    account_cap: Option<Decimal>,
    request_cap: Option<Decimal>,
) -> Result<Option<Decimal>, String> {
    if !increase {
        return Ok(None);
    }
    if real && account_cap.is_none() {
        return Err("ACCOUNT_ENTRY_CAP_UNCONFIGURED".into());
    }
    if account_cap.is_some_and(|cap| cap <= Decimal::ZERO)
        || request_cap.is_some_and(|cap| cap <= Decimal::ZERO)
    {
        return Err("ENTRY_BUDGET_INVALID".into());
    }
    Ok(match (account_cap, request_cap) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    })
}
