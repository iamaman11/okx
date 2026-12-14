//! Public Native Execute: exact ACK classification and concurrent no-send.
//! Reuses the original fresh owner, parser, source capture and public caller.
use super::filled_fixture::{
    keep_captured_readiness_current, opened_market, opened_market_with_public_client,
    stop_captured_readiness,
};
use super::*;

fn record_entry_sources(fixture: &NativeFixture) {
    let now = jiff::Timestamp::now().as_millisecond().to_string();
    // The plan, pre-reserve quote and post-HELD quote each own their reads.
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &now);
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
}

fn expect_create(fixture: &NativeFixture, envelope_code: &str, ack: Value) {
    fixture.feed.expect_current_public_clock();
    record_entry_sources(fixture);
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":"BTC-USDT-SWAP","tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"long",
            "ordType":"limit","sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":"900",
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: serde_json::to_vec(&json!({"code": envelope_code, "msg":"", "data": ack}))
            .unwrap(),
    });
}

fn request() -> TradeRequest {
    let mut request = execute();
    if let TradeRequest::Execute { expires_in_ms, .. } = &mut request {
        *expires_in_ms = 10_000;
    }
    request
}

async fn original_intent(fixture: &NativeFixture) -> okx_trade_execution::StoredIntent {
    fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::IdempotencyKey(
                "native_opening_required_001".into(),
            ),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .expect("public Execute must persist its original intent")
}

