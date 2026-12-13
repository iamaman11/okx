//! Fresh Native partial exposure: exact stops, late-fill fencing and one resize.
use super::filled_fixture::*;
use super::*;
use rust_decimal::Decimal;

#[tokio::test]
async fn risk_book_contract_native_safety_cancel_unavailable_ack_is_not_reposted_or_released() {
    let mut fixture = fixture().await;
    let (stop, market, _socket, _public) = opened_market(&mut fixture).await;
    let entry = create_entry(&fixture).await;
    let account = fixture._account.clone();
    let timer = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let original = intent(&fixture, &entry).await;
    let stop_client = format!("s{}", &original.client_order_id[..31]);
    let at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.9998", "0.04");
    history_amount(
        &fixture.feed,
        Some((OPEN_ORDER, "cancel-loss-partial", "buy", at)),
        "0.04",
        "-0.0002",
    );
    capture(&fixture).await;
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    let mut stopped_expected = serde_json::to_value(&before).unwrap();
    stopped_expected["book_sequence"] = json!(before.book_sequence + 1); // real protection STOP
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/cancel-order".into(),
        expected_body: json!({"instId":INSTRUMENT,"clOrdId":original.client_order_id}),
        // The exact POST has happened, but its response cannot be decoded.
        // This is an unavailable acknowledgement, never a negative grant.
        raw_response: vec![0xff],
    });
    for turn in 0..2 {
        // Clock/rate admission belongs only to a possible new send.
        // The second assessment reads the durable claim before admission
        // and must neither request a fresh mutation clock nor repeat POST.
        if turn == 0 {
            fixture.feed.expect_public_clock(envelope(
                json!([{"ts":jiff::Timestamp::now().as_millisecond().to_string()}]),
            ));
        }
        order_cumulative(
            &fixture.feed,
            OPEN_ORDER,
            "buy",
            at,
            "partially_filled",
            "0.04",
        );
        if turn == 0 {
            live_stop(&fixture.feed, &stop_client, "0.04", "canceled");
        }
        snapshot(&fixture.feed, "99.9998", "0.04");
        order_cumulative(
            &fixture.feed,
            OPEN_ORDER,
            "buy",
            at,
            "partially_filled",
            "0.04",
        );
        let result = status(&fixture, &entry).await;
        assert_eq!(result["status"], "partial", "{result}");
        assert_eq!(result["data"]["protection_incident"], true, "{result}");
        assert_eq!(result["data"]["financial_complete"], false, "{result}");
        assert_eq!(
            result["data"]["central_release"]["state"], "blocked",
            "{result}"
        );
        assert_eq!(
            result["data"]["compensation"]["reason_code"],
            "SAFETY_CANCEL_OUTCOME_UNKNOWN_NO_RESUBMIT",
            "{result}"
        );
        assert_eq!(
            fixture.feed.outbound_posts.lock().unwrap().len(),
            2,
            "entry Create plus one cancellation, never another Create/cancel"
        );
        assert_eq!(
            serde_json::to_value(
                fixture
                    .owner
                    .campaign_summary(fixture.campaign.clone())
                    .await
                    .unwrap()
            )
            .unwrap(),
            stopped_expected
        );
        let operation = account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!(
                    "safety_cancel_{}",
                    original.client_order_id
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        let operation = operation.expect("durable possible-send marker survives missing ACK");
        assert_eq!(operation.kind, "safety_cancel");
        assert_eq!(
            operation.result_ref, "POSTING",
            "unknown cancellation cannot manufacture terminal verification"
        );
    }
    assert_transcript_consumed(&fixture);
    drop(timer);
    drop(account);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market)
        .await
        .unwrap()
        .unwrap();
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_partial_stop_and_late_fill_keep_durable_failure_fence() {
    let mut fixture = fixture().await;
    let (market_stop, market_task, _socket, _public) = opened_market(&mut fixture).await;
    let entry = create_entry(&fixture).await;
    let account = fixture._account.clone();
    let timer_capture = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let original = intent(&fixture, &entry).await;
    let stop_client = format!("s{}", &original.client_order_id[..31]);
    let partial_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.9998", "0.04");
    history_amount(
        &fixture.feed,
        Some((OPEN_ORDER, "partial-protected-first", "buy", partial_at)),
        "0.04",
        "-0.0002",
    );
    capture(&fixture).await;

    // The original attached stop is accepted only at the actual partial fill,
    // with independent live venue evidence and the corresponding signed bill.
    order_cumulative(
        &fixture.feed,
        OPEN_ORDER,
        "buy",
        partial_at,
        "partially_filled",
        "0.04",
    );
    live_stop(&fixture.feed, &stop_client, "0.04", "live");
    status_finance(&fixture.feed, "99.9998", "0.04");
    let partial = status(&fixture, &entry).await;
    assert_eq!(
        partial["data"]["intent"]["state"], "PARTIALLY_FILLED",
        "{partial}"
    );
    assert_eq!(
        partial["data"]["protection"]["quantity"], "0.04",
        "{partial}"
    );
    assert_eq!(partial["data"]["protection_incident"], false, "{partial}");
    assert_eq!(
        partial["data"]["entry_fill_evidence"]["state"],
        "verified_native_fill_and_bill_fee_sources",
        "{partial}"
    );
    assert_eq!(
        partial["data"]["incremental_entry_settlement"]["state"], "verified_or_no_change",
        "{partial}"
    );
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(before.consumed_entry_usd, "0.4002");
    assert_reserved_lot(&fixture, &entry, Decimal::new(4, 2)).await;

    // A real failed stop creates a durable incident. The emergency readback
    // discovers a late fill before finance has ingested its additional 0.06.
    // Venue 0.1 versus SQL 0.04 cannot authorize a guessed safety Close.
    // The entire 0.1 order has filled, so OKX reports filled, not canceled.
    let late_at = jiff::Timestamp::now().as_millisecond();
    order_cumulative(
        &fixture.feed,
        OPEN_ORDER,
        "buy",
        partial_at,
        "partially_filled",
        "0.04",
    );
    live_stop(&fixture.feed, &stop_client, "0.04", "canceled");
    snapshot(&fixture.feed, "99.9998", "0.04");
    order_cumulative(&fixture.feed, OPEN_ORDER, "buy", late_at, "filled", "0.1");
    let failed = status(&fixture, &entry).await;
    assert_failure_fence(&failed);
    assert_eq!(
        intent(&fixture, &entry).await.incident.as_deref(),
        Some("PROTECTION_PENDING_OR_FAILED")
    );
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before
    );
    let readiness = fixture
        .trade
        .trade(&fixture.config.alias, &TradeRequest::Preflight {}, None)
        .await
        .unwrap();
    assert_eq!(readiness["state"], "blocked", "{readiness}");
    assert!(
        readiness["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "ACCOUNT_STOP"),
        "{readiness}"
    );

    // A later authenticated live GET of the old 0.04 stop cannot repair the
    // durable incident or cover the independently observed 0.1 late fill.
    live_stop(&fixture.feed, &stop_client, "0.04", "live");
    let later = account
        .execution
        .trade
        .algo_order_by_client_id(&stop_client)
        .await
        .unwrap();
    assert_eq!(later.state, "live");
    assert_eq!(later.size, "0.04");
    order_cumulative(&fixture.feed, OPEN_ORDER, "buy", late_at, "filled", "0.1");
    snapshot(&fixture.feed, "99.9995", "0.1");
    order_cumulative(&fixture.feed, OPEN_ORDER, "buy", late_at, "filled", "0.1");
    let replay = status(&fixture, &entry).await;
    assert_failure_fence(&replay);
    assert_eq!(
        intent(&fixture, &entry).await.incident.as_deref(),
        Some("PROTECTION_PENDING_OR_FAILED")
    );
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before
    );

    // The account's independent original source owner can subsequently ingest
    // the late execution and its own bill. Capture alone cannot clear the
    // protection incident, settle/refund the entry or release live exposure.
    snapshot(&fixture.feed, "99.9995", "0.1");
    history_amount(
        &fixture.feed,
        Some((OPEN_ORDER, "partial-protected-late", "buy", late_at)),
        "0.06",
        "-0.0003",
    );
    crate::source_capture::capture_account_sources_measured(
        &account.observer,
        &account.private_ws,
        &account.execution,
    )
    .await
    .unwrap();
    let (risk, stops) = fixture
        .owner
        .financial_readiness(
            fixture.config.account_key.wire(),
            None,
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert!(risk.nav_complete);
    assert_eq!(risk.daily_loss_usd, Decimal::new(5, 4));
    assert!(
        stops > 0,
        "independent finance ingest must preserve the safety STOP"
    );
    assert_reserved_lot(&fixture, &entry, Decimal::new(1, 1)).await;
    assert_eq!(
        intent(&fixture, &entry).await.incident.as_deref(),
        Some("PROTECTION_PENDING_OR_FAILED")
    );
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        1,
        "only original Create: no speculative safety POST or replay"
    );
    assert_transcript_consumed(&fixture);
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(timer_capture);
    drop(account);
    fixture.finish().await;
}

