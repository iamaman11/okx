//! Exact fee-inclusive linear entry sizing. Pure arithmetic shared by manual, strategy and preview.
#[cfg(test)]
use super::order_terms::enforced_entry_ceiling;
use super::{order_terms::verified_entry_fee_rate, *};
use rust_decimal::RoundingStrategy;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) struct EntryQuote {
    pub(super) quantity: Decimal,
    pub(super) notional_usdt: Decimal,
    pub(super) fee_usdt: Decimal,
    pub(super) total_usdt: Decimal,
    pub(super) total_usd: Decimal,
    /// Observed conversion for display only; a separate maximum is mandatory for admission.
    pub(super) observed_usd_per_usdt: Decimal,
}

/// E1 cost evidence is explicit. An unavailable mandatory entry cost can
/// never be represented as zero or silently counted as NotApplicable.
// Staged E1: venue evidence constructors follow with the RiskBook binding.
// Only Unknown can be constructed by preview until authenticated proofs exist.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) enum EntryCostEvidence {
    Proven {
        upper_usd: Decimal,
        basis: &'static str,
        source_digest: String,
    },
    NotApplicable {
        basis: &'static str,
        source_digest: String,
    },
    Unknown {
        reason: &'static str,
    },
}
/// Every classified zero and positive cost must identify a source. This
/// is necessary, not sufficient, for a venue attestation: the native source
/// owner must independently bind the digest to the actual captured fact.
fn verified_cost_source(basis: &str, digest: &str) -> Result<(), String> {
    if basis.is_empty() || digest.len() != 64 || !digest.bytes().all(|ch| ch.is_ascii_hexdigit()) {
        return Err("ENTRY_COST_SOURCE_UNVERIFIED".into());
    }
    Ok(())
}
impl EntryCostEvidence {
    fn upper(&self) -> Result<Option<Decimal>, String> {
        match self {
            Self::Proven {
                upper_usd,
                basis,
                source_digest,
            } => {
                if *upper_usd < Decimal::ZERO {
                    return Err("ENTRY_COST_NEGATIVE".into());
                }
                verified_cost_source(basis, source_digest)?;
                Ok(Some(*upper_usd))
            }
            Self::NotApplicable {
                basis,
                source_digest,
            } => {
                verified_cost_source(basis, source_digest)?;
                Ok(Some(Decimal::ZERO))
            }
            Self::Unknown { .. } => Ok(None),
        }
    }
    fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Unknown { reason } => Some(*reason),
            _ => None,
        }
    }
}

/// Valuation is frozen at final admission, not a guaranteed future FX upper.
#[allow(dead_code)] // Source-backed proof producer is required before live admission.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) enum BudgetValuation {
    AdmissionSnapshot {
        usd_per_usdt: Decimal,
        observed_at_ms: i64,
        source_digest: String,
        basis: &'static str,
    },
    Pending {
        reason: &'static str,
    },
}
impl BudgetValuation {
    fn rate(&self, observed: Decimal) -> Result<Option<Decimal>, String> {
        match self {
            Self::Pending { .. } => Ok(None),
            Self::AdmissionSnapshot {
                usd_per_usdt,
                observed_at_ms,
                source_digest,
                basis,
            } => {
                if *usd_per_usdt <= Decimal::ZERO
                    || observed <= Decimal::ZERO
                    || *observed_at_ms <= 0
                {
                    return Err("ENTRY_VALUATION_INVALID".into());
                }
                if *usd_per_usdt != observed {
                    return Err("ENTRY_VALUATION_RATE_MISMATCH".into());
                }
                if basis.is_empty()
                    || source_digest.len() != 64
                    || !source_digest.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("ENTRY_VALUATION_SOURCE_INVALID".into());
                }
                Ok(Some(*usd_per_usdt))
            }
        }
    }
    fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Pending { reason } => Some(*reason),
            _ => None,
        }
    }
    /// Bind a frozen rate to the exact independently authenticated SQL quote.
    fn bind(&self, receipt: &okx_trade_execution::EntryQuoteEvidence) -> Result<(), String> {
        if let Self::AdmissionSnapshot {
            usd_per_usdt,
            observed_at_ms,
            source_digest,
            ..
        } = self
            && (*usd_per_usdt != receipt.usd_per_usdt
                || source_digest != &receipt.conversion_digest
                || *observed_at_ms > receipt.observed_at
                || receipt.observed_at - *observed_at_ms > 5_000)
        {
            return Err("ENTRY_VALUATION_RECEIPT_MISMATCH".into());
        }
        Ok(())
    }
}

