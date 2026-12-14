//! Two public Execute callers and their original whole-cohort census share
//! one Native financial owner. A recorded caller can wait after durable HELD
//! and before fresh observations; no fixture constructs a plan or money fact.
use super::filled_fixture::opened_market_with_public_client;
use super::*;
use okx_trade_execution::{CentralReceiptView, IntentState, TradeIntentLookup};
use rust_decimal::Decimal;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}

fn request() -> TradeRequest {
    let mut request = execute();
    if let TradeRequest::Execute { expires_in_ms, .. } = &mut request {
        *expires_in_ms = 10_000;
    }
    request
}

fn fee(feed: &RecordedAccountHttp, actor: &str, at: &str) {
    feed.expect_get(RecordedGet {
        access_key: actor.into(),
        path: "/api/v5/account/trade-fee".into(),
        required_query: vec![
            ("instType".into(), "SWAP".into()),
            ("instFamily".into(), "BTC-USDT".into()),
        ],
        raw_response: envelope(json!([{"instType":"SWAP","level":"Lv1","ts":at,
            "feeGroup":[{"groupId":"4","maker":"0.0005","taker":"0.0005"}]}])),
    });
}

fn leverage(feed: &RecordedAccountHttp, actor: &str) {
    feed.expect_get(RecordedGet {
        access_key: actor.into(),
        path: "/api/v5/account/leverage-info".into(),
        required_query: vec![
            ("instId".into(), "BTC-USDT-SWAP".into()),
            ("mgnMode".into(), "cross".into()),
        ],
        raw_response: envelope(json!([
            {"instId":"BTC-USDT-SWAP","mgnMode":"cross","posSide":"long","lever":"2"},
            {"instId":"BTC-USDT-SWAP","mgnMode":"cross","posSide":"short","lever":"2"}])),
    });
}