#[tokio::test]
async fn risk_book_contract_native_partial_reduce_stop_resize_needs_signed_readback_and_sends_once()
{
    partial_reduce(LifecycleSide::Long, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_short_reduce_resizes_stop_once_after_signed_readback() {
    partial_reduce(LifecycleSide::Short, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_dated_long_reduce_resizes_stop_once_after_signed_readback() {
    partial_reduce(LifecycleSide::Long, true).await;
}

#[tokio::test]
async fn risk_book_contract_native_dated_short_reduce_resizes_stop_once_after_signed_readback() {
    partial_reduce(LifecycleSide::Short, true).await;
}

async fn partial_reduce(direction: LifecycleSide, dated: bool) {
    let mut fixture = fixture().await;
    let (market_stop, market_task, socket, public, instrument, reference) = if dated {
        let (stop, task, socket, public, reference, instrument) =
            super::native_second_instrument::opened_dated_operation_market(
                &mut fixture,
                direction,
                1,
                "0.01",
                "0.01",
            )
            .await;
        (stop, task, socket, public, instrument, Some(reference))
    } else {
        let (stop, task, socket, public) = opened_market(&mut fixture).await;
        (stop, task, socket, public, INSTRUMENT, None)
    };
    let entry = if dated {
        capture_at(&fixture, "reduce_flat").await;
        fixture
            .market_boundary
            .market_updates_expected
            .store(3, Ordering::SeqCst);
        fixture
            .market_boundary
            .publish_market_observation(Instant::now() + Duration::from_secs(3))
            .await;
        super::native_add::create_entry(&fixture, instrument, direction).await
    } else {
        create_entry_for_side(&fixture, direction, false).await
    };
    let account = fixture._account.clone();
    let timer_capture = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let original = intent(&fixture, &entry).await;
    if dated {
        super::native_add::recover_dated_ack(&fixture, &original, OPEN_ORDER, direction).await;
    }
    let stop_client = format!("s{}", &original.client_order_id[..31]);
    let opened_at = recorded_fill_before_snapshot(instrument);
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction);
    history_for_side(
        &fixture.feed,
        instrument,
        Some((OPEN_ORDER, "resize-entry", direction.entry(), opened_at)),
        direction,
    );
    capture_at(&fixture, "reduce_open_fill").await;
    order_for_side(
        &fixture.feed,
        instrument,
        OPEN_ORDER,
        direction.entry(),
        opened_at,
        direction,
    );
    live_stop_for_contract(
        &fixture.feed,
        instrument,
        &stop_client,
        "0.1",
        "live",
        direction,
    );
    status_finance_for_contract(&fixture.feed, instrument, "99.9995", "0.1", direction);
    let opened = status(&fixture, &entry).await;
    assert_eq!(opened["data"]["protection"]["quantity"], "0.1", "{opened}");
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();

    close_market_for_instrument(&socket, &public, 3, instrument).await;
    // The verified clock is sampled when the reduce request reaches the
    // exchange boundary, after planning and SQL source observations.
    fixture.feed.expect_current_public_clock();
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction); // reduction plan
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction); // final signed position
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),"posSide":direction.position(),
            "ordType":"ioc","sz":"0.04","px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":CLOSE_ORDER,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let reduce: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_partial_reduce_resize",
        "operation":"reduce","strategy_instance":"manual","instrument":instrument,
        "side":direction.position(),"sizing":{"contracts":"0.04"},
        "order":{"type":"ioc","max_slippage_bps":10},"protection":null,
        "expires_in_ms":10000}))
    .unwrap();
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &reduce, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let reduction = sent["intent_id"].as_str().unwrap();
    let reducing = intent(&fixture, reduction).await;
    // The reduction has an uncertain original create ACK. A Replace must
    // refuse this non-entry target before canceling or submitting anything.
    assert!(!reducing.risk_increase);
    let replace_reduction: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_replace_reduce_refused",
        "operation":"replace","strategy_instance":"manual","instrument":instrument,
        "side":direction.position(),"sizing":{"contracts":"0.04"},
        "order":{"type":direction.entry_type(),"limit_price":"1000","reference":reduction,
            "max_slippage_bps":10},
        "protection":{"stop_price":direction.stop()},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(replace_reduction.valid());
    assert_eq!(
        fixture
            .trade
            .trade(&fixture.config.alias, &replace_reduction, None)
            .await,
        Err("REPLACE_REQUIRES_ENTRY_INTENT".into())
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
    let unchanged = intent(&fixture, reduction).await;
    assert_eq!(unchanged.state, reducing.state);
    assert_eq!(unchanged.revision, reducing.revision);
    let reduced_at = recorded_fill_before_snapshot(instrument);
    if dated {
        // Dated history requires the independently verified order identity.
        reduce_order_for_contract(&fixture.feed, instrument, reduced_at, direction);
        let (observed, _) = fixture
            .trade
            .observe_intent_order(&fixture._account, reducing.clone())
            .await
            .unwrap();
        assert_eq!(observed.exchange_order_id.as_deref(), Some(CLOSE_ORDER));
        assert_eq!(observed.state, okx_trade_execution::IntentState::Filled);
    }
    snapshot_for_side(&fixture.feed, instrument, "99.9993", "0.06", direction);
    history_amount_for_contract(
        &fixture.feed,
        instrument,
        Some((CLOSE_ORDER, "resize-reduce", direction.exit(), reduced_at)),
        "0.04",
        "-0.0002",
        direction,
    );
    capture_at(&fixture, "reduce_close_fill").await;
    assert_reduce_allocation(
        &fixture,
        instrument,
        &reducing,
        "resize-reduce",
        CLOSE_ORDER,
        Decimal::new(4, 2),
    )
    .await;
    reduce_order_for_contract(&fixture.feed, instrument, reduced_at, direction);
    status_finance_for_contract(&fixture.feed, instrument, "99.9993", "0.06", direction);
    live_stop_for_contract(
        &fixture.feed,
        instrument,
        &stop_client,
        "0.1",
        "live",
        direction,
    );
    // Stop resize has its own fresh signed time witness after fill capture.
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/amend-algos".into(),
        expected_body: json!({"instId":instrument,"algoId":STOP,
            "reqId":reducing.client_order_id,"newSz":"0.06","cxlOnFail":false}),
        raw_response: envelope(json!([{"algoId":STOP,
            "reqId":reducing.client_order_id,"sCode":"0"}])),
    });
    let lost_amend = direction == LifecycleSide::Short;
    if lost_amend {
        fixture.feed.arm_lost_next_amend_ack();
    }
    let ack = status(&fixture, reduction).await;
    assert_eq!(
        ack["data"]["protection_adjustment"]["state"],
        if lost_amend {
            "blocked"
        } else {
            "ack_source_pending"
        },
        "{ack}"
    );
    if lost_amend {
        assert_eq!(
            ack["data"]["protection_adjustment"]["reason_code"],
            "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT",
            "{ack}"
        );
    }
    // An amend ACK is not a smaller verified stop receipt.
    assert_eq!(
        account
            .execution
            .store
            .protection(Instant::now() + Duration::from_secs(3), entry.clone())
            .await
            .unwrap()
            .unwrap()
            .quantity,
        Decimal::new(1, 1)
    );

    // Even a signed GET retaining the old size must remain pending with no
    // second amend. A separate exact 0.06 GET finally commits verification.
    let pending = if lost_amend {
        "blocked"
    } else {
        "ack_source_pending"
    };
    let mut observations = vec![("0.1", pending, None)];
    if lost_amend {
        // Correct size alone is insufficient: absent or older exchange
        // update times cannot resolve a durable, unknown amendment.
        observations.extend([
            ("0.06", "blocked", None),
            ("0.06", "blocked", Some(reduced_at)),
        ]);
    }
    observations.extend([
        ("0.06", "verified", Some(0)),
        ("0.06", "historical_terminal", None),
    ]);
    for (size, expected, venue_update) in observations {
        reduce_order_for_contract(&fixture.feed, instrument, reduced_at, direction);
        status_finance_for_contract(&fixture.feed, instrument, "99.9993", "0.06", direction);
        if expected != "historical_terminal" {
            if lost_amend && size == "0.06" {
                let update = venue_update
                    .map(|at| {
                        if at == 0 {
                            jiff::Timestamp::now().as_millisecond()
                        } else {
                            at
                        }
                    })
                    .map(|at| at.to_string())
                    .unwrap_or_default();
                get(
                    &fixture.feed,
                    "fixture-executor-a",
                    "/api/v5/trade/order-algo",
                    vec![("algoClOrdId", &stop_client)],
                    json!([{
                        "instId":instrument,"algoId":STOP,"algoClOrdId":stop_client,
                        "state":"live","sz":size,"side":direction.exit(),
                        "posSide":direction.position(),"tdMode":"cross","ordType":"conditional",
                        "slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1",
                        "uTime":update
                    }]),
                );
            } else {
                live_stop_for_contract(
                    &fixture.feed,
                    instrument,
                    &stop_client,
                    size,
                    "live",
                    direction,
                );
            }
        }
        let readback = status(&fixture, reduction).await;
        assert_eq!(
            readback["data"]["protection_adjustment"]["state"], expected,
            "{readback}"
        );
        assert_eq!(
            readback["data"]["central_release"]["state"],
            if matches!(expected, "verified" | "historical_terminal") {
                "verified"
            } else {
                "pending"
            },
            "{readback}"
        );
        if matches!(expected, "verified" | "historical_terminal") {
            assert_eq!(
                readback["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
                "{readback}"
            );
        } else {
            assert_eq!(
                account
                    .execution
                    .store
                    .protection(Instant::now() + Duration::from_secs(3), entry.clone())
                    .await
                    .unwrap()
                    .unwrap()
                    .quantity,
                Decimal::new(1, 1),
                "unconfirmed source must not change the durable stop"
            );
            if lost_amend {
                assert_eq!(
                    readback["data"]["protection_adjustment"]["reason_code"],
                    "PROTECTION_SHRINK_OUTCOME_UNKNOWN_NO_RESUBMIT",
                    "{readback}"
                );
            }
        }
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 3);
    }
    if lost_amend {
        let store = &account.execution.store;
        let key = format!("protection-shrink:{entry}:0.06");
        let operation = || crate::execution_store::OperationId::new(key.clone()).unwrap();
        let original_begin = store
            .operation(Instant::now() + Duration::from_secs(3), operation())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(original_begin.result_ref, "POSTING");
        let confirmation = store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!("{key}:verified")).unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(confirmation.result_ref, "VERIFIED_FROM_SOURCE");
        assert_eq!(confirmation.request_hash, original_begin.request_hash);

        // Model the owner receiving the original delayed ACK concurrently
        // from two callers. The actual venue mutation was already proven
        // from the independent source; neither delivery may rewrite BEGIN.
        let (owner, account_key) = store.scope();
        let (a, b) = tokio::join!(
            owner.acknowledge_protection_resize(
                Instant::now() + Duration::from_secs(3),
                account_key.into(),
                key.clone(),
                original_begin.request_hash.clone(),
            ),
            owner.acknowledge_protection_resize(
                Instant::now() + Duration::from_secs(3),
                account_key.into(),
                key.clone(),
                original_begin.request_hash.clone(),
            ),
        );
        a.unwrap();
        b.unwrap();
        let after = store
            .operation(Instant::now() + Duration::from_secs(3), operation())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.result_ref, original_begin.result_ref);
        assert_eq!(after.committed_at, original_begin.committed_at);
        assert_eq!(after.request_hash, original_begin.request_hash);
        let after_confirmation = store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!("{key}:verified")).unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_confirmation.result_ref, confirmation.result_ref);
        assert_eq!(after_confirmation.committed_at, confirmation.committed_at);
        assert_eq!(after_confirmation.request_hash, confirmation.request_hash);
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 3);
    }
    assert_eq!(
        account
            .execution
            .store
            .protection(Instant::now() + Duration::from_secs(3), entry.clone())
            .await
            .unwrap()
            .unwrap()
            .quantity,
        Decimal::new(6, 2)
    );
    // The opening Status must use the independently verified smaller stop,
    // although its historical gross executed quantity remains 0.1.
    get(
        &fixture.feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![
            ("instId", instrument),
            ("clOrdId", &original.client_order_id),
        ],
        json!([{"instId":instrument,"ordId":OPEN_ORDER,
            "clOrdId":original.client_order_id,"side":direction.entry(),"posSide":direction.position(),
            "tdMode":"cross","ordType":direction.entry_type(),"px":"1000","sz":"0.1",
            "accFillSz":"0.1","avgPx":"1000","state":"filled",
            "cTime":opened_at.to_string(),"uTime":opened_at.to_string()}]),
    );
    live_stop_for_contract(
        &fixture.feed,
        instrument,
        &stop_client,
        "0.06",
        "live",
        direction,
    );
    status_finance_for_contract(&fixture.feed, instrument, "99.9993", "0.06", direction);
    let remaining = status(&fixture, &entry).await;
    assert_eq!(
        remaining["data"]["protection"]["quantity"], "0.06",
        "{remaining}"
    );
    assert_eq!(
        remaining["data"]["protection_incident"], false,
        "{remaining}"
    );
    assert_eq!(
        remaining["data"]["central_release"]["reason_code"], "INTENT_EXPOSURE_REMAINS",
        "{remaining}"
    );
    assert_reserved_contract_lot(&fixture, instrument, &entry, Decimal::new(6, 2)).await;
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before,
        "reducing exposure must not refund spent entry capacity or release the opening reservation"
    );
    {
        let posts = fixture.feed.outbound_posts.lock().unwrap();
        assert_eq!(
            posts.len(),
            3,
            "entry Create, reduce Create and exactly one stop amendment"
        );
        assert_eq!(
            posts
                .iter()
                .filter(|(_, path, _)| path == "/api/v5/trade/amend-algos")
                .count(),
            1
        );
    }
    close_market_for_instrument(&socket, &public, 4, instrument).await;
    repeat_partial_reduce(&fixture, instrument, &entry, &stop_client, direction, dated).await;

    // The first operation remains complete after a later reduction changes
    // the same stop. It must not read or amend that stop as if still 0.06.
    reduce_order_for_contract(&fixture.feed, instrument, reduced_at, direction);
    status_finance_for_contract(&fixture.feed, instrument, "99.9992", "0.04", direction);
    let historical = status(&fixture, reduction).await;
    assert_eq!(
        historical["data"]["protection_adjustment"]["state"], "historical_terminal",
        "{historical}"
    );
    assert_eq!(
        historical["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
        "{historical}"
    );
    assert_eq!(
        historical["data"]["financial_complete"], true,
        "{historical}"
    );
    let (owner, account_key) = fixture._account.execution.store.scope();
    assert!(matches!(
        owner
            .verified_reduce_terminal_receipt(
                Instant::now() + Duration::from_secs(3),
                account_key.into(),
                reduction.into(),
                CLOSE_ORDER.into(),
                Decimal::new(2, 2),
                reduced_at,
            )
            .await,
        Err(okx_trade_execution::StoreError::Invalid(
            "LOCAL_REDUCE_TERMINAL_PROOF_INVALID"
        ))
    ));
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 5);
    assert_reserved_contract_lot(&fixture, instrument, &entry, Decimal::new(4, 2)).await;
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before,
        "a second verified reduction retains the original entry reservation"
    );
    assert_transcript_consumed(&fixture);
    if let Some(reference) = reference {
        reference.assert_consumed(2);
    }
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(timer_capture);
    drop(account);
    fixture.finish().await;
}