/// A lower bound for immediately usable own collateral is not a cost upper.
#[allow(dead_code)] // Proven construction needs independently authenticated own-funds sources.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) enum EntryAvailableCollateral {
    Proven {
        available_lower_usd: Decimal,
        basis: &'static str,
        source_digest: String,
    },
    Unknown {
        reason: &'static str,
    },
}
impl EntryAvailableCollateral {
    fn lower(&self) -> Result<Option<Decimal>, String> {
        match self {
            Self::Proven {
                available_lower_usd,
                basis,
                source_digest,
            } => {
                verified_cost_source(basis, source_digest)?;
                if *available_lower_usd < Decimal::ZERO {
                    return Err("ENTRY_AVAILABLE_COLLATERAL_NEGATIVE".into());
                }
                Ok(Some(*available_lower_usd))
            }
            Self::Unknown { .. } => Ok(None),
        }
    }

    fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Unknown { reason } => Some(*reason),
            _ => None,
        }
    }
}

/// Entry turnover is opening notional plus fees at the source-bound admission
/// valuation. Collateral and future risk are independent dimensions.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) struct EntryCostProof {
    pub(super) quote: EntryQuote,
    pub(super) extra_immediate_fees: EntryCostEvidence,
    pub(super) borrowing: EntryCostEvidence,
    /// Required margin/collateral is a separate funding requirement, never
    /// another charge against the entry-notional budget.
    pub(super) collateral_or_margin: EntryCostEvidence,
    /// Certified LOWER bound for available own collateral, in USD.
    pub(super) available_collateral: EntryAvailableCollateral,
    pub(super) valuation: BudgetValuation,
}
impl EntryCostProof {
    /// A missing venue cost or admission valuation remains Pending, including on a
    /// seemingly USD-pegged linear instrument. No synthetic source is implied.
    pub(super) fn unproven_linear_quote(quote: EntryQuote) -> Self {
        Self {
            quote,
            extra_immediate_fees: EntryCostEvidence::Unknown {
                reason: "ADDITIONAL_ENTRY_FEES_AND_FEE_CURRENCY_UNPROVEN",
            },
            borrowing: EntryCostEvidence::Unknown {
                reason: "BORROWING_APPLICABILITY_UNPROVEN",
            },
            collateral_or_margin: EntryCostEvidence::Unknown {
                reason: "MARGIN_REQUIREMENT_UNPROVEN",
            },
            available_collateral: EntryAvailableCollateral::Unknown {
                reason: "AVAILABLE_COLLATERAL_LOWER_UNPROVEN",
            },
            valuation: BudgetValuation::Pending {
                reason: "ADMISSION_FX_SNAPSHOT_UNPROVEN",
            },
        }
    }

    /// Candidate valuation shares the authenticated USDT->USD source with
    /// sizing/preview. Other economic dimensions stay Pending and MUST NOT
    /// grant a real reservation merely because the FX source is fresh.
    pub(super) fn source_valued_candidate(
        quote: EntryQuote,
        conversion: &UsdConversion,
        observed_at_ms: i64,
    ) -> Result<Self, String> {
        let source_at =
            i64::try_from(conversion.observed_at_ms).map_err(|_| "ENTRY_VALUATION_TIME_INVALID")?;
        if source_at <= 0 || source_at > observed_at_ms || observed_at_ms - source_at > 5_000 {
            return Err("ENTRY_VALUATION_SOURCE_STALE".into());
        }
        if conversion.source_digest.len() != 64
            || !conversion
                .source_digest
                .bytes()
                .all(|c| c.is_ascii_hexdigit())
        {
            return Err("ENTRY_VALUATION_SOURCE_INVALID".into());
        }
        let rate = dec(&conversion.usd_per_usdt)?;
        if rate != quote.observed_usd_per_usdt {
            return Err("ENTRY_VALUATION_RATE_MISMATCH".into());
        }
        let mut candidate = Self::unproven_linear_quote(quote);
        candidate.valuation = BudgetValuation::AdmissionSnapshot {
            usd_per_usdt: rate,
            observed_at_ms: source_at,
            source_digest: conversion.source_digest.clone(),
            basis: "account.usdt.equity_usd_div_equity:usdt_to_usd",
        };
        Ok(candidate)
    }

