use okx_api::account::SpotCashAccountConfig;
use okx_api::{
    AccountConfig, AccountRateLimitEvidence, AccountRateLimitSource, ClockEvidenceSnapshot,
    DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S, OkxEnvironment, RateBudgetSnapshot,
    account_uid_fingerprint,
};
use okx_observation::{ACCOUNT_SNAPSHOT_SCHEMA_V2, AccountSnapshot};
use serde::Serialize;

pub const EXECUTOR_CREDENTIAL_PREFLIGHT_SCHEMA_V2: &str = "okx.executor-credential-preflight/v2";
pub const EXECUTOR_PREFLIGHT_SCHEMA_V2: &str = "okx.executor-preflight/v2";
pub const EXECUTOR_PREFLIGHT_SCHEMA_V3: &str = "okx.executor-preflight/v3";
pub const EXECUTOR_PREFLIGHT_SCHEMA_V4: &str = "okx.executor-preflight/v4";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutorCredentialPreflight {
    pub schema: &'static str,
    pub accepted: bool,
    pub observer_permissions_accepted: bool,
    pub observer_private_ws_converged: bool,
    pub executor_read_permission: bool,
    pub executor_trade_permission: bool,
    pub executor_withdraw_permission: bool,
    pub executor_ip_bound: bool,
    pub account_identity_match: bool,
    pub account_uid_fingerprint: String,
    pub futures_mode: bool,
    pub long_short_mode: bool,
    pub subaccount: bool,
    pub production_environment: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutorPreflightSnapshot {
    pub schema: &'static str,
    pub accepted: bool,
    pub credential: ExecutorCredentialPreflight,
    pub clock: ClockEvidenceSnapshot,
    pub account_rate_limit: AccountRateLimitEvidence,
    pub rate_budget: RateBudgetSnapshot,
}

/// Read-only operator evidence. This is not a new admission path:
/// a healthy local algo event stream does not provide exchange-side
/// atomicity, nor does it exclude other trade API credentials.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutorPreflightReadout {
    #[serde(flatten)]
    pub preflight: ExecutorPreflightSnapshot,
    /// Observed native runtime authorization; NOT an account-level trade grant.
    pub execution_right: &'static str,
    /// Bounded reasons before attempting a venue POST. The durable ledger
    /// STOP and exact risk policies remain separate mandatory gates.
    pub admission_blockers: Vec<&'static str>,
    pub protected_oco: ProtectedOcoReadiness,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProtectedOcoReadiness {
    pub event_monitor_ready: bool,
    pub exchange_atomicity_proven: bool,
    pub exclusive_account_writer_proven: bool,
    pub private_ws: Option<okx_market_runtime::PrivateWsStatus>,
}

impl ExecutorPreflightReadout {
    pub fn new(
        mut preflight: ExecutorPreflightSnapshot,
        private_ws: Option<okx_market_runtime::PrivateWsStatus>,
        demo_mutations_configured: bool,
    ) -> Self {
        let (execution_right, admission_blockers) =
            observed_execution_right(&preflight, demo_mutations_configured);
        preflight.schema = EXECUTOR_PREFLIGHT_SCHEMA_V4;
        Self {
            preflight,
            execution_right,
            admission_blockers,
            protected_oco: ProtectedOcoReadiness {
                event_monitor_ready: private_ws
                    .as_ref()
                    .is_some_and(|status| status.algo_subscription_ready),
                exchange_atomicity_proven: false,
                exclusive_account_writer_proven: false,
                private_ws,
            },
        }
    }
}

/// Observational classification only. Production policy may select the
/// ordinary executor; any POST still requires the native CONTROL policy,
/// complete risk evidence and exact executor pre-submit admission.
fn observed_execution_right(
    preflight: &ExecutorPreflightSnapshot,
    demo_mutations_configured: bool,
) -> (&'static str, Vec<&'static str>) {
    let mut blockers = Vec::new();
    let execution_right = if preflight.credential.production_environment {
        if demo_mutations_configured && preflight.accepted {
            "PRODUCTION_POLICY_SELECTED"
        } else {
            blockers.push("PRODUCTION_EXECUTOR_NOT_ADMITTED");
            "PRODUCTION_READ_ONLY"
        }
    } else if demo_mutations_configured {
        "DEMO_MUTATIONS_CONFIGURED"
    } else {
        blockers.push("DEMO_EXECUTION_RIGHT_READ_ONLY");
        "DEMO_READ_ONLY"
    };
    if !preflight.credential.accepted && execution_right != "DEMO_READ_ONLY" {
        blockers.push("CREDENTIAL_PREFLIGHT_NOT_ACCEPTED");
    }
    if !preflight.clock.accepted {
        blockers.push("EXECUTOR_CLOCK_NOT_ACCEPTED");
    }
    if !preflight.accepted && preflight.credential.accepted && preflight.clock.accepted {
        blockers.push("ACCOUNT_RATE_LIMIT_NOT_ACCEPTED");
    }
    (execution_right, blockers)
}

impl ExecutorPreflightSnapshot {
    pub fn new(
        credential: ExecutorCredentialPreflight,
        clock: ClockEvidenceSnapshot,
        account_rate_limit: AccountRateLimitEvidence,
        rate_budget: RateBudgetSnapshot,
    ) -> Self {
        let account_rate_limit_accepted =
            account_rate_limit_accepted(&credential, &account_rate_limit, &rate_budget);
        Self {
            schema: EXECUTOR_PREFLIGHT_SCHEMA_V3,
            accepted: credential.accepted && clock.accepted && account_rate_limit_accepted,
            credential,
            clock,
            account_rate_limit,
            rate_budget,
        }
    }
}

fn account_rate_limit_accepted(
    credential: &ExecutorCredentialPreflight,
    account_rate_limit: &AccountRateLimitEvidence,
    rate_budget: &RateBudgetSnapshot,
) -> bool {
    if account_rate_limit.current_orders_per_2s == 0 {
        return false;
    }

    match account_rate_limit.source {
        AccountRateLimitSource::Exchange => {
            account_rate_limit.updated_at_ms.is_some()
                && rate_budget.exchange_rate_limit_observed_at_ms
                    == account_rate_limit.updated_at_ms
                && rate_budget.current_subaccount_limit_per_2s
                    == account_rate_limit.current_orders_per_2s
        }
        AccountRateLimitSource::DemoBaseFallback => {
            !credential.production_environment
                && account_rate_limit.current_orders_per_2s == DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S
                && account_rate_limit.updated_at_ms.is_none()
                && rate_budget.current_subaccount_limit_per_2s
                    == DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S
                && rate_budget.exchange_rate_limit_observed_at_ms.is_none()
        }
    }
}

pub fn evaluate_executor_preflight_against_snapshot(
    environment: OkxEnvironment,
    observer: &AccountSnapshot,
    executor: &AccountConfig,
) -> ExecutorCredentialPreflight {
    let observer_permissions_accepted = exact_trading_permissions(&observer.api_key_permissions);
    let observer_private_ws_converged =
        observer.schema == ACCOUNT_SNAPSHOT_SCHEMA_V2 && observer.private_ws_connected;
    let executor_permissions = permissions(&executor.perm);
    evaluate_common(
        environment,
        observer_permissions_accepted,
        observer_private_ws_converged,
        &observer.account_uid_fingerprint,
        &observer.account_level,
        &observer.position_mode,
        &executor_permissions,
        executor,
        false,
    )
    .0
}

pub fn evaluate_demo_executor_preflight_against_snapshot(
    environment: OkxEnvironment,
    observer: &AccountSnapshot,
    executor: &AccountConfig,
) -> ExecutorCredentialPreflight {
    let observer_permissions_accepted = exact_trading_permissions(&observer.api_key_permissions);
    let observer_private_ws_converged =
        observer.schema == ACCOUNT_SNAPSHOT_SCHEMA_V2 && observer.private_ws_connected;
    let executor_permissions = permissions(&executor.perm);
    evaluate_common(
        environment,
        observer_permissions_accepted,
        observer_private_ws_converged,
        &observer.account_uid_fingerprint,
        &observer.account_level,
        &observer.position_mode,
        &executor_permissions,
        executor,
        true,
    )
    .0
}

pub fn evaluate_executor_preflight(
    environment: OkxEnvironment,
    observer: &AccountConfig,
    executor: &AccountConfig,
) -> ExecutorCredentialPreflight {
    let observer_permissions = permissions(&observer.perm);
    let observer_permissions_accepted = exact_trading_permissions(&observer_permissions);
    let observer_fingerprint = account_uid_fingerprint(&observer.uid);
    let executor_permissions = permissions(&executor.perm);

    evaluate_common(
        environment,
        observer_permissions_accepted,
        true,
        &observer_fingerprint,
        &observer.account_level,
        &observer.position_mode,
        &executor_permissions,
        executor,
        false,
    )
    .0
}

pub fn evaluate_demo_executor_preflight(
    environment: OkxEnvironment,
    observer: &AccountConfig,
    executor: &AccountConfig,
) -> ExecutorCredentialPreflight {
    let observer_permissions = permissions(&observer.perm);
    let observer_permissions_accepted = exact_trading_permissions(&observer_permissions);
    let observer_fingerprint = account_uid_fingerprint(&observer.uid);
    let executor_permissions = permissions(&executor.perm);

    evaluate_common(
        environment,
        observer_permissions_accepted,
        true,
        &observer_fingerprint,
        &observer.account_level,
        &observer.position_mode,
        &executor_permissions,
        executor,
        true,
    )
    .0
}

/// Connection is an identity proof for either supported account mode.
/// It does not confer the derivative executor's trading permission or
/// remove the separate cash execution acceptance fence.
pub(crate) fn verify_account_connection(
    environment: OkxEnvironment,
    observer: &SpotCashAccountConfig,
    executor: &SpotCashAccountConfig,
) -> Result<String, &'static str> {
    let (derivative, identity_accepted) = evaluate_common(
        environment,
        exact_trading_permissions(&permissions(&observer.account.perm)),
        true,
        &account_uid_fingerprint(&observer.account.uid),
        &observer.account.account_level,
        &observer.account.position_mode,
        &permissions(&executor.account.perm),
        &executor.account,
        environment.demo,
    );
    if !identity_accepted || observer.account.uid.is_empty() {
        return Err("ACCOUNT_CREDENTIAL_IDENTITY_OR_PERMISSIONS_INVALID");
    }
    if derivative.accepted {
        return Ok(derivative.account_uid_fingerprint);
    }
    let cash_mode = |config: &SpotCashAccountConfig| {
        config.account.account_level == "1"
            && config.account.position_mode == "net_mode"
            && config.enable_spot_borrow == Some(false)
            && config.account.auto_loan != Some(true)
    };
    if cash_mode(observer) && cash_mode(executor) {
        return Ok(derivative.account_uid_fingerprint);
    }
    Err("ACCOUNT_PRODUCT_MODE_UNSUPPORTED")
}