// Exercise a second independent public reduction using the first verified
// amendment as its baseline. No fixture-side SQL mutation or synthetic ACK.
async fn repeat_partial_reduce(
    fixture: &NativeFixture,
    instrument: &str,
    entry: &str,
    stop_client: &str,
    direction: LifecycleSide,
    dated: bool,
) {
    const SECOND_ORDER: &str = "native-second-reduce";
    fixture.feed.expect_current_public_clock();
    snapshot_for_side(&fixture.feed, instrument, "99.9993", "0.06", direction);
    snapshot_for_side(&fixture.feed, instrument, "99.9993", "0.06", direction);
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),
            "posSide":direction.position(),"ordType":"ioc","sz":"0.02",
            "px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":SECOND_ORDER,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let reduce: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_second_reduce_resize",
        "operation":"reduce","strategy_instance":"manual","instrument":instrument,
        "side":direction.position(),"sizing":{"contracts":"0.02"},
        "order":{"type":"ioc","max_slippage_bps":10},"protection":null,
        "expires_in_ms":10000
    }))
    .unwrap();
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &reduce, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let reduction = sent["intent_id"].as_str().unwrap();
    let reducing = intent(fixture, reduction).await;
    let at = recorded_fill_before_snapshot(instrument);
    if dated {
        reduce_order_for_size(
            &fixture.feed,
            instrument,
            SECOND_ORDER,
            "0.02",
            at,
            direction,
        );
        let (observed, _) = fixture
            .trade
            .observe_intent_order(&fixture._account, reducing.clone())
            .await
            .unwrap();
        assert_eq!(observed.exchange_order_id.as_deref(), Some(SECOND_ORDER));
        assert_eq!(observed.state, okx_trade_execution::IntentState::Filled);
    }
    snapshot_for_side(&fixture.feed, instrument, "99.9992", "0.04", direction);
    history_amount_for_contract(
        &fixture.feed,
        instrument,
        Some((SECOND_ORDER, "resize-reduce-second", direction.exit(), at)),
        "0.02",
        "-0.0001",
        direction,
    );
    capture_at(fixture, "reduce_repeat_fill").await;
    assert_reduce_allocation(
        fixture,
        instrument,
        &reducing,
        "resize-reduce-second",
        SECOND_ORDER,
        Decimal::new(2, 2),
    )
    .await;
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/amend-algos".into(),
        expected_body: json!({"instId":instrument,"algoId":STOP,
            "reqId":reducing.client_order_id,"newSz":"0.04","cxlOnFail":false}),
        raw_response: envelope(json!([{"algoId":STOP,
            "reqId":reducing.client_order_id,"sCode":"0"}])),
    });
    for (size, expected, durable_size) in [
        ("0.06", "ack_source_pending", Decimal::new(6, 2)),
        ("0.06", "ack_source_pending", Decimal::new(6, 2)),
        ("0.04", "verified", Decimal::new(4, 2)),
        ("0.04", "historical_terminal", Decimal::new(4, 2)),
    ] {
        reduce_order_for_size(
            &fixture.feed,
            instrument,
            SECOND_ORDER,
            "0.02",
            at,
            direction,
        );
        status_finance_for_contract(&fixture.feed, instrument, "99.9992", "0.04", direction);
        if expected != "historical_terminal" {
            live_stop_for_contract(
                &fixture.feed,
                instrument,
                stop_client,
                size,
                "live",
                direction,
            );
        }
        let readback = status(fixture, reduction).await;
        assert_eq!(
            readback["data"]["protection_adjustment"]["state"], expected,
            "{readback}"
        );
        assert_eq!(
            readback["data"]["central_release"]["state"],
            if expected != "ack_source_pending" {
                "verified"
            } else {
                "pending"
            },
            "{readback}"
        );
        if expected != "ack_source_pending" {
            assert_eq!(
                readback["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
                "{readback}"
            );
        }
        assert_eq!(
            fixture
                ._account
                .execution
                .store
                .protection(Instant::now() + Duration::from_secs(3), entry.into())
                .await
                .unwrap()
                .unwrap()
                .quantity,
            durable_size
        );
    }
    assert_reserved_contract_lot(fixture, instrument, entry, Decimal::new(4, 2)).await;
    let posts = fixture.feed.outbound_posts.lock().unwrap();
    assert_eq!(posts.len(), 5);
    assert_eq!(
        posts
            .iter()
            .filter(|(_, path, _)| path == "/api/v5/trade/amend-algos")
            .count(),
        2
    );
}

