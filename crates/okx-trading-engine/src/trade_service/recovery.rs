use super::*;
use crate::execution_store::ExecutionStore;
use std::str::FromStr;

#[derive(Default)]
pub(super) struct RecoverySchedule {
    pages: HashMap<String, usize>,
    attempts: HashMap<(String, String), RecoveryAttempt>,
}
struct RecoveryAttempt {
    count: u8,
    due: Instant,
    incident_emitted: bool,
}
pub(super) const RECOVERY_DELAYS_SECONDS: [u64; 6] = [1, 2, 4, 8, 16, 30];
// One maintenance turn reads at most 16 native intents per account.
// The SQL API itself supports bounded pages up to 100, without full scans.
pub(super) const RECOVERY_BATCH: usize = 16;
impl RecoverySchedule {
    pub(super) fn page(&self, account: &str) -> usize {
        *self.pages.get(account).unwrap_or(&0)
    }

    pub(super) fn advance_page(&mut self, account: &str, offset: usize, len: usize) {
        self.pages.insert(
            account.to_owned(),
            if len == RECOVERY_BATCH && offset < 100_000 - RECOVERY_BATCH {
                offset + RECOVERY_BATCH
            } else {
                0
            },
        );
    }

    pub(super) fn due(&mut self, account: &str, intent: &str, clock: Instant) -> bool {
        let key = (account.to_owned(), intent.to_owned());
        // Scheduling metadata is bounded; a pruned entry only causes an
        // earlier safe readback, never another risk grant or venue POST.
        if self.attempts.len() >= 16_384 && !self.attempts.contains_key(&key) {
            self.attempts.retain(|_, value| value.due > clock);
            if self.attempts.len() >= 16_384 {
                self.attempts.clear();
            }
        }
        let attempt = self.attempts.entry(key).or_insert(RecoveryAttempt {
            count: 0,
            due: clock,
            incident_emitted: false,
        });
        if clock < attempt.due {
            return false;
        }
        let seconds = RECOVERY_DELAYS_SECONDS[usize::from(attempt.count.min(5))];
        // Stable bounded jitter distributes same-second account recovery
        // across workers without requiring a new RNG or a persistence layer.
        let key_digest = Sha256::digest(format!("{account}:{intent}").as_bytes());
        let jitter_ms = u64::from(key_digest[0]) % 251;
        attempt.due = clock + Duration::from_millis(seconds * 1_000 + jitter_ms);
        attempt.count = attempt.count.saturating_add(1);
        true
    }

    pub(super) fn observe_campaign_opening(&mut self, campaign: &str, result: &Result<(), String>) {
        // The next original source capture may complete a normal pending
        // window. Exponential backoff is for failures, not a moving frontier.
        // This changes scheduling only: every turn must prove fresh SQL
        // coverage and identity before it can install or refresh readiness.
        if result.is_ok()
            || matches!(result, Err(reason) if reason == "ENTRY_BASELINE_CAPTURE_PENDING")
        {
            self.finish("campaign-opening", campaign);
        }
    }

    pub(super) fn finish(&mut self, account: &str, intent: &str) {
        self.attempts
            .remove(&(account.to_owned(), intent.to_owned()));
    }

    pub(super) fn overdue_incident(
        &mut self,
        account: &str,
        intent: &str,
        deadline_ms: i64,
        now_ms: i64,
    ) -> bool {
        if now_ms.saturating_sub(deadline_ms) < 30_000 {
            return false;
        }
        let Some(attempt) = self
            .attempts
            .get_mut(&(account.to_owned(), intent.to_owned()))
        else {
            return false;
        };
        if attempt.incident_emitted {
            return false;
        }
        attempt.incident_emitted = true;
        true
    }
}

// Conservative bound for OKX's short-lived canceled/unfilled order
// history. An expired archive cannot establish absence of lost POSTs.
fn verify_recovery_order_history_window(backup: i64, observed: i64) -> Result<(), String> {
    if backup <= 0 || observed < backup || observed - backup >= 119 * 60_000 {
        return Err("STORAGE_RECOVERY_ORDER_HISTORY_NOT_PROVEN".into());
    }
    Ok(())
}

#[cfg(test)]
mod recovery_history_tests {
    use super::verify_recovery_order_history_window;

    #[test]
    fn crash_history_window_never_certifies_expired_or_future_backup() {
        let observed = 1_800_000_000_000;
        assert!(verify_recovery_order_history_window(observed - 60_000, observed).is_ok());
        assert!(verify_recovery_order_history_window(observed - 119 * 60_000, observed).is_err());
        assert!(
            verify_recovery_order_history_window(observed - 89 * 86_400_000, observed).is_err()
        );
        assert!(verify_recovery_order_history_window(observed + 1, observed).is_err());
        assert!(verify_recovery_order_history_window(0, observed).is_err());
    }
}

fn recovery_matches(
    local: &okx_trade_execution::RecoverySnapshot,
    central: &RiskAccountBudget,
) -> Result<(), String> {
    if !local.coverage_complete
        || local.unresolved_intents
        || central.active_reservations != local.active_receipts.len() as u64
        || dec(&central.occupied_usd)?
            != local
                .active_receipts
                .iter()
                .map(|r| r.requested_loss_usd)
                .sum::<Decimal>()
        || dec(&central.cumulative_loss_usd)? > local.cumulative_loss_usd
    {
        return Err("STORAGE_RECOVERY_INCOMPLETE".into());
    }
    Ok(())
}
type ProtectionRecoveryCheck = (String, String, Option<Decimal>, String, Decimal);
async fn fresh_recovery_protection(
    trade: okx_api::TradeApi,
    (client, instrument, stop, side, owned): ProtectionRecoveryCheck,
) -> Result<(String, i64), String> {
    let value = trade.algo_order_by_client_id(&client).await.map_err(err)?;
    let received = now();
    if value.instrument_id != instrument
        || value.client_order_id != client
        || value.state != "live"
        || !value.failure_code.is_empty()
        || value.stop_loss_trigger_price_type != "mark"
        || Some(dec(&value.stop_loss_trigger_price)?) != stop
        || dec(&value.size)? < owned
        || value.side == side
    {
        return Err("STORAGE_RECOVERY_PROTECTION_UNVERIFIED".into());
    }
    Ok((digest(&value)?, received))
}
pub(super) type CashRecoveryProtection = (
    okx_trade_execution::finance::CashSpotStopClaim,
    okx_trade_execution::ProtectionReceipt,
);

pub(super) async fn fresh_recovery_cash_protection(
    trade: okx_api::TradeApi,
    (claim, receipt): CashRecoveryProtection,
) -> Result<(String, i64), String> {
    let request = okx_api::CashStopOrderRequest::new(
        &claim.instrument_id,
        &claim.client_order_id,
        claim.quote.order_base,
        claim.trigger_price,
    )
    .map_err(err)?;
    let source = trade
        .algo_order_by_client_id(&claim.client_order_id)
        .await
        .map_err(err)?;
    let received = now();
    request.verify_live(&source).map_err(err)?;
    if source.algo_order_id != receipt.algo_id {
        return Err("STORAGE_RECOVERY_CASH_STOP_IDENTITY_MISMATCH".into());
    }
    Ok((digest(&(&claim, &source))?, received))
}

