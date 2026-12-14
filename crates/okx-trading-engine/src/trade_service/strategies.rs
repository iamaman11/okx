use super::strategy_signal::{self, StrategyDecision};
use super::*;
use okx_ipc_contracts::trading::{
    CapitalDirection, StrategyExecutionConfiguration, StrategyExecutionParameters,
    StrategyExecutionPolicy,
};
use okx_trade_execution::account_worker::{
    StrategyCloseOrigin, StrategyDecisionClaimCommand, StrategyDecisionCompletion,
    StrategyDecisionCompletionCommand, StrategyOpenOrigin,
};
#[cfg(test)]
#[path = "strategy_contract_tests.rs"]
mod strategy_contract_tests;

const MAX_STRATEGY_OBSERVATIONS: usize = 2_048;
const STRATEGY_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(60);

// The SQL owner reports the durable status, while the Engine adds only its
// bounded, non-authoritative runtime observation at the response boundary.
#[derive(serde::Serialize)]
struct StrategyStatusResponse {
    #[serde(flatten)]
    owner: okx_trade_execution::StrategyStatusResult,
    runtime_observation: StrategyRuntimeObservation,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution_policy: Option<StrategyExecutionPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution_policy_error: Option<&'static str>,
}

#[derive(serde::Serialize)]
struct StrategyListResponse {
    instances: Vec<StrategyInstance>,
}

/// A durable SQL mutation is already complete at this point. The Engine adds
/// only the existing bound configuration receipts for public readback.
#[derive(serde::Serialize)]
struct StrategyMutationResponse {
    account: String,
    instance: StrategyInstance,
    #[serde(skip_serializing_if = "Option::is_none")]
    configuration_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activation_receipt: Option<StrategyActivationReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    configuration_restore_receipt: Option<StrategyConfigurationRestoreReceipt>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum StrategyResultBody {
    Status(Box<CompletedTradeReadback<StrategyStatusResponse>>),
    List(Box<CompletedTradeReadback<StrategyListResponse>>),
    Capital(Box<CompletedTradeReadback<okx_trade_execution::CapitalAssignmentResult>>),
    Mutation(Box<CompletedTradeReadback<StrategyMutationResponse>>),
}

#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct StrategyResult(StrategyResultBody);

impl StrategyResult {
    pub(crate) fn quality(&self) -> okx_ipc_contracts::DataQuality {
        use okx_ipc_contracts::DataQuality;
        let partial = match &self.0 {
            StrategyResultBody::Status(report) => {
                report.data.owner.positions_partial
                    || report.data.execution_policy_error.is_some()
                    || !report.data.owner.risk.nav_complete
                    || report.data.owner.nav.iter().any(|window| {
                        window.coverage != "COMPLETE"
                            && !(window.scope_id == "strategy:manual"
                                && window.coverage == "NOT_APPLICABLE")
                    })
                    || matches!(
                        &report.data.runtime_observation,
                        StrategyRuntimeObservation::Missing(_)
                    )
            }
            StrategyResultBody::Capital(report) => {
                report.data.capital.is_none() || report.data.capital_coverage != "COMPLETE"
            }
            StrategyResultBody::List(_) | StrategyResultBody::Mutation(_) => false,
        };
        if partial {
            DataQuality::Degraded
        } else {
            DataQuality::Fresh
        }
    }
}

#[derive(serde::Serialize)]
struct StrategyActivationReceipt {
    operation_id: String,
    committed_at: i64,
    confirmed_revision: i64,
    configuration_digest: String,
}

#[derive(serde::Serialize)]
struct StrategyConfigurationRestoreReceipt {
    operation_id: String,
    committed_at: i64,
    source_revision: u64,
}

#[cfg(test)]
mod strategy_response_wire_tests {
    use super::*;

    fn instance(instance_id: &str) -> StrategyInstance {
        StrategyInstance {
            instance_id: instance_id.into(),
            definition_id: "no_trade".into(),
            definition_version: "1".into(),
            parameters: "{}".into(),
            enabled: false,
            policy_revision: 3,
            budget: Decimal::ONE,
            last_decision_key: None,
        }
    }

    #[test]
    fn list_reply_keeps_exact_instances_only_shape() {
        let instances = vec![instance("instance-1")];
        let wire = serde_json::to_value(StrategyListResponse {
            instances: instances.clone(),
        })
        .unwrap();
        assert_eq!(wire, serde_json::json!({"instances":instances}));
    }

    #[test]
    fn mutation_reply_omits_non_applicable_receipts_instead_of_emitting_null() {
        let manual = instance("manual");
        let wire = serde_json::to_value(StrategyMutationResponse {
            account: "acct".into(),
            instance: manual.clone(),
            configuration_digest: None,
            activation_receipt: None,
            configuration_restore_receipt: None,
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"account":"acct","instance":manual})
        );
    }

