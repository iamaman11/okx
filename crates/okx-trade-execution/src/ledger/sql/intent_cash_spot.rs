//! Immutable cash plan encoding and readback in the existing SQL owner.
//! No separate lifecycle or send authority.
use super::super::*;
use sha2::{Digest, Sha256};

/// An immutable handoff from the explicit Close request to its ordinary sale.
/// Its expiry is the original command deadline, not a protection retry delay.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CashCloseRequest {
    original_intent_id: String,
    original_plan_hash: String,
    sale_intent_id: String,
    expires_at_ms: i64,
}

impl CashSpotIntentPlan {
    /// Construct the same immutable plan used for SQL PREPARE. The
    /// strategy version comes from the existing account definition owner.
    /// No reservation or venue permission is created by this calculation.
    pub fn manual_buy(
        purchase: crate::risk::CashSpotBuyPlan,
        definition: StrategyDefinitionVersion,
        stop_price: Decimal,
        max_slippage_bps: u32,
        effective_entry_cap_usd: Decimal,
        sources: CashSpotPlanSources,
    ) -> StoreResult<Self> {
        if definition.definition_id != "manual" {
            return Err(StoreError::Invalid("SPOT_MANUAL_DEFINITION_REQUIRED"));
        }
        let planned_loss_usd = purchase
            .initial_reservation_estimate(stop_price, max_slippage_bps, effective_entry_cap_usd)?
            .planned_loss_usd;
        let result = Self {
            purchase,
            strategy_instance: "manual".into(),
            strategy_definition_id: definition.definition_id,
            strategy_definition_version: definition.version,
            strategy_parameters_digest: definition.parameters_digest,
            planned_loss_usd,
            stop_price,
            max_slippage_bps,
            effective_entry_cap_usd,
            sources,
        };
        result.validate(result.purchase.instrument_id())?;
        Ok(result)
    }

    pub(crate) fn verify_prepare_at(&self, at: i64) -> StoreResult<()> {
        verify_cash_reserve_sources(&self.sources, &self.sources, at)
            .map_err(|_| StoreError::Invalid("SPOT_PREPARE_SOURCE_STALE"))
    }

    fn validate(&self, instrument: &str) -> StoreResult<()> {
        if self.purchase.instrument_id() != instrument
            || self.strategy_instance.is_empty()
            || self.strategy_definition_id.is_empty()
            || self.strategy_definition_version.is_empty()
            || self.strategy_parameters_digest.is_empty()
            || self.planned_loss_usd <= Decimal::ZERO
            || self.stop_price <= Decimal::ZERO
            || self.stop_price >= self.purchase.limit_price()
            || self.effective_entry_cap_usd < self.purchase.modeled_total_cost_usd()
        {
            return Err(StoreError::Invalid("SPOT_INTENT_PLAN_INVALID"));
        }
        let risk = self.purchase.initial_reservation_estimate(
            self.stop_price,
            self.max_slippage_bps,
            self.effective_entry_cap_usd,
        )?;
        if risk.planned_loss_usd != self.planned_loss_usd {
            return Err(StoreError::Invalid("SPOT_INTENT_LOSS_MISMATCH"));
        }
        let s = &self.sources;
        if s.reference_generation.is_empty()
            || s.fee_generation.is_empty()
            || s.observed_at_ms <= 0
            || [
                s.reference_received_at_ms,
                s.quote_received_at_ms,
                s.quote_exchange_at_ms,
                s.funds_received_at_ms,
                s.fee_received_at_ms,
                s.fee_exchange_at_ms,
            ]
            .into_iter()
            .any(|at| at <= 0 || at > s.observed_at_ms || s.observed_at_ms - at > 5_000)
            || s.observed_at_ms - s.quote_received_at_ms > 2_000
            || s.observed_at_ms - s.quote_exchange_at_ms > 2_000
        {
            return Err(StoreError::Invalid("SPOT_INTENT_SOURCE_INVALID"));
        }
        Ok(())
    }
}

impl NewIntent<CashSpotIntentPlan> {
    /// Scope and semantic identity are bound separately from the calculated
    /// purchase. This does not certify balances, future FX or protection.
    pub fn cash_plan_hash(&self, installation: &str, account: &str) -> StoreResult<String> {
        self.plan.validate(&self.instrument_id)?;
        if installation.is_empty()
            || account.is_empty()
            || self.intent_id.is_empty()
            || self.idempotency_key.is_empty()
            || self.client_order_id.is_empty()
            || self.request_hash.is_empty()
            || self.policy_revision <= 0
            || self.deadline <= self.plan.sources.observed_at_ms
            || !self.risk_increase
        {
            return Err(StoreError::Invalid("SPOT_INTENT_IDENTITY_INVALID"));
        }
        let mut plan = self.plan.clone();
        plan.planned_loss_usd = plan.planned_loss_usd.normalize();
        plan.stop_price = plan.stop_price.normalize();
        plan.effective_entry_cap_usd = plan.effective_entry_cap_usd.normalize();
        let body = serde_json::to_vec(&(
            "okx.cash-spot-intent/v1",
            installation,
            account,
            &self.intent_id,
            &self.idempotency_key,
            &self.request_hash,
            &self.client_order_id,
            &self.instrument_id,
            self.policy_revision,
            self.deadline,
            self.risk_increase,
            plan,
        ))
        .map_err(|_| StoreError::Invalid("SPOT_INTENT_ENCODING_INVALID"))?;
        Ok(format!("{:x}", Sha256::digest(body)))
    }
}

impl NewIntent<CashSpotSaleIntentPlan> {
    /// Bind the original purchase, native sale terms and account identity.
    /// No reservation or permission to post is created by hashing.
    pub fn cash_sale_plan_hash(&self, installation: &str, account: &str) -> StoreResult<String> {
        let p = &self.plan;
        if crate::finance::CashSpotPair::parse(&self.instrument_id).is_none()
            || installation.is_empty()
            || account.is_empty()
            || self.intent_id.is_empty()
            || self.idempotency_key.is_empty()
            || self.request_hash.is_empty()
            || self.client_order_id.is_empty()
            || self.intent_id == p.original_intent_id
            || self.risk_increase
            || self.policy_revision <= 0
            || p.original_intent_id.is_empty()
            || p.original_plan_hash.len() != 64
            || !p.original_plan_hash.bytes().all(|b| b.is_ascii_hexdigit())
            || p.strategy_definition_version.is_empty()
            || p.strategy_parameters_digest.is_empty()
            || p.limit_price <= Decimal::ZERO
            || p.tick_size <= Decimal::ZERO
            || p.limit_price.checked_rem(p.tick_size) != Some(Decimal::ZERO)
            || p.sources.reference_generation.is_empty()
            || p.sources.fee_generation.is_empty()
            || self.deadline <= p.sources.observed_at_ms
            || crate::finance::cash_spot_sell_quantity(&p.input)? != p.quote
        {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_INVALID"));
        }
        verify_cash_reserve_sources(&p.sources, &p.sources, p.sources.observed_at_ms)?;
        let body = serde_json::to_vec(&(
            "okx.cash-spot-sale-intent/v1",
            installation,
            account,
            &self.intent_id,
            &self.idempotency_key,
            &self.request_hash,
            &self.client_order_id,
            &self.instrument_id,
            self.policy_revision,
            self.deadline,
            p,
        ))
        .map_err(|_| StoreError::Invalid("SPOT_SALE_PLAN_ENCODING_INVALID"))?;
        Ok(format!("{:x}", Sha256::digest(body)))
    }
}

/// Both the immutable plan and the new observation must retain exact source
/// generations and causal time ordering.
fn verify_cash_reserve_sources(
    plan: &CashSpotPlanSources,
    current: &CashSpotPlanSources,
    now: i64,
) -> StoreResult<()> {
    if current.reference_generation != plan.reference_generation
        || current.fee_generation != plan.fee_generation
    {
        return Err(StoreError::Invalid(
            "SPOT_RESERVE_SOURCE_GENERATION_CHANGED",
        ));
    }
    let times = |s: &CashSpotPlanSources| {
        [
            s.reference_received_at_ms,
            s.quote_received_at_ms,
            s.quote_exchange_at_ms,
            s.funds_received_at_ms,
            s.fee_received_at_ms,
            s.fee_exchange_at_ms,
        ]
    };
    let verify = |s: &CashSpotPlanSources, checked_at: i64| -> StoreResult<()> {
        if s.observed_at_ms <= 0 || s.observed_at_ms > checked_at {
            return Err(StoreError::Invalid("SPOT_RESERVE_PLAN_SOURCE_STALE"));
        }
        let bounds = [
            (5_000, "SPOT_RESERVE_REFERENCE_STALE"),
            (2_000, "SPOT_RESERVE_QUOTE_RECEIPT_STALE"),
            (2_000, "SPOT_RESERVE_QUOTE_EXCHANGE_STALE"),
            (5_000, "SPOT_RESERVE_FUNDS_STALE"),
            (5_000, "SPOT_RESERVE_FEE_RECEIPT_STALE"),
            (5_000, "SPOT_RESERVE_FEE_EXCHANGE_STALE"),
        ];
        for (at, (max_age, reason)) in times(s).into_iter().zip(bounds) {
            if at <= 0 || at > s.observed_at_ms {
                return Err(StoreError::Invalid("SPOT_RESERVE_PLAN_SOURCE_STALE"));
            }
            if checked_at - at > max_age {
                return Err(StoreError::Invalid(reason));
            }
        }
        Ok(())
    };
    // PREPARE checks the original observation at the owner clock. Later
    // transitions retain that immutable evidence and must independently
    // validate NEW evidence at the current owner clock, not relabel an
    // old quote as current. Passing the same observation for both inputs
    // (as at PREPARE) still requires freshness at now.
    verify(plan, plan.observed_at_ms)
        .map_err(|_| StoreError::Invalid("SPOT_RESERVE_PLAN_SOURCE_STALE"))?;
    verify(current, now)?;
    if current.observed_at_ms < plan.observed_at_ms
        || times(current)
            .into_iter()
            .zip(times(plan))
            .any(|(new, old)| new < old)
    {
        return Err(StoreError::Invalid("SPOT_RESERVE_SOURCE_TIME_REGRESSION"));
    }
    Ok(())
}