fn verify_recovery_cash_amounts(
    owned: Decimal,
    cash: Decimal,
    available: Decimal,
    frozen: Decimal,
    liabilities: Decimal,
) -> Result<(), String> {
    if owned <= Decimal::ZERO
        || cash != owned
        || available < Decimal::ZERO
        || frozen < Decimal::ZERO
        || available.checked_add(frozen) != Some(cash)
        || liabilities != Decimal::ZERO
    {
        return Err("STORAGE_RECOVERY_CASH_BALANCE_UNPROVEN".into());
    }
    Ok(())
}

pub(super) fn recovery_cash_balances(
    balance: &okx_observation::AccountBalanceState,
    protections: &[CashRecoveryProtection],
) -> Result<Vec<(String, Decimal, Decimal, Decimal)>, String> {
    let mut owned = std::collections::BTreeMap::<String, Decimal>::new();
    for (claim, _) in protections {
        let pair = okx_trade_execution::finance::CashSpotPair::parse(&claim.instrument_id)
            .ok_or("STORAGE_RECOVERY_CASH_INSTRUMENT_INVALID")?;
        let total = owned.entry(pair.base.to_owned()).or_default();
        *total = total
            .checked_add(claim.input.owned_base)
            .ok_or("STORAGE_RECOVERY_CASH_QUANTITY_OVERFLOW")?;
    }
    let mut result = Vec::new();
    for (base, total) in owned {
        let mut rows = balance.details.iter().filter(|row| row.currency == base);
        let row = rows.next().ok_or("STORAGE_RECOVERY_CASH_BALANCE_MISSING")?;
        if rows.next().is_some() {
            return Err("STORAGE_RECOVERY_CASH_BALANCE_AMBIGUOUS".into());
        }
        let amount = |value: &Option<String>| {
            dec(value
                .as_deref()
                .ok_or("STORAGE_RECOVERY_CASH_BALANCE_MISSING")?)
        };
        let cash = amount(&row.cash_balance)?;
        let available = amount(&row.available_balance)?;
        let frozen = amount(&row.frozen_balance)?;
        verify_recovery_cash_amounts(total, cash, available, frozen, amount(&row.liabilities)?)?;
        result.push((base, cash, available, frozen));
    }
    Ok(result)
}

// History uses the same immutable ordinary-order terms as live SPOT
// Status. This is observation only, never a new POST or a release grant.
fn recovery_cash_order(order: &okx_api::HistoricalOrder) -> okx_api::TradeOrderDetails {
    okx_api::TradeOrderDetails {
        parent_algo_id: String::new(),
        parent_algo_client_id: String::new(),
        instrument_id: order.instrument_id.clone(),
        order_id: order.order_id.clone(),
        client_order_id: order.client_order_id.clone(),
        side: order.side.clone(),
        position_side: order.position_side.clone(),
        trade_mode: order.trade_mode.clone(),
        order_type: order.order_type.clone(),
        price: order.px.clone(),
        size: order.sz.clone(),
        accumulated_fill_size: order.accumulated_fill_size.clone(),
        average_fill_price: order.average_fill_price.clone(),
        state: order.state.clone(),
        creation_time_ms: order.creation_time_ms.clone(),
        update_time_ms: order.update_time_ms.clone(),
    }
}

fn recovery_order_identity<P>(
    intent: &StoredIntent<P>,
    instrument: &str,
    client: &str,
    order: &str,
) -> Result<(), String> {
    if order.is_empty()
        || client.is_empty()
        || intent.instrument_id != instrument
        || intent.client_order_id != client
        || intent
            .exchange_order_id
            .as_deref()
            .is_some_and(|id| id != order)
    {
        return Err("STORAGE_RECOVERY_ORDER_IDENTITY_MISMATCH".into());
    }
    Ok(())
}

fn recovery_history_order(
    intent: &okx_trade_execution::TradeIntentReadback,
    order: &okx_api::HistoricalOrder,
) -> Result<(), String> {
    use okx_trade_execution::TradeIntentReadback;
    match intent {
        TradeIntentReadback::Contract(intent) => recovery_order_identity(
            intent,
            &order.instrument_id,
            &order.client_order_id,
            &order.order_id,
        ),
        TradeIntentReadback::CashSpot(intent) => {
            if order.instrument_type != "SPOT" {
                return Err("STORAGE_RECOVERY_CASH_PRODUCT_MISMATCH".into());
            }
            super::cash_spot::verify_cash_order(intent, &recovery_cash_order(order))?;
            Ok(())
        }
        TradeIntentReadback::CashSpotSale(intent) => {
            if order.instrument_type != "SPOT" {
                return Err("STORAGE_RECOVERY_CASH_PRODUCT_MISMATCH".into());
            }
            super::cash_spot::verify_cash_sale_order(intent, &recovery_cash_order(order))?;
            Ok(())
        }
    }
}

// A retained binding was committed only after an independent signed parent
// and child read. The history must still agree with that exact child.
fn recovery_history_cash_child(
    binding: &okx_trade_execution::finance::CashSpotStopTrigger,
    order: &okx_api::HistoricalOrder,
) -> Result<(), String> {
    let created = order
        .creation_time_ms
        .parse::<i64>()
        .map_err(|_| "STORAGE_RECOVERY_CASH_CHILD_TIME_INVALID")?;
    let updated = order
        .update_time_ms
        .parse::<i64>()
        .map_err(|_| "STORAGE_RECOVERY_CASH_CHILD_TIME_INVALID")?;
    let size = dec(&order.sz)?;
    let filled = dec(&order.accumulated_fill_size)?;
    if order.instrument_type != "SPOT"
        || order.instrument_id != binding.instrument_id
        || order.order_id != binding.order_id
        || order.client_order_id != binding.order_client_id
        || order.trade_mode != "cash"
        || order.side != "sell"
        || order.order_type != "market"
        || !matches!(order.position_side.as_str(), "" | "net")
        || created != binding.order_created_at_ms
        || created < binding.triggered_at_ms
        || updated < created
        || size != binding.order_base
        || size <= Decimal::ZERO
        || filled < Decimal::ZERO
        || filled > size
        || !matches!(order.state.as_str(), "filled" | "canceled")
        || (order.state == "filled" && filled != size)
    {
        return Err("STORAGE_RECOVERY_CASH_CHILD_MISMATCH".into());
    }
    Ok(())
}