#[tokio::test]
async fn risk_book_contract_native_public_b_uses_remaining_budget_after_a_settlement() {
    use super::filled_fixture::*;
    let mut fixture = fixture_for_accounts(&["a", "b"]).await;
    fixture.authority.state.revision = 3;
    fixture.authority.state.campaign_entry_limit_usd = Some("1.5".into());
    for control in &mut fixture.authority.state.accounts {
        control.policy_revision = 3;
    }
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    let reference = Arc::new(super::native_add::AddReferenceHttp::new());
    let reference_client = okx_api::OkxPublicClient::with_http_transport(
        OkxEnvironment::new(okx_api::Region::Global, false),
        RateBudget::new(),
        reference,
    )
    .unwrap();
    let (stop, market, socket, public) =
        opened_market_with_public_client(&mut fixture, Some(reference_client)).await;
    fixture
        .market_boundary
        .market_updates_expected
        .store(4, Ordering::SeqCst);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    // Sample the real recorded exchange clock at HTTP delivery, after the
    // preceding source setup. A pre-baked timestamp can age beyond the
    // unchanged 5s mutation offset fence on a contended Windows worker.
    fixture.feed.expect_current_public_clock();
    fee(&fixture.feed, "fixture-observer-a", &at);
    leverage(&fixture.feed, "fixture-observer-a");
    leverage(&fixture.feed, "fixture-observer-a");
    fee(&fixture.feed, "fixture-observer-a", &at);
    fee(&fixture.feed, "fixture-observer-a", &at);
    leverage(&fixture.feed, "fixture-observer-a");
    fixture.feed.expect_post(RecordedPost {access_key:"fixture-executor-a".into(),path:"/api/v5/trade/order".into(),
        expected_body:json!({"instId":INSTRUMENT,"tdMode":"cross","clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"long","ordType":"limit","sz":"0.1","px":"1000", "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__","tpTriggerPxType":"mark","slTriggerPx":"900","slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response:envelope(json!([{"ordId":OPEN_ORDER,"clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}]))});
    fixture.feed.arm_lost_next_create_ack();
    let first = fixture
        .trade
        .trade("fixture-a", &request(), Some(&fixture.authority))
        .await
        .unwrap();
    assert_eq!(
        first["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{first}"
    );
    let entry = first["intent_id"].as_str().unwrap().to_owned();
    let a = fixture.registry.resolve("fixture-a").await.unwrap();
    let b = fixture.registry.resolve("fixture-b").await.unwrap();
    let timer_a = a.recorded_capture_gate.write().await;
    let timer_b = b.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let filled_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.9995", "0.1");
    history(
        &fixture.feed,
        Some((OPEN_ORDER, "native-open-fill", "buy", filled_at)),
    );
    capture(&fixture).await;
    let original = fixture
        .owner
        .lookup_intent(
            a.configuration.account_key.wire(),
            TradeIntentLookup::IntentId(entry.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    order(&fixture.feed, OPEN_ORDER, "buy", filled_at);
    protection(
        &fixture.feed,
        &format!("s{}", &original.client_order_id[..31]),
    );
    snapshot(&fixture.feed, "99.9995", "0.1");
    snapshot(&fixture.feed, "99.9995", "0.1");
    history(&fixture.feed, None);
    let filled = fixture
        .trade
        .trade(
            "fixture-a",
            &TradeRequest::Status {
                reference: entry.clone(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        filled["data"]["incremental_entry_settlement"]["state"], "verified_or_no_change",
        "{filled}"
    );
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(before.consumed_entry_usd, "1.0005");
    assert_eq!(before.reserved_entry_usd, "0");
    assert_eq!(before.remaining_entry_usd, "0.4995");
    let closes_at = jiff::Timestamp::now()
        .as_millisecond()
        .checked_add(2_000)
        .unwrap();
    let remaining = closes_at
        .saturating_sub(jiff::Timestamp::now().as_millisecond())
        .max(0) as u64;
    tokio::time::sleep_until(tokio::time::Instant::now() + Duration::from_millis(remaining)).await;
    snapshot(&fixture.feed, "99.9995", "0.1");
    history(
        &fixture.feed,
        Some((OPEN_ORDER, "native-open-fill", "buy", filled_at)),
    );
    capture(&fixture).await;
    // The fixture stops maintenance after its opening. Do the ordinary
    // maintenance turn before this independent command, using actual captured
    // cursors and the original campaign origin, never a synthetic READY row.
    crate::source_capture::capture_account_sources_measured(
        &b.observer,
        &b.private_ws,
        &b.execution,
    )
    .await
    .unwrap();
    for account in [&a, &b] {
        let key = account.configuration.account_key.wire();
        let source = fixture
            .owner
            .source_cursor(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                key.clone(),
                "bills".into(),
                "account".into(),
            )
            .await
            .unwrap()
            .unwrap();
        fixture
            .owner
            .refresh_campaign_entry_readiness(
                deadline(),
                key,
                fixture.campaign.clone(),
                before.campaign_started_at_ms.unwrap() as i64,
                source.watermark.min(
                    jiff::Timestamp::now()
                        .as_millisecond()
                        .saturating_sub(2_000),
                ),
            )
            .await
            .unwrap();
    }
    let a_intent = fixture
        .owner
        .lookup_intent(
            a.configuration.account_key.wire(),
            TradeIntentLookup::IntentId(entry.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    // B's planning observer and the A/B admission census see the original A
    // position. The consumed entry capacity, not an old HELD reservation,
    // refuses this otherwise valid new order.
    *fixture.market_boundary.market.lock().unwrap() = Some((socket, public));
    fixture
        .market_boundary
        .market_updates_expected
        .store(6, Ordering::SeqCst);
    fixture
        .market_boundary
        .publish_market_observation(deadline())
        .await;
    fixture
        .market_boundary
        .market_updates_expected
        .store(7, Ordering::SeqCst);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fee(&fixture.feed, "fixture-observer-b", &at);
    leverage(&fixture.feed, "fixture-observer-b");
    leverage(&fixture.feed, "fixture-observer-b");
    fee(&fixture.feed, "fixture-observer-b", &at);
    snapshot(&fixture.feed, "99.9995", "0.1");
    super::native_add::inventory(
        &fixture.feed,
        &[(STOP, &format!("s{}", &original.client_order_id[..31]))],
    );
    use tracing::instrument::WithSubscriber;
    #[derive(Clone)]
    struct TraceWriter(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for TraceWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let trace_bytes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = TraceWriter(trace_bytes.clone());
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let b_request = request();
    let denied = async {
        fixture
            .trade
            .trade_with_invocation(
                "fixture-b",
                &b_request,
                Some(&fixture.authority),
                Some(crate::trade_service::TradeInvocation {
                    request_id: "public-b-denial-001",
                    origin: "agent_request.trade",
                }),
            )
            .await
    }
    .with_subscriber(subscriber)
    .await
    .unwrap();
    let denied = serde_json::to_value(denied).unwrap();
    assert!(
        denied.to_string().contains("CAMPAIGN_ENTRY_BUDGET"),
        "{denied}"
    );
    assert_eq!(denied["status"], "completed", "{denied}");
    assert_eq!(denied["data"]["state"], "REJECTED", "{denied}");
    let denied_id = denied["data"]["intent_id"]
        .as_str()
        .expect("denial retains original intent id");
    let trace = String::from_utf8(trace_bytes.lock().unwrap().clone()).unwrap();
    let denial_event = trace
        .lines()
        .find(|line| line.contains("reserve rejected"))
        .expect("missing reserve denial event");
    assert!(
        denial_event.contains("public-b-denial-001"),
        "missing request correlation"
    );
    assert!(
        denial_event.contains(denied_id),
        "missing denied intent correlation"
    );
    assert!(
        denial_event.contains("stage=\"reserve\""),
        "missing reserve stage"
    );
    assert!(
        denial_event.contains("CAMPAIGN_ENTRY_BUDGET_EXHAUSTED"),
        "missing denial reason"
    );
    for secret in ["observer-secret", "executor-secret"] {
        assert!(!trace.contains(secret), "trace contained a credential");
    }
    let diagnostic_reference = format!("intent:{denied_id}");
    let requests_before = fixture.feed.requests.lock().unwrap().clone();
    let posts_before = fixture.feed.outbound_posts.lock().unwrap().clone();
    let explanation = crate::diagnostics::native_intent::read(
        &b,
        fixture.owner.installation_id(),
        &diagnostic_reference,
    )
    .await;
    let explanation = serde_json::to_value(explanation).unwrap();
    let evidence = &explanation["budget_denial"];
    assert_eq!(explanation["reference"], diagnostic_reference);
    assert_eq!(explanation["stage"], "REJECTED");
    assert_eq!(
        explanation["reason_code"],
        "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED"
    );
    assert_eq!(evidence["state"], "STORED_FIRST_DENIAL");
    assert_eq!(evidence["quality"], "HISTORICAL_NOT_CURRENT_BUDGET");
    assert_eq!(evidence["current_budget"], "NOT_EVALUATED");
    assert_eq!(evidence["account_policy_cap"], "UNKNOWN");
    assert_eq!(evidence["fact"]["intent_id"], denied_id);
    assert_eq!(
        evidence["fact"]["account_key"],
        b.configuration.account_key.wire()
    );
    assert_eq!(evidence["fact"]["requested_entry_usd"], "1.0005");
    assert_eq!(evidence["fact"]["remaining_entry_usd"], "0.4995");
    assert_eq!(
        evidence["fact"]["reason"],
        "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED"
    );
    assert_eq!(
        fixture.feed.requests.lock().unwrap().as_slice(),
        requests_before
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().as_slice(),
        posts_before
    );
    let after = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    // B's admission census can advance the source-backed loss high-water even
    // when it denies the order. The recorded fact belongs to that transaction,
    // not the earlier summary before B's capture/admission.
    assert_eq!(
        evidence["fact"]["remaining_loss_usd"],
        after.remaining_loss_usd
    );
    assert_eq!(after.consumed_entry_usd, before.consumed_entry_usd);
    assert_eq!(after.reserved_entry_usd, before.reserved_entry_usd);
    assert_eq!(after.remaining_entry_usd, before.remaining_entry_usd);
    assert_eq!(after.reserved_loss_usd, before.reserved_loss_usd);
    assert_eq!(after.opening, before.opening);
    let unchanged = fixture
        .owner
        .lookup_intent(
            a.configuration.account_key.wire(),
            TradeIntentLookup::IntentId(entry),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(unchanged).unwrap(),
        serde_json::to_value(a_intent).unwrap()
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    drop(timer_a);
    drop(timer_b);
    drop(a);
    drop(b);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market)
        .await
        .unwrap()
        .unwrap();
    fixture.finish().await;
}

/// At a named boundary of this two-account interleaving, capture the same
/// original flat venue accounts and refresh their actual closed history
/// frontiers. A HELD intent is not a fill or a new economic fact. Keep the
/// original financial owner and its freshness, continuity and budget checks.
async fn refresh_held_cohort_readiness(
    fixture: &NativeFixture,
    a: &AccountResources,
    b: &AccountResources,
    campaign_started_at: i64,
) {
    // The caller retains both recorded timer leases for the whole
    // interleaving. This explicit capture still uses the real production
    // account-local admission, authenticated sources and financial owner.
    // The accounts have distinct authenticated sources and account-local
    // capture admission. Start both real captures together; the same native
    // SQL owner still serializes its transactions. Sequential whole-account
    // captures unnecessarily consume the first account's freshness budget.
    tokio::try_join!(
        crate::source_capture::capture_account_sources_measured(
            &a.observer,
            &a.private_ws,
            &a.execution,
        ),
        crate::source_capture::capture_account_sources_measured(
            &b.observer,
            &b.private_ws,
            &b.execution,
        ),
    )
    .expect("original signed cohort source captures");

    // Use one closed event-time cutoff for the cohort, based on every actual
    // cursor, rather than a sliding now-minus-two-seconds target that may
    // overtake the independently captured account histories.
    let mut through = jiff::Timestamp::now()
        .as_millisecond()
        .saturating_sub(2_000);
    let key_a = a.configuration.account_key.wire();
    let key_b = b.configuration.account_key.wire();
    let (state_a, state_b) = tokio::try_join!(
        fixture
            .owner
            .source_capture_state(key_a.clone(), deadline()),
        fixture
            .owner
            .source_capture_state(key_b.clone(), deadline()),
    )
    .unwrap();
    for (state, key) in [(state_a, &key_a), (state_b, &key_b)] {
        assert_eq!(&state.account_key, key);
        for cursor in [
            state.cursors.spot,
            state.cursors.margin,
            state.cursors.swap,
            state.cursors.futures,
            state.cursors.options,
            state.cursors.bills,
        ] {
            let cursor = cursor.expect("all six original cohort history streams");
            assert!(cursor.generation > 0);
            assert!(cursor.cursor.is_empty() && cursor.coverage_gaps.is_empty());
            through = through.min(cursor.watermark);
        }
    }
    assert!(through > campaign_started_at);
    fixture
        .owner
        .refresh_campaign_cohort_readiness(
            deadline(),
            vec![key_a.clone(), key_b.clone()],
            fixture.campaign.clone(),
            campaign_started_at,
            through,
        )
        .await
        .expect("original owner refreshes both captured cohort readiness records");
    let (risk_a, risk_b) = tokio::try_join!(
        fixture.owner.financial_readiness(key_a, None, deadline()),
        fixture.owner.financial_readiness(key_b, None, deadline()),
    )
    .unwrap();
    for (risk, stops) in [risk_a, risk_b] {
        assert!(
            risk.nav_complete,
            "cohort NAV incomplete: source_as_of={} observed_at={}",
            risk.source_as_of,
            jiff::Timestamp::now().as_millisecond()
        );
        assert_eq!(stops, 0);
    }
    assert!(
        jiff::Timestamp::now()
            .as_millisecond()
            .saturating_sub(through)
            <= 5_000,
        "captured cohort readiness exceeded the original five-second fence"
    );
}

#[tokio::test]
async fn risk_book_contract_native_public_cohort_denied_b_does_not_block_held_a_post() {
    let mut fixture = fixture_for_accounts(&["a", "b"]).await;
    fixture.authority.state.revision = 3;
    fixture.authority.state.campaign_entry_limit_usd = Some("1.5".into());
    for account in &mut fixture.authority.state.accounts {
        account.policy_revision = 3;
    }
    assert!(fixture.authority.valid());
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    let reference = okx_api::OkxPublicClient::with_http_transport(
        okx_api::OkxEnvironment::new(okx_api::Region::Global, false),
        okx_api::RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (stop, market, _socket, _public) =
        opened_market_with_public_client(&mut fixture, Some(reference)).await;
    // Quotes and reference observations are independent of signed inventory.
    // The same six full account inventories remain mandatory; no source
    // freshness threshold or original Execute lifetime is changed.
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    // This witness owns readiness at three explicit source boundaries:
    // before A, before B and before A resumes. A second periodic readiness
    // producer would enqueue the same account maintenance independently
    // while A's immutable quote is already aging.
    let a = fixture.registry.resolve("fixture-a").await.unwrap();
    let b = fixture.registry.resolve("fixture-b").await.unwrap();
    let key_a = a.configuration.account_key.wire();
    let key_b = b.configuration.account_key.wire();
    // Three explicit authenticated captures own the source schedule of
    // this particular HELD/denied/POST interleaving. Retain the timer leases
    // across them, not only inside each capture: otherwise both two-second
    // timers can enqueue duplicate independent turns during the held gate.
    // Other source/concurrency witnesses retain their original producers.
    let timer_a = tokio::time::timeout_at(deadline().into(), a.recorded_capture_gate.write())
        .await
        .expect("A cohort capture boundary");
    let timer_b = tokio::time::timeout_at(deadline().into(), b.recorded_capture_gate.write())
        .await
        .expect("B cohort capture boundary");
    let origin = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    let campaign_started_at = i64::try_from(origin.campaign_started_at_ms.unwrap()).unwrap();
    refresh_held_cohort_readiness(&fixture, &a, &b, campaign_started_at).await;
    let gate = Arc::new(crate::trade_service::RecordedPostHeldGate::default());
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fee(&fixture.feed, "fixture-observer-a", &at); // A plan
    leverage(&fixture.feed, "fixture-observer-a");
    leverage(&fixture.feed, "fixture-observer-a"); // A pre-reserve quote
    fee(&fixture.feed, "fixture-observer-a", &at);
    let trade = fixture.trade.clone();
    let authority = fixture.authority.clone();
    let observation_gate = gate.clone();
    let a_started = Instant::now();
    let pending_a = tokio::spawn(async move {
        let request = request();
        crate::trade_service::RECORDED_POST_HELD_GATE
            .scope(
                observation_gate,
                trade.trade("fixture-a", &request, Some(&authority)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(8), gate.entered.notified())
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=POST_HELD_GATE");
    let held_observed = Instant::now();
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        2
    );
    let deadline = || Instant::now() + Duration::from_secs(3);
    let held_a = fixture
        .owner
        .lookup_intent(
            key_a.clone(),
            TradeIntentLookup::IdempotencyKey("native_opening_required_001".into()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held_a.state, IntentState::Reserved);
    let receipt_a = fixture
        .owner
        .reservation_receipt(
            key_a.clone(),
            held_a.intent_id.clone(),
            CentralReceiptView::Retained,
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt_a.account_key, key_a);
    assert_eq!(receipt_a.plan_hash, held_a.plan_hash);
    // Golden from original venue sources: 0.1 contracts * 0.01 BTC * 1000
    // = $1 entry; fee 0.0005. Loss includes $0.1 stop distance plus $0.001
    // two fee legs and $0.001 configured gap/funding reserve, totaling0.102.
    assert_eq!(receipt_a.requested_loss_usd, Decimal::new(102, 3));
    let before_b = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(before_b.reserved_entry_usd, "1.0005");
    assert_eq!(before_b.remaining_entry_usd, "0.4995");
    assert_eq!(before_b.reserved_loss_usd, "0.102");
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());

    // A is durably HELD, but has not acquired post-HELD observations.
    // Synchronize B's independent command with actual captured evidence,
    // not the timing of an unrelated periodic campaign maintenance tick.
    assert_eq!(
        i64::try_from(before_b.campaign_started_at_ms.unwrap()).unwrap(),
        campaign_started_at
    );
    refresh_held_cohort_readiness(&fixture, &a, &b, campaign_started_at).await;

    // B receives exactly its own two assessments. It must independently read
    // BOTH accounts and observe A's durable receipt before the shared-cap decision.
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fee(&fixture.feed, "fixture-observer-b", &at);
    leverage(&fixture.feed, "fixture-observer-b");
    leverage(&fixture.feed, "fixture-observer-b");
    fee(&fixture.feed, "fixture-observer-b", &at);
    let b_started = Instant::now();
    let denied_b = fixture
        .trade
        .trade("fixture-b", &request(), Some(&fixture.authority))
        .await
        .expect("B public Execute returns the original shared-cap decision");
    if denied_b["data"]["primary_reason"] != "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED" {
        // Read durable facts only on failure, never add queue work to the
        // successful after-HELD window. These are post-failure observations,
        // not an invented atomic view at B's reserve decision.
        let a_elapsed_ms = a_started.elapsed().as_millis();
        let held_elapsed_ms = held_observed.elapsed().as_millis();
        let b_elapsed_ms = b_started.elapsed().as_millis();
        let a_finished = pending_a.is_finished();
        let (actual_a, actual_b, budget) = tokio::join!(
            fixture.owner.lookup_intent(
                key_a.clone(),
                TradeIntentLookup::IntentId(held_a.intent_id.clone()),
                deadline(),
            ),
            fixture.owner.lookup_intent(
                key_b.clone(),
                TradeIntentLookup::IdempotencyKey("native_opening_required_001".into()),
                deadline(),
            ),
            fixture.owner.campaign_summary(fixture.campaign.clone()),
        );
        let a_state = actual_a.map(|intent| intent.map(|intent| intent.state));
        let b_state = actual_b.map(|intent| intent.map(|intent| intent.state));
        let budget = budget.map(|summary| {
            (
                summary.book_sequence,
                summary.reserved_entry_usd,
                summary.remaining_entry_usd,
            )
        });
        eprintln!(
            "NATIVE_COHORT_AFTER_FAILURE_V1 a_elapsed_ms={a_elapsed_ms} held_elapsed_ms={held_elapsed_ms} b_elapsed_ms={b_elapsed_ms} a_finished={a_finished} a_state={a_state:?} b_state={b_state:?} budget={budget:?}"
        );
    }
    assert_eq!(
        denied_b["data"]["primary_reason"], "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED",
        "{denied_b}"
    );
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        4
    );
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before_b
    );
    assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());

    // Refresh actual source evidence for A's independent post-HELD decision.
    // B's read-only diagnostics run after A completes, not inside A's original
    // immutable quote lifetime. No reservation or deadline is changed.
    refresh_held_cohort_readiness(&fixture, &a, &b, campaign_started_at).await;
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fee(&fixture.feed, "fixture-observer-a", &at);
    leverage(&fixture.feed, "fixture-observer-a");
    // A resumes only after B's full cohort decision; clock evidence is sampled
    // at HTTP delivery to preserve the unchanged five-second offset gate.
    fixture.feed.expect_current_public_clock();
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(), path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":"BTC-USDT-SWAP","tdMode":"cross","clOrdId":"__REQUEST_CL_ORD_ID__",
            "side":"buy","posSide":"long","ordType":"limit","sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__","tpTriggerPxType":"mark",
                "slTriggerPx":"900","slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":"","clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"51008","sMsg":"Insufficient balance"}])),
    });
    gate.release.notify_one();
    let result_a = tokio::time::timeout(Duration::from_secs(8), pending_a)
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=EXECUTE_COMPLETION")
        .unwrap()
        .expect("A public Execute continues from its original HELD receipt");
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    // A known local owner denial must be durable and definitive. Otherwise
    // B's unresolved attempt poisons A's next whole-cohort admission fence.
    assert_eq!(denied_b["status"], "completed", "{denied_b}; A={result_a}");
    assert_eq!(denied_b["data"]["state"], "REJECTED", "{denied_b}");
    assert_eq!(
        denied_b["data"]["primary_reason"], "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED",
        "{denied_b}"
    );
    assert_eq!(denied_b["data"]["send_state"], "NOT_STARTED", "{denied_b}");
    let stored_b = fixture
        .owner
        .lookup_intent(
            key_b.clone(),
            TradeIntentLookup::IdempotencyKey("native_opening_required_001".into()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored_b.state, IntentState::Rejected);
    assert!(
        fixture
            .owner
            .declined_reserve(deadline(), key_b.clone(), stored_b.intent_id.clone())
            .await
            .unwrap()
    );
    assert!(
        fixture
            .owner
            .reservation_receipt(
                key_b,
                stored_b.intent_id.clone(),
                CentralReceiptView::Retained,
                deadline()
            )
            .await
            .unwrap()
            .is_none()
    );
    if result_a["data"]["exchange_code"] != "51008" {
        let reason = result_a["data"]["primary_reason"]
            .as_str()
            .or_else(|| result_a["reason_code"].as_str())
            .unwrap_or("COHORT_RESULT_REASON_MISSING");
        eprintln!("NATIVE_FINANCE_ENTRY_FAILED reason={reason}");
    }
    assert_eq!(result_a["data"]["exchange_code"], "51008", "{result_a}");
    assert_eq!(result_a["data"]["state"], "REJECTED", "{result_a}");
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        6
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap()[0].0,
        "fixture-executor-a"
    );
    // B's durable denial must remain readable after A's independent POST.
    // Diagnostics are not on the critical path of the five-second quote.
    // The same timer leases still protect the zero-private-request
    // diagnostic witness. Neither public Execute uses these test leases.
    let reads_before_diagnostic = fixture.feed.requests.lock().unwrap().clone();
    let posts_before_diagnostic = fixture.feed.outbound_posts.lock().unwrap().clone();
    let reference = format!("intent:{}", stored_b.intent_id);
    let started = Instant::now();
    let explanation = loop {
        let observed = crate::diagnostics::native_intent::read(
            &b,
            fixture.owner.installation_id(),
            &reference,
        )
        .await;
        let observed = serde_json::to_value(observed).unwrap();
        if observed["state"] != "NOT_EVALUATED" {
            break observed;
        }
        // The read-only API explicitly permits a finite queue/storage miss
        // while the independent financial owner is busy. Never mistake this
        // for a rejected trade, and retry only its documented transient codes.
        assert!(
            matches!(
                observed["reason_code"].as_str(),
                Some(
                    "UNIFIED_FINANCE_DIAGNOSTIC_TIMEOUT"
                        | "ACCOUNT_QUEUE_DEADLINE"
                        | "ACCOUNT_STORAGE_DEADLINE"
                        | "ACCOUNT_STORAGE_BACKPRESSURE"
                )
            ),
            "non-retryable diagnostic failure: {observed}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "durable denial was not observable within bounded retries: {observed}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(explanation["state"], "REJECTED");
    assert_eq!(
        explanation["reason_code"],
        "CAMPAIGN_ENTRY_BUDGET_EXHAUSTED"
    );
    assert_eq!(explanation["owner"], "execution.unified_finance");
    assert_eq!(explanation["send_state"], "NOT_STARTED_IN_SQL");
    assert_eq!(
        explanation["durable_receipt"]["state"],
        "NOT_FOUND_IN_ACCOUNT_SQL"
    );
    assert_eq!(
        fixture.feed.requests.lock().unwrap().as_slice(),
        reads_before_diagnostic
    );
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().as_slice(),
        posts_before_diagnostic.as_slice()
    );
    drop(timer_b);
    drop(timer_a);
    let retained = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(retained.reserved_entry_usd, "1.0005");
    assert_eq!(retained.remaining_entry_usd, "0.4995");
    assert_eq!(retained.consumed_entry_usd, "0");
    assert_eq!(retained.reserved_loss_usd, "0.102");
    let persisted = fixture
        .owner
        .reservation_receipt(
            key_a,
            held_a.intent_id,
            CentralReceiptView::Retained,
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(persisted).unwrap(),
        serde_json::to_value(receipt_a).unwrap()
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    market.await.unwrap();
    drop(a);
    drop(b);
    fixture.finish().await;
}