impl AccountStore {
    /// Read conservative outstanding quote debits from the original account
    /// intent and RiskBook rows, never from a caller-supplied hold amount.
    /// Full debits are retained while a peer can still spend or its final
    /// venue effect may postdate the balance observation. This may count
    /// already venue-frozen money again; that is conservative, not a balance
    /// or settlement guarantee. A real reserve must repeat under its write lock.
    pub(crate) fn cash_spot_peer_debits_sql(
        db: &Connection,
        scope: (&str, &str),
        quote_currency: &str,
        balance_observed_at_ms: i64,
        read_at_ms: i64,
        exclude_intent: Option<&str>,
    ) -> StoreResult<CashSpotPeerDebits> {
        use crate::risk::money::RiskAmount;
        Self::verify_source_account_sql(db, scope.0, scope.1)?;
        if quote_currency.is_empty()
            || balance_observed_at_ms <= 0
            || read_at_ms < balance_observed_at_ms
            || read_at_ms - balance_observed_at_ms > 5_000
        {
            return Err(StoreError::Invalid("SPOT_RESERVE_BALANCE_SOURCE_STALE"));
        }
        let mut stmt = db.prepare(
            "SELECT i.intent_id,p.product
             FROM intents i LEFT JOIN intent_plans p
               ON p.installation_id=i.installation_id AND p.account_key=i.account_key
              AND p.intent_id=i.intent_id
             LEFT JOIN risk_entries e
               ON e.installation_id=i.installation_id AND e.account_key=i.account_key
              AND e.intent_id=i.intent_id
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.risk_increase=1
               AND (?4 IS NULL OR i.intent_id<>?4)
               AND (i.state IN('RESERVED','POSTING','UNKNOWN','ACKNOWLEDGED','PARTIALLY_FILLED')
                 OR (i.state IN('FILLED','CANCELLED','REJECTED')
                     AND i.begin_post_at IS NOT NULL AND i.updated_at>=?3)
                 OR (e.reserved_entry_usd IS NOT NULL AND e.reserved_entry_usd<>'0'))
             ORDER BY i.intent_id",
        )?;
        let peers = stmt
            .query_map(
                params![scope.0, scope.1, balance_observed_at_ms, exclude_intent],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let range = || StoreError::Invalid("SPOT_PEER_DEBIT_RANGE");
        let mut total = RiskAmount::parse("0").map_err(|_| range())?;
        let mut count = 0;
        for (id, product) in peers {
            if product.as_deref() != Some("spot") {
                return Err(StoreError::Invalid("SPOT_PEER_PRODUCT_UNPROVEN"));
            }
            let header = Self::find_intent_header_sql(db, Some(scope), "intent_id", &id)?
                .ok_or(StoreError::Invalid("SPOT_PEER_INTENT_MISSING"))?;
            let plan = Self::cash_spot_plan_sql(db, scope, &header)?
                .ok_or(StoreError::Invalid("SPOT_PEER_PRODUCT_UNPROVEN"))?;
            if plan.purchase.quote_currency() != quote_currency {
                continue;
            }
            let debit = RiskAmount::parse(
                &plan
                    .purchase
                    .estimate()
                    .modeled_quote_debit
                    .normalize()
                    .to_string(),
            )
            .map_err(|_| range())?;
            total = total.checked_add(&debit).map_err(|_| range())?;
            count += 1;
        }
        let pending_quote_debit = Decimal::from_str_exact(&total.canonical().map_err(|_| range())?)
            .map_err(|_| range())?;
        Ok(CashSpotPeerDebits {
            quote_currency: quote_currency.to_owned(),
            pending_quote_debit,
            peer_count: count,
            balance_observed_at_ms,
            read_at_ms,
        })
    }

    /// Verify the original plan, shared SQL columns and immutable intent
    /// hash. A contract row is not a cash plan. Missing/corrupt cash records
    /// are never converted into fictitious derivative fields.
    pub(super) fn cash_spot_plan_sql(
        db: &Connection,
        scope: (&str, &str),
        header: &StoredIntent<()>,
    ) -> StoreResult<Option<CashSpotIntentPlan>> {
        let raw = db
            .query_row(
                "SELECT product,cash_plan,operation,side,quantity,limit_price,
                        stop_price,strategy_instance,planned_loss_usd,
                        strategy_definition_id,strategy_definition_version,strategy_parameters_digest
                 FROM intent_plans WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
                params![scope.0, scope.1, header.intent_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                    ))
                },
            )
            .optional()?
            .ok_or(StoreError::Invalid("INTENT_PLAN_MISSING"))?;
        let (
            product,
            body,
            operation,
            side,
            qty,
            price,
            stop,
            strategy,
            loss,
            def,
            version,
            digest,
        ) = raw;
        if product == "contract" && body.is_none() {
            return Ok(None);
        }
        if product != "spot" {
            return Err(StoreError::Invalid("SPOT_INTENT_PRODUCT_INVALID"));
        }
        let plan: CashSpotIntentPlan = serde_json::from_str(
            body.as_deref()
                .ok_or(StoreError::Invalid("SPOT_INTENT_PLAN_MISSING"))?,
        )
        .map_err(|_| StoreError::Invalid("SPOT_INTENT_PLAN_CORRUPT"))?;
        if operation != "open"
            || side != "buy"
            || decimal(qty)? != plan.purchase.estimate().gross_base
            || decimal(price)? != plan.purchase.limit_price()
            || stop.map(decimal).transpose()? != Some(plan.stop_price)
            || decimal(loss)? != plan.planned_loss_usd
            || strategy != plan.strategy_instance
            || def != plan.strategy_definition_id
            || version != plan.strategy_definition_version
            || digest != plan.strategy_parameters_digest
        {
            return Err(StoreError::Invalid("SPOT_INTENT_PLAN_COLUMN_MISMATCH"));
        }
        let original = NewIntent {
            plan,
            intent_id: header.intent_id.clone(),
            idempotency_key: header.idempotency_key.clone(),
            request_hash: header.request_hash.clone(),
            client_order_id: header.client_order_id.clone(),
            deadline: header.deadline,
            plan_hash: header.plan_hash.clone(),
            policy_revision: header.policy_revision,
            risk_increase: header.risk_increase,
            instrument_id: header.instrument_id.clone(),
        };
        if original.cash_plan_hash(scope.0, scope.1)? != header.plan_hash {
            return Err(StoreError::Invalid("SPOT_INTENT_PLAN_HASH_MISMATCH"));
        }
        Ok(Some(original.plan))
    }

    /// The original PREPARE writer; runtime ingress must first prove policy
    /// and source freshness. This function never authorizes a venue mutation.
    pub(crate) fn prepare_cash_spot_sql_transaction(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        decision: &Decision,
        intent: &NewIntent<CashSpotIntentPlan>,
    ) -> StoreResult<bool> {
        if intent.cash_plan_hash(scope.0, scope.1)? != intent.plan_hash {
            return Err(StoreError::Invalid("SPOT_INTENT_PLAN_HASH_MISMATCH"));
        }
        let p = &intent.plan;
        let body = serde_json::to_string(p)
            .map_err(|_| StoreError::Invalid("SPOT_INTENT_ENCODING_INVALID"))?;
        let inserted = Self::prepare_intent_sql(
            tx,
            Some(scope),
            decision,
            intent,
            super::intents::PreparePlanFields {
                quantity: p.purchase.estimate().gross_base,
                limit_price: p.purchase.limit_price(),
                planned_loss_usd: p.planned_loss_usd,
                stop_price: Some(p.stop_price),
                side: "buy",
                strategy_instance: &p.strategy_instance,
                strategy_definition_id: &p.strategy_definition_id,
                strategy_definition_version: &p.strategy_definition_version,
                strategy_parameters_digest: &p.strategy_parameters_digest,
            },
            || {
                tx.execute(
                    "INSERT INTO intent_plans(
                     installation_id,account_key,intent_id,operation,side,quantity,limit_price,
                     stop_price,strategy_instance,planned_loss_usd,strategy_definition_id,
                     strategy_definition_version,strategy_parameters_digest,product,cash_plan)
                     VALUES(?1,?2,?3,'open','buy',?4,?5,?6,?7,?8,?9,?10,?11,'spot',?12)",
                    params![
                        scope.0,
                        scope.1,
                        intent.intent_id,
                        exact(p.purchase.estimate().gross_base),
                        exact(p.purchase.limit_price()),
                        exact(p.stop_price),
                        p.strategy_instance,
                        exact(p.planned_loss_usd),
                        p.strategy_definition_id,
                        p.strategy_definition_version,
                        p.strategy_parameters_digest,
                        body,
                    ],
                )?;
                Ok(())
            },
        )?;
        let saved = Self::find_intent_header_sql(
            tx,
            Some(scope),
            "idempotency_key",
            &intent.idempotency_key,
        )?
        .ok_or(StoreError::Invalid("SPOT_PREPARED_INTENT_MISSING"))?;
        Self::cash_spot_plan_sql(tx, scope, &saved)?
            .ok_or(StoreError::Invalid("SPOT_PREPARED_PRODUCT_CONFLICT"))?;
        Ok(inserted)
    }

    /// Read the exact sale plan from the SAME immutable plan row. The
    /// normalized columns must agree with the typed body and scoped hash.
    pub(super) fn cash_spot_sale_plan_sql(
        db: &Connection,
        scope: (&str, &str),
        header: &StoredIntent<()>,
    ) -> StoreResult<Option<CashSpotSaleIntentPlan>> {
        let row = db
            .query_row(
                "SELECT cash_plan,side,quantity,limit_price,strategy_instance,
                        strategy_definition_id,strategy_definition_version,strategy_parameters_digest
                 FROM intent_plans WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3
                  AND product='spot' AND operation='close' AND stop_price IS NULL
                  AND planned_loss_usd='0'",
                params![scope.0, scope.1, header.intent_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((body, side, quantity, price, strategy, definition, version, digest)) = row else {
            return Ok(None);
        };
        let plan: CashSpotSaleIntentPlan = serde_json::from_str(&body)
            .map_err(|_| StoreError::Invalid("SPOT_SALE_PLAN_CORRUPT"))?;
        if side != "sell"
            || strategy != "manual"
            || definition != "manual"
            || version != plan.strategy_definition_version
            || digest != plan.strategy_parameters_digest
            || decimal(quantity)? != plan.quote.order_base
            || decimal(price)? != plan.limit_price
        {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_COLUMN_MISMATCH"));
        }
        let original = NewIntent {
            plan,
            intent_id: header.intent_id.clone(),
            idempotency_key: header.idempotency_key.clone(),
            request_hash: header.request_hash.clone(),
            client_order_id: header.client_order_id.clone(),
            deadline: header.deadline,
            plan_hash: header.plan_hash.clone(),
            policy_revision: header.policy_revision,
            risk_increase: header.risk_increase,
            instrument_id: header.instrument_id.clone(),
        };
        if original.cash_sale_plan_hash(scope.0, scope.1)? != header.plan_hash {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_HASH_MISMATCH"));
        }
        Ok(Some(original.plan))
    }

    pub(crate) fn read_cash_spot_sale_intent_sql(
        db: &Connection,
        scope: (&str, &str),
        key: &str,
    ) -> StoreResult<Option<StoredIntent<CashSpotSaleIntentPlan>>> {
        let Some(header) = Self::find_intent_header_sql(db, Some(scope), "idempotency_key", key)?
        else {
            return Ok(None);
        };
        let plan = Self::cash_spot_sale_plan_sql(db, scope, &header)?
            .ok_or(StoreError::Invalid("SPOT_SALE_PREPARED_PRODUCT_CONFLICT"))?;
        Ok(Some(header.with_plan(plan)))
    }

    /// The original purchase and its remaining net base are verified under
    /// the original account owner transaction, not inferred from a symbol.
    pub(crate) fn verify_cash_sale_inventory_sql(
        db: &Connection,
        scope: (&str, &str),
        instrument: &str,
        plan: &CashSpotSaleIntentPlan,
    ) -> StoreResult<Decimal> {
        Self::verify_cash_owned_inventory_sql(
            db,
            scope,
            instrument,
            &plan.original_intent_id,
            &plan.original_plan_hash,
        )
    }

    pub(crate) fn verify_cash_owned_inventory_sql(
        db: &Connection,
        scope: (&str, &str),
        instrument: &str,
        original_id: &str,
        original_plan_hash: &str,
    ) -> StoreResult<Decimal> {
        let original = Self::find_product_intent_sql(db, Some(scope), "intent_id", original_id)?;
        let Some(TradeIntentReadback::CashSpot(original)) = original else {
            return Err(StoreError::Invalid("SPOT_SALE_ORIGINAL_BUY_REQUIRED"));
        };
        if original.instrument_id != instrument
            || original.plan_hash != original_plan_hash
            || !original.risk_increase
            || !matches!(original.state, IntentState::Filled | IntentState::Cancelled)
        {
            return Err(StoreError::Invalid("SPOT_SALE_ORIGINAL_BUY_UNPROVEN"));
        }
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM fill_projection_pending p JOIN fills f
             USING(installation_id,account_key,fill_id)
             WHERE p.installation_id=?1 AND p.account_key=?2 AND f.intent_id=?3)",
            params![scope.0, scope.1, original.intent_id],
            |r| r.get(0),
        )?;
        if pending {
            return Err(StoreError::Invalid("SPOT_SALE_BUY_PROJECTION_PENDING"));
        }
        let lots = Self::active_lots_sql(db, Some(scope), instrument)?;
        crate::finance::cash_spot_owned_base(instrument, &original.intent_id, &lots)
    }

    /// PREPARE only. No local receipt, money mutation, or send claim.
    pub(crate) fn prepare_cash_spot_sale_sql_transaction(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        decision: &Decision,
        intent: &NewIntent<CashSpotSaleIntentPlan>,
    ) -> StoreResult<bool> {
        if let Some(saved) =
            Self::read_cash_spot_sale_intent_sql(tx, scope, &intent.idempotency_key)?
        {
            if saved.request_hash != intent.request_hash {
                return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"));
            }
            return Ok(false);
        }
        if intent.cash_sale_plan_hash(scope.0, scope.1)? != intent.plan_hash {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_HASH_MISMATCH"));
        }
        let p = &intent.plan;
        verify_cash_reserve_sources(&p.sources, &p.sources, decision.decision_at)?;
        let owned = Self::verify_cash_sale_inventory_sql(tx, scope, &intent.instrument_id, p)?;
        if p.input.owned_base != owned || p.quote.upper_base_debit > owned {
            return Err(StoreError::Invalid("SPOT_SALE_OWNED_BASE_CHANGED"));
        }
        let body = serde_json::to_string(p)
            .map_err(|_| StoreError::Invalid("SPOT_SALE_PLAN_ENCODING_INVALID"))?;
        Self::prepare_intent_sql(
            tx,
            Some(scope),
            decision,
            intent,
            super::intents::PreparePlanFields {
                quantity: p.quote.order_base,
                limit_price: p.limit_price,
                planned_loss_usd: Decimal::ZERO,
                stop_price: None,
                side: "sell",
                strategy_instance: "manual",
                strategy_definition_id: "manual",
                strategy_definition_version: &p.strategy_definition_version,
                strategy_parameters_digest: &p.strategy_parameters_digest,
            },
            || {
                tx.execute(
                    "INSERT INTO intent_plans(
                     installation_id,account_key,intent_id,operation,side,quantity,limit_price,
                     strategy_instance,planned_loss_usd,strategy_definition_id,
                     strategy_definition_version,strategy_parameters_digest,product,cash_plan)
                     VALUES(?1,?2,?3,'close','sell',?4,?5,'manual','0','manual',?6,?7,'spot',?8)",
                    params![
                        scope.0,
                        scope.1,
                        intent.intent_id,
                        exact(p.quote.order_base),
                        exact(p.limit_price),
                        p.strategy_definition_version,
                        p.strategy_parameters_digest,
                        body,
                    ],
                )?;
                Ok(())
            },
        )
    }

    /// Before canceling a stop, bind the explicit Close request to its
    /// original purchase and immutable command deadline. A replay can inspect
    /// this request but must never extend its authorization.
    pub(crate) fn bind_cash_close_request_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        key_hash: &str,
        request_hash: &str,
        expires_at_ms: i64,
        now: i64,
    ) -> StoreResult<i64> {
        let sha = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if !sha(key_hash) || !sha(request_hash) {
            return Err(StoreError::Invalid("SPOT_CLOSE_REQUEST_IDENTITY_INVALID"));
        }
        let Some(TradeIntentReadback::CashSpot(intent)) =
            Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?
        else {
            return Err(StoreError::Invalid("SPOT_CLOSE_ORIGINAL_BUY_REQUIRED"));
        };
        if !matches!(intent.state, IntentState::Filled | IntentState::Cancelled) {
            return Err(StoreError::Invalid("SPOT_CLOSE_ENTRY_NOT_TERMINAL"));
        }
        let key = format!("cash-close-request:{key_hash}");
        let sale_id = format!("intent_{}", &request_hash[..32]);
        if let Some(prior) = Self::operation_sql(tx, Some(scope), &key)? {
            let saved: CashCloseRequest = serde_json::from_str(&prior.result_ref)
                .map_err(|_| StoreError::Invalid("SPOT_CLOSE_REQUEST_CORRUPT"))?;
            if prior.kind != "CASH_SPOT_CLOSE_REQUEST"
                || prior.request_hash != request_hash
                || saved.original_intent_id != id
                || saved.original_plan_hash != intent.plan_hash
                || saved.sale_intent_id != sale_id
            {
                return Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"));
            }
            if saved.expires_at_ms <= now {
                return Err(StoreError::Invalid("COMMAND_EXPIRED"));
            }
            return Ok(saved.expires_at_ms);
        }
        if expires_at_ms <= now {
            return Err(StoreError::Invalid("COMMAND_EXPIRED"));
        }
        if Self::cash_close_pending_sql(tx, scope, id, now)? {
            return Err(StoreError::Invalid("SPOT_CLOSE_REQUEST_PENDING"));
        }
        let request = CashCloseRequest {
            original_intent_id: id.into(),
            original_plan_hash: intent.plan_hash,
            sale_intent_id: sale_id,
            expires_at_ms,
        };
        let body = serde_json::to_string(&request)
            .map_err(|_| StoreError::Invalid("SPOT_CLOSE_REQUEST_ENCODING"))?;
        Self::operation_receipt_sql(
            tx,
            Some(scope),
            &key,
            request_hash,
            "CASH_SPOT_CLOSE_REQUEST",
            &body,
            now,
        )?;
        Ok(expires_at_ms)
    }

    /// The pre-sale gap is owned by Close, even across a lost response.
    /// Once the matching sale is terminal, the existing sale reserve fence
    /// independently decides whether its financial obligation is released.
    fn cash_close_pending_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
        now: i64,
    ) -> StoreResult<bool> {
        let mut stmt = db.prepare(
            "SELECT request_hash,result_ref FROM operation_receipts
             WHERE installation_id=?1 AND account_key=?2 AND kind='CASH_SPOT_CLOSE_REQUEST'
             AND json_extract(result_ref,'$.original_intent_id')=?3
             AND json_extract(result_ref,'$.expires_at_ms')>?4",
        )?;
        let mut rows = stmt.query(params![scope.0, scope.1, id, now])?;
        while let Some(row) = rows.next()? {
            let hash: String = row.get(0)?;
            let body: String = row.get(1)?;
            let request: CashCloseRequest = serde_json::from_str(&body)
                .map_err(|_| StoreError::Invalid("SPOT_CLOSE_REQUEST_CORRUPT"))?;
            let sale = Self::find_product_intent_sql(
                db,
                Some(scope),
                "intent_id",
                &request.sale_intent_id,
            )?;
            match sale {
                None => return Ok(true),
                Some(TradeIntentReadback::CashSpotSale(sale))
                    if sale.request_hash == hash
                        && sale.plan.original_intent_id == id
                        && sale.plan.original_plan_hash == request.original_plan_hash =>
                {
                    if !sale.state.terminal() {
                        return Ok(true);
                    }
                }
                _ => return Err(StoreError::Invalid("SPOT_CLOSE_REQUEST_CONFLICT")),
            }
        }
        Ok(false)
    }

    /// A shared base-asset fence for manual and protective sales. The
    /// original SQL writer serializes both paths, including a lost stop ACK.
    fn require_cash_base_sale_clear_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        instrument: &str,
        exclude_sale_id: &str,
        funds_at: i64,
    ) -> StoreResult<()> {
        let pair = crate::finance::CashSpotPair::parse(instrument)
            .ok_or(StoreError::Invalid("SPOT_SALE_PLAN_INVALID"))?;
        let mut query = tx.prepare(
            "SELECT i.instrument_id FROM intents i JOIN intent_plans p
             USING(installation_id,account_key,intent_id)
             JOIN risk_receipts r USING(installation_id,account_key,intent_id)
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id<>?3
             AND p.product='spot' AND p.operation='close'
             AND (r.state<>'RELEASED' OR i.updated_at>=?4)",
        )?;
        for row in query.query_map(params![scope.0, scope.1, exclude_sale_id, funds_at], |r| {
            r.get::<_, String>(0)
        })? {
            let other = row?;
            if crate::finance::CashSpotPair::parse(&other)
                .is_none_or(|other| other.base == pair.base)
            {
                return Err(StoreError::Invalid("SPOT_SALE_PEER_BASE_UNRESOLVED"));
            }
        }
        let mut stops = tx.prepare(
            "SELECT i.instrument_id,i.intent_id FROM intents i JOIN intent_plans p
             USING(installation_id,account_key,intent_id)
             WHERE i.installation_id=?1 AND i.account_key=?2 AND p.product='spot'
             AND (EXISTS(SELECT 1 FROM operation_receipts o
                 WHERE o.installation_id=i.installation_id AND o.account_key=i.account_key
                 AND o.kind='CASH_SPOT_STOP_POST'
                 AND json_extract(o.result_ref,'$.original_intent_id')=i.intent_id)
               OR EXISTS(SELECT 1 FROM protection_receipts s
                 WHERE s.installation_id=i.installation_id AND s.account_key=i.account_key
                 AND s.intent_id=i.intent_id))",
        )?;
        for row in stops.query_map(params![scope.0, scope.1], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (other, id) = row?;
            if crate::finance::CashSpotPair::parse(&other)
                .is_none_or(|other| other.base == pair.base)
                && !Self::cash_stop_terminal_released_sql(tx, scope, &id, funds_at)?
            {
                return Err(StoreError::Invalid("SPOT_SALE_PROTECTION_UNRECONCILED"));
            }
        }
        Ok(())
    }

    /// The fixed sale must still fit signed available base and the exact
    /// original owned lots. No second owner or unverified peer inventory.
    fn verify_cash_sale_admission_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotSaleIntentPlan>,
        current: &crate::finance::CashSpotSellInput,
        sources: &CashSpotPlanSources,
        now: i64,
    ) -> StoreResult<()> {
        let p = &intent.plan;
        if now >= intent.deadline {
            return Err(StoreError::Invalid("COMMAND_EXPIRED"));
        }
        verify_cash_reserve_sources(&p.sources, sources, now)?;
        let owned = Self::verify_cash_sale_inventory_sql(tx, scope, &intent.instrument_id, p)?;
        Self::require_cash_base_sale_clear_sql(
            tx,
            scope,
            &intent.instrument_id,
            &intent.intent_id,
            sources.funds_received_at_ms,
        )?;
        if current.owned_base != owned
            || current.peer_base_debit != Decimal::ZERO
            || current.requested_base_debit != p.input.requested_base_debit
            || current.fee_rate != p.input.fee_rate
            || current.fee_in_base != p.input.fee_in_base
            || current.lot_size != p.input.lot_size
            || current.min_base != p.input.min_base
            || current.max_base != p.input.max_base
            || crate::finance::cash_spot_sell_quantity(current)?.order_base < p.quote.order_base
        {
            return Err(StoreError::Invalid("SPOT_SALE_FIXED_DEBIT_UNPROVEN"));
        }
        Ok(())
    }

    /// Read the original immutable claim. No read can confer send authority.
    /// All immutable attempts of one original purchase, in causal order.
    /// The current protection row is a projection; these claims are history.
    pub(super) fn cash_stop_claims_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
    ) -> StoreResult<Vec<crate::finance::CashSpotStopClaim>> {
        let prefix = format!("cash-stop-post:{id}:");
        let mut query = db.prepare(
            "SELECT operation_id,kind,request_hash,result_ref,committed_at
             FROM operation_receipts WHERE installation_id=?1 AND account_key=?2
             AND (substr(operation_id,1,length(?3))=?3 OR
               (kind='CASH_SPOT_STOP_POST' AND json_extract(result_ref,'$.original_intent_id')=?4))
             LIMIT 1001",
        )?;
        let mut rows = query.query(params![scope.0, scope.1, prefix, id])?;
        let mut claims = Vec::new();
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let hash: String = row.get(2)?;
            let body: String = row.get(3)?;
            let committed_at: i64 = row.get(4)?;
            let claim: crate::finance::CashSpotStopClaim = serde_json::from_str(&body)
                .map_err(|_| StoreError::Invalid("SPOT_STOP_CLAIM_CORRUPT"))?;
            let Some(TradeIntentReadback::CashSpot(intent)) =
                Self::find_product_intent_sql(db, Some(scope), "intent_id", id)?
            else {
                return Err(StoreError::Invalid("SPOT_STOP_ORIGINAL_BUY_REQUIRED"));
            };
            let client = crate::finance::cash_spot_stop_client_id(
                scope,
                id,
                &intent.plan_hash,
                claim.attempt,
            )?;
            if claims.len() >= 1000
                || key != format!("{prefix}{}", claim.attempt)
                || kind != "CASH_SPOT_STOP_POST"
                || hash != intent.plan_hash
                || claim.original_intent_id != id
                || claim.original_plan_hash != intent.plan_hash
                || claim.instrument_id != intent.instrument_id
                || claim.client_order_id != client
                || claim.trigger_price != intent.plan.stop_price
                || claim.quote != crate::finance::cash_spot_sell_quantity(&claim.input)?
                || claim.input.requested_base_debit != claim.input.owned_base
                || claim.input.peer_base_debit != Decimal::ZERO
                || !claim.input.fee_in_base
                || committed_at != claim.claimed_at_ms
            {
                return Err(StoreError::Invalid("SPOT_STOP_CLAIM_CONFLICT"));
            }
            verify_cash_reserve_sources(&claim.sources, &claim.sources, claim.claimed_at_ms)?;
            claim.limits.verify(claim.trigger_price, &claim.quote)?;
            claims.push(claim);
        }
        claims.sort_by_key(|claim| claim.attempt);
        if claims
            .iter()
            .enumerate()
            .any(|(index, claim)| claim.attempt as usize != index + 1)
            || claims.windows(2).any(|pair| {
                pair[0].claimed_at_ms >= pair[1].claimed_at_ms
                    || pair[1].input.owned_base > pair[0].input.owned_base
            })
        {
            return Err(StoreError::Invalid("SPOT_STOP_ATTEMPT_HISTORY_CONFLICT"));
        }
        Ok(claims)
    }

    pub(crate) fn cash_spot_stop_claim_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
    ) -> StoreResult<Option<crate::finance::CashSpotStopClaim>> {
        Ok(Self::cash_stop_claims_sql(db, scope, id)?.pop())
    }

    pub(super) fn cash_stop_claim_by_client_sql(
        db: &Connection,
        scope: (&str, &str),
        id: &str,
        client: &str,
    ) -> StoreResult<crate::finance::CashSpotStopClaim> {
        Self::cash_stop_claims_sql(db, scope, id)?
            .into_iter()
            .find(|claim| claim.client_order_id == client)
            .ok_or(StoreError::Invalid("SPOT_STOP_CLAIM_MISSING"))
    }

    /// An exchange algo identity cannot be inherited by a later attempt.
    pub(super) fn verify_cash_stop_algo_owner_sql(
        db: &Connection,
        scope: (&str, &str),
        client: &str,
        algo: &str,
    ) -> StoreResult<()> {
        let conflict: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM operation_receipts
             WHERE installation_id=?1 AND account_key=?2
             AND ((kind='CASH_SPOT_STOP_NO_CHILD'
               AND json_extract(result_ref,'$.algo_id')=?3
               AND json_extract(result_ref,'$.stop_client_id')<>?4)
             OR (kind='CASH_SPOT_STOP_TRIGGER' AND EXISTS(
               SELECT 1 FROM json_each(result_ref) child
               WHERE json_extract(child.value,'$.algo_id')=?3
                 AND json_extract(child.value,'$.stop_client_id')<>?4))))",
            params![scope.0, scope.1, algo, client],
            |row| row.get(0),
        )?;
        if conflict {
            return Err(StoreError::Invalid("SPOT_STOP_ALGO_ALREADY_OWNED"));
        }
        Ok(())
    }

    /// Resolve a source by the exact ordinary exchange order. The stop
    /// receipt is the owner link; a protective sell is never attributed
    /// to the buy's entry fills or to a second invented POST intent.
    pub(crate) fn cash_stop_source_owner_sql(
        db: &Connection,
        scope: (&str, &str),
        instrument: &str,
        client: &str,
        order: &str,
        at: i64,
    ) -> StoreResult<
        Option<(
            crate::finance::CashSpotStopTrigger,
            crate::finance::CashSpotStopClaim,
        )>,
    > {
        let mut stmt = db.prepare(
            "SELECT operation_id,request_hash,result_ref FROM operation_receipts
             WHERE installation_id=?1 AND account_key=?2 AND kind='CASH_SPOT_STOP_TRIGGER'
             AND EXISTS(SELECT 1 FROM json_each(result_ref) child
             WHERE json_extract(child.value,'$.order_id')=?3 OR
               (?4<>'' AND json_extract(child.value,'$.order_client_id')=?4))",
        )?;
        let mut rows = stmt.query(params![scope.0, scope.1, order, client])?;
        if let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let hash: String = row.get(1)?;
            let body: String = row.get(2)?;
            let bindings: Vec<crate::finance::CashSpotStopTrigger> = serde_json::from_str(&body)
                .map_err(|_| StoreError::Invalid("SPOT_STOP_TRIGGER_CORRUPT"))?;
            let mut matching = bindings.iter().filter(|t| {
                t.order_id == order || (!client.is_empty() && t.order_client_id == client)
            });
            let t = matching
                .next()
                .ok_or(StoreError::Invalid("SPOT_STOP_TRIGGER_CORRUPT"))?
                .clone();
            if matching.next().is_some() {
                return Err(StoreError::Invalid("SPOT_STOP_SOURCE_IDENTITY_CONFLICT"));
            }
            let claim = Self::cash_stop_claim_by_client_sql(
                db,
                scope,
                &t.original_intent_id,
                &t.stop_client_id,
            )?;
            Self::verify_cash_stop_trigger_set(&bindings, &claim, i64::MAX)?;
            if rows.next()?.is_some()
                || key != format!("cash-stop-trigger:{}", t.stop_client_id)
                || hash != claim.original_plan_hash
                || t.original_plan_hash != claim.original_plan_hash
                || t.instrument_id != instrument
                || t.instrument_id != claim.instrument_id
                || t.stop_client_id != claim.client_order_id
                || t.order_id != order
                || (!client.is_empty() && client != t.order_client_id)
                || at < t.order_created_at_ms
                || t.order_base <= Decimal::ZERO
                || t.order_base > claim.quote.order_base
            {
                return Err(StoreError::Invalid("SPOT_STOP_SOURCE_IDENTITY_CONFLICT"));
            }
            return Ok(Some((t, claim)));
        }
        // Do not advance the capture cursor past a possible child that
        // has arrived before its authenticated algo/order binding. Known
        // ordinary orders are resolved by the caller before this lookup.
        let unresolved: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents i JOIN operation_receipts c
             ON c.installation_id=i.installation_id AND c.account_key=i.account_key
             AND c.kind='CASH_SPOT_STOP_POST'
             AND json_extract(c.result_ref,'$.original_intent_id')=i.intent_id
             WHERE i.installation_id=?1 AND i.account_key=?2 AND i.instrument_id=?3
             AND c.committed_at<=?4
             AND NOT EXISTS(SELECT 1 FROM operation_receipts t
               WHERE t.installation_id=i.installation_id AND t.account_key=i.account_key
               AND t.operation_id IN(
                 'cash-stop-trigger:'||json_extract(c.result_ref,'$.client_order_id'),
                 'cash-stop-no-child:'||json_extract(c.result_ref,'$.client_order_id'))))",
            params![scope.0, scope.1, instrument, at],
            |r| r.get(0),
        )?;
        if unresolved {
            return Err(StoreError::Invalid("SPOT_STOP_SOURCE_BINDING_PENDING"));
        }
        Ok(None)
    }

    /// Validate the complete child set before attribution. The total
    /// native order size is bounded by the single original claim.
    fn verify_cash_stop_trigger_set(
        bindings: &[crate::finance::CashSpotStopTrigger],
        claim: &crate::finance::CashSpotStopClaim,
        now: i64,
    ) -> StoreResult<()> {
        let invalid = || StoreError::Invalid("SPOT_STOP_TRIGGER_BINDING_INVALID");
        let first = bindings.first().ok_or_else(invalid)?;
        if bindings.len() > 100 {
            return Err(invalid());
        }
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let mut orders = std::collections::BTreeSet::new();
        let mut clients = std::collections::BTreeSet::new();
        let mut total = Decimal::ZERO;
        for trigger in bindings {
            if trigger.original_intent_id != claim.original_intent_id
                || trigger.original_plan_hash != claim.original_plan_hash
                || trigger.instrument_id != claim.instrument_id
                || trigger.stop_client_id != claim.client_order_id
                || trigger.algo_id != first.algo_id
                || trigger.triggered_at_ms != first.triggered_at_ms
                || !numeric(&trigger.algo_id)
                || !numeric(&trigger.order_id)
                || !orders.insert(&trigger.order_id)
                || (!trigger.order_client_id.is_empty()
                    && (trigger.order_client_id.len() > 32
                        || !trigger
                            .order_client_id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric())
                        || !clients.insert(&trigger.order_client_id)))
                || trigger.order_base <= Decimal::ZERO
                || trigger.triggered_at_ms < claim.claimed_at_ms
                || trigger.order_created_at_ms < trigger.triggered_at_ms
                || trigger.order_created_at_ms > now
                || trigger.source_digest.len() != 64
                || !trigger.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(invalid());
            }
            total = total.checked_add(trigger.order_base).ok_or_else(invalid)?;
        }
        if total > claim.quote.order_base {
            return Err(StoreError::Invalid("SPOT_STOP_CHILD_TOTAL_EXCEEDED"));
        }
        Ok(())
    }

    pub(crate) fn cash_stop_trigger_set_sql(
        db: &Connection,
        scope: (&str, &str),
        claim: &crate::finance::CashSpotStopClaim,
    ) -> StoreResult<Vec<crate::finance::CashSpotStopTrigger>> {
        let key = format!("cash-stop-trigger:{}", claim.client_order_id);
        let receipt = Self::operation_sql(db, Some(scope), &key)?
            .ok_or(StoreError::Invalid("SPOT_STOP_TRIGGER_MISSING"))?;
        let bindings: Vec<crate::finance::CashSpotStopTrigger> =
            serde_json::from_str(&receipt.result_ref)
                .map_err(|_| StoreError::Invalid("SPOT_STOP_TRIGGER_CORRUPT"))?;
        if receipt.kind != "CASH_SPOT_STOP_TRIGGER"
            || receipt.request_hash != claim.original_plan_hash
            || bindings.windows(2).any(|p| p[0].order_id >= p[1].order_id)
        {
            return Err(StoreError::Invalid("SPOT_STOP_TRIGGER_CORRUPT"));
        }
        Self::verify_cash_stop_trigger_set(&bindings, claim, receipt.committed_at)?;
        Ok(bindings)
    }

    /// Commit the complete set atomically. No partial attribution or new
    /// financial reservation is created by a native child observation.
    pub(crate) fn bind_cash_spot_stop_triggers_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        triggers: &[crate::finance::CashSpotStopTrigger],
        now: i64,
    ) -> StoreResult<Vec<crate::finance::CashSpotStopTrigger>> {
        let first = triggers
            .first()
            .ok_or(StoreError::Invalid("SPOT_STOP_TRIGGER_BINDING_INVALID"))?;
        let id = &first.original_intent_id;
        let client = &first.stop_client_id;
        let claim = Self::cash_stop_claim_by_client_sql(tx, scope, id, client)?;
        Self::verify_cash_stop_trigger_set(triggers, &claim, now)?;
        Self::verify_cash_stop_algo_owner_sql(tx, scope, client, &first.algo_id)?;
        if Self::operation_sql(tx, Some(scope), &format!("cash-stop-no-child:{client}"))?.is_some()
        {
            return Err(StoreError::Invalid("SPOT_STOP_TERMINAL_CHILD_CONFLICT"));
        }
        let key = format!("cash-stop-trigger:{client}");
        let mut bindings = triggers.to_vec();
        bindings.sort_by(|a, b| a.order_id.cmp(&b.order_id));
        if Self::operation_sql(tx, Some(scope), &key)?.is_some() {
            let saved = Self::cash_stop_trigger_set_sql(tx, scope, &claim)?;
            if saved.len() != bindings.len() {
                return Err(StoreError::Invalid("SPOT_STOP_TRIGGER_CONFLICT"));
            }
            for (bound, prior) in bindings.iter_mut().zip(&saved) {
                bound.source_digest = prior.source_digest.clone();
            }
            if saved != bindings {
                return Err(StoreError::Invalid("SPOT_STOP_TRIGGER_CONFLICT"));
            }
            return Ok(saved);
        }
        if Self::cash_spot_stop_claim_sql(tx, scope, id)?.as_ref() != Some(&claim) {
            return Err(StoreError::Invalid("SPOT_STOP_ATTEMPT_NOT_CURRENT"));
        }
        if let Some(live) = Self::protection_sql(tx, Some(scope), id)?
            && live.algo_id != first.algo_id
        {
            return Err(StoreError::Invalid("SPOT_STOP_TRIGGER_ALGO_CONFLICT"));
        }
        let mut query = tx.prepare(
            "SELECT result_ref FROM operation_receipts WHERE installation_id=?1
             AND account_key=?2 AND kind='CASH_SPOT_STOP_TRIGGER'",
        )?;
        let mut owned_orders = std::collections::BTreeSet::new();
        let mut owned_clients = std::collections::BTreeSet::new();
        for row in query.query_map(params![scope.0, scope.1], |r| r.get::<_, String>(0))? {
            let peers: Vec<crate::finance::CashSpotStopTrigger> = serde_json::from_str(&row?)
                .map_err(|_| StoreError::Invalid("SPOT_STOP_TRIGGER_CORRUPT"))?;
            for peer in peers {
                owned_orders.insert(peer.order_id);
                if !peer.order_client_id.is_empty() {
                    owned_clients.insert(peer.order_client_id);
                }
            }
        }
        for trigger in &bindings {
            if owned_orders.contains(&trigger.order_id)
                || (!trigger.order_client_id.is_empty()
                    && owned_clients.contains(&trigger.order_client_id))
                || Self::find_product_intent_sql(
                    tx,
                    Some(scope),
                    "exchange_order_id",
                    &trigger.order_id,
                )?
                .is_some()
            {
                return Err(StoreError::Invalid("SPOT_STOP_CHILD_ALREADY_OWNED"));
            }
            let preexisting: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fills WHERE installation_id=?1
                 AND account_key=?2 AND exchange_order_id=?3)
                 OR EXISTS(SELECT 1 FROM bill_order_sources WHERE installation_id=?1
                 AND account_key=?2 AND exchange_order_id=?3)",
                params![scope.0, scope.1, trigger.order_id],
                |r| r.get(0),
            )?;
            if preexisting {
                return Err(StoreError::Invalid("SPOT_STOP_CHILD_SOURCE_PREEXISTING"));
            }
        }
        let body = serde_json::to_string(&bindings)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_TRIGGER_ENCODING"))?;
        tx.execute(
            "INSERT INTO operation_receipts
             (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,'CASH_SPOT_STOP_TRIGGER',?4,?5,?6)",
            params![scope.0, scope.1, key, claim.original_plan_hash, body, now],
        )?;
        Ok(bindings)
    }

    /// Accept only a receipt matching the committed stop, not the original
    /// gross buy size. A later receipt cannot replace the exchange identity.
    pub(super) fn verify_cash_stop_receipt_sql(
        db: &Connection,
        scope: (&str, &str),
        p: &ProtectionReceipt,
    ) -> StoreResult<()> {
        let claim = Self::cash_spot_stop_claim_sql(db, scope, &p.intent_id)?
            .ok_or(StoreError::Invalid("SPOT_STOP_CLAIM_MISSING"))?;
        if Self::operation_sql(
            db,
            Some(scope),
            &format!("cash-stop-trigger:{}", claim.client_order_id),
        )?
        .is_some()
        {
            return Err(StoreError::Invalid("SPOT_STOP_ALREADY_TRIGGERED"));
        }
        if Self::operation_sql(
            db,
            Some(scope),
            &format!("cash-stop-no-child:{}", claim.client_order_id),
        )?
        .is_some()
        {
            return Err(StoreError::Invalid("SPOT_STOP_ALREADY_TERMINAL"));
        }
        let owned = Self::verify_cash_owned_inventory_sql(
            db,
            scope,
            &claim.instrument_id,
            &claim.original_intent_id,
            &claim.original_plan_hash,
        )?;
        if p.algo_id.is_empty()
            || !p.algo_id.bytes().all(|b| b.is_ascii_digit())
            || p.side != "sell"
            || p.trigger_basis != "last"
            || p.quantity != claim.quote.order_base
            || p.trigger_price != claim.trigger_price
            || owned != claim.input.owned_base
            || claim.quote.upper_base_debit > owned
            || p.verified_at < claim.claimed_at_ms
            || p.source_digest.len() != 64
            || !p.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(StoreError::Invalid("SPOT_STOP_RECEIPT_UNVERIFIED"));
        }
        Self::verify_cash_stop_algo_owner_sql(db, scope, &claim.client_order_id, &p.algo_id)?;
        if let Some(prior) = Self::protection_sql(db, Some(scope), &p.intent_id)?
            && (prior.algo_id != p.algo_id
                || prior.quantity != p.quantity
                || prior.side != p.side
                || prior.trigger_price != p.trigger_price
                || prior.trigger_basis != p.trigger_basis
                || prior.verified_at > p.verified_at
                || (prior.verified_at == p.verified_at && prior.source_digest != p.source_digest))
        {
            return Err(StoreError::Invalid("SPOT_STOP_RECEIPT_CONFLICT"));
        }
        Ok(())
    }

    /// Commit one protective sale claim after the purchase is terminal and
    /// its own fill/bill proof and lots are complete. Until cleanup/trigger
    /// settlement is implemented this marker must never be treated as free.
    #[expect(
        clippy::too_many_arguments,
        reason = "The original scoped SQL claim and exact attempt are explicit."
    )]
    pub(crate) fn claim_cash_spot_stop_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        attempt: u32,
        current: &crate::finance::CashSpotSellInput,
        limits: &crate::finance::CashSpotStopLimits,
        sources: &CashSpotPlanSources,
        now: i64,
    ) -> StoreResult<Option<crate::finance::CashSpotStopClaim>> {
        let product = Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?;
        let Some(TradeIntentReadback::CashSpot(intent)) = product else {
            return Err(StoreError::Invalid("SPOT_STOP_ORIGINAL_BUY_REQUIRED"));
        };
        let key = format!("cash-stop-post:{id}:{attempt}");
        let claims = Self::cash_stop_claims_sql(tx, scope, id)?;
        if claims.iter().any(|claim| claim.attempt == attempt) {
            return Ok(None);
        }
        if attempt as usize != claims.len() + 1 || attempt > 1000 {
            return Err(StoreError::Invalid("SPOT_STOP_ATTEMPT_CONFLICT"));
        }
        if Self::cash_close_pending_sql(tx, scope, id, now)? {
            return Err(StoreError::Invalid("SPOT_CLOSE_REQUEST_PENDING"));
        }
        if let Some(prior) = claims.last()
            && (now <= prior.claimed_at_ms
                || !Self::cash_stop_terminal_released_sql(
                    tx,
                    scope,
                    id,
                    sources.funds_received_at_ms,
                )?)
        {
            return Err(StoreError::Invalid(
                "SPOT_STOP_PREVIOUS_ATTEMPT_UNRECONCILED",
            ));
        }
        let owned = Self::verify_cash_owned_inventory_sql(
            tx,
            scope,
            &intent.instrument_id,
            id,
            &intent.plan_hash,
        )?;
        let terminal = Self::operation_sql(tx, Some(scope), &format!("entry-settlement:{id}"))?
            .ok_or(StoreError::Invalid("SPOT_STOP_ENTRY_SETTLEMENT_PENDING"))?;
        let proof: EntrySettlementEvidence = serde_json::from_str(&terminal.result_ref)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_ENTRY_SETTLEMENT_INVALID"))?;
        if terminal.kind != "ENTRY_SETTLEMENT_PROVEN"
            || terminal.request_hash != intent.plan_hash
            || proof.schema != "okx.entry-terminal-settlement/v1"
            || proof.account_key != scope.1
            || proof.intent_id != id
            || proof.plan_hash != intent.plan_hash
            || intent.exchange_order_id.as_deref() != Some(proof.venue_order_id.as_str())
            || owned <= Decimal::ZERO
            || owned > proof.venue_filled_quantity
            || sources.funds_received_at_ms <= proof.venue_update_ms
        {
            return Err(StoreError::Invalid("SPOT_STOP_ENTRY_SETTLEMENT_INVALID"));
        }
        // Reuse the exact existing cumulative settlement proof on replay.
        Self::bind_terminal_entry_settlement_sql(
            tx,
            Some(scope),
            id,
            proof.venue_update_ms,
            proof.venue_filled_quantity,
            proof.source_covered_through_ms,
        )?;
        verify_cash_reserve_sources(sources, sources, now)?;
        if sources.reference_generation.is_empty()
            || sources.fee_generation.is_empty()
            || current.owned_base != owned
            || current.requested_base_debit != owned
            || current.peer_base_debit != Decimal::ZERO
            || !current.fee_in_base
        {
            return Err(StoreError::Invalid("SPOT_STOP_OWNED_BASE_UNPROVEN"));
        }
        Self::require_cash_base_sale_clear_sql(
            tx,
            scope,
            &intent.instrument_id,
            "",
            sources.funds_received_at_ms,
        )?;
        if intent.plan.purchase.quote_currency() != "USDT" {
            return Err(StoreError::Invalid("SPOT_STOP_USDT_REQUIRED"));
        }
        let quote = crate::finance::cash_spot_sell_quantity(current)?;
        limits.verify(intent.plan.stop_price, &quote)?;
        let client_order_id =
            crate::finance::cash_spot_stop_client_id(scope, id, &intent.plan_hash, attempt)?;
        let claim = crate::finance::CashSpotStopClaim {
            attempt,
            original_intent_id: id.into(),
            original_plan_hash: intent.plan_hash.clone(),
            instrument_id: intent.instrument_id,
            client_order_id,
            trigger_price: intent.plan.stop_price,
            quote,
            input: current.clone(),
            limits: limits.clone(),
            sources: sources.clone(),
            claimed_at_ms: now,
        };
        let body = serde_json::to_string(&claim)
            .map_err(|_| StoreError::Invalid("SPOT_STOP_CLAIM_ENCODING"))?;
        // Only a fully reconciled predecessor permits replacing the
        // current live projection. Its immutable claim/terminal facts stay.
        if !claims.is_empty() {
            tx.execute(
                "DELETE FROM protection_receipts WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
                params![scope.0, scope.1, id],
            )?;
        }
        tx.execute(
            "INSERT INTO operation_receipts
             (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,?2,?3,'CASH_SPOT_STOP_POST',?4,?5,?6)",
            params![scope.0, scope.1, key, claim.original_plan_hash, body, now],
        )?;
        Ok(Some(claim))
    }

    pub(crate) fn reserve_cash_spot_sale_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        current: &crate::finance::CashSpotSellInput,
        sources: &CashSpotPlanSources,
        now: i64,
    ) -> StoreResult<CentralReceipt> {
        let product = Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?;
        let Some(TradeIntentReadback::CashSpotSale(intent)) = product else {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_REQUIRED"));
        };
        if intent.state == IntentState::Reserved {
            let saved =
                Self::reservation_receipt_sql(tx, Some(scope), id, CentralReceiptView::Retained)?
                    .ok_or(StoreError::Invalid("SPOT_SALE_RESERVATION_MISSING"))?;
            if saved.reservation_key == format!("local:{id}") && saved.plan_hash == intent.plan_hash
            {
                return Ok(saved);
            }
            return Err(StoreError::Invalid("SPOT_SALE_RESERVATION_CONFLICT"));
        }
        if intent.state != IntentState::Prepared {
            return Err(StoreError::Invalid("SPOT_SALE_STATE_INVALID"));
        }
        let policy = Self::account_policy_sql(tx, Some(scope))?;
        if policy.revision != intent.policy_revision {
            return Err(StoreError::Invalid("POLICY_CHANGED"));
        }
        Self::verify_cash_sale_admission_sql(tx, scope, &intent, current, sources, now)?;
        let proof = serde_json::to_vec(&(
            "okx.cash-sale-local-reserve/v1",
            scope,
            id,
            &intent.plan_hash,
            current,
            sources,
        ))
        .map_err(|_| StoreError::Invalid("SPOT_SALE_RESERVE_ENCODING"))?;
        let receipt = CentralReceipt {
            reservation_key: format!("local:{id}"),
            account_key: scope.1.into(),
            installation_id: scope.0.into(),
            instance_id: None,
            intent_id: id.into(),
            plan_hash: intent.plan_hash.clone(),
            policy_revision: intent.policy_revision,
            receipt_hash: format!("{:x}", Sha256::digest(proof)),
            requested_loss_usd: Decimal::ZERO,
            conversion_digest: "local".into(),
        };
        Self::reserve_sql_transaction_with_owner(tx, Some(scope), &receipt, now, || {
            Ok("manual".into())
        })?;
        Ok(receipt)
    }

    /// The original local BEGIN_POST CAS, with a second signed balance
    /// observation following the actual RESERVED transaction.
    #[expect(
        clippy::too_many_arguments,
        reason = "Bind original identity and post-HELD sources."
    )]
    pub(crate) fn claim_cash_spot_sale_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        plan_hash: &str,
        revision: i64,
        current: &crate::finance::CashSpotSellInput,
        sources: &CashSpotPlanSources,
        now: i64,
    ) -> StoreResult<bool> {
        let product = Self::find_product_intent_sql(tx, Some(scope), "intent_id", id)?;
        let Some(TradeIntentReadback::CashSpotSale(intent)) = product else {
            return Err(StoreError::Invalid("SPOT_SALE_PLAN_REQUIRED"));
        };
        if intent.plan_hash != plan_hash || intent.policy_revision != revision {
            return Err(StoreError::Invalid("SPOT_SALE_POST_IDENTITY_CONFLICT"));
        }
        if intent.state != IntentState::Reserved {
            return Ok(false);
        }
        let held_at: i64 = tx.query_row(
            "SELECT updated_at FROM intents WHERE installation_id=?1 AND account_key=?2
             AND intent_id=?3 AND state='RESERVED' AND begin_post_at IS NULL",
            params![scope.0, scope.1, id],
            |r| r.get(0),
        )?;
        if sources.funds_received_at_ms <= held_at || sources.quote_received_at_ms <= held_at {
            return Err(StoreError::Invalid("SPOT_SALE_POST_HELD_SOURCE_UNPROVEN"));
        }
        Self::verify_cash_sale_admission_sql(tx, scope, &intent, current, sources, now)?;
        let key = format!("local:{id}");
        Self::begin_post_sql_transaction(tx, Some(scope), id, revision, now, Some(&key))
    }

    /// Product-specific account check inside the original joint reserve
    /// savepoint. The trusted producer provides observations, not money grants.
    pub(crate) fn reserve_cash_spot_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        receipt: &CentralReceipt,
        input: &crate::risk::ReserveInput,
        observation: (&crate::risk::CashSpotBuyInput, &CashSpotPlanSources),
    ) -> StoreResult<()> {
        use crate::risk::money::RiskAmount;
        let (current, sources) = observation;
        let balance_at = sources.funds_received_at_ms;
        Self::reserve_sql_transaction_with_owner(tx, Some(scope), receipt, input.now_ms, || {
            let header =
                Self::find_intent_header_sql(tx, Some(scope), "intent_id", &input.intent_id)?
                    .ok_or(StoreError::Invalid("SPOT_RESERVE_INTENT_MISSING"))?;
            let plan = Self::cash_spot_plan_sql(tx, scope, &header)?
                .ok_or(StoreError::Invalid("SPOT_RESERVE_PLAN_REQUIRED"))?;
            if !matches!(header.state, IntentState::Prepared | IntentState::Reserved)
                || header.deadline <= input.now_ms
                || header.plan_hash != input.plan_sha256
                || header.instrument_id != input.instrument_id
                || plan.strategy_instance != input.strategy_id
                || input.conversion_observed_at_ms != balance_at
                || balance_at < plan.sources.funds_received_at_ms
            {
                return Err(StoreError::Invalid("SPOT_RESERVE_INTENT_SOURCE_MISMATCH"));
            }
            verify_cash_reserve_sources(&plan.sources, sources, input.now_ms)?;
            let peers = Self::cash_spot_peer_debits_sql(
                tx,
                scope,
                plan.purchase.quote_currency(),
                balance_at,
                input.now_ms,
                Some(&header.intent_id),
            )?;
            let estimate = plan.purchase.reservation_estimate(
                current,
                peers.pending_quote_debit,
                plan.stop_price,
                plan.max_slippage_bps,
                plan.effective_entry_cap_usd,
            )?;
            let (entry, loss) = plan.purchase.native_usdt_reservation_amounts(
                plan.stop_price,
                plan.max_slippage_bps,
                plan.effective_entry_cap_usd,
            )?;
            let rate = RiskAmount::parse(&current.usd_per_quote.normalize().to_string())
                .map_err(|_| StoreError::Invalid("SPOT_RESERVE_VALUATION_CHANGED"))?;
            if estimate.planned_loss_usd != plan.planned_loss_usd
                || input.conversion_rate != rate
                || &input.proposal.entry_upper_usd != entry.amount()
                || &input.proposal.loss_usd != loss.usd.amount()
                || &input.proposal.loss_usdt != loss.usdt.amount()
            {
                return Err(StoreError::Invalid("SPOT_RESERVE_PROPOSAL_MISMATCH"));
            }
            Ok(plan.strategy_instance)
        })
    }

    /// The fixed purchase must still fit signed funds AFTER HELD. Reuse
    /// the original source/rules/peer checks under the joint writer lock.
    #[expect(
        clippy::too_many_arguments,
        reason = "Bind the exact reservation and fresh cash observation."
    )]
    pub(crate) fn verify_cash_post_sources_sql(
        db: &Connection,
        scope: (&str, &str),
        intent_id: &str,
        plan_hash: &str,
        held_at: i64,
        now: i64,
        current: &crate::risk::CashSpotBuyInput,
        sources: &CashSpotPlanSources,
    ) -> StoreResult<()> {
        let header = Self::find_intent_header_sql(db, Some(scope), "intent_id", intent_id)?
            .ok_or(StoreError::Invalid("SPOT_POST_INTENT_MISSING"))?;
        let plan = Self::cash_spot_plan_sql(db, scope, &header)?
            .ok_or(StoreError::Invalid("SPOT_POST_PLAN_REQUIRED"))?;
        if header.state != IntentState::Reserved
            || header.plan_hash != plan_hash
            || header.deadline <= now
            || held_at <= 0
            || sources.funds_received_at_ms <= held_at
            || sources.quote_received_at_ms <= held_at
        {
            return Err(StoreError::Invalid("SPOT_POST_HELD_SOURCE_UNPROVEN"));
        }
        verify_cash_reserve_sources(&plan.sources, sources, now)?;
        let peers = Self::cash_spot_peer_debits_sql(
            db,
            scope,
            plan.purchase.quote_currency(),
            sources.funds_received_at_ms,
            now,
            Some(intent_id),
        )?;
        let estimate = plan.purchase.reservation_estimate(
            current,
            peers.pending_quote_debit,
            plan.stop_price,
            plan.max_slippage_bps,
            plan.effective_entry_cap_usd,
        )?;
        if estimate.planned_loss_usd != plan.planned_loss_usd {
            return Err(StoreError::Invalid("SPOT_POST_RESERVED_LOSS_CHANGED"));
        }
        Ok(())
    }

    pub(crate) fn read_cash_spot_intent_sql(
        db: &Connection,
        scope: (&str, &str),
        key: &str,
    ) -> StoreResult<Option<StoredIntent<CashSpotIntentPlan>>> {
        let Some(header) = Self::find_intent_header_sql(db, Some(scope), "idempotency_key", key)?
        else {
            return Ok(None);
        };
        let plan = Self::cash_spot_plan_sql(db, scope, &header)?
            .ok_or(StoreError::Invalid("SPOT_PREPARED_PRODUCT_CONFLICT"))?;
        Ok(Some(header.with_plan(plan)))
    }
}