fn recovery_positions(rows: &[okx_observation::AccountPositionState]) -> Result<String, String> {
    let mut identity = Vec::new();
    for p in rows {
        let qty = dec(&p.position)?;
        if qty != Decimal::ZERO {
            identity.push((
                &p.instrument_id,
                &p.position_side,
                &p.margin_mode,
                exact(qty),
                p.average_price.clone(),
            ));
        }
    }
    identity.sort();
    digest(&identity)
}
fn recovery_fresh(observed: i64, received: i64) -> Result<(), String> {
    if !crate::config::evidence_fresh(received, observed, crate::config::ACCOUNT_MAX_AGE_MS) {
        return Err("STORAGE_RECOVERY_SOURCE_STALE".into());
    }
    Ok(())
}
fn recovery_generation(expected: u64, actual: u64, ready: bool) -> Result<(), String> {
    if expected == 0 || expected != actual || !ready {
        return Err("STORAGE_RECOVERY_GENERATION_CHANGED".into());
    }
    Ok(())
}
#[cfg(test)]
fn commit_recovery(
    store: &mut okx_trade_execution::AccountStore,
    local: &okx_trade_execution::RecoverySnapshot,
    central: &RiskAccountBudget,
    observed: i64,
    exchange: &str,
    evidence: &str,
) -> okx_trade_execution::StoreResult<()> {
    recovery_fresh(now(), observed)
        .map_err(|_| okx_trade_execution::StoreError::Invalid("STORAGE_RECOVERY_SOURCE_STALE"))?;
    let current = store.recovery_snapshot(now())?;
    recovery_matches(&current, central)
        .map_err(|_| okx_trade_execution::StoreError::Invalid("STORAGE_RECOVERY_INCOMPLETE"))?;
    if digest(&current.active_receipts)
        .map_err(|_| okx_trade_execution::StoreError::Invalid("STORAGE_RECOVERY_INCOMPLETE"))?
        != digest(&local.active_receipts)
            .map_err(|_| okx_trade_execution::StoreError::Invalid("STORAGE_RECOVERY_INCOMPLETE"))?
    {
        return Err(okx_trade_execution::StoreError::Invalid(
            "STORAGE_RECOVERY_INCOMPLETE",
        ));
    }
    // Clearing this storage gate never authorizes POST: the normal fresh
    // all-account central reserve still charges any newer observed loss first.
    store.mark_storage_reconciled(observed, exchange, evidence)
}
impl TradeService {
    pub(super) async fn recovery_turn(&self) {
        // One existing maintenance owner. The recovery scheduler provides
        // bounded retry spacing for the campaign, while independent account
        // capture keeps advancing cursors every two seconds. No archive
        // history is downloaded from trade.execute or from a new daemon.
        let observed = self.governance.read().await.snapshot().cloned();
        if let Some(authority) = observed
            && authority.state.campaign_entry_limit_usd.is_some()
        {
            let due = self.recovery_schedule.lock().await.due(
                "campaign-opening",
                &authority.state.campaign_id,
                Instant::now(),
            );
            if due {
                let until = Instant::now() + Duration::from_secs(4);
                let result = tokio::time::timeout(Duration::from_secs(4), async {
                    // After authenticated account connection, the original
                    // retained policy may now have a complete SQL roster.

                    let applied = self.require_applied_governance(deadline()).await?;
                    if applied.state != authority.state {
                        return Err("POLICY_CHANGED".into());
                    }
                    self.install_captured_empty_campaign_opening(&applied, until)
                        .await
                })
                .await;
                match result {
                    Ok(result) => {
                        self.recovery_schedule
                            .lock()
                            .await
                            .observe_campaign_opening(&authority.state.campaign_id, &result);
                        if let Err(reason) = result {
                            eprintln!("OKX_ENTRY_BASELINE_V1 state=PENDING reason={reason}");
                        }
                    }
                    Err(_) => {
                        eprintln!("OKX_ENTRY_BASELINE_V1 state=PENDING reason=TIMEOUT");
                    }
                }
            }
        }
        use futures_util::{StreamExt, stream};
        stream::iter(self.accounts.list().await)
            .for_each_concurrent(4, |config| async move {

                let Some(r) = self.accounts.resolve(&config.alias).await else {
                    return;
                };
                let _ = self.reconcile_restored(&r).await;

                let account = config.account_key.wire();
                let mut offset = self.recovery_schedule.lock().await.page(&account);
                let mut result = r
                    .execution
                    .store
                    .recovery_candidates(deadline(), RECOVERY_BATCH, offset)
                    .await;
                if result.as_ref().is_ok_and(Vec::is_empty) && offset != 0 {
                    // The candidate set shrank after successful recovery.
                    // Wrap rather than starving fresh lower-index entries.
                    offset = 0;
                    result = r
                        .execution
                        .store
                        .recovery_candidates(deadline(), RECOVERY_BATCH, 0)
                        .await;
                }
                match result {
                    Ok(intents) => {
                        self.recovery_schedule
                            .lock()
                            .await
                            .advance_page(&account, offset, intents.len());
                        stream::iter(intents)
                            .for_each_concurrent(2, |intent| {
                                let r = &r;
                                let account = account.clone();
                                async move {
                                    let scheduled = self
                                        .recovery_schedule
                                        .lock()
                                        .await
                                        .due(&account, &intent.intent_id, Instant::now());
                                    if !scheduled {
                                        return;
                                    }

                                    // The status owner may reconcile durable SQL and venue
                                    // facts here. Its typed recovery outcome, not the public
                                    // JSON projection, decides whether the retry is settled.
                                    let result = self
                                        .status_intent_with_recovery(r, &intent.intent_id, None)
                                        .await;

                                    let settled = result
                                        .as_ref()
                                        .is_ok_and(|(_, recovery)| recovery.is_settled());
                                    let incident = {
                                        let mut schedule = self.recovery_schedule.lock().await;
                                        if settled {
                                            schedule.finish(&account, &intent.intent_id);
                                            false
                                        } else {
                                            schedule.overdue_incident(
                                                &account,
                                                &intent.intent_id,
                                                intent.deadline,
                                                now(),
                                            )
                                        }
                                    };
                                    if incident {
                                        let reason = match &result {
                                            Ok((_, recovery)) => recovery
                                                .reason_code()
                                                .unwrap_or("RECONCILIATION_NOT_TERMINAL"),
                                            Err(_) => "RECONCILIATION_READBACK_FAILED",
                                        };
                                        eprintln!(
                                            "OKX_RECOVERY_INCIDENT_V1 account={} intent={} reason={} state=UNRESOLVED_OVER_30S",
                                            account, intent.intent_id, reason
                                        );
                                    }
                                }
                            })
                            .await;
                    }
                    Err(_) => {
                        eprintln!(
                            "OKX_RECOVERY_SCAN_ERROR_V1 account={} state=SQL_READ_FAILED",
                            account
                        );
                    }
                }
            })
            .await;
    }

    #[cfg(test)]
    pub(crate) async fn recorded_recovery_turn(&self) {
        self.recovery_turn().await;
    }