#[allow(clippy::too_many_arguments)]
fn evaluate_common(
    environment: OkxEnvironment,
    observer_permissions_accepted: bool,
    observer_private_ws_converged: bool,
    observer_fingerprint: &str,
    observer_account_level: &str,
    observer_position_mode: &str,
    executor_permissions: &[String],
    executor: &AccountConfig,
    require_demo_environment: bool,
) -> (ExecutorCredentialPreflight, bool) {
    let executor_read_permission = executor_permissions
        .iter()
        .any(|value| value == "read_only");
    let executor_trade_permission = executor_permissions.iter().any(|value| value == "trade");
    let executor_withdraw_permission = executor_permissions.iter().any(|value| value == "withdraw");
    let executor_permissions_exact = exact_trading_permissions(executor_permissions);
    let executor_ip_bound = !executor.ip.trim().is_empty();

    let executor_fingerprint = account_uid_fingerprint(&executor.uid);
    let account_identity_match = !observer_fingerprint.is_empty()
        && !executor.uid.is_empty()
        && observer_fingerprint == executor_fingerprint;

    let futures_mode = observer_account_level == "2" && executor.account_level == "2";
    let long_short_mode =
        observer_position_mode == "long_short_mode" && executor.position_mode == "long_short_mode";
    let subaccount = !executor.uid.is_empty()
        && !executor.main_uid.is_empty()
        && executor.uid != executor.main_uid;
    let production_environment = !environment.demo;
    let environment_matches_authority = environment.demo == require_demo_environment;

    let identity_accepted = observer_permissions_accepted
        && observer_private_ws_converged
        && executor_permissions_exact
        && !executor_withdraw_permission
        && account_identity_match
        && subaccount
        && environment_matches_authority;

    let preflight = ExecutorCredentialPreflight {
        schema: EXECUTOR_CREDENTIAL_PREFLIGHT_SCHEMA_V2,
        accepted: identity_accepted && futures_mode && long_short_mode,
        observer_permissions_accepted,
        observer_private_ws_converged,
        executor_read_permission,
        executor_trade_permission,
        executor_withdraw_permission,
        executor_ip_bound,
        account_identity_match,
        account_uid_fingerprint: executor_fingerprint,
        futures_mode,
        long_short_mode,
        subaccount,
        production_environment,
    };
    (preflight, identity_accepted)
}

