//! Replace an intent through the existing guarded execution path.
use super::*;

impl TradeService {
    pub(in crate::trade_service) async fn replace(
        &self,
        r: &Arc<AccountResources>,
        request: &TradeRequest,
        governance: Option<&CentralGovernanceSnapshot>,
    ) -> Result<TradeOutcome, String> {
        let TradeRequest::Execute {
            idempotency_key,
            order,
            instrument,
            strategy_instance,
            side,
            expires_in_ms,
            ..
        } = request
        else {
            return Err("EXECUTE_REQUIRED".into());
        };
        let begun = Instant::now();
        let hash = digest(&(r.configuration.account_key.wire(), request))?;
        // Use the same account mutation fence as Execute while binding
        // the key. A competing Execute cannot prepare an intent between
        // this lookup and the durable Replace request receipt.
        let capacity = r.mutation_capacity.try_acquire().ok();
        let key = idempotency_key.clone();
        if let Some(old) = r
            .execution
            .store
            .lookup_product_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::IdempotencyKey(key),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
        {
            let okx_trade_execution::TradeIntentReadback::Contract(old) = old else {
                return Err("IDEMPOTENCY_CONFLICT".into());
            };
            if old.request_hash != hash {
                return Err("IDEMPOTENCY_CONFLICT".into());
            }
            return self.replay_bound_intent(r, &old.intent_id, capacity).await;
        }
        let binding_capacity = capacity.ok_or("ACCOUNT_MUTATION_BUSY")?;
        let reference = order
            .reference
            .as_ref()
            .ok_or("REPLACE_REFERENCE_REQUIRED")?;
        let target = self.find_intent(r, reference).await?;
        // Replace creates a new entry after cancellation. A reduction/close
        // is not an entry and must never be canceled or converted into new risk.
        if !target.risk_increase {
            return Err("REPLACE_REQUIRES_ENTRY_INTENT".into());
        }
        if target.instrument_id != *instrument
            || target.plan.strategy_instance != *strategy_instance
            || target.plan.position_side
                != if *side == PositionSide::Long {
                    "long"
                } else {
                    "short"
                }
        {
            return Err("REPLACE_SCOPE_MISMATCH".into());
        }
        // Bind the public Replace key to the full request and exact target
        // before any cancel can reach the venue. The existing intent key
        // alone is insufficient: the replacement intent may not yet exist
        // when a cancel ACK is lost. Identical retries retain the original
        // cancel key; changed requests cannot create another cancel claim.
        let binding = format!("replace-request:{}", digest(idempotency_key)?);
        r.execution
            .store
            .operation_receipt(
                deadline(),
                crate::execution_store::OperationId::new(binding).map_err(err)?,
                hash.clone(),
                "replace_request".into(),
                target.intent_id.clone(),
            )
            .await
            .map_err(err)?;
        drop(binding_capacity); // Cancel acquires its own original mutation lease.
        let cancel_key = format!("replace_cancel_{}", &hash[..40]);
        let cancel = TradeRequest::Cancel {
            idempotency_key: cancel_key.clone(),
            reference: reference.clone(),
        };
        let _ = self.cancel(r, &cancel_key, reference, &cancel).await?;
        let after = self.find_intent(r, &target.intent_id).await?;
        if !matches!(after.state, IntentState::Cancelled | IntentState::Rejected) {
            return Ok(uncertain(&after.intent_id, "REPLACE_CANCEL_NOT_TERMINAL"));
        }
        // A timeout, not-found reply or incomplete venue order is UNKNOWN,
        // never evidence of a zero-fill cancel. No second POST on that path.
        let old_order = match r
            .execution
            .trade
            .order_by_client_id(&target.instrument_id, &target.client_order_id)
            .await
        {
            Ok(order) => order,
            Err(_) => {
                return Ok(uncertain(
                    &after.intent_id,
                    "REPLACE_ORDER_READBACK_UNKNOWN_NO_POST",
                ));
            }
        };
        verify_empty_canceled_order_for_replace(&after, &old_order)?;
        verify_real_short_order_terms(r.configuration.account_key.environment, &after, &old_order)?;
        let remaining = expires_in_ms.saturating_sub(begun.elapsed().as_millis() as u64);
        if remaining == 0 {
            return Err("COMMAND_EXPIRED".into());
        }
        let mut replacement = request.clone();
        if let TradeRequest::Execute {
            operation,
            expires_in_ms,
            order,
            ..
        } = &mut replacement
        {
            *operation = TradeOperation::Open;
            *expires_in_ms = remaining;
            order.reference = None;
        }
        self.execute_bound(r, &replacement, governance, Some(hash))
            .await
    }
}