    async fn recovery_central(
        &self,
        state: &CentralGovernanceSnapshot,
        account: &str,
    ) -> Result<RiskAccountBudget, String> {
        let result = self
            .risk
            .request(self.risk_command(
                state,
                format!("recovery_{}", now()),
                RiskCommandAction::AccountSummary {
                    account_key: account.into(),
                },
            ))
            .await
            .map_err(str::to_owned)?;
        if result.status != RiskDecisionStatus::Observed {
            return Err("STORAGE_RECOVERY_CENTRAL_UNAVAILABLE".into());
        }
        let result = result
            .account_budget
            .ok_or("STORAGE_RECOVERY_CENTRAL_MISSING")?;
        if result.account_key != account {
            return Err("STORAGE_RECOVERY_ACCOUNT_MISMATCH".into());
        }
        Ok(result)
    }
    pub(super) async fn reconcile_restored(&self, r: &Arc<AccountResources>) -> Result<(), String> {
        tokio::time::timeout(Duration::from_secs(60), self.reconcile_restored_bounded(r))
            .await
            .map_err(|_| "STORAGE_RECOVERY_AUDIT_TIMEOUT".to_owned())?
    }
    async fn reconcile_restored_bounded(&self, r: &Arc<AccountResources>) -> Result<(), String> {
        let local = recovery_snapshot(&r.execution.store).await?;
        if !local.required {
            return Ok(());
        }
        let backup = local.backup_at.ok_or("STORAGE_RECOVERY_BACKUP_MISSING")?;
        let started = now();
        // A post-crash audit cannot claim coverage from the last 100
        // completed orders: OKX also drops some canceled/unfilled orders
        // after two hours. Full recent+archive history must be exhaustively
        // paginated since the backup. Older recovery needs an independent
        // retained source and stays blocked instead of treating missing
        // orders as evidence of absence.
        verify_recovery_order_history_window(backup, started)?;
        if !r.source_identity_ready().await {
            return Err("STORAGE_RECOVERY_SOURCE_UNVERIFIED".into());
        }
        let generation = r.private_ws.status().await.connection_generation;
        let (state, _) = self.authority(r, None, deadline()).await?;
        // One native account-wide source, one cutoff, and one content hash.
        // It exhausts both order endpoints for every instrument class,
        // all fills and every account bill. Source joins establish complete
        // economic identities without inventing an opening USD cost.
        let history = r
            .execution
            .history
            .complete_campaign_account_history(
                backup,
                started,
                jiff::Timestamp::now().as_millisecond(),
            )
            .await
            .map_err(|_| "STORAGE_RECOVERY_ACCOUNT_HISTORY_NOT_PROVEN")?;
        if history.from_ms != backup || history.through_ms != started {
            return Err("STORAGE_RECOVERY_ACCOUNT_HISTORY_SCOPE_MISMATCH".into());
        }
        let history_proofs = vec![history.source_digest];
        for order in history.orders {
            let known = if order.client_order_id.is_empty() {
                None
            } else {
                r.execution
                    .store
                    .lookup_product_intent(
                        deadline(),
                        crate::execution_store::IntentLookup::new(
                            okx_trade_execution::TradeIntentLookup::ClientOrderId(
                                order.client_order_id.clone(),
                            ),
                        )
                        .map_err(err)?,
                    )
                    .await
                    .map_err(err)?
            };
            if let Some(known) = known {
                recovery_history_order(&known, &order)?;
            } else if order.instrument_type == "SPOT" {
                let (owner, account) = r.execution.store.scope();
                let at = order
                    .creation_time_ms
                    .parse::<i64>()
                    .map_err(|_| "STORAGE_RECOVERY_CASH_CHILD_TIME_INVALID")?;
                let binding = owner
                    .recovery_cash_stop_child(
                        deadline(),
                        account.to_owned(),
                        order.instrument_id.clone(),
                        order.client_order_id.clone(),
                        order.order_id.clone(),
                        at,
                    )
                    .await
                    .map_err(err)?
                    .ok_or("STORAGE_RECOVERY_LOST_ORDER_FACT")?;
                recovery_history_cash_child(&binding, &order)?;
            } else {
                return Err("STORAGE_RECOVERY_LOST_ORDER_FACT".into());
            }
        }
        let snapshot = crate::source_capture::capture_account_sources(
            &r.observer,
            &r.private_ws,
            &r.execution,
        )
        .await
        .map_err(err)?;
        let algos = r
            .observer
            .pending_account_algo_risk_until(deadline())
            .await
            .map_err(err)?;
        if !algos.complete_within_bound
            || algos.rows != algos.samples.len()
            || snapshot.account_uid_fingerprint != r.execution.uid()
        {
            return Err("STORAGE_RECOVERY_SOURCE_INCOMPLETE".into());
        }
        let (owner, account) = r.execution.store.scope();
        let cash_protections = owner
            .recovery_cash_protections(deadline(), account.to_owned())
            .await
            .map_err(err)?;
        let cash_balances = recovery_cash_balances(&snapshot.balance, &cash_protections)?;
        let mut managed = std::collections::BTreeSet::new();
        for check in &cash_protections {
            fresh_recovery_cash_protection(r.execution.trade.clone(), check.clone()).await?;
            if !managed.insert(check.1.algo_id.clone()) {
                return Err("STORAGE_RECOVERY_CASH_STOP_IDENTITY_MISMATCH".into());
            }
        }
        for position in &snapshot.positions {
            let Some((direction, qty)) = super::reconcile::verified_venue_position_direction(
                &position.position_side,
                &position.position,
            )?
            else {
                continue;
            };
            let instrument = position.instrument_id.clone();
            let lots = r
                .execution
                .store
                .active_lots(deadline(), instrument)
                .await
                .map_err(err)?;
            let owned = lots
                .iter()
                .filter(|l| l.side == direction)
                .collect::<Vec<_>>();
            let total = owned.iter().try_fold(Decimal::ZERO, |total, lot| {
                if lot.remaining_qty <= Decimal::ZERO {
                    return Err("STORAGE_RECOVERY_LOT_QUANTITY_INVALID".to_owned());
                }
                total
                    .checked_add(lot.remaining_qty)
                    .ok_or("STORAGE_RECOVERY_LOT_QUANTITY_OVERFLOW".to_owned())
            })?;
            if total != qty {
                return Err("STORAGE_RECOVERY_UNATTRIBUTED_POSITION".into());
            }
            let mut seen_intents = std::collections::BTreeSet::new();
            for lot in &owned {
                let id = lot
                    .intent_id
                    .clone()
                    .ok_or("STORAGE_RECOVERY_LOT_OWNER_MISSING")?;
                if !seen_intents.insert(id.clone()) {
                    continue;
                }
                let owned_intent_qty = owned
                    .iter()
                    .filter(|entry| entry.intent_id.as_deref() == Some(id.as_str()))
                    .try_fold(Decimal::ZERO, |total, entry| {
                        if entry.remaining_qty <= Decimal::ZERO {
                            return Err("STORAGE_RECOVERY_LOT_QUANTITY_INVALID".to_owned());
                        }
                        total
                            .checked_add(entry.remaining_qty)
                            .ok_or("STORAGE_RECOVERY_LOT_QUANTITY_OVERFLOW".to_owned())
                    })?;
                let (protection, intent) = recovery_position_owner(&r.execution.store, id).await?;
                let protection = protection.ok_or("STORAGE_RECOVERY_PROTECTION_MISSING")?;
                let intent = intent.ok_or("STORAGE_RECOVERY_PROTECTION_INTENT_MISSING")?;
                if protection.quantity < owned_intent_qty || intent.plan.position_side != lot.side {
                    return Err("STORAGE_RECOVERY_PROTECTION_INCOMPLETE".into());
                }
                // Inventory proves only that an algo ID exists. It cannot
                // attest a live trigger, correct side or current quantity.
                // Use the same exact venue-source gate as trade.status.
                let client = intent
                    .client_order_id
                    .get(..31)
                    .map(|v| format!("s{v}"))
                    .ok_or("STORAGE_RECOVERY_PROTECTION_CLIENT_INVALID")?;
                let algo = r
                    .execution
                    .trade
                    .algo_order_by_client_id(&client)
                    .await
                    .map_err(|_| "STORAGE_RECOVERY_PROTECTION_READBACK_UNAVAILABLE")?;
                super::reconcile::verified_live_protection(&intent, owned_intent_qty, &algo)
                    .map_err(|_| "STORAGE_RECOVERY_PROTECTION_LIVE_UNVERIFIED")?;
                if algo.algo_order_id != protection.algo_id {
                    return Err("STORAGE_RECOVERY_PROTECTION_IDENTITY_MISMATCH".into());
                }
                if !managed.insert(protection.algo_id) {
                    return Err("STORAGE_RECOVERY_PROTECTION_IDENTITY_MISMATCH".into());
                }
            }
        }
        if managed
            != algos
                .samples
                .iter()
                .map(|a| a.algo_order_id.clone())
                .collect()
        {
            return Err("STORAGE_RECOVERY_UNATTRIBUTED_ALGO".into());
        }
        for pending in &snapshot.pending_orders {
            let client = pending
                .client_order_id
                .clone()
                .ok_or("STORAGE_RECOVERY_UNATTRIBUTED_ORDER")?;
            let known = r
                .execution
                .store
                .lookup_product_intent(
                    deadline(),
                    crate::execution_store::IntentLookup::new(
                        okx_trade_execution::TradeIntentLookup::ClientOrderId(client.clone()),
                    )
                    .map_err(err)?,
                )
                .await
                .map_err(err)?
                .ok_or("STORAGE_RECOVERY_UNATTRIBUTED_ORDER")?;
            use okx_trade_execution::TradeIntentReadback;
            match &known {
                TradeIntentReadback::Contract(intent) => {
                    recovery_order_identity(
                        intent,
                        &pending.instrument_id,
                        &client,
                        &pending.order_id,
                    )?;
                }
                TradeIntentReadback::CashSpot(intent) => {
                    recovery_order_identity(
                        intent,
                        &pending.instrument_id,
                        &client,
                        &pending.order_id,
                    )?;
                }
                TradeIntentReadback::CashSpotSale(intent) => {
                    recovery_order_identity(
                        intent,
                        &pending.instrument_id,
                        &client,
                        &pending.order_id,
                    )?;
                }
            }
        }
        recovery_generation(
            generation,
            r.private_ws.status().await.connection_generation,
            r.source_identity_ready().await,
        )?;
        recovery_ingest(
            &r.execution.store,
            okx_trade_execution::IngestPage {
                cursor: Some(okx_trade_execution::SourceCursor {
                    source: "recovery_audit".into(),
                    stream_partition: "account".into(),
                    cursor: String::new(),
                    watermark: started,
                    generation: i64::try_from(generation)
                        .map_err(|_| "STORAGE_RECOVERY_GENERATION_CHANGED")?,
                    coverage_gaps: String::new(),
                }),
                ..Default::default()
            },
        )
        .await?;
        let local = recovery_snapshot(&r.execution.store).await?;
        let central = self
            .recovery_central(&state, &r.configuration.account_key.wire())
            .await?;
        let mut protection_checks = Vec::new();
        for receipt in &local.active_receipts {
            if !cash_protections
                .iter()
                .any(|(claim, _)| claim.original_intent_id == receipt.intent_id)
            {
                let id = receipt.intent_id.clone();
                let intent = r
                    .execution
                    .store
                    .lookup_intent(
                        deadline(),
                        crate::execution_store::IntentLookup::new(
                            okx_trade_execution::TradeIntentLookup::IntentId(id),
                        )
                        .map_err(err)?,
                    )
                    .await
                    .map_err(err)?
                    .ok_or("STORAGE_RECOVERY_INTENT_MISSING")?;
                let instrument = intent.instrument_id.clone();
                let lots = r
                    .execution
                    .store
                    .active_lots(deadline(), instrument)
                    .await
                    .map_err(err)?;
                let owned = lots
                    .iter()
                    .filter(|l| l.intent_id.as_deref() == Some(&receipt.intent_id))
                    .map(|l| l.remaining_qty)
                    .sum::<Decimal>();
                let actual = snapshot
                    .positions
                    .iter()
                    .filter(|p| {
                        p.instrument_id == intent.instrument_id
                            && p.position_side == intent.plan.position_side
                    })
                    .map(|p| dec(&p.position).map(|q| q.abs()))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .sum::<Decimal>();
                if owned <= Decimal::ZERO || actual < owned || intent.client_order_id.len() < 31 {
                    return Err("STORAGE_RECOVERY_LOT_COVERAGE_MISSING".into());
                }
                let client = format!("s{}", &intent.client_order_id[..31]);
                protection_checks.push((
                    client,
                    intent.instrument_id.clone(),
                    intent.plan.stop_price,
                    intent.plan.side.clone(),
                    owned,
                ));
            }
            let result = self
                .risk
                .request(self.risk_command(
                    &state,
                    format!("recover_{}", receipt.intent_id),
                    RiskCommandAction::Inspect {
                        reservation_key: receipt.reservation_key.clone(),
                        plan_sha256: receipt.plan_hash.clone(),
                    },
                ))
                .await
                .map_err(str::to_owned)?;
            if result.status != RiskDecisionStatus::Observed
                || result.reservation_key.as_deref() != Some(&receipt.reservation_key)
                || result.reservation_state != Some(RiskReservationState::Open)
            {
                return Err("STORAGE_RECOVERY_RESERVATION_UNRESOLVED".into());
            }
        }
        use futures_util::{StreamExt, TryStreamExt, stream};
        // A single bounded refresh follows the slower historical audit. Each
        // response retains its real receipt time; audit start is not freshness.
        let protection_calls = protection_checks
            .into_iter()
            .map(|check| fresh_recovery_protection(r.execution.trade.clone(), check))
            .collect::<Vec<_>>();
        let protections = stream::iter(protection_calls)
            .buffer_unordered(4)
            .try_collect::<Vec<_>>();
        let cash_calls = cash_protections
            .clone()
            .into_iter()
            .map(|check| fresh_recovery_cash_protection(r.execution.trade.clone(), check))
            .collect::<Vec<_>>();
        let cash_checks = stream::iter(cash_calls)
            .buffer_unordered(4)
            .try_collect::<Vec<_>>();
        let (fresh_snapshot, fresh_algos, (after, central_received), mut protections, cash_checks) =
            tokio::try_join!(
                async { r.observer.snapshot().await.map_err(err) },
                async {
                    r.observer
                        .pending_account_algo_risk_until(deadline())
                        .await
                        .map_err(err)
                },
                async {
                    let value = self
                        .recovery_central(&state, &r.configuration.account_key.wire())
                        .await?;
                    Ok::<_, String>((value, now()))
                },
                protections,
                cash_checks,
            )?;
        protections.extend(cash_checks);
        let observed = now();
        let account_received = jiff::Timestamp::from_str(&fresh_snapshot.source_received_at)
            .map_err(|_| "STORAGE_RECOVERY_ACCOUNT_TIME_INVALID")?
            .as_millisecond();
        recovery_fresh(observed, account_received)?;
        recovery_fresh(
            observed,
            i64::try_from(fresh_algos.received_at_ms)
                .map_err(|_| "STORAGE_RECOVERY_ALGO_TIME_INVALID")?,
        )?;
        recovery_fresh(observed, central_received)?;
        for (_, received) in &protections {
            recovery_fresh(observed, *received)?;
        }
        recovery_generation(
            generation,
            r.private_ws.status().await.connection_generation,
            r.source_identity_ready().await,
        )?;
        if after != central
            || !fresh_algos.complete_within_bound
            || fresh_algos.rows != fresh_algos.samples.len()
            || fresh_snapshot.account_uid_fingerprint != r.execution.uid()
            || recovery_cash_balances(&fresh_snapshot.balance, &cash_protections)? != cash_balances
            || recovery_positions(&snapshot.positions)?
                != recovery_positions(&fresh_snapshot.positions)?
            || digest(&snapshot.pending_orders)? != digest(&fresh_snapshot.pending_orders)?
            || digest(&algos.samples)? != digest(&fresh_algos.samples)?
        {
            return Err("STORAGE_RECOVERY_PROOF_CHANGED".into());
        }
        for source in ["account_snapshot", "orders"] {
            recovery_ingest(
                &r.execution.store,
                okx_trade_execution::IngestPage {
                    cursor: Some(okx_trade_execution::SourceCursor {
                        source: source.into(),
                        stream_partition: "account".into(),
                        cursor: String::new(),
                        watermark: account_received,
                        generation: i64::try_from(generation)
                            .map_err(|_| "STORAGE_RECOVERY_GENERATION_CHANGED")?,
                        coverage_gaps: String::new(),
                    }),
                    ..Default::default()
                },
            )
            .await?;
        }
        let proof_floor = protections
            .iter()
            .map(|(_, received)| *received)
            .chain([
                account_received,
                fresh_algos.received_at_ms as i64,
                central_received,
            ])
            .min()
            .ok_or("STORAGE_RECOVERY_SOURCE_MISSING")?;
        let local = recovery_snapshot(&r.execution.store).await?;
        recovery_matches(&local, &central)?;
        let exchange = digest(&(
            fresh_snapshot,
            fresh_algos,
            history_proofs,
            generation,
            protections,
        ))?;
        let evidence = digest(
            &json!({"central":central,"storage_gate_only":true,"post_requires_fresh_all_account_reserve":true,"local_cumulative_loss_usd":exact(local.cumulative_loss_usd)}),
        )?;
        {
            let (owner, account) = r.execution.store.scope();

            return owner
                .commit_storage_recovery(
                    deadline(),
                    account.to_owned(),
                    okx_trade_execution::account_worker::NativeRecoveryProof {
                        generation: i64::try_from(generation)
                            .map_err(|_| "STORAGE_RECOVERY_GENERATION_CHANGED")?,
                        observed_at_ms: proof_floor,
                        expected_receipts_digest: digest(&local.active_receipts)?,
                        expected_cash_protections_digest: digest(&cash_protections)?,
                        active_reservations: central.active_reservations,
                        occupied_loss_usd: central.occupied_usd.clone(),
                        cumulative_loss_usd: central.cumulative_loss_usd.clone(),
                        exchange_evidence: exchange,
                        financial_evidence: evidence,
                    },
                )
                .await
                .map_err(err);
        }
        // The historical standalone SQL store is not a production recovery
        // backend. A missing Native owner cannot clear a recovery gate.
    }
}

