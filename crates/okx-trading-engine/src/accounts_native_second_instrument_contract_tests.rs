//! A distinct permitted linear contract uses its own public spec and sources.
use super::filled_fixture::{LifecycleSide, install_fixture_opening};
use super::*;
use rust_decimal::Decimal;

#[derive(Clone, Copy)]
struct ContractFixture {
    instrument: &'static str,
    index: &'static str,
    product: &'static str,
    base: &'static str,
    ask: &'static str,
    bid: &'static str,
    tick: &'static str,
    stop: &'static str,
    contract_value: &'static str,
    expiry: Option<i64>,
    notional: &'static str,
    fee: &'static str,
    total: &'static str,
    remaining: &'static str,
    risk: &'static str,
    direction: LifecycleSide,
}

#[tokio::test]
async fn risk_book_contract_native_public_second_instrument_spec_precision_and_permission() {
    verify_contract(ContractFixture {
        instrument: "DOGE-USDT-SWAP",
        index: "DOGE-USDT",
        product: "SWAP",
        base: "DOGE",
        ask: "0.04005",
        bid: "0.04000",
        tick: "0.00005",
        stop: "0.038",
        contract_value: "1000",
        expiry: None,
        notional: "4.005",
        fee: "0.002003",
        total: "4.007003",
        remaining: "5.992997",
        risk: "0.21301",
        direction: LifecycleSide::Long,
    })
    .await;
}

#[tokio::test]
async fn risk_book_contract_native_eth_maker_short_full_lifecycle() {
    // Independent recorded spec and prices, not a live venue contract
    // declaration. Matching BTC's numerical fixture isolates product identity
    // and direction from the already separately tested DOGE precision.
    verify_contract(ContractFixture {
        instrument: "ETH-USDT-SWAP",
        index: "ETH-USDT",
        product: "SWAP",
        base: "ETH",
        ask: "1000",
        bid: "999.9",
        tick: "0.1",
        stop: "1100",
        contract_value: "0.01",
        expiry: None,
        notional: "1",
        fee: "0.0005",
        total: "1.0005",
        remaining: "8.9995",
        risk: "0.102",
        direction: LifecycleSide::Short,
    })
    .await;
}

#[tokio::test]
async fn risk_book_contract_native_ltc_maker_short_full_lifecycle() {
    // Synthetic recorded prices isolate instrument identity; the separate
    // entry-budget test covers different contract units and tick sizes.
    verify_contract(ContractFixture {
        instrument: "LTC-USDT-SWAP",
        index: "LTC-USDT",
        product: "SWAP",
        base: "LTC",
        ask: "1000",
        bid: "999.9",
        tick: "0.1",
        stop: "1100",
        contract_value: "0.01",
        expiry: None,
        notional: "1",
        fee: "0.0005",
        total: "1.0005",
        remaining: "8.9995",
        risk: "0.102",
        direction: LifecycleSide::Short,
    })
    .await;
}

#[tokio::test]
async fn risk_book_contract_native_public_dated_instrument_spec_precision_and_permission() {
    verify_dated_contract(LifecycleSide::Long).await;
}

#[tokio::test]
async fn risk_book_contract_native_dated_maker_short_full_lifecycle() {
    verify_dated_contract(LifecycleSide::Short).await;
}

async fn verify_dated_contract(direction: LifecycleSide) {
    verify_contract(dated_spec(direction)).await;
}

fn dated_spec(direction: LifecycleSide) -> ContractFixture {
    // A deterministic synthetic future expiry relative to the test clock.
    // The string has process lifetime, as do the other recorded market IDs.
    static DATED: std::sync::LazyLock<(String, i64)> = std::sync::LazyLock::new(|| {
        let expiry = (jiff::Timestamp::now()
            .as_millisecond()
            .div_euclid(86_400_000)
            + 2)
            * 86_400_000
            + 28_800_000;
        let date = jiff::Timestamp::from_millisecond(expiry)
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        (
            format!(
                "BTC-USDT-{:02}{:02}{:02}",
                date.year() % 100,
                date.month(),
                date.day()
            ),
            expiry,
        )
    });
    ContractFixture {
        instrument: &DATED.0,
        index: "BTC-USDT",
        product: "FUTURES",
        base: "BTC",
        ask: "1000",
        bid: "999.9",
        tick: "0.1",
        stop: direction.stop(),
        contract_value: "0.01",
        expiry: Some(DATED.1),
        notional: "1",
        fee: "0.0005",
        total: "1.0005",
        remaining: "8.9995",
        risk: "0.102",
        direction,
    }
}