async fn assert_reduce_allocation(
    fixture: &NativeFixture,
    instrument: &str,
    reduction: &okx_trade_execution::StoredIntent,
    event: &str,
    order: &str,
    quantity: Decimal,
) {
    let store = &fixture._account.execution.store;
    let key = format!("reduce-lot-allocation:{instrument}:{event}-trade:{order}");
    let receipt = store
        .operation(
            Instant::now() + Duration::from_secs(3),
            crate::execution_store::OperationId::new(key).unwrap(),
        )
        .await
        .unwrap()
        .expect("original projection allocation");
    assert_eq!(receipt.kind, "REDUCE_LOT_ALLOCATION");
    assert_eq!(receipt.request_hash, reduction.request_hash);
    let allocations: Vec<okx_trade_execution::finance::LotReduction> =
        serde_json::from_str(&receipt.result_ref).unwrap();
    assert_eq!(allocations.len(), 1);
    assert_eq!(
        allocations[0].lot_id,
        format!("lot:{instrument}:resize-entry-trade:{OPEN_ORDER}")
    );
    assert_eq!(allocations[0].quantity, quantity);
}

async fn create_entry(fixture: &NativeFixture) -> String {
    create_entry_for_side(fixture, LifecycleSide::Long, true).await
}

async fn create_entry_for_side(
    fixture: &NativeFixture,
    direction: LifecycleSide,
    independent_market: bool,
) -> String {
    // The fixture already obtained a verified private connection generation
    // and an installed opening. This named capture owns the original finite
    // source feed while refreshing readiness, rather than contending with a
    // simultaneous timer-driven capture. Release before Execute so the
    // normal periodic capture and all production admission remain active.
    let capture_lease = tokio::time::timeout(
        Duration::from_secs(3),
        fixture._account.recorded_capture_gate.write(),
    )
    .await
    .expect("named entry capture lease");
    refresh_flat_entry_evidence(fixture).await;
    drop(capture_lease);
    let now = jiff::Timestamp::now().as_millisecond().to_string();
    // The test's source quotes keep their original timestamps; the separate
    // public clock evidence must be sampled when the exchange serves it.
    fixture.feed.expect_current_public_clock();
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
    record_leverage(&fixture.feed);
    record_fee(&fixture.feed, &now);
    record_fee(&fixture.feed, &now);
    record_leverage(&fixture.feed);
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":INSTRUMENT,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.entry(),"posSide":direction.position(),
            "ordType":direction.entry_type(),"sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":direction.stop(),
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":OPEN_ORDER,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let mut request = execute();
    if let TradeRequest::Execute {
        expires_in_ms,
        side,
        order,
        protection,
        ..
    } = &mut request
    {
        *expires_in_ms = 10_000;
        if direction == LifecycleSide::Short {
            *side = okx_ipc_contracts::trading::PositionSide::Short;
            order.order_type = direction.entry_type().into();
            *protection = Some(okx_ipc_contracts::trading::Protection::Price {
                stop_price: direction.stop().into(),
            });
        }
    }
    // Failure-fence witnesses only need a fresh market during their
    // opening. Run the existing independent raw WS source during Execute
    // so an unrelated account read or CI scheduling delay cannot exhaust
    // the one-shot quote. Other lifecycle witnesses retain their named
    // book sequence for later reductions.
    let market = if independent_market {
        Some(fixture.market_boundary.start_independent_market().await)
    } else {
        None
    };
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    if let Some((stop, task)) = market {
        fixture
            .market_boundary
            .stop_independent_market(stop, task)
            .await;
        assert_eq!(
            fixture
                .market_boundary
                .independent_inventory_scans
                .load(Ordering::SeqCst),
            2
        );
    } else {
        assert_eq!(fixture.market_boundary.updates.load(Ordering::SeqCst), 3);
    }
    let sent = sent.unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    sent["intent_id"].as_str().unwrap().to_owned()
}

