//! One coherent account census snapshot. Observations do not grant a send or release.
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct AccountCensusRequest {
    pub positions: Vec<(String, String)>,
    pub client_order_ids: Vec<String>,
    pub terminal_peer_release_intent: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct AccountPositionCensus {
    pub instrument: String,
    pub direction: String,
    pub lots: Vec<StoredLot>,
    pub owned_proofs: Vec<(String, Option<ProtectionReceipt>, Option<CentralReceipt>)>,
}

/// Raw terminal-peer inputs, deliberately not a verified settlement/release proof.
/// Replaying the original fill/bill/fee validator remains mandatory before release.
#[derive(Debug, Clone)]
pub struct TerminalPeerSources {
    pub intent_id: String,
    pub receipt: Option<OperationReceipt>,
    pub late_pending: bool,
    pub fills: Option<SourceCursor>,
    pub bills: Option<SourceCursor>,
    pub lots: Vec<StoredLot>,
}

#[derive(Debug, Clone)]
pub struct AccountCensusSnapshot {
    pub observed_at_ms: i64,
    pub positions: Vec<AccountPositionCensus>,
    pub pending_orders: Vec<Option<StoredIntent>>,
    pub intents: Vec<(StoredIntent, Option<CentralReceipt>)>,
    /// Cash obligations are validated under this same SQL snapshot.
    pub cash_intents: Vec<CashSpotCensusEntry>,
    pub pending_central: Vec<String>,
    pub terminal_peer_sources: Vec<TerminalPeerSources>,
    /// Original immutable fill/bill/fee sources replayed in this very snapshot.
    /// These peers still require the caller's independently signed flat venue census.
    pub verified_terminal_peers: BTreeSet<String>,
    pub financial_risk: FinancialRisk,
    pub financial_nav_readiness: AccountNavReadiness,
    pub policy: AccountPolicySnapshot,
}

#[derive(Debug, Clone, Serialize)]
pub struct CashSpotCensusEntry {
    pub intent: StoredIntent<CashSpotIntentPlan>,
    pub reservation: Option<CentralReceipt>,
    pub terminal_release: Option<EntrySettlementEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flat_close_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_exposure: Option<CashSpotLiveCensus>,
}

/// One original entry, its accounted settlement and exact retained stop.
/// The caller must still prove the signed balance and live venue algo.
#[derive(Debug, Clone, Serialize)]
pub struct CashSpotLiveCensus {
    pub settlement: EntrySettlementEvidence,
    pub claim: crate::finance::CashSpotStopClaim,
    pub protection: ProtectionReceipt,
}

/// Scheduling address only, derived from the validated immutable plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryCandidate {
    pub intent_id: String,
    pub deadline: i64,
}

