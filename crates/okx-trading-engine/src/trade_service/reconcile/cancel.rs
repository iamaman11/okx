//! Cancel an existing intent through its original durable operation and exchange admission.
use super::*;
use okx_api::CancelOrderRequest;

impl TradeService {
    pub(in crate::trade_service) async fn cancel(
        &self,
        r: &Arc<AccountResources>,
        key: &str,
        reference: &str,
        request: &TradeRequest,
    ) -> Result<TradeOutcome, String> {
        let capacity = r
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        let product = r
            .execution
            .store
            .lookup_product_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::Reference(reference.to_owned()),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
            .ok_or("INTENT_NOT_FOUND")?;
        let (intent_id, instrument_id, client_order_id, state) = match product {
            okx_trade_execution::TradeIntentReadback::Contract(i) => {
                (i.intent_id, i.instrument_id, i.client_order_id, i.state)
            }
            okx_trade_execution::TradeIntentReadback::CashSpot(i) => {
                (i.intent_id, i.instrument_id, i.client_order_id, i.state)
            }
            okx_trade_execution::TradeIntentReadback::CashSpotSale(i) => {
                (i.intent_id, i.instrument_id, i.client_order_id, i.state)
            }
        };
        let hash = digest(&(r.configuration.account_key.wire(), request))?;
        let op = key.to_owned();
        let h = hash.clone();
        let fresh = r
            .execution
            .store
            .begin_operation(
                deadline(),
                crate::execution_store::OperationId::new(op).map_err(err)?,
                h,
                "cancel".into(),
            )
            .await
            .map_err(err)?;
        if !fresh {
            // A durable Cancel replay is reconciliation, not a new cancel.
            // Share the existing Execute/Close/Replace replay lane; the
            // helper releases mutation capacity before protective cleanup.
            return self
                .replay_bound_intent(r, &intent_id, Some(capacity))
                .await;
        }
        if matches!(state, IntentState::Prepared | IntentState::Reserved) {
            let id = intent_id.clone();
            r.execution
                .store
                .reject_unsent(deadline(), id, "USER_CANCELLED_UNSENT".into())
                .await
                .map_err(err)?;
        } else if !state.terminal() {
            let timing = r
                .execution
                .clock
                .clock_evidence()
                .await
                .map_err(err)?
                .mutation_timing(5000)
                .map_err(err)?;
            let cancel = CancelOrderRequest {
                instrument_id: instrument_id.clone(),
                client_order_id: client_order_id.clone(),
            };
            let rate = r.execution.trade.admit_cancel_order(&cancel).map_err(err)?;
            // Cancels only the ordinary exact entry. Exchange-native protection is never canceled by this action.
            match r
                .execution
                .trade
                .cancel_order_after_admission(&cancel, &timing, &rate)
                .await
            {
                Ok(v) if v.top_level_success() && v.data.len() == 1 && v.data[0].accepted() => {}
                _ => return Ok(uncertain(&intent_id, "CANCEL_OUTCOME_UNKNOWN")),
            }
        }
        let op = key.to_owned();
        let h = hash;
        let result = intent_id.clone();
        r.execution
            .store
            .operation_receipt(
                deadline(),
                crate::execution_store::OperationId::new(op).map_err(err)?,
                h,
                "cancel".into(),
                result,
            )
            .await
            .map_err(err)?;
        // Cancel ACK is not a terminal financial proof. Reconciliation
        // must run after releasing the cancel mutation lease, so that its
        // independent protection cleanup/emergency owner can acquire it.
        drop(capacity);
        self.status_intent(r, &intent_id, None).await
    }

    // A later independent terminal read may arrive after an ambiguous ACK,
    // a still-live readback or a restart. Complete the original claim only;
    // a terminal observation without a prior claim creates no cancel record.
    pub(super) async fn confirm_safety_cancel_terminal<P>(
        r: &AccountResources,
        i: &StoredIntent<P>,
    ) -> Result<(), String> {
        let key = crate::execution_store::OperationId::new(format!(
            "safety_cancel_{}",
            i.client_order_id
        ))
        .map_err(err)?;
        let hash = digest(&(i.intent_id.clone(), "unprotected_entry_cancel"))?;
        let Some(prior) = r
            .execution
            .store
            .operation(deadline(), key.clone())
            .await
            .map_err(err)?
        else {
            return Ok(());
        };
        if prior.kind != "safety_cancel" || prior.request_hash != hash {
            return Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into());
        }
        match prior.result_ref.as_str() {
            "TERMINAL_VERIFIED" => Ok(()),
            "POSTING" => {
                r.execution
                    .store
                    .operation_receipt(
                        deadline(),
                        key,
                        hash,
                        "safety_cancel".into(),
                        "TERMINAL_VERIFIED".into(),
                    )
                    .await
                    .map_err(err)?;
                Ok(())
            }
            _ => Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into()),
        }
    }

    /// One durable cancellation claim for the unfilled part of an exact
    /// already verified entry, regardless of product. Only independently
    /// verified terminal order evidence can complete this operation.
    pub(super) async fn cancel_unprotected_entry_once<P>(
        &self,
        r: &AccountResources,
        i: &StoredIntent<P>,
        verify: impl FnOnce(&StoredIntent<P>, &okx_api::TradeOrderDetails) -> Result<Decimal, String>,
    ) -> Result<(okx_api::TradeOrderDetails, Decimal), String> {
        let permit = r
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        let key = crate::execution_store::OperationId::new(format!(
            "safety_cancel_{}",
            i.client_order_id
        ))
        .map_err(err)?;
        let hash = digest(&(i.intent_id.clone(), "unprotected_entry_cancel"))?;
        if let Some(prior) = r
            .execution
            .store
            .operation(deadline(), key.clone())
            .await
            .map_err(err)?
        {
            if prior.kind != "safety_cancel" || prior.request_hash != hash {
                return Err("SAFETY_CANCEL_RECEIPT_CONFLICT".into());
            }
            return Err("SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
        }
        let request = CancelOrderRequest {
            instrument_id: i.instrument_id.clone(),
            client_order_id: i.client_order_id.clone(),
        };
        // LOCAL no-send admission precedes the durable possible-POST
        // claim. A timeout AFTER BEGIN must never authorize a retry.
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
            .admit_cancel_order(&request)
            .map_err(err)?;
        let fresh = r
            .execution
            .store
            .begin_operation(
                deadline(),
                key.clone(),
                hash.clone(),
                "safety_cancel".into(),
            )
            .await
            .map_err(err)?;
        if !fresh {
            return Err("SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT".into());
        }
        let response = r
            .execution
            .trade
            .cancel_order_after_admission(&request, &timing, &rate)
            .await
            .map_err(|_| "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT")?;
        if !response.top_level_success() || response.data.len() != 1 || !response.data[0].accepted()
        {
            return Err("SAFETY_CANCEL_NOT_CONFIRMED_NO_RESUBMIT".into());
        }
        let read = r
            .execution
            .trade
            .order_by_client_id(&i.instrument_id, &i.client_order_id)
            .await
            .map_err(err)?;
        let filled = verify(i, &read)?;
        if !matches!(read.state.as_str(), "filled" | "canceled" | "mmp_canceled") {
            return Err("SAFETY_CANCEL_READBACK_PENDING_NO_RESUBMIT".into());
        }
        r.execution
            .store
            .operation_receipt(
                deadline(),
                key,
                hash,
                "safety_cancel".into(),
                "TERMINAL_VERIFIED".into(),
            )
            .await
            .map_err(err)?;
        drop(permit);
        Ok((read, filled))
    }
}
