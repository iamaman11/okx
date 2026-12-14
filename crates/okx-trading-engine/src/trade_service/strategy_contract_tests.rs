//! Public Strategies routing against the real registry and SQL owner. Recorded
//! HTTP/WS ports provide delivery only; no strategy or money owner is replaced.
use super::*;
use crate::accounts::{native_trade_contracts::fixture as native, recorded_support};
use okx_ipc_contracts::{
    AgentOperation, AgentRequest, AgentResponse, AgentResponseStatus, DataQuality,
};

const INSTANCE: &str = "ema_contract";

struct Fixture {
    native: native::NativeFixture,
    ctx: crate::query::DispatchContext,
    feed: Arc<recorded_support::RecordedAccountHttp>,
    owner: Arc<AccountResources>,
}

impl Fixture {
    async fn new() -> Self {
        let native = native::fixture().await;
        let owner = native._account.clone();
        let feed = native.feed.clone();
        let ctx = crate::query::DispatchContext {
            finance: crate::finance_dispatch::FinanceDispatch::ready(
                native.registry.clone(),
                native.trade.clone(),
            ),
        };
        Self {
            native,
            ctx,
            feed,
            owner,
        }
    }

    async fn authority(&self, paused: bool) {
        let mut authority = self.native.authority.clone();
        authority.state.revision += 1;
        authority.state.accounts[0].policy_revision = authority.state.revision;
        authority.state.accounts[0].explicit_pause = paused;
        authority.issued_at_ms = jiff::Timestamp::now().as_millisecond() as _;
        self.ctx
            .finance
            .trade()
            .unwrap()
            .update_governance(&authority)
            .await
            .unwrap();
    }

    async fn operation(&self, operation: AgentOperation, account: Option<&str>) -> AgentResponse {
        crate::query::dispatch(
            &self.ctx,
            &AgentRequest {
                schema: okx_ipc_contracts::AGENT_REQUEST_SCHEMA_V1.into(),
                request_id: "strategy-contract-request".into(),
                account: account.map(str::to_owned),
                operation,
            },
        )
        .await
    }

    async fn request(&self, request: StrategyRequest) -> AgentResponse {
        self.operation(
            AgentOperation::Strategies { request },
            Some(&self.owner.configuration.alias),
        )
        .await
    }

    async fn finish(self) {
        let Self {
            native,
            ctx,
            owner,
            feed,
        } = self;
        drop(ctx);
        drop(owner);
        drop(feed);
        native.finish().await;
    }
}

fn create(key: &str) -> StrategyRequest {
    StrategyRequest::Create {
        idempotency_key: key.into(),
        instance_id: INSTANCE.into(),
        definition_id: "ema_cross_v1".into(),
        version: 1,
        parameters: json!({"fast":10,"slow":20}),
        instruments: vec!["BTC-USDT-SWAP".into()],
        timeframe_ms: 60_000,
        budget_usd: "2".into(),
    }
}
fn update(key: &str, revision: u64) -> StrategyRequest {
    StrategyRequest::Update {
        idempotency_key: key.into(),
        instance_id: INSTANCE.into(),
        expected_revision: revision,
        parameters: json!({"fast":5,"slow":30}),
        budget_usd: "3".into(),
        instruments: None,
        timeframe_ms: None,
    }
}

#[tokio::test]
async fn unsupported_live_timeframe_is_rejected_before_strategy_creation() {
    let fixture = Fixture::new().await;
    let financial_before = money(&fixture).await;
    let mut invalid = create("unsupported_interval_create");
    if let StrategyRequest::Create { timeframe_ms, .. } = &mut invalid {
        *timeframe_ms = 1_000;
    }
    rejected(fixture.request(invalid).await, "INVALID_COMMAND");
    let mut invalid_update = update("unsupported_interval_update", 1);
    if let StrategyRequest::Update { timeframe_ms, .. } = &mut invalid_update {
        *timeframe_ms = Some(1_000);
    }
    rejected(fixture.request(invalid_update).await, "INVALID_COMMAND");
    assert_eq!(money(&fixture).await, financial_before);
    fixture.finish().await;
}

#[test]
fn strategy_diagnostics_publish_reason_codes_not_source_error_text() {
    assert_eq!(
        safe_strategy_reason("ANALYTICS_SOURCE_NOT_READY"),
        "ANALYTICS_SOURCE_NOT_READY"
    );
    assert_eq!(
        safe_strategy_reason("HTTP 403 source body"),
        "STRATEGY_TURN_FAILED"
    );
}
fn completed_data(response: AgentResponse) -> Value {
    assert_eq!(response.request_id, "strategy-contract-request");
    assert_eq!(
        response.status,
        AgentResponseStatus::Completed,
        "{:?}",
        response.failure
    );
    assert!(response.failure.is_none());
    response.result.unwrap()["data"].clone()
}
fn rejected(response: AgentResponse, code: &str) {
    assert_eq!(response.status, AgentResponseStatus::Rejected);
    assert_eq!(response.quality, DataQuality::NotReady);
    assert!(response.result.is_none());
    assert_eq!(response.failure.unwrap().code, code);
}
async fn money(fixture: &Fixture) -> Value {
    let owner = &fixture.native.owner;
    let account = fixture.native.config.account_key.wire();
    let report = owner
        .finance_report(
            account.clone(),
            okx_trade_execution::FinanceReportQuery {
                from: i64::MIN,
                through: i64::MAX,
                instances: vec![],
                currencies: vec![],
                view: okx_trade_execution::FinanceReportView::Summary,
            },
            deadline(),
        )
        .await
        .unwrap();
    json!({
        "finance_revision": report.revision,
        "finance": report.entries,
        "lots": owner.active_lots(account.clone(), "BTC-USDT-SWAP".into(), deadline()).await.unwrap(),
        "intents": owner.reconcilable_intents_page(account.clone(), 100, 0, deadline()).await.unwrap(),
        "fills": owner.source_cursor(std::time::Instant::now() + std::time::Duration::from_secs(10), account.clone(), "fills".into(), "SWAP".into()).await.unwrap(),
        "bills": owner.source_cursor(std::time::Instant::now() + std::time::Duration::from_secs(10), account, "bills".into(), "account".into()).await.unwrap(),
    })
}