    /// A narrow source-backed first production lane: authenticated 2-level
    /// OKX linear USDT-settled contract, no auto-borrow/liabilities,
    /// buy with an exchange-enforced maximum price, or ordinary linear
    /// USDT SWAP/FUTURES short with an immutable maker-only resting price. It never
    /// applies to immediately executable sells or other unproved models.
    /// We require enough own *available* USDT for the full notional + fee;
    /// this deliberately over-collateralizes compared with leverage, rather
    /// than treating small margin as permission to open large turnover.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn attest_linear_usdt_sources(
        mut self,
        plan: &IntentPlan,
        order_type: &str,
        instrument: &str,
        rules: &okx_observation::InstrumentRulesSnapshot,
        fees: &okx_observation::FeeScheduleSnapshot,
        account: &okx_api::AccountConfig,
        snapshot: &okx_observation::AccountSnapshot,
        leverage: Decimal,
    ) -> Result<Self, String> {
        // A priced FOK buy has the same maximum execution price as a
        // limit buy; cancellation cannot increase the entry upper bound.
        // A sell limit is a minimum price, not a maximum executed notional.
        // Ordinary Post Only is different: OKX cancels a crossing order
        // instead of matching it as taker; the resting maker sets the price.
        // The typed PlaceOrderRequest sends post_only, with the documented
        // default pxAmendType=0 and no automatic repricing or RPI access.
        // Require the original ordinary contract family and underlying.
        // The shared entry rules below independently verify exact instrument,
        // expiry, settlement, contract units and price/size quantization.
        let dated = rules.instrument.instrument_type == okx_observation::InstrumentType::Futures;
        let fixed_maker_sell = plan.side == "sell"
            && plan.position_side == "short"
            && order_type == "post_only"
            && (dated || rules.instrument.instrument_type == okx_observation::InstrumentType::Swap)
            && instrument.rsplit_once('-').is_some_and(|(family, _)| {
                rules.instrument.instrument_family.as_deref() == Some(family)
                    && rules.instrument.underlying.as_deref() == Some(family)
            })
            && rules.instrument.rule_type.as_deref() == Some("normal")
            && rules.instrument.upcoming_rule_changes.is_empty();
        if plan.side == "sell" && !fixed_maker_sell {
            return Err("ENTRY_SELL_PRICE_UPPER_UNPROVEN".into());
        }
        if !fixed_maker_sell
            && (!matches!(order_type, "limit" | "post_only" | "fok") || plan.side != "buy")
        {
            return Err("ENTRY_PRODUCT_OR_PRICE_CAP_UNSUPPORTED".into());
        }
        super::plan::verify_entry_rules_match(rules, instrument, plan)?;
        if account.account_level != "2"
            || !matches!(
                account.position_mode.as_str(),
                "long_short_mode" | "net_mode"
            )
            || snapshot.account_level != account.account_level
            || snapshot.position_mode != account.position_mode
            || snapshot.account_type != account.account_type
            || okx_api::account_uid_fingerprint(&account.uid) != snapshot.account_uid_fingerprint
        {
            return Err("ENTRY_ACCOUNT_MODE_SOURCE_UNSUPPORTED".into());
        }
        // Dated contracts retain the independently verified one-side scope
        // in hedge mode. Both directions use the same owned-lot lifecycle.
        if dated
            && (account.position_mode != "long_short_mode"
                || !matches!(plan.position_side.as_str(), "long" | "short")
                || snapshot.positions.iter().any(|position| {
                    position.instrument_id == instrument
                        && (dec(&position.position).is_err()
                            || (position.position_side != plan.position_side
                                && dec(&position.position).ok() != Some(Decimal::ZERO)))
                })
                || snapshot.pending_orders.iter().any(|order| {
                    order.instrument_id == instrument
                        && order.position_side.as_deref() != Some(plan.position_side.as_str())
                }))
        {
            return Err("ENTRY_FUTURES_POSITION_SCOPE_UNSUPPORTED".into());
        }
        if account.auto_loan != Some(false) {
            return Err("ENTRY_AUTO_BORROW_UNVERIFIED_OR_ENABLED".into());
        }
        if leverage < Decimal::ONE {
            return Err("ENTRY_LEVERAGE_SOURCE_UNSUPPORTED".into());
        }
        // Fee generation, scope and age are independently verified against
        // the same instrument revision in the shared producer.
        let rate = verified_entry_fee_rate(fees, instrument, &rules.reference_generation, now())?;
        let rounded_fee = self
            .quote
            .notional_usdt
            .checked_mul(rate)
            .ok_or("MONEY_OVERFLOW")?
            .round_dp_with_strategy(6, RoundingStrategy::ToPositiveInfinity);
        if self.quote.fee_usdt != rounded_fee {
            return Err("ENTRY_FEE_SOURCE_CHANGED".into());
        }
        let available = snapshot
            .balance
            .details
            .iter()
            .find(|b| b.currency == "USDT")
            .ok_or("ENTRY_USDT_OWN_FUNDS_SOURCE_MISSING")?;
        // Absence of liabilities is not a certified zero for this mode.
        let liabilities = dec(available
            .liabilities
            .as_deref()
            .ok_or("ENTRY_USDT_LIABILITIES_UNPROVEN")?)?;
        if liabilities != Decimal::ZERO {
            return Err("ENTRY_EXISTING_BORROW_UNSUPPORTED".into());
        }
        let avail_eq = dec(available
            .available_equity
            .as_deref()
            .ok_or("ENTRY_AVAILABLE_EQUITY_UNPROVEN")?)?;
        let avail_bal = dec(available
            .available_balance
            .as_deref()
            .ok_or("ENTRY_AVAILABLE_BALANCE_UNPROVEN")?)?;
        if avail_eq < Decimal::ZERO || avail_bal < Decimal::ZERO {
            return Err("ENTRY_OWN_FUNDS_NEGATIVE".into());
        }
        // Taking the minimum of two independently reported available-fund
        // measures can only reduce the admissible size.
        let own_usd = avail_eq
            .min(avail_bal)
            .checked_mul(self.quote.observed_usd_per_usdt)
            .ok_or("MONEY_OVERFLOW")?;
        let conservative_margin_usd = self.quote.total_usd;
        let source_digest = digest(&(
            if rules.instrument.instrument_type == okx_observation::InstrumentType::Futures {
                "okx.linear-usdt-futures-entry-sources/v1"
            } else {
                "okx.linear-usdt-swap-entry-sources/v1"
            },
            instrument,
            &rules.reference_generation,
            &rules.instrument,
            &fees.fee_generation,
            &snapshot.account_generation,
            &snapshot.account_uid_fingerprint,
            account,
            available,
            leverage,
        ))?;
        // Bind the exceptional sell proof to the exact resting price and
        // request semantics, not just to the common fee/account sources.
        let source_digest = if fixed_maker_sell {
            digest(&(
                if dated {
                    "okx.linear-usdt-futures-fixed-maker-sell/v1"
                } else {
                    "okx.linear-usdt-swap-fixed-maker-sell/v1"
                },
                source_digest,
                order_type,
                &plan.side,
                &plan.position_side,
                plan.quantity,
                plan.limit_price,
            ))?
        } else {
            source_digest
        };
        self.extra_immediate_fees = EntryCostEvidence::NotApplicable {
            basis: if fixed_maker_sell && dated {
                "linear-usdt-futures:fixed-maker-sell-fee-covered-by-quote"
            } else if fixed_maker_sell {
                "linear-usdt-swap:fixed-maker-sell-fee-covered-by-quote"
            } else if rules.instrument.instrument_type == okx_observation::InstrumentType::Futures {
                "linear-usdt-futures:maker-taker-fee-covered-by-quote"
            } else {
                "linear-usdt-swap:maker-taker-fee-covered-by-quote"
            },
            source_digest: source_digest.clone(),
        };
        self.borrowing = EntryCostEvidence::NotApplicable {
            basis: "authenticated-auto-loan-disabled-and-usdt-liabilities-zero",
            source_digest: source_digest.clone(),
        };
        self.collateral_or_margin = EntryCostEvidence::Proven {
            upper_usd: conservative_margin_usd,
            basis: "cross-margin-at-most-full-notional-plus-entry-fee-for-leverage-ge-one",
            source_digest: source_digest.clone(),
        };
        self.available_collateral = EntryAvailableCollateral::Proven {
            available_lower_usd: own_usd,
            basis: "account-usdt-min-available-equity-and-balance",
            source_digest,
        };
        Ok(self)
    }

    /// Only opening notional plus immediate opening fees consume entry budget.
    /// Margin is verified against a LOWER bound on own available funds, not
    /// added to entry spend. Borrowing is unsupported in the first Real lane.
    /// UNKNOWN in any independent dimension denies admission.
    pub(super) fn verified_fx_and_entry_fees(&self) -> Result<Option<(Decimal, Decimal)>, String> {
        let Some(fx_upper) = self.valuation.rate(self.quote.observed_usd_per_usdt)? else {
            return Ok(None);
        };
        let Some(fees_upper) = self.extra_immediate_fees.upper()? else {
            return Ok(None);
        };
        let Some(borrowing_upper) = self.borrowing.upper()? else {
            return Ok(None);
        };
        let Some(margin_upper) = self.collateral_or_margin.upper()? else {
            return Ok(None);
        };
        let Some(available_lower) = self.available_collateral.lower()? else {
            return Ok(None);
        };
        if borrowing_upper > Decimal::ZERO {
            return Err("ENTRY_BORROWING_UNSUPPORTED".into());
        }
        if margin_upper > available_lower {
            return Err("ENTRY_COLLATERAL_INSUFFICIENT".into());
        }
        Ok(Some((fx_upper, fees_upper)))
    }

    /// One pure arithmetic path is shared by SQL admission and later actual
    /// fill/bill settlement. The rate is frozen at admission, not a future FX upper.
    pub(super) fn proven_upper_usd(&self) -> Result<Option<Decimal>, String> {
        let Some((fx_upper, fixed_upper)) = self.verified_fx_and_entry_fees()? else {
            return Ok(None);
        };
        if self.quote.total_usdt <= Decimal::ZERO {
            return Err("ENTRY_SOURCE_INVALID".into());
        }
        let upper = self
            .quote
            .total_usdt
            .checked_mul(fx_upper)
            .ok_or("MONEY_OVERFLOW")?
            .round_dp_with_strategy(9, RoundingStrategy::ToPositiveInfinity);
        if upper != self.quote.total_usd {
            return Err("ENTRY_VALUATION_RECOMPUTE_MISMATCH".into());
        }
        upper
            .checked_add(fixed_upper)
            .ok_or_else(|| "MONEY_OVERFLOW".into())
            .map(Some)
    }

    /// After HELD, run the same source-backed assessment again using fresh
    /// account, fee, product and FX reads. A new source generation is allowed
    /// only when the previously reserved cost upper is still exactly valid.
    /// The immutable admission is the authority; this cannot increase it.
    pub(super) fn verify_held_entry_admission(
        &self,
        quote: &okx_trade_execution::EntryQuoteEvidence,
        admission: &okx_trade_execution::EntryAdmissionEvidence,
    ) -> Result<(), String> {
        if admission.schema != "okx.entry-admission/v2"
            || admission.account_key != quote.account_key
            || admission.installation_id != quote.installation_id
            || admission.intent_id != quote.intent_id
            || admission.plan_hash != quote.plan_hash
            || self.quote.total_usdt != quote.total_usdt
            || self.quote.total_usd != quote.total_usd
        {
            return Err("POST_ENTRY_ADMISSION_IDENTITY_CHANGED".into());
        }
        let (rate, additional_fees) = self
            .verified_fx_and_entry_fees()?
            .ok_or("POST_ENTRY_FINANCIAL_SOURCES_UNPROVEN")?;
        let current_upper = self
            .proven_upper_usd()?
            .ok_or("POST_ENTRY_FINANCIAL_SOURCES_UNPROVEN")?;
        if rate != admission.admission_usd_per_usdt
            || additional_fees != admission.other_entry_costs_upper_usd
            || current_upper != admission.entry_upper_usd
        {
            return Err("POST_ENTRY_ADMISSION_COST_CHANGED".into());
        }
        Ok(())
    }

    pub(super) fn missing_reasons(&self) -> Vec<&'static str> {
        [
            &self.extra_immediate_fees,
            &self.borrowing,
            &self.collateral_or_margin,
        ]
        .into_iter()
        .filter_map(EntryCostEvidence::reason)
        .chain(self.available_collateral.reason())
        .chain(self.valuation.reason())
        .collect()
    }
}