#[tokio::test]
async fn risk_book_contract_native_contract_post_claim_clock_refusal_releases() {
    let mut fixture = fixture().await;
    let reference = okx_api::OkxPublicClient::with_http_transport(
        okx_api::OkxEnvironment::new(okx_api::Region::Global, false),
        okx_api::RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (stop, task, _socket, _public) =
        opened_market_with_public_client(&mut fixture, Some(reference)).await;
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let (readiness_stop, readiness_task) = keep_captured_readiness_current(&fixture);
    fixture
        .feed
        .expect_public_clock(envelope(json!([{"ts":"1607428137715"}])));
    record_entry_sources(&fixture);
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request(), Some(&fixture.authority))
        .await;
    stop_captured_readiness(readiness_stop, readiness_task).await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    assert!(
        result
            .unwrap_err()
            .contains("unsafe mutation clock evidence"),
        "the recorded clock, not a financial admission refusal, must stop POST"
    );
    let saved = original_intent(&fixture).await;
    assert_eq!(saved.state, okx_trade_execution::IntentState::Rejected);
    assert!(saved.exchange_order_id.is_none());
    let capture = fixture._account.recorded_capture_gate.write().await;
    let snapshot = fixture
        .owner
        .inspect_intent_operation(
            Instant::now() + Duration::from_secs(3),
            fixture.config.account_key.wire(),
            saved.intent_id.clone(),
        )
        .await
        .unwrap();
    assert!(snapshot.begin_post_at_ms.is_some());
    assert_eq!(snapshot.receipt_state.as_deref(), Some("RELEASED"));
    super::assert_post_claim_no_send(&fixture, &saved.intent_id, &saved.plan_hash).await;
    drop(capture);
    stop.send(true).unwrap();
    task.await.unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_execute_bound_rejection_preserves_code_and_reserve() {
    bound_rejection("0").await;
}

#[tokio::test]
async fn risk_book_contract_native_execute_all_failed_envelope_preserves_bound_rejection() {
    bound_rejection("1").await;
}

async fn bound_rejection(envelope_code: &str) {
    let mut fixture = fixture().await;
    let reference = okx_api::OkxPublicClient::with_http_transport(
        okx_api::OkxEnvironment::new(okx_api::Region::Global, false),
        okx_api::RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (stop, task, _socket, _public) =
        opened_market_with_public_client(&mut fixture, Some(reference)).await;
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let (readiness_stop, readiness_task) = keep_captured_readiness_current(&fixture);
    expect_create(
        &fixture,
        envelope_code,
        json!([{"ordId":"","clOrdId":"__REQUEST_CL_ORD_ID__",
        "sCode":"51008","sMsg":"Insufficient balance"}]),
    );
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request(), Some(&fixture.authority))
        .await;
    stop_captured_readiness(readiness_stop, readiness_task).await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    let reply = result.expect("an exact venue rejection is a known outcome");
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        2
    );
    assert_eq!(reply["data"]["state"], "REJECTED", "{reply}");
    assert_eq!(
        reply["data"]["exchange_code"], "51008",
        "retain the order rejection code, not the envelope's successful code: {reply}"
    );
    let saved = original_intent(&fixture).await;
    assert_eq!(saved.state, okx_trade_execution::IntentState::Rejected);
    assert!(saved.exchange_order_id.is_none());
    let budget = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(budget.consumed_entry_usd, "0");
    assert!(
        rust_decimal::Decimal::from_str_exact(&budget.reserved_entry_usd).unwrap()
            > rust_decimal::Decimal::ZERO,
        "the Create rejection alone must not manufacture source-backed release"
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    task.await.unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_fixed_maker_short_reserves_and_sends_once() {
    let mut fixture = fixture().await;
    let reference = okx_api::OkxPublicClient::with_http_transport(
        okx_api::OkxEnvironment::new(okx_api::Region::Global, false),
        okx_api::RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (stop, task, socket, public) =
        opened_market_with_public_client(&mut fixture, Some(reference)).await;
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let (readiness_stop, readiness_task) = keep_captured_readiness_current(&fixture);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fixture.feed.expect_current_public_clock();
    record_fee(&fixture.feed, &at);
    record_leverage(&fixture.feed);
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &at);
    record_fee(&fixture.feed, &at);
    record_leverage(&fixture.feed);
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":"BTC-USDT-SWAP","tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"sell","posSide":"short",
            "ordType":"post_only","sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":"1100",
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":"native-maker-short",
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let short: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_opening_required_001",
        "operation":"open","strategy_instance":"manual","instrument":"BTC-USDT-SWAP",
        "side":"short","sizing":{"contracts":"0.1"},
        "order":{"type":"post_only","limit_price":"1000","max_entry_usd":"10",
            "max_slippage_bps":0},
        "protection":{"stop_price":"1100"},"expires_in_ms":10000
    }))
    .unwrap();
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &short, Some(&fixture.authority))
        .await;
    stop_captured_readiness(readiness_stop, readiness_task).await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    let reply = result.expect("maker short must reach the original single send");
    assert_eq!(
        reply["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{reply}"
    );
    let saved = original_intent(&fixture).await;
    assert_eq!(saved.state, okx_trade_execution::IntentState::Unknown);
    assert_eq!(saved.plan.position_side, "short");
    assert_eq!(saved.plan.side, "sell");
    let budget = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(budget.consumed_entry_usd, "0");
    assert_eq!(budget.reserved_entry_usd, "1.0005");
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);

    // Replace may have sent Cancel but not created its new intent. The
    // public key must already be bound to the exact original payload.
    let account = fixture._account.clone();
    let capture_gate = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/cancel-order".into(),
        expected_body: json!({"instId":"BTC-USDT-SWAP","clOrdId":saved.client_order_id}),
        raw_response: vec![0xff],
    });
    let replacement: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_short_replace_once",
        "operation":"replace","strategy_instance":"manual","instrument":"BTC-USDT-SWAP",
        "side":"short","sizing":{"contracts":"0.2"},
        "order":{"type":"post_only","limit_price":"1000","reference":saved.intent_id,
            "max_entry_usd":"10","max_slippage_bps":0},
        "protection":{"stop_price":"1100"},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(replacement.valid());
    let pending = fixture
        .trade
        .trade(&fixture.config.alias, &replacement, None)
        .await
        .unwrap();
    assert_eq!(
        pending["reason_code"], "REPLACE_CANCEL_NOT_TERMINAL",
        "{pending}"
    );
    let mut changed = replacement.clone();
    if let TradeRequest::Execute { order, .. } = &mut changed {
        order.limit_price = Some("1000.1".into());
    }
    assert!(changed.valid());
    assert_eq!(
        fixture
            .trade
            .trade(&fixture.config.alias, &changed, None)
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    // A normal Execute with the same key cannot overtake the still
    // pending Replace before its new intent exists. No extra HTTP or
    // financial reservation is allowed, even with valid new-risk authority.
    let mut conflicting_open = replacement.clone();
    if let TradeRequest::Execute {
        operation, order, ..
    } = &mut conflicting_open
    {
        *operation = okx_ipc_contracts::trading::TradeOperation::Open;
        order.reference = None;
    }
    assert!(conflicting_open.valid());
    assert_eq!(
        fixture
            .trade
            .trade(
                &fixture.config.alias,
                &conflicting_open,
                Some(&fixture.authority),
            )
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    let unchanged = original_intent(&fixture).await;
    assert_eq!(unchanged.state, saved.state);
    assert_eq!(unchanged.revision, saved.revision);
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        budget
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());

    use super::filled_fixture::{capture, get, history, snapshot};
    // The lost cancel response is resolved by the original signed Status.
    // The old maker never filled; the attached stop never became live.
    let canceled_at = jiff::Timestamp::now().as_millisecond();
    let canceled_order = || {
        get(
            &fixture.feed,
            "fixture-executor-a",
            "/api/v5/trade/order",
            vec![
                ("instId", "BTC-USDT-SWAP"),
                ("clOrdId", &saved.client_order_id),
            ],
            json!([{
                "instId":"BTC-USDT-SWAP","ordId":"native-maker-short",
                "clOrdId":saved.client_order_id,"side":"sell","posSide":"short",
                "tdMode":"cross","ordType":"post_only","px":"1000","sz":"0.1",
                "accFillSz":"0","state":"canceled","uTime":canceled_at.to_string()
            }]),
        );
    };
    canceled_order();
    snapshot(&fixture.feed, "100", "0"); // signed position
    snapshot(&fixture.feed, "100", "0"); // monetary capture
    snapshot(&fixture.feed, "100", "0"); // terminal risk census
    history(&fixture.feed, None);
    let canceled = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: saved.intent_id.clone(),
            },
            None,
        )
        .await
        .expect("independent terminal zero-fill reconciliation");
    assert_eq!(
        canceled["data"]["intent"]["state"], "CANCELLED",
        "{canceled}"
    );
    assert_eq!(
        canceled["data"]["central_release"]["state"], "verified",
        "{canceled}"
    );
    let released_at = jiff::Timestamp::now().as_millisecond();
    let released = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(released.consumed_entry_usd, "0");
    assert_eq!(released.reserved_entry_usd, "0");
    assert_eq!(released.reserved_loss_usd, "0");
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);

    // Advance the actual closed history frontier past the release epoch.
    // The production maintenance verifier uses now - 2s; this is its
    // real event boundary, not a retry delay or synthetic readiness.
    let remaining_ms = released_at
        .checked_add(2_000)
        .unwrap()
        .saturating_sub(jiff::Timestamp::now().as_millisecond())
        .max(0) as u64;
    if remaining_ms > 0 {
        tokio::time::sleep_until(tokio::time::Instant::now() + Duration::from_millis(remaining_ms))
            .await;
    }
    snapshot(&fixture.feed, "100", "0");
    history(&fixture.feed, None);
    capture(&fixture).await;
    fixture
        .trade
        .install_captured_empty_campaign_opening(
            &fixture.authority,
            Instant::now() + Duration::from_secs(4),
        )
        .await
        .expect("original readiness refreshed over the closed release epoch");

    // Same Replace request resumes its original Cancel claim. It observes
    // the terminal order twice (Cancel replay, then independent Replace
    // readback) but creates only the new 0.2-contract Short.
    canceled_order();
    canceled_order();
    snapshot(&fixture.feed, "100", "0"); // Cancel replay position
    snapshot(&fixture.feed, "100", "0"); // Cancel replay finance
    history(&fixture.feed, None);
    *fixture.market_boundary.market.lock().unwrap() = Some((socket, public));
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fixture.feed.expect_current_public_clock();
    record_fee(&fixture.feed, &at);
    record_leverage(&fixture.feed);
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &at);
    record_fee(&fixture.feed, &at);
    record_leverage(&fixture.feed);
    // Plan, quote, reserve census with FX, independent post-HELD read.
    for _ in 0..4 {
        snapshot(&fixture.feed, "100", "0");
    }
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":"BTC-USDT-SWAP","tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"sell","posSide":"short",
            "ordType":"post_only","sz":"0.2","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":"1100",
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":"native-maker-short-replaced",
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let replaced = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &replacement,
            Some(&fixture.authority),
        )
        .await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    let replaced = replaced.expect("original replacement resumes through Execute");
    assert_eq!(
        replaced["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{replaced}"
    );
    let new_id = replaced["intent_id"].as_str().unwrap();
    assert_ne!(new_id, saved.intent_id);
    let new_intent = fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::IdempotencyKey(
                "native_short_replace_once".into(),
            ),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new_intent.intent_id, new_id);
    assert_eq!(new_intent.plan.quantity, rust_decimal::Decimal::new(2, 1));
    assert_eq!(new_intent.state, okx_trade_execution::IntentState::Unknown);
    let after_replace = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(after_replace.consumed_entry_usd, "0");
    assert_eq!(after_replace.reserved_entry_usd, "2.001");
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 3);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);

    // Lost replacement Create ACK: an identical replay may only inspect
    // the new client ID, not repeat the old Cancel or the new Create.
    fixture.feed.expect_get(RecordedGet {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        required_query: vec![
            ("instId".into(), "BTC-USDT-SWAP".into()),
            ("clOrdId".into(), new_intent.client_order_id.clone()),
        ],
        raw_response: serde_json::to_vec(&json!({"code":"51603","msg":"","data":[]})).unwrap(),
    });
    let replayed = fixture
        .trade
        .trade(&fixture.config.alias, &replacement, None)
        .await
        .unwrap();
    assert_eq!(replayed["intent_id"], new_id, "{replayed}");
    assert_eq!(
        replayed["reason_code"],
        "ORDER_READBACK_INCOMPLETE_NO_RESUBMIT"
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 3);
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        after_replace
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    task.await.unwrap();
    drop(capture_gate);
    drop(account);
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_short_without_price_upper_is_durably_unsent() {
    let mut fixture = fixture().await;
    let reference = okx_api::OkxPublicClient::with_http_transport(
        okx_api::OkxEnvironment::new(okx_api::Region::Global, false),
        okx_api::RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (stop, task, _socket, _public) =
        opened_market_with_public_client(&mut fixture, Some(reference)).await;
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let (readiness_stop, readiness_task) = keep_captured_readiness_current(&fixture);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    // Only the planning and pre-reserve sources are expected. No HELD,
    // venue clock, or POST is necessary for the unsupported price proof.
    record_fee(&fixture.feed, &at);
    record_leverage(&fixture.feed);
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &at);
    let short: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_opening_required_001",
        "operation":"open","strategy_instance":"manual","instrument":"BTC-USDT-SWAP",
        "side":"short","sizing":{"contracts":"0.1"},
        "order":{"type":"fok","limit_price":"999.9","max_entry_usd":"10",
            "max_slippage_bps":0},
        "protection":{"stop_price":"1100"},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(short.valid());
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &short, Some(&fixture.authority))
        .await;
    stop_captured_readiness(readiness_stop, readiness_task).await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    let reply = result.expect("public short must return durable local refusal");
    assert_eq!(reply["data"]["state"], "REJECTED", "{reply}");
    assert_eq!(
        reply["data"]["primary_reason"], "ENTRY_SELL_PRICE_UPPER_UNPROVEN",
        "{reply}"
    );
    assert_eq!(reply["data"]["send_state"], "NOT_STARTED", "{reply}");
    assert_eq!(
        reply["data"]["risk_release_state"], "NOT_RESERVED",
        "{reply}"
    );
    let saved = original_intent(&fixture).await;
    assert_eq!(saved.state, okx_trade_execution::IntentState::Rejected);
    assert_eq!(saved.plan.position_side, "short");
    assert_eq!(saved.plan.side, "sell");
    assert!(saved.exchange_order_id.is_none());
    let budget = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(budget.consumed_entry_usd, "0");
    assert_eq!(budget.reserved_entry_usd, "0");
    assert_eq!(budget.reserved_loss_usd, "0");
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    task.await.unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_execute_foreign_rejection_remains_unknown() {
    let mut fixture = fixture().await;
    let (stop, task, _socket, _public) = opened_market(&mut fixture).await;
    expect_create(
        &fixture,
        "0",
        json!([{"ordId":"","clOrdId":"__REQUEST_CL_ORD_ID__",
        "sCode":"51008","sMsg":"Insufficient balance"}]),
    );
    fixture
        .market_boundary
        .foreign_create_ack
        .store(true, Ordering::SeqCst);
    let reply = fixture
        .trade
        .trade(&fixture.config.alias, &request(), Some(&fixture.authority))
        .await
        .unwrap();
    assert_eq!(reply["status"], "unknown", "{reply}");
    assert_eq!(
        reply["reason_code"], "EXCHANGE_ACK_UNVERIFIED_NO_REPOST",
        "{reply}"
    );
    let saved = original_intent(&fixture).await;
    assert_eq!(saved.state, okx_trade_execution::IntentState::Unknown);
    assert!(
        !fixture
            .market_boundary
            .foreign_create_ack
            .load(Ordering::SeqCst)
    );
    assert!(saved.exchange_order_id.is_none());
    let budget = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(budget.consumed_entry_usd, "0");
    assert!(
        rust_decimal::Decimal::from_str_exact(&budget.reserved_entry_usd).unwrap()
            > rust_decimal::Decimal::ZERO
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    task.await.unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_execute_100_callers_one_send_policy_cas_and_payload_conflict() {
    let mut fixture = fixture().await;
    let (stop, task, _socket, _public) = opened_market(&mut fixture).await;
    expect_create(
        &fixture,
        "0",
        json!([{"ordId":"native-concurrent-001",
        "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}]),
    );
    fixture.feed.arm_lost_next_create_ack();
    let gate = Arc::new(PlanningFeeGate::default());
    *fixture.market_boundary.planning_fee_gate.lock().unwrap() = Some(gate.clone());
    let start = Arc::new(tokio::sync::Barrier::new(101));
    let mut calls = tokio::task::JoinSet::new();
    for _ in 0..100 {
        let trade = fixture.trade.clone();
        let alias = fixture.config.alias.clone();
        let authority = fixture.authority.clone();
        let start = start.clone();
        calls.spawn(async move {
            start.wait().await;
            trade.trade(&alias, &request(), Some(&authority)).await
        });
    }
    start.wait().await;
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    // The winning real planner is held before prepare/reserve. Each other
    // caller must prove local/no-send; none needs another financial GET.
    tokio::time::timeout(Duration::from_secs(3), async {
        for _ in 0..99 {
            assert_eq!(
                calls.join_next().await.unwrap().unwrap().unwrap_err(),
                "ACCOUNT_MUTATION_BUSY"
            );
        }
    })
    .await
    .expect("losers must not wait for the first venue response");
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    gate.release.notify_one();
    let winner = tokio::time::timeout(Duration::from_secs(10), calls.join_next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(winner["status"], "unknown", "{winner}");
    assert_eq!(winner["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN");
    let saved = original_intent(&fixture).await;
    assert_eq!(winner["intent_id"], saved.intent_id);
    assert_eq!(saved.state, okx_trade_execution::IntentState::Unknown);
    let held = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    // A later policy frame may pause future risk, but cannot rewrite an
    // in-flight intent's identity, request/plan hashes, revision or deadline.
    let mut newer_policy = fixture.authority.clone();
    newer_policy.state.revision += 1;
    newer_policy.state.accounts[0].policy_revision = newer_policy.state.revision;
    newer_policy.state.accounts[0].explicit_pause = true;
    fixture
        .trade
        .update_governance(&newer_policy)
        .await
        .unwrap();
    let after_policy = original_intent(&fixture).await;
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        serde_json::to_value(&after_policy).unwrap()
    );
    assert_eq!(
        fixture
            .trade
            .update_governance(&fixture.authority)
            .await
            .unwrap_err(),
        "POLICY_REVISION_CONFLICT"
    );
    let mut conflicting_policy = newer_policy.clone();
    conflicting_policy.state.accounts[0].explicit_pause = false;
    assert_eq!(
        fixture
            .trade
            .update_governance(&conflicting_policy)
            .await
            .unwrap_err(),
        "POLICY_REVISION_CONFLICT"
    );
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(before.reserved_entry_usd, held.reserved_entry_usd);
    assert_eq!(before.reserved_loss_usd, held.reserved_loss_usd);
    assert_eq!(before.consumed_entry_usd, held.consumed_entry_usd);
    let mut altered = serde_json::to_value(request()).unwrap();
    altered["sizing"]["contracts"] = json!("0.20");
    let altered: TradeRequest = serde_json::from_value(altered).unwrap();
    assert_eq!(
        fixture
            .trade
            .trade(&fixture.config.alias, &altered, Some(&newer_policy))
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    let after = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert!(fixture.feed.lost_create_ack_was_consumed());
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    task.await.unwrap();
    fixture.finish().await;
}
