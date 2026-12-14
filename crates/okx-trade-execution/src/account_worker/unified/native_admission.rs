//! Actual producer observations are data; original SQL sources and activation
//! remain mandatory. No public constructor for VerifiedCensus or send claims.
use super::*;
use crate::risk::{
    model::{PostCausalProof, RiskProposal},
    money::RiskAmount,
};
use crate::{AccountStore, CentralReceipt, CommittedVenueSend, StoreError, StoreResult};
use std::collections::BTreeMap;
#[derive(Debug, Clone)]
pub struct ReportedRiskCensus {
    pub source_digest: String,
    pub generated_at_ms: CensusObservedAtMs,
    pub read_floor_ms: CensusReadFloorMs,
    pub occupied: BTreeMap<String, String>,
    pub cumulative_loss_usd: BTreeMap<String, String>,
}
#[derive(Debug, Clone)]
pub struct NativeReserveRequest {
    pub venue: String,
    pub uid: String,
    pub run_id: AdmissionRunId,
    pub intent_id: AdmissionIntentId,
    pub strategy_id: String,
    pub instrument_id: String,
    pub plan_sha256: String,
    pub entry_proof_digest: String,
    pub conversion_digest: String,
    pub conversion_rate: String,
    pub loss_usdt: crate::risk::UsdtLoss,
    pub loss_usd: crate::risk::UsdLoss,
    pub entry_upper_usd: crate::risk::UsdEntryUpper,
    pub native_incarnation: String,
    pub conversion_observed_at_ms: i64,
    pub policy_revision: u64,
}
/// Internal Engine producer boundary, never a public MCP request or send grant.
#[derive(Debug, Clone)]
pub struct NativeCashReserveRequest {
    pub uid: String,
    pub run_id: AdmissionRunId,
    pub intent_id: AdmissionIntentId,
    pub plan_sha256: String,
    pub policy_revision: u64,
    pub native_incarnation: String,
    pub current: crate::risk::CashSpotBuyInput,
    pub sources: crate::CashSpotPlanSources,
}
#[derive(Debug, Clone)]
pub struct NativePostRequest {
    pub strategy_finance: Option<crate::FinancialAdmissionRequest>,
    pub reservation_key: AdmissionReservationKey,
    pub plan_sha256: String,
    pub source_proof_digest: String,
    pub policy_revision: u64,
    pub expected_sequence: u64,
    pub census: ReportedRiskCensus,
    pub causal: PostCausalProof,
}
#[expect(
    clippy::large_enum_variant,
    reason = "Keep the bounded 232-byte durable receipt inline instead of allocating on every admitted order."
)]
pub enum NativeReserveDecision {
    Held {
        receipt: CentralReceipt,
        book_sequence: u64,
        policy_revision: u64,
    },
    Denied {
        reason: String,
    },
}
pub enum NativePostDecision {
    Authorized {
        claim: CommittedVenueSend,
        book_sequence: u64,
        existing_modelled_loss_usdt: String,
    },
    Denied {
        reason: String,
    },
}
fn amount(v: &str) -> StoreResult<RiskAmount> {
    RiskAmount::parse(v).map_err(|_| StoreError::Invalid("NATIVE_ADMISSION_MONEY_INVALID"))
}
fn verify_reserved_loss(
    planned_loss_usd: rust_decimal::Decimal,
    rate: rust_decimal::Decimal,
    loss_usdt: &str,
    loss_usd: &str,
) -> StoreResult<()> {
    let expected = crate::risk::native_reserved_loss(planned_loss_usd, rate)?;
    if amount(loss_usdt)? != amount(&expected.usdt.checked_canonical()?)?
        || amount(loss_usd)? != amount(&expected.usd.checked_canonical()?)?
    {
        return Err(StoreError::Invalid("NATIVE_RESERVE_ORIGINAL_LOSS_MISMATCH"));
    }
    Ok(())
}
pub(crate) fn bind_census(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
    campaign: &str,
    reported: &ReportedRiskCensus,
    now: i64,
) -> StoreResult<crate::risk::VerifiedCensus> {
    let generated_at_ms = reported.generated_at_ms.raw_millis();
    let read_floor_ms = reported.read_floor_ms.raw_millis();
    if generated_at_ms <= 0
        || generated_at_ms > now
        || now - generated_at_ms > 5000
        || read_floor_ms <= 0
        || read_floor_ms > generated_at_ms
        || reported.source_digest.len() != 64
        || !reported
            .source_digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(StoreError::Invalid("NATIVE_ADMISSION_CENSUS_INVALID"));
    }
    let (generation, policy_revision):(i64,i64)=tx.query_row("SELECT generation,policy_revision FROM risk_meta WHERE installation_id=?1 AND campaign_id=?2 AND singleton=1",rusqlite::params![installation,campaign],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let mut q=tx.prepare("SELECT account_key FROM risk_policy_account WHERE installation_id=?1 AND campaign_id=?2 ORDER BY account_key")?;
    let accounts = q
        .query_map(rusqlite::params![installation, campaign], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if accounts.is_empty()
        || accounts.len() > 32
        || accounts.iter().ne(reported.occupied.keys())
        || accounts.iter().ne(reported.cumulative_loss_usd.keys())
    {
        return Err(StoreError::Invalid("NATIVE_ADMISSION_COHORT_MISMATCH"));
    }
    for (account_index, account) in accounts.iter().enumerate() {
        let scope = Some((installation, account.as_str()));
        let policy = AccountStore::account_policy_sql(tx, scope)?;
        if policy.campaign_id != campaign || policy.revision != policy_revision {
            return Err(StoreError::Invalid(
                "NATIVE_ADMISSION_ACCOUNT_POLICY_MISMATCH",
            ));
        }
        let financial = AccountStore::financial_risk_sql(tx, scope, now, None)?;
        if !financial.nav_complete || financial.source_as_of < read_floor_ms {
            // Numeric, scoped operands of the original safety decision.
            // No account identifier, money, or raw source data is logged.
            eprintln!(
                "OKX_NATIVE_ADMISSION_NAV_REFUSAL_V1 account_index={account_index} nav_complete={} nav_as_of_ms={} census_floor_ms={read_floor_ms} census_generated_ms={generated_at_ms} owner_now_ms={now}",
                financial.nav_complete,
                financial.source_as_of
            );
            return Err(StoreError::Invalid(
                "NATIVE_ADMISSION_FINANCIAL_SOURCE_INCOMPLETE",
            ));
        }
        if amount(&policy.campaign_loss.to_string())?
            != amount(&reported.cumulative_loss_usd[account])?
        {
            return Err(StoreError::Invalid("NATIVE_ADMISSION_LOSS_SOURCE_MISMATCH"));
        }
        // The current certified producer accepts managed positions only;
        // their occupancy is already represented by local risk reservations.
        // Nonzero external occupancy needs a future independently bound source.
        if !amount(&reported.occupied[account])?.is_zero() {
            return Err(StoreError::Invalid(
                "NATIVE_ADMISSION_EXTERNAL_OCCUPANCY_UNPROVEN",
            ));
        }
    }
    let parse = |m: &BTreeMap<String, String>| {
        m.iter()
            .map(|(k, v)| Ok((k.clone(), amount(v)?)))
            .collect::<StoreResult<BTreeMap<_, _>>>()
    };
    Ok(crate::risk::VerifiedCensus {
        complete: true,
        generation: u64::try_from(generation)
            .ok()
            .filter(|g| *g > 0)
            .ok_or(StoreError::Invalid("NATIVE_ADMISSION_GENERATION_INVALID"))?,
        source_digest: reported.source_digest.clone(),
        generated_at_ms,
        read_floor_ms,
        occupied: parse(&reported.occupied)?,
        cumulative_loss_usd: parse(&reported.cumulative_loss_usd)?,
    })
}
// The attempt receipt belongs to the same sole SQL owner as the reserve.
// A committed HELD or DENIED decision retains the original marker; a failed
// transaction cannot leave an ambiguous attempt without a decision.
fn bind_reported_reserve_attempt(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
    receipt: &CentralReceipt,
    request_hash: &str,
    now: i64,
) -> StoreResult<()> {
    let scope = Some((installation, receipt.account_key.as_str()));
    let operation = format!("risk-reserve:{}", receipt.intent_id);
    if let Some(prior) = AccountStore::operation_sql(tx, scope, &operation)? {
        if prior.kind != "RISK_RESERVE_ATTEMPT"
            || prior.request_hash != request_hash
            || prior.result_ref != receipt.reservation_key
        {
            return Err(StoreError::Invalid("RESERVE_ATTEMPT_IDEMPOTENCY_CONFLICT"));
        }
        // An exact replay must preserve the first committed marker time.
        return Ok(());
    }
    AccountStore::mark_reserve_attempt_sql(
        tx,
        scope,
        &receipt.intent_id,
        &receipt.reservation_key,
        now,
    )
}

pub(crate) fn reserve_reported_sql(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
    campaign: &str,
    request: NativeReserveRequest,
    reported: ReportedRiskCensus,
    now: i64,
) -> StoreResult<NativeReserveDecision> {
    let account = format!("{}:real:{}", request.venue, request.uid);
    let source = AccountStore::reserve_source_sql(
        tx,
        Some((installation, &account)),
        request.intent_id.as_str(),
    )?;
    if source.intent.plan_hash != request.plan_sha256
        || source.intent.plan.strategy_instance != request.strategy_id
        || source.intent.instrument_id != request.instrument_id
        || source.intent.policy_revision as u64 != request.policy_revision
        || amount(&source.admission.entry_upper_usd.to_string())?
            != *request.entry_upper_usd.amount()
        || source.admission.entry_proof_digest != request.entry_proof_digest
        || amount(&source.admission.admission_usd_per_usdt.to_string())?
            != amount(&request.conversion_rate)?
    {
        return Err(StoreError::Invalid(
            "NATIVE_RESERVE_ORIGINAL_SOURCE_MISMATCH",
        ));
    }
    verify_reserved_loss(
        source.intent.plan.planned_loss_usd,
        source.admission.admission_usd_per_usdt,
        &request.loss_usdt.checked_canonical()?,
        &request.loss_usd.checked_canonical()?,
    )?;
    let census = bind_census(tx, installation, campaign, &reported, now)?;
    let denial_intent = request.intent_id.as_str().to_owned();
    let denial_plan = request.plan_sha256.clone();
    let denial_entry = request.entry_upper_usd.checked_canonical()?;
    let denial_loss = request.loss_usd.checked_canonical()?;
    let input = crate::risk::ReserveInput {
        venue: request.venue,
        uid: request.uid,
        run_id: request.run_id.into_string(),
        intent_id: request.intent_id.into_string(),
        strategy_id: request.strategy_id,
        instrument_id: request.instrument_id,
        plan_sha256: request.plan_sha256,
        entry_proof_digest: request.entry_proof_digest,
        conversion_digest: request.conversion_digest,
        conversion_observed_at_ms: request.conversion_observed_at_ms,
        conversion_rate: amount(&request.conversion_rate)?,
        native_incarnation: request.native_incarnation,
        proposal: RiskProposal {
            loss_usdt: request.loss_usdt.amount().clone(),
            loss_usd: request.loss_usd.amount().clone(),
            entry_upper_usd: request.entry_upper_usd.amount().clone(),
        },
        policy_revision: request.policy_revision,
        now_ms: now,
    };
    let receipt = super::native_reservation_receipt_sql(tx, installation, campaign, &input)?;
    bind_reported_reserve_attempt(tx, installation, &receipt, &source.intent.request_hash, now)?;
    match super::apply_original_unified_finance_transaction(
        tx,
        installation,
        UnifiedFinanceWrite::ReserveNative {
            campaign: campaign.into(),
            input,
            census,
        },
    )? {
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::Reserved {
            book_sequence,
            ..
        }) => Ok(NativeReserveDecision::Held {
            receipt,
            book_sequence,
            policy_revision: request.policy_revision,
        }),
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::Denied { reason }) => {
            let scope = Some((installation, account.as_str()));
            let operation_id = format!("reserve-denied:{denial_intent}");
            if let Some(prior) = AccountStore::operation_sql(tx, scope, &operation_id)? {
                let fact = super::operation_diagnostics::decode_budget_denial(
                    &prior,
                    installation,
                    &account,
                    &denial_intent,
                    &denial_plan,
                )?;
                if fact.campaign_id != campaign
                    || fact.policy_revision != request.policy_revision
                    || amount(&fact.requested_entry_usd)? != amount(&denial_entry)?
                    || amount(&fact.requested_loss_usd)? != amount(&denial_loss)?
                {
                    return Err(StoreError::Invalid("NATIVE_DENIAL_EVIDENCE_INVALID"));
                }
            } else {
                let summary =
                    crate::risk::read_unified_campaign_summary(tx, installation, campaign)
                        .map_err(StoreError::Invalid)?;
                let fact = super::operation_diagnostics::NativeBudgetDenial {
                    installation_id: installation.into(),
                    account_key: account.clone(),
                    campaign_id: campaign.into(),
                    intent_id: denial_intent,
                    plan_hash: denial_plan.clone(),
                    policy_revision: summary.policy_revision,
                    book_sequence: summary.book_sequence,
                    reason: reason.clone(),
                    requested_entry_usd: denial_entry,
                    requested_loss_usd: denial_loss,
                    remaining_entry_usd: summary.remaining_entry_usd,
                    remaining_loss_usd: summary.remaining_loss_usd,
                    census_source_digest: reported.source_digest,
                    census_as_of_ms: reported.generated_at_ms.raw_millis(),
                    census_read_floor_ms: reported.read_floor_ms.raw_millis(),
                    observed_at_ms: now,
                };
                let encoded = serde_json::to_string(&fact)
                    .map_err(|_| StoreError::Invalid("NATIVE_DENIAL_EVIDENCE_INVALID"))?;
                if encoded.len() > 4096 {
                    return Err(StoreError::Invalid("NATIVE_DENIAL_EVIDENCE_INVALID"));
                }
                AccountStore::operation_receipt_sql(
                    tx,
                    scope,
                    &operation_id,
                    &denial_plan,
                    "RESERVE_DENIED",
                    &encoded,
                    now,
                )?;
            }
            Ok(NativeReserveDecision::Denied { reason })
        }
        _ => Err(StoreError::Invalid("NATIVE_RESERVE_RECEIPT_UNEXPECTED")),
    }
}
/// Derive all requested money from the persisted cash plan, never from
/// the caller's claimed budget proposal. The existing risk owner rechecks
/// the actual peer debits under the same writer lock.
fn reserve_cash_spot_reported_sql(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
    campaign: &str,
    request: NativeCashReserveRequest,
    reported: ReportedRiskCensus,
    now: i64,
) -> StoreResult<NativeReserveDecision> {
    use sha2::{Digest, Sha256};
    let account = format!("okx:real:{}", request.uid);
    let intent = AccountStore::lookup_product_intent_sql(
        tx,
        (installation, &account),
        &crate::TradeIntentLookup::IntentId(request.intent_id.as_str().to_owned()),
    )?
    .ok_or(StoreError::Invalid("SPOT_RESERVE_INTENT_MISSING"))?;
    let crate::TradeIntentReadback::CashSpot(intent) = intent else {
        return Err(StoreError::Invalid("SPOT_RESERVE_PLAN_REQUIRED"));
    };
    if intent.plan_hash != request.plan_sha256
        || u64::try_from(intent.policy_revision).ok() != Some(request.policy_revision)
        || intent.plan.strategy_instance != "manual"
        || !intent.risk_increase
        || !matches!(
            intent.state,
            crate::IntentState::Prepared | crate::IntentState::Reserved
        )
        || intent.deadline <= now
    {
        return Err(StoreError::Invalid("SPOT_RESERVE_INTENT_SOURCE_MISMATCH"));
    }
    let (entry, loss) = intent.plan.purchase.native_usdt_reservation_amounts(
        intent.plan.stop_price,
        intent.plan.max_slippage_bps,
        intent.plan.effective_entry_cap_usd,
    )?;
    let entry_proof = serde_json::to_vec(&(
        "okx.cash-reserve-observation/v1",
        installation,
        &account,
        &intent.plan_hash,
        &request.current,
        &request.sources,
    ))
    .map_err(|_| StoreError::Invalid("SPOT_RESERVE_SOURCE_ENCODING"))?;
    let conversion = serde_json::to_vec(&(
        "okx.cash-reserve-valuation/v1",
        installation,
        &account,
        intent.plan.purchase.quote_currency(),
        request.sources.funds_received_at_ms,
        request.current.usd_per_quote.normalize(),
    ))
    .map_err(|_| StoreError::Invalid("SPOT_RESERVE_SOURCE_ENCODING"))?;
    let input = crate::risk::ReserveInput {
        venue: "okx".into(),
        uid: request.uid,
        run_id: request.run_id.into_string(),
        intent_id: request.intent_id.into_string(),
        strategy_id: intent.plan.strategy_instance.clone(),
        instrument_id: intent.instrument_id.clone(),
        plan_sha256: request.plan_sha256,
        entry_proof_digest: format!("{:x}", Sha256::digest(entry_proof)),
        conversion_digest: format!("{:x}", Sha256::digest(conversion)),
        conversion_observed_at_ms: request.sources.funds_received_at_ms,
        conversion_rate: amount(&request.current.usd_per_quote.normalize().to_string())?,
        native_incarnation: request.native_incarnation,
        proposal: RiskProposal {
            loss_usdt: loss.usdt.amount().clone(),
            loss_usd: loss.usd.amount().clone(),
            entry_upper_usd: entry.amount().clone(),
        },
        policy_revision: request.policy_revision,
        now_ms: now,
    };
    let census = bind_census(tx, installation, campaign, &reported, now)?;
    let receipt = super::native_reservation_receipt_sql(tx, installation, campaign, &input)?;
    bind_reported_reserve_attempt(tx, installation, &receipt, &intent.request_hash, now)?;
    match super::apply_original_unified_finance_transaction(
        tx,
        installation,
        UnifiedFinanceWrite::ReserveCashSpot {
            campaign: campaign.into(),
            input,
            census,
            observation: Box::new((request.current, request.sources)),
        },
    )? {
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::Reserved {
            book_sequence,
            ..
        }) => Ok(NativeReserveDecision::Held {
            receipt,
            book_sequence,
            policy_revision: request.policy_revision,
        }),
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::Denied { reason }) => {
            Ok(NativeReserveDecision::Denied { reason })
        }
        _ => Err(StoreError::Invalid("NATIVE_RESERVE_RECEIPT_UNEXPECTED")),
    }
}

