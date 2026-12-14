//! Fresh Native account → signed source capture → public trading admission.
//! These are admission/source contracts, not Execute/Status/Close acceptance.
use super::*;
use crate::accounts::recorded_support::{RecordedGet, RecordedPost};
use crate::{
    accounts::recorded_support::{RecordedAccountHttp, RecordedWsConnector, prepared_with_socket},
    native_finance_risk::NativeFinanceRisk,
    risk_bridge::NativeRiskClient,
    trade_service::TradeService,
};
use okx_api::transport::{HttpRequest, HttpSend, HttpTransport};
use okx_ipc_contracts::{account_governance::CentralGovernanceSnapshot, trading::TradeRequest};
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

#[path = "accounts_native_trade_fixture.rs"]
pub(crate) mod fixture;
use fixture::*;

#[path = "accounts_native_filled_close_contract_tests.rs"]
mod native_filled_close;

#[tokio::test]
async fn risk_book_contract_native_capture_and_public_execute_require_original_opening() {
    let fixture = fixture().await;
    // Public diagnosis uses the same native read-only SQL owner before any
    // financial opening. A missing source is data, never a forbidden legacy call.
    let preflight = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Preflight {},
            Some(&fixture.authority),
        )
        .await
        .expect("Native public preflight must explain current facts");
    assert!(preflight.to_string().contains("ready_for_new_risk"));
    assert!(
        fixture
            .owner
            .financial_readiness(
                "foreign-account".into(),
                None,
                Instant::now() + Duration::from_secs(2)
            )
            .await
            .is_err()
    );
    let request = execute();
    assert!(request.valid());
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    assert_eq!(result.unwrap_err(), "BASELINE_RECONCILIATION_REQUIRED");
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    fixture.finish().await;
}

fn record_cash_quote(feed: &RecordedAccountHttp, current_ticker: bool) {
    record_cash_quote_with_lot(feed, current_ticker, "0.0001");
}

fn record_cash_quote_with_lot(feed: &RecordedAccountHttp, current_ticker: bool, lot: &str) {
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    for (path, query, row) in [
        (
            "/api/v5/public/instruments",
            vec![("instType", "SPOT"), ("instId", "BTC-USDT")],
            json!({
                "instType":"SPOT","instId":"BTC-USDT","state":"live","ruleType":"normal",
                "baseCcy":"BTC","quoteCcy":"USDT","tickSz":"0.1","lotSz":lot,
                "minSz":"0.0001","maxLmtSz":"100","maxLmtAmt":"100000",
                "maxMktSz":"100000","maxMktAmt":"100000","maxStopSz":"100000","groupId":"4"
            }),
        ),
        (
            "/api/v5/market/ticker",
            vec![("instId", "BTC-USDT")],
            json!({
                "instType":"SPOT","instId":"BTC-USDT","last":"1000","lastSz":"1",
                "askPx":"1000","askSz":"10","bidPx":"999.9","bidSz":"10","ts":at
            }),
        ),
    ] {
        if current_ticker && path == "/api/v5/market/ticker" {
            feed.expect_current_spot_ticker("BTC-USDT", "1000", "999.9");
            continue;
        }
        feed.expect_get(RecordedGet {
            access_key: "public".into(),
            path: path.into(),
            required_query: query
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            raw_response: envelope(json!([row])),
        });
    }
    feed.expect_get(RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/trade-fee".into(),
        required_query: vec![
            ("instType".into(), "SPOT".into()),
            ("instId".into(), "BTC-USDT".into()),
        ],
        raw_response: envelope(json!([{
            "instType":"SPOT","level":"Lv1",
            "ts":if current_ticker { "__CASH_FEE_TS_AT_DELIVERY__" } else { at.as_str() },
            "feeGroup":[{"groupId":"4","maker":"-0.001","taker":"-0.001"}]
        }])),
    });
}

#[tokio::test]
async fn risk_book_contract_native_cash_preview_uses_original_signed_sources() {
    let fixture = cash_fixture().await;
    fixture
        .owner
        .plan_definition(
            Instant::now() + Duration::from_secs(3),
            fixture.config.account_key.wire(),
            "manual".into(),
            true,
        )
        .await
        .unwrap();
    record_cash_quote(&fixture.feed, false);
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"preview","operation":"open","strategy_instance":"manual",
        "instrument":"BTC-USDT","side":"long","sizing":{"entry_budget_usd":"10"},
        "order":{"type":"fok","limit_price":"1000","max_slippage_bps":0},
        "protection":{"stop_price":"900"}
    }))
    .unwrap();
    assert!(request.valid());
    let preview = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await
        .expect("recorded cash sources must reach original Preview");
    assert_eq!(preview["status"], "completed", "{preview}");
    let data = &preview["data"];
    assert_eq!(data["admission"], "preview_only");
    assert_eq!(data["ready_for_post"], false);
    assert_eq!(data["side_effects"], "none");
    assert_eq!(data["available_quote"], "100");
    assert_eq!(data["observed_usd_per_quote"], "1");
    assert_eq!(data["best_ask"], "1000");
    assert_eq!(data["native_risk_currency"], "USDT");
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    fixture.finish().await;
}

