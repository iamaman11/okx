//! Public Add admits exactly owned, protected exposure on the original owner.
//! Venue bytes independently describe the old position, incremental fill and
//! both stops; a fresh unmatched position cannot acquire a local lot by Add.
use super::filled_fixture::*;
use super::*;
use rust_decimal::Decimal;
use std::str::FromStr;

const ADD_ORDER: &str = "native-public-add-002";
const ADD_STOP: &str = "900000003";

#[tokio::test]
async fn risk_book_contract_native_public_add_preserves_original_lot_and_protects_increment() {
    public_add(AddCase::Accepted, LifecycleSide::Long, false, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_add_rejects_fresh_unowned_venue_increment() {
    public_add(
        AddCase::ExternalIncrement,
        LifecycleSide::Long,
        false,
        false,
    )
    .await;
}

#[tokio::test]
async fn risk_book_contract_native_public_short_add_preserves_both_owned_lots_and_stops() {
    public_add(AddCase::Accepted, LifecycleSide::Short, false, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_dated_long_add_preserves_both_owned_lots_and_stops() {
    public_add(AddCase::Accepted, LifecycleSide::Long, true, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_dated_short_add_preserves_both_owned_lots_and_stops() {
    public_add(AddCase::Accepted, LifecycleSide::Short, true, false).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_reduce_across_two_original_orders() {
    public_add(AddCase::Accepted, LifecycleSide::Long, false, true).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_short_reduce_across_two_original_orders() {
    public_add(AddCase::Accepted, LifecycleSide::Short, false, true).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_dated_long_reduce_across_two_original_orders() {
    public_add(AddCase::Accepted, LifecycleSide::Long, true, true).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_dated_short_reduce_across_two_original_orders() {
    public_add(AddCase::Accepted, LifecycleSide::Short, true, true).await;
}

#[tokio::test]
async fn risk_book_contract_native_public_add_post_claim_clock_refusal_preserves_original() {
    public_add(AddCase::ClockRefusal, LifecycleSide::Long, false, false).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddCase {
    Accepted,
    ExternalIncrement,
    ClockRefusal,
}

async fn public_add(case: AddCase, direction: LifecycleSide, dated: bool, multi: bool) {
    let external_increment = case == AddCase::ExternalIncrement;
    let clock_refusal = case == AddCase::ClockRefusal;
    let mut phases = multi.then(|| {
        ClockPhaseTimings::new(match (dated, direction) {
            (false, LifecycleSide::Long) => ClockFixture::MultiSwapLong,
            (false, LifecycleSide::Short) => ClockFixture::MultiSwapShort,
            (true, LifecycleSide::Long) => ClockFixture::MultiDatedLong,
            (true, LifecycleSide::Short) => ClockFixture::MultiDatedShort,
        })
    });
    let mut fixture = fixture().await;
    if let Some(phases) = phases.as_mut() {
        phases.mark("fixture_setup");
    }
    let (market_stop, market_task, socket, public, instrument, swap_reference, dated_reference) =
        if dated {
            let (stop, task, socket, public, reference, instrument) =
                super::native_second_instrument::opened_dated_operation_market(
                    &mut fixture,
                    direction,
                    2,
                    "0.05",
                    // The separate multi-origin witness needs a valid
                    // 0.05 remaining stop; existing Add precision stays 0.10.
                    if multi { "0.05" } else { "0.10" },
                )
                .await;
            (
                stop,
                task,
                socket,
                public,
                instrument,
                None,
                Some(reference),
            )
        } else {
            let reference = Arc::new(AddReferenceHttp::new());
            let client = okx_api::OkxPublicClient::with_http_transport(
                OkxEnvironment::new(okx_api::Region::Global, false),
                RateBudget::new(),
                reference.clone(),
            )
            .unwrap();
            let (stop, task, socket, public) =
                opened_market_with_public_client(&mut fixture, Some(client)).await;
            (
                stop,
                task,
                socket,
                public,
                INSTRUMENT,
                Some(reference),
                None,
            )
        };
    if let Some(phases) = phases.as_mut() {
        phases.mark("market_open");
    }
    // Bootstrap maintenance has stopped. A new NAV alone cannot advance the
    // campaign's six-stream coverage. Let any active capture finish before
    // the named flat capture and restore ordinary concurrency for Execute.
    let setup = tokio::time::timeout(
        Duration::from_secs(3),
        fixture._account.recorded_capture_gate.write(),
    )
    .await
    .expect("named Add setup capture lease");
    refresh_flat_campaign(&fixture, "add_flat").await;
    drop(setup);
    // Capture can age the initial raw quote before the planner starts.
    // Deliver one finite external observation, then require both original
    // inventory-triggered observations during Open.
    fixture
        .market_boundary
        .market_updates_expected
        .store(3, Ordering::SeqCst);
    fixture
        .market_boundary
        .publish_market_observation(Instant::now() + Duration::from_secs(3))
        .await;
    let entry = create_entry(&fixture, instrument, direction).await;
    assert_eq!(fixture.market_boundary.updates.load(Ordering::SeqCst), 3);
    let account = fixture._account.clone();
    // Admission used the ordinary capture task. From the first external fill
    // onward each named production capture owns its finite history transcript.
    let timer_capture = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let original = lookup(&fixture, &entry).await;
    if dated {
        recover_dated_ack(&fixture, &original, OPEN_ORDER, direction).await;
    }
    let original_stop_client = format!("s{}", &original.client_order_id[..31]);
    let opened_at = recorded_fill_before_snapshot(instrument);
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction);
    history_for_side(
        &fixture.feed,
        instrument,
        Some((
            OPEN_ORDER,
            "public-add-original",
            direction.entry(),
            opened_at,
        )),
        direction,
    );
    capture_at(&fixture, "add_open_fill").await;
    entry_status(
        &fixture,
        instrument,
        &entry,
        OPEN_ORDER,
        STOP,
        &original_stop_client,
        opened_at,
        "99.9995",
        "0.1",
        None,
        direction,
    )
    .await;
    let settlement_completed_at = jiff::Timestamp::now().as_millisecond();
    let old_lots = lots(&fixture, instrument).await;
    assert_eq!(old_lots.len(), 1);
    assert_owned_lot(&old_lots[0], instrument, &entry, direction);
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(before.consumed_entry_usd, "1.0005");
    assert_eq!(before.reserved_entry_usd, "0");
    assert_eq!(before.reserved_loss_usd, "0.102");

    if let Some(phases) = phases.as_mut() {
        phases.mark("open_settled");
    }
    // Entry settlement changed the economic epoch after initial maintenance
    // stopped. Its own completed receipt must enter the production closed
    // history window before sequential new risk can use refreshed readiness.
    // Wait only until that exact event-time cutoff, then perform ONE capture
    // and ONE original maintenance refresh. No Status retry or fabricated READY.
    let history_closes_at = settlement_completed_at.checked_add(2_000).unwrap();
    let remaining_ms = history_closes_at
        .saturating_sub(jiff::Timestamp::now().as_millisecond())
        .max(0) as u64;
    if remaining_ms > 0 {
        tokio::time::sleep_until(tokio::time::Instant::now() + Duration::from_millis(remaining_ms))
            .await;
    }
    assert!(jiff::Timestamp::now().as_millisecond() >= history_closes_at);
    // This contract also exercises the real stale-reference branch. Await
    // the validity boundary of the independently observed original reference,
    // not an arbitrary delay or a synthetic instruments WS update. Capture
    // money AFTER both cutoffs so this wait cannot age the new NAV evidence.
    let reference_at = jiff::Timestamp::from_str(
        &public
            .instrument_rules(instrument)
            .await
            .unwrap()
            .source_received_at,
    )
    .unwrap()
    .as_millisecond();
    let reference_expires_at = reference_at.checked_add(5_001).unwrap();
    let reference_remaining_ms = reference_expires_at
        .saturating_sub(jiff::Timestamp::now().as_millisecond())
        .max(0) as u64;
    if reference_remaining_ms > 0 {
        tokio::time::sleep_until(
            tokio::time::Instant::now() + Duration::from_millis(reference_remaining_ms),
        )
        .await;
    }
    assert!(jiff::Timestamp::now().as_millisecond() >= reference_expires_at);
    if let Some(phases) = phases.as_mut() {
        phases.mark("source_cutoffs");
    }
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction);
    history_for_side(
        &fixture.feed,
        instrument,
        Some((
            OPEN_ORDER,
            "public-add-original",
            direction.entry(),
            opened_at,
        )),
        direction,
    );
    capture_at(&fixture, "add_replay").await;
    let campaign_started_at = i64::try_from(before.campaign_started_at_ms.unwrap()).unwrap();
    refresh_closed_entry_readiness(&fixture, campaign_started_at, settlement_completed_at).await;
    if let Some(phases) = phases.as_mut() {
        phases.mark("readiness");
    }
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before,
        "closed-window replay/readiness cannot debit the original entry twice"
    );
    assert_eq!(
        serde_json::to_value(lots(&fixture, instrument).await).unwrap(),
        serde_json::to_value(&old_lots).unwrap(),
        "replaying the same immutable fill cannot duplicate or rewrite its lot"
    );
    assert_finance(&fixture, Decimal::new(5, 4), 1).await;
    assert_consumed(&fixture);

    // The preceding assertions deliberately read the original settlement
    // and replay evidence. Start the separate Add with one fresh signed
    // capture of the same settled position, not the aging earlier NAV.
    // The timer capture remains excluded by its existing lease. Reuse the
    // actual immutable fill and bill; do not fabricate a new settlement.
    snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction);
    history_for_side(
        &fixture.feed,
        instrument,
        Some((
            OPEN_ORDER,
            "public-add-original",
            direction.entry(),
            opened_at,
        )),
        direction,
    );
    capture_at(&fixture, "add_refresh").await;
    refresh_closed_entry_readiness(&fixture, campaign_started_at, settlement_completed_at).await;

    // Deliver a distinct parsed market event before the Add planner. The
    // shared boundary alone owns its books sequence: Open ended at seq13,
    // this event is seq14, Add's inventories deliver seq15 and (if admitted) seq16.
    fixture
        .market_boundary
        .market_updates_expected
        .store(if external_increment { 5 } else { 6 }, Ordering::SeqCst);
    *fixture.market_boundary.market.lock().unwrap() = Some((socket.clone(), public.clone()));
    fixture
        .market_boundary
        .publish_market_observation(Instant::now() + Duration::from_secs(2))
        .await;

    let request = add_request(instrument, direction);
    assert!(request.valid());
    let now = "__CONTRACT_FEE_TS_AT_DELIVERY__";
    // Negative Add stops before the mutation clock read. Positive Add
    // performs one signed Create with its own independent clock observation.
    if !external_increment {
        // Windows scheduling can exceed the 5s exchange-clock offset budget
        // between fixture setup and delivery of the one-shot public time GET.
        // The production clock client fetches a new sample for each mutation;
        // there is no cached clock TTL to wait out before this request.
        if clock_refusal {
            fixture
                .feed
                .expect_public_clock(envelope(json!([{"ts":"1607428137715"}])));
        } else {
            fixture.feed.expect_current_public_clock();
        }
    }
    let posts_before_add = fixture.feed.outbound_posts.lock().unwrap().len();
    let clock_gets_before_add = fixture
        .feed
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.as_str() == "public:/api/v5/public/time")
        .count();
    record_contract_fee(&fixture.feed, instrument, now); // plan
    record_contract_leverage(&fixture.feed, instrument); // plan
    record_contract_leverage(&fixture.feed, instrument); // immutable quote
    record_contract_fee(&fixture.feed, instrument, now); // immutable quote
    let observed_position = if external_increment { "0.15" } else { "0.1" };
    snapshot_for_side(
        &fixture.feed,
        instrument,
        "99.9995",
        observed_position,
        direction,
    ); // plan
    snapshot_for_side(
        &fixture.feed,
        instrument,
        "99.9995",
        observed_position,
        direction,
    ); // entry quote
    inventory_for_side(
        &fixture.feed,
        instrument,
        &[(STOP, &original_stop_client)],
        direction,
    ); // pre-reserve census
    snapshot_for_side(
        &fixture.feed,
        instrument,
        "99.9995",
        observed_position,
        direction,
    ); // pre-reserve census
    if !external_increment {
        snapshot_for_side(&fixture.feed, instrument, "99.9995", "0.1", direction); // post-HELD selected read
        record_contract_fee(&fixture.feed, instrument, now); // post-HELD reassessment
        record_contract_leverage(&fixture.feed, instrument); // post-HELD reassessment
        inventory_for_side(
            &fixture.feed,
            instrument,
            &[(STOP, &original_stop_client)],
            direction,
        ); // BEGIN_POST census
        if !clock_refusal {
            create_post(&fixture.feed, instrument, ADD_ORDER, direction);
            fixture.feed.arm_lost_next_create_ack();
        }
    }
    let add = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let updates = fixture.market_boundary.updates.load(Ordering::SeqCst);
    let expected_updates = if external_increment { 5 } else { 6 };
    let unexpected_error = add
        .as_ref()
        .err()
        .is_some_and(|reason| !clock_refusal || !reason.contains("unsafe mutation clock evidence"));
    if updates != expected_updates || unexpected_error {
        let reason = match &add {
            Ok(wire) => wire["data"]["primary_reason"]
                .as_str()
                .or_else(|| wire["reason_code"].as_str())
                .unwrap_or("ADD_RESULT_REASON_MISSING"),
            Err(reason) => reason.as_str(),
        };
        eprintln!("NATIVE_FINANCE_ENTRY_FAILED reason={reason}");
    }
    assert_eq!(updates, expected_updates, "{add:?}");

    if clock_refusal {
        let reason = add.unwrap_err();
        assert!(
            reason.contains("unsafe mutation clock evidence"),
            "Add must fail at the recorded mutation clock, not before BEGIN_POST"
        );
        let key = "native_public_add_002";
        let saved = fixture
            .owner
            .lookup_intent(
                fixture.config.account_key.wire(),
                okx_trade_execution::TradeIntentLookup::IdempotencyKey(key.into()),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap()
            .expect("original Add must be persisted");
        assert_eq!(saved.plan.operation, "add");
        assert_eq!(saved.state, okx_trade_execution::IntentState::Rejected);
        assert!(saved.exchange_order_id.is_none());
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
        let proof = fixture
            ._account
            .execution
            .store
            .unsent_release_receipt(
                Instant::now() + Duration::from_secs(3),
                saved.intent_id.clone(),
            )
            .await
            .unwrap()
            .expect("original Add no-send proof");
        assert_eq!(proof.plan_hash, saved.plan_hash);
        assert_eq!(proof.reason, "POST_PREFLIGHT_FAILED");
        assert!(
            !fixture
                .owner
                .release_unsent_status(
                    Instant::now() + Duration::from_secs(3),
                    fixture.config.account_key.wire(),
                    saved.intent_id.clone(),
                    saved.plan_hash.clone(),
                )
                .await
                .unwrap()
        );
        let after = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(after.consumed_entry_usd, before.consumed_entry_usd);
        assert_eq!(after.reserved_entry_usd, before.reserved_entry_usd);
        assert_eq!(after.reserved_loss_usd, before.reserved_loss_usd);
        assert_eq!(
            serde_json::to_value(lots(&fixture, instrument).await).unwrap(),
            serde_json::to_value(&old_lots).unwrap(),
            "a known-unsent Add must preserve the original owned exposure"
        );
        assert_finance(&fixture, Decimal::new(5, 4), 1).await;
        let requests = fixture.feed.requests.lock().unwrap().clone();
        let status = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: saved.intent_id,
                },
                Some(&fixture.authority),
            )
            .await
            .unwrap();
        assert_eq!(status["status"], "completed", "{status}");
        assert_eq!(status["data"]["intent"]["state"], "REJECTED", "{status}");
        assert_eq!(status["data"]["send_state"], "NOT_STARTED", "{status}");
        assert_eq!(*fixture.feed.requests.lock().unwrap(), requests);
        assert_eq!(
            fixture.feed.outbound_posts.lock().unwrap().len(),
            posts_before_add
        );
        assert_consumed(&fixture);
    } else if external_increment {
        let add = add.expect("public Add makes its own source-backed admission decision");
        assert_eq!(add["data"]["state"], "REJECTED", "{add}");
        assert_eq!(add["data"]["send_state"], "NOT_STARTED", "{add}");
        assert_eq!(
            add["data"]["primary_reason"], "UNATTRIBUTED_EXCHANGE_POSITION",
            "{add}"
        );
        assert_eq!(add["data"]["risk_release_state"], "NOT_RESERVED", "{add}");
        assert_eq!(
            fixture
                .feed
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.as_str() == "public:/api/v5/public/time")
                .count(),
            clock_gets_before_add,
            "a rejected external Add cannot fetch a mutation clock"
        );
        assert_consumed(&fixture);
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
        assert_eq!(
            fixture
                .owner
                .campaign_summary(fixture.campaign.clone())
                .await
                .unwrap(),
            before,
            "an unmatched signed 0.05 cannot reserve, consume or release money"
        );
        assert_eq!(
            serde_json::to_value(lots(&fixture, instrument).await).unwrap(),
            serde_json::to_value(&old_lots).unwrap(),
            "the external position cannot create or rewrite an attributed lot"
        );
        let denied_intent = lookup(&fixture, add["data"]["intent_id"].as_str().unwrap()).await;
        assert_eq!(
            denied_intent.state,
            okx_trade_execution::IntentState::Rejected
        );
        assert!(
            fixture
                .owner
                .unsent_before_reserve(
                    Instant::now() + Duration::from_secs(3),
                    fixture.config.account_key.wire(),
                    denied_intent.intent_id
                )
                .await
                .unwrap()
        );
        assert_finance(&fixture, Decimal::new(5, 4), 1).await;
    } else {
        let add = add.unwrap_or_else(|err| panic!("NATIVE_FINANCE_ENTRY_FAILED reason={err}"));
        // Diagnose the actual safe early-rejection reason *before* checking
        // leftover one-shot transcript pages or the expected Create POST.
        assert_eq!(
            add["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
            "positive Add did not reach its original Create; reason_code={} primary_reason={}",
            add["reason_code"], add["data"]["primary_reason"]
        );
        assert_eq!(
            fixture
                .feed
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| request.as_str() == "public:/api/v5/public/time")
                .count(),
            clock_gets_before_add + 1,
            "positive Add must fetch exactly one fresh production public clock"
        );
        assert_consumed(&fixture);
        let increment = add["intent_id"].as_str().unwrap().to_owned();
        assert_ne!(increment, entry);
        let added = lookup(&fixture, &increment).await;
        assert_eq!(added.plan.operation, "add");
        assert_eq!(added.plan.strategy_instance, "manual");
        assert_eq!(added.plan.quantity, Decimal::new(1, 1));
        if dated {
            recover_dated_ack(&fixture, &added, ADD_ORDER, direction).await;
        }
        let add_stop_client = format!("s{}", &added.client_order_id[..31]);
        assert_ne!(add_stop_client, original_stop_client);
        let added_at = recorded_fill_before_snapshot(instrument);
        // Independent cashflow: each 0.1 * 0.01 BTC * 1000 entry costs
        // 1 USDT notional + 0.0005 fee. Total equity loses only the two fees.
        snapshot_for_side(&fixture.feed, instrument, "99.999", "0.2", direction);
        history_for_side(
            &fixture.feed,
            instrument,
            Some((
                ADD_ORDER,
                "public-add-increment",
                direction.entry(),
                added_at,
            )),
            direction,
        );
        capture_at(&fixture, "add_increment_fill").await;
        let stops = [
            (STOP, original_stop_client.as_str()),
            (ADD_STOP, add_stop_client.as_str()),
        ];
        let filled_add = entry_status(
            &fixture,
            instrument,
            &increment,
            ADD_ORDER,
            ADD_STOP,
            &add_stop_client,
            added_at,
            "99.999",
            "0.2",
            Some(&stops),
            direction,
        )
        .await;
        assert_eq!(filled_add["data"]["protection"]["algo_id"], ADD_STOP);
        let both_lots = lots(&fixture, instrument).await;
        assert_eq!(both_lots.len(), 2);
        let preserved = both_lots
            .iter()
            .find(|lot| lot.intent_id.as_deref() == Some(&entry))
            .unwrap();
        assert_eq!(
            serde_json::to_value(preserved).unwrap(),
            serde_json::to_value(&old_lots[0]).unwrap()
        );
        let new_lot = both_lots
            .iter()
            .find(|lot| lot.intent_id.as_deref() == Some(&increment))
            .unwrap();
        assert_owned_lot(new_lot, instrument, &increment, direction);
        assert_ne!(new_lot.lot_id, preserved.lot_id);
        assert_ne!(new_lot.fill_id, preserved.fill_id);
        assert_eq!(
            both_lots
                .iter()
                .map(|lot| lot.remaining_qty)
                .sum::<Decimal>(),
            Decimal::new(2, 1)
        );
        let after = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(after.consumed_entry_usd, "2.001");
        assert_eq!(after.reserved_entry_usd, "0");
        assert_eq!(after.reserved_loss_usd, "0.204");
        assert_finance(&fixture, Decimal::new(1, 3), 2).await;

        // Original Status must still verify its own .1 stop in the .2 venue
        // position, using the same complete independently signed two-stop census.
        let original_status = entry_status(
            &fixture,
            instrument,
            &entry,
            OPEN_ORDER,
            STOP,
            &original_stop_client,
            opened_at,
            "99.999",
            "0.2",
            Some(&stops),
            direction,
        )
        .await;
        assert_eq!(original_status["data"]["protection"]["algo_id"], STOP);
        assert_eq!(
            fixture
                .owner
                .campaign_summary(fixture.campaign.clone())
                .await
                .unwrap(),
            after
        );
        assert_eq!(
            fixture.feed.outbound_posts.lock().unwrap().len(),
            2,
            "only the original and Add Creates; Status cannot send an emergency order"
        );
        // A reduction still needs fresh books after both durable commits.
        // Continue the same parsed sequence independently of SQLite and
        // private HTTP through all reductions, including the final Close.
        let quotes = if multi || !dated || direction == LifecycleSide::Long {
            *fixture.market_boundary.market.lock().unwrap() =
                Some((socket.clone(), public.clone()));
            Some(fixture.market_boundary.start_independent_market().await)
        } else {
            None
        };
        if multi {
            let phases = phases.as_mut().expect("multi-origin phase identity");
            phases.mark("add_settled");
            reduce_across_origins(
                &fixture,
                instrument,
                direction,
                &entry,
                &increment,
                &original_stop_client,
                &add_stop_client,
            )
            .await;
            assert_eq!(
                fixture
                    .owner
                    .campaign_summary(fixture.campaign.clone())
                    .await
                    .unwrap(),
                after
            );
            phases.mark("multi_reduce");
            finish_remaining_origins(
                &fixture,
                instrument,
                direction,
                (&entry, opened_at, &original_stop_client),
                (&increment, added_at),
                &add_stop_client,
                FinalReduction::AfterPartial(phases),
            )
            .await;
        } else if !dated {
            reduce_added_position(
                &fixture,
                direction,
                &entry,
                &increment,
                &original_stop_client,
                &add_stop_client,
            )
            .await;
            retire_reduced_origin(
                &fixture,
                direction,
                &entry,
                &increment,
                &original_stop_client,
                &add_stop_client,
                opened_at,
            )
            .await;
            assert_eq!(
                fixture
                    .owner
                    .campaign_summary(fixture.campaign.clone())
                    .await
                    .unwrap(),
                after,
                "retiring a stop alone does not release either original risk reservation"
            );
        } else if direction == LifecycleSide::Long {
            // The dated Add witness also exercises a single full Reduce
            // of both untouched lots, without an intermediate partial fill.
            finish_remaining_origins(
                &fixture,
                instrument,
                direction,
                (&entry, opened_at, &original_stop_client),
                (&increment, added_at),
                &add_stop_client,
                FinalReduction::Direct,
            )
            .await;
        }
        if let Some((stop, task)) = quotes {
            fixture
                .market_boundary
                .stop_independent_market(stop, task)
                .await;
            *fixture.market_boundary.market.lock().unwrap() = None;
        }
    }
    assert_consumed(&fixture);
    if let Some(reference) = swap_reference {
        assert_eq!(
            reference.delivered.load(Ordering::SeqCst),
            2,
            "stale full reference uses exactly one actual SWAP and FUTURES REST read"
        );
        assert!(reference.pages.lock().unwrap().is_empty());
    }
    if let Some(reference) = dated_reference {
        reference.assert_consumed(4);
    }
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(timer_capture);
    drop(account);
    fixture.finish().await;
    if let Some(mut phases) = phases {
        phases.mark("shutdown");
        phases.finish();
    }
}

// One Reduce spans the original .1 Open and part of the .1 Add.
// The original canceled stop must be proven before the Add amendment.
async fn reduce_across_origins(
    fixture: &NativeFixture,
    instrument: &str,
    direction: LifecycleSide,
    entry: &str,
    increment: &str,
    original_stop: &str,
    added_stop: &str,
) {
    const REDUCE: &str = "native-multi-origin-reduce";
    let dated = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .fill_partition()
        == "FUTURES";
    let (quantity, remainder, fee, equity) = if dated {
        ("0.15", "0.05", "-0.00075", "99.99825")
    } else {
        ("0.14", "0.06", "-0.0007", "99.9983")
    };
    let feed = &fixture.feed;
    feed.expect_current_public_clock();
    snapshot_for_side(feed, instrument, "99.999", "0.2", direction);
    snapshot_for_side(feed, instrument, "99.999", "0.2", direction);
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),"posSide":direction.position(),
            "ordType":"ioc","sz":quantity,"px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":REDUCE,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    feed.arm_lost_next_create_ack();
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_multi_origin_reduce",
        "operation":"reduce","strategy_instance":"manual","instrument":instrument,
        "side":direction.position(),"sizing":{"contracts":quantity},
        "order":{"type":"ioc","max_slippage_bps":10},"protection":null,"expires_in_ms":10000
    }))
    .unwrap();
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &request, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let id = sent["intent_id"].as_str().unwrap();
    let reducing = lookup(fixture, id).await;
    let at = recorded_fill_before_snapshot(instrument);
    let record_reduce_order = || {
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/order",
            vec![("instId", instrument)],
            json!([{"instId":instrument,"ordId":REDUCE,"clOrdId":"__REQUEST_CL_ORD_ID__",
                "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                "ordType":"ioc","px":direction.exit_price(),"sz":quantity,"accFillSz":quantity,
                "avgPx":"1000","state":"filled","cTime":at.to_string(),"uTime":at.to_string()}]),
        );
    };
    if dated {
        // Dated financial replay requires original signed order attribution
        // before capture. Same rule as the accepted single-origin Reduce.
        record_reduce_order();
        let (observed, _) = fixture
            .trade
            .observe_intent_order(&fixture._account, reducing.clone())
            .await
            .unwrap();
        assert_eq!(observed.exchange_order_id.as_deref(), Some(REDUCE));
        assert_eq!(observed.state, okx_trade_execution::IntentState::Filled);
    }
    snapshot_for_side(feed, instrument, equity, remainder, direction);
    history_amount_for_contract(
        feed,
        instrument,
        Some((REDUCE, "multi-origin-reduce", direction.exit(), at)),
        quantity,
        fee,
        direction,
    );
    capture_at(fixture, "multi_origin_reduce_fill").await;
    let remaining = lots(fixture, instrument).await;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].intent_id.as_deref(), Some(increment));
    assert_eq!(
        remaining[0].remaining_qty,
        Decimal::from_str(remainder).unwrap()
    );
    let mut canceled_at = None;
    let mut amend_request_id = String::new();
    for phase in 0..4 {
        record_reduce_order();
        snapshot_for_side(feed, instrument, equity, remainder, direction);
        snapshot_for_side(feed, instrument, equity, remainder, direction);
        history_for_side(feed, instrument, None, direction);
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/order-algo",
            vec![("algoClOrdId", original_stop)],
            json!([{"instId":instrument,"algoId":STOP,"algoClOrdId":original_stop,
                "state":if phase < 2 {"live"} else {"canceled"},"sz":"0.1",
                "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                "ordType":"conditional","slTriggerPx":direction.stop(),
                "slTriggerPxType":"mark","slOrdPx":"-1","uTime":canceled_at.unwrap_or(at).to_string()}]),
        );
        if phase == 0 {
            feed.expect_current_public_clock();
            feed.expect_post(RecordedPost {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/cancel-algos".into(),
                expected_body: json!([{"instId":instrument,"algoId":STOP}]),
                raw_response: envelope(json!([{"algoId":STOP,"sCode":"0"}])),
            });
        }
        if phase >= 2 {
            inventory_for_side(feed, instrument, &[(ADD_STOP, added_stop)], direction);
            snapshot_for_side(feed, instrument, equity, remainder, direction);
            get(
                feed,
                "fixture-executor-a",
                "/api/v5/trade/order-algo",
                vec![("algoClOrdId", added_stop)],
                json!([{"instId":instrument,"algoId":ADD_STOP,"algoClOrdId":added_stop,
                    "state":"live","sz":if phase == 2 {"0.1"} else {remainder},
                    "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                    "ordType":"conditional","slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"}]),
            );
            if phase == 2 {
                feed.expect_current_public_clock();
                feed.expect_post(RecordedPost {
                    access_key: "fixture-executor-a".into(),
                    path: "/api/v5/trade/amend-algos".into(),
                    expected_body: json!({"instId":instrument,"algoId":ADD_STOP,
                        "reqId":amend_request_id,"newSz":remainder,"cxlOnFail":false}),
                    raw_response: envelope(json!([{"algoId":ADD_STOP,
                        "reqId":amend_request_id,"sCode":"0"}])),
                });
            }
        }
        let status = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: id.into(),
                },
                None,
            )
            .await
            .unwrap();
        if phase == 0 {
            canceled_at = Some(jiff::Timestamp::now().as_millisecond());
            let (owner, account) = fixture._account.execution.store.scope();
            let request = okx_trade_execution::ProtectionResizeRequest {
                reduction_id: reducing.intent_id.clone(),
                order_id: REDUCE.into(),
                filled: Decimal::from_str(quantity).unwrap(),
                venue_at: at,
                position_qty: Decimal::from_str(remainder).unwrap(),
            };
            let batch = owner
                .protection_resize_source(
                    Instant::now() + Duration::from_secs(3),
                    account.into(),
                    request.clone(),
                )
                .await
                .unwrap();
            assert!(batch.siblings.is_empty());
            assert_eq!(batch.targets.len(), 2);
            let first = &batch.targets[0];
            let second = &batch.targets[1];
            assert_eq!(first.opening.intent_id, entry);
            assert_eq!(first.reduced_quantity, Decimal::new(1, 1));
            assert_eq!(first.remaining_quantity, Decimal::ZERO);
            assert_eq!(second.opening.intent_id, increment);
            assert_eq!(
                second.reduced_quantity,
                Decimal::from_str(quantity).unwrap() - Decimal::new(1, 1)
            );
            assert_eq!(
                second.remaining_quantity,
                Decimal::from_str(remainder).unwrap()
            );
            assert!(matches!(
                owner
                    .begin_protection_resize(
                        Instant::now() + Duration::from_secs(3),
                        account.into(),
                        request,
                        second.request_hash.clone()
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "PROTECTION_ADJUSTMENT_PREDECESSOR_PENDING"
                ))
            ));
            assert!(matches!(
                owner
                    .acknowledge_verified_partial_reduce(
                        Instant::now() + Duration::from_secs(3),
                        account.into(),
                        okx_trade_execution::ProtectionResizeRequest {
                            reduction_id: reducing.intent_id.clone(),
                            order_id: REDUCE.into(),
                            filled: Decimal::from_str(quantity).unwrap(),
                            venue_at: at,
                            position_qty: Decimal::from_str(remainder).unwrap(),
                        },
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "LOCAL_REDUCE_PROTECTION_PENDING"
                ))
            ));
            assert!(matches!(
                owner
                    .acknowledge_local_terminal_close(
                        Instant::now() + Duration::from_secs(3),
                        account.into(),
                        reducing.intent_id.clone(),
                        REDUCE.into(),
                        Decimal::from_str(quantity).unwrap(),
                        at,
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "LOCAL_REDUCE_PROTECTION_REQUIRED"
                ))
            ));
            amend_request_id = second.request_hash[..32].to_owned();
        }
        let adjustment = &status["data"]["protection_adjustment"];
        assert_eq!(
            adjustment["state"],
            if phase < 3 {
                "batch_pending"
            } else {
                "batch_verified"
            },
            "{status}"
        );
        let local = fixture
            ._account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!("local-terminal-release:{id}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        if phase < 3 {
            assert!(
                local.is_none(),
                "pending protection cannot complete the local marker"
            );
            assert_eq!(
                status["data"]["central_release"]["reason_code"], "LOCAL_REDUCE_PROTECTION_PENDING",
                "{status}"
            );
        } else {
            let local = local.expect("original local marker completed");
            assert_eq!(local.kind, "LOCAL_TERMINAL_RELEASE");
            assert_eq!(local.request_hash, reducing.request_hash);
            assert_eq!(
                status["data"]["central_release"]["state"], "verified",
                "{status}"
            );
            assert_eq!(
                status["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
                "{status}"
            );
            assert_eq!(status["data"]["financial_complete"], true, "{status}");
        }
        let origins = adjustment["origins"].as_array().unwrap();
        assert_eq!(origins.len(), 2);
        assert_eq!(origins[0]["original_intent_id"], entry);
        assert_eq!(
            origins[0]["state"],
            if phase < 2 {
                "ack_source_pending"
            } else {
                "retired"
            }
        );
        assert_eq!(origins[1]["original_intent_id"], increment);
        assert_eq!(
            origins[1]["state"],
            if phase < 2 {
                "deferred"
            } else if phase == 2 {
                "ack_source_pending"
            } else {
                "verified"
            }
        );
        assert_eq!(
            feed.outbound_posts.lock().unwrap().len(),
            if phase < 2 { 4 } else { 5 }
        );
        assert_consumed(fixture);
    }
    let store = &fixture._account.execution.store;
    assert!(matches!(
        store
            .effective_protection(
                Instant::now() + Duration::from_secs(3),
                entry.into(),
                Decimal::new(1, 1)
            )
            .await
            .unwrap(),
        okx_trade_execution::EffectiveProtection::Retired(_)
    ));
    assert_eq!(
        store
            .effective_protection(
                Instant::now() + Duration::from_secs(3),
                increment.into(),
                Decimal::new(1, 1)
            )
            .await
            .unwrap(),
        okx_trade_execution::EffectiveProtection::Live(Decimal::from_str(remainder).unwrap())
    );
}