async fn opened_contract_market(
    fixture: &mut NativeFixture,
    spec: ContractFixture,
    reference_reads: usize,
    lot: &str,
    minimum: &str,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    Arc<RecordedWsConnector>,
    okx_market_runtime::PublicWsHandle,
    Arc<SecondReferenceHttp>,
) {
    // Opening is financial evidence and does not require the unrelated BTC
    // market task. Use its same production maintenance call directly, then
    // start only the market owner for the contract under test.
    install_fixture_opening(fixture).await;

    let (market, public, socket, reference_http) =
        second_market(spec, reference_reads, lot, minimum).await;
    let mut updates = public.subscribe_market_updates();
    let (stop, stopped) = watch::channel(false);
    let market_task = tokio::spawn(async move { market.run(stopped).await.unwrap() });
    public.demand_instrument(spec.instrument).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if public
                .risk_fresh_snapshot(
                    spec.instrument,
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
    .expect("the second instrument must be parsed from its own raw WS subscriptions");
    fixture.trade = Arc::new(TradeService::new(
        fixture.registry.clone(),
        public.clone(),
        NativeRiskClient::local(NativeFinanceRisk::from_owner(fixture.owner.clone())),
    ));
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();

    (stop, market_task, socket, public, reference_http)
}

pub(super) async fn opened_dated_operation_market(
    fixture: &mut NativeFixture,
    direction: LifecycleSide,
    reference_reads: usize,
    lot: &str,
    minimum: &str,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    Arc<RecordedWsConnector>,
    okx_market_runtime::PublicWsHandle,
    Arc<SecondReferenceHttp>,
    &'static str,
) {
    let spec = dated_spec(direction);
    let (stop, task, socket, public, reference) =
        opened_contract_market(fixture, spec, reference_reads, lot, minimum).await;
    fixture.authority.state.revision += 1;
    fixture.authority.state.accounts[0].policy_revision = fixture.authority.state.revision;
    fixture.authority.state.accounts[0]
        .limits
        .allowed_instruments
        .push(spec.instrument.into());
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    *fixture.market_boundary.market_quote.lock().unwrap() = Some(ExecuteMarketQuote {
        instrument: spec.instrument,
        index: spec.index,
        ask: spec.ask,
        bid: spec.bid,
    });
    *fixture.market_boundary.market.lock().unwrap() = Some((socket.clone(), public.clone()));
    (stop, task, socket, public, reference, spec.instrument)
}

// libtest buffers panic details until the whole child exits. A group
// watchdog can kill it after FAILED but before that buffered output.
// For these synthetic witnesses only, preserve static panic coordinates
// immediately on the real libtest thread, without disabling capture.
fn second_instrument_panic_reason(message: &str) -> &'static str {
    // assert_eq! puts the actual operand on the left. Otherwise use only
    // the final Result::expect/unwrap error operand. Never scan expected
    // operands, embedded JSON or arbitrary free text for a reason.
    let actual = if let Some(left) = message
        .lines()
        .find_map(|line| line.trim().strip_prefix("left: "))
    {
        left
    } else {
        message.rsplit_once(": ").map_or("", |(_, value)| value)
    };
    if actual == "Elapsed(())" {
        return "ELAPSED";
    }
    let code = actual
        .strip_prefix("Invalid(")
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or(actual);
    let Some(code) = code
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return "UNCLASSIFIED";
    };
    const KNOWN: &[&str] = &[
        "ENTRY_FEE_SOURCE_STALE",
        "ENTRY_FEE_EXCHANGE_TIME_STALE",
        "PRICE_FRESHNESS_DEADLINE",
        "ACCOUNT_EVIDENCE_EXPIRED_DURING_PLAN",
        "COMMAND_EXPIRED",
        "ENTRY_REFERENCE_SOURCE_STALE",
        "ENTRY_CENSUS_SOURCE_DEADLINE",
        "ENTRY_BASELINE_CAPTURE_PENDING",
        "ENTRY_OPENING_LIVE_CENSUS_INCOMPLETE",
        "FINANCE_CAMPAIGN_IDENTITY_UNAVAILABLE",
        "COHORT_ACCOUNT_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_INCOMPLETE",
        "COHORT_EVIDENCE_STALE",
        "COHORT_EVIDENCE_INCOMPLETE",
        "COHORT_ALGO_SOURCE_STALE",
        "COHORT_SOURCE_GENERATION_UNVERIFIED",
        "COHORT_SOURCE_GENERATION_CHANGED",
        "COMPLETE_ACCOUNT_CENSUS_UNPROVEN",
        "UNIFIED_FINANCE_QUEUE_DEADLINE",
        "UNIFIED_FINANCE_QUEUE_FULL",
        "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY",
        "ACCOUNT_API_UNAVAILABLE",
        "ACCOUNT_STORAGE_UNAVAILABLE",
        "ACCOUNT_SOURCE_DEADLINE_EXCEEDED",
        "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE",
        "FINANCIAL_COVERAGE_INCOMPLETE",
        "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "INSTRUMENT_NOT_ALLOWED",
        "QUANTITY_NOT_ON_VENUE_LOT",
        "ENTRY_BUDGET_BELOW_VENUE_MINIMUM",
    ];
    KNOWN
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or("UNCLASSIFIED")
}