    #[test]
    fn mutation_reply_preserves_exact_start_and_restore_receipt_shapes() {
        let started = instance("instance-1");
        let start = serde_json::to_value(StrategyMutationResponse {
            account: "acct".into(),
            instance: started.clone(),
            configuration_digest: Some("sha".into()),
            activation_receipt: Some(StrategyActivationReceipt {
                operation_id: "start-1".into(),
                committed_at: 7,
                confirmed_revision: 2,
                configuration_digest: "sha".into(),
            }),
            configuration_restore_receipt: None,
        })
        .unwrap();
        assert_eq!(
            start,
            serde_json::json!({
                "account":"acct", "instance":started,
                "configuration_digest":"sha",
                "activation_receipt":{
                    "operation_id":"start-1", "committed_at":7,
                    "confirmed_revision":2, "configuration_digest":"sha"
                }
            })
        );

        let restored = instance("instance-1");
        let restore = serde_json::to_value(StrategyMutationResponse {
            account: "acct".into(),
            instance: restored.clone(),
            configuration_digest: Some("sha".into()),
            activation_receipt: None,
            configuration_restore_receipt: Some(StrategyConfigurationRestoreReceipt {
                operation_id: "restore-1".into(),
                committed_at: 8,
                source_revision: 1,
            }),
        })
        .unwrap();
        assert_eq!(
            restore,
            serde_json::json!({
                "account":"acct", "instance":restored,
                "configuration_digest":"sha",
                "configuration_restore_receipt":{
                    "operation_id":"restore-1", "committed_at":8,
                    "source_revision":1
                }
            })
        );
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum StrategyRuntimeObservation {
    Missing(MissingRuntimeObservation),
    Observed(ObservedRuntimeObservation),
}

#[derive(serde::Serialize)]
struct MissingRuntimeObservation {
    state: &'static str,
    history: &'static str,
    durable: bool,
    financial_effect: &'static str,
}

#[derive(serde::Serialize)]
struct ObservedRuntimeObservation {
    state: &'static str,
    history: &'static str,
    durable: bool,
    financial_effect: &'static str,
    policy_revision: i64,
    last_attempt_ms: i64,
    last_success_ms: Option<i64>,
    last_failure_ms: Option<i64>,
    last_failure_reason: Option<String>,
    last_failure_kind: Option<StrategyFailureKind>,
}

fn safe_strategy_reason(reason: &str) -> String {
    if reason.len() <= 80
        && !reason.is_empty()
        && reason
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        reason.to_owned()
    } else {
        "STRATEGY_TURN_FAILED".into()
    }
}

impl TradeService {
    async fn strategy_runtime_observation(
        &self,
        account: &str,
        instance: &str,
    ) -> StrategyRuntimeObservation {
        let observations = self.strategy_observations.lock().await;
        let Some(value) = observations.get(&(account.to_owned(), instance.to_owned())) else {
            return StrategyRuntimeObservation::Missing(MissingRuntimeObservation {
                state: "NOT_OBSERVED",
                history: "UNKNOWN",
                durable: false,
                financial_effect: "NOT_EVALUATED",
            });
        };
        StrategyRuntimeObservation::Observed(ObservedRuntimeObservation {
            state: if value.last_turn_ok {
                "TURN_RETURNED_OK"
            } else {
                "TURN_RETURNED_ERROR"
            },
            history: "UNKNOWN",
            durable: false,
            financial_effect: "NOT_EVALUATED",
            policy_revision: value.policy_revision,
            last_attempt_ms: value.last_attempt_ms,
            last_success_ms: value.last_success_ms,
            last_failure_ms: value.last_failure_ms,
            last_failure_reason: value.last_failure_reason.clone(),
            last_failure_kind: value.last_failure_kind,
        })
    }

    async fn record_strategy_turn(
        &self,
        account: &str,
        instance: &str,
        policy_revision: i64,
        failure: Option<&StrategyTurnFailure>,
    ) {
        let observed_at = now();
        let observed_instant = Instant::now();
        let reason = failure.map(|failure| safe_strategy_reason(&failure.reason));
        let kind = failure.map(|failure| failure.kind);
        let mut observations = self.strategy_observations.lock().await;
        let key = (account.to_owned(), instance.to_owned());
        if observations.len() >= MAX_STRATEGY_OBSERVATIONS && !observations.contains_key(&key) {
            observations.clear();
        }
        let value = observations.entry(key).or_insert(StrategyTurnObservation {
            policy_revision,
            last_attempt_ms: observed_at,
            last_success_ms: None,
            last_turn_ok: false,
            last_failure_reason: None,
            last_failure_kind: None,
            last_failure_ms: None,
            next_log_at: observed_instant,
        });
        let report = reason.as_ref().is_some_and(|current| {
            value.last_turn_ok
                || value.last_failure_reason.as_ref() != Some(current)
                || value.last_failure_kind != kind
                || observed_instant >= value.next_log_at
        });
        value.last_attempt_ms = observed_at;
        value.policy_revision = policy_revision;
        value.last_turn_ok = reason.is_none();
        if let Some(current) = reason.as_ref() {
            value.last_failure_reason = Some(current.clone());
            value.last_failure_kind = kind;
            value.last_failure_ms = Some(observed_at);
            if report {
                value.next_log_at = observed_instant + STRATEGY_ERROR_LOG_INTERVAL;
            }
        } else {
            value.last_success_ms = Some(observed_at);
        }
        drop(observations);
        if report {
            tracing::warn!(
                account,
                instance,
                policy_revision,
                reason = %reason.unwrap_or_default(),
                failure_kind = ?kind,
                "live strategy turn failed"
            );
        }
    }

