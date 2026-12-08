//! Close only the verified remaining lots belonging to the original intent.
use super::*;

impl TradeService {
    pub(in crate::trade_service) async fn close(
        &self,
        r: &Arc<AccountResources>,
        key: &str,
        reference: &str,
        expires: u64,
        governance: Option<&CentralGovernanceSnapshot>,
        activation: Option<(
            okx_trade_execution::account_worker::StrategyCloseOrigin,
            okx_ipc_contracts::trading::StrategyExecutionPolicy,
        )>,
    ) -> Result<TradeOutcome, String> {
        if activation
            .as_ref()
            .is_some_and(|(_, policy)| !policy.valid() || expires != policy.expires_in_ms)
        {
            return Err("STRATEGY_EXECUTION_POLICY_INVALID".into());
        }
        let public = TradeRequest::Close {
            idempotency_key: key.into(),
            reference: reference.into(),
            expires_in_ms: expires,
        };
        let bound_hash = digest(&(r.configuration.account_key.wire(), &public))?;
        let k = key.to_owned();
        if let Some(prior) = r
            .execution
            .store
            .lookup_intent(
                deadline(),
                crate::execution_store::IntentLookup::new(
                    okx_trade_execution::TradeIntentLookup::IdempotencyKey(k),
                )
                .map_err(err)?,
            )
            .await
            .map_err(err)?
        {
            if prior.request_hash != bound_hash {
                return Err("IDEMPOTENCY_CONFLICT".into());
            }
            return self
                .replay_bound_intent(r, &prior.intent_id, r.mutation_capacity.try_acquire().ok())
                .await;
        }
        let original = self.find_intent(r, reference).await?;
        if activation.as_ref().is_some_and(|(origin, _)| {
            origin.claim.instance_id != original.plan.strategy_instance
                || origin.original_intent_id != original.intent_id
        }) {
            return Err("STRATEGY_OWNER_MISMATCH".into());
        }
        let instrument = original.instrument_id.clone();
        let lots = r
            .execution
            .store
            .active_lots(deadline(), instrument)
            .await
            .map_err(err)?;
        let mine = lots
            .iter()
            .filter(|l| l.intent_id.as_deref() == Some(&original.intent_id))
            .collect::<Vec<_>>();
        let (side, quantity) = verified_close_lot_exposure(
            mine.iter()
                .map(|lot| (lot.side.as_str(), lot.remaining_qty)),
        )?;
        let command = TradeRequest::Execute {
            idempotency_key: key.into(),
            operation: TradeOperation::Close,
            strategy_instance: original.plan.strategy_instance,
            instrument: original.instrument_id,
            side,
            sizing: Sizing::Contracts {
                contracts: exact(quantity),
            },
            order: OrderConstraints {
                order_type: activation
                    .as_ref()
                    .map_or("ioc", |(_, policy)| policy.exit_order_type())
                    .into(),
                limit_price: None,
                reference: None,
                max_entry_usd: None,
                max_slippage_bps: activation
                    .as_ref()
                    .map_or(10, |(_, policy)| policy.exit_slippage_bps),
            },
            protection: None,
            expires_in_ms: expires,
        };
        let strategy =
            activation.map(
                |(origin, _)| crate::trade_service::execute::StrategyDispatch {
                    revision: origin.claim.activation_revision,
                    definition_version: origin.claim.expected_version.clone(),
                    opening_claim: None,
                    close_origin: Some(origin),
                },
            );
        self.execute_inner(r, &command, governance, Some(bound_hash), strategy, None)
            .await
    }
}
