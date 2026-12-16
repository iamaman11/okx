//! One owner for pre-reserve, post-HELD, protection and terminal-release
//! cohort census. Source proof is not permission to send an exchange order.
use super::admission_source::{PostHeldSelected, verify_post_held_selected};
use super::execute::native_process_incarnation;
use super::*;
use std::str::FromStr;

// A more recent SQL fill cannot be judged against an older signed
// venue-position observation. This is only SOURCE PENDING, never proof of
// attribution or permission to increase risk.
pub(super) const POSITION_SOURCE_BEFORE_SQL_FILL: &str = "COHORT_POSITION_SOURCE_BEFORE_SQL_FILL";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ManagedProtectionCensusError {
    SourceBeforeLedgerFill,
    PendingPeerPost,
    Denied(String),
}

// New risk must still fail the complete census. For an ALREADY owned
// position with its own independently checked live stop, a different
// SQL intent in POSTING/UNKNOWN is an unresolved outcome, not proof
// that this owned stop failed. Never turn that uncertainty into an
// unverified emergency reduction. The positive protection test and
// all other denial reasons remain unchanged.
pub(super) fn classify_managed_protection_census_error(
    reason: String,
) -> ManagedProtectionCensusError {
    match reason.as_str() {
        POSITION_SOURCE_BEFORE_SQL_FILL => ManagedProtectionCensusError::SourceBeforeLedgerFill,
        "COHORT_UNRESOLVED_POST_OUTCOME" => ManagedProtectionCensusError::PendingPeerPost,
        _ => ManagedProtectionCensusError::Denied(reason),
    }
}

pub(super) fn position_mismatch_reason(
    venue_update_ms: Option<&str>,
    newest_sql_lot_opened_ms: Option<i64>,
) -> &'static str {
    let venue_time = venue_update_ms
        .and_then(|timestamp| timestamp.parse::<i64>().ok())
        .filter(|timestamp| *timestamp > 0);
    if venue_time
        .zip(newest_sql_lot_opened_ms)
        .is_some_and(|(venue, sql)| sql > venue)
    {
        POSITION_SOURCE_BEFORE_SQL_FILL
    } else {
        "UNATTRIBUTED_EXCHANGE_POSITION"
    }
}