impl AccountStore {
    pub(crate) fn active_intents_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
    ) -> StoreResult<Vec<StoredIntent>> {
        let ids = Self::active_intent_ids_sql(db, scope, limit)?;
        Self::census_load_intents(db, scope, ids)
    }

    fn active_intent_ids_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
    ) -> StoreResult<Vec<String>> {
        if let Some((i, a)) = scope {
            Self::verify_source_account_sql(db, i, a)?;
        }
        let (sql, args) = match scope {
            None => (
                "SELECT intent_id FROM intents WHERE state IN('PREPARED','RESERVED','POSTING','UNKNOWN','ACKNOWLEDGED','PARTIALLY_FILLED') ORDER BY state,updated_at,intent_id LIMIT ?1",
                vec![rusqlite::types::Value::from(limit.min(1000) as i64)],
            ),
            Some((i, a)) => (
                "SELECT intent_id FROM intents WHERE state IN('PREPARED','RESERVED','POSTING','UNKNOWN','ACKNOWLEDGED','PARTIALLY_FILLED') AND installation_id=?2 AND account_key=?3 ORDER BY state,updated_at,intent_id LIMIT ?1",
                vec![
                    (limit.min(1000) as i64).into(),
                    i.to_owned().into(),
                    a.to_owned().into(),
                ],
            ),
        };
        let mut q = db.prepare(sql)?;
        let ids = q
            .query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    pub(crate) fn reconcilable_intents_page_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
        offset: usize,
        now: i64,
    ) -> StoreResult<Vec<StoredIntent>> {
        let ids = Self::reconcilable_intent_ids_sql(db, scope, limit, offset, now)?;
        Self::census_load_intents(db, scope, ids)
    }

    pub(crate) fn recovery_candidates_sql(
        db: &Connection,
        scope: (&str, &str),
        limit: usize,
        offset: usize,
        now: i64,
    ) -> StoreResult<Vec<RecoveryCandidate>> {
        Self::reconcilable_intent_ids_sql(db, Some(scope), limit, offset, now)?
            .into_iter()
            .map(|id| {
                let product = Self::find_product_intent_sql(db, Some(scope), "intent_id", &id)?
                    .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
                Ok(match product {
                    TradeIntentReadback::Contract(intent) => RecoveryCandidate {
                        intent_id: intent.intent_id,
                        deadline: intent.deadline,
                    },
                    TradeIntentReadback::CashSpot(intent) => RecoveryCandidate {
                        intent_id: intent.intent_id,
                        deadline: intent.deadline,
                    },
                    TradeIntentReadback::CashSpotSale(intent) => RecoveryCandidate {
                        intent_id: intent.intent_id,
                        deadline: intent.deadline,
                    },
                })
            })
            .collect()
    }

    fn reconcilable_intent_ids_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
        offset: usize,
        now: i64,
    ) -> StoreResult<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        if let Some((i, a)) = scope {
            Self::verify_source_account_sql(db, i, a)?;
        }
        // The CTEs scope EVERY original union branch and correlated join.
        // Explicit main.* references prevent accidental recursive CTE lookup.
        let prefix = if scope.is_some() {
            "WITH intents AS (SELECT * FROM main.intents WHERE installation_id=?4 AND account_key=?5), risk_receipts AS (SELECT * FROM main.risk_receipts WHERE installation_id=?4 AND account_key=?5), operation_receipts AS (SELECT * FROM main.operation_receipts WHERE installation_id=?4 AND account_key=?5) "
        } else {
            ""
        };
        let original = "SELECT intent_id FROM (
            SELECT intent_id,CASE WHEN state='UNSENT_PENDING_CENTRAL' THEN 0 ELSE 3 END AS priority
            FROM risk_receipts
            WHERE state IN('HELD','POSTED','UNKNOWN','OPEN','TERMINAL_PENDING_CENTRAL','UNSENT_PENDING_CENTRAL','LATE_SETTLEMENT_PENDING')
            UNION ALL
            SELECT i.intent_id,1 AS priority FROM intents i
            JOIN operation_receipts o ON o.operation_id='risk-reserve:'||i.intent_id
            WHERE o.kind='RISK_RESERVE_ATTEMPT' AND o.request_hash=i.request_hash
              AND i.state IN('PREPARED','REJECTED')
              AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.intent_id=i.intent_id)
              AND NOT EXISTS(SELECT 1 FROM operation_receipts ack
                WHERE ack.operation_id='central-release:'||o.result_ref AND ack.kind='CENTRAL_RELEASE')
            UNION ALL
            SELECT i.intent_id,2 AS priority FROM intents i
            WHERE i.state='PREPARED' AND i.deadline<=?2
              AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.intent_id=i.intent_id)
              AND NOT EXISTS(SELECT 1 FROM operation_receipts a WHERE a.operation_id='risk-reserve:'||i.intent_id)
            ) GROUP BY intent_id ORDER BY MIN(priority),intent_id LIMIT ?1 OFFSET ?3";
        let mut args = vec![
            rusqlite::types::Value::from(limit.min(100) as i64),
            now.into(),
            (offset.min(100_000) as i64).into(),
        ];
        if let Some((i, a)) = scope {
            args.push(i.to_owned().into());
            args.push(a.to_owned().into());
        }
        let mut q = db.prepare(&format!("{prefix}{original}"))?;
        let ids = q
            .query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    fn census_load_intents(
        db: &Connection,
        scope: Option<(&str, &str)>,
        ids: Vec<String>,
    ) -> StoreResult<Vec<StoredIntent>> {
        ids.into_iter()
            .map(|id| {
                Self::lookup_trade_intent_sql(db, scope, &TradeIntentLookup::IntentId(id))?
                    .ok_or(StoreError::Invalid("INTENT_MISSING"))
            })
            .collect()
    }

    pub(crate) fn risk_census_intents_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
        now: i64,
    ) -> StoreResult<(Vec<StoredIntent>, Vec<String>)> {
        let (ids, pending) = Self::risk_census_ids_sql(db, scope, limit, now)?;
        Ok((Self::census_load_intents(db, scope, ids)?, pending))
    }

    fn risk_census_ids_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        limit: usize,
        now: i64,
    ) -> StoreResult<(Vec<String>, Vec<String>)> {
        if limit == 0 || limit > 100 {
            return Err(StoreError::Invalid("COHORT_CENSUS_LIMIT_INVALID"));
        }
        let live = Self::active_intent_ids_sql(db, scope, limit)?;
        let pending = Self::reconcilable_intent_ids_sql(db, scope, limit, 0, now)?;
        let all: BTreeSet<_> = live.iter().chain(&pending).cloned().collect();
        if live.len() >= limit || pending.len() >= limit || all.len() >= limit {
            return Err(StoreError::Invalid("COHORT_LOCAL_INTENTS_TRUNCATED"));
        }
        let pending: BTreeSet<_> = pending.into_iter().collect();
        Ok((all.into_iter().collect(), pending.into_iter().collect()))
    }

    /// The common bounded selection must count every product before splitting.
    pub(crate) fn census_intents_sql(
        db: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        limit: usize,
        now: i64,
        releasing: Option<&str>,
    ) -> StoreResult<(Vec<StoredIntent>, Vec<CashSpotCensusEntry>, Vec<String>)> {
        let (ids, pending) = Self::risk_census_ids_sql(db, Some(scope), limit, now)?;
        let mut contracts = Vec::new();
        let mut cash = Vec::new();
        let mut contract_pending = Vec::new();
        let mut live_cash = Vec::new();
        for id in ids {
            let product = Self::lookup_product_intent_sql(
                db,
                scope,
                &TradeIntentLookup::IntentId(id.clone()),
            )?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
            let unresolved = pending.binary_search(&id).is_ok();
            match product {
                TradeIntentReadback::Contract(intent) => {
                    contracts.push(*intent);
                    if unresolved {
                        contract_pending.push(id);
                    }
                }
                TradeIntentReadback::CashSpotSale(sale) => {
                    // A prepared local reduction without a reservation or
                    // POST cannot create independent central exposure. Keep
                    // every unresolved or actually posted sale fail-closed.
                    let uncommitted: bool = db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM intents i
                         WHERE i.installation_id=?1 AND i.account_key=?2 AND i.intent_id=?3
                         AND i.risk_increase=0 AND i.state='PREPARED'
                         AND i.begin_post_at IS NULL AND i.exchange_order_id IS NULL
                         AND NOT EXISTS(SELECT 1 FROM risk_entries e WHERE e.installation_id=i.installation_id
                           AND e.account_key=i.account_key AND e.intent_id=i.intent_id)
                         AND NOT EXISTS(SELECT 1 FROM risk_receipts r WHERE r.installation_id=i.installation_id
                           AND r.account_key=i.account_key AND r.intent_id=i.intent_id)
                         AND NOT EXISTS(SELECT 1 FROM operation_receipts o WHERE o.installation_id=i.installation_id
                           AND o.account_key=i.account_key AND o.operation_id='risk-reserve:'||i.intent_id)
                         AND NOT EXISTS(SELECT 1 FROM orders o WHERE o.installation_id=i.installation_id
                           AND o.account_key=i.account_key AND o.intent_id=i.intent_id)
                         AND NOT EXISTS(SELECT 1 FROM fills f WHERE f.installation_id=i.installation_id
                           AND f.account_key=i.account_key AND f.intent_id=i.intent_id))",
                        params![scope.0, scope.1, id],
                        |row| row.get(0),
                    )?;
                    if unresolved || sale.risk_increase || !uncommitted {
                        return Err(StoreError::Invalid("COHORT_SPOT_SALE_EXPOSURE_UNPROVEN"));
                    }
                }
                TradeIntentReadback::CashSpot(intent) => {
                    let reservation = Self::reservation_receipt_sql(
                        db,
                        Some(scope),
                        &id,
                        CentralReceiptView::ActiveExposure,
                    )?;
                    let no_post: bool = db.query_row(
                        "SELECT begin_post_at IS NULL AND exchange_order_id IS NULL
                         FROM intents WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",
                        params![scope.0, scope.1, id],
                        |r| r.get(0),
                    )?;
                    let valid = match intent.state {
                        IntentState::Prepared if !unresolved && reservation.is_none() => {
                            db.query_row(
                                "SELECT NOT EXISTS(SELECT 1 FROM risk_entries
                                 WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                                 AND NOT EXISTS(SELECT 1 FROM risk_receipts
                                 WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3)
                                 AND NOT EXISTS(SELECT 1 FROM operation_receipts
                                 WHERE installation_id=?1 AND account_key=?2
                                   AND operation_id='risk-reserve:'||?3)",
                                params![scope.0, scope.1, id],
                                |r| r.get::<_, bool>(0),
                            )?
                        }
                        IntentState::Reserved if unresolved && reservation.is_some() => {
                            db.query_row(
                                "SELECT EXISTS(SELECT 1 FROM risk_receipts r JOIN risk_entries e
                                   ON e.installation_id=r.installation_id
                                   AND e.account_key=r.account_key AND e.intent_id=r.intent_id
                                   AND e.reservation_key=r.reservation_key
                                   AND e.plan_sha256=r.plan_hash AND e.policy_revision=r.policy_revision
                                 JOIN account_policy p
                                   ON p.installation_id=e.installation_id AND p.account_key=e.account_key
                                   AND p.campaign_id=e.campaign_id AND p.singleton=1
                                 WHERE r.installation_id=?1 AND r.account_key=?2 AND r.intent_id=?3
                                   AND r.plan_hash=?4 AND r.policy_revision=?5
                                   AND r.state='HELD' AND e.state='HELD')",
                                params![
                                    scope.0,
                                    scope.1,
                                    id,
                                    intent.plan_hash,
                                    intent.policy_revision
                                ],
                                |r| r.get::<_, bool>(0),
                            )?
                        }
                        _ => false,
                    };
                    let (terminal_release, flat_close_digest) =
                        if matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
                            && unresolved
                            && !no_post
                            && releasing == Some(id.as_str())
                            && intent.risk_increase
                        {
                            let receipt = reservation
                                .as_ref()
                                .ok_or(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"))?;
                            let (proof, close) = Self::cash_terminal_release_proof_sql(
                                db, scope, &intent, receipt, now,
                            )?;
                            (Some(proof), close)
                        } else {
                            (None, None)
                        };
                    if !intent.risk_increase {
                        return Err(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"));
                    }
                    if !(no_post && valid) && terminal_release.is_none() {
                        if !unresolved
                            || no_post
                            || !matches!(intent.state, IntentState::Filled | IntentState::Cancelled)
                        {
                            return Err(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"));
                        }
                        let receipt = reservation
                            .as_ref()
                            .ok_or(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"))?;
                        let settlement =
                            Self::cash_live_entry_settlement_sql(db, scope, &intent, receipt)?;
                        live_cash.push((cash.len(), settlement, receipt.clone()));
                    }
                    cash.push(CashSpotCensusEntry {
                        intent: *intent,
                        reservation,
                        terminal_release,
                        flat_close_digest,
                        live_exposure: None,
                    });
                }
            }
        }
        // The original restore validator also excludes orphan cash lots,
        // triggered stops, mismatched claim quantities and foreign receipts.
        // Reuse it for the complete bounded set, not independently per lot.
        let receipts = live_cash
            .iter()
            .map(|(_, _, receipt)| receipt.clone())
            .collect::<Vec<_>>();
        let protections = Self::recovery_cash_protections_sql(db, scope, &receipts)?;
        if protections.len() != live_cash.len() {
            return Err(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"));
        }
        for ((index, settlement, _), (claim, protection)) in live_cash.into_iter().zip(protections)
        {
            if claim.original_intent_id != cash[index].intent.intent_id
                || protection.intent_id != claim.original_intent_id
            {
                return Err(StoreError::Invalid("COHORT_SPOT_EXPOSURE_UNPROVEN"));
            }
            cash[index].live_exposure = Some(CashSpotLiveCensus {
                settlement,
                claim,
                protection,
            });
        }
        Ok((contracts, cash, contract_pending))
    }

    fn cash_live_entry_settlement_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotIntentPlan>,
        receipt: &CentralReceipt,
    ) -> StoreResult<EntrySettlementEvidence> {
        let denied = || StoreError::Invalid("COHORT_SPOT_ENTRY_SETTLEMENT_UNPROVEN");
        let id = &intent.intent_id;
        let proof = Self::final_entry_settlement_receipt_sql(tx, scope.0, scope.1, id, false)?
            .ok_or_else(denied)?;
        if proof.venue_filled_quantity <= Decimal::ZERO
            || proof.cumulative_entry_usd <= Decimal::ZERO
            || proof.plan_hash != intent.plan_hash
            || receipt.plan_hash != intent.plan_hash
            || proof.reservation_key != receipt.reservation_key
            || receipt.account_key != scope.1
            || receipt.intent_id != *id
            || Self::entry_late_pending_sql(tx, Some(scope), id)?
            || !Self::cash_entry_acknowledged_sql(tx, scope, id, &proof)?
        {
            return Err(denied());
        }
        Self::verify_cash_entry_settlement_sources_sql(
            tx,
            scope,
            id,
            &proof,
            "COHORT_SPOT_ENTRY_SETTLEMENT_UNPROVEN",
        )?;
        Ok(proof)
    }

    fn cash_entry_acknowledged_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        id: &str,
        proof: &EntrySettlementEvidence,
    ) -> StoreResult<bool> {
        let revision = i64::try_from(proof.settlement_revision)
            .map_err(|_| StoreError::Invalid("COHORT_SPOT_ENTRY_SETTLEMENT_UNPROVEN"))?;
        Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM risk_entries e JOIN operation_receipts o
              ON o.installation_id=e.installation_id AND o.account_key=e.account_key
              AND o.operation_id='entry-terminal-settled:'||e.intent_id||':r'||e.entry_settlement_revision
              WHERE e.installation_id=?1 AND e.account_key=?2 AND e.intent_id=?3
              AND e.reservation_key=?4 AND e.plan_sha256=?5 AND e.state='OPEN'
              AND e.entry_settled_usd=?8 AND e.entry_settlement_revision=?6
              AND e.entry_settlement_digest=?7 AND o.kind='ENTRY_TERMINAL_SETTLED'
              AND o.request_hash=e.plan_sha256 AND o.result_ref=e.entry_settlement_digest)",
            params![
                scope.0,
                scope.1,
                id,
                proof.reservation_key,
                proof.plan_hash,
                revision,
                proof.source_digest,
                proof.cumulative_entry_usd.normalize().to_string(),
            ],
            |row| row.get(0),
        )?)
    }

    // This exception is available only to the selected terminal release,
    // never to ordinary entry admission. Revalidate the original evidence
    // and its joint money acknowledgement in the same SQL snapshot.
    fn cash_terminal_release_proof_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: (&str, &str),
        intent: &StoredIntent<CashSpotIntentPlan>,
        receipt: &CentralReceipt,
        now: i64,
    ) -> StoreResult<(EntrySettlementEvidence, Option<String>)> {
        let id = &intent.intent_id;
        let denied = || StoreError::Invalid("COHORT_SPOT_TERMINAL_RELEASE_UNPROVEN");
        let proof = Self::final_entry_settlement_receipt_sql(tx, scope.0, scope.1, id, false)?
            .ok_or_else(denied)?;
        if proof.venue_filled_quantity < Decimal::ZERO
            || (proof.venue_filled_quantity == Decimal::ZERO
                && (intent.state != IntentState::Cancelled
                    || proof.cumulative_entry_usd != Decimal::ZERO))
            || (proof.venue_filled_quantity > Decimal::ZERO
                && proof.cumulative_entry_usd <= Decimal::ZERO)
            || proof.plan_hash != intent.plan_hash
            || proof.reservation_key != receipt.reservation_key
            || receipt.account_key != scope.1
            || receipt.intent_id != *id
            || Self::entry_late_pending_sql(tx, Some(scope), id)?
            || Self::active_lots_sql(tx, Some(scope), &intent.instrument_id)?
                .iter()
                .any(|lot| lot.remaining_qty != Decimal::ZERO)
        {
            return Err(denied());
        }
        if !Self::cash_entry_acknowledged_sql(tx, scope, id, &proof)? {
            return Err(denied());
        }
        if proof.venue_filled_quantity > Decimal::ZERO {
            let close = Self::cash_spot_flat_close_sql(tx, scope, id, &proof, now)?;
            return Ok((proof, Some(close)));
        }
        let mut frontier = i64::MAX;
        for (source, partition) in [("fills", "SPOT"), ("bills", "account")] {
            let cursor = Self::scoped_source_cursor_sql(tx, scope.0, scope.1, source, partition)?
                .ok_or_else(denied)?;
            if cursor.generation <= 0
                || !cursor.cursor.is_empty()
                || !cursor.coverage_gaps.is_empty()
            {
                return Err(denied());
            }
            frontier = frontier.min(cursor.watermark);
        }
        let changes = tx.total_changes();
        let original = Self::bind_terminal_entry_settlement_sql(
            tx,
            Some(scope),
            id,
            proof.venue_update_ms,
            Decimal::ZERO,
            frontier,
        )?;
        if original != proof || tx.total_changes() != changes {
            return Err(denied());
        }
        Ok((proof, None))
    }

    pub(crate) fn census_snapshot_sql(
        db: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        request: AccountCensusRequest,
        now: i64,
    ) -> StoreResult<AccountCensusSnapshot> {
        Self::verify_source_account_sql(db, installation, account)?;
        if request.positions.len() > 100 || request.client_order_ids.len() > 100 {
            return Err(StoreError::Invalid("COHORT_CENSUS_REQUEST_TOO_LARGE"));
        }
        let scope = Some((installation, account));
        let positions = request
            .positions
            .into_iter()
            .map(|(instrument, direction)| {
                let lots = Self::active_lots_sql(db, scope, &instrument)?;
                let owned_proofs = lots
                    .iter()
                    .filter(|lot| lot.side == direction)
                    .map(|lot| {
                        let id = lot
                            .intent_id
                            .as_ref()
                            .ok_or(StoreError::Invalid("UNATTRIBUTED_POSITION_LOT"))?;
                        Ok((
                            id.clone(),
                            Self::protection_sql(db, scope, id)?,
                            Self::reservation_receipt_sql(
                                db,
                                scope,
                                id,
                                CentralReceiptView::ActiveExposure,
                            )?,
                        ))
                    })
                    .collect::<StoreResult<Vec<_>>>()?;
                Ok(AccountPositionCensus {
                    instrument,
                    direction,
                    lots,
                    owned_proofs,
                })
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let pending_orders = request
            .client_order_ids
            .into_iter()
            .map(|key| {
                Self::lookup_trade_intent_sql(db, scope, &TradeIntentLookup::ClientOrderId(key))
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let (intents, cash_intents, pending_central) = Self::census_intents_sql(
            db,
            (installation, account),
            request.limit,
            now,
            request.terminal_peer_release_intent.as_deref(),
        )?;
        let mut terminal_peer_sources = Vec::new();
        let mut verified_terminal_peers = BTreeSet::new();
        if let Some(releasing) = request.terminal_peer_release_intent {
            for intent in &intents {
                let Some(contract) =
                    crate::finance::LinearUsdtContract::parse(&intent.instrument_id)
                else {
                    continue;
                };
                if !intent.risk_increase
                    || intent.state != IntentState::Filled
                    || intent.plan.inverse
                    || intent.plan.settlement_currency != "USDT"
                    || releasing == intent.intent_id
                    || pending_central.binary_search(&intent.intent_id).is_err()
                {
                    continue;
                }
                let late_pending: bool = db.query_row("SELECT state='LATE_SETTLEMENT_PENDING' FROM risk_receipts WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3",params![installation,account,intent.intent_id],|r|r.get(0)).optional()?.unwrap_or(false);
                let sources = TerminalPeerSources {
                    intent_id: intent.intent_id.clone(),
                    receipt: Self::operation_sql(
                        db,
                        scope,
                        &format!("entry-settlement:{}", intent.intent_id),
                    )?,
                    late_pending,
                    fills: Self::scoped_source_cursor_sql(
                        db,
                        installation,
                        account,
                        "fills",
                        contract.fill_partition(),
                    )?,
                    bills: Self::scoped_source_cursor_sql(
                        db,
                        installation,
                        account,
                        "bills",
                        "account",
                    )?,
                    lots: Self::active_lots_sql(db, scope, &intent.instrument_id)?,
                };
                if Self::verify_terminal_peer_sources_sql(db, scope, intent, &sources)? {
                    verified_terminal_peers.insert(intent.intent_id.clone());
                }
                terminal_peer_sources.push(sources);
            }
        }
        let intents = intents
            .into_iter()
            .map(|intent| {
                let receipt = Self::reservation_receipt_sql(
                    db,
                    scope,
                    &intent.intent_id,
                    CentralReceiptView::ActiveExposure,
                )?;
                Ok((intent, receipt))
            })
            .collect::<StoreResult<Vec<_>>>()?;
        let (financial_risk, _, nav_readiness) =
            Self::financial_risk_observed_sql(db, scope, now, None)?;
        Ok(AccountCensusSnapshot {
            observed_at_ms: now,
            positions,
            pending_orders,
            intents,
            cash_intents,
            pending_central,
            terminal_peer_sources,
            verified_terminal_peers,
            financial_risk,
            financial_nav_readiness: nav_readiness
                .ok_or(StoreError::Invalid("ACCOUNT_NAV_READINESS_MISSING"))?,
            policy: Self::account_policy_sql(db, scope)?,
        })
    }

    fn verify_terminal_peer_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        scope: Option<(&str, &str)>,
        intent: &StoredIntent,
        sources: &TerminalPeerSources,
    ) -> StoreResult<bool> {
        let Some(saved) = sources.receipt.as_ref().filter(|saved| {
            saved.kind == "ENTRY_SETTLEMENT_PROVEN" && saved.request_hash == intent.plan_hash
        }) else {
            return Ok(false);
        };
        let proof: EntrySettlementEvidence = serde_json::from_str(&saved.result_ref)
            .map_err(|_| StoreError::Invalid("COHORT_TERMINAL_PEER_PROOF_CORRUPT"))?;
        if proof.schema != "okx.entry-terminal-settlement/v1"
            || proof.intent_id != intent.intent_id
            || proof.plan_hash != intent.plan_hash
            || sources.late_pending
        {
            return Ok(false);
        }
        let (Some(fills), Some(bills)) = (&sources.fills, &sources.bills) else {
            return Ok(false);
        };
        let Some(contract) = crate::finance::LinearUsdtContract::parse(&intent.instrument_id)
        else {
            return Ok(false);
        };
        if fills.source != "fills"
            || fills.stream_partition != contract.fill_partition()
            || bills.source != "bills"
            || bills.stream_partition != "account"
            || fills.generation <= 0
            || bills.generation <= 0
            || !fills.cursor.is_empty()
            || !bills.cursor.is_empty()
            || !fills.coverage_gaps.is_empty()
            || !bills.coverage_gaps.is_empty()
        {
            return Ok(false);
        }
        let frontier = fills.watermark.min(bills.watermark);
        if frontier < proof.venue_update_ms
            || frontier < proof.source_covered_through_ms
            || sources.lots.iter().any(|lot| {
                lot.intent_id.as_deref() == Some(intent.intent_id.as_str())
                    && lot.remaining_qty > Decimal::ZERO
            })
        {
            return Ok(false);
        }
        // An existing terminal witness is required above. Re-run the complete
        // original immutable source validator; a cached receipt is not proof.
        let changes = tx.total_changes();
        let original = Self::bind_terminal_entry_settlement_sql(
            tx,
            scope,
            &intent.intent_id,
            proof.venue_update_ms,
            proof.venue_filled_quantity,
            frontier,
        )?;
        if tx.total_changes() != changes {
            return Err(StoreError::Invalid("COHORT_TERMINAL_PEER_REPLAY_WROTE_SQL"));
        }
        if original != proof {
            return Err(StoreError::Invalid("COHORT_TERMINAL_PEER_SOURCE_CHANGED"));
        }
        Ok(true)
    }
}