// The direct and after-partial scenarios have different source histories,
// independent of whether diagnostic phase receipts are emitted.
enum FinalReduction<'a> {
    Direct,
    AfterPartial(&'a mut ClockPhaseTimings),
}

// Finish through the existing per-reservation release path. Neither
// Close nor a full Reduce alone frees the original central reservations.
async fn finish_remaining_origins(
    fixture: &NativeFixture,
    instrument: &str,
    direction: LifecycleSide,
    entry: (&str, i64, &str),
    increment: (&str, i64),
    added_stop: &str,
    mode: FinalReduction<'_>,
) {
    const FINAL_ORDER: &str = "native-multi-origin-final-close";
    let (direct, mut phases) = match mode {
        FinalReduction::Direct => (true, None),
        FinalReduction::AfterPartial(phases) => (false, Some(phases)),
    };
    let dated = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .is_dated();
    let (quantity, fee, equity) = if direct {
        ("0.2", "-0.001", "99.999")
    } else if dated {
        ("0.05", "-0.00025", "99.99825")
    } else {
        ("0.06", "-0.0003", "99.9983")
    };
    let original_lots = lots(fixture, instrument).await;
    if direct {
        assert_eq!(original_lots.len(), 2);
        assert!(
            original_lots
                .iter()
                .any(|lot| lot.intent_id.as_deref() == Some(entry.0))
        );
        assert!(
            original_lots
                .iter()
                .any(|lot| lot.intent_id.as_deref() == Some(increment.0))
        );
        assert!(
            original_lots
                .iter()
                .all(|lot| lot.remaining_qty == Decimal::new(1, 1))
        );
    }
    let reducing_posts = if direct { 3 } else { 6 };
    let feed = &fixture.feed;
    feed.expect_current_public_clock();
    snapshot_for_side(feed, instrument, equity, quantity, direction);
    snapshot_for_side(feed, instrument, equity, quantity, direction);
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),
            "posSide":direction.position(),"ordType":"ioc","sz":quantity,
            "px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":FINAL_ORDER,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    feed.arm_lost_next_create_ack();
    let full_reduce = direct || direction == LifecycleSide::Short;
    let close = if full_reduce {
        serde_json::from_value::<TradeRequest>(json!({
            "action":"execute","idempotency_key":"native_multi_origin_final_reduce",
            "operation":"reduce","strategy_instance":"manual","instrument":instrument,
            "side":direction.position(),"sizing":{"contracts":quantity},
            "order":{"type":"ioc","max_slippage_bps":10},"protection":null,
            "expires_in_ms":10000
        }))
        .unwrap()
    } else {
        TradeRequest::Close {
            idempotency_key: "native_multi_origin_final_close".into(),
            reference: increment.0.into(),
            expires_in_ms: 10_000,
        }
    };
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &close, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let id = sent["intent_id"].as_str().unwrap();
    let original = lookup(fixture, id).await;
    assert_eq!(
        original.plan.operation,
        if full_reduce { "reduce" } else { "close" }
    );
    let at = recorded_fill_before_snapshot(instrument);
    let order = || {
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/order",
            vec![("instId", instrument)],
            json!([{"instId":instrument,"ordId":FINAL_ORDER,
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),
                "posSide":direction.position(),"tdMode":"cross","ordType":"ioc",
                "px":direction.exit_price(),"sz":quantity,"accFillSz":quantity,
                "avgPx":"1000","state":"filled","cTime":at.to_string(),
                "uTime":at.to_string()}]),
        );
    };
    if dated {
        order();
        let original = lookup(fixture, id).await;
        let (observed, _) = fixture
            .trade
            .observe_intent_order(&fixture._account, original)
            .await
            .unwrap();
        assert_eq!(observed.exchange_order_id.as_deref(), Some(FINAL_ORDER));
        assert_eq!(observed.state, okx_trade_execution::IntentState::Filled);
    }
    snapshot_for_side(feed, instrument, "99.998", "0", direction);
    history_amount_for_contract(
        feed,
        instrument,
        Some((FINAL_ORDER, "multi-origin-final-fill", direction.exit(), at)),
        quantity,
        fee,
        direction,
    );
    capture_at(fixture, "multi_origin_final_fill").await;
    if direct {
        let allocation = fixture
            ._account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!(
                    "reduce-lot-allocation:{instrument}:multi-origin-final-fill-trade:{FINAL_ORDER}"
                ))
                .unwrap(),
            )
            .await
            .unwrap()
            .expect("full Reduce must preserve both original allocations");
        assert_eq!(allocation.kind, "REDUCE_LOT_ALLOCATION");
        assert_eq!(allocation.request_hash, original.request_hash);
        let reduced: Vec<okx_trade_execution::finance::LotReduction> =
            serde_json::from_str(&allocation.result_ref).unwrap();
        assert_eq!(reduced.len(), 2);
        assert!(original_lots.iter().all(|lot| {
            reduced
                .iter()
                .any(|item| item.lot_id == lot.lot_id && item.quantity == Decimal::new(1, 1))
        }));
    }
    order();
    for _ in 0..2 {
        snapshot_for_side(feed, instrument, "99.998", "0", direction);
    }
    history_for_side(feed, instrument, None, direction);
    let settled = fixture
        .trade
        .trade(&fixture.config.alias, &close, None)
        .await
        .unwrap();
    assert_eq!(settled["data"]["intent"]["intent_id"], id, "{settled}");
    assert_eq!(
        settled["data"]["central_release"]["state"], "verified",
        "{settled}"
    );
    assert!(lots(fixture, instrument).await.is_empty());
    assert_eq!(feed.outbound_posts.lock().unwrap().len(), reducing_posts);
    assert_finance(fixture, Decimal::new(2, 3), 2).await;
    assert_consumed(fixture);
    if let Some(phases) = phases.as_mut() {
        phases.mark("final_close_settled");
    }

    // A flat reducing order completes only its local zero-loss marker.
    // The original stops and central reservations remain independent.
    if direct {
        cleanup_stop_with_peers(
            feed,
            (ADD_STOP, added_stop, "0.1"),
            &[(STOP, entry.2, "0.1")],
            instrument,
            direction,
        );
    } else {
        cleanup_stop_for_side(feed, ADD_STOP, added_stop, quantity, instrument, direction);
    }
    for (phase, (original, time, order_id, snapshots, reservations)) in [
        (increment.0, increment.1, ADD_ORDER, 5, 2),
        (entry.0, entry.1, OPEN_ORDER, if direct { 5 } else { 3 }, 1),
        (increment.0, increment.1, ADD_ORDER, 3, 0),
        (increment.0, increment.1, ADD_ORDER, 2, 0),
    ]
    .into_iter()
    .enumerate()
    {
        if direct && phase == 1 {
            cleanup_for_side(feed, entry.2, instrument, direction);
        }
        order_for_side(
            feed,
            instrument,
            order_id,
            direction.entry(),
            time,
            direction,
        );
        for _ in 0..snapshots {
            snapshot_for_side(feed, instrument, "99.998", "0", direction);
        }
        history_for_side(feed, instrument, None, direction);
        let status = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: original.into(),
                },
                None,
            )
            .await
            .unwrap();
        if phase == 0 {
            if direct {
                // A still-live peer stop prevents release of either original.
                assert_ne!(
                    status["data"]["central_release"]["state"], "verified",
                    "{status}"
                );
            } else {
                assert_eq!(
                    status["data"]["central_release"]["reason_code"],
                    "COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING",
                    "{status}"
                );
            }
        } else {
            assert_eq!(
                status["data"]["central_release"]["state"], "verified",
                "{status}"
            );
            assert_eq!(status["data"]["financial_complete"], true, "{status}");
        }
        let expected_posts = reducing_posts + 1 + usize::from(direct && phase > 0);
        assert_eq!(feed.outbound_posts.lock().unwrap().len(), expected_posts);
        let summary = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(summary.consumed_entry_usd, "2.001");
        let account = fixture
            .owner
            .stopped_account_summary(fixture.campaign.clone(), fixture.config.account_key.wire())
            .await
            .unwrap();
        assert_eq!(account.active_reservations, reservations);
        assert_consumed(fixture);
        if phase == 3 && full_reduce {
            // The flat path must preserve the same immutable terminal
            // Reduce receipt as the partial path. Replay after BOTH opening
            // grants have been released cannot re-read or mutate any stop.
            order();
            for _ in 0..2 {
                snapshot_for_side(feed, instrument, "99.998", "0", direction);
                // Each named snapshot includes an independently signed
                // empty pending-orders page. Do not rely on the fixture's
                // bounded initialization baseline for a new terminal read.
                get(
                    feed,
                    "fixture-observer-a",
                    "/api/v5/trade/orders-pending",
                    vec![("limit", "100")],
                    json!([]),
                );
            }
            history_for_side(feed, instrument, None, direction);
            let replay = fixture
                .trade
                .trade(
                    &fixture.config.alias,
                    &TradeRequest::Status {
                        reference: id.into(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert!(
                feed.denied_routes.lock().unwrap().is_empty(),
                "flat Reduce replay source denied: {:?}; status={replay}",
                feed.denied_routes.lock().unwrap()
            );
            assert_eq!(
                replay["data"]["financial_complete"], true,
                "flat Reduce replay did not capture its financial sources: {replay}"
            );
            assert_eq!(
                replay["data"]["protection_adjustment"]["state"], "historical_terminal",
                "{replay}"
            );
            assert_eq!(
                replay["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
                "{replay}"
            );
            assert_eq!(feed.outbound_posts.lock().unwrap().len(), expected_posts);
            assert_eq!(
                fixture
                    .owner
                    .campaign_summary(fixture.campaign.clone())
                    .await
                    .unwrap(),
                summary
            );
            assert_consumed(fixture);
        }
        if let Some(phases) = phases.as_mut() {
            phases.mark(match phase {
                0 => "peer_pending",
                1 => "first_release",
                2 => "second_release",
                3 => "repeat_status",
                _ => unreachable!("fixed terminal receipt phases"),
            });
        }
    }
    let final_summary = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(final_summary.reserved_entry_usd, "0");
    assert_eq!(final_summary.reserved_loss_usd, "0");
    assert_finance(fixture, Decimal::new(2, 3), 0).await;
}

// A partial FIFO reduction affects only the original Open. The Add stop
// must be independently read, never amended or canceled.
async fn reduce_added_position(
    fixture: &NativeFixture,
    direction: LifecycleSide,
    entry: &str,
    increment: &str,
    original_stop: &str,
    added_stop: &str,
) {
    const REDUCE: &str = "native-add-reduce-003";
    let feed = &fixture.feed;
    fixture.feed.expect_current_public_clock();
    snapshot_for_side(feed, INSTRUMENT, "99.999", "0.2", direction);
    snapshot_for_side(feed, INSTRUMENT, "99.999", "0.2", direction);
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":INSTRUMENT,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),"posSide":direction.position(),
            "ordType":"ioc","sz":"0.04","px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":REDUCE,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    feed.arm_lost_next_create_ack();
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_add_reduce",
        "operation":"reduce","strategy_instance":"manual","instrument":INSTRUMENT,
        "side":direction.position(),"sizing":{"contracts":"0.04"},
        "order":{"type":"ioc","max_slippage_bps":10},"protection":null,
        "expires_in_ms":10000
    }))
    .unwrap();
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &request, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let id = sent["intent_id"].as_str().unwrap();
    let reducing = lookup(fixture, id).await;
    let at = recorded_fill_before_snapshot(INSTRUMENT);
    snapshot_for_side(feed, INSTRUMENT, "99.9988", "0.16", direction);
    history_amount_for_contract(
        feed,
        INSTRUMENT,
        Some((REDUCE, "public-add-reduce", direction.exit(), at)),
        "0.04",
        "-0.0002",
        direction,
    );
    capture_at(fixture, "add_reduce_fill").await;
    let remaining = lots(fixture, INSTRUMENT).await;
    assert_eq!(remaining.len(), 2);
    assert_eq!(
        remaining
            .iter()
            .find(|l| l.intent_id.as_deref() == Some(entry))
            .unwrap()
            .remaining_qty,
        Decimal::new(6, 2)
    );
    assert_eq!(
        remaining
            .iter()
            .find(|l| l.intent_id.as_deref() == Some(increment))
            .unwrap()
            .remaining_qty,
        Decimal::new(1, 1)
    );
    for (sibling_size, original_size, expected) in [
        ("0.09", None, "blocked"),
        ("0.1", Some("0.1"), "ack_source_pending"),
        ("0.1", Some("0.06"), "verified"),
        ("0.1", None, "historical_terminal"),
    ] {
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/order",
            vec![("instId", INSTRUMENT)],
            json!([{
                "instId":INSTRUMENT,"ordId":REDUCE,"clOrdId":"__REQUEST_CL_ORD_ID__",
                "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                "ordType":"ioc","px":direction.exit_price(),"sz":"0.04","accFillSz":"0.04",
                "avgPx":"1000","state":"filled","cTime":at.to_string(),"uTime":at.to_string()
            }]),
        );
        snapshot_for_side(feed, INSTRUMENT, "99.9988", "0.16", direction);
        snapshot_for_side(feed, INSTRUMENT, "99.9988", "0.16", direction);
        history_for_side(feed, INSTRUMENT, None, direction);
        let stop = |algo: &str, client: &str, size: &str| {
            get(
                feed,
                "fixture-executor-a",
                "/api/v5/trade/order-algo",
                vec![("algoClOrdId", client)],
                json!([{
                    "instId":INSTRUMENT,"algoId":algo,"algoClOrdId":client,"state":"live","sz":size,
                    "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                    "ordType":"conditional","slTriggerPx":direction.stop(),
                    "slTriggerPxType":"mark","slOrdPx":"-1"
                }]),
            );
        };
        if expected != "historical_terminal" {
            stop(ADD_STOP, added_stop, sibling_size);
            if let Some(size) = original_size {
                stop(STOP, original_stop, size);
            }
        }
        if expected == "ack_source_pending" {
            feed.expect_current_public_clock();
            feed.expect_post(RecordedPost {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/amend-algos".into(),
                expected_body: json!({"instId":INSTRUMENT,"algoId":STOP,
                    "reqId":reducing.client_order_id,"newSz":"0.06","cxlOnFail":false}),
                raw_response: envelope(json!([{"algoId":STOP,
                    "reqId":reducing.client_order_id,"sCode":"0"}])),
            });
        }
        let status = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: id.into(),
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            status["data"]["protection_adjustment"]["state"], expected,
            "{status}"
        );
        if expected == "blocked" {
            assert_eq!(
                status["data"]["protection_adjustment"]["reason_code"],
                "PROTECTION_SHRINK_SIBLING_UNVERIFIED"
            );
            assert_eq!(feed.outbound_posts.lock().unwrap().len(), 3);
            // The SQL owner, not the caller, owns the single-send fence
            // and cannot commit verification in the absence of its ACK.
            let (owner, account) = fixture._account.execution.store.scope();
            let request = okx_trade_execution::ProtectionResizeRequest {
                reduction_id: reducing.intent_id.clone(),
                order_id: REDUCE.into(),
                filled: Decimal::new(4, 2),
                venue_at: at,
                position_qty: Decimal::new(16, 2),
            };
            let batch = owner
                .protection_resize_source(
                    Instant::now() + Duration::from_secs(3),
                    account.into(),
                    request.clone(),
                )
                .await
                .unwrap();
            assert_eq!(batch.targets.len(), 1);
            let source = batch.targets.into_iter().next().unwrap();
            let mut receipt = source.old_stop.clone();
            receipt.quantity = source.remaining_quantity;
            assert!(matches!(
                owner
                    .confirm_protection_resize(
                        Instant::now() + Duration::from_secs(3),
                        account.into(),
                        request,
                        receipt,
                        source.request_hash.clone(),
                        None,
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "PROTECTION_SHRINK_ACK_MISSING"
                ))
            ));
            assert!(matches!(
                fixture
                    ._account
                    .execution
                    .store
                    .begin_operation(
                        Instant::now() + Duration::from_secs(3),
                        crate::execution_store::OperationId::new(source.operation_key).unwrap(),
                        source.request_hash,
                        "protection_shrink".into(),
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "PROTECTION_SHRINK_OWNER_ONLY"
                ))
            ));
        } else if expected == "historical_terminal" {
            assert_eq!(
                status["data"]["central_release"]["proof"], "LOCAL_REDUCE_TERMINAL_RELEASE",
                "{status}"
            );
        } else {
            assert_eq!(
                status["data"]["protection_adjustment"]["remaining_quantity"],
                "0.06"
            );
        }
        assert_consumed(fixture);
    }
    for (id, algo, qty) in [
        (entry, STOP, Decimal::new(6, 2)),
        (increment, ADD_STOP, Decimal::new(1, 1)),
    ] {
        let stop = fixture
            ._account
            .execution
            .store
            .protection(Instant::now() + Duration::from_secs(3), id.into())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stop.algo_id, algo);
        assert_eq!(stop.quantity, qty);
    }
    assert_eq!(feed.outbound_posts.lock().unwrap().len(), 4);
}