impl UnifiedFinanceHandle {
    /// Cash admission shares the existing native authority and one writer.
    /// No venue mutation is possible through this API.
    pub async fn reserve_cash_spot_reported(
        &self,
        deadline: std::time::Instant,
        campaign: String,
        request: NativeCashReserveRequest,
        census: ReportedRiskCensus,
    ) -> StoreResult<NativeReserveDecision> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let result = reserve_cash_spot_reported_sql(
                &tx,
                &installation,
                &campaign,
                request,
                census,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(result)
        })
        .await
    }

    pub async fn reserve_reported(
        &self,
        deadline: std::time::Instant,
        campaign: String,
        request: NativeReserveRequest,
        census: ReportedRiskCensus,
    ) -> StoreResult<NativeReserveDecision> {
        let installation = self.installation.clone();
        self.submit_before(
            Some(deadline.min(std::time::Instant::now() + std::time::Duration::from_secs(10))),
            move |db| {
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                require_verified_live_finance_authority(&tx, &installation)?;
                let result = reserve_reported_sql(
                    &tx,
                    &installation,
                    &campaign,
                    request,
                    census,
                    super::opening_ingress::owner_now_ms()?,
                )?;
                tx.commit().map_err(|_| {
                    StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
                })?;
                Ok(result)
            },
        )
        .await
    }
    /// Cash uses the same BEGIN_POST and capability construction. A
    /// second, post-HELD signed observation is mandatory for a cash buy.
    pub async fn begin_cash_spot_post_reported(
        &self,
        deadline: std::time::Instant,
        campaign: String,
        request: NativePostRequest,
        current: crate::risk::CashSpotBuyInput,
        sources: crate::CashSpotPlanSources,
    ) -> StoreResult<NativePostDecision> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            begin_post_with_cash_observation(
                db,
                installation,
                campaign,
                request,
                Some((current, sources)),
            )
        })
        .await
    }

    pub async fn begin_post_reported(
        &self,
        deadline: std::time::Instant,
        campaign: String,
        request: NativePostRequest,
    ) -> StoreResult<NativePostDecision> {
        let installation = self.installation.clone();
        self.submit_before(
            Some(deadline.min(std::time::Instant::now() + std::time::Duration::from_secs(10))),
            move |db| begin_post_reported_on_connection(db, installation, campaign, request),
        )
        .await
    }
}