    #[cfg(test)]
    pub(crate) async fn strategies(
        &self,
        account: &str,
        request: &StrategyRequest,
        supplied: Option<&CentralGovernanceSnapshot>,
    ) -> Result<Value, String> {
        let result = self.strategy_result(account, request, supplied).await?;
        serde_json::to_value(result).map_err(err)
    }

    pub(crate) async fn strategy_result(
        &self,
        account: &str,
        request: &StrategyRequest,
        supplied: Option<&CentralGovernanceSnapshot>,
    ) -> Result<StrategyResult, String> {
        if !request.valid() {
            return Err("INVALID_STRATEGY_REQUEST".into());
        }
        let r = self.resources(account).await?;
        let account_key = r.configuration.account_key.wire();
        if matches!(
            request,
            StrategyRequest::List {} | StrategyRequest::Status { .. }
        ) {
            return match request {
                StrategyRequest::Status { instance_id } => {
                    let instance_id = instance_id.clone();
                    let status = r
                        .execution
                        .store
                        .strategy_status(deadline(), instance_id.clone(), now())
                        .await
                        .map_err(err)?;
                    let (execution_policy, execution_policy_error) = if instance_id == "manual" {
                        (None, None)
                    } else {
                        match serde_json::from_str::<StrategyExecutionConfiguration>(
                            &status.instance.parameters,
                        ) {
                            Ok(config) if config.valid_for(&status.instance.definition_id) => {
                                (Some(config.parameters.policy()), None)
                            }
                            Ok(_) => (None, Some("STRATEGY_CONFIGURATION_INVALID")),
                            Err(_) => (None, Some("STRATEGY_CONFIGURATION_CORRUPT")),
                        }
                    };
                    let report = StrategyStatusResponse {
                        execution_policy,
                        execution_policy_error,
                        owner: status,
                        runtime_observation: self
                            .strategy_runtime_observation(&account_key, &instance_id)
                            .await,
                    };
                    Ok(StrategyResult(StrategyResultBody::Status(Box::new(
                        completed_readback(report),
                    ))))
                }
                _ => {
                    let report = StrategyListResponse {
                        instances: r
                            .execution
                            .store
                            .strategy_instances(deadline())
                            .await
                            .map_err(err)?,
                    };
                    Ok(StrategyResult(StrategyResultBody::List(Box::new(
                        completed_readback(report),
                    ))))
                }
            };
        }

        let _capacity = r
            .mutation_capacity
            .try_acquire()
            .map_err(|_| "ACCOUNT_MUTATION_BUSY")?;
        let (state, control) = self.authority(&r, supplied, deadline()).await?;
        let campaign_limit_usd = state.state.campaign_loss_limit_usd.clone();
        let request_hash = digest(&(r.configuration.account_key.wire(), request))?;
        if let StrategyRequest::CapitalAssign {
            idempotency_key,
            instance_id,
            direction,
            amount_usd,
            expected_authority_revision,
        } = request
        {
            let revision = i64::try_from(*expected_authority_revision)
                .map_err(|_| "CAPITAL_AUTHORITY_REVISION_INVALID")?;
            if i64::try_from(state.state.revision).ok() != Some(revision) {
                return Err("CAPITAL_AUTHORITY_REVISION_MISMATCH".into());
            }
            if *direction == CapitalDirection::Assign && !control.access_enabled() {
                return Err("ACCOUNT_NEW_RISK_PAUSED".into());
            }
            let amount = Decimal::from_str(amount_usd).map_err(|_| "INVALID_CAPITAL_AMOUNT")?;
            let delta = if *direction == CapitalDirection::Assign {
                amount
            } else {
                Decimal::ZERO
                    .checked_sub(amount)
                    .ok_or("INVALID_CAPITAL_AMOUNT")?
            };
            let verified_authority_receipt = digest(&state)?;
            let account_key = r.configuration.account_key.wire();
            let idempotency_key = idempotency_key.clone();
            let instance_id = instance_id.clone();
            let operation_hash = request_hash.clone();
            let observed_at = now();
            let result = r
                .execution
                .store
                .assign_capital(
                    deadline(),
                    okx_trade_execution::CapitalAssignmentCommand {
                        account_key,
                        operation_id: idempotency_key,
                        request_hash: operation_hash,
                        instance_id,
                        delta_usd: delta,
                        authority_revision: revision,
                        authority_receipt: verified_authority_receipt,
                        time: observed_at,
                    },
                )
                .await
                .map_err(err)?;
            return Ok(StrategyResult(StrategyResultBody::Capital(Box::new(
                completed_readback(result),
            ))));
        }
        let body = request.clone();
        let result = async {
            let operation = match &body {
                StrategyRequest::Create {
                    idempotency_key, ..
                }
                | StrategyRequest::Update {
                    idempotency_key, ..
                }
                | StrategyRequest::Start {
                    idempotency_key, ..
                }
                | StrategyRequest::Stop {
                    idempotency_key, ..
                }
                | StrategyRequest::RestoreConfiguration {
                    idempotency_key, ..
                } => idempotency_key,
                _ => {
                    return Err(okx_trade_execution::StoreError::Invalid(
                        "STRATEGY_MUTATION_REQUIRED",
                    ));
                }
            };
            if let Some(old) = r
                .execution
                .store
                .operation(
                    deadline(),
                    crate::execution_store::OperationId::new(operation.clone())?,
                )
                .await?
            {
                if old.request_hash != request_hash {
                    return Err(okx_trade_execution::StoreError::Invalid(
                        "IDEMPOTENCY_CONFLICT",
                    ));
                }
                return Ok(old);
            }
            let instances = r.execution.store.strategy_instances(deadline()).await?;
            let (operation, action, instance, expected) = match &body {
                StrategyRequest::Create {
                    idempotency_key,
                    instance_id,
                    definition_id,
                    version,
                    parameters,
                    instruments,
                    timeframe_ms,
                    budget_usd,
                } => {
                    if !strategy_signal::supports_definition(definition_id) {
                        return Err(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_DEFINITION_UNSUPPORTED",
                        ));
                    }
                    let config = StrategyExecutionConfiguration {
                        parameters: StrategyExecutionParameters::parse(parameters).ok_or(
                            okx_trade_execution::StoreError::Invalid("STRATEGY_PARAMETERS_INVALID"),
                        )?,
                        instruments: instruments.clone(),
                        timeframe_ms: *timeframe_ms,
                    };
                    if !config.valid_for(definition_id) || *version != 1 {
                        return Err(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_CONFIGURATION_INVALID",
                        ));
                    }
                    let parameters = serde_json::to_string(&config).map_err(|_| {
                        okx_trade_execution::StoreError::Invalid("STRATEGY_CONFIGURATION_INVALID")
                    })?;
                    let instance = StrategyInstance {
                        instance_id: instance_id.clone(),
                        definition_id: definition_id.clone(),
                        definition_version: version.to_string(),
                        parameters,
                        enabled: false,
                        policy_revision: 1,
                        budget: Decimal::from_str(budget_usd).map_err(|_| {
                            okx_trade_execution::StoreError::Invalid("INVALID_BUDGET")
                        })?,
                        last_decision_key: None,
                    };
                    (idempotency_key.clone(), "create", instance, None)
                }
                StrategyRequest::Update {
                    idempotency_key,
                    instance_id,
                    expected_revision,
                    parameters,
                    budget_usd,
                    instruments,
                    timeframe_ms,
                } => {
                    let mut i = instances
                        .iter()
                        .find(|i| &i.instance_id == instance_id)
                        .cloned()
                        .ok_or(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_INSTANCE_NOT_FOUND",
                        ))?;
                    let mut config: StrategyExecutionConfiguration =
                        serde_json::from_str(&i.parameters).map_err(|_| {
                            okx_trade_execution::StoreError::Invalid(
                                "STRATEGY_CONFIGURATION_CORRUPT",
                            )
                        })?;
                    let updated = StrategyExecutionParameters::parse(parameters).ok_or(
                        okx_trade_execution::StoreError::Invalid("STRATEGY_PARAMETERS_INVALID"),
                    )?;
                    if config.parameters.explicit_policy() && !updated.explicit_policy() {
                        return Err(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_EXECUTION_POLICY_REQUIRED",
                        ));
                    }
                    config.parameters = updated;
                    if let Some(instruments) = instruments {
                        config.instruments.clone_from(instruments);
                    }
                    if let Some(timeframe_ms) = timeframe_ms {
                        config.timeframe_ms = *timeframe_ms;
                    }
                    if !config.valid_for(&i.definition_id) {
                        return Err(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_CONFIGURATION_INVALID",
                        ));
                    }
                    i.parameters = serde_json::to_string(&config).map_err(|_| {
                        okx_trade_execution::StoreError::Invalid("STRATEGY_CONFIGURATION_INVALID")
                    })?;
                    i.budget = Decimal::from_str(budget_usd)
                        .map_err(|_| okx_trade_execution::StoreError::Invalid("INVALID_BUDGET"))?;
                    let expected = i64::try_from(*expected_revision).map_err(|_| {
                        okx_trade_execution::StoreError::Invalid("INSTANCE_REVISION_CONFLICT")
                    })?;
                    i.policy_revision =
                        expected
                            .checked_add(1)
                            .ok_or(okx_trade_execution::StoreError::Invalid(
                                "INSTANCE_REVISION_OVERFLOW",
                            ))?;
                    (idempotency_key.clone(), "update", i, Some(expected))
                }
                StrategyRequest::RestoreConfiguration {
                    idempotency_key,
                    instance_id,
                    expected_revision,
                    source_revision,
                } => {
                    use okx_trade_execution::StoreError;
                    let expected = i64::try_from(*expected_revision)
                        .map_err(|_| StoreError::Invalid("INSTANCE_REVISION_CONFLICT"))?;
                    let source = i64::try_from(*source_revision)
                        .map_err(|_| StoreError::Invalid("STRATEGY_RESTORE_REVISION_INVALID"))?;
                    let (owner, account) = r.execution.store.scope();
                    let mut archived = owner
                        .strategy_configuration_at_revision(
                            deadline(),
                            account.to_owned(),
                            instance_id.clone(),
                            source,
                        )
                        .await?;
                    if !strategy_signal::supports_definition(&archived.definition_id) {
                        return Err(StoreError::Invalid("STRATEGY_DEFINITION_UNSUPPORTED"));
                    }
                    let config: StrategyExecutionConfiguration =
                        serde_json::from_str(&archived.parameters)
                            .map_err(|_| StoreError::Invalid("STRATEGY_CONFIGURATION_CORRUPT"))?;
                    if !config.valid_for(&archived.definition_id) {
                        return Err(StoreError::Invalid("STRATEGY_CONFIGURATION_INVALID"));
                    }
                    archived.policy_revision = expected
                        .checked_add(1)
                        .ok_or(StoreError::Invalid("INSTANCE_REVISION_OVERFLOW"))?;
                    (
                        idempotency_key.clone(),
                        "restore_configuration",
                        archived,
                        Some(expected),
                    )
                }
                StrategyRequest::Start {
                    idempotency_key,
                    instance_id,
                    ..
                }
                | StrategyRequest::Stop {
                    idempotency_key,
                    instance_id,
                } => {
                    let mut i = instances
                        .iter()
                        .find(|i| &i.instance_id == instance_id)
                        .cloned()
                        .ok_or(okx_trade_execution::StoreError::Invalid(
                            "STRATEGY_INSTANCE_NOT_FOUND",
                        ))?;
                    let expected = match &body {
                        StrategyRequest::Start {
                            expected_revision, ..
                        } => {
                            if !strategy_signal::supports_definition(&i.definition_id) {
                                return Err(okx_trade_execution::StoreError::Invalid(
                                    "STRATEGY_DEFINITION_UNSUPPORTED",
                                ));
                            }
                            let config = serde_json::from_str::<StrategyExecutionConfiguration>(
                                &i.parameters,
                            )
                            .map_err(|_| {
                                okx_trade_execution::StoreError::Invalid(
                                    "STRATEGY_CONFIGURATION_CORRUPT",
                                )
                            })?;
                            if !config.valid_for(&i.definition_id) {
                                return Err(okx_trade_execution::StoreError::Invalid(
                                    "STRATEGY_CONFIGURATION_INVALID",
                                ));
                            }
                            i64::try_from(*expected_revision).map_err(|_| {
                                okx_trade_execution::StoreError::Invalid(
                                    "INSTANCE_REVISION_CONFLICT",
                                )
                            })?
                        }
                        _ => i.policy_revision,
                    };
                    i.policy_revision =
                        expected
                            .checked_add(1)
                            .ok_or(okx_trade_execution::StoreError::Invalid(
                                "INSTANCE_REVISION_OVERFLOW",
                            ))?;
                    i.enabled = matches!(&body, StrategyRequest::Start { .. });
                    (
                        idempotency_key.clone(),
                        if i.enabled { "start" } else { "stop" },
                        i,
                        Some(expected),
                    )
                }
                _ => {
                    return Err(okx_trade_execution::StoreError::Invalid(
                        "STRATEGY_MUTATION_REQUIRED",
                    ));
                }
            };
            if action == "start" && !control.access_enabled() {
                return Err(okx_trade_execution::StoreError::Invalid(
                    "ACCOUNT_NEW_RISK_PAUSED",
                ));
            }
            // Strategy budget is a per-decision maximum modeled loss in USD, NOT a
            // notional allocation and NOT a central reservation. Only actual plans
            // reserve aggregate campaign capacity through RiskBook CAS.
            if action != "stop" {
                let ceiling = Decimal::from_str(&campaign_limit_usd).map_err(|_| {
                    okx_trade_execution::StoreError::Invalid("INVALID_CAMPAIGN_BUDGET")
                })?;
                validate_strategy_risk_budget_usd(instance.budget, ceiling)?;
            }
            let confirmed_configuration_digest = match &body {
                StrategyRequest::Start {
                    configuration_digest,
                    ..
                } => Some(configuration_digest.clone()),
                _ => None,
            };
            let restore_revision = match &body {
                StrategyRequest::RestoreConfiguration {
                    source_revision, ..
                } => i64::try_from(*source_revision).ok(),
                _ => None,
            };
            r.execution
                .store
                .mutate_strategy_instance(
                    deadline(),
                    okx_trade_execution::account_worker::StrategyMutationCommand {
                        operation_id: operation,
                        request_hash: request_hash.clone(),
                        action: action.into(),
                        instance,
                        expected_revision: expected,
                        confirmed_configuration_digest,
                        restore_revision,
                        time: now(),
                    },
                )
                .await
        }
        .await;
        let receipt = result.map_err(err)?;
        let instance = serde_json::from_str::<StrategyInstance>(&receipt.result_ref)
            .map_err(|_| "STRATEGY_RECEIPT_CORRUPT")?;
        let configuration_digest = (instance.instance_id != "manual")
            .then(|| instance.configuration_digest(&account_key))
            .transpose()
            .map_err(err)?;
        let activation_receipt = if receipt.kind == "STRATEGY_start" {
            configuration_digest
                .as_ref()
                .map(|digest| StrategyActivationReceipt {
                    operation_id: receipt.operation_id.clone(),
                    committed_at: receipt.committed_at,
                    confirmed_revision: instance.policy_revision - 1,
                    configuration_digest: digest.clone(),
                })
        } else {
            None
        };
        let configuration_restore_receipt =
            if configuration_digest.is_some() && activation_receipt.is_none() {
                match request {
                    StrategyRequest::RestoreConfiguration {
                        source_revision, ..
                    } => Some(StrategyConfigurationRestoreReceipt {
                        operation_id: receipt.operation_id,
                        committed_at: receipt.committed_at,
                        source_revision: *source_revision,
                    }),
                    _ => None,
                }
            } else {
                None
            };
        let reply = StrategyMutationResponse {
            account: account_key,
            instance,
            configuration_digest,
            activation_receipt,
            configuration_restore_receipt,
        };
        Ok(StrategyResult(StrategyResultBody::Mutation(Box::new(
            completed_readback(reply),
        ))))
    }
    pub async fn run(&self, shutdown: tokio::sync::watch::Receiver<bool>) {
        tokio::join!(
            run_periodic_turn(shutdown.clone(), || self.recovery_turn()),
            run_periodic_turn(shutdown, || self.strategy_decisions_turn()),
        );
    }

    async fn recovery_turn(&self) {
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

    #[cfg(test)]
    pub(crate) async fn recorded_strategy_turn(&self) {
        self.strategy_decisions_turn().await;
    }

    async fn strategy_decisions_turn(&self) {
        use futures_util::{StreamExt, stream};
        stream::iter(self.accounts.list().await)
            .for_each_concurrent(4, |config| async move {
                let Some(r) = self.accounts.resolve(&config.alias).await else {
                    return;
                };
                let account = r.configuration.account_key.wire();
                match r.execution.store.strategy_instances(deadline()).await {
                    Ok(instances) => {
                        for instance in instances.into_iter().filter(|i| i.enabled) {
                            let result = self.strategy_turn(&r, &instance).await;
                            self.record_strategy_turn(
                                &account,
                                &instance.instance_id,
                                instance.policy_revision,
                                result.as_ref().err(),
                            )
                            .await;
                        }
                    }
                    Err(_) => {
                        self.record_strategy_turn(
                            &account,
                            "__strategy_catalog__",
                            0,
                            Some(&StrategyTurnFailure::from("STRATEGY_SQL_READ_FAILED")),
                        )
                        .await;
                    }
                }
            })
            .await;
    }

    async fn strategy_turn(
        &self,
        r: &Arc<AccountResources>,
        instance: &StrategyInstance,
    ) -> Result<(), StrategyTurnFailure> {
        let live_source = self
            .live_source
            .read()
            .await
            .clone()
            .ok_or("ANALYTICS_SOURCE_NOT_READY")?;
        let config: StrategyExecutionConfiguration = serde_json::from_str(&instance.parameters)
            .map_err(|_| "STRATEGY_CONFIGURATION_CORRUPT")?;
        if !config.valid_for(&instance.definition_id) {
            return Err("STRATEGY_CONFIGURATION_INVALID".into());
        }
        let timeframe = config.timeframe_ms;
        let policy = config.parameters.policy();
        let history_limit = strategy_signal::configuration_history(&config.parameters)?;
        for instrument in &config.instruments {
            let bars = live_source
                .load_closed_closes(instrument, timeframe, history_limit)
                .await?;
            strategy_signal::require_closed_window(&bars, timeframe, now())?;
            strategy_signal::require_full_history(&bars, history_limit)?;
            let last = bars.last().ok_or("STRATEGY_HISTORY_UNAVAILABLE")?.0;
            let decision = strategy_signal::evaluate_configuration(
                &instance.definition_id,
                &config.parameters,
                &bars,
            )?;
            let decision_digest = digest(&(last, &bars))?;
            let (state, control) = self.authority(r, None, deadline()).await?;
            if !control.access_enabled() {
                return Err("ACCOUNT_NEW_RISK_PAUSED".into());
            }
            let revision = i64::try_from(state.state.revision)
                .map_err(|_| "STRATEGY_POLICY_REVISION_INVALID")?;
            let account = r.configuration.account_key.wire();
            let decision_time = now();
            strategy_signal::require_fresh_close(last, timeframe, decision_time)?;
            let decision_key = StrategyDecisionClaimCommand::key_for(
                &account, instance, instrument, timeframe, last,
            )
            .map_err(err)?;
            let claim = StrategyDecisionClaimCommand {
                instance_id: instance.instance_id.clone(),
                decision_key: decision_key.clone(),
                instrument: instrument.to_owned(),
                timeframe_ms: timeframe,
                last_closed_ms: last,
                input_digest: decision_digest,
                policy_revision: revision,
                expected_version: instance.definition_version.clone(),
                activation_revision: instance.policy_revision,
                time: decision_time,
            };
            let claimed = r
                .execution
                .store
                .claim_strategy_decision(deadline(), claim.clone())
                .await
                .map_err(err)?;
            let Some(claimed_decision_id) = claimed else {
                // SQL has already consumed this bar. Observe its existing
                // opening intent without performing Status/network recovery
                // on the decision lane or granting any new send capability.
                let existing = r
                    .execution
                    .store
                    .lookup_intent(
                        deadline(),
                        crate::execution_store::IntentLookup::new(
                            okx_trade_execution::TradeIntentLookup::IdempotencyKey(
                                decision_key.clone(),
                            ),
                        )
                        .map_err(err)?,
                    )
                    .await
                    .map_err(err)?;
                if let Some(intent) = existing {
                    match intent.state {
                        IntentState::Posting | IntentState::Unknown => {
                            return Err(StrategyTurnFailure::new(
                                StrategyFailureKind::Unknown,
                                "STRATEGY_DISPATCH_UNKNOWN",
                            ));
                        }
                        IntentState::Prepared
                        | IntentState::Reserved
                        | IntentState::Acknowledged
                        | IntentState::PartiallyFilled => {
                            return Err(StrategyTurnFailure::new(
                                StrategyFailureKind::ReconciliationPending,
                                "STRATEGY_DISPATCH_RECONCILIATION_PENDING",
                            ));
                        }
                        IntentState::Rejected => {
                            if r.execution
                                .store
                                .unsent_before_reserve(deadline(), intent.intent_id.clone())
                                .await
                                .map_err(err)?
                            {
                                return Err(StrategyTurnFailure::new(
                                    StrategyFailureKind::LocalRejected,
                                    "STRATEGY_LOCAL_REJECTED",
                                ));
                            }
                        }
                        IntentState::Filled | IntentState::Cancelled => {
                            // This observation is only about dispatch
                            // eligibility. Terminal settlement is still
                            // reported by the financial owner.
                        }
                    }
                }
                continue;
            };
            let completion = |completion| StrategyDecisionCompletionCommand {
                claim: claim.clone(),
                claimed_decision_id: claimed_decision_id.clone(),
                completion,
                time: now(),
            };
            let StrategyDecision::SetTarget(target) = decision else {
                r.execution
                    .store
                    .finish_strategy_decision(
                        deadline(),
                        completion(StrategyDecisionCompletion::NoTrade),
                    )
                    .await
                    .map_err(err)?;
                continue;
            };
            let inst = instrument.to_owned();
            let instance_id = instance.instance_id.clone();
            let lots = r
                .execution
                .store
                .active_lots(deadline(), inst)
                .await
                .map_err(err)?
                .into_iter()
                .filter(|lot| lot.instance_id.as_deref() == Some(&instance_id))
                .collect::<Vec<_>>();
            let desired_side = target.side().map(|side| match side {
                PositionSide::Long => "long",
                PositionSide::Short => "short",
            });
            if lots.iter().any(|l| Some(l.side.as_str()) != desired_side) {
                // Validate all opposite lot references before any dispatch,
                // and close each original intent once, even with many lots.
                let references = lots
                    .iter()
                    .filter(|lot| Some(lot.side.as_str()) != desired_side)
                    .map(|lot| {
                        lot.intent_id
                            .as_deref()
                            .filter(|reference| !reference.is_empty())
                            .ok_or("STRATEGY_CLOSE_REFERENCE_MISSING")
                    })
                    .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
                for reference in references {
                    strategy_signal::require_fresh_close(last, timeframe, now())?;
                    let origin = StrategyCloseOrigin {
                        claim: claim.clone(),
                        claimed_decision_id: claimed_decision_id.clone(),
                        original_intent_id: reference.to_owned(),
                        predecessor_intent_id: None,
                    };
                    let (owner, account) = r.execution.store.scope();
                    let origin = owner
                        .next_strategy_close_origin(deadline(), account.to_owned(), origin)
                        .await
                        .map_err(err)?;
                    let close_key = origin.close_key().map_err(err)?;
                    self.close(
                        r,
                        &close_key,
                        reference,
                        policy.expires_in_ms,
                        Some(&state),
                        Some((origin, policy)),
                    )
                    .await
                    .map_err(StrategyTurnFailure::unknown_dispatch)?
                    .require_strategy_dispatch_completion()?;
                }
                // A close receipt is not a target-position receipt. Re-read
                // actual exposure on the next turn before any new opening.
                continue;
            }
            let Some(side) = target.side() else {
                strategy_signal::require_fresh_close(last, timeframe, now())?;
                r.execution
                    .store
                    .finish_strategy_decision(
                        deadline(),
                        completion(StrategyDecisionCompletion::Flat),
                    )
                    .await
                    .map_err(err)?;
                continue;
            };
            if !lots.is_empty() {
                r.execution
                    .store
                    .finish_strategy_decision(
                        deadline(),
                        completion(StrategyDecisionCompletion::NoTrade),
                    )
                    .await
                    .map_err(err)?;
                continue;
            }
            let command = TradeRequest::Execute {
                idempotency_key: decision_key,
                operation: TradeOperation::Open,
                strategy_instance: instance.instance_id.clone(),
                instrument: instrument.into(),
                side,
                sizing: Sizing::MaxLossUsd {
                    max_loss_usd: exact(
                        instance
                            .budget
                            .min(dec(&state.state.campaign_loss_limit_usd)?),
                    ),
                },
                order: policy.entry_constraints(),
                protection: Some(policy.protection()),
                expires_in_ms: policy.expires_in_ms,
            };
            strategy_signal::require_fresh_close(last, timeframe, now())?;
            self.execute_inner(
                r,
                &command,
                Some(&state),
                None,
                Some(super::execute::StrategyDispatch {
                    revision: instance.policy_revision,
                    definition_version: instance.definition_version.clone(),
                    opening_claim: Some(StrategyOpenOrigin {
                        claim,
                        claimed_decision_id,
                    }),
                    close_origin: None,
                }),
                None,
            )
            .await
            .map_err(StrategyTurnFailure::unknown_dispatch)?
            .require_strategy_dispatch_completion()?;
        }
        Ok(())
    }
}