fn install_second_instrument_panic_observation() {
    if std::env::var_os("OKX_NATIVE_ACCEPTANCE_RUN_ID").is_none() {
        return;
    }
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            if let Some(test) = thread.name()
                && test.starts_with("accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_")
                && let Some(location) = info.location()
            {
                let path = location.file().replace('\\', "/");
                let file = match path.as_str() {
                    "crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs" =>
                        Some("crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs"),
                    "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs" =>
                        Some("crates/okx-trading-engine/src/accounts_native_filled_fixture.rs"),
                    "crates/okx-trading-engine/src/accounts_native_trade_fixture.rs" =>
                        Some("crates/okx-trading-engine/src/accounts_native_trade_fixture.rs"),
                    _ => None,
                };
                if let Some(file) = file {
                    use std::io::Write;
                    // Direct stderr bypasses libtest's thread-local capture.
                    // Never emit original payloads, runtime IDs or paths.
                    let message = info.payload().downcast_ref::<String>().map(String::as_str)
                        .or_else(|| info.payload().downcast_ref::<&str>().copied())
                        .unwrap_or("");
                    let reason = second_instrument_panic_reason(message);
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "OKX_NATIVE_WITNESS_PANIC_V1 test={test} file={file} line={} column={} reason={reason}",
                        location.line(), location.column()
                    );
                }
            }
            previous(info);
        }));
    });
}