pub(crate) fn permissions(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .map(|value| value.to_ascii_lowercase())
        .collect()
}

/// Only Read + Trade. Missing, duplicate, unknown and Withdraw permissions
/// all fail closed. Both independently observed sources use this same rule.
pub(crate) fn exact_trading_permissions(values: &[String]) -> bool {
    values.len() == 2
        && values.iter().any(|value| value == "read_only")
        && values.iter().any(|value| value == "trade")
}

#[cfg(test)]
mod tests {
    use okx_api::Region;

    use super::*;

    fn config(uid: &str, main_uid: &str, perm: &str, ip: &str) -> AccountConfig {
        AccountConfig {
            account_level: "2".to_owned(),
            position_mode: "long_short_mode".to_owned(),
            uid: uid.to_owned(),
            main_uid: main_uid.to_owned(),
            account_type: "1".to_owned(),
            account_stp_mode: "cancel_maker".to_owned(),
            auto_loan: Some(false),
            greeks_type: "PA".to_owned(),
            fee_type: "0".to_owned(),
            label: String::new(),
            ip: ip.to_owned(),
            perm: perm.to_owned(),
        }
    }

    fn environment() -> OkxEnvironment {
        OkxEnvironment::new(Region::Global, false)
    }

    #[test]
    fn effective_execution_right_never_promotes_read_only_credentials_to_trading() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "");
        let mut credential = evaluate_executor_preflight(environment(), &observer, &executor);
        let snapshot = ExecutorPreflightSnapshot {
            schema: EXECUTOR_PREFLIGHT_SCHEMA_V3,
            accepted: false,
            credential: credential.clone(),
            clock: ClockEvidenceSnapshot {
                server_time_ms: 1,
                local_midpoint_ms: 1,
                offset_ms: 0,
                round_trip_ms: 0,
                age_ms: 0,
                max_abs_offset_ms: 5000,
                max_round_trip_ms: 2000,
                max_age_ms: 2000,
                accepted: true,
            },
            account_rate_limit: AccountRateLimitEvidence {
                schema: okx_api::ACCOUNT_RATE_LIMIT_EVIDENCE_SCHEMA_V3,
                source: AccountRateLimitSource::Exchange,
                current_orders_per_2s: 0,
                next_orders_per_2s: None,
                fill_ratio: None,
                main_fill_ratio: None,
                updated_at_ms: None,
            },
            rate_budget: okx_api::RateBudget::new().snapshot(),
        };
        let (right, blockers) = observed_execution_right(&snapshot, false);
        assert_eq!(right, "PRODUCTION_READ_ONLY");
        assert!(blockers.contains(&"PRODUCTION_EXECUTOR_NOT_ADMITTED"));
        assert!(!blockers.contains(&"PRODUCTION_EXECUTOR_IP_NOT_BOUND"));

        // Production is not categorically READ_ONLY: only a genuine
        // CONTROL-selected runtime with independently accepted native
        // credential and clock evidence reaches the policy path.
        let mut accepted = snapshot.clone();
        accepted.accepted = true;
        accepted.credential.accepted = true;
        accepted.credential.executor_ip_bound = false;
        let (right, blockers) = observed_execution_right(&accepted, true);
        assert_eq!(right, "PRODUCTION_POLICY_SELECTED");
        assert!(!blockers.contains(&"PRODUCTION_EXECUTOR_NOT_ADMITTED"));

        credential.production_environment = false;
        credential.accepted = false;
        let demo_read_only = ExecutorPreflightSnapshot {
            credential,
            ..snapshot
        };
        let (right, blockers) = observed_execution_right(&demo_read_only, false);
        assert_eq!(right, "DEMO_READ_ONLY");
        assert!(blockers.contains(&"DEMO_EXECUTION_RIGHT_READ_ONLY"));
        assert!(!blockers.contains(&"CREDENTIAL_PREFLIGHT_NOT_ACCEPTED"));

        let (right, blockers) = observed_execution_right(&demo_read_only, true);
        assert_eq!(right, "DEMO_MUTATIONS_CONFIGURED");
        assert!(blockers.contains(&"CREDENTIAL_PREFLIGHT_NOT_ACCEPTED"));
    }

    #[test]
    fn operator_preflight_never_equates_event_ack_with_exchange_atomicity() {
        let absent = ProtectedOcoReadiness {
            event_monitor_ready: false,
            exchange_atomicity_proven: false,
            exclusive_account_writer_proven: false,
            private_ws: None,
        };
        assert!(!absent.event_monitor_ready);
        let mut stream = okx_market_runtime::PrivateRuntimeState::new().status();
        assert!(!stream.algo_subscription_ready);
        stream.algo_subscription_ready = true;
        let readout = ProtectedOcoReadiness {
            event_monitor_ready: stream.algo_subscription_ready,
            exchange_atomicity_proven: false,
            exclusive_account_writer_proven: false,
            private_ws: Some(stream),
        };
        let value = serde_json::to_value(readout).expect("bounded operator evidence");
        assert_eq!(value["event_monitor_ready"], true);
        assert_eq!(value["exchange_atomicity_proven"], false);
        assert_eq!(value["exclusive_account_writer_proven"], false);
        assert_eq!(value["private_ws"]["algo_subscription_ready"], true);
    }

    #[test]
    fn combined_preflight_requires_both_credential_and_clock_acceptance() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "");
        let credential = evaluate_executor_preflight(environment(), &observer, &executor);
        let clock = ClockEvidenceSnapshot {
            server_time_ms: 1_790_000_000_000,
            local_midpoint_ms: 1_790_000_000_001,
            offset_ms: -1,
            round_trip_ms: 10,
            age_ms: 0,
            max_abs_offset_ms: 5_000,
            max_round_trip_ms: 2_000,
            max_age_ms: 2_000,
            accepted: true,
        };

        let account_rate_limit = AccountRateLimitEvidence {
            schema: okx_api::ACCOUNT_RATE_LIMIT_EVIDENCE_SCHEMA_V3,
            source: AccountRateLimitSource::Exchange,
            current_orders_per_2s: 1000,
            next_orders_per_2s: None,
            fill_ratio: None,
            main_fill_ratio: None,
            updated_at_ms: Some(1_790_000_000_000),
        };
        let rate_budget_owner = okx_api::RateBudget::new();
        rate_budget_owner.update_subaccount_rate_limit(1000, None, 1_790_000_000_000);
        let rate_budget = rate_budget_owner.snapshot();

        let accepted = ExecutorPreflightSnapshot::new(
            credential.clone(),
            clock.clone(),
            account_rate_limit.clone(),
            rate_budget.clone(),
        );
        assert!(accepted.accepted);
        assert_eq!(accepted.schema, EXECUTOR_PREFLIGHT_SCHEMA_V3);

        let rejected_clock = ExecutorPreflightSnapshot::new(
            credential,
            ClockEvidenceSnapshot {
                accepted: false,
                ..clock
            },
            account_rate_limit,
            rate_budget,
        );
        assert!(!rejected_clock.accepted);
    }

    #[test]
    fn demo_base_rate_limit_fallback_is_accepted_only_for_demo_preflight() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "");
        let demo_credential = evaluate_demo_executor_preflight(
            OkxEnvironment::new(Region::Global, true),
            &observer,
            &executor,
        );
        assert!(demo_credential.accepted);

        let fallback = AccountRateLimitEvidence {
            schema: okx_api::ACCOUNT_RATE_LIMIT_EVIDENCE_SCHEMA_V3,
            source: AccountRateLimitSource::DemoBaseFallback,
            current_orders_per_2s: DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S,
            next_orders_per_2s: None,
            fill_ratio: None,
            main_fill_ratio: None,
            updated_at_ms: None,
        };
        let budget = okx_api::RateBudget::new().snapshot();
        assert!(account_rate_limit_accepted(
            &demo_credential,
            &fallback,
            &budget
        ));

        let production_credential = evaluate_executor_preflight(
            OkxEnvironment::new(Region::Global, false),
            &observer,
            &executor,
        );
        assert!(production_credential.accepted);
        assert!(!account_rate_limit_accepted(
            &production_credential,
            &fallback,
            &budget
        ));

        let mut invalid_exchange = fallback.clone();
        invalid_exchange.source = AccountRateLimitSource::Exchange;
        assert!(!account_rate_limit_accepted(
            &production_credential,
            &invalid_exchange,
            &budget
        ));
    }

    #[test]
    fn mutation_preflight_rejects_rate_and_clock_mismatch_before_send() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "");
        let demo = OkxEnvironment::new(Region::Global, true);
        let credential = evaluate_demo_executor_preflight(demo, &observer, &executor);
        assert!(credential.accepted);
        let clock = ClockEvidenceSnapshot {
            server_time_ms: 1_790_000_000_000,
            local_midpoint_ms: 1_790_000_000_000,
            offset_ms: 0,
            round_trip_ms: 15,
            age_ms: 0,
            max_abs_offset_ms: 5_000,
            max_round_trip_ms: 2_000,
            max_age_ms: 2_000,
            accepted: true,
        };
        let rate = AccountRateLimitEvidence {
            schema: okx_api::ACCOUNT_RATE_LIMIT_EVIDENCE_SCHEMA_V3,
            source: AccountRateLimitSource::DemoBaseFallback,
            current_orders_per_2s: DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S,
            next_orders_per_2s: None,
            fill_ratio: None,
            main_fill_ratio: None,
            updated_at_ms: None,
        };
        let budget = okx_api::RateBudget::new().snapshot();
        let admitted = |credential, clock, rate, budget| {
            ExecutorPreflightSnapshot::new(credential, clock, rate, budget).accepted
        };
        assert!(admitted(
            credential.clone(),
            clock.clone(),
            rate.clone(),
            budget.clone()
        ));
        let mut invalid_rate = rate.clone();
        invalid_rate.current_orders_per_2s = 0;
        assert!(!admitted(
            credential.clone(),
            clock.clone(),
            invalid_rate,
            budget.clone()
        ));
        let mut invalid_rate = rate.clone();
        invalid_rate.current_orders_per_2s -= 1;
        assert!(!admitted(
            credential.clone(),
            clock.clone(),
            invalid_rate,
            budget.clone()
        ));
        let mut changed_budget = budget.clone();
        changed_budget.current_subaccount_limit_per_2s -= 1;
        assert!(!admitted(
            credential.clone(),
            clock.clone(),
            rate.clone(),
            changed_budget
        ));
        assert!(!admitted(
            credential.clone(),
            ClockEvidenceSnapshot {
                accepted: false,
                ..clock.clone()
            },
            rate.clone(),
            budget.clone(),
        ));
        let mismatched_executor = config("different-sub-uid", "main-uid", "read_only,trade", "");
        let wrong_uid = evaluate_demo_executor_preflight(demo, &observer, &mismatched_executor);
        assert!(!admitted(wrong_uid, clock, rate, budget));
    }

    #[test]
    fn accepted_does_not_require_ip_binding() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "");

        let evidence = evaluate_executor_preflight(environment(), &observer, &executor);

        assert!(evidence.accepted);
        assert!(evidence.observer_permissions_accepted);
        assert!(evidence.observer_private_ws_converged);
        assert!(evidence.executor_read_permission);
        assert!(evidence.executor_trade_permission);
        assert!(!evidence.executor_withdraw_permission);
        assert!(!evidence.executor_ip_bound);
        assert!(evidence.account_identity_match);
        assert!(evidence.futures_mode);
        assert!(evidence.long_short_mode);
        assert!(evidence.subaccount);
        assert!(evidence.production_environment);
    }

    #[test]
    fn snapshot_preflight_requires_private_ws_convergence_and_exact_observer_identity() {
        use okx_observation::{
            ACCOUNT_CONVERGED_SOURCE_V2, AccountBalanceState, M4_REST_WS_CONVERGED_REASON,
        };

        let mut observer = AccountSnapshot {
            schema: ACCOUNT_SNAPSHOT_SCHEMA_V2.to_owned(),
            source: ACCOUNT_CONVERGED_SOURCE_V2.to_owned(),
            source_received_at: "2026-09-28T19:00:00Z".to_owned(),
            account_generation: "sha256:account".to_owned(),
            quality_reason: M4_REST_WS_CONVERGED_REASON.to_owned(),
            private_ws_connected: true,
            private_ws_generation: Some(1),
            private_ws_connection_fingerprint: Some("fingerprint".to_owned()),
            private_ws_last_inbound_ms: Some(1),
            private_ws_events_applied: Some(1),
            account_level: "2".to_owned(),
            position_mode: "long_short_mode".to_owned(),
            account_type: "1".to_owned(),
            account_uid_fingerprint: account_uid_fingerprint("sub-uid"),
            api_key_permissions: vec!["read_only".to_owned(), "trade".to_owned()],
            balance: AccountBalanceState {
                total_equity_usd: "1".to_owned(),
                adjusted_equity_usd: None,
                isolated_equity_usd: None,
                initial_margin_requirement_usd: None,
                maintenance_margin_requirement_usd: None,
                margin_ratio: None,
                notional_usd: None,
                update_time_ms: None,
                details: Vec::new(),
            },
            positions: Vec::new(),
            pending_orders: Vec::new(),
        };
        let executor = config("sub-uid", "main-uid", "read_only,trade", "203.0.113.10");

        assert!(
            evaluate_executor_preflight_against_snapshot(environment(), &observer, &executor)
                .accepted
        );

        observer.private_ws_connected = false;
        let evidence =
            evaluate_executor_preflight_against_snapshot(environment(), &observer, &executor);
        assert!(!evidence.accepted);
        assert!(!evidence.observer_private_ws_converged);
    }

    #[test]
    fn withdraw_permission_fails_closed() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config(
            "sub-uid",
            "main-uid",
            "read_only,trade,withdraw",
            "203.0.113.10",
        );

        let evidence = evaluate_executor_preflight(environment(), &observer, &executor);
        assert!(!evidence.accepted);
        assert!(evidence.executor_withdraw_permission);
    }

    #[test]
    fn missing_trade_permission_fails_closed_but_missing_ip_does_not() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let no_ip = config("sub-uid", "main-uid", "read_only,trade", "");
        let no_trade = config("sub-uid", "main-uid", "read_only", "");

        let no_ip_evidence = evaluate_executor_preflight(environment(), &observer, &no_ip);
        assert!(no_ip_evidence.accepted);
        assert!(!no_ip_evidence.executor_ip_bound);

        assert!(!evaluate_executor_preflight(environment(), &observer, &no_trade).accepted);
        for invalid in [
            "read_only",
            "trade",
            "read_only,trade,withdraw",
            "read_only,trade,unknown",
            "read_only,trade,trade",
            "read_only,trade,",
        ] {
            let changed_observation = config("sub-uid", "main-uid", invalid, "");
            assert!(
                !evaluate_executor_preflight(environment(), &changed_observation, &no_ip)
                    .accepted
            );
        }
    }

    #[test]
    fn account_or_mode_mismatch_fails_closed() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let mut executor = config(
            "other-sub-uid",
            "main-uid",
            "read_only,trade",
            "203.0.113.10",
        );
        assert!(!evaluate_executor_preflight(environment(), &observer, &executor).accepted);

        executor.uid = "sub-uid".to_owned();
        executor.account_level = "3".to_owned();
        assert!(!evaluate_executor_preflight(environment(), &observer, &executor).accepted);

        executor.account_level = "2".to_owned();
        executor.position_mode = "net_mode".to_owned();
        assert!(!evaluate_executor_preflight(environment(), &observer, &executor).accepted);
    }

    #[test]
    fn cash_connection_does_not_authorize_derivative_execution() {
        let cash = |perm: &str| {
            let mut account = config("sub-uid", "main-uid", perm, "127.0.0.1");
            account.account_level = "1".into();
            account.position_mode = "net_mode".into();
            SpotCashAccountConfig {
                account,
                enable_spot_borrow: Some(false),
            }
        };
        let observer = cash("read_only,trade");
        let executor = cash("read_only,trade");
        assert_eq!(
            verify_account_connection(environment(), &observer, &executor).unwrap(),
            account_uid_fingerprint("sub-uid")
        );
        assert!(
            !evaluate_executor_preflight(environment(), &observer.account, &executor.account)
                .accepted
        );
        for permission in [
            "read_only",
            "read_only,trade,withdraw",
            "read_only,trade,other",
        ] {
            assert!(
                verify_account_connection(environment(), &observer, &cash(permission)).is_err()
            );
        }
        let mut wrong = executor.clone();
        wrong.account.uid = "foreign".into();
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        let mut wrong = executor.clone();
        wrong.account.main_uid = wrong.account.uid.clone();
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        let mut wrong = executor.clone();
        wrong.account.account_level = "2".into();
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        let mut wrong = executor.clone();
        wrong.enable_spot_borrow = None;
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        wrong.enable_spot_borrow = Some(true);
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        wrong.enable_spot_borrow = Some(false);
        wrong.account.auto_loan = Some(true);
        assert!(verify_account_connection(environment(), &observer, &wrong).is_err());
        let mut wrong = observer.clone();
        wrong.enable_spot_borrow = Some(true);
        assert!(verify_account_connection(environment(), &wrong, &executor).is_err());
    }

    #[test]
    fn demo_acceptance_preflight_requires_demo_and_preserves_production_rejection() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "203.0.113.10");
        let demo = OkxEnvironment::new(Region::Global, true);
        let production = OkxEnvironment::new(Region::Global, false);

        let accepted = evaluate_demo_executor_preflight(demo, &observer, &executor);
        assert!(accepted.accepted);
        assert!(
            !accepted.production_environment,
            "production_environment is raw evidence, not the Demo authority decision"
        );

        let rejected = evaluate_demo_executor_preflight(production, &observer, &executor);
        assert!(!rejected.accepted);
        assert!(rejected.production_environment);

        assert!(
            !evaluate_executor_preflight(demo, &observer, &executor).accepted,
            "the existing production preflight must stay fail-closed in Demo"
        );
    }

    #[test]
    fn demo_environment_is_not_accepted_for_production_preflight() {
        let observer = config("sub-uid", "main-uid", "read_only,trade", "");
        let executor = config("sub-uid", "main-uid", "read_only,trade", "203.0.113.10");
        let demo = OkxEnvironment::new(Region::Global, true);

        let evidence = evaluate_executor_preflight(demo, &observer, &executor);
        assert!(!evidence.accepted);
        assert!(!evidence.production_environment);
    }
}