// The next reduction consumes the original .06 entirely, but not the Add.
async fn retire_reduced_origin(
    fixture: &NativeFixture,
    direction: LifecycleSide,
    entry: &str,
    increment: &str,
    original_stop: &str,
    added_stop: &str,
    original_at: i64,
) {
    const REDUCE: &str = "native-add-retire-004";
    let feed = &fixture.feed;
    feed.expect_current_public_clock();
    snapshot_for_side(feed, INSTRUMENT, "99.9988", "0.16", direction);
    snapshot_for_side(feed, INSTRUMENT, "99.9988", "0.16", direction);
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":INSTRUMENT,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.exit(),"posSide":direction.position(),
            "ordType":"ioc","sz":"0.06","px":direction.exit_price()}),
        raw_response: envelope(json!([{"ordId":REDUCE,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    feed.arm_lost_next_create_ack();
    let request: TradeRequest = serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_add_retire",
        "operation":"reduce","strategy_instance":"manual","instrument":INSTRUMENT,
        "side":direction.position(),"sizing":{"contracts":"0.06"},
        "order":{"type":"ioc","max_slippage_bps":10},"protection":null,
        "expires_in_ms":10000
    }))
    .unwrap();
    let sent = fixture
        .trade
        .trade(&fixture.config.alias, &request, None)
        .await
        .unwrap();
    assert_eq!(
        sent["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{sent}"
    );
    let id = sent["intent_id"].as_str().unwrap();
    let at = recorded_fill_before_snapshot(INSTRUMENT);
    snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
    history_amount_for_contract(
        feed,
        INSTRUMENT,
        Some((REDUCE, "public-add-retire", direction.exit(), at)),
        "0.06",
        "-0.0003",
        direction,
    );
    capture_at(fixture, "add_retire_fill").await;
    let remaining = lots(fixture, INSTRUMENT).await;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].intent_id.as_deref(), Some(increment));
    assert_eq!(remaining[0].remaining_qty, Decimal::new(1, 1));
    let mut canceled_at = None;
    for (phase, (state, expected, child, pending)) in [
        ("live", "ack_source_pending", "", false),
        ("live", "ack_source_pending", "", false),
        ("canceled", "blocked", "unexpected-child", false),
        ("canceled", "blocked", "", true),
        ("canceled", "retired", "", false),
        ("canceled", "historical_terminal", "", false),
    ]
    .into_iter()
    .enumerate()
    {
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/order",
            vec![("instId", INSTRUMENT)],
            json!([{"instId":INSTRUMENT,"ordId":REDUCE,"clOrdId":"__REQUEST_CL_ORD_ID__",
                "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                "ordType":"ioc","px":direction.exit_price(),"sz":"0.06","accFillSz":"0.06",
                "avgPx":"1000","state":"filled","cTime":at.to_string(),"uTime":at.to_string()}]),
        );
        snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
        snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
        history_for_side(feed, INSTRUMENT, None, direction);
        if expected != "historical_terminal" {
            get(
                feed,
                "fixture-executor-a",
                "/api/v5/trade/order-algo",
                vec![("algoClOrdId", added_stop)],
                json!([{"instId":INSTRUMENT,"algoId":ADD_STOP,"algoClOrdId":added_stop,
                    "state":"live","sz":"0.1","side":direction.exit(),"posSide":direction.position(),
                    "tdMode":"cross","ordType":"conditional","slTriggerPx":direction.stop(),
                    "slTriggerPxType":"mark","slOrdPx":"-1"}]),
            );
            get(
                feed,
                "fixture-executor-a",
                "/api/v5/trade/order-algo",
                vec![("algoClOrdId", original_stop)],
                json!([{"instId":INSTRUMENT,"algoId":STOP,"algoClOrdId":original_stop,
                    "state":state,"sz":"0.06","side":direction.exit(),"posSide":direction.position(),
                    "tdMode":"cross","ordType":"conditional","slTriggerPx":direction.stop(),
                    "slTriggerPxType":"mark","slOrdPx":"-1","ordId":child,"uTime":canceled_at.unwrap_or(at).to_string()}]),
            );
        }
        if phase == 0 {
            feed.expect_current_public_clock();
            feed.expect_post(RecordedPost {
                access_key: "fixture-executor-a".into(),
                path: "/api/v5/trade/cancel-algos".into(),
                expected_body: json!([{"instId":INSTRUMENT,"algoId":STOP}]),
                raw_response: envelope(json!([{"algoId":STOP,"sCode":"0"}])),
            });
        }
        if expected != "historical_terminal" && state == "canceled" && child.is_empty() {
            if pending {
                inventory_for_side(
                    feed,
                    INSTRUMENT,
                    &[(STOP, original_stop), (ADD_STOP, added_stop)],
                    direction,
                );
            } else {
                inventory_for_side(feed, INSTRUMENT, &[(ADD_STOP, added_stop)], direction);
            }
            snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
        }
        let status = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: id.into(),
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            status["data"]["protection_adjustment"]["state"], expected,
            "{status}"
        );
        if phase == 0 {
            canceled_at = Some(jiff::Timestamp::now().as_millisecond());
        }
        if expected == "blocked" {
            assert_eq!(
                status["data"]["protection_adjustment"]["reason_code"],
                if pending {
                    "PROTECTION_RETIREMENT_INVENTORY_UNVERIFIED"
                } else {
                    "PROTECTION_RETIREMENT_CANCELED_SOURCE_UNVERIFIED"
                }
            );
        }
        let receipt = fixture
            ._account
            .execution
            .store
            .operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(format!(
                    "protection-shrink:{entry}:0:verified"
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        if matches!(expected, "retired" | "historical_terminal") {
            let receipt = receipt.unwrap();
            let proof: okx_trade_execution::ProtectionRetirementEvidence =
                serde_json::from_str(&receipt.result_ref).unwrap();
            assert_eq!(proof.original_intent_id, entry);
            assert_eq!(proof.algo_id, STOP);
            let effective = fixture
                ._account
                .execution
                .store
                .effective_protection(
                    Instant::now() + Duration::from_secs(3),
                    entry.into(),
                    Decimal::new(1, 1),
                )
                .await
                .unwrap();
            assert_eq!(
                effective,
                okx_trade_execution::EffectiveProtection::Retired(proof)
            );
        } else {
            assert!(receipt.is_none());
            assert!(matches!(
                fixture
                    ._account
                    .execution
                    .store
                    .effective_protection(
                        Instant::now() + Duration::from_secs(3),
                        entry.into(),
                        Decimal::new(1, 1)
                    )
                    .await,
                Err(okx_trade_execution::StoreError::Invalid(
                    "PROTECTION_ORIGINAL_SQL_LOT_MISMATCH"
                ))
            ));
        }
        assert_eq!(feed.outbound_posts.lock().unwrap().len(), 6);
        assert_consumed(fixture);
    }
    let stop = fixture
        ._account
        .execution
        .store
        .protection(Instant::now() + Duration::from_secs(3), increment.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stop.algo_id, ADD_STOP);
    assert_eq!(stop.quantity, Decimal::new(1, 1));
    let historical = fixture
        ._account
        .execution
        .store
        .protection(Instant::now() + Duration::from_secs(3), entry.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(historical.quantity, Decimal::new(6, 2));
    assert!(matches!(
        fixture
            ._account
            .execution
            .store
            .verify_protection(Instant::now() + Duration::from_secs(3), historical,)
            .await,
        Err(okx_trade_execution::StoreError::Invalid(
            "PROTECTION_RETIREMENT_ALREADY_VERIFIED"
        ))
    ));
    // Original Status consumes the retirement proof without pretending the
    // Add's exposure belongs to the exhausted Open or releasing its reserve.
    order_for_side(
        feed,
        INSTRUMENT,
        OPEN_ORDER,
        direction.entry(),
        original_at,
        direction,
    );
    snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
    snapshot_for_side(feed, INSTRUMENT, "99.9985", "0.1", direction);
    history_for_side(feed, INSTRUMENT, None, direction);
    let status = fixture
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
    assert_eq!(status["data"]["remaining_exposure"], "0", "{status}");
    assert!(status["data"]["protection"].is_null(), "{status}");
    assert_eq!(
        status["data"]["protection_retirement"]["original_intent_id"], entry,
        "{status}"
    );
    assert_eq!(
        status["data"]["protection_retirement"]["algo_id"], STOP,
        "{status}"
    );
    assert_eq!(status["data"]["protection_incident"], false, "{status}");
    assert_eq!(
        status["data"]["central_release"]["reason_code"], "TERMINAL_INSTRUMENT_EXPOSURE_REMAINS",
        "{status}"
    );
    assert_eq!(
        status["data"]["central_release"]["state"], "pending",
        "{status}"
    );
    assert_eq!(status["data"]["financial_complete"], false, "{status}");
    assert_eq!(feed.outbound_posts.lock().unwrap().len(), 6);
    assert_consumed(fixture);
}

// Two real public REST envelopes for one stale-reference refresh. This source
// never fabricates WS instrument events or supplies financial/private routes.
pub(super) struct AddReferenceHttp {
    pages: Mutex<std::collections::VecDeque<(&'static str, Vec<u8>)>>,
    delivered: AtomicUsize,
}

impl AddReferenceHttp {
    pub(super) fn new() -> Self {
        Self::with_refreshes(1)
    }

    pub(super) fn with_refreshes(count: usize) -> Self {
        assert!((1..=4).contains(&count));
        let instrument = json!({"instType":"SWAP","instId":INSTRUMENT,
            "instFamily":"BTC-USDT","uly":"BTC-USDT","state":"live","ruleType":"normal",
            "settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","minSz":"0.01",
            "maxLmtSz":"1000","maxMktSz":"1000","ctType":"linear","ctVal":"0.01",
            "ctValCcy":"BTC","groupId":"4","lever":"20"});
        Self {
            pages: Mutex::new(
                (0..count)
                    .flat_map(|_| {
                        [
                            ("SWAP", envelope(json!([instrument.clone()]))),
                            ("FUTURES", envelope(json!([]))),
                        ]
                    })
                    .collect(),
            ),
            delivered: AtomicUsize::new(0),
        }
    }
}

impl HttpTransport for AddReferenceHttp {
    fn send(&self, request: HttpRequest, _deadline: Instant) -> HttpSend<'_> {
        Box::pin(async move {
            assert_eq!(request.method(), "GET");
            assert_eq!(request.url().path(), "/api/v5/public/instruments");
            assert!(request.headers().get("OK-ACCESS-KEY").is_none());
            let query = request.url().query_pairs().collect::<Vec<_>>();
            assert_eq!(query.len(), 1);
            assert_eq!(query[0].0, "instType");
            let body = {
                let mut pages = self.pages.lock().unwrap();
                let index = pages
                    .iter()
                    .position(|(partition, _)| query[0].1.as_ref() == *partition)
                    .expect("only explicitly budgeted complete public reference refreshes");
                pages.remove(index).unwrap().1
            };
            self.delivered.fetch_add(1, Ordering::SeqCst);
            Ok(okx_api::RawHttpResponse {
                status: okx_api::HttpStatusCode::OK,
                headers: Default::default(),
                body,
            })
        })
    }
}

async fn refresh_closed_entry_readiness(
    fixture: &NativeFixture,
    campaign_started_at: i64,
    settlement_completed_at: i64,
) {
    let frontier = fixture
        .owner
        .source_capture_state(
            fixture.config.account_key.wire(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert_eq!(frontier.account_key, fixture.config.account_key.wire());
    let minimum_watermark = [
        frontier.cursors.spot,
        frontier.cursors.margin,
        frontier.cursors.swap,
        frontier.cursors.futures,
        frontier.cursors.options,
        frontier.cursors.bills,
    ]
    .into_iter()
    .map(|cursor| {
        let cursor = cursor.expect("all six original history streams are required");
        assert!(cursor.generation > 0);
        assert!(cursor.cursor.is_empty() && cursor.coverage_gaps.is_empty());
        cursor.watermark
    })
    .min()
    .unwrap();
    let through = minimum_watermark.min(jiff::Timestamp::now().as_millisecond() - 2_000);
    assert!(through >= settlement_completed_at);
    fixture
        .owner
        .refresh_campaign_entry_readiness(
            Instant::now() + Duration::from_secs(3),
            fixture.config.account_key.wire(),
            fixture.campaign.clone(),
            campaign_started_at,
            through,
        )
        .await
        .expect(
            "one production maintenance refresh over closed original fill/bill/settlement facts",
        );
}

// The original FUTURES fill/bill replay requires a verified venue order
// ID, not merely a matching client ID in the signed history. Model the
// independent order readback after the lost ACK, before the next fill.
pub(super) async fn recover_dated_ack(
    fixture: &NativeFixture,
    intent: &okx_trade_execution::StoredIntent,
    order_id: &str,
    direction: LifecycleSide,
) {
    assert_eq!(intent.state, okx_trade_execution::IntentState::Unknown);
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    fixture.feed.expect_get(RecordedGet {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        required_query: vec![("instId".into(), intent.instrument_id.clone())],
        raw_response: envelope(json!([{"instId":intent.instrument_id,
            "ordId":order_id,"clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.entry(),
            "posSide":direction.position(),"tdMode":"cross","ordType":direction.entry_type(),
            "px":"1000","sz":"0.1","accFillSz":"0","avgPx":"","state":"live","cTime":at,"uTime":at}])),
    });
    let (observed, _) = fixture
        .trade
        .observe_intent_order(&fixture._account, intent.clone())
        .await
        .unwrap();
    assert_eq!(
        observed.state,
        okx_trade_execution::IntentState::Acknowledged
    );
    assert_eq!(observed.exchange_order_id.as_deref(), Some(order_id));
    assert_consumed(fixture);
}

pub(super) async fn create_entry(
    fixture: &NativeFixture,
    instrument: &str,
    direction: LifecycleSide,
) -> String {
    let now = "__CONTRACT_FEE_TS_AT_DELIVERY__";
    // Emit venue time at HTTP delivery, not before slow Windows RiskBook work:
    // the production mutation clock still enforces its strict 5s offset budget.
    fixture.feed.expect_current_public_clock();
    record_contract_fee(&fixture.feed, instrument, now);
    record_contract_leverage(&fixture.feed, instrument);
    record_contract_leverage(&fixture.feed, instrument);
    record_contract_fee(&fixture.feed, instrument, now);
    record_contract_fee(&fixture.feed, instrument, now);
    record_contract_leverage(&fixture.feed, instrument);
    create_post(&fixture.feed, instrument, OPEN_ORDER, direction);
    fixture.feed.arm_lost_next_create_ack();
    let mut request = execute();
    if let TradeRequest::Execute {
        expires_in_ms,
        instrument: requested_instrument,
        side,
        order,
        protection,
        ..
    } = &mut request
    {
        *expires_in_ms = 10_000;
        *requested_instrument = instrument.into();
        if direction == LifecycleSide::Short {
            *side = okx_ipc_contracts::trading::PositionSide::Short;
            order.order_type = direction.entry_type().into();
            *protection = Some(okx_ipc_contracts::trading::Protection::Price {
                stop_price: direction.stop().into(),
            });
        }
    }
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await
        .unwrap_or_else(|reason| panic!("NATIVE_FINANCE_ENTRY_FAILED reason={reason}"));
    assert_eq!(
        result["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "original entry failed: {result}"
    );
    result["intent_id"].as_str().unwrap().to_owned()
}

fn add_request(instrument: &str, direction: LifecycleSide) -> TradeRequest {
    serde_json::from_value(json!({
        "action":"execute","idempotency_key":"native_public_add_002",
        "operation":"add","strategy_instance":"manual","instrument":instrument,
        "side":direction.position(),"sizing":{"contracts":"0.10"},
        "order":{"type":direction.entry_type(),"limit_price":"1000","max_entry_usd":"10","max_slippage_bps":0},
        "protection":{"stop_price":direction.stop()},"expires_in_ms":10000
    }))
    .unwrap()
}

fn create_post(
    feed: &RecordedAccountHttp,
    instrument: &str,
    order_id: &str,
    direction: LifecycleSide,
) {
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":direction.entry(),"posSide":direction.position(),
            "ordType":direction.entry_type(),"sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":order_id,"clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
}

// Exactly one complete production scan, not spare copies for arbitrary retries.
pub(super) fn inventory(feed: &RecordedAccountHttp, stops: &[(&str, &str)]) {
    inventory_for_side(feed, INSTRUMENT, stops, LifecycleSide::Long);
}

fn inventory_for_side(
    feed: &RecordedAccountHttp,
    instrument: &str,
    stops: &[(&str, &str)],
    direction: LifecycleSide,
) {
    let product = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .fill_partition();
    for kind in ["SWAP", "FUTURES"] {
        for order_type in [
            "conditional",
            "oco",
            "trigger",
            "move_order_stop",
            "chase",
            "iceberg",
            "twap",
            "smart_iceberg",
        ] {
            let data = if kind == product && order_type == "conditional" {
                Value::Array(stops.iter().map(|(id, client)| json!({
                    "instType":product,"instId":instrument,"algoId":id,"algoClOrdId":client,
                    "ordType":"conditional","state":"live","side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                    "sz":"0.1","slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"
                })).collect())
            } else {
                json!([])
            };
            get(
                feed,
                "fixture-observer-a",
                "/api/v5/trade/orders-algo-pending",
                vec![
                    ("instType", kind),
                    ("ordType", order_type),
                    ("limit", "100"),
                ],
                data,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)] // Two concrete source-backed entry Status phases.
async fn entry_status(
    fixture: &NativeFixture,
    instrument: &str,
    intent: &str,
    order_id: &str,
    stop_id: &str,
    stop_client: &str,
    at: i64,
    equity: &str,
    position: &str,
    aggregate: Option<&[(&str, &str)]>,
    direction: LifecycleSide,
) -> Value {
    order_for_side(
        &fixture.feed,
        instrument,
        order_id,
        direction.entry(),
        at,
        direction,
    );
    snapshot_for_side(&fixture.feed, instrument, equity, position, direction); // initial signed exposure
    get(
        &fixture.feed,
        "fixture-executor-a",
        "/api/v5/trade/order-algo",
        vec![("algoClOrdId", stop_client)],
        json!([{
            "instId":instrument,"algoId":stop_id,"algoClOrdId":stop_client,"state":"live","sz":"0.1",
            "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross","ordType":"conditional",
            "slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"
        }]),
    );
    if let Some(stops) = aggregate {
        inventory_for_side(&fixture.feed, instrument, stops, direction);
        snapshot_for_side(&fixture.feed, instrument, equity, position, direction); // original full-cohort protection census
    }
    snapshot_for_side(&fixture.feed, instrument, equity, position, direction); // original financial capture
    history_for_side(&fixture.feed, instrument, None, direction);
    let status = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: intent.into(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(status["data"]["intent"]["state"], "FILLED", "{status}");
    assert_eq!(
        status["data"]["intent"]["plan"]["strategy_instance"], "manual",
        "{status}"
    );
    assert_eq!(
        status["data"]["entry_fill_evidence"]["state"], "verified_native_fill_and_bill_fee_sources",
        "{status}"
    );
    assert_eq!(
        status["data"]["incremental_entry_settlement"]["state"], "verified_or_no_change",
        "{status}"
    );
    assert_eq!(
        status["data"]["central_release"]["reason_code"], "INTENT_EXPOSURE_REMAINS",
        "{status}"
    );
    assert_eq!(status["data"]["protection"]["quantity"], "0.1", "{status}");
    assert_eq!(status["data"]["protection_incident"], false, "{status}");
    assert_eq!(
        status["data"]["protection_source_pending"], false,
        "{status}"
    );
    assert!(
        status["data"]["aggregate_protection_blocker"].is_null(),
        "{status}"
    );
    assert_consumed(fixture);
    status
}

async fn lookup(fixture: &NativeFixture, intent: &str) -> okx_trade_execution::StoredIntent {
    fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::Reference(intent.into()),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap()
}

async fn lots(fixture: &NativeFixture, instrument: &str) -> Vec<okx_trade_execution::StoredLot> {
    fixture
        .owner
        .active_lots(
            fixture.config.account_key.wire(),
            instrument.into(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
}

fn assert_owned_lot(
    lot: &okx_trade_execution::StoredLot,
    instrument: &str,
    intent: &str,
    direction: LifecycleSide,
) {
    assert_eq!(lot.intent_id.as_deref(), Some(intent));
    assert_eq!(lot.instance_id.as_deref(), Some("manual"));
    assert_eq!(lot.instrument_id, instrument);
    assert_eq!(lot.side, direction.position());
    assert_eq!(lot.remaining_qty, Decimal::new(1, 1));
    assert_eq!(lot.cost, Decimal::from(1000));
    assert!(lot.fill_id.is_some());
}

async fn assert_finance(fixture: &NativeFixture, fees: Decimal, reservations: u64) {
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
    assert_eq!(risk.daily_loss_usd, fees);
    assert_eq!(stops, 0);
    let account = fixture
        .owner
        .stopped_account_summary(fixture.campaign.clone(), fixture.config.account_key.wire())
        .await
        .unwrap();
    assert_eq!(account.active_reservations, reservations);
}

fn assert_consumed(fixture: &NativeFixture) {
    assert_eq!(
        fixture.feed.unconsumed_reads(),
        0,
        "denied={:?}",
        fixture.feed.denied_routes.lock().unwrap()
    );
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
}
