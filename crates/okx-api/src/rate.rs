use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;

pub const RATE_THROTTLE_SCHEMA_V1: &str = "okx.rate-throttle/v1";
pub const RATE_BUDGET_SNAPSHOT_SCHEMA_V1: &str = "okx.rate-budget/v1";
pub const GENERAL_RATE_LIMIT_CODE: &str = "50011";
pub const SUBACCOUNT_RATE_LIMIT_CODE: &str = "50061";
pub const DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S: u32 = 1_000;

pub(crate) const ALGO_PENDING_PATH: &str = "/api/v5/trade/orders-algo-pending";
const LOCAL_FALLBACK_LIMIT: u32 = 1;
const LOCAL_FALLBACK_WINDOW_MS: u64 = 1_000;
const TRADE_INSTRUMENT_LIMIT_PER_2S: u32 = 60;
const TRADE_WINDOW_MS: u64 = 2_000;
const WS_CONTROL_LIMIT_PER_HOUR: u32 = 480;
const WS_CONTROL_WINDOW_MS: u64 = 60 * 60 * 1_000;
const MAX_LOCAL_DEFER_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RateOperationClass {
    PublicRestRead,
    PrivateRestRead,
    WsLogin,
    WsSubscribe,
    WsUnsubscribe,
    PlaceOrder,
    AmendOrder,
    PlaceAlgoOrder,
    AmendAlgoOrder,
    CancelOrder,
    WsPlaceOrder,
    WsAmendOrder,
    WsCancelOrder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RateDomainKind {
    PublicRestIp,
    PrivateRestUser,
    WsConnectionControl,
    WsOrderUser,
    TradePlaceInstrument,
    TradeAmendInstrument,
    TradeCancelInstrument,
    TradePlaceFamily,
    TradeAmendFamily,
    TradeCancelFamily,
    SubaccountAggregate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RateThrottleSource {
    LocalBudget,
    Exchange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RateDecision {
    Deferred,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RateDomainKey {
    kind: RateDomainKind,
    endpoint: Option<String>,
    scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RateWindowSpec {
    key: RateDomainKey,
    max_requests: u32,
    window_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateRequestPlan {
    operation: RateOperationClass,
    domains: Vec<RateWindowSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RateDomainEvidence {
    pub kind: RateDomainKind,
    pub endpoint: Option<String>,
    pub scope: Option<String>,
    pub local_max_requests: u32,
    pub local_window_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RateThrottleEvidence {
    pub schema: &'static str,
    pub source: RateThrottleSource,
    pub exchange_code: Option<String>,
    pub operation: RateOperationClass,
    pub domain: Box<RateDomainEvidence>,
    pub attempt_count: u32,
    pub local_defer_ms: u64,
    pub server_retry_after_ms: Option<u64>,
    pub request_sent: bool,
    pub retryable: bool,
    pub decision: RateDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RateBudgetSnapshot {
    pub schema: &'static str,
    pub tracked_domains: usize,
    pub current_subaccount_limit_per_2s: u32,
    pub next_subaccount_limit_per_2s: Option<u32>,
    pub exchange_rate_limit_observed_at_ms: Option<u64>,
    pub last_throttle: Option<RateThrottleEvidence>,
    pub late_wakeups: u64,
    pub total_local_wait_us: u64,
    pub local_wait_count: u64,
    /// Subset of completed local waits on the pending-algo REST endpoint.
    /// Summed across concurrent callers, not elapsed wall time.
    pub algo_pending_wait_us: u64,
    pub algo_pending_wait_count: u64,
}

#[derive(Debug, Default)]
struct RateWindowState {
    attempts: VecDeque<Instant>,
    blocked_until: Option<Instant>,
}

#[derive(Debug)]
struct RateBudgetState {
    windows: BTreeMap<RateDomainKey, RateWindowState>,
    current_subaccount_limit_per_2s: u32,
    next_subaccount_limit_per_2s: Option<u32>,
    exchange_rate_limit_observed_at_ms: Option<u64>,
    last_throttle: Option<RateThrottleEvidence>,
    late_wakeups: u64,
    total_local_wait_us: u64,
    local_wait_count: u64,
    algo_pending_wait_us: u64,
    algo_pending_wait_count: u64,
}

impl Default for RateBudgetState {
    fn default() -> Self {
        Self {
            windows: BTreeMap::new(),
            current_subaccount_limit_per_2s: DEFAULT_SUBACCOUNT_ORDER_LIMIT_PER_2S,
            next_subaccount_limit_per_2s: None,
            exchange_rate_limit_observed_at_ms: None,
            last_throttle: None,
            late_wakeups: 0,
            total_local_wait_us: 0,
            local_wait_count: 0,
            algo_pending_wait_us: 0,
            algo_pending_wait_count: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RateBudget {
    // One mutable backend; only authenticated-user domains are namespaced.
    inner: Arc<Mutex<RateBudgetState>>,
    authenticated_user: Option<String>,
}

impl RateBudget {
    pub fn new() -> Self {
        Self::default()
    }

    /// Retain the same mutex across all accounts, but key exchange user
    /// quotas by the verified account identity, not the observer API key.
    pub fn for_authenticated_user(&self, user: &str) -> Self {
        assert!(
            !user.is_empty(),
            "authenticated user scope must not be empty"
        );
        Self {
            inner: self.inner.clone(),
            authenticated_user: Some(user.to_owned()),
        }
    }

    fn user_domain(&self, scope: Option<String>) -> Option<String> {
        match self.authenticated_user.as_deref() {
            Some(user) => Some(format!("user:{user}:{}", scope.unwrap_or_default())),
            None => scope,
        }
    }

    /// Only opted-in reads may wait for local capacity. A zero budget still
    /// allows one immediate attempt. No request is sent or retried here.
    pub async fn admit_wait(
        &self,
        plan: &RateRequestPlan,
        max_wait: Duration,
    ) -> Result<(), Box<RateThrottleEvidence>> {
        let started = Instant::now();
        let mut result = self.admit(plan);
        while let Err(e) = result {
            let delay = Duration::from_millis(e.local_defer_ms);
            if e.source != RateThrottleSource::LocalBudget
                || e.request_sent
                || delay.is_zero()
                || delay >= max_wait.saturating_sub(started.elapsed())
            {
                return Err(e);
            }
            let waiting = Instant::now();
            tokio::time::sleep(delay).await;
            // Delayed polling and contention count against the same budget.
            // Check under the window lock, before consuming a released slot.
            let mut state = self.lock_state();
            let now = Instant::now();
            let waited_us = now.duration_since(waiting).as_micros() as u64;
            state.local_wait_count += 1;
            state.total_local_wait_us += waited_us;
            if e.domain.kind == RateDomainKind::PrivateRestUser
                && e.domain.endpoint.as_deref() == Some(ALGO_PENDING_PATH)
            {
                state.algo_pending_wait_count += 1;
                state.algo_pending_wait_us += waited_us;
            }
            if now.duration_since(started) >= max_wait {
                state.late_wakeups += 1;
                return Err(e);
            }
            result = Self::admit_locked(&mut state, plan, now);
        }
        Ok(())
    }

    pub fn public_rest_plan(&self, path: &str, params: &[(&str, String)]) -> RateRequestPlan {
        let (max_requests, window_ms, scope) = public_rest_policy(path, params);
        RateRequestPlan {
            operation: RateOperationClass::PublicRestRead,
            domains: vec![RateWindowSpec {
                key: RateDomainKey {
                    kind: RateDomainKind::PublicRestIp,
                    endpoint: Some(path.to_owned()),
                    scope,
                },
                max_requests,
                window_ms,
            }],
        }
    }

    pub fn private_rest_plan(&self, path: &str, params: &[(&str, String)]) -> RateRequestPlan {
        let (max_requests, window_ms, scope) = private_rest_policy(path, params);
        RateRequestPlan {
            operation: RateOperationClass::PrivateRestRead,
            domains: vec![RateWindowSpec {
                key: RateDomainKey {
                    kind: RateDomainKind::PrivateRestUser,
                    endpoint: Some(path.to_owned()),
                    scope: self.user_domain(scope),
                },
                max_requests,
                window_ms,
            }],
        }
    }

    /// Algo POST is instrument-scoped; the GET on the same path retains
    /// its separate user-scoped read budget.
    pub fn place_algo_rest_plan(&self, instrument_id: &str) -> RateRequestPlan {
        let mut plan = self.private_rest_plan("/api/v5/trade/order-algo", &[]);
        plan.operation = RateOperationClass::PlaceAlgoOrder;
        plan.domains[0].key.scope = self.user_domain(Some(format!(
            "authenticated_user+instrument:{instrument_id}"
        )));
        plan
    }

    /// A separate venue rate domain: /amend-algos is not ordinary /amend-order.
    /// Account+instrument, 20 requests per 2 seconds (no hidden retry).
    pub fn amend_algo_rest_plan(&self, instrument_id: &str) -> RateRequestPlan {
        let mut plan = self.private_rest_plan(
            "/api/v5/trade/amend-algos",
            &[("instId", instrument_id.to_owned())],
        );
        plan.operation = RateOperationClass::AmendAlgoOrder;
        plan
    }

    pub fn trade_rest_plan(
        &self,
        operation: RateOperationClass,
        instrument_id: &str,
        instrument_family: Option<&str>,
    ) -> RateRequestPlan {
        let trade_domain = match (operation, instrument_family) {
            (RateOperationClass::PlaceOrder, Some(_)) => RateDomainKind::TradePlaceFamily,
            (RateOperationClass::AmendOrder, Some(_)) => RateDomainKind::TradeAmendFamily,
            (RateOperationClass::CancelOrder, Some(_)) => RateDomainKind::TradeCancelFamily,
            (RateOperationClass::PlaceOrder, None) => RateDomainKind::TradePlaceInstrument,
            (RateOperationClass::AmendOrder, None) => RateDomainKind::TradeAmendInstrument,
            (RateOperationClass::CancelOrder, None) => RateDomainKind::TradeCancelInstrument,
            _ => RateDomainKind::WsOrderUser,
        };
        let trade_scope =
            self.user_domain(Some(instrument_family.unwrap_or(instrument_id).to_owned()));
        let mut domains = vec![RateWindowSpec {
            key: RateDomainKey {
                kind: trade_domain,
                endpoint: Some(
                    match operation {
                        RateOperationClass::PlaceOrder => "/api/v5/trade/order",
                        RateOperationClass::AmendOrder => "/api/v5/trade/amend-order",
                        RateOperationClass::CancelOrder => "/api/v5/trade/cancel-order",
                        _ => "trade",
                    }
                    .to_owned(),
                ),
                scope: trade_scope,
            },
            max_requests: TRADE_INSTRUMENT_LIMIT_PER_2S,
            window_ms: TRADE_WINDOW_MS,
        }];

        if matches!(
            operation,
            RateOperationClass::PlaceOrder | RateOperationClass::AmendOrder
        ) {
            let current_limit = self.lock_state().current_subaccount_limit_per_2s.max(1);
            domains.push(RateWindowSpec {
                key: RateDomainKey {
                    kind: RateDomainKind::SubaccountAggregate,
                    endpoint: None,
                    scope: self.user_domain(Some("authenticated_subaccount".to_owned())),
                },
                max_requests: current_limit,
                window_ms: TRADE_WINDOW_MS,
            });
        }

        RateRequestPlan { operation, domains }
    }

    pub fn ws_control_plan(
        &self,
        operation: RateOperationClass,
        connection_scope: impl Into<String>,
    ) -> RateRequestPlan {
        debug_assert!(matches!(
            operation,
            RateOperationClass::WsLogin
                | RateOperationClass::WsSubscribe
                | RateOperationClass::WsUnsubscribe
        ));
        RateRequestPlan {
            operation,
            domains: vec![RateWindowSpec {
                key: RateDomainKey {
                    kind: RateDomainKind::WsConnectionControl,
                    endpoint: None,
                    scope: Some(connection_scope.into()),
                },
                max_requests: WS_CONTROL_LIMIT_PER_HOUR,
                window_ms: WS_CONTROL_WINDOW_MS,
            }],
        }
    }

    pub fn ws_order_plan(
        &self,
        operation: RateOperationClass,
        instrument_id: &str,
        instrument_family: Option<&str>,
    ) -> RateRequestPlan {
        let rest_equivalent = match operation {
            RateOperationClass::WsPlaceOrder => RateOperationClass::PlaceOrder,
            RateOperationClass::WsAmendOrder => RateOperationClass::AmendOrder,
            RateOperationClass::WsCancelOrder => RateOperationClass::CancelOrder,
            _ => operation,
        };
        let mut plan = self.trade_rest_plan(rest_equivalent, instrument_id, instrument_family);
        plan.operation = operation;
        plan
    }

    pub fn admit(&self, plan: &RateRequestPlan) -> Result<(), Box<RateThrottleEvidence>> {
        let mut state = self.lock_state();
        Self::admit_locked(&mut state, plan, Instant::now())
    }

    pub fn record_exchange_throttle(
        &self,
        plan: &RateRequestPlan,
        exchange_code: &str,
        server_retry_after_ms: Option<u64>,
    ) -> RateThrottleEvidence {
        let now = Instant::now();
        let local_defer_ms = exchange_defer_ms(plan, exchange_code, server_retry_after_ms);
        let domain = select_exchange_domain(plan, exchange_code);
        let evidence = RateThrottleEvidence {
            schema: RATE_THROTTLE_SCHEMA_V1,
            source: RateThrottleSource::Exchange,
            exchange_code: Some(exchange_code.to_owned()),
            operation: plan.operation,
            domain: Box::new(domain_evidence(domain)),
            attempt_count: 1,
            local_defer_ms,
            server_retry_after_ms,
            request_sent: true,
            retryable: true,
            decision: RateDecision::Deferred,
        };

        let mut state = self.lock_state();
        let blocked_until = now + Duration::from_millis(local_defer_ms);
        for spec in &plan.domains {
            let window = state.windows.entry(spec.key.clone()).or_default();
            window.blocked_until = Some(
                window
                    .blocked_until
                    .map_or(blocked_until, |current| current.max(blocked_until)),
            );
        }
        state.last_throttle = Some(evidence.clone());
        evidence
    }

    pub fn update_subaccount_rate_limit(
        &self,
        current_per_2s: u32,
        next_per_2s: Option<u32>,
        observed_at_ms: u64,
    ) {
        let mut state = self.lock_state();
        state.current_subaccount_limit_per_2s = current_per_2s.max(1);
        state.next_subaccount_limit_per_2s = next_per_2s.filter(|value| *value > 0);
        state.exchange_rate_limit_observed_at_ms = Some(observed_at_ms);
    }

    pub fn snapshot(&self) -> RateBudgetSnapshot {
        let state = self.lock_state();
        RateBudgetSnapshot {
            schema: RATE_BUDGET_SNAPSHOT_SCHEMA_V1,
            tracked_domains: state.windows.len(),
            current_subaccount_limit_per_2s: state.current_subaccount_limit_per_2s,
            next_subaccount_limit_per_2s: state.next_subaccount_limit_per_2s,
            exchange_rate_limit_observed_at_ms: state.exchange_rate_limit_observed_at_ms,
            last_throttle: state.last_throttle.clone(),
            late_wakeups: state.late_wakeups,
            total_local_wait_us: state.total_local_wait_us,
            local_wait_count: state.local_wait_count,
            algo_pending_wait_us: state.algo_pending_wait_us,
            algo_pending_wait_count: state.algo_pending_wait_count,
        }
    }

    #[cfg(test)]
    fn admit_at(
        &self,
        plan: &RateRequestPlan,
        now: Instant,
    ) -> Result<(), Box<RateThrottleEvidence>> {
        Self::admit_locked(&mut self.lock_state(), plan, now)
    }

    /// Optimistic feasibility check only. No permits are consumed here:
    /// each signed GET must still pass admission against the live window.
    pub(crate) fn check_private_batch(
        &self,
        path: &str,
        requests: usize,
        deadline: Instant,
    ) -> Result<(), Box<RateThrottleEvidence>> {
        let plan = self.private_rest_plan(path, &[]);
        let mut state = self.lock_state();
        let now = Instant::now();
        let Some((spec, delay)) = Self::constraint(&mut state, &plan, now, requests) else {
            return Ok(());
        };
        if delay >= deadline.saturating_duration_since(now) {
            return Err(Self::local_throttle(&mut state, &plan, spec, delay));
        }
        Ok(())
    }

    fn constraint<'a>(
        state: &mut RateBudgetState,
        plan: &'a RateRequestPlan,
        now: Instant,
        requests: usize,
    ) -> Option<(&'a RateWindowSpec, Duration)> {
        let mut constraining = None;
        for spec in &plan.domains {
            let window = state.windows.entry(spec.key.clone()).or_default();
            prune(window, spec.window_ms, now);
            let mut delay = window
                .blocked_until
                .map(|until| until.saturating_duration_since(now))
                .unwrap_or_default();
            // The Nth expiring attempt frees the Nth missing slot. For a
            // batch larger than the limit, at least one full window is needed.
            let capacity = spec.max_requests as usize;
            let horizon = Duration::from_millis(spec.window_ms);
            if requests > capacity {
                delay = delay.max(horizon);
            } else if let Some(index) = (window.attempts.len() + requests).checked_sub(capacity + 1)
            {
                let release = window.attempts[index] + horizon;
                delay = delay.max(release.saturating_duration_since(now));
            }
            if !delay.is_zero() && constraining.is_none_or(|(_, current)| delay > current) {
                constraining = Some((spec, delay));
            }
        }
        constraining
    }

    fn local_throttle(
        state: &mut RateBudgetState,
        plan: &RateRequestPlan,
        spec: &RateWindowSpec,
        delay: Duration,
    ) -> Box<RateThrottleEvidence> {
        let evidence = RateThrottleEvidence {
            schema: RATE_THROTTLE_SCHEMA_V1,
            source: RateThrottleSource::LocalBudget,
            exchange_code: None,
            operation: plan.operation,
            domain: Box::new(domain_evidence(spec)),
            attempt_count: 1,
            local_defer_ms: duration_ms_ceil(delay).clamp(1, MAX_LOCAL_DEFER_MS),
            server_retry_after_ms: None,
            request_sent: false,
            retryable: true,
            decision: RateDecision::Deferred,
        };
        state.last_throttle = Some(evidence.clone());
        Box::new(evidence)
    }

    fn admit_locked(
        state: &mut RateBudgetState,
        plan: &RateRequestPlan,
        now: Instant,
    ) -> Result<(), Box<RateThrottleEvidence>> {
        if let Some((spec, delay)) = Self::constraint(state, plan, now, 1) {
            return Err(Self::local_throttle(state, plan, spec, delay));
        }

        for spec in &plan.domains {
            state
                .windows
                .entry(spec.key.clone())
                .or_default()
                .attempts
                .push_back(now);
        }
        Ok(())
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, RateBudgetState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn prune(window: &mut RateWindowState, window_ms: u64, now: Instant) {
    let horizon = Duration::from_millis(window_ms);
    while window
        .attempts
        .front()
        .is_some_and(|attempt| now.duration_since(*attempt) >= horizon)
    {
        window.attempts.pop_front();
    }
}

fn duration_ms_ceil(duration: Duration) -> u64 {
    let millis = duration.as_millis();
    u64::try_from(millis)
        .unwrap_or(u64::MAX)
        .saturating_add((!duration.subsec_nanos().is_multiple_of(1_000_000)) as u64)
}

fn domain_evidence(spec: &RateWindowSpec) -> RateDomainEvidence {
    RateDomainEvidence {
        kind: spec.key.kind,
        endpoint: spec.key.endpoint.clone(),
        scope: spec.key.scope.clone(),
        local_max_requests: spec.max_requests,
        local_window_ms: spec.window_ms,
    }
}

fn select_exchange_domain<'a>(
    plan: &'a RateRequestPlan,
    exchange_code: &str,
) -> &'a RateWindowSpec {
    if exchange_code == SUBACCOUNT_RATE_LIMIT_CODE
        && let Some(domain) = plan
            .domains
            .iter()
            .find(|domain| domain.key.kind == RateDomainKind::SubaccountAggregate)
    {
        return domain;
    }
    plan.domains
        .first()
        .expect("rate request plan always has at least one domain")
}

fn exchange_defer_ms(
    plan: &RateRequestPlan,
    exchange_code: &str,
    server_retry_after_ms: Option<u64>,
) -> u64 {
    let local = if exchange_code == SUBACCOUNT_RATE_LIMIT_CODE {
        TRADE_WINDOW_MS
    } else {
        plan.domains
            .iter()
            .map(|domain| domain.window_ms)
            .max()
            .unwrap_or(LOCAL_FALLBACK_WINDOW_MS)
            .clamp(250, TRADE_WINDOW_MS)
    };
    server_retry_after_ms
        .map_or(local, |server| server.max(local))
        .clamp(1, MAX_LOCAL_DEFER_MS)
}

fn public_rest_policy(path: &str, params: &[(&str, String)]) -> (u32, u64, Option<String>) {
    let (max_requests, window_ms) = match path {
        "/api/v5/public/time" => (5, 2_000),
        "/api/v5/public/instruments" => (10, 2_000),
        "/api/v5/market/ticker" => (10, 2_000),
        "/api/v5/market/tickers" => (20, 2_000),
        "/api/v5/market/trades" => (100, 2_000),
        "/api/v5/public/mark-price" => (10, 2_000),
        "/api/v5/market/index-tickers" => (10, 2_000),
        "/api/v5/public/funding-rate" => (10, 2_000),
        "/api/v5/public/funding-rate-history" => (10, 2_000),
        "/api/v5/public/settlement-history" | "/api/v5/public/delivery-exercise-history" => {
            (40, 2_000)
        }
        "/api/v5/public/open-interest" => (10, 2_000),
        "/api/v5/rubik/stat/contracts/open-interest-history" => (10, 2_000),
        "/api/v5/market/history-candles" => (10, 2_000),
        "/api/v5/public/price-limit" => (10, 2_000),
        "/api/v5/system/status" => (1, 1_000),
        _ => (LOCAL_FALLBACK_LIMIT, LOCAL_FALLBACK_WINDOW_MS),
    };
    let scope = match path {
        "/api/v5/public/funding-rate-history"
        | "/api/v5/rubik/stat/contracts/open-interest-history" => param(params, "instId")
            .map(|value| format!("public_ip+instrument:{value}"))
            .or_else(|| Some("public_ip".to_owned())),
        "/api/v5/public/settlement-history" => param(params, "instFamily")
            .map(|family| format!("public_ip+family:{family}"))
            .or_else(|| Some("public_ip".to_owned())),
        "/api/v5/public/delivery-exercise-history" => {
            match (param(params, "instType"), param(params, "instFamily")) {
                (Some(kind), Some(family)) => {
                    Some(format!("public_ip+type:{kind}+family:{family}"))
                }
                _ => Some("public_ip".to_owned()),
            }
        }
        _ => Some("public_ip".to_owned()),
    };
    (max_requests, window_ms, scope)
}

fn private_rest_policy(path: &str, params: &[(&str, String)]) -> (u32, u64, Option<String>) {
    let scope = if path == "/api/v5/account/instruments" {
        param(params, "instType").map(|value| format!("authenticated_user+inst_type:{value}"))
    } else if matches!(
        path,
        "/api/v5/trade/order" | "/api/v5/trade/cancel-algos" | "/api/v5/trade/amend-algos"
    ) {
        param(params, "instId").map(|value| format!("authenticated_user+instrument:{value}"))
    } else {
        Some("authenticated_user".to_owned())
    };
    let (max_requests, window_ms) = match path {
        "/api/v5/account/config" => (5, 2_000),
        "/api/v5/account/instruments" => (20, 2_000),
        "/api/v5/account/max-size" => (20, 2_000),
        "/api/v5/account/leverage-info" => (20, 2_000),
        "/api/v5/account/trade-fee" => (5, 2_000),
        "/api/v5/account/balance" => (10, 2_000),
        "/api/v5/account/positions" => (10, 2_000),
        "/api/v5/account/account-position-risk" => (10, 2_000),
        "/api/v5/account/position-builder" => (2, 2_000),
        "/api/v5/account/positions-history" => (10, 2_000),
        "/api/v5/asset/balances" => (6, 1_000),
        "/api/v5/trade/orders-pending" => (60, 2_000),
        ALGO_PENDING_PATH => (20, 2_000),
        "/api/v5/trade/cancel-algos" => (20, 2_000),
        "/api/v5/trade/amend-algos" => (20, 2_000),
        "/api/v5/trade/order-algo" => (20, 2_000),
        "/api/v5/trade/orders-history" => (40, 2_000),
        "/api/v5/trade/orders-history-archive" => (20, 2_000),
        "/api/v5/trade/fills" => (60, 2_000),
        "/api/v5/trade/fills-history" => (10, 2_000),
        "/api/v5/account/bills" => (5, 1_000),
        "/api/v5/account/bills-archive" => (5, 2_000),
        "/api/v5/trade/account-rate-limit" => (1, 1_000),
        "/api/v5/trade/order" => (60, 2_000),
        _ => (LOCAL_FALLBACK_LIMIT, LOCAL_FALLBACK_WINDOW_MS),
    };
    (max_requests, window_ms, scope)
}

fn param<'a>(params: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find_map(|(candidate, value)| (*candidate == key).then_some(value.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queued_public_read_respects_same_budget_and_waits_without_sending() {
        let budget = RateBudget::new();
        let plan = budget.public_rest_plan("/api/v5/market/history-candles", &[]);
        for _ in 0..10 {
            budget.admit(&plan).expect("within documented venue budget");
        }
        let deferred = budget.admit_wait(&plan, Duration::ZERO).await.unwrap_err();
        assert_eq!(deferred.source, RateThrottleSource::LocalBudget);
        assert!(!deferred.request_sent);
        assert_eq!(deferred.domain.local_max_requests, 10);
        assert_eq!(deferred.domain.local_window_ms, 2_000);
        let started = Instant::now();
        budget
            .admit_wait(&plan, Duration::from_secs(4))
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(1_500));
        let snapshot = budget.snapshot();
        assert!(snapshot.local_wait_count > 0);
        assert!(snapshot.total_local_wait_us > 0);
        assert_eq!(snapshot.algo_pending_wait_count, 0);
        assert_eq!(snapshot.algo_pending_wait_us, 0);
    }

    #[test]
    fn inventory_feasibility_uses_the_last_required_slot_and_exchange_cooldown() {
        let budget = RateBudget::new();
        let path = "/api/v5/trade/orders-algo-pending";
        let plan = budget.private_rest_plan(path, &[]);
        let start = Instant::now();
        for _ in 0..8 {
            budget.admit_at(&plan, start).unwrap();
        }
        for _ in 0..8 {
            budget
                .admit_at(&plan, start + Duration::from_millis(800))
                .unwrap();
        }
        let now = start + Duration::from_millis(1000);
        let mut state = budget.lock_state();
        let delay = |state: &mut RateBudgetState, count| {
            RateBudget::constraint(state, &plan, now, count).map(|(_, wait)| wait)
        };
        assert_eq!(delay(&mut state, 4), None);
        assert_eq!(delay(&mut state, 8), Some(Duration::from_secs(1)));
        assert_eq!(delay(&mut state, 16), Some(Duration::from_millis(1800)));
        state
            .windows
            .get_mut(&plan.domains[0].key)
            .unwrap()
            .blocked_until = Some(now + Duration::from_secs(3));
        assert_eq!(delay(&mut state, 16), Some(Duration::from_secs(3)));
        assert_eq!(state.windows[&plan.domains[0].key].attempts.len(), 16);
    }

    #[tokio::test]
    async fn delayed_wakeup_does_not_consume_a_released_slot_after_expiry() {
        let budget = RateBudget::new();
        let mut plan = budget.private_rest_plan("/api/v5/trade/orders-algo-pending", &[]);
        plan.domains[0].max_requests = 1;
        plan.domains[0].window_ms = 50;
        budget.admit(&plan).unwrap();
        let wait = budget.admit_wait(&plan, Duration::from_millis(100));
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
        // Resume only after BOTH the venue window and our caller budget expire.
        tokio::time::sleep(Duration::from_millis(120)).await;
        let error = wait.await.unwrap_err();
        assert_eq!(error.source, RateThrottleSource::LocalBudget);
        assert!(!error.request_sent);
        let snapshot = budget.snapshot();
        assert_eq!(snapshot.local_wait_count, 1);
        assert_eq!(snapshot.late_wakeups, 1);
        assert!(snapshot.total_local_wait_us >= 100_000);
        assert_eq!(snapshot.algo_pending_wait_count, snapshot.local_wait_count);
        assert_eq!(snapshot.algo_pending_wait_us, snapshot.total_local_wait_us);
        budget.admit(&plan).expect("next caller has a free slot");
    }

    #[test]
    fn authenticated_user_buckets_are_isolated_but_public_ip_is_shared() {
        let root = RateBudget::new();
        let a_observer = root.for_authenticated_user("uid-a");
        let a_executor = root.for_authenticated_user("uid-a");
        let b_observer = root.for_authenticated_user("uid-b");
        let config_a = a_observer.private_rest_plan("/api/v5/account/config", &[]);
        let config_b = b_observer.private_rest_plan("/api/v5/account/config", &[]);
        assert_ne!(config_a.domains[0].key, config_b.domains[0].key);
        for _ in 0..5 {
            a_observer.admit(&config_a).unwrap();
        }
        assert!(!a_executor.admit(&config_a).unwrap_err().request_sent);
        for _ in 0..5 {
            b_observer.admit(&config_b).unwrap();
        }
        assert!(!b_observer.admit(&config_b).unwrap_err().request_sent);

        let a_place =
            a_observer.trade_rest_plan(RateOperationClass::PlaceOrder, "BTC-USDT-SWAP", None);
        let b_place =
            b_observer.trade_rest_plan(RateOperationClass::PlaceOrder, "BTC-USDT-SWAP", None);
        assert_ne!(a_place.domains[0].key, b_place.domains[0].key);
        assert_ne!(a_place.domains[1].key, b_place.domains[1].key);

        let public_a = a_observer.public_rest_plan("/api/v5/public/time", &[]);
        let public_b = b_observer.public_rest_plan("/api/v5/public/time", &[]);
        assert_eq!(public_a.domains[0].key, public_b.domains[0].key);
        for _ in 0..5 {
            a_observer.admit(&public_a).unwrap();
        }
        assert!(!b_observer.admit(&public_b).unwrap_err().request_sent);
    }

    #[test]
    fn rest_endpoints_are_bounded_in_distinct_named_domains() {
        let budget = RateBudget::new();
        let config = budget.private_rest_plan("/api/v5/account/config", &[]);
        let positions = budget.private_rest_plan("/api/v5/account/positions", &[]);
        let position_risk = budget.private_rest_plan("/api/v5/account/account-position-risk", &[]);
        let position_builder = budget.private_rest_plan("/api/v5/account/position-builder", &[]);
        assert_ne!(config.domains[0].key, positions.domains[0].key);
        assert_eq!(position_risk.domains[0].max_requests, 10);
        assert_eq!(position_builder.domains[0].max_requests, 2);
        assert_eq!(position_builder.domains[0].window_ms, 2_000);
        assert_eq!(position_risk.domains[0].window_ms, 2_000);
        assert_eq!(config.domains[0].key.kind, RateDomainKind::PrivateRestUser);
        assert_eq!(positions.domains[0].max_requests, 10);
    }

    #[test]
    fn funding_balance_endpoint_uses_documented_user_budget() {
        let budget = RateBudget::new();
        let plan = budget.private_rest_plan("/api/v5/asset/balances", &[]);
        assert_eq!(plan.domains.len(), 1);
        assert_eq!(plan.domains[0].key.kind, RateDomainKind::PrivateRestUser);
        assert_eq!(
            plan.domains[0].key.scope.as_deref(),
            Some("authenticated_user")
        );
        assert_eq!(plan.domains[0].max_requests, 6);
        assert_eq!(plan.domains[0].window_ms, 1_000);
    }

    #[test]
    fn recent_order_history_uses_documented_user_budget_for_both_instrument_types() {
        let budget = RateBudget::new();
        let swap = budget.private_rest_plan(
            "/api/v5/trade/orders-history",
            &[("instType", "SWAP".to_owned())],
        );
        let futures = budget.private_rest_plan(
            "/api/v5/trade/orders-history",
            &[("instType", "FUTURES".to_owned())],
        );
        assert_eq!(swap.domains[0].max_requests, 40);
        assert_eq!(swap.domains[0].window_ms, 2_000);
        assert_eq!(swap.domains[0].key.kind, RateDomainKind::PrivateRestUser);
        assert_eq!(swap.domains[0].key, futures.domains[0].key);
        budget
            .admit(&swap)
            .expect("first recent order read admitted");
        budget
            .admit(&futures)
            .expect("second recent order read admitted");
    }

    #[test]
    fn protective_algo_reads_share_named_per_user_budget() {
        let budget = RateBudget::new();
        let swap = budget.private_rest_plan(
            "/api/v5/trade/orders-algo-pending",
            &[("instType", "SWAP".to_owned())],
        );
        let futures = budget.private_rest_plan(
            "/api/v5/trade/orders-algo-pending",
            &[("instType", "FUTURES".to_owned())],
        );
        assert_eq!(swap.domains[0].max_requests, 20);
        assert_eq!(swap.domains[0].window_ms, 2_000);
        assert_eq!(swap.domains[0].key, futures.domains[0].key);
        assert_eq!(
            budget
                .private_rest_plan("/api/v5/trade/order-algo", &[])
                .domains[0]
                .max_requests,
            20
        );
        budget
            .admit(&swap)
            .expect("SWAP pending algo read admitted");
        budget
            .admit(&futures)
            .expect("FUTURES pending algo read admitted");
    }

    #[test]
    fn documented_history_endpoint_budgets_are_not_exceeded() {
        let budget = RateBudget::new();
        let positions = budget.private_rest_plan("/api/v5/account/positions-history", &[]);
        let recent_orders = budget.private_rest_plan("/api/v5/trade/orders-history", &[]);
        let orders = budget.private_rest_plan("/api/v5/trade/orders-history-archive", &[]);
        let fills = budget.private_rest_plan("/api/v5/trade/fills-history", &[]);
        let recent_fills = budget.private_rest_plan("/api/v5/trade/fills", &[]);
        let bills = budget.private_rest_plan("/api/v5/account/bills-archive", &[]);
        let recent_bills = budget.private_rest_plan("/api/v5/account/bills", &[]);
        assert_eq!(recent_bills.domains[0].max_requests, 5);
        assert_eq!(recent_bills.domains[0].window_ms, 1_000);
        assert_ne!(recent_bills.domains[0].key, bills.domains[0].key);
        assert_eq!(recent_fills.domains[0].max_requests, 60);
        assert_eq!(recent_fills.domains[0].window_ms, 2_000);
        assert_ne!(recent_fills.domains[0].key, fills.domains[0].key);
        let spot = budget.private_rest_plan("/api/v5/trade/fills", &[("instType", "SPOT".into())]);
        assert_eq!(recent_fills.domains[0].key, spot.domains[0].key);
        assert_eq!(positions.domains[0].max_requests, 10);
        assert_eq!(recent_orders.domains[0].max_requests, 40);
        assert_eq!(recent_orders.domains[0].window_ms, 2_000);
        assert_eq!(orders.domains[0].max_requests, 20);
        assert_eq!(fills.domains[0].max_requests, 10);
        assert_eq!(bills.domains[0].max_requests, 5);
        assert!(
            positions
                .domains
                .iter()
                .all(|domain| domain.window_ms == 2_000)
        );
        assert!(
            orders
                .domains
                .iter()
                .all(|domain| domain.window_ms == 2_000)
        );
        assert!(fills.domains.iter().all(|domain| domain.window_ms == 2_000));
        assert!(bills.domains.iter().all(|domain| domain.window_ms == 2_000));
    }

    #[test]
    fn stage2_research_endpoints_use_documented_rate_domains() {
        let budget = RateBudget::new();
        let trades = budget.public_rest_plan(
            "/api/v5/market/trades",
            &[("instId", "BTC-USDT-SWAP".to_owned())],
        );
        assert_eq!(trades.domains[0].max_requests, 100);
        assert_eq!(trades.domains[0].window_ms, 2_000);
        assert_eq!(trades.domains[0].key.scope.as_deref(), Some("public_ip"));

        let funding_btc = budget.public_rest_plan(
            "/api/v5/public/funding-rate-history",
            &[("instId", "BTC-USDT-SWAP".to_owned())],
        );
        let funding_eth = budget.public_rest_plan(
            "/api/v5/public/funding-rate-history",
            &[("instId", "ETH-USDT-SWAP".to_owned())],
        );
        assert_eq!(funding_btc.domains[0].max_requests, 10);
        assert_eq!(funding_btc.domains[0].window_ms, 2_000);
        assert_ne!(funding_btc.domains[0].key, funding_eth.domains[0].key);

        let oi_btc = budget.public_rest_plan(
            "/api/v5/rubik/stat/contracts/open-interest-history",
            &[("instId", "BTC-USDT-SWAP".to_owned())],
        );
        let oi_eth = budget.public_rest_plan(
            "/api/v5/rubik/stat/contracts/open-interest-history",
            &[("instId", "ETH-USDT-SWAP".to_owned())],
        );
        assert_eq!(oi_btc.domains[0].max_requests, 10);
        assert_eq!(oi_btc.domains[0].window_ms, 2_000);
        assert_ne!(oi_btc.domains[0].key, oi_eth.domains[0].key);
    }

    #[test]
    fn futures_lifecycle_history_uses_documented_independent_rate_domains() {
        let budget = RateBudget::new();
        let settlement = |family: &str| {
            budget.public_rest_plan(
                "/api/v5/public/settlement-history",
                &[("instFamily", family.to_owned())],
            )
        };
        let delivery = |kind: &str, family: &str| {
            budget.public_rest_plan(
                "/api/v5/public/delivery-exercise-history",
                &[
                    ("instType", kind.to_owned()),
                    ("instFamily", family.to_owned()),
                ],
            )
        };
        let daily = settlement("BTC-USDT");
        let final_price = delivery("FUTURES", "BTC-USDT");
        assert_ne!(daily.domains[0].key, final_price.domains[0].key);
        assert_ne!(daily.domains[0].key, settlement("ETH-USDT").domains[0].key);
        assert_ne!(
            final_price.domains[0].key,
            delivery("OPTION", "BTC-USDT").domains[0].key
        );
        assert_ne!(
            final_price.domains[0].key,
            delivery("FUTURES", "ETH-USDT").domains[0].key
        );
        let at = Instant::now();
        for plan in [daily, final_price] {
            assert_eq!(plan.domains[0].max_requests, 40);
            assert_eq!(plan.domains[0].window_ms, 2_000);
            for _ in 0..40 {
                budget.admit_at(&plan, at).unwrap();
            }
            assert!(budget.admit_at(&plan, at).is_err());
        }
    }

    #[test]
    fn distinct_instrument_oi_history_requests_do_not_share_one_request_fallback_budget() {
        let budget = RateBudget::new();
        let now = Instant::now();
        for instrument in [
            "BTC-USD_UM_XPERP-310404",
            "BTC-USD_UM-261030",
            "BTC-USD_UM-261127",
            "BTC-USD_UM-261225",
        ] {
            let plan = budget.public_rest_plan(
                "/api/v5/rubik/stat/contracts/open-interest-history",
                &[("instId", instrument.to_owned())],
            );
            budget
                .admit_at(&plan, now)
                .expect("documented IP+instrument budget admits distinct instruments");
        }
    }

    #[test]
    fn protective_algo_amend_has_independent_exact_user_instrument_rate_domain() {
        let rate = RateBudget::new();
        let spot = rate.place_algo_rest_plan("BTC-USDT");
        let other = rate.place_algo_rest_plan("ETH-USDT");
        let read = rate.private_rest_plan("/api/v5/trade/order-algo", &[]);
        assert_eq!(spot.operation, RateOperationClass::PlaceAlgoOrder);
        assert_eq!(spot.domains[0].max_requests, 20);
        assert_eq!(spot.domains[0].window_ms, 2_000);
        assert_ne!(spot.domains[0].key, read.domains[0].key);
        assert_ne!(spot.domains[0].key, other.domains[0].key);
        let btc = rate.amend_algo_rest_plan("BTC-USDT-SWAP");
        let eth = rate.amend_algo_rest_plan("ETH-USDT-SWAP");
        assert_eq!(btc.operation, RateOperationClass::AmendAlgoOrder);
        assert_eq!(btc.domains.len(), 1);
        assert_eq!(btc.domains[0].max_requests, 20);
        assert_eq!(btc.domains[0].window_ms, 2_000);
        assert_eq!(btc.domains[0].key.kind, RateDomainKind::PrivateRestUser);
        assert_ne!(btc.domains[0].key, eth.domains[0].key);
        assert_ne!(
            btc.domains[0].key,
            rate.trade_rest_plan(RateOperationClass::AmendOrder, "BTC-USDT-SWAP", None)
                .domains[0]
                .key
        );
    }

    #[test]
    fn documented_bulk_tickers_budget_is_bounded() {
        let budget = RateBudget::new();
        let plan =
            budget.public_rest_plan("/api/v5/market/tickers", &[("instType", "SWAP".to_owned())]);
        assert_eq!(plan.domains[0].key.kind, RateDomainKind::PublicRestIp);
        assert_eq!(plan.domains[0].max_requests, 20);
        assert_eq!(plan.domains[0].window_ms, 2_000);
    }

    #[test]
    fn local_budget_returns_typed_defer_without_sending_request() {
        let budget = RateBudget::new();
        let plan = RateRequestPlan {
            operation: RateOperationClass::PrivateRestRead,
            domains: vec![RateWindowSpec {
                key: RateDomainKey {
                    kind: RateDomainKind::PrivateRestUser,
                    endpoint: Some("/test".to_owned()),
                    scope: Some("authenticated_user".to_owned()),
                },
                max_requests: 1,
                window_ms: 1_000,
            }],
        };
        let now = Instant::now();
        budget.admit_at(&plan, now).expect("first admitted");
        let evidence = budget
            .admit_at(&plan, now + Duration::from_millis(1))
            .expect_err("second deferred");
        assert_eq!(evidence.source, RateThrottleSource::LocalBudget);
        assert_eq!(evidence.decision, RateDecision::Deferred);
        assert!(!evidence.request_sent);
        assert!(evidence.retryable);
        assert_eq!(evidence.server_retry_after_ms, None);
        assert!(evidence.local_defer_ms > 0);
    }

    #[test]
    fn place_and_amend_share_parallel_subaccount_budget_but_cancel_does_not() {
        let budget = RateBudget::new();
        let place = budget.trade_rest_plan(RateOperationClass::PlaceOrder, "DOGE-USDT-SWAP", None);
        let amend = budget.trade_rest_plan(RateOperationClass::AmendOrder, "DOGE-USDT-SWAP", None);
        let cancel =
            budget.trade_rest_plan(RateOperationClass::CancelOrder, "DOGE-USDT-SWAP", None);
        assert!(
            place
                .domains
                .iter()
                .any(|domain| { domain.key.kind == RateDomainKind::SubaccountAggregate })
        );
        assert!(
            amend
                .domains
                .iter()
                .any(|domain| { domain.key.kind == RateDomainKind::SubaccountAggregate })
        );
        assert!(
            !cancel
                .domains
                .iter()
                .any(|domain| { domain.key.kind == RateDomainKind::SubaccountAggregate })
        );
    }

    #[test]
    fn exchange_50061_is_attributed_to_subaccount_domain_without_fake_retry_after() {
        let budget = RateBudget::new();
        let plan = budget.trade_rest_plan(RateOperationClass::PlaceOrder, "DOGE-USDT-SWAP", None);
        let evidence = budget.record_exchange_throttle(&plan, SUBACCOUNT_RATE_LIMIT_CODE, None);
        assert_eq!(evidence.source, RateThrottleSource::Exchange);
        assert_eq!(evidence.domain.kind, RateDomainKind::SubaccountAggregate);
        assert_eq!(evidence.exchange_code.as_deref(), Some("50061"));
        assert_eq!(evidence.server_retry_after_ms, None);
        assert_eq!(evidence.local_defer_ms, 2_000);
        assert!(evidence.request_sent);
    }

    #[test]
    fn account_rate_limit_evidence_updates_dynamic_subaccount_capacity() {
        let budget = RateBudget::new();
        budget.update_subaccount_rate_limit(2_000, Some(1_750), 1_790_000_000_000);
        let snapshot = budget.snapshot();
        assert_eq!(snapshot.current_subaccount_limit_per_2s, 2_000);
        assert_eq!(snapshot.next_subaccount_limit_per_2s, Some(1_750));
        assert_eq!(
            snapshot.exchange_rate_limit_observed_at_ms,
            Some(1_790_000_000_000)
        );
        let plan = budget.trade_rest_plan(RateOperationClass::AmendOrder, "DOGE-USDT-SWAP", None);
        let aggregate = plan
            .domains
            .iter()
            .find(|domain| domain.key.kind == RateDomainKind::SubaccountAggregate)
            .expect("aggregate domain");
        assert_eq!(aggregate.max_requests, 2_000);
    }

    #[test]
    fn websocket_control_is_connection_scoped_and_bounded_to_documented_hourly_budget() {
        let budget = RateBudget::new();
        let plan = budget.ws_control_plan(RateOperationClass::WsSubscribe, "public-generation-7");
        assert_eq!(plan.domains.len(), 1);
        assert_eq!(
            plan.domains[0].key.kind,
            RateDomainKind::WsConnectionControl
        );
        assert_eq!(plan.domains[0].max_requests, 480);
        assert_eq!(plan.domains[0].window_ms, 3_600_000);
        assert_eq!(
            plan.domains[0].key.scope.as_deref(),
            Some("public-generation-7")
        );
    }
}
