//! One bounded stop-size amendment after a source-verified partial Reduce.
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
    ) -> Result<ProtectionShrinkReadback, String> {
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
        let plan_hash = reduction.plan_hash.clone();
        let account_key = r.configuration.account_key.wire();
        let okx_trade_execution::ProtectionResizeSource {
            opening,
            old_stop,
            remaining_quantity,
            operation_key: key,
            prior,
            verified,
            siblings,
        } = {
            let (owner, account) = r.execution.store.scope();

            owner
                .protection_resize_source(
                    deadline(),
                    account.into(),
                    reduction.intent_id.clone(),
                    venue.order_id.clone(),
                    venue_filled,
                    update,
                    position_qty,
                )
                .await
                .map_err(err)?
        };
        // Every untouched original order must still carry its own exact
        // live stop. Never amend a sibling or infer protection from total size.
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
                || super::reconcile::verified_live_protection(&sibling, stop.quantity, &live)
                    .is_err()
            {
                return Err("PROTECTION_SHRINK_SIBLING_UNVERIFIED".into());
            }
        }
        let hash = digest(&(
            "protection-shrink/v1",
            &account_key,
            &opening.intent_id,
            &opening.plan_hash,
            &plan_hash,
            &reduction.intent_id,
            &reduction.client_order_id,
            &old_stop.algo_id,
            exact(remaining_quantity),
        ))?;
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
                || done.result_ref != "VERIFIED"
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
            if saved.result_ref != "ACK_SOURCE_PENDING" {
                return Err("PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
            }
            // The authenticated exchange response to the first POST is
            // durable, but a second independently signed GET is necessary.
            if super::reconcile::verified_live_protection(&opening, remaining_quantity, &live)
                .is_err()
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
            let verification = format!("{key}:verified");
            {
                let (owner, account) = r.execution.store.scope();

                owner
                    .confirm_protection_resize(
                        deadline(),
                        account.into(),
                        new_protection,
                        verification,
                        hash,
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
        if old_stop.quantity != remaining_quantity + venue_filled {
            return Err("PROTECTION_SHRINK_ORIGINAL_VOLUME_MISMATCH".into());
        }
        super::reconcile::verified_live_protection(&opening, old_stop.quantity, &live)?;
        let request = AmendAlgoOrderRequest {
            instrument_id: opening.instrument_id.clone(),
            algo_order_id: old_stop.algo_id.clone(),
            request_id: reduction.client_order_id.clone(),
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
        let operation_key = key.clone();
        let operation_hash = hash.clone();
        let fresh = r
            .execution
            .store
            .begin_operation(
                deadline(),
                crate::execution_store::OperationId::new(operation_key).map_err(err)?,
                operation_hash,
                "protection_shrink".into(),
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
        r.execution
            .store
            .operation_receipt(
                deadline(),
                crate::execution_store::OperationId::new(key).map_err(err)?,
                hash,
                "protection_shrink".into(),
                "ACK_SOURCE_PENDING".into(),
            )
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