/// The common production source-backed assessor for a new linear USDT
/// entry. All instrument-specific parameters come from the authenticated
/// venue specification. Preview, initial RESERVE and post-HELD checks call
/// this producer; none may invent a Proven financial dimension.
pub(super) struct EntryAssessmentSources<'a> {
    pub(super) instrument: &'a str,
    pub(super) order_type: &'a str,
    pub(super) rules: &'a okx_observation::InstrumentRulesSnapshot,
    pub(super) fees: &'a okx_observation::FeeScheduleSnapshot,
    pub(super) account: &'a okx_api::AccountConfig,
    pub(super) snapshot: &'a okx_observation::AccountSnapshot,
    pub(super) conversion: &'a UsdConversion,
    pub(super) leverage: Decimal,
    pub(super) verified_uid: &'a str,
    pub(super) observed_at_ms: i64,
}

pub(super) fn assess_order(
    plan: &IntentPlan,
    sources: EntryAssessmentSources<'_>,
) -> Result<(EntryCostProof, Decimal), String> {
    let (quote, fee_rate) = verified_known_entry_quote(
        plan,
        sources.instrument,
        sources.rules,
        sources.fees,
        sources.conversion,
        &sources.snapshot.account_uid_fingerprint,
        sources.verified_uid,
        sources.observed_at_ms,
    )?;
    let proof =
        EntryCostProof::source_valued_candidate(quote, sources.conversion, sources.observed_at_ms)?
            .attest_linear_usdt_sources(
                plan,
                sources.order_type,
                sources.instrument,
                sources.rules,
                sources.fees,
                sources.account,
                sources.snapshot,
                sources.leverage,
            )?;
    Ok((proof, fee_rate))
}