// The complete synchronous owner operation: capability construction follows COMMIT.
pub(super) fn begin_post_reported_on_connection(
    db: &mut rusqlite::Connection,
    installation: String,
    campaign: String,
    request: NativePostRequest,
) -> StoreResult<NativePostDecision> {
    begin_post_with_cash_observation(db, installation, campaign, request, None)
}

fn begin_post_with_cash_observation(
    db: &mut rusqlite::Connection,
    installation: String,
    campaign: String,
    mut request: NativePostRequest,
    cash: Option<(crate::risk::CashSpotBuyInput, crate::CashSpotPlanSources)>,
) -> StoreResult<NativePostDecision> {
    let started = std::time::Instant::now();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let begin_ms = started.elapsed().as_millis();
    let permission_started = std::time::Instant::now();
    require_verified_live_finance_authority(&tx, &installation)?;
    let permission_ms = permission_started.elapsed().as_millis();
    let apply_started = std::time::Instant::now();
    let commit = |tx: rusqlite::Transaction<'_>| -> StoreResult<()> {
        let apply_ms = apply_started.elapsed().as_millis();
        let commit_started = std::time::Instant::now();
        let committed = tx.commit();
        let commit_ms = commit_started.elapsed().as_millis();
        if started.elapsed() >= std::time::Duration::from_millis(250) || committed.is_err() {
            eprintln!(
                "OKX_FINANCE_WRITE_PHASE_V1 operation=write.BeginPost begin_ms={begin_ms} permission_ms={permission_ms} apply_ms={apply_ms} commit_ms={commit_ms} success={}",
                committed.is_ok()
            );
        }
        committed.map_err(|_| StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY"))
    };
    let now = super::opening_ingress::owner_now_ms()?;
    let census = bind_census(&tx, &installation, &campaign, &request.census, now)?;
    // Identify the actual reservation with an indexed lookup. Preserve the
    // original RiskBook path for manual orders and absent/replayed keys.
    // Named orders must present their complete post-HELD financial request.
    use rusqlite::OptionalExtension;
    let subject: Option<(String, String, String)> = tx
        .query_row(
            "SELECT account_key,intent_id,strategy_id FROM risk_entries
             WHERE installation_id=?1 AND campaign_id=?2 AND reservation_key=?3",
            rusqlite::params![installation, campaign, request.reservation_key.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    // Only a still-HELD cash reservation can mint a first claim.
    // Previously posted/released reservations keep the original CAS denial.
    let cash_held: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT e.account_key,e.intent_id,e.held_at_ms FROM risk_entries e
             JOIN intent_plans p ON p.installation_id=e.installation_id
              AND p.account_key=e.account_key AND p.intent_id=e.intent_id
             WHERE e.installation_id=?1 AND e.campaign_id=?2
               AND e.reservation_key=?3 AND e.state='HELD' AND p.product='spot'",
            rusqlite::params![installation, campaign, request.reservation_key.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((account, intent, held_at)) = cash_held {
        let (current, sources) = cash
            .as_ref()
            .ok_or(StoreError::Invalid("SPOT_POST_HELD_OBSERVATION_REQUIRED"))?;
        AccountStore::verify_cash_post_sources_sql(
            &tx,
            (&installation, &account),
            &intent,
            &request.plan_sha256,
            held_at,
            now,
            current,
            sources,
        )?;
        use sha2::{Digest, Sha256};
        let evidence = serde_json::to_vec(&(
            "okx.cash-post-observation/v1",
            &installation,
            &account,
            &intent,
            &request.plan_sha256,
            request.reservation_key.as_str(),
            held_at,
            &request.source_proof_digest,
            current,
            sources,
        ))
        .map_err(|_| StoreError::Invalid("SPOT_POST_SOURCE_ENCODING"))?;
        request.source_proof_digest = format!("{:x}", Sha256::digest(evidence));
    } else if cash.is_some() {
        return Err(StoreError::Invalid("SPOT_POST_HELD_RESERVATION_REQUIRED"));
    }
    match subject {
        Some((account, intent_id, strategy)) if strategy != "manual" => {
            let scope = (&*installation, &*account);
            let intent = AccountStore::find_intent_sql(&tx, Some(scope), "intent_id", &intent_id)?
                .ok_or(StoreError::Invalid("POST_FINANCIAL_INTENT_MISSING"))?;
            let revision = i64::try_from(request.policy_revision)
                .map_err(|_| StoreError::Invalid("POST_STRATEGY_FINANCE_POLICY_CHANGED"))?;
            let current: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM account_policy p
                 JOIN risk_meta m ON m.installation_id=p.installation_id
                 AND m.campaign_id=p.campaign_id AND m.singleton=1
                 WHERE p.installation_id=?1 AND p.account_key=?2 AND p.singleton=1
                 AND p.campaign_id=?3 AND p.revision=?4 AND m.policy_revision=?4)",
                rusqlite::params![installation, account, campaign, revision],
                |row| row.get(0),
            )?;
            if !current
                || intent.policy_revision != revision
                || intent.plan_hash != request.plan_sha256
                || intent.plan.strategy_instance != strategy
            {
                return Err(StoreError::Invalid("POST_STRATEGY_FINANCE_POLICY_CHANGED"));
            }
            if let Some(reason) = AccountStore::check_strategy_post_admission_sql(
                &tx,
                scope,
                &intent,
                request.strategy_finance.as_ref(),
                now,
            )? {
                // Preserve risk stops only under the current policy. No
                // RiskBook or AccountStore POST transition has been attempted.
                commit(tx)?;
                return Ok(NativePostDecision::Denied { reason });
            }
        }
        _ if request.strategy_finance.is_some() => {
            return Err(StoreError::Invalid(
                "POST_STRATEGY_FINANCE_BINDING_MISMATCH",
            ));
        }
        _ => {}
    }
    let input = crate::risk::PostFenceInput {
        reservation_key: request.reservation_key.as_str().to_owned(),
        plan_sha256: request.plan_sha256.clone(),
        policy_revision: request.policy_revision,
        expected_sequence: request.expected_sequence,
        now_ms: now,
        source_proof_digest: request.source_proof_digest,
        census,
        causal: request.causal,
    };
    let decision = apply_original_unified_finance_transaction(
        &tx,
        &installation,
        UnifiedFinanceWrite::BeginPost {
            campaign: campaign.clone(),
            input,
        },
    )?;
    match decision {
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::PostAuthorized {
            book_sequence,
            existing_modelled_loss_usdt,
            ..
        }) => {
            let (account, intent): (String, String) = tx.query_row(
                "SELECT account_key,intent_id FROM risk_entries
             WHERE installation_id=?1 AND campaign_id=?2
             AND reservation_key=?3 AND plan_sha256=?4 AND state='POSTED'",
                rusqlite::params![
                    installation,
                    campaign,
                    request.reservation_key.as_str(),
                    request.plan_sha256
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            commit(tx)?;
            Ok(NativePostDecision::Authorized {
                claim: CommittedVenueSend::after_commit(
                    installation,
                    account,
                    intent,
                    request.plan_sha256,
                ),
                book_sequence,
                existing_modelled_loss_usdt,
            })
        }
        UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::Denied { reason }) => {
            commit(tx)?;
            Ok(NativePostDecision::Denied { reason })
        }
        _ => Err(StoreError::Invalid("NATIVE_POST_RECEIPT_UNEXPECTED")),
    }
}

#[cfg(test)]
mod sizing_tests {
    use super::*;
    fn dec(value: &str) -> rust_decimal::Decimal {
        value.parse().unwrap()
    }

    #[test]
    fn original_plan_rejects_self_consistent_under_reserve() {
        assert!(matches!(
            verify_reserved_loss(dec("5"), dec("1"), "1", "1"),
            Err(StoreError::Invalid("NATIVE_RESERVE_ORIGINAL_LOSS_MISMATCH"))
        ));
        assert!(verify_reserved_loss(dec("5"), dec("1"), "5.00", "5.0").is_ok());
    }

    #[test]
    fn non_parity_fx_requires_same_exact_native_product() {
        let expected = crate::risk::native_reserved_loss(dec("1"), dec("1.123456789")).unwrap();
        let usdt = expected.usdt.checked_canonical().unwrap();
        let usd = expected.usd.checked_canonical().unwrap();
        assert!(verify_reserved_loss(dec("1"), dec("1.123456789"), &usdt, &usd).is_ok());
        assert!(verify_reserved_loss(dec("1"), dec("1.123456789"), &usdt, "1.000000001").is_err());
        assert!(verify_reserved_loss(dec("1"), dec("1.123456789"), "0.1", "0.1123456789").is_err());
    }
}

#[cfg(test)]
mod census_tests {
    use super::*;
    const INSTALLATION: &str = "census-installation";
    const CAMPAIGN: &str = "census-campaign";
    const ACCOUNT: &str = "okx:real:account-a";
    const NOW: i64 = 20_000;

    fn original_sources() -> rusqlite::Connection {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        // Use the original schema and original AccountStore read functions.
        // No finance activation receipt is created; these are read-only tests.
        db.execute_batch(include_str!("../../../schema/finance-unified-v1.sql"))
            .unwrap();
        db.execute(
            "INSERT INTO account_meta VALUES(1,?1,?2,2,1,'test','init','test')",
            rusqlite::params![ACCOUNT, INSTALLATION],
        )
        .unwrap();
        db.execute(
            "INSERT INTO account_policy VALUES(?1,?2,1,7,0,?3,'10','2.5')",
            rusqlite::params![INSTALLATION, ACCOUNT, CAMPAIGN],
        )
        .unwrap();
        db.execute(
            "INSERT INTO nav_watermarks VALUES(?1,?2,'account','100','100',?3,'COMPLETE')",
            rusqlite::params![INSTALLATION, ACCOUNT, NOW],
        )
        .unwrap();
        db.execute("INSERT INTO risk_meta VALUES(1,?1,?2,7,3,0,1,'10','0','10','0','0','10','0','0','0','0')",
            rusqlite::params![CAMPAIGN, INSTALLATION]).unwrap();
        db.execute(
            "INSERT INTO risk_account_occupied VALUES(?1,?2,?3,'0')",
            rusqlite::params![INSTALLATION, CAMPAIGN, ACCOUNT],
        )
        .unwrap();
        db.execute(
            "INSERT INTO risk_policy_account VALUES(?1,?2,?3,'10','10','10')",
            rusqlite::params![INSTALLATION, CAMPAIGN, ACCOUNT],
        )
        .unwrap();
        db
    }

    fn reported() -> ReportedRiskCensus {
        ReportedRiskCensus {
            source_digest: "a".repeat(64),
            generated_at_ms: CensusObservedAtMs::new(NOW).unwrap(),
            read_floor_ms: CensusReadFloorMs::new(NOW - 1).unwrap(),
            occupied: BTreeMap::from([(ACCOUNT.into(), "0".into())]),
            cumulative_loss_usd: BTreeMap::from([(ACCOUNT.into(), "2.5".into())]),
        }
    }

    fn check(
        db: &mut rusqlite::Connection,
        source: &ReportedRiskCensus,
    ) -> StoreResult<crate::risk::VerifiedCensus> {
        let tx = db.transaction().unwrap();
        let before = tx.total_changes();
        let result = bind_census(&tx, INSTALLATION, CAMPAIGN, source, NOW);
        assert_eq!(
            tx.total_changes(),
            before,
            "census verification must not write"
        );
        result
    }

    #[test]
    fn native_census_accepts_original_financial_and_policy_sources_without_writes() {
        let mut db = original_sources();
        let verified = check(&mut db, &reported()).unwrap();
        assert!(verified.complete);
        assert_eq!(verified.generation, 3);
        assert_eq!(
            verified.cumulative_loss_usd[ACCOUNT].canonical().unwrap(),
            "2.5"
        );
    }

    #[test]
    fn native_census_rejects_missing_stale_incomplete_or_pre_floor_nav() {
        for sql in [
            "DELETE FROM nav_watermarks",
            "UPDATE nav_watermarks SET time=14999",
            "UPDATE nav_watermarks SET coverage='PARTIAL'",
            "UPDATE nav_watermarks SET time=19998",
        ] {
            let mut db = original_sources();
            db.execute_batch(sql).unwrap();
            assert!(matches!(
                check(&mut db, &reported()),
                Err(StoreError::Invalid(
                    "NATIVE_ADMISSION_FINANCIAL_SOURCE_INCOMPLETE"
                ))
            ));
        }
    }

    #[test]
    fn native_census_rejects_wrong_loss_foreign_roster_or_unproven_external_occupancy() {
        let mut db = original_sources();
        let mut source = reported();
        source
            .cumulative_loss_usd
            .insert(ACCOUNT.into(), "1".into());
        assert!(matches!(
            check(&mut db, &source),
            Err(StoreError::Invalid("NATIVE_ADMISSION_LOSS_SOURCE_MISMATCH"))
        ));
        source = reported();
        source.occupied.insert("foreign-account".into(), "0".into());
        assert!(matches!(
            check(&mut db, &source),
            Err(StoreError::Invalid("NATIVE_ADMISSION_COHORT_MISMATCH"))
        ));
        source = reported();
        source.occupied.insert(ACCOUNT.into(), "1".into());
        assert!(matches!(
            check(&mut db, &source),
            Err(StoreError::Invalid(
                "NATIVE_ADMISSION_EXTERNAL_OCCUPANCY_UNPROVEN"
            ))
        ));
    }

    #[test]
    fn native_census_rejects_campaign_or_revision_mismatch() {
        for sql in [
            "UPDATE account_policy SET campaign_id='foreign'",
            "UPDATE account_policy SET revision=6",
        ] {
            let mut db = original_sources();
            db.execute_batch(sql).unwrap();
            assert!(matches!(
                check(&mut db, &reported()),
                Err(StoreError::Invalid(
                    "NATIVE_ADMISSION_ACCOUNT_POLICY_MISMATCH"
                ))
            ));
        }
    }
}