// Each lane owns at most one turn at a time. A slow Engine-owned public
// candle capture must not delay the next independent recovery scan.
async fn run_periodic_turn<F>(
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    mut start_turn: impl FnMut() -> F,
) where
    F: std::future::Future<Output = ()>,
{
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let stopping = async {
        let _ = shutdown.wait_for(|stop| *stop).await;
    };
    tokio::pin!(stopping);
    loop {
        tokio::select! {
            biased;
            _ = &mut stopping => break,
            _ = timer.tick() => {}
        }
        let turn = start_turn();
        tokio::pin!(turn);
        tokio::select! {
            biased;
            _ = &mut stopping => {
                let _ = tokio::time::timeout(Duration::from_secs(10), &mut turn).await;
                break;
            }
            _ = &mut turn => {}
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn pending_strategy_turn_does_not_delay_a_second_recovery_turn() {
    use tokio::sync::{Notify, mpsc, watch};

    let (stop, shutdown) = watch::channel(false);
    let (events, mut recovery_turns) = mpsc::unbounded_channel();
    let strategy_started = Notify::new();
    let strategy_release = Notify::new();

    let recovery = run_periodic_turn(shutdown.clone(), || async {
        events.send(()).unwrap();
    });
    let strategies = run_periodic_turn(shutdown, || async {
        strategy_started.notify_one();
        strategy_release.notified().await;
    });
    let assert_progress = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            strategy_started.notified().await;
            assert_eq!(recovery_turns.recv().await, Some(()));
            assert_eq!(recovery_turns.recv().await, Some(()));
        })
        .await
        .expect("recovery did not advance while the strategy turn was held");

        stop.send(true).unwrap();
        strategy_release.notify_one();
    };
    tokio::join!(recovery, strategies, assert_progress);
}