async fn intent(fixture: &NativeFixture, id: &str) -> okx_trade_execution::StoredIntent {
    fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::Reference(id.into()),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap()
}

async fn status(fixture: &NativeFixture, entry: &str) -> Value {
    let result = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: entry.into(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.feed.unconsumed_reads(),
        0,
        "exact named Status transcript: {result}"
    );
    result
}

fn live_stop(feed: &RecordedAccountHttp, client: &str, quantity: &str, state: &str) {
    live_stop_for_side(feed, client, quantity, state, LifecycleSide::Long);
}

fn live_stop_for_side(
    feed: &RecordedAccountHttp,
    client: &str,
    quantity: &str,
    state: &str,
    direction: LifecycleSide,
) {
    live_stop_for_contract(feed, INSTRUMENT, client, quantity, state, direction);
}

fn live_stop_for_contract(
    feed: &RecordedAccountHttp,
    instrument: &str,
    client: &str,
    quantity: &str,
    state: &str,
    direction: LifecycleSide,
) {
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/trade/order-algo",
        vec![("algoClOrdId", client)],
        json!([{
            "instId":instrument,"algoId":STOP,"algoClOrdId":client,"state":state,
            "sz":quantity,"side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
            "ordType":"conditional","slTriggerPx":direction.stop(),
            "slTriggerPxType":"mark","slOrdPx":"-1"}]),
    );
}