async fn recovery_snapshot(
    store: &ExecutionStore,
) -> Result<okx_trade_execution::RecoverySnapshot, String> {
    store.recovery_snapshot(deadline()).await.map_err(err)
}
async fn recovery_ingest(
    store: &ExecutionStore,
    page: okx_trade_execution::IngestPage,
) -> Result<(), String> {
    store
        .ingest_source_page(deadline(), page)
        .await
        .map_err(err)
}
async fn recovery_position_owner(
    store: &ExecutionStore,
    id: String,
) -> Result<
    (
        Option<okx_trade_execution::ProtectionReceipt>,
        Option<okx_trade_execution::StoredIntent>,
    ),
    String,
> {
    store
        .recovery_position_owner(deadline(), id)
        .await
        .map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_cash_history_preserves_native_order_terms() {
        let history: okx_api::HistoricalOrder = serde_json::from_value(json!({
            "instType": "SPOT", "instId": "BTC-USDT", "ordId": "123",
            "clOrdId": "cash-order", "tdMode": "cash", "side": "sell",
            "ordType": "ioc", "px": "100", "sz": "0.1",
            "accFillSz": "0.04", "avgPx": "101", "state": "canceled",
            "cTime": "10", "uTime": "11"
        }))
        .unwrap();
        let order = recovery_cash_order(&history);
        assert_eq!(order.instrument_id, "BTC-USDT");
        assert_eq!(order.order_id, "123");
        assert_eq!(order.client_order_id, "cash-order");
        assert_eq!(order.trade_mode, "cash");
        assert_eq!(order.side, "sell");
        assert_eq!(order.order_type, "ioc");
        assert_eq!(order.price, "100");
        assert_eq!(order.size, "0.1");
        assert_eq!(order.accumulated_fill_size, "0.04");
        assert_eq!(order.average_fill_price, "101");
        assert_eq!(order.state, "canceled");
        assert_eq!(order.creation_time_ms, "10");
        assert_eq!(order.update_time_ms, "11");
    }

    #[test]
    fn restored_cash_child_requires_exact_retained_binding() {
        let binding = okx_trade_execution::finance::CashSpotStopTrigger {
            original_intent_id: "buy".into(),
            original_plan_hash: "a".repeat(64),
            instrument_id: "BTC-USDT".into(),
            stop_client_id: "stop".into(),
            algo_id: "123".into(),
            order_id: "456".into(),
            order_client_id: String::new(),
            order_base: Decimal::new(1, 1),
            triggered_at_ms: 10,
            order_created_at_ms: 11,
            source_digest: "b".repeat(64),
        };
        let order: okx_api::HistoricalOrder = serde_json::from_value(json!({
            "instType": "SPOT", "instId": "BTC-USDT", "ordId": "456",
            "tdMode": "cash", "side": "sell", "ordType": "market",
            "sz": "0.1", "accFillSz": "0.04", "state": "canceled",
            "cTime": "11", "uTime": "12"
        }))
        .unwrap();
        assert!(recovery_history_cash_child(&binding, &order).is_ok());
        let mut bad = order.clone();
        bad.order_id = "457".into();
        assert!(recovery_history_cash_child(&binding, &bad).is_err());
        bad = order.clone();
        bad.sz = "0.2".into();
        assert!(recovery_history_cash_child(&binding, &bad).is_err());
        bad = order.clone();
        bad.client_order_id = "foreign".into();
        assert!(recovery_history_cash_child(&binding, &bad).is_err());
        bad = order.clone();
        bad.creation_time_ms = "10".into();
        assert!(recovery_history_cash_child(&binding, &bad).is_err());
        bad = order;
        bad.state = "live".into();
        bad.accumulated_fill_size = "0".into();
        assert!(recovery_history_cash_child(&binding, &bad).is_err());
    }

    fn recorded_cash_protection(
        original: &str,
        client: &str,
        algo: &str,
    ) -> CashRecoveryProtection {
        use okx_trade_execution::finance::{
            CashSpotSellInput, CashSpotStopClaim, CashSpotStopLimits, cash_spot_sell_quantity,
        };
        let owned = Decimal::new(1, 1);
        let at = now();
        let input = CashSpotSellInput {
            requested_base_debit: owned,
            owned_base: owned,
            available_base: owned,
            peer_base_debit: Decimal::ZERO,
            lot_size: Decimal::new(1, 2),
            min_base: Decimal::new(1, 2),
            max_base: Decimal::ONE,
            fee_rate: Decimal::ZERO,
            fee_in_base: true,
        };
        let quote = cash_spot_sell_quantity(&input).unwrap();
        let claim = CashSpotStopClaim {
            attempt: 1,
            original_intent_id: original.into(),
            original_plan_hash: "a".repeat(64),
            instrument_id: "BTC-USDT".into(),
            client_order_id: client.into(),
            trigger_price: Decimal::from(90),
            quote,
            input,
            limits: CashSpotStopLimits {
                max_stop_usdt: Decimal::from(100),
                max_market_usdt: Decimal::from(100),
                max_market_usd: Decimal::from(100),
                observed_base_usdt: Decimal::from(100),
                observed_base_usd: Decimal::from(100),
                tick_size: Decimal::new(1, 1),
            },
            sources: okx_trade_execution::CashSpotPlanSources {
                reference_generation: "reference".into(),
                fee_generation: "fee".into(),
                reference_received_at_ms: at,
                quote_received_at_ms: at,
                quote_exchange_at_ms: at,
                funds_received_at_ms: at,
                fee_received_at_ms: at,
                fee_exchange_at_ms: at,
                observed_at_ms: at,
            },
            claimed_at_ms: at,
        };
        let receipt = okx_trade_execution::ProtectionReceipt {
            intent_id: original.into(),
            algo_id: algo.into(),
            side: "sell".into(),
            quantity: claim.quote.order_base,
            trigger_price: claim.trigger_price,
            trigger_basis: "last".into(),
            verified_at: at,
            source_digest: "b".repeat(64),
        };
        (claim, receipt)
    }

    #[tokio::test]
    async fn protected_cash_census_reads_exact_live_stop_without_post() {
        use crate::accounts::recorded_support::{RecordedAccountHttp, RecordedGet};
        use okx_api::{Credentials, OkxEnvironment, OkxRestClient, RateBudget, Region, TradeApi};
        let feed = Arc::new(RecordedAccountHttp::default());
        let client = OkxRestClient::with_http_transport(
            OkxEnvironment::new(Region::Global, false),
            Credentials::new(
                "fixture-executor-a".into(),
                "executor-secret".into(),
                "pass".into(),
            )
            .unwrap(),
            RateBudget::new(),
            feed.clone(),
        )
        .unwrap();
        let trade = TradeApi::new(client);
        let check = recorded_cash_protection("buy", "cashstop001", "123");
        let live = json!({
            "instId":"BTC-USDT","algoId":"123","algoClOrdId":"cashstop001",
            "state":"live","sz":"0.1","side":"sell","tdMode":"cash",
            "ordType":"conditional","slTriggerPx":"90","slTriggerPxType":"last",
            "slOrdPx":"-1","tgtCcy":"base_ccy","failCode":"0"
        });
        let expect = |row: Value| {
            feed.expect_get(RecordedGet {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/order-algo".into(),
                required_query: vec![("algoClOrdId".into(), "cashstop001".into())],
                raw_response: serde_json::to_vec(&json!({
                    "code":"0","msg":"","data":[row]
                }))
                .unwrap(),
            });
        };
        expect(live.clone());
        let (proof, received) = fresh_recovery_cash_protection(trade.clone(), check.clone())
            .await
            .unwrap();
        assert_eq!(proof.len(), 64);
        assert!(received >= check.0.claimed_at_ms);
        for (field, value) in [
            ("algoId", "124"),
            ("state", "effective"),
            ("sz", "0.2"),
            ("slTriggerPxType", "mark"),
        ] {
            let mut wrong = live.clone();
            wrong[field] = json!(value);
            expect(wrong);
            assert!(
                fresh_recovery_cash_protection(trade.clone(), check.clone())
                    .await
                    .is_err(),
                "must deny {field}={value}"
            );
        }
        assert_eq!(feed.unconsumed_reads(), 0);
        assert!(feed.outbound_posts.lock().unwrap().is_empty());
    }

    #[test]
    fn protected_cash_census_aggregates_same_currency_once() {
        let protections = [
            recorded_cash_protection("buy-a", "cashstop001", "123"),
            recorded_cash_protection("buy-b", "cashstop002", "124"),
        ];
        let mut balance: okx_observation::AccountBalanceState = serde_json::from_value(json!({
            "total_equity_usd":"100",
            "details":[{
                "currency":"BTC","equity":"0.2","cash_balance":"0.2",
                "available_balance":"0.1","frozen_balance":"0.1","liabilities":"0"
            }]
        }))
        .unwrap();
        let result = recovery_cash_balances(&balance, &protections).unwrap();
        assert_eq!(
            result,
            vec![(
                "BTC".into(),
                Decimal::new(2, 1),
                Decimal::new(1, 1),
                Decimal::new(1, 1)
            )]
        );
        let original = balance.details[0].clone();
        balance.details[0].cash_balance = Some("0.1".into());
        assert!(recovery_cash_balances(&balance, &protections).is_err());
        balance.details[0] = original.clone();
        balance.details.push(original);
        assert!(recovery_cash_balances(&balance, &protections).is_err());
        balance.details.clear();
        assert!(recovery_cash_balances(&balance, &protections).is_err());
    }

    #[test]
    fn restored_cash_requires_exact_owned_base_without_debt() {
        let owned = Decimal::new(1, 1);
        let zero = Decimal::ZERO;
        assert!(verify_recovery_cash_amounts(owned, owned, owned, zero, zero).is_ok());
        let frozen = Decimal::new(4, 2);
        let available = owned - frozen;
        assert!(verify_recovery_cash_amounts(owned, owned, available, frozen, zero).is_ok());
        assert!(verify_recovery_cash_amounts(owned, available, available, zero, zero).is_err());
        assert!(verify_recovery_cash_amounts(owned, owned + frozen, owned, frozen, zero).is_err());
        assert!(verify_recovery_cash_amounts(owned, owned, owned, zero, frozen).is_err());
        assert!(verify_recovery_cash_amounts(owned, owned, owned, frozen, zero).is_err());
    }

    fn restored() -> okx_trade_execution::AccountStore {
        let directory = std::env::temp_dir().join(format!(
            "okx-recovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let key = format!("okx:real:{}", "a".repeat(64));
        let meta = okx_trade_execution::AccountMeta {
            initialize_operation_id: "initialize_recovery".into(),
            release_id: "release".into(),
            account_key: key.clone(),
            installation_id: "installation".into(),
            initialized_at: 1,
            opening_source: "authenticated".into(),
        };
        let opening = okx_trade_execution::OpeningSnapshot {
            opening_equity_usd: Decimal::from(100),
            source_ref: "authenticated".into(),
            observed_at: 1,
            positions: 0,
            orders: 0,
            conditional_orders: 0,
            liabilities: Decimal::ZERO,
            balances: vec![("USDT".into(), Decimal::from(100))],
        };
        let source = okx_trade_execution::AccountStore::initialize_flat(
            directory.join("source.db"),
            meta,
            &opening,
        )
        .unwrap();
        source.backup(directory.join("restored.db")).unwrap();
        let mut store = okx_trade_execution::AccountStore::open_existing(
            directory.join("restored.db"),
            &key,
            "installation",
        )
        .unwrap();
        let at = now();
        for (source, part) in [
            ("fills", "SPOT"),
            ("fills", "SWAP"),
            ("fills", "FUTURES"),
            ("fills", "OPTION"),
            ("bills", "account"),
            ("orders", "account"),
            ("account_snapshot", "account"),
            ("recovery_audit", "account"),
        ] {
            store
                .ingest_page(&okx_trade_execution::IngestPage {
                    cursor: Some(okx_trade_execution::SourceCursor {
                        source: source.into(),
                        stream_partition: part.into(),
                        cursor: String::new(),
                        watermark: at,
                        generation: 1,
                        coverage_gaps: String::new(),
                    }),
                    ..Default::default()
                })
                .unwrap();
        }
        store
    }
    fn flat() -> RiskAccountBudget {
        RiskAccountBudget {
            account_key: format!("okx:real:{}", "a".repeat(64)),
            active_reservations: 0,
            occupied_usd: "0".into(),
            cumulative_loss_usd: "0".into(),
            latest_activity_ms: 0,
        }
    }
    #[test]
    fn restored_flat_clears() {
        let mut store = restored();
        let local = store.recovery_snapshot(now()).unwrap();
        assert!(local.required);
        assert!(
            local.coverage_complete,
            "restored flat fixture lacks fresh source coverage before reconciliation"
        );
        commit_recovery(
            &mut store,
            &local,
            &flat(),
            now(),
            "fresh-exchange",
            "addressed-central",
        )
        .expect("restored flat fixture must reconcile without changing the source TTL");
        assert!(!store.storage_recovery_required().unwrap());
    }
    #[test]
    fn unknown_central_never_clears() {
        let mut store = restored();
        let local = store.recovery_snapshot(now()).unwrap();
        let mut central = flat();
        central.active_reservations = 1;
        central.occupied_usd = "1".into();
        assert!(commit_recovery(&mut store, &local, &central, now(), "fresh", "central").is_err());
        assert!(store.storage_recovery_required().unwrap());
    }
    #[test]
    fn fresh_generation_required() {
        assert!(recovery_generation(2, 2, true).is_ok());
        assert!(recovery_generation(2, 3, true).is_err());
        assert!(recovery_generation(2, 2, false).is_err());
        assert!(recovery_generation(0, 0, true).is_err());
        let mut store = restored();
        store
            .ingest_page(&okx_trade_execution::IngestPage {
                cursor: Some(okx_trade_execution::SourceCursor {
                    source: "orders".into(),
                    stream_partition: "account".into(),
                    cursor: String::new(),
                    watermark: now(),
                    generation: 2,
                    coverage_gaps: String::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        let local = store.recovery_snapshot(now()).unwrap();
        assert!(
            commit_recovery(
                &mut store,
                &local,
                &flat(),
                now(),
                "mixed-generation",
                "central"
            )
            .is_err()
        );
        assert!(store.storage_recovery_required().unwrap());
    }
    #[test]
    fn partial_source_never_clears() {
        let mut store = restored();
        store
            .ingest_page(&okx_trade_execution::IngestPage {
                cursor: Some(okx_trade_execution::SourceCursor {
                    source: "orders".into(),
                    stream_partition: "account".into(),
                    cursor: "more".into(),
                    watermark: now(),
                    generation: 1,
                    coverage_gaps: String::new(),
                }),
                ..Default::default()
            })
            .unwrap();
        let local = store.recovery_snapshot(now()).unwrap();
        assert!(commit_recovery(&mut store, &local, &flat(), now(), "fresh", "central").is_err());
        assert!(store.storage_recovery_required().unwrap());
    }
    #[test]
    fn newer_local_loss_recovers_without_resetting_central() {
        let mut store = restored();
        store
            .ingest_page_with_usd(
                &okx_trade_execution::IngestPage {
                    finance: vec![okx_trade_execution::FinanceEntry {
                        entry_id: "recovery-fee".into(),
                        economic_event_key: "recovery-trade-fee".into(),
                        component: "FEE".into(),
                        allocation_leg: "account".into(),
                        amount: -Decimal::ONE,
                        currency: "USD".into(),
                        instance_id: None,
                        source_ref: "venue-bill".into(),
                        time: now(),
                        reverses_entry_id: None,
                    }],
                    ..Default::default()
                },
                &okx_trade_execution::UsdConversionEvidence {
                    observed_at: now(),
                    source_digest: "attested-usd".into(),
                    usd_per_currency: std::collections::BTreeMap::from([(
                        "USD".into(),
                        Decimal::ONE,
                    )]),
                },
            )
            .unwrap();
        // Finance ingest on a contended Windows runner can exceed the
        // production 5s recovery freshness window. The test must provide
        // fresh source cursors before asserting that recovery is permitted,
        // never weaken the fail-closed production TTL.
        let fresh_observation = now();
        for source in ["orders", "account_snapshot"] {
            store
                .ingest_page(&okx_trade_execution::IngestPage {
                    cursor: Some(okx_trade_execution::SourceCursor {
                        source: source.into(),
                        stream_partition: "account".into(),
                        cursor: String::new(),
                        watermark: fresh_observation,
                        generation: 1,
                        coverage_gaps: String::new(),
                    }),
                    ..Default::default()
                })
                .unwrap();
        }
        let local = store.recovery_snapshot(now()).unwrap();
        assert!(
            local.coverage_complete,
            "recovery test requires fresh source cursors"
        );
        let expired = store.recovery_snapshot(fresh_observation + 5_001).unwrap();
        assert!(
            !expired.coverage_complete,
            "the same recovery evidence must fail closed once its 5s source TTL expires"
        );
        assert_eq!(
            recovery_matches(&expired, &flat()).unwrap_err(),
            "STORAGE_RECOVERY_INCOMPLETE",
            "production recovery authorization must refuse expired source evidence"
        );
        assert_eq!(local.cumulative_loss_usd, Decimal::ONE);
        commit_recovery(
            &mut store,
            &local,
            &flat(),
            now(),
            "fresh-exchange",
            "central-with-earlier-loss",
        )
        .unwrap();
        assert!(!store.storage_recovery_required().unwrap());
        assert_eq!(store.policy().unwrap().4, Decimal::ONE);
        let mut central = flat();
        central.cumulative_loss_usd = "2".into();
        assert!(recovery_matches(&local, &central).is_err());
    }
    #[test]
    fn slow_historical_audit_accepts_fresh_final_receipts() {
        let audit_started = 1000;
        let observed = audit_started + 20_000;
        for receipt in [observed - 1000, observed - 4000, observed] {
            assert!(recovery_fresh(observed, receipt).is_ok());
        }
        assert!(recovery_fresh(observed, audit_started).is_err());
        assert!(recovery_fresh(observed, observed - 5001).is_err());
        assert!(recovery_fresh(observed, observed + 1).is_err());
        assert!(recovery_fresh(observed, 0).is_err());
        let mut store = restored();
        let local = store.recovery_snapshot(now()).unwrap();
        assert!(
            commit_recovery(
                &mut store,
                &local,
                &flat(),
                now() - 5001,
                "expired-final-receipt",
                "central"
            )
            .is_err()
        );
        assert!(store.storage_recovery_required().unwrap());
    }
    #[test]
    fn fresh_position_identity_ignores_market_mark_changes() {
        let p:okx_observation::AccountPositionState=serde_json::from_value(json!({"instrument_type":"SWAP","instrument_id":"BTC-USDT-SWAP","position":"1","position_side":"long","margin_mode":"isolated","average_price":"100","mark_price":"101"})).unwrap();
        let mut fresh = p.clone();
        fresh.mark_price = Some("102".into());
        fresh.unrealized_pnl = Some("2".into());
        assert_eq!(
            recovery_positions(std::slice::from_ref(&p)).unwrap(),
            recovery_positions(&[fresh.clone()]).unwrap()
        );
        fresh.position = "2".into();
        assert_ne!(
            recovery_positions(&[p]).unwrap(),
            recovery_positions(&[fresh]).unwrap()
        );
    }
}