#[cfg(test)]
mod cash_source_freshness_tests {
    use super::*;

    fn sources(at: i64) -> CashSpotPlanSources {
        CashSpotPlanSources {
            reference_generation: "reference".into(),
            fee_generation: "fee".into(),
            reference_received_at_ms: at,
            quote_received_at_ms: at,
            quote_exchange_at_ms: at,
            funds_received_at_ms: at,
            fee_received_at_ms: at,
            fee_exchange_at_ms: at,
            observed_at_ms: at,
        }
    }

    #[test]
    fn immutable_plan_and_current_observation_have_distinct_freshness_boundaries() {
        let plan = sources(1_000);
        let current = sources(7_000);
        assert!(verify_cash_reserve_sources(&plan, &current, 7_000).is_ok());
        // No reuse of an old observation in place of a new source.
        assert!(verify_cash_reserve_sources(&plan, &plan, 7_000).is_err());
        let mut stale = current.clone();
        stale.quote_exchange_at_ms = 4_999;
        assert!(matches!(
            verify_cash_reserve_sources(&plan, &stale, 7_000),
            Err(StoreError::Invalid("SPOT_RESERVE_QUOTE_EXCHANGE_STALE"))
        ));
        stale = current.clone();
        stale.funds_received_at_ms = 1_999;
        assert!(matches!(
            verify_cash_reserve_sources(&plan, &stale, 7_000),
            Err(StoreError::Invalid("SPOT_RESERVE_FUNDS_STALE"))
        ));
        let mut invalid_plan = plan.clone();
        invalid_plan.observed_at_ms = 3_001;
        assert!(verify_cash_reserve_sources(&invalid_plan, &current, 7_000).is_err());
        let mut future = current.clone();
        future.observed_at_ms = 7_001;
        assert!(verify_cash_reserve_sources(&plan, &future, 7_000).is_err());
        let mut changed = current.clone();
        changed.fee_generation = "other-fee".into();
        assert!(verify_cash_reserve_sources(&plan, &changed, 7_000).is_err());
        let mut regressed = sources(2_000);
        regressed.quote_exchange_at_ms = 999;
        assert!(matches!(
            verify_cash_reserve_sources(&plan, &regressed, 2_000),
            Err(StoreError::Invalid("SPOT_RESERVE_SOURCE_TIME_REGRESSION"))
        ));
    }
}