#[tokio::test]
async fn public_strategy_lifecycle_replays_cas_and_read_models_preserve_money() {
    Box::pin(strategy_lifecycle_witness(false)).await;
}

#[tokio::test]
async fn composed_strategy_lifecycle_preserves_immutable_versions_and_explicit_activation() {
    Box::pin(strategy_lifecycle_witness(true)).await;
}

fn composed_parameters(period: usize) -> Value {
    json!({
        "steps":[
            {"op":"close"},
            {"op":"rolling_mean","input":0,"period":period},
            {"op":"lag","input":0,"bars":99},
            {"op":"greater","left":0,"right":1},
            {"op":"greater","left":0,"right":2},
            {"op":"and","left":3,"right":4}
        ],
        "decision":{"condition":5,"when_true":"long","when_false":"hold"}
    })
}

fn configured_parameters(rule: Value, entry_bps: u32) -> Value {
    json!({
        "rule":rule,
        "execution_policy":{
            "entry_order":"fok","exit_order":"ioc","entry_slippage_bps":entry_bps,
            "exit_slippage_bps":8,"stop_distance_bps":50,"expires_in_ms":15000
        }
    })
}

#[tokio::test]
async fn explicit_policy_only_update_requires_new_activation_and_cannot_disappear() {
    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;
    let baseline = money(&fixture).await;
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    let mut request = create("policy_create");
    let rule = json!({"fast":10,"slow":20});
    if let StrategyRequest::Create { parameters, .. } = &mut request {
        *parameters = configured_parameters(rule.clone(), 4);
    }
    let initial = completed_data(fixture.request(request).await);
    let status = completed_data(
        fixture
            .request(StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    assert_eq!(
        status["execution_policy"],
        configured_parameters(rule.clone(), 4)["execution_policy"]
    );
    rejected(
        fixture.request(update("policy_missing", 1)).await,
        "STRATEGY_EXECUTION_POLICY_REQUIRED",
    );
    let mut next = update("policy_update", 1);
    if let StrategyRequest::Update {
        parameters,
        budget_usd,
        ..
    } = &mut next
    {
        *parameters = configured_parameters(rule.clone(), 3);
        *budget_usd = "2".into();
    }
    let updated = completed_data(fixture.request(next.clone()).await);
    assert_ne!(
        initial["instance"]["definition_version"],
        updated["instance"]["definition_version"]
    );
    assert_ne!(
        initial["configuration_digest"],
        updated["configuration_digest"]
    );
    let mut start = StrategyRequest::Start {
        idempotency_key: "policy_start".into(),
        instance_id: INSTANCE.into(),
        expected_revision: 2,
        configuration_digest: initial["configuration_digest"].as_str().unwrap().into(),
    };
    rejected(
        fixture.request(start.clone()).await,
        "STRATEGY_CONFIGURATION_DIGEST_MISMATCH",
    );
    if let StrategyRequest::Start {
        configuration_digest,
        ..
    } = &mut start
    {
        *configuration_digest = updated["configuration_digest"].as_str().unwrap().into();
    }
    let started = completed_data(fixture.request(start).await);
    assert_eq!(started["instance"]["enabled"], true);
    if let StrategyRequest::Update {
        expected_revision,
        idempotency_key,
        ..
    } = &mut next
    {
        *expected_revision = 3;
        *idempotency_key = "policy_active_update".into();
    }
    rejected(
        fixture.request(next).await,
        "STRATEGY_UPDATE_REQUIRES_STOPPED",
    );
    let status = completed_data(
        fixture
            .request(StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    assert_eq!(
        status["execution_policy"],
        configured_parameters(rule, 3)["execution_policy"]
    );
    assert_eq!(money(&fixture).await, baseline);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    drop(capture);
    fixture.finish().await;
}

async fn strategy_lifecycle_witness(composed: bool) {
    let create_request = |key| {
        let mut request = create(key);
        if composed
            && let StrategyRequest::Create {
                definition_id,
                parameters,
                ..
            } = &mut request
        {
            *definition_id = "closed_price_plan_v1".into();
            *parameters = composed_parameters(3);
        }
        request
    };
    let update_request = |key, revision| {
        let mut request = update(key, revision);
        if composed && let StrategyRequest::Update { parameters, .. } = &mut request {
            *parameters = composed_parameters(5);
        }
        request
    };
    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;
    let baseline = money(&fixture).await;
    let requests = fixture.feed.requests.lock().unwrap().clone();
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    let denied = fixture.feed.denied_routes.lock().unwrap().clone();
    let initial = completed_data(fixture.request(create_request("create_contract")).await);
    let created = initial["instance"].clone();
    let mut start = StrategyRequest::Start {
        idempotency_key: "start_contract".into(),
        instance_id: INSTANCE.into(),
        expected_revision: 1,
        configuration_digest: initial["configuration_digest"].as_str().unwrap().into(),
    };
    assert_eq!(created["policy_revision"], 1);
    assert_eq!(created["enabled"], false);
    assert_eq!(
        completed_data(fixture.request(create_request("create_contract")).await)["instance"],
        created
    );
    let old_definition = fixture
        .native
        .owner
        .plan_definition(
            deadline(),
            fixture.native.config.account_key.wire(),
            INSTANCE.into(),
            false,
        )
        .await
        .unwrap();
    let mut conflicting = create_request("create_contract");
    if let StrategyRequest::Create { budget_usd, .. } = &mut conflicting {
        *budget_usd = "3".into();
    }
    rejected(fixture.request(conflicting).await, "IDEMPOTENCY_CONFLICT");
    let updated = completed_data(fixture.request(update_request("update_contract", 1)).await);
    let changed = updated["instance"].clone();
    assert_eq!(changed["policy_revision"], 2);
    assert_ne!(changed["definition_version"], created["definition_version"]);
    assert_eq!(
        completed_data(fixture.request(update_request("update_contract", 1)).await)["instance"],
        changed
    );
    rejected(
        fixture.request(update_request("stale_contract", 1)).await,
        "INSTANCE_REVISION_CONFLICT",
    );
    let new_definition = fixture
        .native
        .owner
        .plan_definition(
            deadline(),
            fixture.native.config.account_key.wire(),
            INSTANCE.into(),
            false,
        )
        .await
        .unwrap();
    assert_ne!(old_definition.version, new_definition.version);
    if composed {
        let initial_parameters: Value = serde_json::from_str(&old_definition.parameters).unwrap();
        let updated_parameters: Value = serde_json::from_str(&new_definition.parameters).unwrap();
        assert_eq!(initial_parameters["parameters"], composed_parameters(3));
        assert_eq!(updated_parameters["parameters"], composed_parameters(5));
        assert_ne!(
            old_definition.parameters_digest,
            new_definition.parameters_digest
        );
    }
    assert!(
        fixture
            .native
            .owner
            .operation(
                deadline(),
                fixture.native.config.account_key.wire(),
                "stale_contract".into()
            )
            .await
            .unwrap()
            .is_none()
    );
    rejected(
        fixture.request(start.clone()).await,
        "INSTANCE_REVISION_CONFLICT",
    );
    if let StrategyRequest::Start {
        expected_revision, ..
    } = &mut start
    {
        *expected_revision = 2;
    }
    rejected(
        fixture.request(start.clone()).await,
        "STRATEGY_CONFIGURATION_DIGEST_MISMATCH",
    );
    if let StrategyRequest::Start {
        configuration_digest,
        ..
    } = &mut start
    {
        *configuration_digest = updated["configuration_digest"].as_str().unwrap().into();
    }
    let started_reply = completed_data(fixture.request(start.clone()).await);
    let started = started_reply["instance"].clone();
    assert_eq!(started["enabled"], true);
    assert_eq!(started["policy_revision"], 3);
    assert_eq!(
        started_reply["activation_receipt"]["operation_id"],
        "start_contract"
    );
    assert_eq!(started_reply["activation_receipt"]["confirmed_revision"], 2);
    assert_eq!(
        started_reply["activation_receipt"]["configuration_digest"],
        updated["configuration_digest"]
    );
    assert!(
        started_reply["activation_receipt"]["committed_at"]
            .as_i64()
            .unwrap()
            > 0
    );
    assert_eq!(completed_data(fixture.request(start).await), started_reply);
    rejected(
        fixture.request(update_request("while_active", 3)).await,
        "STRATEGY_UPDATE_REQUIRES_STOPPED",
    );
    let stop = StrategyRequest::Stop {
        idempotency_key: "stop_contract".into(),
        instance_id: INSTANCE.into(),
    };
    let stopped = completed_data(fixture.request(stop.clone()).await)["instance"].clone();
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["policy_revision"], 4);
    assert_eq!(
        completed_data(fixture.request(stop).await)["instance"],
        stopped
    );
    let list = completed_data(fixture.request(StrategyRequest::List {}).await);
    assert!(list["instances"].as_array().unwrap().contains(&stopped));
    let status = completed_data(
        fixture
            .request(StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    assert_eq!(status["instance"], stopped);
    assert_eq!(status["positions"], json!([]));
    rejected(
        fixture
            .operation(
                AgentOperation::Strategies {
                    request: create_request("no_account"),
                },
                None,
            )
            .await,
        "EXPLICIT_ACCOUNT_REQUIRED",
    );
    rejected(
        fixture
            .operation(
                AgentOperation::Strategies {
                    request: create_request("wrong_account"),
                },
                Some("unconnected"),
            )
            .await,
        "ACCOUNT_NOT_CONNECTED",
    );
    assert_eq!(money(&fixture).await, baseline);
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    assert_eq!(*fixture.feed.denied_routes.lock().unwrap(), denied);
    drop(capture);
    fixture.finish().await;
}

#[tokio::test]
async fn public_strategy_capital_uses_authenticated_flat_opening_and_paused_authority() {
    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;
    let created = completed_data(fixture.request(create("capital_create")).await);
    // initialize_flat received the real observer's identity-bound, stable flat
    // opening; do not insert a COMPLETE NAV point or set a test coverage flag.
    let capital_before = fixture
        .native
        .owner
        .capital_state(fixture.native.config.account_key.wire(), now(), deadline())
        .await
        .unwrap();
    assert_eq!(capital_before.coverage, "COMPLETE");
    assert!(!capital_before.nav_source_ref.is_empty());
    let financial_before = money(&fixture).await;
    let requests = fixture.feed.requests.lock().unwrap().clone();
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    let assign = StrategyRequest::CapitalAssign {
        idempotency_key: "assign_contract".into(),
        instance_id: INSTANCE.into(),
        direction: CapitalDirection::Assign,
        amount_usd: "10".into(),
        expected_authority_revision: fixture.native.authority.state.revision,
    };
    let assigned = completed_data(fixture.request(assign.clone()).await);
    assert_eq!(assigned["capital"]["assigned_usd"], "10");
    assert_eq!(assigned["capital_coverage"], "COMPLETE");
    assert_eq!(
        assigned["capital"]["nav_source_ref"],
        capital_before.nav_source_ref
    );
    let after_assign = money(&fixture).await;
    assert_eq!(after_assign["lots"], financial_before["lots"]);
    assert_eq!(after_assign["intents"], financial_before["intents"]);
    let replay = completed_data(fixture.request(assign.clone()).await);
    assert_eq!(replay["receipt"], assigned["receipt"]);
    assert_eq!(money(&fixture).await, after_assign);
    let mut conflict = assign;
    if let StrategyRequest::CapitalAssign { amount_usd, .. } = &mut conflict {
        *amount_usd = "11".into();
    }
    rejected(fixture.request(conflict).await, "IDEMPOTENCY_CONFLICT");
    fixture.authority(true).await;
    let paused_before = money(&fixture).await;
    rejected(
        fixture
            .request(StrategyRequest::Start {
                idempotency_key: "paused_start".into(),
                instance_id: INSTANCE.into(),
                expected_revision: 1,
                configuration_digest: created["configuration_digest"].as_str().unwrap().into(),
            })
            .await,
        "ACCOUNT_NEW_RISK_PAUSED",
    );
    rejected(
        fixture
            .request(StrategyRequest::CapitalAssign {
                idempotency_key: "paused_assign".into(),
                instance_id: INSTANCE.into(),
                direction: CapitalDirection::Assign,
                amount_usd: "1".into(),
                expected_authority_revision: fixture.native.authority.state.revision + 1,
            })
            .await,
        "ACCOUNT_NEW_RISK_PAUSED",
    );
    rejected(
        fixture
            .request(StrategyRequest::CapitalAssign {
                idempotency_key: "stale_authority".into(),
                instance_id: INSTANCE.into(),
                direction: CapitalDirection::Assign,
                amount_usd: "1".into(),
                expected_authority_revision: fixture.native.authority.state.revision,
            })
            .await,
        "CAPITAL_AUTHORITY_REVISION_MISMATCH",
    );
    assert_eq!(money(&fixture).await, paused_before);
    for key in ["paused_start", "paused_assign", "stale_authority"] {
        assert!(
            fixture
                .native
                .owner
                .operation(
                    deadline(),
                    fixture.native.config.account_key.wire(),
                    key.into()
                )
                .await
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    drop(capture);
    fixture.finish().await;
}

/// The strategy may be durably approved and enabled while the optional signal
/// source is unavailable. An Engine maintenance turn must fail closed before
/// it claims a decision, creates an intent or contacts a venue; the original
/// Native strategy owner must still accept an explicit Stop without Research.
#[tokio::test]
async fn approved_strategy_without_live_source_never_claims_or_trades_and_can_stop() {
    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;

    let created = completed_data(fixture.request(create("source_absent_create")).await);
    let approved = completed_data(
        fixture
            .request(StrategyRequest::Start {
                idempotency_key: "source_absent_approve".into(),
                instance_id: INSTANCE.into(),
                expected_revision: 1,
                configuration_digest: created["configuration_digest"].as_str().unwrap().into(),
            })
            .await,
    );
    assert_eq!(approved["instance"]["enabled"], true);
    assert_eq!(approved["instance"]["policy_revision"], 2);

    let instances = fixture
        .owner
        .execution
        .store
        .strategy_instances(deadline())
        .await
        .unwrap();
    let instance = instances
        .iter()
        .find(|instance| instance.instance_id == INSTANCE)
        .expect("approved strategy must persist in the Native SQL owner");
    let engine = fixture.ctx.finance.trade().unwrap();
    assert!(
        engine.live_source.read().await.is_none(),
        "no synthetic analytics source may be installed by the test"
    );
    let financial_before = money(&fixture).await;
    let requests_before = fixture.feed.requests.lock().unwrap().clone();
    let posts_before = fixture.feed.outbound_posts.lock().unwrap().clone();
    let denied_before = fixture.feed.denied_routes.lock().unwrap().clone();

    assert_eq!(
        engine
            .strategy_turn(&fixture.owner, instance)
            .await
            .unwrap_err(),
        StrategyTurnFailure::new(StrategyFailureKind::Error, "ANALYTICS_SOURCE_NOT_READY")
    );
    // Exercise the shipping loop over enabled SQL strategies as well as its
    // private one-strategy error path; failed turns are read-only and observed.
    engine.strategy_decisions_turn().await;
    let account = fixture.owner.configuration.account_key.wire();
    let status = completed_data(
        fixture
            .request(StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    assert_eq!(
        status["runtime_observation"]["state"],
        "TURN_RETURNED_ERROR"
    );
    assert_eq!(
        status["runtime_observation"]["last_failure_reason"],
        "ANALYTICS_SOURCE_NOT_READY"
    );
    assert_eq!(status["runtime_observation"]["last_failure_kind"], "ERROR");
    assert_eq!(status["runtime_observation"]["policy_revision"], 2);
    assert_eq!(status["runtime_observation"]["durable"], false);
    assert!(
        status["runtime_observation"]
            .get("last_success_ms")
            .is_some()
    );
    assert!(status["runtime_observation"]["last_success_ms"].is_null());
    assert_eq!(
        status["runtime_observation"]["financial_effect"],
        "NOT_EVALUATED"
    );
    let unknown = serde_json::to_value(
        engine
            .strategy_runtime_observation(&account, "unknown_strategy")
            .await,
    )
    .unwrap();
    assert_eq!(
        unknown,
        json!({
            "state": "NOT_OBSERVED", "history": "UNKNOWN", "durable": false,
            "financial_effect": "NOT_EVALUATED"
        })
    );
    assert_eq!(money(&fixture).await, financial_before);
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests_before);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts_before);
    assert_eq!(*fixture.feed.denied_routes.lock().unwrap(), denied_before);

    let stopped = completed_data(
        fixture
            .request(StrategyRequest::Stop {
                idempotency_key: "source_absent_stop".into(),
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    assert_eq!(stopped["instance"]["enabled"], false);
    assert_eq!(stopped["instance"]["policy_revision"], 3);
    assert_eq!(money(&fixture).await, financial_before);
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests_before);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts_before);
    assert_eq!(*fixture.feed.denied_routes.lock().unwrap(), denied_before);
    drop(capture);
    fixture.finish().await;
}

/// Exercise the real Engine-owned public source and shipping turn against the
/// existing financial fixture; gaps and truncated warmup cannot reach admission.
#[tokio::test]
async fn approved_strategy_refuses_incomplete_closed_window_before_financial_effects() {
    check_recorded_closed_window("ema_cross_v1", 21, Some(2), Some("STRATEGY_HISTORY_GAP")).await;
}

#[tokio::test]
async fn approved_strategy_refuses_contiguous_but_truncated_warmup() {
    check_recorded_closed_window(
        "ema_cross_v1",
        30,
        None,
        Some("STRATEGY_HISTORY_WARMUP_INCOMPLETE"),
    )
    .await;
}

#[tokio::test]
async fn approved_strategy_records_full_neutral_window_without_post() {
    check_recorded_closed_window("ema_cross_v1", 100, None, None).await;
}

#[tokio::test]
async fn explicit_exit_rule_records_zero_owned_exposure_without_post() {
    check_recorded_closed_window("close_momentum_v2", 100, None, None).await;
}

#[tokio::test]
async fn composed_strategy_uses_native_closed_window_and_existing_claim_owner() {
    check_recorded_closed_window("closed_price_plan_v1", 100, None, None).await;
    check_recorded_closed_window(
        "closed_price_plan_v1",
        30,
        None,
        Some("STRATEGY_HISTORY_WARMUP_INCOMPLETE"),
    )
    .await;
}

#[tokio::test]
async fn conflicting_composed_targets_never_claim_or_post() {
    let parameters = json!({
        "steps":[
            {"op":"close"},
            {"op":"return","input":0,"bars":99},
            {"op":"greater_bps","input":1,"threshold_bps":-100},
            {"op":"less_bps","input":1,"threshold_bps":100},
            {"op":"greater_bps","input":1,"threshold_bps":300}
        ],
        "decision":{"long_if":2,"short_if":3,"flat_if":4}
    });
    check_recorded_closed_window_with_plan(
        "closed_price_plan_v1",
        100,
        None,
        Some("STRATEGY_PLAN_CONFLICTING_TARGETS"),
        Some(parameters),
    )
    .await;
}

async fn check_recorded_closed_window(
    definition: &str,
    count: u64,
    omitted: Option<u64>,
    expected_failure: Option<&str>,
) {
    check_recorded_closed_window_with_plan(definition, count, omitted, expected_failure, None)
        .await;
}

async fn check_recorded_closed_window_with_plan(
    definition: &str,
    count: u64,
    omitted: Option<u64>,
    expected_failure: Option<&str>,
    composition: Option<Value>,
) {
    use okx_api::{
        HttpRequest, HttpSend, HttpTransport, OkxEnvironment, OkxPublicClient, RateBudget,
        RawHttpResponse, Region,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RecordedPublicSource {
        calls: AtomicUsize,
        count: u64,
        omitted: Option<u64>,
    }
    impl HttpTransport for RecordedPublicSource {
        fn send(&self, request: HttpRequest, _: std::time::Instant) -> HttpSend<'_> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(request.method().as_str(), "GET");
            assert_eq!(request.url().path(), "/api/v5/market/history-candles");
            let boundary = request
                .url()
                .query_pairs()
                .find(|(key, _)| key == "after")
                .unwrap()
                .1
                .parse::<u64>()
                .unwrap();
            let candle = |t: u64| json!([t.to_string(), "10", "11", "9", "10", "3", "3", "3", "1"]);
            // The requested boundary is the newest close. All prices are
            // equal: a valid complete window must produce a durable Hold.
            let rows = if self.calls.load(Ordering::Relaxed) == 1 {
                (1..=self.count)
                    .filter(|n| Some(*n) != self.omitted)
                    .map(|n| candle(boundary - n * 60_000))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let body = serde_json::to_vec(&json!({"code":"0","msg":"","data":rows})).unwrap();
            Box::pin(async move {
                Ok(RawHttpResponse {
                    status: okx_api::HttpStatusCode::OK,
                    headers: Default::default(),
                    body,
                })
            })
        }
    }

    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;
    let mut request = create("sparse_window_create");
    if let StrategyRequest::Create {
        definition_id,
        parameters,
        ..
    } = &mut request
    {
        *definition_id = definition.into();
        if let Some(plan) = composition {
            *parameters = plan;
        } else if definition == "closed_price_plan_v1" {
            *parameters = json!({
                "steps":[{"op":"close"},{"op":"lag","input":0,"bars":99},
                         {"op":"greater","left":0,"right":1}],
                "decision":{"condition":2,"when_true":"long","when_false":"flat"}
            });
        }
    }
    let created = completed_data(fixture.request(request).await);
    completed_data(
        fixture
            .request(StrategyRequest::Start {
                idempotency_key: "sparse_window_start".into(),
                instance_id: INSTANCE.into(),
                expected_revision: 1,
                configuration_digest: created["configuration_digest"].as_str().unwrap().into(),
            })
            .await,
    );
    let engine = fixture.ctx.finance.trade().unwrap();
    let transport = Arc::new(RecordedPublicSource {
        calls: AtomicUsize::new(0),
        count,
        omitted,
    });
    let client = OkxPublicClient::with_http_transport(
        OkxEnvironment::new(Region::Global, false),
        RateBudget::new(),
        transport.clone(),
    )
    .unwrap();
    engine
        .set_live_source(okx_market_runtime::live_source::LiveCandleSource::new(
            okx_market_runtime::market_bootstrap::MarketBootstrapper::new(client),
        ))
        .await;
    let before = money(&fixture).await;
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    engine.strategy_decisions_turn().await;
    let status = completed_data(
        fixture
            .request(StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            })
            .await,
    );
    if let Some(reason) = expected_failure {
        assert_eq!(
            status["runtime_observation"]["state"],
            "TURN_RETURNED_ERROR"
        );
        assert_eq!(status["runtime_observation"]["last_failure_reason"], reason);
        assert!(status["instance"]["last_decision_key"].is_null());
        assert_eq!(money(&fixture).await, before);
    } else {
        assert_eq!(status["runtime_observation"]["state"], "TURN_RETURNED_OK");
        assert!(status["instance"]["last_decision_key"].is_string());
    }
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    assert!(transport.calls.load(Ordering::Relaxed) > 0);
    drop(capture);
    fixture.finish().await;
}

/// Positive automatic opening through the shipping decision turn. All venue
/// interactions are finite recorded bytes; no intent, risk mark or reservation
/// is seeded. Replaying a closed bar after lost ACK cannot grant another POST.
#[tokio::test]
async fn risk_book_contract_native_automatic_open_lost_ack_and_cold_owner_readback() {
    Box::pin(automatic_open_witness(false, None)).await;
}

#[tokio::test]
async fn risk_book_contract_native_automatic_unbounded_short_is_durable_no_send() {
    Box::pin(automatic_open_witness(true, None)).await;
}

#[tokio::test]
async fn composed_strategy_opens_long_once_and_cold_owner_recovers_original_intent() {
    Box::pin(automatic_open_witness(false, Some(composed_parameters(2)))).await;
}

#[tokio::test]
async fn composed_return_event_opens_long_once_and_cold_owner_recovers_original_intent() {
    let parameters = json!({
        "steps":[
            {"op":"close"},
            {"op":"return","input":0,"bars":98},
            {"op":"greater_bps","input":1,"threshold_bps":5},
            {"op":"rising_edge","input":2}
        ],
        "decision":{"condition":3,"when_true":"long","when_false":"hold"}
    });
    Box::pin(automatic_open_witness(false, Some(parameters))).await;
}

#[tokio::test]
async fn explicit_execution_policy_reaches_recorded_order_and_cold_owner() {
    let parameters = configured_parameters(composed_parameters(2), 4);
    Box::pin(automatic_open_witness(false, Some(parameters))).await;
}

async fn automatic_open_witness(short: bool, composition: Option<Value>) {
    use crate::accounts::native_trade_contracts::filled_fixture::{
        opened_market, refresh_flat_entry_evidence,
    };
    use okx_api::{
        HttpRequest, HttpSend, HttpTransport, OkxEnvironment, OkxPublicClient, RateBudget,
        RawHttpResponse, Region,
    };
    use okx_ipc_contracts::account_governance::StrategyLimits;
    use okx_trade_execution::{
        IntentState, TradeIntentLookup, account_worker::UnifiedFinanceHandle,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    const TIMEFRAME: u64 = 14_400_000;
    struct DirectionalCloses(AtomicU64, bool);
    impl HttpTransport for DirectionalCloses {
        fn send(&self, request: HttpRequest, _: Instant) -> HttpSend<'_> {
            assert_eq!(request.method().as_str(), "GET");
            assert_eq!(request.url().path(), "/api/v5/market/history-candles");
            let boundary = request
                .url()
                .query_pairs()
                .find(|(key, _)| key == "after")
                .unwrap()
                .1
                .parse::<u64>()
                .unwrap();
            assert_eq!(boundary % TIMEFRAME, 0);
            self.0.store(boundary, Ordering::SeqCst);
            let rows = (1..=100)
                .map(|n| {
                    let close = if (n == 1) != self.1 { "1000" } else { "999" };
                    json!([
                        (boundary - n * TIMEFRAME).to_string(),
                        close,
                        "1001",
                        "998",
                        close,
                        "3",
                        "3",
                        "3",
                        "1"
                    ])
                })
                .collect::<Vec<_>>();
            let body = serde_json::to_vec(&json!({"code":"0","msg":"","data":rows})).unwrap();
            Box::pin(async move {
                Ok(RawHttpResponse {
                    status: okx_api::HttpStatusCode::OK,
                    headers: Default::default(),
                    body,
                })
            })
        }
    }

    let explicit_policy = composition
        .as_ref()
        .and_then(|value| value.get("execution_policy"));
    let (price, stop) = if explicit_policy.is_some() {
        ("1000.4", "995.3")
    } else {
        ("1000.5", "995.4")
    };
    let mut fixture = native::fixture().await;
    let mut create_request = create("automatic_open_create");
    if let StrategyRequest::Create {
        definition_id,
        parameters,
        timeframe_ms,
        budget_usd,
        ..
    } = &mut create_request
    {
        if let Some(plan) = &composition {
            *definition_id = "closed_price_plan_v1".into();
            *parameters = plan.clone();
        } else {
            *definition_id = "close_momentum".into();
        }
        *timeframe_ms = TIMEFRAME;
        *budget_usd = "0.008".into();
    }
    let created = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &create_request,
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    fixture.authority.state.revision += 1;
    let revision = fixture.authority.state.revision;
    fixture.authority.state.accounts[0].policy_revision = revision;
    fixture.authority.state.accounts[0].strategies = vec![StrategyLimits {
        id: INSTANCE.into(),
        enabled: true,
        allocated_capital_usdt: "10".into(),
        max_modelled_loss_usdt: "1".into(),
        max_daily_realized_loss_usdt: Some("1".into()),
        max_drawdown_ratio: Some("0.2".into()),
    }];
    fixture.authority.issued_at_ms = now() as _;
    assert!(fixture.authority.valid());
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    let (market_stop, market_task, _, _) = Box::pin(opened_market(&mut fixture)).await;
    fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::CapitalAssign {
                idempotency_key: "automatic_open_capital".into(),
                instance_id: INSTANCE.into(),
                direction: CapitalDirection::Assign,
                amount_usd: "10".into(),
                expected_authority_revision: revision,
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    let started = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::Start {
                idempotency_key: "automatic_open_start".into(),
                instance_id: INSTANCE.into(),
                expected_revision: 1,
                configuration_digest: created["data"]["configuration_digest"]
                    .as_str()
                    .unwrap()
                    .into(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    let instance: StrategyInstance =
        serde_json::from_value(started["data"]["instance"].clone()).unwrap();
    assert!(instance.enabled);

    let source = Arc::new(DirectionalCloses(AtomicU64::new(0), short));
    let client = OkxPublicClient::with_http_transport(
        OkxEnvironment::new(Region::Global, false),
        RateBudget::new(),
        source.clone(),
    )
    .unwrap();
    fixture
        .trade
        .set_live_source(okx_market_runtime::live_source::LiveCandleSource::new(
            okx_market_runtime::market_bootstrap::MarketBootstrapper::new(client),
        ))
        .await;
    // The production capture must independently value the assigned capital.
    // Reuse the same source/readiness/market fixture as public manual Execute.
    // Account NAV and the independent strategy NAV are separate committed
    // projections within one capture. Do not sample between them while the
    // test is verifying a completed named strategy capture and finite POST.
    let account_resources = fixture._account.clone();
    let capture_gate = account_resources.recorded_capture_gate.write().await;
    Box::pin(refresh_flat_entry_evidence(&fixture)).await;
    let account = fixture.config.account_key.wire();
    let (risk, _) = fixture
        .owner
        .financial_readiness(account.clone(), Some(INSTANCE.into()), deadline())
        .await
        .unwrap();
    if !risk.nav_complete {
        let cursor = fixture
            .owner
            .source_cursor(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                account.clone(),
                "strategy_valuation".into(),
                "account".into(),
            )
            .await
            .unwrap();
        panic!("named strategy risk proof: {risk:?}; valuation_cursor={cursor:?}");
    }
    assert_eq!(risk.drawdown_ratio, Decimal::ZERO);

    let at = now().to_string();
    fixture.feed.expect_current_public_clock();
    native::record_fee(&fixture.feed, &at);
    native::record_leverage(&fixture.feed);
    native::record_leverage(&fixture.feed);
    native::record_fee(&fixture.feed, &at);
    if !short {
        native::record_fee(&fixture.feed, &at);
        native::record_leverage(&fixture.feed);
        // Independent arithmetic for this transcript: ask 1000, 5 bps cap,
        // tick 0.1 => 1000.5; 50 bps stop => 995.4; loss budget .008
        // and 0.01 contract lot => 0.10 contracts. Explicit 4 bps
        // changes price to 1000.4 and rounded stop to 995.3, same size.
        fixture.feed.expect_post(recorded_support::RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            expected_body: json!({
                "instId":"BTC-USDT-SWAP","tdMode":"cross",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"long",
                "ordType":"fok","sz":"0.1","px":price,
                "attachAlgoOrds":[{
                    "attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                    "tpTriggerPxType":"mark","slTriggerPx":stop,
                    "slTriggerPxType":"mark","slOrdPx":"-1"
                }]
            }),
            raw_response: native::envelope(json!([{
                "ordId":"native-automatic-open-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"
            }])),
        });
        fixture.feed.arm_lost_next_create_ack();
    }
    let expected_posts = usize::from(!short);
    let expected_state = if short {
        IntentState::Rejected
    } else {
        IntentState::Unknown
    };
    let expected_failure = if short { "LOCAL_REJECTED" } else { "UNKNOWN" };
    Box::pin(fixture.trade.strategy_decisions_turn()).await;
    let observed = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        expected_posts,
        "automatic admission and recorded POST: {observed}"
    );
    assert_eq!(
        observed["data"]["runtime_observation"]["last_failure_kind"], expected_failure,
        "{observed}"
    );
    if short {
        assert_eq!(
            observed["data"]["runtime_observation"]["last_failure_reason"],
            "ENTRY_SELL_PRICE_UPPER_UNPROVEN",
            "{observed}"
        );
    }
    let last = source.0.load(Ordering::SeqCst);
    assert!(last > 0);
    let key = StrategyDecisionClaimCommand::key_for(
        &account,
        &instance,
        "BTC-USDT-SWAP",
        TIMEFRAME,
        last,
    )
    .unwrap();
    let stored = fixture
        .owner
        .lookup_intent(
            account.clone(),
            TradeIntentLookup::IdempotencyKey(key.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .expect("shipping turn's durable opening intent");
    assert_eq!(stored.state, expected_state);
    assert_eq!(stored.plan.strategy_instance, INSTANCE);
    if let Some(policy) = explicit_policy {
        assert_eq!(&observed["data"]["execution_policy"], policy);
    }
    if let Some(plan) = &composition {
        let definition = fixture
            .owner
            .plan_definition(deadline(), account.clone(), INSTANCE.into(), false)
            .await
            .unwrap();
        assert_eq!(definition.definition_id, "closed_price_plan_v1");
        assert_eq!(stored.plan.strategy_definition_id, definition.definition_id);
        assert_eq!(stored.plan.strategy_definition_version, definition.version);
        assert_eq!(
            stored.plan.strategy_parameters_digest,
            definition.parameters_digest
        );
        let config: Value = serde_json::from_str(&definition.parameters).unwrap();
        assert_eq!(&config["parameters"], plan);
    }
    if short {
        assert_eq!(stored.plan.position_side, "short");
        let summary = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(summary.global_reserved_usdt, "0");
        assert_eq!(summary.reserved_entry_usd, "0");
    } else {
        assert_eq!(stored.plan.quantity, Decimal::new(1, 1));
    }
    let operation = format!("strategy-open-origin:{}", stored.intent_id);
    let receipt = fixture
        .owner
        .operation(deadline(), account.clone(), operation.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.kind, "STRATEGY_OPEN_ORIGIN");
    assert_eq!(receipt.request_hash, stored.request_hash);

    // Replaying the same bar does not call Execute or consume another fee
    // observation while the original order is unresolved.
    Box::pin(fixture.trade.strategy_decisions_turn()).await;
    assert_eq!(source.0.load(Ordering::SeqCst), last);
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        expected_posts
    );
    let replay_status = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::Status {
                instance_id: INSTANCE.into(),
            },
            None,
        )
        .await
        .unwrap();
    let observation = &replay_status["data"]["runtime_observation"];
    assert_eq!(
        observation["state"], "TURN_RETURNED_ERROR",
        "{replay_status}"
    );
    assert_eq!(
        observation["last_failure_kind"], expected_failure,
        "{replay_status}"
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(capture_gate);
    drop(account_resources);
    fixture.registry.shutdown().await;
    let root = fixture.root.clone();
    let installation = fixture.owner.installation_id().to_owned();
    let mut closed = fixture.owner.termination_signal();
    drop(fixture);
    tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    let owner = UnifiedFinanceHandle::open_native(root.clone(), installation)
        .await
        .unwrap();
    let recovered = owner
        .lookup_intent(
            account.clone(),
            TradeIntentLookup::IdempotencyKey(key),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.intent_id, stored.intent_id);
    assert_eq!(recovered.state, expected_state);
    assert_eq!(recovered.request_hash, stored.request_hash);
    assert_eq!(recovered.client_order_id, stored.client_order_id);
    assert_eq!(
        recovered.plan.strategy_parameters_digest,
        stored.plan.strategy_parameters_digest
    );
    if let Some(plan) = &composition {
        let recovered_definition = owner
            .plan_definition(deadline(), account.clone(), INSTANCE.into(), false)
            .await
            .unwrap();
        assert_eq!(
            recovered_definition.parameters_digest,
            stored.plan.strategy_parameters_digest
        );
        let config: Value = serde_json::from_str(&recovered_definition.parameters).unwrap();
        assert_eq!(&config["parameters"], plan);
    }
    let recovered_receipt = owner
        .operation(deadline(), account, operation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered_receipt.result_ref, receipt.result_ref);
    assert_eq!(recovered_receipt.request_hash, receipt.request_hash);
    let mut closed = owner.termination_signal();
    drop(owner);
    tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// Bounded S2-05 proof: original intent creation is deliberately through the
/// SQL owner, not a claimed successful exchange admission. Public Update and
/// public Execute replay must nevertheless preserve that immutable identity.
/// A full post-ACK strategy-edit scenario belongs to the exchange transcript
/// harness; this test does not claim new-key public admission coverage.
#[tokio::test]
async fn public_strategy_update_keeps_sql_bound_original_execute_replay_immutable() {
    let fixture = Fixture::new().await;
    let capture = fixture.owner.recorded_capture_gate.write().await;
    completed_data(fixture.request(create("binding_create")).await);
    let command = TradeRequest::Execute {
        idempotency_key: "strategy_original_trade".into(),
        operation: TradeOperation::Open,
        strategy_instance: INSTANCE.into(),
        instrument: "BTC-USDT-SWAP".into(),
        side: PositionSide::Long,
        sizing: Sizing::Contracts {
            contracts: "1".into(),
        },
        order: OrderConstraints {
            order_type: "fok".into(),
            limit_price: Some("100".into()),
            reference: None,
            max_entry_usd: None,
            max_slippage_bps: 5,
        },
        protection: Some(Protection::Distance {
            stop_distance_bps: 100,
        }),
        expires_in_ms: 30_000,
    };
    use sha2::Digest;
    let original_hash = format!(
        "{:x}",
        sha2::Sha256::digest(
            command
                .canonical_semantic_json(&fixture.owner.configuration.account_key.wire())
                .unwrap()
                .as_bytes()
        )
    );
    let account_key = fixture.native.config.account_key.wire();
    let definition = fixture
        .native
        .owner
        .plan_definition(deadline(), account_key.clone(), INSTANCE.into(), false)
        .await
        .unwrap();
    let at = now();
    let revision = fixture.native.authority.state.revision as i64;
    let saved = fixture
        .native
        .owner
        .prepare_admission(
            deadline(),
            account_key.clone(),
            Decision {
                decision_id: "binding_decision".into(),
                instance_id: Some(INSTANCE.into()),
                decision_at: at,
                input_digest: "b".repeat(64),
                policy_revision: revision,
                code_version: "fixture".into(),
            },
            NewIntent {
                intent_id: "binding_intent".into(),
                idempotency_key: "strategy_original_trade".into(),
                request_hash: original_hash,
                client_order_id: "b".repeat(32),
                deadline: at + 30_000,
                plan_hash: "c".repeat(64),
                policy_revision: revision,
                risk_increase: true,
                instrument_id: "BTC-USDT-SWAP".into(),
                plan: IntentPlan {
                    strategy_definition_id: definition.definition_id,
                    strategy_definition_version: definition.version,
                    strategy_parameters_digest: definition.parameters_digest,
                    operation: "open".into(),
                    side: "buy".into(),
                    position_side: "long".into(),
                    quantity: Decimal::ONE,
                    limit_price: Decimal::from(100),
                    stop_price: Some(Decimal::from(99)),
                    strategy_instance: INSTANCE.into(),
                    planned_loss_usd: Decimal::ONE,
                    source_generation: 1,
                    private_source_generation: 1,
                    contract_value: Decimal::ONE,
                    inverse: false,
                    settlement_currency: "USDT".into(),
                },
            },
        )
        .await
        .unwrap();
    completed_data(fixture.request(update("binding_update", 1)).await);
    let before = money(&fixture).await;
    let requests = fixture.feed.requests.lock().unwrap().clone();
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    let replay = completed_data(
        fixture
            .operation(
                AgentOperation::Trade {
                    request: command.clone(),
                },
                Some(&fixture.owner.configuration.alias),
            )
            .await,
    );
    assert_eq!(replay["intent"], serde_json::to_value(&saved).unwrap());
    let old = fixture
        .native
        .owner
        .lookup_intent(
            account_key.clone(),
            okx_trade_execution::TradeIntentLookup::IntentId("binding_intent".into()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        serde_json::to_value(&saved).unwrap()
    );
    let current = fixture
        .native
        .owner
        .plan_definition(deadline(), account_key.clone(), INSTANCE.into(), false)
        .await
        .unwrap();
    assert_ne!(current.version, old.plan.strategy_definition_version);
    let fresh = NewIntent {
        intent_id: "binding_new_intent".into(),
        idempotency_key: "binding_new_key".into(),
        request_hash: "d".repeat(64),
        client_order_id: "d".repeat(32),
        deadline: now() + 30_000,
        plan_hash: "e".repeat(64),
        policy_revision: revision,
        risk_increase: true,
        instrument_id: old.instrument_id,
        plan: old.plan,
    };
    let result = fixture
        .native
        .owner
        .prepare_admission(
            deadline(),
            account_key.clone(),
            Decision {
                decision_id: "binding_new_decision".into(),
                instance_id: Some(INSTANCE.into()),
                decision_at: now(),
                input_digest: "e".repeat(64),
                policy_revision: revision,
                code_version: "fixture".into(),
            },
            fresh,
        )
        .await;
    assert_eq!(result.unwrap_err().to_string(), "STRATEGY_VERSION_CHANGED");
    assert!(
        fixture
            .native
            .owner
            .lookup_intent(
                account_key,
                okx_trade_execution::TradeIntentLookup::IdempotencyKey("binding_new_key".into()),
                deadline()
            )
            .await
            .unwrap()
            .is_none()
    );
    let mut conflict = command;
    if let TradeRequest::Execute { sizing, .. } = &mut conflict {
        *sizing = Sizing::Contracts {
            contracts: "2".into(),
        };
    }
    rejected(
        fixture
            .operation(
                AgentOperation::Trade { request: conflict },
                Some(&fixture.owner.configuration.alias),
            )
            .await,
        "IDEMPOTENCY_CONFLICT",
    );
    assert_eq!(money(&fixture).await, before);
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    drop(capture);
    fixture.finish().await;
}