async fn verify_contract(spec: ContractFixture) {
    install_second_instrument_panic_observation();
    let mut fixture = fixture().await;
    let (stop, market_task, socket, public, reference_http) =
        opened_contract_market(&mut fixture, spec, 1, "0.05", "0.10").await;

    // The same supported product is still forbidden unless this account's
    // actual governance explicitly permits its different instrument ID.
    let no_permission = request(spec, "second_spec_permission_001", "0.10");
    refused(spec, &fixture, &no_permission, "INSTRUMENT_NOT_ALLOWED").await;
    fixture.authority.state.revision += 1;
    fixture.authority.state.accounts[0].policy_revision = fixture.authority.state.revision;
    fixture.authority.state.accounts[0]
        .limits
        .allowed_instruments
        .push(spec.instrument.into());
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();

    *fixture.market_boundary.market_quote.lock().unwrap() = Some(ExecuteMarketQuote {
        instrument: spec.instrument,
        index: spec.index,
        ask: spec.ask,
        bid: spec.bid,
    });
    *fixture.market_boundary.market.lock().unwrap() = Some((socket.clone(), public.clone()));
    // Two named negative planning quotes. The positive Execute uses the
    // independently delivered market stream, not inventory-triggered
    // freshness that expires when account reads or scheduling take longer.
    fixture
        .market_boundary
        .market_updates_expected
        .store(2, Ordering::SeqCst);
    for (key, size, reason) in [
        (
            "second_spec_off_grid_002",
            "0.11",
            "QUANTITY_NOT_ON_VENUE_LOT",
        ),
        (
            "second_spec_subminimum_003",
            "0.05",
            "ENTRY_BUDGET_BELOW_VENUE_MINIMUM",
        ),
    ] {
        fixture
            .market_boundary
            .publish_market_observation(deadline())
            .await;
        fee(spec, &fixture.feed);
        refused(spec, &fixture, &request(spec, key, size), reason).await;
    }

    // The strictly verified exchange clock must be fresh when Execute actually
    // requests it, after the independent planning/source observations complete.
    fixture.feed.expect_current_public_clock();
    fee(spec, &fixture.feed); // plan
    leverage(spec, &fixture.feed); // plan
    leverage(spec, &fixture.feed); // original entry quote
    fee(spec, &fixture.feed); // original entry quote
    fee(spec, &fixture.feed); // post-HELD quote
    leverage(spec, &fixture.feed); // post-HELD quote
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":spec.instrument,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":spec.direction.entry(),"posSide":spec.direction.position(),
            "ordType":spec.direction.entry_type(),"sz":"0.1","px":spec.ask,
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":spec.stop,
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":"native-second-spec-open-001",
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let positive = request(spec, "second_spec_permitted_004", "0.10");
    let (market_stop, market_source) = fixture.market_boundary.start_independent_market().await;
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &positive, Some(&fixture.authority))
        .await;
    fixture
        .market_boundary
        .stop_independent_market(market_stop, market_source)
        .await;
    let result = result.expect("public Execute must authorize its actual permitted contract spec");
    assert_eq!(
        fixture
            .market_boundary
            .independent_inventory_scans
            .load(Ordering::SeqCst),
        2
    );
    fixture
        .expect_trade_reason(&result, "EXCHANGE_POST_OUTCOME_UNKNOWN")
        .await;
    let intent = fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::Reference(
                result["intent_id"].as_str().unwrap().into(),
            ),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(intent.instrument_id, spec.instrument);
    assert_eq!(intent.state, okx_trade_execution::IntentState::Unknown);
    assert_eq!(intent.plan.position_side, spec.direction.position());
    assert_eq!(intent.plan.side, spec.direction.entry());
    assert_eq!(intent.plan.contract_value, decimal(spec.contract_value));
    assert_eq!(intent.plan.quantity, Decimal::new(1, 1));
    assert_eq!(intent.plan.limit_price, decimal(spec.ask));
    assert_eq!(intent.plan.stop_price, Some(decimal(spec.stop)));
    assert_eq!(intent.plan.planned_loss_usd, decimal(spec.risk));
    let (quote, admission) = fixture
        .owner
        .entry_cost_evidence(
            deadline(),
            fixture.config.account_key.wire(),
            intent.intent_id.clone(),
        )
        .await
        .unwrap();
    let quote = quote.unwrap();
    // Independent expected amounts for each contract, not derived from
    // the returned plan or fee receipt.
    assert_eq!(quote.notional_usdt, decimal(spec.notional));
    assert_eq!(quote.fee_usdt, decimal(spec.fee));
    assert_eq!(quote.total_usd, decimal(spec.total));
    assert_eq!(admission.unwrap().entry_upper_usd, decimal(spec.total));
    let reserved = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(reserved.reserved_entry_usd, spec.total);
    assert_eq!(reserved.remaining_entry_usd, spec.remaining);
    assert_eq!(reserved.reserved_loss_usd, spec.risk);
    assert_eq!(reserved.consumed_entry_usd, "0");
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    // The original Create reached the venue, but its response was lost.
    // Retry the same public request, then read the same intent by reference.
    // Neither operation may create a second order or reserve new money.
    for _ in 0..2 {
        let at = jiff::Timestamp::now().as_millisecond().to_string();
        fixture.feed.expect_get(RecordedGet {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            required_query: vec![("instId".into(), spec.instrument.into())],
            raw_response: envelope(json!([{"instId":spec.instrument,
                "ordId":"native-second-spec-open-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":spec.direction.entry(),"posSide":spec.direction.position(),
                "tdMode":"cross","ordType":spec.direction.entry_type(),"px":spec.ask,"sz":"0.1",
                "accFillSz":"0","avgPx":"","state":"live","cTime":at,"uTime":at}])),
        });
    }
    let replay = fixture
        .trade
        .trade(&fixture.config.alias, &positive, Some(&fixture.authority))
        .await
        .expect("same-key Execute must recover the original order");
    assert_eq!(replay["data"]["intent"]["intent_id"], intent.intent_id);
    let status = fixture
        .trade
        .trade(
            &fixture.config.alias,
            &TradeRequest::Status {
                reference: intent.intent_id.clone(),
            },
            None,
        )
        .await
        .expect("Status must observe the original recovered order");
    assert_eq!(status["data"]["intent"]["intent_id"], intent.intent_id);
    assert_eq!(status["data"]["intent"]["state"], "ACKNOWLEDGED");
    assert_eq!(
        status["data"]["intent"]["exchange_order_id"],
        "native-second-spec-open-001"
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);
    // Record the next external fill event before the independent owner
    // readback, not in the same instant as its following position snapshot.
    let opened_at = super::filled_fixture::recorded_fill_before_snapshot(spec.instrument);
    let recovered = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(recovered.reserved_entry_usd, spec.total);
    assert_eq!(recovered.reserved_loss_usd, spec.risk);
    assert_eq!(recovered.consumed_entry_usd, "0");
    assert!(fixture.market_boundary.updates.load(Ordering::SeqCst) >= 3);
    if spec.expiry.is_some() || spec.direction == LifecycleSide::Short {
        use super::filled_fixture::{
            capture, cleanup_for_side, close_market_for_instrument, history_for_side,
            order_for_side, protection_for_side, snapshot_for_side,
        };
        let account = fixture._account.clone();
        let _capture = account.recorded_capture_gate.write().await;
        *fixture.market_boundary.market.lock().unwrap() = None;
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.9995",
            "0.1",
            spec.direction,
        );
        history_for_side(
            &fixture.feed,
            spec.instrument,
            Some((
                "native-second-spec-open-001",
                "native-distinct-open-fill",
                spec.direction.entry(),
                opened_at,
            )),
            spec.direction,
        );
        capture(&fixture).await;
        let lots = fixture
            .owner
            .active_lots(
                fixture.config.account_key.wire(),
                spec.instrument.into(),
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(lots.len(), 1);
        assert_eq!(
            lots[0].intent_id.as_deref(),
            Some(intent.intent_id.as_str())
        );
        assert_eq!(lots[0].remaining_qty, Decimal::new(1, 1));
        assert_eq!(lots[0].cost, decimal(spec.ask));
        let stop_client = format!("s{}", &intent.client_order_id[..31]);
        order_for_side(
            &fixture.feed,
            spec.instrument,
            "native-second-spec-open-001",
            spec.direction.entry(),
            opened_at,
            spec.direction,
        );
        protection_for_side(&fixture.feed, spec.instrument, &stop_client, spec.direction);
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.9995",
            "0.1",
            spec.direction,
        );
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.9995",
            "0.1",
            spec.direction,
        );
        history_for_side(&fixture.feed, spec.instrument, None, spec.direction);
        let filled = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: intent.intent_id.clone(),
                },
                None,
            )
            .await
            .expect("distinct contract fill and independently observed protection");
        assert_eq!(filled["data"]["intent"]["state"], "FILLED", "{filled}");
        assert_eq!(
            filled["data"]["protection"]["algo_id"],
            super::filled_fixture::STOP,
            "{filled}"
        );
        assert_eq!(
            filled["data"]["entry_fill_evidence"]["state"],
            "verified_native_fill_and_bill_fee_sources",
            "{filled}"
        );
        assert_eq!(
            filled["data"]["incremental_entry_settlement"]["state"], "verified_or_no_change",
            "{filled}"
        );
        assert_eq!(
            filled["data"]["central_release"]["reason_code"], "INTENT_EXPOSURE_REMAINS",
            "{filled}"
        );
        let spent = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(spent.consumed_entry_usd, spec.total);
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 1);

        // Equal execution prices isolate the two independently billed fees.
        close_market_for_instrument(
            &socket,
            &public,
            fixture.market_boundary.updates.load(Ordering::SeqCst),
            spec.instrument,
        )
        .await;
        fixture.feed.expect_current_public_clock();
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.9995",
            "0.1",
            spec.direction,
        );
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.9995",
            "0.1",
            spec.direction,
        );
        fixture.feed.expect_post(RecordedPost {
            access_key: "fixture-executor-a".into(),
            path: "/api/v5/trade/order".into(),
            expected_body: json!({"instId":spec.instrument,"tdMode":"cross",
                "clOrdId":"__REQUEST_CL_ORD_ID__","side":spec.direction.exit(),"posSide":spec.direction.position(),
                "ordType":"ioc","sz":"0.1","px":spec.direction.exit_price()}),
            raw_response: envelope(json!([{"ordId":"native-distinct-close-001",
                "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
        });
        fixture.feed.arm_lost_next_create_ack();
        let close_request = TradeRequest::Close {
            idempotency_key: "native_distinct_close_001".into(),
            reference: intent.intent_id.clone(),
            expires_in_ms: 10_000,
        };
        let close = fixture
            .trade
            .trade(&fixture.config.alias, &close_request, None)
            .await
            .expect("common public Close of owned distinct contract lot");
        assert_eq!(
            close["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
            "{close}"
        );
        let close_id = close["intent_id"].as_str().unwrap();
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);

        let closed_at = super::filled_fixture::recorded_fill_before_snapshot(spec.instrument);
        let original_close = fixture
            .owner
            .lookup_intent(
                fixture.config.account_key.wire(),
                okx_trade_execution::TradeIntentLookup::Reference(close_id.into()),
                deadline(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            original_close.state,
            okx_trade_execution::IntentState::Unknown
        );
        // A lost Create ACK does not prove the durable venue order ID.
        // Public Close replay first verifies that identity, then captures
        // the independently signed reducing fill and bill in its normal turn.
        order_for_side(
            &fixture.feed,
            spec.instrument,
            "native-distinct-close-001",
            spec.direction.exit(),
            closed_at,
            spec.direction,
        );
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.999",
            "0",
            spec.direction,
        );
        snapshot_for_side(
            &fixture.feed,
            spec.instrument,
            "99.999",
            "0",
            spec.direction,
        );
        history_for_side(
            &fixture.feed,
            spec.instrument,
            Some((
                "native-distinct-close-001",
                "native-distinct-close-fill",
                spec.direction.exit(),
                closed_at,
            )),
            spec.direction,
        );
        let closed = fixture
            .trade
            .trade(&fixture.config.alias, &close_request, None)
            .await
            .expect("recover original filled distinct contract Close");
        assert_eq!(closed["data"]["intent"]["intent_id"], close_id, "{closed}");
        assert_eq!(closed["data"]["intent"]["state"], "FILLED", "{closed}");
        assert_eq!(
            closed["data"]["central_release"]["state"], "verified",
            "{closed}"
        );
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);

        cleanup_for_side(&fixture.feed, &stop_client, spec.instrument, spec.direction);
        order_for_side(
            &fixture.feed,
            spec.instrument,
            "native-second-spec-open-001",
            spec.direction.entry(),
            opened_at,
            spec.direction,
        );
        // Original entry Status, pre-cancel, post-cancel, finance, final census.
        for _ in 0..5 {
            snapshot_for_side(
                &fixture.feed,
                spec.instrument,
                "99.999",
                "0",
                spec.direction,
            );
        }
        history_for_side(&fixture.feed, spec.instrument, None, spec.direction);
        let released = fixture
            .trade
            .trade(
                &fixture.config.alias,
                &TradeRequest::Status {
                    reference: intent.intent_id.clone(),
                },
                None,
            )
            .await
            .expect("original distinct contract entry protection cleanup and release");
        assert_eq!(
            released["data"]["central_release"]["state"], "verified",
            "{released}"
        );
        assert_eq!(released["data"]["financial_complete"], true, "{released}");
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 3);
        assert!(
            fixture
                .owner
                .active_lots(
                    fixture.config.account_key.wire(),
                    spec.instrument.into(),
                    deadline(),
                )
                .await
                .unwrap()
                .is_empty()
        );
        let final_summary = fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap();
        assert_eq!(final_summary.consumed_entry_usd, spec.total);
        assert_eq!(final_summary.reserved_entry_usd, "0");
        assert_eq!(final_summary.reserved_loss_usd, "0");
        let account = fixture
            .owner
            .stopped_account_summary(fixture.campaign.clone(), fixture.config.account_key.wire())
            .await
            .unwrap();
        assert_eq!(account.active_reservations, 0);
        let financial = fixture
            .owner
            .account_diagnostic_snapshot(deadline(), fixture.config.account_key.wire(), None)
            .await
            .unwrap();
        assert_eq!(financial.nav_coverage.as_deref(), Some("COMPLETE"));
        assert_eq!(financial.financial.daily_loss_usd, Decimal::new(1, 3));
        assert_eq!(financial.stop_count, 0);
    }
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    reference_http.assert_consumed(2);
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    fixture.finish().await;
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}