async fn open_cash_campaign(fixture: &NativeFixture) {
    // The cash account must establish its own original campaign opening,
    // not borrow readiness from a derivative account or a seeded SQL fact.
    let (shutdown, stopped) = watch::channel(false);
    let service = fixture.trade.clone();
    let maintenance = tokio::spawn(async move { service.run(stopped).await });
    let mut observations = tokio::time::interval(Duration::from_millis(25));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            observations.tick().await;
            if fixture
                .owner
                .campaign_summary(fixture.campaign.clone())
                .await
                .unwrap()
                .opening
                .is_some()
            {
                break;
            }
        }
    })
    .await
    .expect("NATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING");
    shutdown.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), maintenance)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn risk_book_contract_native_cash_execute_remains_fenced_without_venue_post() {
    let fixture = cash_fixture().await;
    open_cash_campaign(&fixture).await;

    let key = "native_cash_acceptance_fence_001";
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":key,"operation":"open",
        "strategy_instance":"manual","instrument":"BTC-USDT","side":"long",
        "sizing":{"entry_budget_usd":"10"},
        "order":{"type":"fok","limit_price":"1000","max_slippage_bps":0},
        "protection":{"stop_price":"900"},"expires_in_ms":1000
    }))
    .unwrap();
    assert!(request.valid());
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    assert_eq!(
        result.unwrap_err(),
        "CASH_PRODUCT_EXECUTION_NOT_IMPLEMENTED"
    );
    let retained = fixture
        ._account
        .execution
        .store
        .lookup_product_intent(
            Instant::now() + Duration::from_secs(3),
            crate::execution_store::IntentLookup::new(
                okx_trade_execution::TradeIntentLookup::IdempotencyKey(key.into()),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(retained.is_none());
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    fixture.finish().await;
}

// A real recorded exchange-clock failure, after the original financial
// BEGIN_POST, must not be interpreted as a possibly sent order.
async fn assert_post_claim_no_send(fixture: &NativeFixture, intent_id: &str, plan: &str) {
    let store = &fixture._account.execution.store;
    let proof = store
        .unsent_release_receipt(
            Instant::now() + Duration::from_secs(3),
            intent_id.to_owned(),
        )
        .await
        .unwrap()
        .expect("original post-claim no-send proof");
    assert_eq!(proof.plan_hash, plan);
    assert_eq!(proof.reason, "POST_PREFLIGHT_FAILED");
    assert!(
        !fixture
            .owner
            .release_unsent_status(
                Instant::now() + Duration::from_secs(3),
                fixture.config.account_key.wire(),
                intent_id.to_owned(),
                plan.to_owned(),
            )
            .await
            .unwrap(),
        "central release must be idempotent"
    );
    let budget = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(budget.reserved_entry_usd, "0");
    assert_eq!(budget.reserved_loss_usd, "0");
    assert_eq!(budget.consumed_entry_usd, "0");
    let requests = fixture.feed.requests.lock().unwrap().clone();
    let status = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: intent_id.to_owned(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(status["status"], "completed", "{status}");
    assert_eq!(status["data"]["intent"]["state"], "REJECTED", "{status}");
    assert_eq!(status["data"]["send_state"], "NOT_STARTED", "{status}");
    assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn risk_book_contract_native_cash_buy_post_claim_clock_refusal_releases() {
    let mut fixture = cash_fixture().await;
    Arc::get_mut(&mut fixture.trade)
        .expect("unique recorded trade service")
        .enable_recorded_cash_submission();
    open_cash_campaign(&fixture).await;
    fixture
        .feed
        .expect_public_clock(envelope(json!([{"ts":"1607428137715"}])));
    for _ in 0..3 {
        record_cash_quote_with_lot(&fixture.feed, true, "0.0001");
    }
    let key = "native_cash_recorded_clock_refusal";
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":key,"operation":"open",
        "strategy_instance":"manual","instrument":"BTC-USDT","side":"long",
        "sizing":{"entry_budget_usd":"10"},
        "order":{"type":"limit","limit_price":"1000","max_slippage_bps":0},
        "protection":{"stop_price":"900"},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(request.valid());
    let (readiness_stop, readiness_task) =
        filled_fixture::keep_captured_readiness_current(&fixture);
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    filled_fixture::stop_captured_readiness(readiness_stop, readiness_task).await;
    assert!(
        result
            .unwrap_err()
            .contains("unsafe mutation clock evidence"),
        "the recorded clock, not a financial admission refusal, must stop POST"
    );
    let saved = fixture
        ._account
        .execution
        .store
        .lookup_product_intent(
            Instant::now() + Duration::from_secs(3),
            crate::execution_store::IntentLookup::new(
                okx_trade_execution::TradeIntentLookup::IdempotencyKey(key.into()),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let Some(okx_trade_execution::TradeIntentReadback::CashSpot(saved)) = saved else {
        panic!("original cash intent missing");
    };
    assert_eq!(saved.state, okx_trade_execution::IntentState::Rejected);
    assert!(saved.exchange_order_id.is_none());
    let capture = fixture._account.recorded_capture_gate.write().await;
    assert_post_claim_no_send(&fixture, &saved.intent_id, &saved.plan_hash).await;
    drop(capture);
    fixture.finish().await;
}

#[tokio::test]
async fn native_recorded_cash_buy_lost_ack_and_status_use_one_original_send() {
    recorded_cash_lifecycle(CashLifecycleCase::Residual).await;
}

#[tokio::test]
async fn native_recorded_cash_zero_fill_releases_original_central_reservation() {
    recorded_cash_lifecycle(CashLifecycleCase::ZeroFill).await;
}

#[tokio::test]
async fn native_recorded_cash_full_sale_releases_original_central_reservation() {
    recorded_cash_lifecycle(CashLifecycleCase::FlatSale).await;
}

#[tokio::test]
async fn native_recorded_cash_partial_buy_cancel_protect_and_sell_owned_base() {
    recorded_cash_lifecycle(CashLifecycleCase::PartialCancelled).await;
}

#[tokio::test]
async fn native_recorded_cash_partial_sale_rearms_remaining_owned_base() {
    recorded_cash_lifecycle(CashLifecycleCase::PartialSale).await;
}

#[tokio::test]
async fn native_recorded_cash_triggered_stop_two_children_settle_flat() {
    recorded_cash_lifecycle(CashLifecycleCase::TriggeredFlat).await;
}

#[tokio::test]
async fn risk_book_contract_native_cash_sale_clock_refusal_rearms_owned_base() {
    recorded_cash_lifecycle(CashLifecycleCase::SaleClockRefusal).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CashLifecycleCase {
    Residual,
    ZeroFill,
    FlatSale,
    PartialCancelled,
    PartialSale,
    SaleClockRefusal,
    TriggeredFlat,
}

async fn recorded_cash_lifecycle(case: CashLifecycleCase) {
    // At 0.1% base fee, gross 0.009009 - 0.000009009 equals
    // sale 0.008991 + 0.000008991 exactly. Both quantities obey
    // the same 0.000001 lot; no dust forgiveness or rounding to zero.
    let triggered = case == CashLifecycleCase::TriggeredFlat;
    let flat = matches!(
        case,
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat
    );
    let lot = if flat { "0.000001" } else { "0.0001" };
    let budget = if flat { "9.0181" } else { "10" };
    let partial = case == CashLifecycleCase::PartialCancelled;
    let partial_sale = case == CashLifecycleCase::PartialSale;
    let requested = if flat { "0.009009" } else { "0.0099" };
    // A terminal cancellation can have a nonzero execution. Its original
    // requested size remains immutable; only the independently filled
    // quantity and billed net base can participate in protection or sale.
    let gross = if partial { "0.0049" } else { requested };
    let buy_fee = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "-0.000009009",
        CashLifecycleCase::PartialCancelled => "-0.0000049",
        _ => "-0.0000099",
    };
    let owned = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "0.008999991",
        CashLifecycleCase::PartialCancelled => "0.0048951",
        _ => "0.0098901",
    };
    let owned_usd = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "8.999991",
        CashLifecycleCase::PartialCancelled => "4.8951",
        _ => "9.8901",
    };
    let quote_after_buy = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "90.991",
        CashLifecycleCase::PartialCancelled => "95.1",
        _ => "90.1",
    };
    let nav_after_buy = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "99.990991",
        CashLifecycleCase::PartialCancelled => "99.9951",
        _ => "99.9901",
    };
    let sold_base = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "0.008991",
        CashLifecycleCase::PartialCancelled => "0.0048",
        _ => "0.0098",
    };
    let sale_filled = if partial_sale { "0.003" } else { sold_base };
    let sale_state = if partial_sale { "canceled" } else { "filled" };
    let sale_fee = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "-0.000008991",
        CashLifecycleCase::PartialCancelled => "-0.0000048",
        CashLifecycleCase::PartialSale => "-0.000003",
        _ => "-0.0000098",
    };
    let debit = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "0.008999991",
        CashLifecycleCase::PartialCancelled => "0.0048048",
        CashLifecycleCase::PartialSale => "0.003003",
        _ => "0.0098098",
    };
    let negative_debit = format!("-{debit}");
    let residual = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "0",
        CashLifecycleCase::PartialCancelled => "0.0000903",
        CashLifecycleCase::PartialSale => "0.0068871",
        _ => "0.0000803",
    };
    let residual_usd = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "0",
        CashLifecycleCase::PartialCancelled => "0.0903",
        CashLifecycleCase::PartialSale => "6.8871",
        _ => "0.0803",
    };
    let quote_after_sale = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "99.982",
        CashLifecycleCase::PartialSale => "93.1",
        _ => "99.9",
    };
    let nav_after_sale = match case {
        CashLifecycleCase::FlatSale | CashLifecycleCase::TriggeredFlat => "99.982",
        CashLifecycleCase::PartialCancelled => "99.9903",
        CashLifecycleCase::PartialSale => "99.9871",
        _ => "99.9803",
    };
    let terminal_state = if partial { "canceled" } else { "filled" };
    let entry_cancel_posts = usize::from(partial);
    // All clients are finite recorded transports, not actual OKX credentials.
    // The per-instance test-only switch leaves every financial check intact.
    let mut fixture = cash_fixture().await;
    Arc::get_mut(&mut fixture.trade)
        .expect("unique recorded trade service")
        .enable_recorded_cash_submission();
    open_cash_campaign(&fixture).await;
    fixture.feed.expect_current_public_clock();
    for _ in 0..3 {
        record_cash_quote_with_lot(&fixture.feed, true, lot);
    }
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_cash_recorded_buy_001",
        "operation":"open","strategy_instance":"manual","instrument":"BTC-USDT",
        "side":"long","sizing":{"entry_budget_usd":budget},
        "order":{"type":"limit","limit_price":"1000","max_slippage_bps":0},
        "protection":{"stop_price":"900"},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(request.valid());
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({
            "instId":"BTC-USDT","tdMode":"cash","side":"buy","ordType":"limit",
            "sz":requested,"px":"1000","tradeQuoteCcy":"USDT","pxAmendType":"0",
            "clOrdId":"__REQUEST_CL_ORD_ID__"
        }),
        raw_response: envelope(json!([{
            "ordId":"native-cash-buy-001","clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"
        }])),
    });
    fixture.feed.arm_lost_next_create_ack();
    // Keep the original captured opening current through the one Execute,
    // just as for derivative admission. Stop before publishing the first
    // fill or changing the immutable account balance phase.
    let (readiness_stop, readiness_task) =
        filled_fixture::keep_captured_readiness_current(&fixture);
    let first_result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    filled_fixture::stop_captured_readiness(readiness_stop, readiness_task).await;
    let first = first_result.expect("recorded cash Execute must reach original send");
    fixture
        .expect_trade_reason(&first, "EXCHANGE_POST_OUTCOME_UNKNOWN")
        .await;
    assert!(fixture.feed.lost_create_ack_was_consumed());
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    let reference = first["intent_id"].as_str().unwrap().to_owned();
    let saved = fixture
        ._account
        .execution
        .store
        .lookup_product_intent(
            Instant::now() + Duration::from_secs(3),
            crate::execution_store::IntentLookup::new(
                okx_trade_execution::TradeIntentLookup::IntentId(reference.clone()),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let Some(okx_trade_execution::TradeIntentReadback::CashSpot(saved)) = saved else {
        panic!("original SQL owner must retain the cash purchase");
    };
    assert_eq!(saved.state, okx_trade_execution::IntentState::Unknown);
    assert_eq!(saved.intent_id, reference);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    for _ in 0..2 {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), "BTC-USDT".into())],
            raw_response: envelope(json!([{
                "instId":"BTC-USDT","ordId":"native-cash-buy-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"net",
                "tdMode":"cash","ordType":"limit","px":"1000","sz":requested,
                "accFillSz":"0","avgPx":"","state":"live","cTime":at,"uTime":at
            }])),
        });
    }
    let replay = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await
        .unwrap();
    assert_eq!(replay["data"]["intent"]["intent_id"], reference);
    let status = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: reference.clone(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(status["data"]["intent"]["intent_id"], reference);
    assert_eq!(status["data"]["send_state"], "VENUE_ORDER_VERIFIED");
    assert_eq!(status["data"]["financial_complete"], false);
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());

    // A separate venue event fills the original order. Exclude only the
    // periodic fixture capture while Status owns the finite history pages.
    // The production source capture/SQL path is still used by Status.
    let capture_lease = tokio::time::timeout(
        Duration::from_secs(10),
        fixture._account.recorded_capture_gate.write(),
    )
    .await
    .expect("recorded cash fill capture boundary");

    if case == CashLifecycleCase::ZeroFill {
        // The venue terminates the original live order without execution.
        // This is an independent signed read, not a local cancellation or
        // a manufactured zero fill. No balance or history event is added.
        let canceled_at = jiff::Timestamp::now().as_millisecond().to_string();
        let record_canceled = || {
            fixture.feed.expect_get(RecordedGet {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/order".into(),
                required_query: vec![("instId".into(), "BTC-USDT".into())],
                raw_response: envelope(json!([{
                    "instId":"BTC-USDT","ordId":"native-cash-buy-001",
                    "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"net",
                    "tdMode":"cash","ordType":"limit","px":"1000","sz":requested,
                    "accFillSz":"0","avgPx":"","state":"canceled","cTime":at,"uTime":canceled_at
                }])),
            });
            filled_fixture::history(&fixture.feed, None);
        };
        let request = TradeRequest::Status {
            reference: reference.clone(),
        };
        for _ in 0..2 {
            record_canceled();
            let closed = fixture
                .trade
                .trade(&fixture.config.alias, &request, Some(&fixture.authority))
                .await
                .unwrap();
            assert_eq!(closed["data"]["intent"]["intent_id"], reference);
            assert_eq!(closed["data"]["send_state"], "VENUE_ORDER_VERIFIED");
            assert_eq!(closed["data"]["financial_complete"], true, "{closed}");
            assert_eq!(closed["data"]["local_owned_base"], "0");
            assert_eq!(closed["data"]["remaining_exposure"], "zero");
            assert_eq!(closed["data"]["central_release"]["state"], "verified");
            assert_eq!(
                closed["data"]["central_release"]["proof"],
                "SPOT_ZERO_FILL_TERMINAL"
            );
            assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
            assert_eq!(fixture.feed.unconsumed_reads(), 0);
        }
        assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
        drop(capture_lease);
        verify_cash_storage_after_reopen(fixture, &reference, None, "0", case).await;
        return;
    }
    let filled_at = jiff::Timestamp::now().as_millisecond().to_string();
    let balance = RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/balance".into(),
        required_query: vec![],
        raw_response: envelope(json!([{
            "totalEq":nav_after_buy,"adjEq":nav_after_buy,"uTime":filled_at,
            "details":[
                {"ccy":"USDT","eq":quote_after_buy,"eqUsd":quote_after_buy,"cashBal":quote_after_buy,
                 "availEq":quote_after_buy,"availBal":quote_after_buy,"frozenBal":"0","liab":"0","uTime":filled_at},
                {"ccy":"BTC","eq":owned,"eqUsd":owned_usd,"cashBal":owned,
                 "availEq":owned,"availBal":owned,"frozenBal":"0","liab":"0",
                 "uTime":filled_at}
            ]
        }])),
    };
    assert!(
        fixture.feed.advance_immutable_signed_phase(
            "cash-opening-balance",
            "cash-buy-filled-balance",
            balance,
        ) > 0
    );
    let record_buy_state = |state: &str, updated_at: &str| {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), "BTC-USDT".into())],
            raw_response: envelope(json!([{
                "instId":"BTC-USDT","ordId":"native-cash-buy-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"net",
                "tdMode":"cash","ordType":"limit","px":"1000","sz":requested,
                "accFillSz":gross,"avgPx":"1000","state":state,"cTime":at,"uTime":updated_at
            }])),
        });
    };
    if partial {
        record_buy_state("partially_filled", &filled_at);
        record_buy_state("partially_filled", &filled_at);
        fixture.feed.expect_current_public_clock();
        fixture.feed.expect_post(RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/cancel-order".into(),
            expected_body: json!({"instId":"BTC-USDT","clOrdId":saved.client_order_id}),
            raw_response: envelope(json!([{
                "ordId":"native-cash-buy-001","clOrdId":saved.client_order_id,"sCode":"0"
            }])),
        });
    } else {
        record_buy_state(terminal_state, &filled_at);
    }
    let fill = json!([{
        "instType":"SPOT","instId":"BTC-USDT","ordId":"native-cash-buy-001",
        "clOrdId":"__REQUEST_CL_ORD_ID__","tradeId":"cash-buy-trade-001",
        "billId":"cash-buy-bill-001","subType":"1","side":"buy","posSide":"net",
        "fillPx":"1000","fillSz":gross,"fillPnl":"0","fee":buy_fee,
        "feeCcy":"BTC","ts":filled_at,"fillTime":filled_at
    }]);
    for partition in ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"] {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/fills-history".into(),
            required_query: vec![("instType".into(), partition.into())],
            raw_response: envelope(if partition == "SPOT" {
                fill.clone()
            } else {
                json!([])
            }),
        });
    }
    fixture.feed.expect_get(RecordedGet {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/account/bills-archive".into(),
        required_query: vec![],
        raw_response: envelope(json!([{
            "billId":"cash-buy-bill-001","instType":"SPOT","instId":"BTC-USDT",
            "ordId":"native-cash-buy-001","tradeId":"cash-buy-trade-001",
            "clOrdId":"__REQUEST_CL_ORD_ID__","ccy":"BTC","type":"2","subType":"1",
            "balChg":owned,"fee":buy_fee,"pnl":"","ts":filled_at
        }])),
    });
    let terminal_at = if partial {
        let pending = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: reference.clone(),
                },
                Some(&fixture.authority),
            )
            .await
            .unwrap();
        assert_eq!(
            pending["data"]["partial_entry_cancel_reason"],
            "SAFETY_CANCEL_READBACK_PENDING_NO_RESUBMIT",
            "{pending}"
        );
        assert_eq!(
            pending["data"]["reason_code"],
            "SPOT_PARTIAL_ENTRY_CANCEL_PENDING"
        );
        assert_eq!(pending["data"]["local_owned_base"], owned, "{pending}");
        assert_eq!(pending["data"]["financial_complete"], false, "{pending}");
        assert_eq!(pending["data"]["protection"]["state"], "pending");
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
        assert_eq!(fixture.feed.unconsumed_reads(), 0);
        // A second signed live observation after ACK is read-only at the
        // venue. The durable claim denies a repeat before rate admission.
        record_buy_state("partially_filled", &filled_at);
        filled_fixture::history(&fixture.feed, None);
        let repeated = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: reference.clone(),
                },
                Some(&fixture.authority),
            )
            .await
            .unwrap();
        assert_eq!(
            repeated["data"]["partial_entry_cancel_reason"],
            "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT",
            "{repeated}"
        );
        assert_eq!(repeated["data"]["local_owned_base"], owned, "{repeated}");
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
        assert_eq!(fixture.feed.unconsumed_reads(), 0);
        let terminal_at = jiff::Timestamp::now().as_millisecond().to_string();
        record_buy_state(terminal_state, &terminal_at);
        filled_fixture::history(&fixture.feed, None);
        terminal_at
    } else {
        filled_at.clone()
    };
    // A terminal buy owns net base only. Its independent stop is sized
    // conservatively for a possible base fee and the venue lot increment.
    let stop_client = okx_trade_execution::finance::cash_spot_stop_client_id(
        (
            fixture.owner.installation_id(),
            &fixture.config.account_key.wire(),
        ),
        &saved.intent_id,
        &saved.plan_hash,
        1,
    )
    .unwrap();
    record_cash_quote_with_lot(&fixture.feed, true, lot);
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order-algo".into(),
        expected_body: json!({
            "instId":"BTC-USDT","tdMode":"cash","side":"sell","ordType":"conditional",
            "sz":sold_base,"tradeQuoteCcy":"USDT","algoClOrdId":stop_client,
            "slTriggerPx":"900","slTriggerPxType":"last","slOrdPx":"-1"
        }),
        raw_response: envelope(json!([{
            "algoId":"123456789","algoClOrdId":stop_client,"sCode":"0"
        }])),
    });
    fixture.feed.expect_get(RecordedGet {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order-algo".into(),
        required_query: vec![("algoClOrdId".into(), stop_client.clone())],
        raw_response: envelope(json!([{
            "instId":"BTC-USDT","algoId":"123456789","algoClOrdId":stop_client,
            "state":"live","sz":sold_base,"side":"sell","posSide":"net","tdMode":"cash",
            "ordType":"conditional","slTriggerPx":"900","slTriggerPxType":"last","slOrdPx":"-1"
        }])),
    });
    let settled = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: reference.clone(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    let data = &settled["data"];
    assert_eq!(data["intent"]["intent_id"], reference, "{settled}");
    assert_eq!(data["send_state"], "VENUE_ORDER_VERIFIED", "{settled}");
    assert_eq!(
        data["incremental_entry_settlement"]["state"], "verified_or_no_change",
        "{settled}"
    );
    // Only the actual filled quantity minus the independently billed fee.
    assert_eq!(data["local_owned_base"], owned, "{settled}");
    assert_eq!(data["financial_complete"], false, "{settled}");
    assert_eq!(
        data["protection"]["state"], "live_order_verified",
        "{settled}"
    );
    if partial {
        let receipt = fixture
            ._account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!(
                    "safety_cancel_{}",
                    saved.client_order_id
                ))
                .unwrap(),
            )
            .await
            .unwrap()
            .expect("original partial entry cancellation receipt");
        assert_eq!(receipt.kind, "safety_cancel");
        assert_eq!(receipt.result_ref, "TERMINAL_VERIFIED");
    }
    assert_eq!(
        data["protection"]["receipt"]["algo_id"], "123456789",
        "{settled}"
    );
    let stop_debit = if partial_sale { "0.0098098" } else { debit };
    let stop_remainder = if partial_sale { "0.0000803" } else { residual };
    assert_eq!(
        data["protection"]["upper_base_debit"], stop_debit,
        "{settled}"
    );
    assert_eq!(
        data["protection"]["modeled_owned_remainder"], stop_remainder,
        "{settled}"
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        2 + entry_cancel_posts
    );
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());

    // The independently observed live stop now appears in account inventory.
    let live_stop = json!({
        "instType":"SPOT","instId":"BTC-USDT","algoId":"123456789",
        "algoClOrdId":stop_client,"state":"live","sz":sold_base,"side":"sell",
        "posSide":"net","tdMode":"cash","ordType":"conditional",
        "slTriggerPx":"900","slTriggerPxType":"last","slOrdPx":"-1"
    });
    fixture.feed.publish_external_cash_algo(live_stop.clone());
    let record_stop = |row: Value| {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order-algo".into(),
            required_query: vec![("algoClOrdId".into(), stop_client.clone())],
            raw_response: envelope(json!([row])),
        });
    };
    let record_filled_buy = || {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), "BTC-USDT".into())],
            raw_response: envelope(json!([{
                "instId":"BTC-USDT","ordId":"native-cash-buy-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"net",
                "tdMode":"cash","ordType":"limit","px":"1000","sz":requested,
                "accFillSz":gross,"avgPx":"1000","state":terminal_state,
                "cTime":at,"uTime":terminal_at
            }])),
        });
    };
    record_filled_buy();
    record_stop(live_stop.clone());
    filled_fixture::history(&fixture.feed, None);
    let repeated = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: reference.clone(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(repeated["data"]["local_owned_base"], owned);
    assert_eq!(
        repeated["data"]["protection"]["state"],
        "live_order_verified"
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        2 + entry_cancel_posts
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);

    if triggered {
        // The venue, not the application, creates the ordinary market
        // children. Their total executed size plus independently billed
        // base fees exactly exhausts the original owned amount.
        let triggered_at = jiff::Timestamp::now().as_millisecond().to_string();
        let mut parent = live_stop.clone();
        parent["state"] = json!("effective");
        parent["ordId"] = json!("45678902");
        parent["ordIdList"] = json!(["45678902", "45678901"]);
        parent["triggerTime"] = json!(triggered_at);
        parent["uTime"] = json!(triggered_at);
        parent["actualSz"] = json!("0.008991");
        fixture.feed.publish_cash_algo_triggered(&parent);
        let flat_balance = json!([{
            "totalEq":"99.0829","adjEq":"99.0829","uTime":triggered_at,
            "details":[
                {"ccy":"USDT","eq":"99.0829","eqUsd":"99.0829","cashBal":"99.0829",
                 "availEq":"99.0829","availBal":"99.0829","frozenBal":"0","liab":"0","uTime":triggered_at},
                {"ccy":"BTC","eq":"0","eqUsd":"0","cashBal":"0",
                 "availEq":"0","availBal":"0","frozenBal":"0","liab":"0","uTime":triggered_at}
            ]
        }]);
        assert!(
            fixture.feed.advance_immutable_signed_phase(
                "cash-buy-filled-balance",
                "cash-triggered-flat-balance",
                RecordedGet {
                    access_key: "fixture-observer-a".into(),
                    path: "/api/v5/account/balance".into(),
                    required_query: vec![],
                    raw_response: envelope(flat_balance.clone()),
                },
            ) > 0
        );
        let children = [
            (
                "45678901",
                "cashchild001",
                "0.004",
                "-0.000004",
                "-0.004004",
                "cash-child-trade-001",
                "cash-child-bill-001",
            ),
            (
                "45678902",
                "cashchild002",
                "0.004991",
                "-0.000004991",
                "-0.004995991",
                "cash-child-trade-002",
                "cash-child-bill-002",
            ),
        ];
        let child_order = |id: &str, client: &str, size: &str| {
            json!({
                "instId":"BTC-USDT","ordId":id,"clOrdId":client,
                "algoId":"123456789","algoClOrdId":stop_client,
                "side":"sell","tdMode":"cash","posSide":"net","ordType":"market",
                "sz":size,"accFillSz":size,"avgPx":"900","state":"filled",
                "cTime":triggered_at,"uTime":triggered_at
            })
        };
        let record_trigger = || {
            record_filled_buy();
            record_stop(parent.clone());
            let mut fills = Vec::new();
            let mut bills = Vec::new();
            for (id, client, size, fee, change, trade, bill) in children {
                fixture.feed.expect_get(RecordedGet {
                    access_key: "fixture-executor-a".into(),
                    path: "/api/v5/trade/order".into(),
                    required_query: vec![
                        ("instId".into(), "BTC-USDT".into()),
                        ("ordId".into(), id.into()),
                    ],
                    raw_response: envelope(json!([child_order(id, client, size)])),
                });
                fills.push(json!({
                    "instType":"SPOT","instId":"BTC-USDT","ordId":id,"clOrdId":client,
                    "tradeId":trade,"billId":bill,"subType":"2","side":"sell","posSide":"net",
                    "fillPx":"900","fillSz":size,"fillPnl":"0","fee":fee,"feeCcy":"BTC",
                    "ts":triggered_at,"fillTime":triggered_at
                }));
                bills.push(json!({
                    "billId":bill,"instType":"SPOT","instId":"BTC-USDT","ordId":id,
                    "tradeId":trade,"clOrdId":client,"ccy":"BTC","type":"2","subType":"2",
                    "balChg":change,"fee":fee,"pnl":"","ts":triggered_at
                }));
            }
            fixture.feed.expect_current_usd_index("BTC-USD", "1000");
            fixture.feed.expect_current_usd_index("BTC-USD", "1000");
            for partition in ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"] {
                fixture.feed.expect_get(RecordedGet {
                    access_key: "fixture-executor-a".into(),
                    path: "/api/v5/trade/fills-history".into(),
                    required_query: vec![("instType".into(), partition.into())],
                    raw_response: envelope(if partition == "SPOT" {
                        json!(fills)
                    } else {
                        json!([])
                    }),
                });
            }
            fixture.feed.expect_get(RecordedGet {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/account/bills-archive".into(),
                required_query: vec![],
                raw_response: envelope(json!(bills)),
            });
        };
        // A stop settlement receipt is written after the first financial
        // capture. RELEASE must consume an independent later source
        // frontier, not the snapshot that preceded that receipt.
        for turn in 0..3 {
            record_trigger();
            let terminal = fixture
                .trade
                .trade(
                    &fixture.config.alias,
                    &TradeRequest::Status {
                        reference: reference.clone(),
                    },
                    Some(&fixture.authority),
                )
                .await
                .unwrap();
            assert_eq!(terminal["data"]["local_owned_base"], "0", "{terminal}");
            if turn == 0 {
                assert_eq!(terminal["data"]["financial_complete"], false, "{terminal}");
                assert_eq!(
                    terminal["data"]["central_release"]["reason_code"],
                    "SPOT_STOP_TERMINAL_CENSUS_PRECEDES_RECEIPT",
                    "{terminal}"
                );
                let receipt = fixture
                    ._account
                    .execution
                    .store
                    .central_receipt(Instant::now() + Duration::from_secs(3), reference.clone())
                    .await
                    .unwrap()
                    .unwrap();
                let retained = fixture
                    .owner
                    .stopped_inspect_reservation(
                        fixture.campaign.clone(),
                        receipt.reservation_key,
                        receipt.plan_hash,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(retained.state, "OPEN");
                let pending = fixture
                    ._account
                    .execution
                    .store
                    .recovery_candidates(Instant::now() + Duration::from_secs(3), 16, 0)
                    .await
                    .unwrap();
                assert!(pending.iter().any(|entry| entry.intent_id == reference));
            } else {
                assert_eq!(terminal["data"]["financial_complete"], true, "{terminal}");
                assert_eq!(
                    terminal["data"]["central_release"]["proof"],
                    "SPOT_FULL_CLOSE_TERMINAL"
                );
            }
            assert_eq!(
                terminal["data"]["protection"]["state"],
                "triggered_sale_settled"
            );
            assert_eq!(
                terminal["data"]["protection"]["settlement"]["base_debit"],
                "0.008999991"
            );
            assert_eq!(
                terminal["data"]["protection"]["settlement"]["terminals"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
            assert_eq!(fixture.feed.unconsumed_reads(), 0);
            if turn == 0
                && std::env::var("OKX_NATIVE_CRASH_CHILD").as_deref()
                    == Ok("SPOT_STOP_TERMINAL_PRE_RELEASE")
            {
                assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
                use std::io::Write as _;
                let children = children
                    .iter()
                    .map(|(id, client, size, ..)| child_order(id, client, size))
                    .collect::<Vec<_>>();
                // Preserve the actual finite raw venue event across OS death.
                // No new account, order identity, or exchange time is invented.
                println!(
                    "OKX_NATIVE_OS_CRASH_SPOT_STOP_TERMINAL_PRE_RELEASE={}",
                    json!({
                        "authority":fixture.authority,
                        "buy":terminal["data"]["venue_order"],
                        "parent":parent,
                        "children":children,
                        "balance":flat_balance
                    })
                );
                std::io::stdout().flush().unwrap();
                // Parent terminates the real process with the original
                // terminal stop receipt committed and central risk OPEN.
                std::future::pending::<()>().await;
                unreachable!();
            }
        }
        assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
        drop(capture_lease);
        verify_cash_storage_after_reopen(fixture, &reference, None, "0", case).await;
        return;
    }

    // The signed cancel ACK is deliberately followed by a still-live
    // readback. Close must not sell or repeat the cancellation on this proof.
    let close = TradeRequest::Close {
        idempotency_key: "native_cash_recorded_close_001".into(),
        reference: reference.clone(),
        expires_in_ms: 10000,
    };
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/cancel-algos".into(),
        expected_body: json!([{"instId":"BTC-USDT","algoId":"123456789"}]),
        raw_response: envelope(json!([{"algoId":"123456789","sCode":"0"}])),
    });
    record_stop(live_stop.clone());
    record_stop(live_stop.clone());
    let blocked = fixture
        .trade
        .trade(&fixture.config.alias, &close, Some(&fixture.authority))
        .await;
    assert_eq!(
        blocked.unwrap_err(),
        "SPOT_STOP_CANCEL_READBACK_PENDING_NO_RESUBMIT"
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        3 + entry_cancel_posts
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);

    // A separate terminal venue event, not the cancel ACK, now clears
    // inventory. The same Close key keeps its original expiry.
    let canceled_at = jiff::Timestamp::now().as_millisecond().to_string();
    let mut canceled_stop = live_stop;
    canceled_stop["state"] = json!("canceled");
    canceled_stop["actualSz"] = json!("0");
    canceled_stop["uTime"] = json!(canceled_at);
    fixture
        .feed
        .publish_cash_algo_terminal("123456789", &stop_client);
    record_stop(canceled_stop.clone());
    filled_fixture::history(&fixture.feed, None);
    for _ in 0..3 {
        record_cash_quote_with_lot(&fixture.feed, true, lot);
    }
    let record_successor = |size: &str| {
        let client = okx_trade_execution::finance::cash_spot_stop_client_id(
            (
                fixture.owner.installation_id(),
                &fixture.config.account_key.wire(),
            ),
            &saved.intent_id,
            &saved.plan_hash,
            2,
        )
        .unwrap();
        fixture.feed.expect_post(RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order-algo".into(),
            expected_body: json!({
                "instId":"BTC-USDT","tdMode":"cash","side":"sell","ordType":"conditional",
                "sz":size,"tradeQuoteCcy":"USDT","algoClOrdId":client,
                "slTriggerPx":"900","slTriggerPxType":"last","slOrdPx":"-1"
            }),
            raw_response: envelope(json!([{
                "algoId":"123456790","algoClOrdId":client,"sCode":"0"
            }])),
        });
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order-algo".into(),
            required_query: vec![("algoClOrdId".into(), client.clone())],
            raw_response: envelope(json!([{
                "instId":"BTC-USDT","algoId":"123456790","algoClOrdId":client,
                "state":"live","sz":size,"side":"sell","posSide":"net","tdMode":"cash",
                "ordType":"conditional","slTriggerPx":"900","slTriggerPxType":"last","slOrdPx":"-1"
            }])),
        });
        client
    };
    if case == CashLifecycleCase::SaleClockRefusal {
        // The original stop is independently canceled. Refuse the new sale
        // at its real pre-claim clock boundary, after reserving owned BASE.
        let before = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        fixture
            .feed
            .expect_public_clock(envelope(json!([{"ts":"1607428137715"}])));
        let sale = fixture
            .trade
            .trade(&fixture.config.alias, &close, Some(&fixture.authority))
            .await
            .unwrap();
        assert_eq!(sale["data"]["intent"]["state"], "REJECTED", "{sale}");
        assert_eq!(sale["data"]["send_state"], "NOT_STARTED", "{sale}");
        assert_eq!(sale["data"]["financial_complete"], true, "{sale}");
        assert_eq!(sale["data"]["local_reserve_released"], true, "{sale}");
        let sale_id = sale["data"]["intent"]["intent_id"]
            .as_str()
            .unwrap()
            .to_owned();
        // The contract-only diagnostic snapshot cannot decode a cash sale.
        // Verify the product-neutral SQL proof and its exact terminal kind:
        // REJECTED_UNSENT requires the original BEGIN_POST to be absent.
        let store = &fixture._account.execution.store;
        let proof = store
            .unsent_release_receipt(Instant::now() + Duration::from_secs(3), sale_id.clone())
            .await
            .unwrap()
            .expect("cash sale must retain the original no-send receipt");
        assert_eq!(proof.reservation_key, format!("local:{sale_id}"));
        assert_eq!(proof.intent_id, sale_id);
        let terminal_key = format!("terminal:{sale_id}");
        let operation = crate::execution_store::OperationId::new(terminal_key).unwrap();
        let terminal = store
            .operation(Instant::now() + Duration::from_secs(3), operation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(terminal.kind, "REJECTED_UNSENT");
        assert_eq!(terminal.request_hash, proof.request_hash);
        assert_eq!(terminal.result_ref, proof.reason);
        assert!(
            proof.reason.contains("unsafe mutation clock evidence"),
            "the recorded clock must cause the original no-send"
        );
        let release_key = format!("central-release:{}", proof.reservation_key);
        let release = store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(release_key).unwrap(),
            )
            .await
            .unwrap()
            .expect("original local release acknowledgment");
        assert_eq!(release.kind, "CENTRAL_RELEASE");
        assert!(release.result_ref.starts_with("local-unsent-sql:"));
        let posts = fixture.feed.outbound_posts.lock().unwrap().len();
        assert_eq!(posts, 3 + entry_cancel_posts);
        assert_eq!(fixture.feed.unconsumed_reads(), 0);
        assert_eq!(fixture.feed.unconsumed_public_clock(), 0);

        // A repeated Close key returns only the original terminal sale.
        let requests = fixture.feed.requests.lock().unwrap().clone();
        let replay = fixture
            .trade
            .trade(&fixture.config.alias, &close, Some(&fixture.authority))
            .await
            .unwrap();
        assert_eq!(replay["data"]["intent"]["intent_id"], sale_id);
        assert_eq!(replay["data"]["send_state"], "NOT_STARTED", "{replay}");
        assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);

        // Recover the original purchase independently. The canceled stop is
        // not live protection; only a new verified successor covers the lot.
        record_filled_buy();
        record_stop(canceled_stop);
        filled_fixture::history(&fixture.feed, None);
        record_cash_quote_with_lot(&fixture.feed, true, lot);
        fixture.feed.expect_current_public_clock();
        let client = record_successor(sold_base);
        let remaining = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: reference.clone(),
                },
                Some(&fixture.authority),
            )
            .await
            .unwrap();
        assert_eq!(remaining["data"]["local_owned_base"], owned, "{remaining}");
        assert_eq!(
            remaining["data"]["financial_complete"], false,
            "{remaining}"
        );
        assert_eq!(
            remaining["data"]["protection"]["state"], "live_order_verified",
            "{remaining}"
        );
        assert_eq!(
            remaining["data"]["protection"]["receipt"]["algo_id"],
            "123456790"
        );
        let claim = fixture
            .owner
            .cash_spot_stop_claim(
                Instant::now() + Duration::from_secs(3),
                fixture.config.account_key.wire(),
                reference.clone(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.attempt, 2);
        assert_eq!(claim.client_order_id, client);
        let after = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(after.consumed_entry_usd, before.consumed_entry_usd);
        assert_eq!(after.reserved_entry_usd, before.reserved_entry_usd);
        assert_eq!(after.reserved_loss_usd, before.reserved_loss_usd);
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), posts + 1);
        assert_eq!(fixture.feed.unconsumed_posts(), 0);
        assert_eq!(fixture.feed.unconsumed_reads(), 0);
        assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
        assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
        drop(capture_lease);
        let sale_ref = Some(sale_id.as_str());
        verify_cash_storage_after_reopen(fixture, &reference, sale_ref, owned, case).await;
        return;
    }
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({
            "instId":"BTC-USDT","tdMode":"cash","side":"sell","ordType":"ioc",
            "sz":sold_base,"px":"999","tradeQuoteCcy":"USDT","pxAmendType":"0",
            "clOrdId":"__REQUEST_CL_ORD_ID__"
        }),
        raw_response: envelope(json!([{
            "ordId":"native-cash-sale-001","clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"
        }])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let sale = fixture
        .trade
        .trade(&fixture.config.alias, &close, Some(&fixture.authority))
        .await
        .expect("recorded Close must reach the shared sale sender");
    fixture
        .expect_trade_reason(&sale, "EXCHANGE_POST_OUTCOME_UNKNOWN")
        .await;
    assert!(fixture.feed.lost_create_ack_was_consumed());
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        4 + entry_cancel_posts
    );
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());

    // Recover the original sale, never send a new one. The native lot
    // remains attributed to its original purchase after the sale.
    let sale_id = sale["intent_id"].as_str().unwrap().to_owned();
    let retained = fixture
        ._account
        .execution
        .store
        .lookup_product_intent(
            Instant::now() + Duration::from_secs(3),
            crate::execution_store::IntentLookup::new(
                okx_trade_execution::TradeIntentLookup::IntentId(sale_id.clone()),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let Some(okx_trade_execution::TradeIntentReadback::CashSpotSale(retained)) = retained else {
        panic!("original owner must retain the linked cash sale");
    };
    assert_eq!(retained.plan.original_intent_id, reference);
    assert_eq!(retained.state, okx_trade_execution::IntentState::Unknown);

    // Independent venue execution event. The conservative base fee is
    // actually charged in this scenario; the sub-lot remainder is real.
    let sold_at = jiff::Timestamp::now().as_millisecond().to_string();
    assert!(
        fixture.feed.advance_immutable_signed_phase(
            "cash-buy-filled-balance",
            "cash-sale-filled-balance",
            RecordedGet {
                access_key: "fixture-observer-a".into(),
                path: "/api/v5/account/balance".into(),
                required_query: vec![],
                raw_response: envelope(json!([{
                    "totalEq":nav_after_sale,"adjEq":nav_after_sale,"uTime":sold_at,
                    "details":[
                        {"ccy":"USDT","eq":quote_after_sale,"eqUsd":quote_after_sale,"cashBal":quote_after_sale,
                         "availEq":quote_after_sale,"availBal":quote_after_sale,"frozenBal":"0","liab":"0","uTime":sold_at},
                        {"ccy":"BTC","eq":residual,"eqUsd":residual_usd,"cashBal":residual,
                         "availEq":residual,"availBal":residual,"frozenBal":"0","liab":"0",
                         "uTime":sold_at}
                    ]
                }])),
            },
        ) > 0
    );
    let record_sale_order = || {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), "BTC-USDT".into())],
            raw_response: envelope(json!([{
                "instId":"BTC-USDT","ordId":"native-cash-sale-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"sell","posSide":"net",
                "tdMode":"cash","ordType":"ioc","px":"999","sz":sold_base,
                "accFillSz":sale_filled,"avgPx":"1000","state":sale_state,
                "cTime":sold_at,"uTime":sold_at
            }])),
        });
    };
    let sale_fill = json!([{
        "instType":"SPOT","instId":"BTC-USDT","ordId":"native-cash-sale-001",
        "clOrdId":"__REQUEST_CL_ORD_ID__","tradeId":"cash-sale-trade-001",
        "billId":"cash-sale-bill-001","subType":"2","side":"sell","posSide":"net",
        "fillPx":"1000","fillSz":sale_filled,"fillPnl":"0","fee":sale_fee,
        "feeCcy":"BTC","ts":sold_at,"fillTime":sold_at
    }]);
    let record_sale_history = |fills: Value, bills: Value| {
        // At exact zero BTC the signed balance has no conversion ratio.
        // Each independently arriving fee source must acquire its own
        // finite current native BTC-USD observation, including replay.
        if flat {
            if fills.as_array().is_some_and(|rows| !rows.is_empty()) {
                fixture.feed.expect_current_usd_index("BTC-USD", "1000");
            }
            if bills.as_array().is_some_and(|rows| !rows.is_empty()) {
                fixture.feed.expect_current_usd_index("BTC-USD", "1000");
            }
        }
        for partition in ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"] {
            fixture.feed.expect_get(RecordedGet {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/fills-history".into(),
                required_query: vec![("instType".into(), partition.into())],
                raw_response: envelope(if partition == "SPOT" {
                    fills.clone()
                } else {
                    json!([])
                }),
            });
        }
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/account/bills-archive".into(),
            required_query: vec![],
            raw_response: envelope(bills),
        });
    };
    let sale_status = TradeRequest::Status {
        reference: sale_id.clone(),
    };
    record_sale_order();
    record_sale_history(sale_fill.clone(), json!([]));
    let unbilled = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &sale_status,
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(unbilled["data"]["send_state"], "VENUE_ORDER_VERIFIED");
    assert_eq!(unbilled["data"]["financial_complete"], false, "{unbilled}");
    // The source owner may refuse capture before the terminal proof is
    // reached. Either way Status must identify the actual reached boundary.
    assert!(
        matches!(
            unbilled["data"]["pending_stage"].as_str(),
            Some("source_capture" | "terminal_release")
        ),
        "{unbilled}"
    );
    assert!(
        unbilled["data"]["reason_code"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{unbilled}"
    );
    assert_eq!(
        unbilled["data"]["local_reserve_released"], false,
        "{unbilled}"
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        4 + entry_cancel_posts
    );

    // The independently signed fee bill is a distinct source event.
    let billed_at = jiff::Timestamp::now().as_millisecond().to_string();
    let sale_bill = json!([{
        "billId":"cash-sale-bill-001","instType":"SPOT","instId":"BTC-USDT",
        "ordId":"native-cash-sale-001","tradeId":"cash-sale-trade-001",
        "clOrdId":"__REQUEST_CL_ORD_ID__","ccy":"BTC","type":"2","subType":"2",
        "balChg":negative_debit,"fee":sale_fee,"pnl":"","ts":billed_at
    }]);
    record_sale_order();
    record_sale_history(json!([]), sale_bill.clone());
    let settled_sale = fixture
        .trade
        .trade(&fixture.config.alias, &close, Some(&fixture.authority))
        .await
        .unwrap();
    assert_eq!(settled_sale["data"]["intent"]["intent_id"], sale_id);
    assert_eq!(
        settled_sale["data"]["financial_complete"], true,
        "{settled_sale}"
    );
    assert_eq!(settled_sale["data"]["local_reserve_released"], true);
    assert!(settled_sale["data"].get("pending_stage").is_none());
    assert_eq!(settled_sale["data"]["local_owned_base"], residual);

    // Replayed signed history must not debit the remaining lot again.
    record_sale_order();
    record_sale_history(sale_fill, sale_bill);
    let replayed_sale = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &sale_status,
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(
        replayed_sale["data"]["financial_complete"], true,
        "{replayed_sale}"
    );
    assert_eq!(replayed_sale["data"]["local_owned_base"], residual);

    // Local sale release alone does not close the original purchase.
    // Independent original Status proves either exact zero or retained dust.
    record_filled_buy();
    record_stop(canceled_stop);
    filled_fixture::history(&fixture.feed, None);
    if !flat {
        record_cash_quote_with_lot(&fixture.feed, true, lot);
        fixture.feed.expect_current_public_clock();
    }
    let successor = partial_sale.then(|| record_successor("0.0068"));
    let remaining = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: reference.clone(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(
        remaining["data"]["local_owned_base"], residual,
        "{remaining}"
    );
    if flat {
        assert_eq!(remaining["data"]["financial_complete"], true, "{remaining}");
        assert_eq!(remaining["data"]["remaining_exposure"], "zero");
        assert_eq!(remaining["data"]["central_release"]["state"], "verified");
        assert_eq!(
            remaining["data"]["central_release"]["proof"],
            "SPOT_FULL_CLOSE_TERMINAL"
        );
    } else if let Some(client) = successor {
        assert_eq!(
            remaining["data"]["financial_complete"], false,
            "{remaining}"
        );
        assert_eq!(
            remaining["data"]["protection"]["state"], "live_order_verified",
            "{remaining}"
        );
        assert_eq!(
            remaining["data"]["protection"]["receipt"]["algo_id"],
            "123456790"
        );
        assert_eq!(
            remaining["data"]["protection"]["upper_base_debit"],
            "0.0068068"
        );
        assert_eq!(
            remaining["data"]["protection"]["modeled_owned_remainder"],
            "0.0000803"
        );
        let claim = fixture
            .owner
            .cash_spot_stop_claim(
                Instant::now() + Duration::from_secs(3),
                fixture.config.account_key.wire(),
                reference.clone(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.attempt, 2);
        assert_eq!(claim.client_order_id, client);
    } else {
        assert_eq!(
            remaining["data"]["financial_complete"], false,
            "{remaining}"
        );
        assert_eq!(remaining["data"]["central_release"]["state"], "blocked");
        assert_eq!(
            remaining["data"]["reason_code"], "SPOT_STOP_OWNED_BELOW_MINIMUM",
            "{remaining}"
        );
        assert_eq!(remaining["data"]["protection"]["state"], "pending");
    }
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        4 + entry_cancel_posts + usize::from(partial_sale)
    );
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    drop(capture_lease);
    verify_cash_storage_after_reopen(fixture, &reference, Some(&sale_id), residual, case).await;
}

async fn verify_cash_storage_after_reopen(
    fixture: NativeFixture,
    purchase_id: &str,
    sale_id: Option<&str>,
    expected_owned: &str,
    case: CashLifecycleCase,
) {
    use okx_trade_execution::{IntentState, TradeIntentLookup, TradeIntentReadback};
    let installation = fixture.owner.installation_id().to_owned();
    let account = fixture.config.account_key.wire();
    let campaign = fixture.campaign.clone();
    let receipt = fixture
        ._account
        .execution
        .store
        .central_receipt(
            Instant::now() + Duration::from_secs(3),
            purchase_id.to_owned(),
        )
        .await
        .unwrap()
        .expect("original cash purchase central reservation receipt");
    let before_reservation = fixture
        .owner
        .stopped_inspect_reservation(
            campaign.clone(),
            receipt.reservation_key.clone(),
            receipt.plan_hash.clone(),
        )
        .await
        .unwrap()
        .expect("original cash purchase RiskBook reservation");
    let expected_state = if expected_owned == "0" {
        "RELEASED"
    } else {
        "OPEN"
    };
    assert_eq!(before_reservation.state, expected_state);
    let before_candidates = fixture
        ._account
        .execution
        .store
        .recovery_candidates(Instant::now() + Duration::from_secs(3), 16, 0)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| (entry.intent_id, entry.deadline))
        .collect::<Vec<_>>();
    assert_eq!(
        before_candidates.iter().any(|(id, _)| id == purchase_id),
        expected_owned != "0"
    );
    if let Some(sale_id) = sale_id {
        assert!(!before_candidates.iter().any(|(id, _)| id == sale_id));
    }
    let before_stop = fixture
        .owner
        .cash_spot_stop_claim(
            Instant::now() + Duration::from_secs(3),
            account.clone(),
            purchase_id.to_owned(),
        )
        .await
        .unwrap();
    let terminal_stop = if case == CashLifecycleCase::TriggeredFlat {
        let claim = before_stop.as_ref().expect("original triggered stop claim");
        let key = format!("cash-stop-terminal:{}", claim.client_order_id);
        let receipt = fixture
            ._account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(key.clone()).unwrap(),
            )
            .await
            .unwrap()
            .expect("original terminal stop receipt");
        assert_eq!(receipt.kind, "CASH_SPOT_STOP_TERMINAL");
        let proof: okx_trade_execution::finance::CashSpotStopSettlement =
            serde_json::from_str(&receipt.result_ref).unwrap();
        assert_eq!(proof.terminals.len(), 2);
        assert!(proof.remaining_base.is_zero());
        Some((key, receipt.result_ref))
    } else {
        None
    };
    let before = fixture
        .owner
        .campaign_summary(campaign.clone())
        .await
        .unwrap();
    let root = fixture.shutdown_preserving_storage().await;
    // The old connection and both filesystem leases are gone. Read the
    // original database through the same production owner, not a copied
    // fixture or a replacement set of source rows.
    let reopened = okx_trade_execution::account_worker::UnifiedFinanceHandle::open_native(
        root.clone(),
        installation,
    )
    .await
    .unwrap();
    let deadline = || Instant::now() + Duration::from_secs(3);
    let purchase = reopened
        .lookup_product_intent(
            account.clone(),
            TradeIntentLookup::IntentId(purchase_id.into()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    let TradeIntentReadback::CashSpot(purchase) = purchase else {
        panic!("original cash purchase missing after owner reopen");
    };
    assert_eq!(
        purchase.state,
        if matches!(
            case,
            CashLifecycleCase::ZeroFill | CashLifecycleCase::PartialCancelled
        ) {
            IntentState::Cancelled
        } else {
            IntentState::Filled
        }
    );
    if let Some(sale_id) = sale_id {
        let sale = reopened
            .lookup_product_intent(
                account.clone(),
                TradeIntentLookup::IntentId(sale_id.into()),
                deadline(),
            )
            .await
            .unwrap()
            .unwrap();
        let TradeIntentReadback::CashSpotSale(sale) = sale else {
            panic!("original linked sale missing after owner reopen");
        };
        assert_eq!(
            sale.state,
            match case {
                CashLifecycleCase::PartialSale => IntentState::Cancelled,
                CashLifecycleCase::SaleClockRefusal => IntentState::Rejected,
                _ => IntentState::Filled,
            }
        );
        assert_eq!(sale.plan.original_intent_id, purchase_id);
    }
    let after_candidates = reopened
        .recovery_candidates(account.clone(), 16, 0, deadline())
        .await
        .unwrap()
        .into_iter()
        .map(|entry| (entry.intent_id, entry.deadline))
        .collect::<Vec<_>>();
    assert_eq!(after_candidates, before_candidates);
    let after_stop = reopened
        .cash_spot_stop_claim(deadline(), account.clone(), purchase_id.to_owned())
        .await
        .unwrap();
    assert_eq!(after_stop, before_stop);
    if let Some((key, proof)) = terminal_stop {
        let receipt = reopened
            .operation(deadline(), account.clone(), key)
            .await
            .unwrap()
            .expect("terminal stop receipt after owner reopen");
        assert_eq!(receipt.kind, "CASH_SPOT_STOP_TERMINAL");
        assert_eq!(receipt.result_ref, proof);
    }
    let lots = reopened
        .active_lots(account, "BTC-USDT".into(), deadline())
        .await
        .unwrap();
    let owned =
        okx_trade_execution::finance::cash_spot_owned_base("BTC-USDT", purchase_id, &lots).unwrap();
    assert_eq!(owned.normalize().to_string(), expected_owned);
    let after_reservation = reopened
        .stopped_inspect_reservation(campaign.clone(), receipt.reservation_key, receipt.plan_hash)
        .await
        .unwrap()
        .expect("original RiskBook reservation after owner reopen");
    assert_eq!(after_reservation, before_reservation);
    assert_eq!(after_reservation.state, expected_state);
    let after = reopened.campaign_summary(campaign).await.unwrap();
    assert_eq!(after.reserved_entry_usd, before.reserved_entry_usd);
    assert_eq!(after.reserved_loss_usd, before.reserved_loss_usd);
    assert_eq!(after.remaining_entry_usd, before.remaining_entry_usd);
    assert_eq!(after.consumed_entry_usd, before.consumed_entry_usd);
    assert_eq!(after.consumed_loss_usd, before.consumed_loss_usd);
    assert_eq!(after.remaining_loss_usd, before.remaining_loss_usd);
    let mut closed = reopened.termination_signal();
    drop(reopened);
    tokio::time::timeout(Duration::from_secs(3), closed.wait_for(|v| *v))
        .await
        .expect("REOPENED_FINANCE_OWNER_TERMINATION_TIMEOUT")
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn risk_book_contract_native_maintenance_installs_original_opening_before_market_admission() {
    let fixture = fixture().await;
    let (shutdown, stopped) = watch::channel(false);
    let service = fixture.trade.clone();
    let maintenance = tokio::spawn(async move { service.run(stopped).await });
    // This predicate reads the ORIGINAL owner receipt. The fresh campaign must
    // age past its production two-second history cutoff; no timestamp/cursor
    // is manufactured to bypass that boundary. The interval only bounds SQL
    // observation frequency; it neither supplies GET pages nor drives finance.
    let mut observations = tokio::time::interval(Duration::from_millis(25));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            observations.tick().await;
            let summary = fixture
                .owner
                .campaign_summary(fixture.campaign.clone())
                .await
                .unwrap();
            if summary.opening.is_some() {
                break;
            }
        }
    })
    .await
    .expect("NATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING");
    let request = execute();
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    assert_eq!(
        result.unwrap_err(),
        "instrument 'BTC-USDT-SWAP' is not present in reference data"
    );
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    shutdown.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), maintenance)
        .await
        .unwrap()
        .unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_maintenance_reads_are_scoped_and_survive_reopen() {
    let fixture = fixture().await;
    let account_key = fixture.config.account_key.wire();
    let deadline = || Instant::now() + Duration::from_secs(3);
    // The same production plan-definition operation creates the manual
    // instance. This is not a test INSERT or a second account writer.
    fixture
        .owner
        .plan_definition(deadline(), account_key.clone(), "manual".into(), true)
        .await
        .unwrap();
    let instances = fixture
        ._account
        .execution
        .store
        .strategy_instances(deadline())
        .await
        .unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].instance_id, "manual");
    let listed = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &okx_ipc_contracts::trading::StrategyRequest::List {},
            None,
        )
        .await
        .unwrap();
    assert_eq!(listed["data"]["instances"].as_array().unwrap().len(), 1);
    assert_eq!(listed["data"]["instances"][0]["instance_id"], "manual");
    assert!(
        fixture
            ._account
            .execution
            .store
            .reconcilable_intents_page(deadline(), 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fixture
            .owner
            .strategy_instances(deadline(), "foreign-account".into())
            .await
            .is_err()
    );
    assert!(
        fixture
            .owner
            .reconcilable_intents_page("foreign-account".into(), 10, 0, deadline())
            .await
            .is_err()
    );
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
    fixture.registry.shutdown().await;
    let root = fixture.root.clone();
    let installation = fixture.owner.installation_id().to_owned();
    let mut closed = fixture.owner.termination_signal();
    drop(fixture);
    tokio::time::timeout(Duration::from_secs(3), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    let owner = UnifiedFinanceHandle::open_native(root.clone(), installation)
        .await
        .unwrap();
    assert!(
        owner
            .configured_campaign(deadline())
            .await
            .unwrap()
            .is_some()
    );
    let reloaded = NativeFinanceRisk::from_owner(owner.clone())
        .resolved()
        .await
        .unwrap();
    assert!(!reloaded.campaign_id().unwrap().is_empty());
    drop(reloaded);
    let instances = owner
        .strategy_instances(deadline(), account_key.clone())
        .await
        .unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].instance_id, "manual");
    assert!(
        owner
            .reconcilable_intents_page(account_key, 10, 0, deadline())
            .await
            .unwrap()
            .is_empty()
    );
    let mut closed = owner.termination_signal();
    drop(owner);
    tokio::time::timeout(Duration::from_secs(3), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn risk_book_contract_native_public_execute_lost_ack_and_replay_send_once() {
    let mut fixture = fixture().await;
    let (maintenance_stop, stopped) = watch::channel(false);
    let service = fixture.trade.clone();
    let maintenance = tokio::spawn(async move { service.run(stopped).await });
    let mut observations = tokio::time::interval(Duration::from_millis(25));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            observations.tick().await;
            if fixture
                .owner
                .campaign_summary(fixture.campaign.clone())
                .await
                .unwrap()
                .opening
                .is_some()
            {
                break;
            }
        }
    })
    .await
    .expect("NATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING");
    maintenance_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), maintenance)
        .await
        .unwrap()
        .unwrap();

    let (market, public, market_socket) = raw_market();
    let mut updates = public.subscribe_market_updates();
    let (market_stop, stopped) = watch::channel(false);
    let market_task = tokio::spawn(market.run(stopped));
    public.demand_instrument("BTC-USDT-SWAP").await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if public
                .risk_fresh_snapshot(
                    "BTC-USDT-SWAP",
                    jiff::Timestamp::now().as_millisecond() as u64,
                    2_000,
                    180_000,
                    jiff::Timestamp::now().to_string(),
                )
                .await
                .is_ok()
            {
                break;
            }
            updates.changed().await.unwrap();
        }
    })
    .await
    .expect("original production market parser must accept raw venue frames");
    *fixture.market_boundary.market.lock().unwrap() = Some((market_socket, public.clone()));
    fixture.trade = Arc::new(TradeService::new(
        fixture.registry.clone(),
        public,
        NativeRiskClient::local(
            NativeFinanceRisk::new(
                fixture.owner.clone(),
                fixture.owner.installation_id().into(),
                fixture.campaign.clone(),
            )
            .unwrap(),
        ),
    ));
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    // This witness explicitly captures fresh account sources before Execute.
    // The timer is not an independent test operand here: do not let it
    // race that capture or the two finite order readbacks on the same owner.
    let capture_owner = fixture._account.clone();
    let capture_lease = tokio::time::timeout(
        Duration::from_secs(10),
        capture_owner.recorded_capture_gate.write(),
    )
    .await
    .expect("NATIVE_FINANCE_TIMEOUT_PHASE=READINESS");
    filled_fixture::refresh_flat_entry_evidence(&fixture).await;
    // Market freshness must not depend on the duration of a durable COMMIT.
    // Keep the original two complete signed inventories as separate evidence.
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let now = jiff::Timestamp::now().as_millisecond().to_string();
    fixture.feed.expect_current_public_clock();
    // Each observation belongs to a concrete production assessment. The
    // post-HELD assessment must perform NEW signed reads; it cannot borrow
    // either earlier phase's source. There are no spare/optional responses.
    // plan.rs: fee_schedule_until → configured_leverage_until.
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
    // execute.rs: pre-reserve original entry quote.
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &now);
    // revalidate_held_entry_quote: independent post-HELD assessment.
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
    fixture.feed.expect_post(RecordedPost {
        access_key:"fixture-executor-a".into(), path:"/api/v5/trade/order".into(),
        expected_body:json!({"instId":"BTC-USDT-SWAP","tdMode":"cross","clOrdId":"__REQUEST_CL_ORD_ID__",
            "side":"buy","posSide":"long","ordType":"limit","sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__","tpTriggerPxType":"mark",
                "slTriggerPx":"900","slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response:envelope(json!([{"ordId":"native-lost-ack-001","clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    // Two named public readbacks: same-key Execute replay, then explicit Status.
    for _ in 0..2 {
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), "BTC-USDT-SWAP".into())],
            raw_response: envelope(
                json!([{"instId":"BTC-USDT-SWAP","ordId":"native-lost-ack-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"long","tdMode":"cross",
                "ordType":"limit","px":"1000","sz":"0.1","accFillSz":"0","avgPx":"",
                "state":"live","cTime":now,"uTime":now}]),
            ),
        });
    }
    fixture.feed.arm_lost_next_create_ack();
    let mut request = execute();
    if let TradeRequest::Execute { expires_in_ms, .. } = &mut request {
        *expires_in_ms = 10_000;
    }
    let execute_started = Instant::now();
    let first = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    let execute_elapsed_ms = execute_started.elapsed().as_millis();
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    let first = first.unwrap_or_else(|reason| {
        panic!(
            "Native public Execute boundary: elapsed_ms={execute_elapsed_ms} reason={reason}"
        )
    });
    fixture
        .expect_trade_reason(&first, "EXCHANGE_POST_OUTCOME_UNKNOWN")
        .await;
    // Native financial evidence: one canonical semantic hash survives a lost
    // exchange ACK on the original installation writer, not a retired fixture.
    let account_key = fixture.config.account_key.wire();
    let idempotency = match &request {
        TradeRequest::Execute {
            idempotency_key, ..
        } => idempotency_key.clone(),
        _ => unreachable!("Native public Create fixture must be Execute"),
    };
    use sha2::Digest as _;
    let semantic = request.canonical_semantic_json(&account_key).unwrap();
    let expected_hash = format!("{:x}", sha2::Sha256::digest(semantic.as_bytes()));
    let stored = fixture
        .owner
        .lookup_intent(
            account_key,
            okx_trade_execution::TradeIntentLookup::IdempotencyKey(idempotency),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .expect("Native finance owner retains the original semantic request");
    assert_eq!(stored.intent_id, first["intent_id"].as_str().unwrap());
    assert_eq!(stored.request_hash, expected_hash);
    assert_eq!(first["status"], "unknown", "{first}");
    assert_eq!(
        first["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{first}"
    );
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        2
    );
    assert!(fixture.feed.lost_create_ack_was_consumed());
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    let reference = first["intent_id"].as_str().unwrap().to_owned();
    // The retry is semantically identical, but its decimal spelling differs.
    // It must resolve the original durable intent, not claim another Create.
    let mut retry = request.clone();
    if let TradeRequest::Execute {
        sizing, protection, ..
    } = &mut retry
    {
        *sizing = okx_ipc_contracts::trading::Sizing::Contracts {
            contracts: "0.1000".into(),
        };
        *protection = Some(okx_ipc_contracts::trading::Protection::Price {
            stop_price: "900.000".into(),
        });
    }
    let replay = fixture
        .trade
        .trade(&fixture.config.alias, &retry, Some(&fixture.authority))
        .await
        .expect("same-key replay must reconcile original Native intent");
    assert_eq!(replay["data"]["intent"]["intent_id"], reference, "{replay}");
    let status = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: reference.clone(),
            },
            None,
        )
        .await
        .expect("public Status observes the same original intent");
    assert_eq!(status["data"]["intent"]["intent_id"], reference, "{status}");
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        1,
        "no Create replay"
    );
    let assessment_reads = fixture
        .feed
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|request| {
            if request.contains("/api/v5/account/trade-fee?") {
                Some("fee")
            } else if request.contains("/api/v5/account/leverage-info?") {
                Some("leverage")
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(
        assessment_reads,
        ["fee", "leverage", "leverage", "fee", "fee", "leverage"]
    );
    assert_eq!(
        fixture.feed.unconsumed_reads(),
        0,
        "all and only named observations consumed"
    );
    drop(capture_lease);
    drop(capture_owner);
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    fixture.finish().await;
}

#[path = "accounts_native_strategy_contract_tests.rs"]
mod native_strategies;

#[path = "accounts_native_crash_contract_tests.rs"]
mod native_crash;

#[path = "accounts_native_partial_entry_contract_tests.rs"]
mod native_partial_entry;

#[path = "accounts_native_filled_fixture.rs"]
pub(crate) mod filled_fixture;

#[path = "accounts_native_execute_safety_contract_tests.rs"]
mod native_execute_safety;

#[path = "accounts_native_partial_protection_contract_tests.rs"]
mod native_partial_protection;

#[path = "accounts_native_multiaccount_contract_tests.rs"]
mod native_multiaccount;

#[path = "accounts_native_multiaccount_reserve_contract_tests.rs"]
mod native_multiaccount_reserve;

#[path = "accounts_native_fee_correction_contract_tests.rs"]
mod native_fee_correction;

#[path = "accounts_native_diagnostic_contract_tests.rs"]
mod native_diagnostics;

#[path = "accounts_native_multi_close_contract_tests.rs"]
mod native_multi_close;

#[path = "accounts_native_public_cohort_contract_tests.rs"]
mod native_public_cohort;

#[path = "accounts_native_snapshot_contract_tests.rs"]
mod native_snapshot;

#[path = "accounts_native_changed_source_contract_tests.rs"]
mod native_changed_source;

#[path = "accounts_native_reserve_recovery_contract_tests.rs"]
mod native_reserve_recovery;

#[path = "accounts_native_add_contract_tests.rs"]
mod native_add;

#[path = "accounts_native_public_fairness_contract_tests.rs"]
mod native_public_fairness;

#[path = "accounts_native_second_instrument_contract_tests.rs"]
mod native_second_instrument;

#[path = "accounts_native_post_release_correction_contract_tests.rs"]
mod native_post_release_correction;

#[path = "accounts_native_stale_diagnostic_contract_tests.rs"]
mod native_stale_diagnostic;

#[path = "accounts_native_engine_contract_tests.rs"]
mod native_engine;
#[path = "accounts_native_engine_research_contract_tests.rs"]
mod native_engine_research;

#[path = "accounts_native_source_diagnostic_contract_tests.rs"]
mod native_source_diagnostic;

#[path = "accounts_native_observation_contract_tests.rs"]
mod native_observation;