/// E1.3: only a fully classified, independently sourced cost proof may
/// become a Worker RESERVE amount. The immutable SQL quote is the reference
/// for identity and exact arithmetic; a preview price or a hand-computed fee
/// must never be promoted into budget authority.
pub(super) fn reserve_entry_evidence(
    proof: &EntryCostProof,
    receipt: &okx_trade_execution::EntryQuoteEvidence,
    account_cap: Decimal,
) -> Result<Option<(Decimal, String)>, String> {
    if account_cap <= Decimal::ZERO {
        return Err("ENTRY_BUDGET_INVALID".into());
    }
    let independently_recomputed = quote(
        receipt.quantity,
        receipt.contract_value,
        receipt.limit_price,
        receipt.fee_rate,
        receipt.usd_per_usdt,
    )?;
    if receipt.schema != "okx.entry-known-quote/v1"
        || receipt.account_key.is_empty()
        || receipt.installation_id.is_empty()
        || receipt.intent_id.is_empty()
        || receipt.plan_hash.len() != 64
        || !receipt.plan_hash.bytes().all(|b| b.is_ascii_hexdigit())
        || receipt.reference_generation.is_empty()
        || receipt.fee_generation.is_empty()
        || receipt.conversion_digest.len() != 64
        || !receipt
            .conversion_digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
        || independently_recomputed != proof.quote
        || receipt.notional_usdt != independently_recomputed.notional_usdt
        || receipt.fee_usdt != independently_recomputed.fee_usdt
        || receipt.total_usdt != independently_recomputed.total_usdt
        || receipt.total_usd != independently_recomputed.total_usd
    {
        return Err("ENTRY_RESERVE_QUOTE_BINDING_MISMATCH".into());
    }
    proof.valuation.bind(receipt)?;
    let Some(upper) = proof.proven_upper_usd()? else {
        return Ok(None);
    };
    if upper <= Decimal::ZERO || upper < receipt.total_usd {
        return Err("ENTRY_RESERVE_BOUND_INVALID".into());
    }
    if upper > account_cap {
        return Err("ENTRY_RESERVE_ACCOUNT_CAP_EXCEEDED".into());
    }
    // The actual source evidence must be checked by its native owner BEFORE
    // creating Proven/NotApplicable variants. There is no such producer for
    // margin, borrowing, fee currency and frozen FX yet, so the production
    // path still yields None. Bind any future grant to the exact SQL quote,
    // its provenance and all classified dimensions in one canonical digest.
    let proof_digest = digest(&(
        "okx.entry-all-in-reserve/v1",
        &receipt.account_key,
        &receipt.installation_id,
        &receipt.intent_id,
        &receipt.plan_hash,
        receipt.policy_revision,
        &receipt.reference_generation,
        &receipt.fee_generation,
        &receipt.conversion_digest,
        &receipt.observed_at,
        &proof,
        exact(upper),
    ))?;
    Ok(Some((upper, proof_digest)))
}