/// Assemble only signed venue objects from this original account scope.
fn census_request(
    snapshot: &okx_observation::AccountSnapshot,
    release_scope: Option<TerminalReleaseCensusScope<'_>>,
) -> Result<okx_trade_execution::AccountCensusRequest, String> {
    let positions = snapshot
        .positions
        .iter()
        .filter_map(|p| {
            match super::reconcile::verified_venue_position_direction(&p.position_side, &p.position)
            {
                Ok(Some((direction, _))) => {
                    Some(Ok((p.instrument_id.clone(), direction.to_owned())))
                }
                Ok(None) => None,
                Err(reason) => Some(Err(reason)),
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    let client_order_ids = snapshot
        .pending_orders
        .iter()
        .map(|order| {
            order
                .client_order_id
                .clone()
                .ok_or("UNATTRIBUTED_PENDING_ORDER".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(okx_trade_execution::AccountCensusRequest {
        positions,
        client_order_ids,
        limit: 100,
        terminal_peer_release_intent: release_scope.map(|scope| scope.intent_id.to_owned()),
    })
}

#[derive(Clone, Copy)]
enum CensusFx<'a> {
    Reserve(&'a str),
    PostHeld {
        account: &'a str,
        reserved_rate: &'a str,
    },
}

struct CensusResult {
    census: NativeRiskCensus,
    post_reads: Vec<PostAccountReadProof>,
    conversion: Option<UsdConversion>,
}

impl TradeService {
    pub(super) async fn census(
        &self,
        state: &CentralGovernanceSnapshot,
    ) -> Result<NativeRiskCensus, String> {
        Self::census_with_reads(&self.accounts, state, None, None, None, None, None)
            .await
            .map(|v| v.census)
    }

    /// PRE-RESERVE read-only cohort census, bounded by the SAME Execute
    /// deadline as PREPARED. Wait only for authenticated LOCAL, NOT-SENT
    /// private reads; never tolerate missing lots, pending POSTs or stops.
    pub(super) async fn census_until(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
    ) -> Result<NativeRiskCensus, String> {
        self.bounded_census(state, until, None)
            .await
            .map(|result| result.census)
    }

    pub(super) async fn reserve_census_until(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
        account: &str,
    ) -> Result<(NativeRiskCensus, UsdConversion), String> {
        let result = self
            .bounded_census(state, until, Some(CensusFx::Reserve(account)))
            .await?;
        let conversion = result
            .conversion
            .ok_or("USD_CONVERSION_SOURCE_UNAVAILABLE")?;
        Ok((result.census, conversion))
    }

    async fn bounded_census(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
        fx: Option<CensusFx<'_>>,
    ) -> Result<CensusResult, String> {
        tokio::time::timeout_at(
            until.into(),
            Self::census_with_reads(&self.accounts, state, None, fx, Some(until), None, None),
        )
        .await
        .map_err(|_| "ENTRY_CENSUS_SOURCE_DEADLINE".to_owned())?
    }

    /// Only the protection reconciliation of an existing managed position
    /// may wait for LOCAL/NO-SEND private reads. The same complete cohort
    /// proof and freshness rules apply; failure remains fail-closed within
    /// the original bounded status deadline.
    pub(super) async fn census_for_managed_protection_until(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
    ) -> Result<NativeRiskCensus, ManagedProtectionCensusError> {
        let result = tokio::time::timeout_at(
            until.into(),
            Self::census_with_reads(&self.accounts, state, None, None, Some(until), None, None),
        )
        .await
        .map_err(|_| ManagedProtectionCensusError::Denied("MANAGED_CENSUS_SOURCE_DEADLINE".into()))?
        .map(|v| v.census);
        result.map_err(classify_managed_protection_census_error)
    }

    /// Only the settlement-confirmed terminal-release path may supply this
    /// exact one-reservation exception. No alternate or cached census owner.
    pub(super) async fn census_for_terminal_release(
        &self,
        state: &CentralGovernanceSnapshot,
        scope: TerminalReleaseCensusScope<'_>,
        until: Instant,
    ) -> Result<NativeRiskCensus, String> {
        Self::census_with_reads(
            &self.accounts,
            state,
            None,
            None,
            Some(until),
            None,
            Some(scope),
        )
        .await
        .map(|v| v.census)
    }

    pub(super) async fn census_after_held(
        &self,
        state: &CentralGovernanceSnapshot,
        held_received: Instant,
        until: Instant,
        reservation: &str,
        selected_fx: (&str, &str),
        selected: Option<&PostHeldSelected>,
    ) -> Result<(NativeRiskCensus, CausalPostProof), String> {
        let CensusResult {
            census,
            post_reads: account_reads,
            ..
        } = Self::census_with_reads(
            &self.accounts,
            state,
            Some(held_received),
            Some(CensusFx::PostHeld {
                account: selected_fx.0,
                reserved_rate: selected_fx.1,
            }),
            Some(until),
            selected,
            None,
        )
        .await?;
        let proof = CausalPostProof {
            reserve_anchor: reservation.to_owned(),
            native_incarnation: native_process_incarnation()?.to_owned(),
            elapsed_to_proof_ms: held_received.elapsed().as_millis() as u64,
            account_reads,
        };
        if !proof.valid(&census) {
            return Err("POST_CAUSAL_READ_PROOF_INVALID".into());
        }
        Ok((census, proof))
    }

    async fn census_with_reads(
        accounts: &AccountRuntimeRegistry,
        state: &CentralGovernanceSnapshot,
        held_received: Option<Instant>,
        fx: Option<CensusFx<'_>>,
        until: Option<Instant>,
        selected: Option<&PostHeldSelected>,
        terminal_release: Option<TerminalReleaseCensusScope<'_>>,
    ) -> Result<CensusResult, String> {
        if !accounts.failures().await.is_empty() {
            return Err("ACCOUNT_COHORT_UNAVAILABLE".into());
        }
        let mut keys = Vec::new();
        let mut occupied = Vec::new();
        let mut evidence = Vec::new();
        let mut post_reads = Vec::new();
        let started_at = now();
        use futures_util::{StreamExt, TryStreamExt, stream};
        let cohort = state
            .state
            .accounts
            .iter()
            .filter(|a| {
                a.environment == okx_ipc_contracts::account_governance::AccountEnvironment::Real
            })
            .cloned()
            .collect::<Vec<_>>();
        let pages = stream::iter(cohort)
            .map(|c| async move {
                // The timer starts before fetching any account/private/venue facts.
                let selected = selected.filter(|w| w.account_key == c.account_key);
                let release_scope =
                    terminal_release.filter(|scope| scope.account_key == c.account_key);
                let started = selected
                    .map(|w| w.started_after_held_ms)
                    .or_else(|| held_received.map(|tick| tick.elapsed().as_millis() as u64));
                let r = accounts
                    .resolve(&c.account_key)
                    .await
                    .ok_or_else(|| "ACCOUNT_NOT_CONNECTED".to_owned())?;
                if !r.source_identity_ready().await {
                    return Err("COHORT_SOURCE_GENERATION_UNVERIFIED".into());
                }
                let generation = r.private_ws.status().await.connection_generation;
                let page_start = Instant::now();
                // Keep raw exchange errors, UIDs and order payloads out of traces.
                // The caller still receives the original typed refusal string.
                let report = |stage: &'static str, reason: String| {
                    tracing::warn!(
                        owner = "execution.census",
                        stage,
                        generation,
                        elapsed_us = page_start.elapsed().as_micros() as u64,
                        remaining_us = ?until.map(|end| end.saturating_duration_since(Instant::now()).as_micros() as u64),
                        "census evidence refused"
                    );
                    reason
                };
                // Inventory can span several bounded REST scopes. Read the
                // authenticated account snapshot AFTER inventory so source
                // freshness is checked at the final census proof, not before
                // a potentially rate-admitted sequence of algo GETs.
                // The last signed account mode is a routing hint only.
                // A fresh cash-mode snapshot below requires account-wide
                // inventory even if that hint was missing or had changed.
                let terminal_cash = release_scope.is_some_and(|s| s.cash_base.is_some());
                let cash_hint = r
                    .latest_snapshot
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.account_level == "1");
                let cash_algos = if terminal_cash || cash_hint {
                    let inventory = r
                        .observer
                        .pending_account_algo_risk_until(until.unwrap_or_else(deadline))
                        .await
                        .map_err(|e| report("ALGO_INVENTORY_CASH", err(e)))?;
                    if terminal_cash
                        && (!inventory.complete_within_bound
                            || inventory.rows != 0
                            || !inventory.samples.is_empty())
                    {
                        return Err("SPOT_TERMINAL_ACCOUNT_ALGOS_UNRESOLVED".into());
                    }
                    Some(inventory)
                } else {
                    None
                };
                let algos = if cash_algos.is_some() {
                    None
                } else if held_received.is_none() {
                    Some(if let Some(until) = until {
                        r.observer
                            .pending_derivative_risk_algos_until(until)
                            .await
                            .map_err(|e| report("ALGO_INVENTORY_DEADLINE_OWNED", err(e)))?
                    } else {
                        r.observer
                            .pending_derivative_risk_algos()
                            .await
                            .map_err(|e| report("ALGO_INVENTORY_NORMAL", err(e)))?
                    })
                } else {
                    // POST-HELD retains the original bounded read budget.
                    Some(
                        r.observer
                            .pending_derivative_risk_algos_until(
                                until.ok_or("POST_DEADLINE_MISSING")?,
                            )
                            .await
                            .map_err(|e| report("ALGO_INVENTORY_POST_HELD", err(e)))?,
                    )
                };
                let (algo_complete, algo_received, algo_samples) = match (&algos, &cash_algos) {
                    (Some(a), None) => (
                        a.complete_within_bound && a.rows == a.samples.len(),
                        a.received_at_ms,
                        &a.samples,
                    ),
                    (None, Some(a)) => (
                        a.complete_within_bound && a.rows == a.samples.len(),
                        a.received_at_ms,
                        &a.samples,
                    ),
                    _ => return Err("COHORT_ALGO_SOURCE_SCOPE_INVALID".into()),
                };
                let snapshot_start = Instant::now();
                let snapshot = if let Some(witness) = selected {
                    verify_post_held_selected(
                        witness,
                        &c.account_key,
                        &c.uid_fingerprint,
                        generation,
                        now(),
                    )?;
                    // The signed selected-account GET occurred on this very
                    // CAS attempt, after HELD; other accounts are read anew.
                    witness.snapshot.clone()
                } else if held_received.is_some() {
                    r.observer
                        .snapshot_after_held_until(until.ok_or("POST_DEADLINE_MISSING")?)
                        .await
                        .map_err(|e| report("ACCOUNT_SNAPSHOT_POST_HELD", err(e)))?
                } else if terminal_release.is_some() {
                    // All terminal census sources must follow the settlement
                    // frontier. snapshot_until retains the AUTHENTICATED time
                    // of a cached config observation; relabeling a cache hit
                    // as fresh would be unsafe and can put the census before
                    // settlement even when its balances were fetched later.
                    // Reuse the existing actual fresh-config snapshot ingress.
                    r.observer
                        .snapshot_after_held_until(until.unwrap_or_else(deadline))
                        .await
                        .map_err(|e| report("ACCOUNT_SNAPSHOT_TERMINAL", err(e)))?
                } else if let Some(until) = until {
                    // The managed-protection census retries only authenticated
                    // LOCAL/NO-SEND read admission, bounded by its deadline.
                    // It still requires the complete current cohort evidence.
                    r.observer
                        .snapshot_until(until)
                        .await
                        .map_err(|e| report("ACCOUNT_SNAPSHOT_PRE_RESERVE", err(e)))?
                } else {
                    r.observer
                        .snapshot()
                        .await
                        .map_err(|e| report("ACCOUNT_SNAPSHOT_NORMAL", err(e)))?
                };
                let snapshot_end = Instant::now();
                tracing::debug!(
                    owner = "execution.census",
                    generation,
                    inventory_us = snapshot_start.duration_since(page_start).as_micros() as u64,
                    snapshot_us = snapshot_end.duration_since(snapshot_start).as_micros() as u64,
                    selected_witness = selected.is_some(),
                    post_held = held_received.is_some(),
                    terminal = terminal_release.is_some(),
                    "census sources acquired"
                );
                if !algo_complete || snapshot.account_uid_fingerprint != c.uid_fingerprint {
                    return Err("COHORT_EVIDENCE_INCOMPLETE".into());
                }
                // Use only the selected account's authenticated snapshot from
                // this census. HELD requires an independent read and rate check.
                let conversion = match fx {
                    Some(CensusFx::Reserve(account)) if c.account_key == account => {
                        Some(Self::usd_conversion(&snapshot)?)
                    }
                    Some(CensusFx::PostHeld { account, reserved_rate }) if c.account_key == account => {
                        verify_post_held_fx(reserved_rate, &Self::usd_conversion(&snapshot)?.usd_per_usdt)?;
                        None
                    }
                    _ => None,
                };
                // This is the earliest REST response across every pending
                // derivative-algo scope. Complete coverage is insufficient
                // if the underlying source timestamp is absent or stale.
                let mut algo_source_floor = verified_algo_source_time(algo_received, now())
                    .map_err(|e| report("ALGO_SOURCE_FRESHNESS", e))?;
                let mut managed_algos = std::collections::BTreeSet::new();
                // Native reads all local obligations and financial facts in
                // ONE owner snapshot, then compares them to the signed venue
                // observation below. No per-position SQL hops or legacy owner.

                let native_census = {
                    let (owner, account) = r.execution.store.scope();
                    owner
                        .census_snapshot(
                            account.to_owned(),
                            census_request(&snapshot, release_scope)?,
                            until.unwrap_or_else(deadline),
                        )
                        .await
                        .map_err(|e| report("CENSUS_SQL_SNAPSHOT", err(e)))?
                };
                // Cash assets are balances rather than derivative positions.
                // A local receipt alone is not evidence that its stop is live.
                let cash_protections = native_census
                    .cash_intents
                    .iter()
                    .filter_map(|entry| {
                        entry
                            .live_exposure
                            .as_ref()
                            .map(|live| (live.claim.clone(), live.protection.clone()))
                    })
                    .collect::<Vec<_>>();
                let mut cash_reads = Vec::new();
                if terminal_cash && !cash_protections.is_empty() {
                    return Err("SPOT_TERMINAL_ACCOUNT_ALGOS_UNRESOLVED".into());
                }
                // Even before the first local cash intent, a cash account
                // may have external SPOT algos. The fresh signed mode and
                // retained SQL cash intents independently require full scope.
                let active_cash_algos = if cash_algos.is_none()
                    && (snapshot.account_level == "1" || !native_census.cash_intents.is_empty())
                {
                    Some(
                        r.observer
                            .pending_account_algo_risk_until(until.unwrap_or_else(deadline))
                            .await
                            .map_err(err)?,
                    )
                } else {
                    None
                };
                let whole_account_algos = cash_algos.as_ref().or(active_cash_algos.as_ref());
                if let Some(inventory) = whole_account_algos.filter(|_| !terminal_cash) {
                    let read_deadline = until.unwrap_or_else(deadline);
                    if !inventory.complete_within_bound || inventory.rows != inventory.samples.len()
                    {
                        return Err("COHORT_SPOT_ALGO_INVENTORY_INCOMPLETE".into());
                    }
                    algo_source_floor = algo_source_floor
                        .min(verified_algo_source_time(inventory.received_at_ms, now())?);
                    let cash_balances = super::recovery::recovery_cash_balances(
                        &snapshot.balance,
                        &cash_protections,
                    )?;
                    for check in &cash_protections {
                        verify_cash_pending_stop(
                            &inventory.samples,
                            &check.0.instrument_id,
                            &check.0.client_order_id,
                            &check.1.algo_id,
                        )?;
                        let (proof, received) = tokio::time::timeout_at(
                            read_deadline.into(),
                            super::recovery::fresh_recovery_cash_protection(
                                r.execution.trade.clone(),
                                check.clone(),
                            ),
                        )
                        .await
                        .map_err(|_| "COHORT_SPOT_PROTECTION_DEADLINE")??;
                        if !managed_algos.insert(check.1.algo_id.clone()) {
                            return Err("COHORT_SPOT_PROTECTION_IDENTITY_CONFLICT".into());
                        }
                        algo_source_floor = algo_source_floor.min(received);
                        cash_reads.push(proof);
                    }
                    // If the original SQL ownership or stop evidence changed
                    // while the signed GETs were in flight, reject this proof.
                    let (owner, account) = r.execution.store.scope();
                    let current = owner
                        .census_snapshot(
                            account.to_owned(),
                            census_request(&snapshot, release_scope)?,
                            read_deadline,
                        )
                        .await
                        .map_err(err)?;
                    if digest(&current.cash_intents)? != digest(&native_census.cash_intents)? {
                        return Err("COHORT_SPOT_EVIDENCE_CHANGED".into());
                    }
                    cash_reads.push(digest(&cash_balances)?);
                }
                let algo_samples =
                    whole_account_algos.map_or(algo_samples, |inventory| &inventory.samples);
                // Identifiers here are populated ONLY after the independently
                // observed venue position, SQL lots, central reserve and
                // verified protective algo have been matched.
                let mut verified_live_intents = std::collections::BTreeSet::new();
                let mut covered_position_count = 0_usize;
                for p in &snapshot.positions {
                    let Some((position_direction, actual_qty)) =
                        super::reconcile::verified_venue_position_direction(
                            &p.position_side,
                            &p.position,
                        )?
                    else {
                        continue;
                    };
                    covered_position_count += 1;
                    // The active lots, each independently verified stop and
                    // its central receipt must be observed in ONE SQLite
                    // owner turn. Multiple queue hops could age the signed
                    // venue snapshot before the final freshness gate.
                    let instrument = p.instrument_id.clone();
                    let direction = position_direction.to_owned();
                    let (lots, owned_proofs) = {
                        let position = native_census
                            .positions
                            .iter()
                            .find(|v| v.instrument == instrument && v.direction == direction)
                            .ok_or("COHORT_POSITION_SNAPSHOT_MISSING")?;
                        (position.lots.clone(), position.owned_proofs.clone())
                    };
                    let covered = lots
                        .iter()
                        .filter(|l| l.side == position_direction)
                        .try_fold(Decimal::ZERO, |total, lot| {
                            if lot.remaining_qty <= Decimal::ZERO {
                                return Err("UNATTRIBUTED_EXCHANGE_POSITION".to_owned());
                            }
                            total
                                .checked_add(lot.remaining_qty)
                                .ok_or_else(|| "COHORT_POSITION_QUANTITY_OVERFLOW".to_owned())
                        })?;
                    if covered != actual_qty {
                        let newest_lot = lots
                            .iter()
                            .filter(|lot| lot.side == position_direction)
                            .map(|lot| lot.opened_at)
                            .max();
                        return Err(position_mismatch_reason(
                            p.update_time_ms.as_deref(),
                            newest_lot,
                        )
                        .to_owned());
                    }
                    for (owner_id, protection, receipt) in owned_proofs {
                        let protection = protection.ok_or("PROTECTION_UNVERIFIED")?;
                        let receipt = receipt.ok_or("CENTRAL_RESERVATION_UNVERIFIED")?;
                        let owned_qty = lots
                            .iter()
                            .filter(|l| {
                                l.side == position_direction
                                    && l.intent_id.as_deref() == Some(&owner_id)
                            })
                            .try_fold(Decimal::ZERO, |total, lot| {
                                if lot.remaining_qty <= Decimal::ZERO {
                                    return Err("COHORT_POSITION_LOT_QUANTITY_INVALID".to_owned());
                                }
                                total
                                    .checked_add(lot.remaining_qty)
                                    .ok_or_else(|| "COHORT_POSITION_QUANTITY_OVERFLOW".to_owned())
                            })?;
                        // An oversized stop can flip an already partially
                        // reduced position. Exact attributed lot coverage is
                        // mandatory for every new-risk cohort admission.
                        if protection.quantity != owned_qty
                            || receipt.plan_hash.is_empty()
                            || receipt.reservation_key.starts_with("local:")
                        {
                            return Err("PROTECTION_OR_RESERVATION_COVERAGE_INCOMPLETE".into());
                        }
                        if !managed_algos.insert(protection.algo_id) {
                            return Err("COHORT_PROTECTION_IDENTITY_CONFLICT".into());
                        }
                        verified_live_intents.insert(owner_id.clone());
                    }
                }
                // The same one-owner readback applies to all pending orders.
                // No missing client ID or unmatched SQL intent can disappear
                // in a batch; every venue order is still checked separately.
                let clients = snapshot
                    .pending_orders
                    .iter()
                    .map(|order| {
                        order
                            .client_order_id
                            .clone()
                            .ok_or("UNATTRIBUTED_PENDING_ORDER")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut covered_order_count = 0_usize;
                if !clients.is_empty() {
                    let known_orders = native_census.pending_orders.clone();
                    for (order, known) in snapshot.pending_orders.iter().zip(known_orders) {
                        let known = known.ok_or("UNATTRIBUTED_PENDING_ORDER")?;
                        verify_pending_order_binding(order, &known)?;
                        covered_order_count += 1;
                    }
                }
                let observed_algos = algo_samples
                    .iter()
                    .map(|a| a.algo_order_id.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                if observed_algos != managed_algos {
                    // This is a HARD safety mismatch, never accepted as flat
                    // or retried with an expanded trading permission. Only
                    // the test transcript can emit source/SQL attribution.

                    return Err("UNATTRIBUTED_CONDITIONAL_ORDER".into());
                }
                // Active SQL intents are obligations too. A fresh venue
                // snapshot can omit a still-UNKNOWN POST, and a pending order
                // cannot be considered managed without its central receipt.
                // The 100th row is a positive truncation signal: never
                // misreport a bounded local scan as complete.
                // This proof is specific to terminal RELEASE, never normal
                // entry admission. A second terminal entry may still hold its
                // central reservation: verify its own immutable finance proof
                // in the SAME SQL owner before allowing the first to RELEASE.
                // A stale/unknown lot, live algo or pending order never qualifies.
                let venue_empty_for_terminal_peers = release_scope.is_some()
                    && algo_samples.is_empty()
                    && snapshot.pending_orders.is_empty()
                    && snapshot
                        .positions
                        .iter()
                        .all(|p| dec(&p.position).is_ok_and(|quantity| quantity == Decimal::ZERO));

                let (local_intents, pending_central, verified_terminal_peers) = (
                    native_census.intents.clone(),
                    native_census.pending_central.clone(),
                    if venue_empty_for_terminal_peers {
                        native_census.verified_terminal_peers.clone()
                    } else {
                        std::collections::BTreeSet::new()
                    },
                );
                let cash_release_matched = native_census.cash_intents.iter().any(|entry| {
                    entry.terminal_release.as_ref().is_some_and(|proof| {
                        release_scope.is_some_and(|scope| {
                            scope.intent_id == proof.intent_id
                                && scope.account_key == proof.account_key
                                && scope.plan_hash == proof.plan_hash
                                && scope.reservation_key == proof.reservation_key
                                && (entry.flat_close_digest.is_none() || scope.cash_base.is_some())
                        })
                    })
                });
                if let Some(base) = release_scope.and_then(|scope| scope.cash_base) {
                    if !cash_release_matched
                        || !snapshot.pending_orders.is_empty()
                        || cash_algos.is_none()
                    {
                        return Err("SPOT_TERMINAL_ACCOUNT_OBLIGATIONS_UNRESOLVED".into());
                    }
                    verify_cash_terminal_balance(&snapshot.balance, base)?;
                }
                let contract_release_scope = if cash_release_matched {
                    None
                } else {
                    release_scope
                };
                let local_intent_digest = verify_local_intent_coverage_with_managed(
                    &local_intents,
                    &pending_central,
                    &c.account_key,
                    contract_release_scope,
                    &verified_live_intents,
                    &verified_terminal_peers,
                )?;
                if r.private_ws.status().await.connection_generation != generation
                    || !r.source_identity_ready().await
                    || !r
                        .execution
                        .verified_uid_matches_until(
                            &c.uid_fingerprint,
                            generation,
                            until.unwrap_or_else(deadline),
                        )
                        .await
                        .map_err(|e| report("COHORT_EXECUTOR_IDENTITY", err(e)))?
                {
                    return Err("COHORT_SOURCE_GENERATION_CHANGED".into());
                }
                let financial = (
                    native_census.financial_risk.clone(),
                    native_census.policy.campaign_loss,
                );

                // A freshly constructed census is not proof that its underlying
                // account or ledger sources were fresh. Keep the actual oldest
                // source timestamp, not just the time at which we read it.
                let checked_at = now();
                let source_floor = census_source_floor(
                    &snapshot.source_received_at,
                    &snapshot.account_uid_fingerprint,
                    &c.uid_fingerprint,
                    financial.0.nav_complete,
                    financial.0.source_as_of,
                    checked_at,
                )
                .map_err(|e| {
                    if matches!(
                        e.as_str(),
                        "COHORT_FINANCIAL_SOURCE_INCOMPLETE" | "COHORT_FINANCIAL_SOURCE_STALE"
                    ) {
                        let sql_reason = native_census.financial_nav_readiness.reason_code();
                        tracing::warn!(
                            owner = "execution.census",
                            stage = "FINANCIAL_SOURCE_FLOOR",
                            reason = %e,
                            sql_reason,
                            sql_observed_at_ms = native_census.observed_at_ms,
                            financial_as_of_ms = financial.0.source_as_of,
                            checked_at_ms = checked_at,
                            post_held = held_received.is_some(),
                            "financial source refused"
                        );
                        #[cfg(test)]
                        if std::env::var_os("OKX_NATIVE_ACCEPTANCE_RUN_ID").is_some() {
                            eprintln!(
                                "OKX_FINANCIAL_SOURCE_REFUSAL_V1 reason={e} sql_reason={sql_reason} sql_observed_at_ms={} financial_as_of_ms={} checked_at_ms={checked_at} post_held={}",
                                native_census.observed_at_ms,
                                financial.0.source_as_of,
                                held_received.is_some(),
                            );
                        }
                    }
                    report("FINANCIAL_SOURCE_FLOOR", e)
                })?
                .min(algo_source_floor);
                // Bind SQL source quality and financial state to the same
                // content proof as the account and conditional-order reads.
                let data = digest(&(
                    &snapshot,
                    &algos,
                    &local_intent_digest,
                    &native_census.cash_intents,
                    financial.0.source_as_of,
                    &financial.0.daily_loss_usd,
                    &financial.0.drawdown_ratio,
                    &financial.1,
                ))?;
                let data = match (&cash_algos, &active_cash_algos) {
                    (Some(inventory), None) if terminal_cash => digest(&(&data, inventory))?,
                    (Some(inventory), None) | (None, Some(inventory)) => {
                        digest(&(&data, inventory, &cash_reads))?
                    }
                    (None, None) => data,
                    _ => return Err("COHORT_ALGO_SOURCE_SCOPE_INVALID".into()),
                };
                // Exactly matched native positions, venue orders and
                // protection algos are already covered by independently held
                // central RiskBook reservations. External occupancy is zero
                // for this PROVEN managed set, not because the account is
                // flat; Worker adds central charged risk separately.
                // Any unmatched venue exposure fails closed above/below.
                let external_occupied = certified_managed_external_exposure(
                    snapshot.positions.iter().map(|p| p.position.as_str()),
                    covered_position_count,
                    snapshot.pending_orders.len(),
                    covered_order_count,
                    algo_samples.len(),
                    managed_algos.len(),
                )?;
                let occupancy = RiskAccountOccupancy {
                    account_key: c.account_key.clone(),
                    occupied_usdt: external_occupied.into(),
                    cumulative_loss_usd: exact(financial.1),
                };
                let read = started
                    .map(|started_after_held_ms| {
                        let clock = held_received.ok_or("POST_PROOF_CLOCK_MISSING")?;
                        let completed_after_held_ms = clock.elapsed().as_millis() as u64;
                        Ok::<_, String>(PostAccountReadProof {
                            account_key: c.account_key.clone(),
                            private_generation: generation,
                            source_read_id: digest(&(
                                &c.account_key,
                                generation,
                                &data,
                                started_after_held_ms,
                                completed_after_held_ms,
                            ))?,
                            content_digest: data.clone(),
                            started_after_held_ms,
                            completed_after_held_ms,
                        })
                    })
                    .transpose()?;
                Ok::<_, String>((c.account_key, occupancy, data, read, source_floor, conversion))
            })
            .buffer_unordered(8)
            .try_collect::<Vec<_>>()
            .await?;
        let mut source_floor = started_at;
        let mut conversion = None;
        for (key, row, proof, read, account_floor, account_fx) in pages {
            if let Some(rate) = account_fx
                && conversion.replace(rate).is_some()
            {
                return Err("COHORT_ACCOUNT_DUPLICATE".into());
            }
            source_floor = source_floor.min(account_floor);
            evidence.push((key.clone(), proof));
            keys.push(key);
            occupied.push(row);
            if let Some(read) = read {
                post_reads.push(read);
            }
        }
        post_reads.sort_by(|a, b| a.account_key.cmp(&b.account_key));

        keys.sort();
        occupied.sort_by(|a, b| a.account_key.cmp(&b.account_key));
        let generated = now();
        if source_floor > generated
            || !crate::config::evidence_fresh(
                source_floor,
                generated,
                crate::config::ACCOUNT_MAX_AGE_MS,
            )
        {
            return Err("COHORT_EVIDENCE_STALE".into());
        }
        let content = canonical_census_content(evidence, &keys)?;
        Ok(CensusResult {
            census: NativeRiskCensus {
                account_keys: keys,
                occupied,
                generated_at_ms: generated as u64,
                source_digest: digest(&(content.clone(), source_floor, generated))?,
                content_digest: content,
                source_read_floor_ms: source_floor as u64,
                complete: true,
                native_account_evidence_complete: true,
                native_order_evidence_complete: true,
                native_ledger_evidence_complete: true,
            },
            post_reads,
            conversion,
        })
    }
}
/// The pending derivative-algo census covers multiple private REST scopes.
/// A successful query or empty array without a fresh source timestamp is not
/// independently sufficient evidence that no unprotected order exists.
pub(super) fn verified_algo_source_time(
    source_received_at_ms: u64,
    observed_at_ms: i64,
) -> Result<i64, String> {
    let source =
        i64::try_from(source_received_at_ms).map_err(|_| "COHORT_ALGO_SOURCE_TIME_INVALID")?;
    if source <= 0
        || source > observed_at_ms
        || !crate::config::evidence_fresh(source, observed_at_ms, crate::config::ACCOUNT_MAX_AGE_MS)
    {
        return Err("COHORT_ALGO_SOURCE_STALE".into());
    }
    Ok(source)
}

/// GET /account/balance is the complete native nonzero balance list. An
/// absent BASE is zero, not a missing partial WS update. Existing free BASE
/// belonging to another purchase does not disprove this original close.
/// Reject liabilities, frozen or unavailable amounts instead of counting
/// them as settled cash.
fn verify_cash_terminal_balance(
    balance: &okx_observation::AccountBalanceState,
    base: &str,
) -> Result<(), String> {
    let mut rows = balance.details.iter().filter(|row| row.currency == base);
    let Some(row) = rows.next() else {
        return Ok(());
    };
    if rows.next().is_some() {
        return Err("SPOT_TERMINAL_BASE_BALANCE_AMBIGUOUS".into());
    }
    let cash = dec(row
        .cash_balance
        .as_deref()
        .ok_or("SPOT_TERMINAL_CASH_BALANCE_MISSING")?)?;
    let available = dec(row
        .available_balance
        .as_deref()
        .ok_or("SPOT_TERMINAL_AVAILABLE_BALANCE_MISSING")?)?;
    let frozen = dec(row
        .frozen_balance
        .as_deref()
        .ok_or("SPOT_TERMINAL_FROZEN_BALANCE_MISSING")?)?;
    let liabilities = dec(row
        .liabilities
        .as_deref()
        .ok_or("SPOT_TERMINAL_LIABILITIES_MISSING")?)?;
    if cash < Decimal::ZERO
        || available != cash
        || frozen != Decimal::ZERO
        || liabilities != Decimal::ZERO
    {
        return Err("SPOT_TERMINAL_BASE_BALANCE_UNPROVEN".into());
    }
    Ok(())
}

/// The account-wide inventory and the independent full stop GET must agree
/// on the same live instrument, client identity and protective order.
fn verify_cash_pending_stop(
    samples: &[okx_api::PendingProtectiveAlgoSample],
    instrument: &str,
    client: &str,
    algo: &str,
) -> Result<(), String> {
    let mut matching = samples.iter().filter(|sample| sample.algo_order_id == algo);
    let sample = matching
        .next()
        .ok_or("COHORT_SPOT_PROTECTION_NOT_PENDING")?;
    if matching.next().is_some()
        || sample.instrument_id != instrument
        || sample.client_order_id != client
        || sample.order_type != "conditional"
        || sample.state != "live"
    {
        return Err("COHORT_SPOT_PROTECTION_INVENTORY_MISMATCH".into());
    }
    Ok(())
}

#[cfg(test)]
mod cash_inventory_tests {
    use super::*;

    #[tokio::test]
    async fn cash_opening_rejects_external_algo_before_first_local_intent() {
        let fixture =
            crate::accounts::native_trade_contracts::fixture::cash_fixture_with_external_algo()
                .await;
        // Both existing owners must see the same external SPOT obligation:
        // initial account observation counts it; trading census refuses it.
        let opening = crate::account_opening::capture_opening(
            &fixture._account.observer,
            &fixture.config.account_key.verified_uid,
            tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        )
        .await
        .expect("cash opening must observe the external conditional order");
        assert_eq!(opening.conditional_orders, 1);
        let result = fixture.trade.census(&fixture.authority).await;
        assert_eq!(
            result.err().as_deref(),
            Some("UNATTRIBUTED_CONDITIONAL_ORDER")
        );
        assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
        fixture.finish().await;
    }

    #[test]
    fn protected_cash_inventory_requires_exact_live_identity() {
        let sample = okx_api::PendingProtectiveAlgoSample {
            instrument_type: okx_api::PendingAlgoInstrumentType::Spot,
            instrument_id: "BTC-USDT".into(),
            algo_order_id: "123".into(),
            client_order_id: "cashstop001".into(),
            order_type: "conditional".into(),
            state: "live".into(),
        };
        let verify = |rows: &[okx_api::PendingProtectiveAlgoSample]| {
            verify_cash_pending_stop(rows, "BTC-USDT", "cashstop001", "123")
        };
        assert!(verify(std::slice::from_ref(&sample)).is_ok());
        assert!(verify(&[]).is_err());
        assert!(verify(&[sample.clone(), sample.clone()]).is_err());
        for wrong in [
            okx_api::PendingProtectiveAlgoSample {
                instrument_id: "ETH-USDT".into(),
                ..sample.clone()
            },
            okx_api::PendingProtectiveAlgoSample {
                client_order_id: "foreign".into(),
                ..sample.clone()
            },
            okx_api::PendingProtectiveAlgoSample {
                order_type: "oco".into(),
                ..sample.clone()
            },
            okx_api::PendingProtectiveAlgoSample {
                state: "pause".into(),
                ..sample.clone()
            },
        ] {
            assert!(verify(&[wrong]).is_err());
        }
    }
}

/// A complete native census proves that all venue obligations are owned
/// by currently held central risk, instead of requiring a flat account.
/// Worker independently adds those central reservations to its risk book;
/// returning that amount as "external" would double count the same loss.
///
/// Only the exact linked objects may count as managed. Unproven positions,
/// orders or algos are rejected, never rounded down to zero.
pub(super) fn certified_managed_external_exposure<'a>(
    positions: impl IntoIterator<Item = &'a str>,
    covered_positions: usize,
    open_orders: usize,
    covered_orders: usize,
    conditional_orders: usize,
    covered_algos: usize,
) -> Result<&'static str, String> {
    let mut actual_positions = 0_usize;
    for amount in positions {
        if dec(amount)? != Decimal::ZERO {
            actual_positions = actual_positions
                .checked_add(1)
                .ok_or("COHORT_POSITION_COUNT_OVERFLOW")?;
        }
    }
    if actual_positions != covered_positions
        || open_orders != covered_orders
        || conditional_orders != covered_algos
    {
        return Err("COHORT_UNMANAGED_EXTERNAL_EXPOSURE".into());
    }
    Ok("0")
}

/// A terminal release may gather a cohort census while precisely ONE
/// SQL-backed reservation is still pending its central RELEASE. The caller
/// must already have validated the terminal order, fill and bill coverage,
/// zero attributed exposure, and a successful central SETTLE_ENTRY. This
/// scope authorizes no other unresolved, POSTING or UNKNOWN intent.
#[derive(Clone, Copy)]
pub(super) struct TerminalReleaseCensusScope<'a> {
    pub(super) account_key: &'a str,
    pub(super) intent_id: &'a str,
    pub(super) reservation_key: &'a str,
    pub(super) plan_hash: &'a str,
    pub(super) cash_base: Option<&'a str>,
}

/// The SQL owner is the authority for the local send state. A missing venue
/// row does not prove no-send after POSTING/UNKNOWN; preserve those obligations
/// and deny further account risk until a terminal readback is reconciled.
#[cfg(test)]
pub(super) fn verify_local_intent_coverage(
    active: &[(StoredIntent, Option<CentralReceipt>)],
    unresolved: &[String],
    account_key: &str,
) -> Result<String, String> {
    verify_local_intent_coverage_scoped(active, unresolved, account_key, None)
}

/// The only exception to terminal-pending denial is the exact intent whose
/// central RELEASE is about to be constructed from a settled SQL proof.
/// The pending reservation remains included in the content digest and all
/// unrelated intents retain the normal fail-closed semantics.
#[cfg(test)]
pub(super) fn verify_local_intent_coverage_scoped(
    active: &[(StoredIntent, Option<CentralReceipt>)],
    unresolved: &[String],
    account_key: &str,
    terminal_release: Option<TerminalReleaseCensusScope<'_>>,
) -> Result<String, String> {
    verify_local_intent_coverage_with_managed(
        active,
        unresolved,
        account_key,
        terminal_release,
        &std::collections::BTreeSet::new(),
        &std::collections::BTreeSet::new(),
    )
}

/// A fully FILLED entry can still own LIVE managed exposure. Its central
/// reservation must remain OPEN, not be released as though the position were
/// flat. Only the existing source-bound venue-position/SQL-lot/protective-algo
/// check populates this set. The ordinary scoped release proof remains strict.
pub(super) fn verify_local_intent_coverage_with_managed(
    active: &[(StoredIntent, Option<CentralReceipt>)],
    unresolved: &[String],
    account_key: &str,
    terminal_release: Option<TerminalReleaseCensusScope<'_>>,
    verified_live_intents: &std::collections::BTreeSet<String>,
    verified_terminal_peers: &std::collections::BTreeSet<String>,
) -> Result<String, String> {
    const PAGE_LIMIT: usize = 100;
    if active.len() >= PAGE_LIMIT {
        return Err("COHORT_LOCAL_INTENTS_TRUNCATED".into());
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut release_scope_matched = false;
    if unresolved.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("COHORT_UNRESOLVED_INTENT_SCOPE_INVALID".into());
    }
    for (intent, receipt) in active {
        if !ids.insert(intent.intent_id.as_str())
            || intent.plan_hash.is_empty()
            || intent.plan.quantity <= Decimal::ZERO
        {
            return Err("COHORT_LOCAL_INTENT_CORRUPT".into());
        }
        if matches!(intent.state, IntentState::Posting | IntentState::Unknown) {
            return Err("COHORT_UNRESOLVED_POST_OUTCOME".into());
        }
        let central_pending = unresolved.binary_search(&intent.intent_id).is_ok();
        if intent.state.terminal() && central_pending {
            // FILLED is terminal for this ORDER, not necessarily for the
            // owned POSITION. This is only safe when the same census has
            // already proved the venue quantity == local lots, matched the
            // live stop and independently held central reservation.
            let managed_open_entry = intent.state == IntentState::Filled
                && intent.risk_increase
                && verified_live_intents.contains(&intent.intent_id)
                && receipt.as_ref().is_some_and(|r| {
                    r.account_key == account_key
                        && r.intent_id == intent.intent_id
                        && r.plan_hash == intent.plan_hash
                        && !r.reservation_key.starts_with("local:")
                        && !r.reservation_key.is_empty()
                });
            let matching_release = terminal_release.is_some_and(|scope| {
                scope.account_key == account_key
                    && scope.intent_id == intent.intent_id
                    && scope.plan_hash == intent.plan_hash
                    && receipt.as_ref().is_some_and(|r| {
                        r.account_key == scope.account_key
                            && r.intent_id == scope.intent_id
                            && r.plan_hash == scope.plan_hash
                            && r.reservation_key == scope.reservation_key
                    })
            });
            // Only the actual terminal release census can recognize a
            // separately source-proven flat terminal peer. That peer's
            // RiskBook receipt remains held; this releases ONLY the selected
            // reservation, never the peer or a new entry grant.
            let proved_flat_peer = terminal_release.is_some_and(|scope| {
                scope.account_key == account_key
                    && scope.intent_id != intent.intent_id
                    && intent.risk_increase
                    && intent.state == IntentState::Filled
                    && verified_terminal_peers.contains(&intent.intent_id)
                    && receipt.as_ref().is_some_and(|r| {
                        r.account_key == account_key
                            && r.intent_id == intent.intent_id
                            && r.plan_hash == intent.plan_hash
                            && !r.reservation_key.starts_with("local:")
                            && !r.reservation_key.is_empty()
                    })
            });
            if !matching_release && !managed_open_entry && !proved_flat_peer {
                return Err(match terminal_release {
                    Some(scope) if scope.intent_id == intent.intent_id => {
                        "COHORT_TERMINAL_RELEASE_RECEIPT_MISMATCH"
                    }
                    Some(_) => "COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING",
                    None => "COHORT_TERMINAL_RISK_RELEASE_PENDING",
                }
                .into());
            }
            if matching_release {
                release_scope_matched = true;
            }
        }
        if intent.state == IntentState::Prepared && central_pending {
            return Err("COHORT_UNRESOLVED_RESERVE_ATTEMPT".into());
        }
        if matches!(
            intent.state,
            IntentState::Acknowledged | IntentState::PartiallyFilled
        ) && intent
            .exchange_order_id
            .as_ref()
            .is_none_or(String::is_empty)
        {
            return Err("COHORT_EXCHANGE_ORDER_ID_UNPROVEN".into());
        }
        if intent.risk_increase {
            if intent.state != IntentState::Prepared && receipt.is_none() {
                return Err("COHORT_CENTRAL_RESERVATION_MISSING".into());
            }
            if let Some(receipt) = receipt
                && (receipt.account_key != account_key
                    || receipt.intent_id != intent.intent_id
                    || receipt.plan_hash != intent.plan_hash
                    || receipt.reservation_key.starts_with("local:")
                    || receipt.reservation_key.is_empty()
                    || receipt.policy_revision != intent.policy_revision)
            {
                return Err("COHORT_CENTRAL_RESERVATION_MISMATCH".into());
            }
        }
    }
    if unresolved.iter().any(|id| !ids.contains(id.as_str()))
        || verified_live_intents
            .iter()
            .any(|id| !ids.contains(id.as_str()))
        || verified_terminal_peers
            .iter()
            .any(|id| !ids.contains(id.as_str()))
    {
        return Err("COHORT_UNRESOLVED_INTENT_SCOPE_INVALID".into());
    }
    if terminal_release.is_some() && !release_scope_matched {
        return Err("COHORT_TERMINAL_RELEASE_SCOPE_UNPROVEN".into());
    }
    digest(&(
        active,
        unresolved,
        verified_live_intents,
        verified_terminal_peers,
    ))
}

/// Concurrent account reads must produce one deterministic, complete cohort
/// digest regardless of completion order. Duplicated/missing keys fail closed.
pub(super) fn canonical_census_content(
    mut evidence: Vec<(String, String)>,
    expected_keys: &[String],
) -> Result<String, String> {
    evidence.sort_by(|a, b| a.0.cmp(&b.0));
    if evidence.len() != expected_keys.len()
        || !expected_keys.windows(2).all(|pair| pair[0] < pair[1])
        || evidence
            .iter()
            .zip(expected_keys)
            .any(|((key, _), expected)| key != expected)
    {
        return Err("COHORT_EVIDENCE_SCOPE_MISMATCH".into());
    }
    digest(&evidence)
}

/// A matching client ID alone does not prove that a live venue obligation
/// belongs to this durable intent. Compare the actual order and saved plan.
pub(super) fn verify_pending_order_binding(
    order: &okx_observation::PendingOrderState,
    intent: &StoredIntent,
) -> Result<(), String> {
    if order.client_order_id.as_deref() != Some(intent.client_order_id.as_str())
        || order.order_id.is_empty()
        || intent.exchange_order_id.as_deref() != Some(order.order_id.as_str())
        || order.instrument_id != intent.instrument_id
        || order.side != intent.plan.side
        || !matches!(
            order.position_side.as_deref(),
            Some("net") | Some("long") | Some("short")
        )
        || (order.position_side.as_deref() != Some("net")
            && order.position_side.as_deref() != Some(intent.plan.position_side.as_str()))
        || (order.position_side.as_deref() == Some("net")
            && ((intent.risk_increase && order.reduce_only == Some(true))
                || (!intent.risk_increase && order.reduce_only != Some(true))))
        || !matches!(order.state.as_str(), "live" | "partially_filled")
        || intent.state.terminal()
    {
        return Err("PENDING_ORDER_INTENT_MISMATCH".into());
    }
    let qty = dec(&order.size)?;
    let filled = dec(&order.accumulated_fill_size)?;
    if qty <= Decimal::ZERO || qty != intent.plan.quantity || filled < Decimal::ZERO || filled > qty
    {
        return Err("PENDING_ORDER_QUANTITY_MISMATCH".into());
    }
    if intent.risk_increase {
        let price = dec(order
            .price
            .as_deref()
            .ok_or("PENDING_ORDER_PRICE_UNPROVEN")?)?;
        if price <= Decimal::ZERO
            || intent.plan.limit_price <= Decimal::ZERO
            || (intent.plan.side == "buy" && price > intent.plan.limit_price)
            || (intent.plan.side == "sell" && price < intent.plan.limit_price)
        {
            return Err("PENDING_ORDER_PRICE_BOUND_MISMATCH".into());
        }
    }
    Ok(())
}

/// Validate actual source time, not the timestamp at which a new census is
/// assembled. Both the venue account read and SQLite financial projection
/// must be current before a complete native risk witness may be issued.
pub(super) fn census_source_floor(
    account_received_at: &str,
    observed_uid: &str,
    expected_uid: &str,
    nav_complete: bool,
    financial_as_of: i64,
    observed_at: i64,
) -> Result<i64, String> {
    if observed_uid != expected_uid {
        return Err("COHORT_IDENTITY_MISMATCH".into());
    }
    let account_as_of = jiff::Timestamp::from_str(account_received_at)
        .map_err(|_| "COHORT_ACCOUNT_SOURCE_TIME_INVALID")?
        .as_millisecond();
    if account_as_of <= 0
        || account_as_of > observed_at
        || !crate::config::evidence_fresh(
            account_as_of,
            observed_at,
            crate::config::ACCOUNT_MAX_AGE_MS,
        )
    {
        return Err("COHORT_ACCOUNT_SOURCE_STALE".into());
    }
    if !nav_complete {
        return Err("COHORT_FINANCIAL_SOURCE_INCOMPLETE".into());
    }
    if financial_as_of <= 0
        || financial_as_of > observed_at
        || !crate::config::evidence_fresh(
            financial_as_of,
            observed_at,
            crate::config::ACCOUNT_MAX_AGE_MS,
        )
    {
        return Err("COHORT_FINANCIAL_SOURCE_STALE".into());
    }
    Ok(account_as_of.min(financial_as_of))
}

/// Compare exact 9-decimal USD/USDT conversion values on native fresh
/// post-HELD snapshot; content equality is allowed only after a new read.
pub(super) fn verify_post_held_fx(reserved: &str, observed: &str) -> Result<(), String> {
    let before = dec(reserved)?;
    let after = dec(observed)?;
    if before <= Decimal::ZERO || after <= Decimal::ZERO {
        return Err("POST_FX_SOURCE_INVALID".into());
    }
    if before != after {
        return Err("POST_FX_SOURCE_CHANGED_REQUIRES_NEW_RESERVE".into());
    }
    Ok(())
}