fn reduce_order_for_contract(
    feed: &RecordedAccountHttp,
    instrument: &str,
    at: i64,
    direction: LifecycleSide,
) {
    reduce_order_for_size(feed, instrument, CLOSE_ORDER, "0.04", at, direction);
}

fn reduce_order_for_size(
    feed: &RecordedAccountHttp,
    instrument: &str,
    order: &str,
    quantity: &str,
    at: i64,
    direction: LifecycleSide,
) {
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![("instId", instrument)],
        json!([{"instId":instrument,"ordId":order,"clOrdId":"__REQUEST_CL_ORD_ID__",
            "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross","ordType":"ioc",
            "px":direction.exit_price(),"sz":quantity,"accFillSz":quantity,"avgPx":"1000",
            "state":"filled","cTime":at.to_string(),"uTime":at.to_string()}]),
    );
}

fn status_finance(feed: &RecordedAccountHttp, equity: &str, quantity: &str) {
    status_finance_for_side(feed, equity, quantity, LifecycleSide::Long);
}

fn status_finance_for_side(
    feed: &RecordedAccountHttp,
    equity: &str,
    quantity: &str,
    direction: LifecycleSide,
) {
    status_finance_for_contract(feed, INSTRUMENT, equity, quantity, direction);
}

fn status_finance_for_contract(
    feed: &RecordedAccountHttp,
    instrument: &str,
    equity: &str,
    quantity: &str,
    direction: LifecycleSide,
) {
    snapshot_for_side(feed, instrument, equity, quantity, direction); // authenticated exposure
    snapshot_for_side(feed, instrument, equity, quantity, direction); // monetary capture
    history_for_side(feed, instrument, None, direction);
}

