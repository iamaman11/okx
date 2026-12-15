//! Source-verified protection adjustment of the original Reduce allocations.
//! No new trade engine: this uses the original Native SQLite operation fence,
//! the existing account mutation lane and the already typed OKX amend-algos.
//! An ACK is only permission to verify a new immutable venue source.
use super::*;
use okx_api::AmendAlgoOrderRequest;

/// Internal operation result. Its JSON representation is the existing trade
/// response boundary, not a document inspected by the amendment logic.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ProtectionShrinkReadback {
    Verified {
        original_intent_id: String,
        reduce_intent_id: String,
        algo_id: String,
        remaining_quantity: String,
        no_second_post: bool,
    },
    Retired {
        original_intent_id: String,
        reduce_intent_id: String,
        algo_id: String,
        remaining_quantity: String,
        no_second_post: bool,
    },
    AckSourcePending {
        original_intent_id: String,
        // The persisted-ACK readback historically omits these fields. A fresh
        // ACK includes them; keep both public shapes without JSON mutation.
        #[serde(skip_serializing_if = "Option::is_none")]
        reduce_intent_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        algo_id: Option<String>,
        remaining_quantity: String,
        retry_amend: bool,
    },
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(super) enum ProtectionResizeReadback {
    Single(ProtectionShrinkReadback),
    Multiple(ProtectionBatchReadback),
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum ProtectionBatchReadback {
    BatchPending {
        origins: Vec<ProtectionOriginReadback>,
    },
    BatchVerified {
        origins: Vec<ProtectionOriginReadback>,
    },
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(super) enum ProtectionOriginReadback {
    Observed(ProtectionShrinkReadback),
    Unresolved {
        original_intent_id: String,
        reason_code: String,
        state: ProtectionOriginState,
        retry_amend: bool,
    },
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProtectionOriginState {
    Blocked,
    Deferred,
}

impl ProtectionResizeReadback {
    pub(super) fn is_pending(&self) -> bool {
        matches!(
            self,
            Self::Single(ProtectionShrinkReadback::AckSourcePending { .. })
                | Self::Multiple(ProtectionBatchReadback::BatchPending { .. })
        )
    }
}

#[cfg(test)]
impl ProtectionShrinkReadback {
    pub(super) fn into_wire(self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|error| error.to_string())
    }
}

impl TradeService {
    pub(super) async fn shrink_stop_after_reduce(
        &self,
        r: &Arc<AccountResources>,
        reduction: &StoredIntent,
        venue: &okx_api::TradeOrderDetails,
        position_qty: Decimal,
    ) -> Result<ProtectionResizeReadback, String> {
        if reduction.risk_increase
            || reduction.plan.operation != "reduce"
            || reduction.state != IntentState::Filled
            || position_qty <= Decimal::ZERO
        {
            return Err("PROTECTION_SHRINK_REDUCTION_UNVERIFIED".into());
        }
        let update = super::reconcile::verified_terminal_order_update_time(reduction, Some(venue))?;
        let venue_filled = super::reconcile::verified_order_readback(reduction, venue)?;
        if venue_filled != reduction.plan.quantity || venue_filled <= Decimal::ZERO {
            return Err("PROTECTION_SHRINK_REDUCE_FILL_UNVERIFIED".into());
        }
        let source_request = okx_trade_execution::ProtectionResizeRequest {
            reduction_id: reduction.intent_id.clone(),
            order_id: venue.order_id.clone(),
            filled: venue_filled,
            venue_at: update,
            position_qty,
        };
        let batch = {
            let (owner, account) = r.execution.store.scope();
            owner
                .protection_resize_source(deadline(), account.into(), source_request.clone())
                .await
                .map_err(err)?
        };
        // Unaffected stops retain the original independent signed verification.
        verify_sibling_stops(r, &batch.siblings).await?;
        // A cancellation inventory must also contain all affected origins that
        // still own positive lots; their exact size is verified on their turn.
        let live_peers = batch
            .siblings
            .iter()
            .map(|(i, p)| (i, p))
            .chain(
                batch
                    .targets
                    .iter()
                    .filter(|t| t.remaining_quantity > Decimal::ZERO)
                    .map(|t| (&t.opening, &t.old_stop)),
            )
            .map(|(intent, stop)| {
                let client = intent
                    .client_order_id
                    .get(..31)
                    .map(|cl| format!("s{cl}"))
                    .ok_or("PROTECTION_SHRINK_CLIENT_ID_INVALID")?;
                Ok((intent.instrument_id.clone(), stop.algo_id.clone(), client))
            })
            .collect::<Result<Vec<_>, String>>()?;
        if batch.targets.len() == 1 {
            let target = batch
                .targets
                .into_iter()
                .next()
                .ok_or("PROTECTION_SHRINK_TARGET_MISSING")?;
            return adjust_origin(r, reduction, source_request, target, &live_peers, false)
                .await
                .map(ProtectionResizeReadback::Single);
        }
        let mut pending = false;
        let mut origins = Vec::with_capacity(batch.targets.len());
        // At most the next unresolved origin may mutate. Subsequent Status
        // re-reads prior proofs and proceeds only after they are confirmed.
        for target in batch.targets {
            let original_intent_id = target.opening.intent_id.clone();
            if pending {
                origins.push(ProtectionOriginReadback::Unresolved {
                    original_intent_id,
                    reason_code: "PROTECTION_ADJUSTMENT_PREDECESSOR_PENDING".into(),
                    state: ProtectionOriginState::Deferred,
                    retry_amend: false,
                });
                continue;
            }
            match adjust_origin(
                r,
                reduction,
                source_request.clone(),
                target,
                &live_peers,
                true,
            )
            .await
            {
                Ok(result) => {
                    pending = matches!(result, ProtectionShrinkReadback::AckSourcePending { .. });
                    origins.push(ProtectionOriginReadback::Observed(result));
                }
                Err(reason_code) => {
                    pending = true;
                    origins.push(ProtectionOriginReadback::Unresolved {
                        original_intent_id,
                        reason_code,
                        state: ProtectionOriginState::Blocked,
                        retry_amend: false,
                    });
                }
            }
        }
        Ok(ProtectionResizeReadback::Multiple(if pending {
            ProtectionBatchReadback::BatchPending { origins }
        } else {
            ProtectionBatchReadback::BatchVerified { origins }
        }))
    }
}

async fn adjust_origin(
    r: &AccountResources,
    reduction: &StoredIntent,
    source_request: okx_trade_execution::ProtectionResizeRequest,
    source: okx_trade_execution::ProtectionResizeSource,
    live_peers: &[(String, String, String)],
    multiple: bool,
) -> Result<ProtectionShrinkReadback, String> {
    if source.remaining_quantity == Decimal::ZERO {
        return retire_exhausted_stop(r, reduction, source_request, source, live_peers).await;
    }
    let account_key = r.configuration.account_key.wire();
    let okx_trade_execution::ProtectionResizeSource {
        opening,
        old_stop,
        remaining_quantity,
        reduced_quantity,
        operation_key: key,
        request_hash: hash,
        prior,
        verified,
    } = source;
    // A strictly matching signed algo detail is required in BOTH the
    // pre-amend and post-ACK paths. A standalone SQL receipt or a reused
    // algoId without source cannot verify new protection.
    let client = opening
        .client_order_id
        .get(..31)
        .map(|cl| format!("s{cl}"))
        .ok_or("PROTECTION_SHRINK_CLIENT_ID_INVALID")?;
    let live = r
        .execution
        .trade
        .algo_order_by_client_id(&client)
        .await
        .map_err(err)?;
    if live.algo_order_id != old_stop.algo_id {
        return Err("PROTECTION_SHRINK_STOP_ID_MISMATCH".into());
    }
    if let Some(done) = verified {
        if done.kind != "protection_shrink_verified"
            || done.request_hash != hash
            || !matches!(
                done.result_ref.as_str(),
                "VERIFIED" | "VERIFIED_FROM_SOURCE"
            )
            || old_stop.quantity != remaining_quantity
        {
            return Err("PROTECTION_SHRINK_VERIFIED_RECEIPT_MISMATCH".into());
        }
        super::reconcile::verified_live_protection(&opening, remaining_quantity, &live)?;
        return Ok(ProtectionShrinkReadback::Verified {
            original_intent_id: opening.intent_id.clone(),
            reduce_intent_id: reduction.intent_id.clone(),
            algo_id: live.algo_order_id.clone(),
            remaining_quantity: exact(remaining_quantity),
            no_second_post: true,
        });
    }
    if let Some(saved) = prior {
        if saved.kind != "protection_shrink" || saved.request_hash != hash {
            return Err("PROTECTION_SHRINK_OPERATION_CONFLICT".into());
        }
        let recovered_venue_at = match saved.result_ref.as_str() {
            "ACK_SOURCE_PENDING" => None,
            "POSTING" => {
                // A durable BEGIN is not a received ACK. Only the exact
                // new live stop, with a venue update after BEGIN, proves
                // the desired effect; never resend an unknown mutation.
                Some(verified_lost_amend_effect(
                    &opening,
                    remaining_quantity,
                    &live,
                    saved.committed_at,
                    source_request.venue_at,
                    now(),
                )?)
            }
            _ => return Err("PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT".into()),
        };
        // A normal ACK also requires independent exact live readback.
        if super::reconcile::verified_live_protection(&opening, remaining_quantity, &live).is_err()
        {
            return Ok(ProtectionShrinkReadback::AckSourcePending {
                original_intent_id: opening.intent_id.clone(),
                reduce_intent_id: None,
                algo_id: None,
                remaining_quantity: exact(remaining_quantity),
                retry_amend: false,
            });
        }
        let new_protection = okx_trade_execution::ProtectionReceipt {
            intent_id: opening.intent_id.clone(),
            algo_id: live.algo_order_id.clone(),
            side: live.side.clone(),
            quantity: remaining_quantity,
            trigger_price: opening
                .plan
                .stop_price
                .ok_or("PROTECTION_SHRINK_ORIGINAL_STOP_PRICE_MISSING")?,
            trigger_basis: "mark".into(),
            verified_at: now(),
            source_digest: digest(&live)?,
        };
        {
            let (owner, account) = r.execution.store.scope();

            owner
                .confirm_protection_resize(
                    deadline(),
                    account.into(),
                    source_request,
                    new_protection,
                    hash,
                    recovered_venue_at,
                )
                .await
                .map_err(err)?;
        }
        return Ok(ProtectionShrinkReadback::Verified {
            original_intent_id: opening.intent_id.clone(),
            reduce_intent_id: reduction.intent_id.clone(),
            algo_id: live.algo_order_id.clone(),
            remaining_quantity: exact(remaining_quantity),
            no_second_post: true,
        });
    }
    if old_stop.quantity
        != remaining_quantity
            .checked_add(reduced_quantity)
            .ok_or("PROTECTION_SHRINK_QUANTITY_OVERFLOW")?
    {
        return Err("PROTECTION_SHRINK_ORIGINAL_VOLUME_MISMATCH".into());
    }
    super::reconcile::verified_live_protection(&opening, old_stop.quantity, &live)?;
    let request = AmendAlgoOrderRequest {
        instrument_id: opening.instrument_id.clone(),
        algo_order_id: old_stop.algo_id.clone(),
        // Distinct deterministic exchange request identity per affected
        // origin; retain the established single-origin wire identity.
        request_id: if multiple {
            hash.get(..32)
                .ok_or("PROTECTION_SHRINK_HASH_INVALID")?
                .to_owned()
        } else {
            reduction.client_order_id.clone()
        },
        new_size: exact(remaining_quantity),
        cancel_on_fail: false,
    };
    let timing = r
        .execution
        .clock
        .clock_evidence()
        .await
        .map_err(err)?
        .mutation_timing(5000)
        .map_err(err)?;
    let rate = r
        .execution
        .trade
        .admit_amend_algo_order(&request)
        .map_err(err)?;
    let _permit = r
        .mutation_capacity
        .try_acquire()
        .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
    let (owner, _) = r.execution.store.scope();
    let fresh = owner
        .begin_protection_resize(
            deadline(),
            account_key.clone(),
            source_request,
            hash.clone(),
        )
        .await
        .map_err(err)?;
    if !fresh {
        return Err("PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
    }
    let ack = r
        .execution
        .trade
        .amend_algo_order_after_admission(&request, &timing, &rate)
        .await
        .map_err(|_source| "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT")?;
    if !ack.top_level_success()
        || ack.data.len() != 1
        || ack.data[0].status_code != "0"
        || ack.data[0].algo_order_id != request.algo_order_id
        || ack.data[0].request_id != request.request_id
    {
        return Err("PROTECTION_SHRINK_ACK_UNVERIFIED_NO_RESUBMIT".into());
    }
    owner
        .acknowledge_protection_resize(deadline(), account_key, key, hash)
        .await
        .map_err(err)?;
    Ok(ProtectionShrinkReadback::AckSourcePending {
        original_intent_id: opening.intent_id.clone(),
        reduce_intent_id: Some(reduction.intent_id.clone()),
        algo_id: Some(old_stop.algo_id.clone()),
        remaining_quantity: exact(remaining_quantity),
        retry_amend: false,
    })
}

fn verified_lost_amend_effect(
    opening: &StoredIntent,
    quantity: Decimal,
    live: &okx_api::TradeAlgoOrderDetails,
    began_at: i64,
    reduced_at: i64,
    observed_at: i64,
) -> Result<i64, String> {
    let invalid = || "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT".to_owned();
    super::reconcile::verified_live_protection(opening, quantity, live).map_err(|_| invalid())?;
    let venue_at = live.update_time_ms.parse::<i64>().map_err(|_| invalid())?;
    if began_at <= 0
        || venue_at < began_at
        || venue_at < reduced_at
        || venue_at > observed_at
        || live.trade_mode != "cross"
        || live.order_type != "conditional"
        || live.stop_loss_order_price != "-1"
        || !live.take_profit_trigger_price.is_empty()
        || !live.close_fraction.is_empty()
        || !live.latest_order_id.is_empty()
        || !live.child_order_ids.is_empty()
        || !live.child_algo_ids.is_empty()
        || !matches!(live.trigger_time_ms.as_str(), "" | "0")
        || (!live.actual_size.is_empty() && dec(&live.actual_size).ok() != Some(Decimal::ZERO))
    {
        return Err(invalid());
    }
    Ok(venue_at)
}

async fn verify_sibling_stops(
    r: &AccountResources,
    siblings: &[(StoredIntent, okx_trade_execution::ProtectionReceipt)],
) -> Result<(), String> {
    for (sibling, stop) in siblings {
        let client = sibling
            .client_order_id
            .get(..31)
            .map(|cl| format!("s{cl}"))
            .ok_or("PROTECTION_SHRINK_CLIENT_ID_INVALID")?;
        let live = r
            .execution
            .trade
            .algo_order_by_client_id(&client)
            .await
            .map_err(err)?;
        if live.algo_order_id != stop.algo_id
            || super::reconcile::verified_live_protection(sibling, stop.quantity, &live).is_err()
        {
            return Err("PROTECTION_SHRINK_SIBLING_UNVERIFIED".into());
        }
    }
    Ok(())
}

fn canceled_stop_without_child(
    opening: &StoredIntent,
    old: &okx_trade_execution::ProtectionReceipt,
    live: &okx_api::TradeAlgoOrderDetails,
    reduce_at: i64,
) -> Result<i64, String> {
    super::reconcile::verified_protection_identity(opening, old.quantity, live)?;
    let at = live
        .update_time_ms
        .parse::<i64>()
        .map_err(|_| "PROTECTION_RETIREMENT_TIME_UNVERIFIED")?;
    if live.algo_order_id != old.algo_id
        || live.state != "canceled"
        || !matches!(live.failure_code.as_str(), "" | "0")
        || (!live.actual_size.is_empty() && dec(&live.actual_size).ok() != Some(Decimal::ZERO))
        || !live.latest_order_id.is_empty()
        || !live.child_order_ids.is_empty()
        || !live.child_algo_ids.is_empty()
        || !matches!(live.trigger_time_ms.as_str(), "" | "0")
        || at < reduce_at
    {
        return Err("PROTECTION_RETIREMENT_CANCELED_SOURCE_UNVERIFIED".into());
    }
    Ok(at)
}

async fn retire_exhausted_stop(
    r: &AccountResources,
    reduction: &StoredIntent,
    source_request: okx_trade_execution::ProtectionResizeRequest,
    source: okx_trade_execution::ProtectionResizeSource,
    live_peers: &[(String, String, String)],
) -> Result<ProtectionShrinkReadback, String> {
    let (owner, account) = r.execution.store.scope();
    let opening = &source.opening;
    let old = &source.old_stop;
    let client = opening
        .client_order_id
        .get(..31)
        .map(|cl| format!("s{cl}"))
        .ok_or("PROTECTION_SHRINK_CLIENT_ID_INVALID")?;
    let live = r
        .execution
        .trade
        .algo_order_by_client_id(&client)
        .await
        .map_err(err)?;
    if live.algo_order_id != old.algo_id {
        return Err("PROTECTION_SHRINK_STOP_ID_MISMATCH".into());
    }
    let pending = || ProtectionShrinkReadback::AckSourcePending {
        original_intent_id: opening.intent_id.clone(),
        reduce_intent_id: Some(reduction.intent_id.clone()),
        algo_id: Some(old.algo_id.clone()),
        remaining_quantity: "0".into(),
        retry_amend: false,
    };
    if let Some(prior) = source.prior.as_ref() {
        if prior.kind != "protection_shrink"
            || prior.request_hash != source.request_hash
            || !matches!(prior.result_ref.as_str(), "POSTING" | "ACK_SOURCE_PENDING")
        {
            return Err("PROTECTION_RETIREMENT_BEGIN_CONFLICT".into());
        }
        if live.state == "live" {
            super::reconcile::verified_live_protection(opening, old.quantity, &live)?;
            if source.verified.is_some() {
                return Err("PROTECTION_RETIREMENT_LIVE_AFTER_VERIFICATION".into());
            }
            if prior.result_ref == "POSTING" {
                return Err("PROTECTION_RETIREMENT_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
            }
            return Ok(pending());
        }
        let venue_at = canceled_stop_without_child(opening, old, &live, source_request.venue_at)?;
        let detail_at = now();
        let inventory = r
            .observer
            .pending_derivative_risk_algos()
            .await
            .map_err(err)?;
        let snapshot = r
            .observer
            .snapshot_after_held_until(deadline())
            .await
            .map_err(err)?;
        let position_at = jiff::Timestamp::from_str(&snapshot.source_received_at)
            .map_err(|_| "PROTECTION_CLEANUP_POSITION_TIME_INVALID")?
            .as_millisecond();
        let inventory_at = i64::try_from(inventory.received_at_ms)
            .map_err(|_| "PROTECTION_RETIREMENT_TIME_UNVERIFIED")?;
        if !inventory.complete_within_bound
            || inventory.scopes_checked != 16
            || inventory.rows != inventory.samples.len()
            || inventory
                .samples
                .iter()
                .any(|a| a.algo_order_id == old.algo_id || a.client_order_id == client)
            || live_peers.iter().any(|(instrument, algo, client)| {
                inventory
                    .samples
                    .iter()
                    .filter(|a| {
                        a.algo_order_id == *algo
                            && a.instrument_id == *instrument
                            && a.client_order_id == *client
                            && a.state == "live"
                    })
                    .count()
                    != 1
            })
            || snapshot.account_uid_fingerprint != r.configuration.account_key.verified_uid
            || super::reconcile::verified_intent_position_quantity(
                &reduction.plan.position_side,
                snapshot
                    .positions
                    .iter()
                    .filter(|p| p.instrument_id == reduction.instrument_id)
                    .map(|p| (p.position_side.as_str(), p.position.as_str())),
            )? != source_request.position_qty
        {
            return Err("PROTECTION_RETIREMENT_INVENTORY_UNVERIFIED".into());
        }
        let evidence = okx_trade_execution::ProtectionRetirementEvidence {
            original_intent_id: opening.intent_id.clone(),
            algo_id: old.algo_id.clone(),
            venue_updated_at_ms: venue_at,
            detail_observed_at_ms: detail_at,
            inventory_observed_at_ms: inventory_at,
            position_observed_at_ms: position_at,
            source_digest: digest(&(
                &live,
                &inventory,
                &snapshot.positions,
                &snapshot.account_uid_fingerprint,
            ))?,
        };
        owner
            .confirm_protection_retirement(
                deadline(),
                account.into(),
                source_request,
                evidence,
                source.request_hash.clone(),
            )
            .await
            .map_err(err)?;
        return Ok(ProtectionShrinkReadback::Retired {
            original_intent_id: opening.intent_id.clone(),
            reduce_intent_id: reduction.intent_id.clone(),
            algo_id: old.algo_id.clone(),
            remaining_quantity: "0".into(),
            no_second_post: true,
        });
    }
    if source.verified.is_some() || old.quantity != source.reduced_quantity {
        return Err("PROTECTION_RETIREMENT_ORIGINAL_VOLUME_MISMATCH".into());
    }
    super::reconcile::verified_live_protection(opening, old.quantity, &live)?;
    if !live.latest_order_id.is_empty()
        || !live.child_order_ids.is_empty()
        || !live.child_algo_ids.is_empty()
        || !matches!(live.trigger_time_ms.as_str(), "" | "0")
        || (!live.actual_size.is_empty() && dec(&live.actual_size).ok() != Some(Decimal::ZERO))
    {
        return Err("PROTECTION_RETIREMENT_CHILD_UNRESOLVED".into());
    }
    let request = okx_api::CancelAlgoOrderRequest {
        instrument_id: opening.instrument_id.clone(),
        algo_order_id: old.algo_id.clone(),
    };
    let timing = r
        .execution
        .clock
        .clock_evidence()
        .await
        .map_err(err)?
        .mutation_timing(5000)
        .map_err(err)?;
    let rate = r
        .execution
        .trade
        .admit_cancel_algo_order(&request)
        .map_err(err)?;
    let _permit = r
        .mutation_capacity
        .try_acquire()
        .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
    if !owner
        .begin_protection_resize(
            deadline(),
            account.into(),
            source_request,
            source.request_hash.clone(),
        )
        .await
        .map_err(err)?
    {
        return Err("PROTECTION_RETIREMENT_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
    }
    super::protection_cleanup::send_protection_cleanup_after_admission(
        &r.execution.trade,
        &request,
        &timing,
        &rate,
    )
    .await?;
    owner
        .acknowledge_protection_resize(
            deadline(),
            account.into(),
            source.operation_key.clone(),
            source.request_hash.clone(),
        )
        .await
        .map_err(err)?;
    Ok(pending())
}

#[cfg(test)]
mod result_tests {
    use super::*;

    #[test]
    fn protection_shrink_operation_dtos_preserve_both_ack_shapes_and_verified_wire() {
        let verified = ProtectionShrinkReadback::Verified {
            original_intent_id: "open-1".into(),
            reduce_intent_id: "reduce-2".into(),
            algo_id: "algo-3".into(),
            remaining_quantity: "0.25".into(),
            no_second_post: true,
        };
        assert_eq!(
            verified.into_wire().unwrap(),
            json!({
                "state":"verified",
                "original_intent_id":"open-1",
                "reduce_intent_id":"reduce-2",
                "algo_id":"algo-3",
                "remaining_quantity":"0.25",
                "no_second_post":true,
            })
        );

        let persisted_ack = ProtectionShrinkReadback::AckSourcePending {
            original_intent_id: "open-1".into(),
            reduce_intent_id: None,
            algo_id: None,
            remaining_quantity: "0.25".into(),
            retry_amend: false,
        };
        assert_eq!(
            persisted_ack.into_wire().unwrap(),
            json!({
                "state":"ack_source_pending",
                "original_intent_id":"open-1",
                "remaining_quantity":"0.25",
                "retry_amend":false,
            })
        );

        let fresh_ack = ProtectionShrinkReadback::AckSourcePending {
            original_intent_id: "open-1".into(),
            reduce_intent_id: Some("reduce-2".into()),
            algo_id: Some("algo-3".into()),
            remaining_quantity: "0.25".into(),
            retry_amend: false,
        };
        assert_eq!(
            fresh_ack.into_wire().unwrap(),
            json!({
                "state":"ack_source_pending",
                "original_intent_id":"open-1",
                "reduce_intent_id":"reduce-2",
                "algo_id":"algo-3",
                "remaining_quantity":"0.25",
                "retry_amend":false,
            })
        );
    }
}