fn decimal(value: &str) -> Decimal {
    Decimal::from_str_exact(value).unwrap()
}

fn request(spec: ContractFixture, key: &str, size: &str) -> TradeRequest {
    let request = serde_json::from_value(json!({
        "action":"execute","idempotency_key":key,"operation":"open","strategy_instance":"manual",
        "instrument":spec.instrument,"side":spec.direction.position(),"sizing":{"contracts":size},
        "order":{"type":spec.direction.entry_type(),"limit_price":spec.ask,"max_entry_usd":"10","max_slippage_bps":0},
        "protection":{"stop_price":spec.stop},"expires_in_ms":10000
    }))
    .unwrap();
    assert!(TradeRequest::valid(&request));
    request
}

async fn refused(
    spec: ContractFixture,
    fixture: &NativeFixture,
    request: &TradeRequest,
    reason: &str,
) {
    let before = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    let posts = fixture.feed.outbound_posts.lock().unwrap().clone();
    let result = fixture
        .trade
        .trade(&fixture.config.alias, request, Some(&fixture.authority))
        .await;
    assert_eq!(result.unwrap_err(), reason);
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        before
    );
    assert_eq!(*fixture.feed.outbound_posts.lock().unwrap(), posts);
    let TradeRequest::Execute {
        idempotency_key, ..
    } = request
    else {
        unreachable!()
    };
    assert!(
        fixture
            .owner
            .lookup_intent(
                fixture.config.account_key.wire(),
                okx_trade_execution::TradeIntentLookup::IdempotencyKey(idempotency_key.clone()),
                deadline()
            )
            .await
            .unwrap()
            .is_none(),
        "precision/permission refusal must precede intent preparation"
    );
    assert!(
        fixture
            .owner
            .active_lots(
                fixture.config.account_key.wire(),
                spec.instrument.into(),
                deadline()
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
}

fn fee(spec: ContractFixture, feed: &RecordedAccountHttp) {
    feed.expect_get(RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/trade-fee".into(),
        required_query: vec![
            ("instType".into(), spec.product.into()),
            ("instFamily".into(), spec.index.into()),
        ],
        raw_response: envelope(json!([{"instType":spec.product,"level":"Lv1",
            "ts":"__CONTRACT_FEE_TS_AT_DELIVERY__",
            "feeGroup":[{"groupId":"4","maker":"0.0005","taker":"0.0005"}]}])),
    });
}
fn leverage(spec: ContractFixture, feed: &RecordedAccountHttp) {
    feed.expect_get(RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/leverage-info".into(),
        required_query: vec![
            ("instId".into(), spec.instrument.into()),
            ("mgnMode".into(), "cross".into()),
        ],
        raw_response: envelope(json!([
            {"instId":spec.instrument,"mgnMode":"cross","posSide":"long","lever":"2"},
            {"instId":spec.instrument,"mgnMode":"cross","posSide":"short","lever":"2"}])),
    });
}