/** Validate the native observer's instrument-specific fee generation and
 * receipt age. Both preview and execution must use this same source gate;
 * a correct maker/taker number from an old response is not current evidence.
 * This is only the known USDT quote fee, never the all-in debit authority.
 */
/// Shared source-bound known quote for preview and actual SQL planning.
/// Notional plus observed fee is NOT margin-account debit, and an equity
/// USD/USDT ratio is not a certified maximum FX conversion for a live order.
/// Consumers must retain EntryCostProof::Unknown until all additional
/// cost sources and the campaign opening balance are independently proven.
#[allow(clippy::too_many_arguments)] // One pure source gate; independent venue, fee, FX and identity facts.
pub(super) fn verified_known_entry_quote(
    plan: &IntentPlan,
    instrument: &str,
    rules: &okx_observation::InstrumentRulesSnapshot,
    fees: &okx_observation::FeeScheduleSnapshot,
    conversion: &UsdConversion,
    account_uid: &str,
    expected_uid: &str,
    observed_at_ms: i64,
) -> Result<(EntryQuote, Decimal), String> {
    plan::verify_entry_rules_match(rules, instrument, plan)?;
    let reference_time = jiff::Timestamp::from_str(&rules.source_received_at)
        .map_err(|_| "ENTRY_REFERENCE_SOURCE_TIME_INVALID")?
        .as_millisecond();
    if reference_time <= 0
        || reference_time > observed_at_ms
        || !crate::config::evidence_fresh(
            reference_time,
            observed_at_ms,
            crate::config::ACCOUNT_MAX_AGE_MS,
        )
    {
        return Err("ENTRY_REFERENCE_SOURCE_STALE".into());
    }
    if account_uid != expected_uid {
        return Err("ENTRY_QUOTE_ACCOUNT_IDENTITY_MISMATCH".into());
    }
    let fee_rate = verified_entry_fee_rate(
        fees,
        instrument,
        &rules.reference_generation,
        observed_at_ms,
    )?;
    let fx_time =
        i64::try_from(conversion.observed_at_ms).map_err(|_| "ENTRY_FX_TIMESTAMP_INVALID")?;
    if fx_time <= 0
        || fx_time > observed_at_ms
        || !crate::config::evidence_fresh(
            fx_time,
            observed_at_ms,
            crate::config::ACCOUNT_MAX_AGE_MS,
        )
    {
        return Err("ENTRY_FX_SOURCE_STALE".into());
    }
    if conversion.source_digest.len() != 64
        || !conversion
            .source_digest
            .bytes()
            .all(|c| c.is_ascii_hexdigit())
    {
        return Err("ENTRY_FX_SOURCE_DIGEST_INVALID".into());
    }
    let fx = dec(&conversion.usd_per_usdt)?;
    if fx <= Decimal::ZERO {
        return Err("ENTRY_FX_SOURCE_INVALID".into());
    }
    Ok((
        quote(
            plan.quantity,
            plan.contract_value,
            plan.limit_price,
            fee_rate,
            fx,
        )?,
        fee_rate,
    ))
}