fn assert_failure_fence(result: &Value) {
    assert_eq!(result["status"], "partial", "{result}");
    assert_eq!(result["data"]["protection_incident"], true, "{result}");
    assert_eq!(result["data"]["financial_complete"], false, "{result}");
    assert_eq!(
        result["data"]["compensation"]["state"], "blocked",
        "{result}"
    );
    assert_eq!(
        result["data"]["compensation"]["phase"], "before_financial_capture",
        "{result}"
    );
    assert_eq!(
        result["data"]["compensation"]["reason_code"], "EMERGENCY_EXPOSURE_SQL_VENUE_MISMATCH",
        "{result}"
    );
    assert_eq!(
        result["data"]["central_release"]["reason_code"], "PROTECTION_INCIDENT_UNRESOLVED",
        "{result}"
    );
}

async fn assert_reserved_lot(fixture: &NativeFixture, entry: &str, quantity: Decimal) {
    assert_reserved_contract_lot(fixture, INSTRUMENT, entry, quantity).await;
}

async fn assert_reserved_contract_lot(
    fixture: &NativeFixture,
    instrument: &str,
    entry: &str,
    quantity: Decimal,
) {
    let account = fixture.config.account_key.wire();
    let lots = fixture
        .owner
        .active_lots(
            account.clone(),
            instrument.into(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert!(!lots.is_empty());
    assert!(lots.iter().all(|lot| lot.intent_id.as_deref() == Some(entry)
        && lot.remaining_qty > Decimal::ZERO));
    assert_eq!(
        lots.iter().map(|lot| lot.remaining_qty).sum::<Decimal>(),
        quantity
    );
    assert!(
        fixture
            .owner
            .reservation_receipt(
                account,
                entry.into(),
                okx_trade_execution::CentralReceiptView::ActiveExposure,
                Instant::now() + Duration::from_secs(3)
            )
            .await
            .unwrap()
            .is_some()
    );
}

fn assert_transcript_consumed(fixture: &NativeFixture) {
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
}