pub(super) struct SecondReferenceHttp {
    pages: Mutex<std::collections::VecDeque<(&'static str, Vec<u8>)>>,
    reads: AtomicUsize,
}
impl SecondReferenceHttp {
    pub(super) fn assert_consumed(&self, reads: usize) {
        assert_eq!(self.reads.load(Ordering::SeqCst), reads);
        assert!(self.pages.lock().unwrap().is_empty());
    }
}

impl HttpTransport for SecondReferenceHttp {
    fn send(&self, request: HttpRequest, _deadline: Instant) -> HttpSend<'_> {
        Box::pin(async move {
            assert_eq!(request.method(), "GET");
            assert_eq!(request.url().path(), "/api/v5/public/instruments");
            assert!(request.headers().get("OK-ACCESS-KEY").is_none());
            let (partition, body) = self
                .pages
                .lock()
                .unwrap()
                .pop_front()
                .expect("two original complete spec scopes only");
            assert_eq!(
                request.url().query_pairs().collect::<Vec<_>>(),
                vec![("instType".into(), partition.into())]
            );
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(okx_api::RawHttpResponse {
                status: okx_api::HttpStatusCode::OK,
                headers: Default::default(),
                body,
            })
        })
    }
}

async fn second_market(
    spec: ContractFixture,
    reference_reads: usize,
    lot: &str,
    minimum: &str,
) -> (
    okx_market_runtime::PublicWsCoordinator,
    okx_market_runtime::PublicWsHandle,
    Arc<RecordedWsConnector>,
    Arc<SecondReferenceHttp>,
) {
    let mut instrument = json!({"instType":spec.product,"instId":spec.instrument,"instFamily":spec.index,"uly":spec.index,
        "state":"live","ruleType":"normal","settleCcy":"USDT","tickSz":spec.tick,
        "lotSz":lot,"minSz":minimum,"maxLmtSz":"1000","maxMktSz":"1000",
        "ctType":"linear","ctVal":spec.contract_value,"ctValCcy":spec.base,"groupId":"4","lever":"20"});
    if let Some(expiry) = spec.expiry {
        instrument["expTime"] = json!(expiry.to_string());
    }
    let (swap, futures) = if spec.expiry.is_some() {
        (json!([]), json!([instrument]))
    } else {
        (json!([instrument]), json!([]))
    };
    let http = Arc::new(SecondReferenceHttp {
        pages: Mutex::new(
            (0..reference_reads)
                .flat_map(|_| {
                    [
                        ("SWAP", envelope(swap.clone())),
                        ("FUTURES", envelope(futures.clone())),
                    ]
                })
                .collect(),
        ),
        reads: AtomicUsize::new(0),
    });
    let environment = OkxEnvironment::new(okx_api::Region::Global, false);
    let rate = RateBudget::new();
    let client =
        okx_api::OkxPublicClient::with_http_transport(environment, rate.clone(), http.clone())
            .unwrap();
    let source_floor = jiff::Timestamp::now().to_string();
    let rows = okx_api::PublicDataApi::new(client.clone())
        .derivative_instruments()
        .await
        .unwrap();
    let reference = okx_observation::ReferenceRegistry::from_public(source_floor, rows).unwrap();
    let socket = Arc::new(RecordedWsConnector::default());
    let at = jiff::Timestamp::now().as_millisecond();
    for (argument, data) in [
        (json!({"channel":"instruments","instType":"SWAP"}), None),
        (json!({"channel":"instruments","instType":"FUTURES"}), None),
        (
            json!({"channel":"tickers","instId":spec.instrument}),
            Some(json!({"instType":spec.product,"instId":spec.instrument,
            "last":spec.ask,"lastSz":"1","askPx":spec.ask,"askSz":"10","bidPx":spec.bid,"bidSz":"10","ts":at.to_string()})),
        ),
        (
            json!({"channel":"mark-price","instId":spec.instrument}),
            Some(
                json!({"instType":spec.product,"instId":spec.instrument,"markPx":spec.ask,"ts":at.to_string()}),
            ),
        ),
        (
            json!({"channel":"index-tickers","instId":spec.index}),
            Some(json!({"instId":spec.index,"idxPx":spec.ask,"ts":at.to_string()})),
        ),
        (
            json!({"channel":"funding-rate","instId":spec.instrument}),
            Some(
                json!({"instType":spec.product,"instId":spec.instrument,"fundingRate":"0.0001",
            "fundingTime":at.to_string(),"nextFundingTime":(at+28_800_000).to_string(),"ts":at.to_string()}),
            ),
        ),
        (
            json!({"channel":"open-interest","instId":spec.instrument}),
            Some(
                json!({"instType":spec.product,"instId":spec.instrument,"oi":"1000","oiCcy":"1000000","oiUsd":"40050","ts":at.to_string()}),
            ),
        ),
        (
            json!({"channel":"books","instId":spec.instrument}),
            Some(json!({"asks":[[spec.ask,"10","0","1"]],
            "bids":[[spec.bid,"10","0","1"]],"seqId":10,"prevSeqId":-1,"ts":at.to_string()})),
        ),
    ] {
        if spec.expiry.is_some() && argument["channel"] == "funding-rate" {
            continue;
        }
        let ack = json!({"event":"subscribe","arg":argument,"connId":"native-second-spec-market"})
            .to_string();
        let mut frames = vec![];
        if let Some(data) = data {
            let mut frame = json!({"arg":argument,"data":[data]});
            if argument["channel"] == "books" {
                frame["action"] = "snapshot".into();
            }
            frames.push(frame.to_string());
        }
        if argument["channel"] == "books" {
            frames.push(ack);
        } else {
            frames.insert(0, ack);
        }
        socket.expect_public_subscription(argument, frames);
    }
    let (coordinator, handle) =
        okx_market_runtime::PublicWsCoordinator::new_with_connector_and_public_client(
            environment,
            reference,
            rate,
            socket.clone(),
            client,
        );
    (coordinator, handle, socket, http)
}