pub(super) fn quote(
    qty: Decimal,
    ct: Decimal,
    price: Decimal,
    fee_rate: Decimal,
    fx: Decimal,
) -> Result<EntryQuote, String> {
    if qty <= Decimal::ZERO
        || ct <= Decimal::ZERO
        || price <= Decimal::ZERO
        || fee_rate < Decimal::ZERO
        || fx <= Decimal::ZERO
    {
        return Err("ENTRY_SOURCE_INVALID".into());
    }
    let notional_usdt = qty
        .checked_mul(ct)
        .and_then(|v| v.checked_mul(price))
        .ok_or("MONEY_OVERFLOW")?;
    let fee_usdt = notional_usdt
        .checked_mul(fee_rate)
        .ok_or("MONEY_OVERFLOW")?
        .round_dp_with_strategy(6, RoundingStrategy::ToPositiveInfinity);
    let total_usdt = notional_usdt
        .checked_add(fee_usdt)
        .ok_or("MONEY_OVERFLOW")?;
    let total_usd = total_usdt
        .checked_mul(fx)
        .ok_or("MONEY_OVERFLOW")?
        .round_dp_with_strategy(9, RoundingStrategy::ToPositiveInfinity);
    Ok(EntryQuote {
        quantity: qty,
        notional_usdt,
        fee_usdt,
        total_usdt,
        total_usd,
        observed_usd_per_usdt: fx,
    })
}