fn validate_strategy_risk_budget_usd(
    budget_usd: Decimal,
    campaign_limit_usd: Decimal,
) -> Result<(), okx_trade_execution::StoreError> {
    if budget_usd <= Decimal::ZERO || budget_usd > campaign_limit_usd {
        return Err(okx_trade_execution::StoreError::Invalid(
            "STRATEGY_RISK_BUDGET_USD_OUT_OF_RANGE",
        ));
    }
    // This is a per-order modeled LOSS limit. It is not capital or notional,
    // and must never be compared to venue max_notional_usdt. Total occupied
    // risk remains exclusively bounded by central per-intent CAS reservations.
    Ok(())
}

#[cfg(test)]
mod budget_contract_tests {
    use super::*;
    #[test]
    fn strategy_risk_budget_not_notional() {
        let campaign_limit_usd = Decimal::from(10);
        let permitted_per_order_loss_usd = Decimal::from(2);
        // Notional is irrelevant to checking a USD loss budget. Notional and
        // leverage have their own venue rules at later plan admission.
        let _notional_usdt = Decimal::from(1000);
        assert!(
            validate_strategy_risk_budget_usd(permitted_per_order_loss_usd, campaign_limit_usd,)
                .is_ok()
        );
        assert!(validate_strategy_risk_budget_usd(Decimal::from(11), campaign_limit_usd,).is_err());
        assert!(validate_strategy_risk_budget_usd(Decimal::ZERO, campaign_limit_usd,).is_err());
    }
}