/// The Real account policy owns the required ceiling. A command may only tighten it.
/// No cap is inferred from the independent campaign LOSS limit or USDT notional.
#[allow(clippy::too_many_arguments)] // One bounded, pure pricing calculation; no owner or IO.
pub(super) fn size_order(
    sizing: &Sizing,
    increase: bool,
    lot: Decimal,
    minimum: Decimal,
    ct: Decimal,
    price: Decimal,
    per_contract_loss: Decimal,
    fx: Decimal,
    fee_rate: Decimal,
    entry_ceiling_usd: Option<Decimal>,
) -> Result<EntryQuote, String> {
    if lot <= Decimal::ZERO
        || minimum <= Decimal::ZERO
        || ct <= Decimal::ZERO
        || price <= Decimal::ZERO
        || fx <= Decimal::ZERO
        || fee_rate < Decimal::ZERO
    {
        return Err("ENTRY_SOURCE_INVALID".into());
    }
    let quantity = match sizing {
        Sizing::Contracts { contracts } => dec(contracts)?,
        Sizing::MaxLossUsd { max_loss_usd } => {
            if !increase || per_contract_loss <= Decimal::ZERO {
                return Err("LOSS_SIZING_REQUIRES_PROTECTED_INCREASE".into());
            }
            dec(max_loss_usd)? / fx / per_contract_loss
        }
        Sizing::EntryBudgetUsd { entry_budget_usd } => {
            if !increase {
                return Err("ENTRY_BUDGET_REQUIRES_INCREASE".into());
            }
            let divisor = ct
                .checked_mul(price)
                .and_then(|v| v.checked_mul(Decimal::ONE + fee_rate))
                .and_then(|v| v.checked_mul(fx))
                .ok_or("MONEY_OVERFLOW")?;
            dec(entry_budget_usd)? / divisor
        }
    };
    let mut qty = if matches!(sizing, Sizing::Contracts { .. }) {
        if (quantity / lot).fract() != Decimal::ZERO {
            return Err("QUANTITY_NOT_ON_VENUE_LOT".into());
        }
        quantity
    } else {
        (quantity / lot).floor() * lot
    };
    if let Some(cap) = entry_ceiling_usd.filter(|_| increase) {
        if cap <= Decimal::ZERO {
            return Err("ENTRY_BUDGET_INVALID".into());
        }
        let divisor = ct
            .checked_mul(price)
            .and_then(|v| v.checked_mul(Decimal::ONE + fee_rate))
            .and_then(|v| v.checked_mul(fx))
            .ok_or("MONEY_OVERFLOW")?;
        let cap_qty = (cap / divisor / lot).floor() * lot;
        if matches!(sizing, Sizing::Contracts { .. }) && qty > cap_qty {
            return Err("ENTRY_BUDGET_EXCEEDED".into());
        }
        qty = qty.min(cap_qty);
    }
    if qty < minimum || qty <= Decimal::ZERO {
        return Err(
            if matches!(sizing, Sizing::EntryBudgetUsd { .. }) || entry_ceiling_usd.is_some() {
                "ENTRY_BUDGET_BELOW_VENUE_MINIMUM"
            } else {
                "MINIMUM_SIZE_EXCEEDS_BUDGET"
            }
            .into(),
        );
    }
    let mut value = quote(
        qty,
        ct,
        price,
        if increase { fee_rate } else { Decimal::ZERO },
        fx,
    )?;
    if increase {
        if let Some(cap) = entry_ceiling_usd {
            while value.total_usd > cap && qty >= minimum + lot {
                qty -= lot;
                value = quote(qty, ct, price, fee_rate, fx)?;
            }
            if value.total_usd > cap {
                return Err("ENTRY_BUDGET_BELOW_VENUE_MINIMUM".into());
            }
        }
        if let Sizing::EntryBudgetUsd { entry_budget_usd } = sizing {
            let cap = dec(entry_budget_usd)?;
            while value.total_usd > cap && qty >= minimum + lot {
                qty -= lot;
                value = quote(qty, ct, price, fee_rate, fx)?;
            }
            if value.total_usd > cap {
                return Err("ENTRY_BUDGET_BELOW_VENUE_MINIMUM".into());
            }
        }
    }
    Ok(value)
}

/** Remaining cap after verified price-bound notional and rounded entry fee.
 * This is headroom for UNKNOWN other costs, NOT proof those costs are zero.
 * In particular it never grants an exchange POST or a risk reservation.
 */
pub(super) fn unproven_entry_cost_headroom(
    known_entry_usd: Decimal,
    entry_ceiling_usd: Option<Decimal>,
) -> Result<Option<Decimal>, String> {
    let Some(cap) = entry_ceiling_usd else {
        return Ok(None);
    };
    if known_entry_usd <= Decimal::ZERO || cap <= Decimal::ZERO {
        return Err("ENTRY_SOURCE_INVALID".into());
    }
    let remaining = cap.checked_sub(known_entry_usd).ok_or("MONEY_OVERFLOW")?;
    if remaining < Decimal::ZERO {
        return Err("ENTRY_BUDGET_EXCEEDED".into());
    }
    Ok(Some(remaining))
}

#[cfg(test)]
#[path = "entry_budget_tests.rs"]
mod tests;
