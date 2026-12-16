//! Finite raw venue inputs and fresh Native composition; no alternate ledger.
use super::*;

// Raw market observations use a finite transcript or a scoped independent
// source cadence. Both pass through the original WS parser and freshness gate.
pub(super) struct ExecuteMarketBoundary {
    pub(crate) feed: Arc<RecordedAccountHttp>,
    pub(super) market:
        Mutex<Option<(Arc<RecordedWsConnector>, okx_market_runtime::PublicWsHandle)>>,
    pub(super) market_quote: Mutex<Option<ExecuteMarketQuote>>,
    pub(super) updates: AtomicUsize,
    pub(super) independent_inventory_scans: AtomicUsize,
    independent_market: std::sync::atomic::AtomicBool,
    // Hold one real planner before intent preparation. Other public callers
    // must return their actual no-send result, not consume spare HTTP pages.
    pub(super) planning_fee_gate: Mutex<Option<Arc<PlanningFeeGate>>>,
    pub(super) planning_fee_gate_actor: Mutex<Option<String>>,
    pub(super) planning_fee_skip: AtomicUsize,
    pub(super) market_updates_expected: AtomicUsize,
    market_delivery: tokio::sync::Mutex<()>,
    // A single corrupt raw ACK must reach the production identity verifier,
    // rather than becoming a transcript-guard transport error first.
    pub(super) foreign_create_ack: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Copy)]
pub(super) struct ExecuteMarketQuote {
    pub(super) instrument: &'static str,
    pub(super) index: &'static str,
    pub(super) ask: &'static str,
    pub(super) bid: &'static str,
}

#[derive(Default)]
pub(super) struct PlanningFeeGate {
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
}
impl ExecuteMarketBoundary {
    /// A named external market event shares the same ordered books sequence
    /// as inventory-triggered events. This changes only raw venue delivery.
    pub(super) async fn publish_market_observation(&self, deadline: Instant) {
        let _delivery = self.market_delivery.lock().await;
        self.publish_market_observation_locked(deadline).await;
    }

    /// Scoped raw venue stream, independent of signed account HTTP. The
    /// bounded source cadence is not a trading delay or a freshness override.
    pub(super) async fn start_independent_market(
        self: &Arc<Self>,
    ) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
        assert!(!self.independent_market.swap(true, Ordering::SeqCst));
        self.independent_inventory_scans.store(0, Ordering::SeqCst);
        self.market_updates_expected
            .store(self.updates.load(Ordering::SeqCst) + 128, Ordering::SeqCst);
        self.publish_market_observation(Instant::now() + Duration::from_secs(3))
            .await;
        let source = self.clone();
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let cadence = Duration::from_millis(500);
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + cadence, cadence);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break,
                    _ = tick.tick() => {
                        source.publish_market_observation(Instant::now() + Duration::from_secs(3)).await;
                    }
                }
            }
        });
        (stop, task)
    }

    pub(super) async fn stop_independent_market(
        &self,
        stop: watch::Sender<bool>,
        task: tokio::task::JoinHandle<()>,
    ) {
        let _ = stop.send(true);
        tokio::time::timeout(Duration::from_secs(4), task)
            .await
            .expect("independent recorded market shutdown")
            .expect("independent recorded market task");
        assert!(self.independent_market.swap(false, Ordering::SeqCst));
    }

    // Caller holds market_delivery, including across the inventory GET when
    // called by HttpTransport. Never acquire the same mutex recursively.
    async fn publish_market_observation_locked(&self, deadline: Instant) {
        let market = self.market.lock().unwrap().clone();
        let Some((socket, public)) = market else {
            return;
        };
        let index = self.updates.fetch_add(1, Ordering::SeqCst);
        assert!(
            index < self.market_updates_expected.load(Ordering::SeqCst),
            "only explicitly budgeted raw market observations are scripted"
        );
        let timestamp = jiff::Timestamp::now().as_millisecond();
        let quote = self
            .market_quote
            .lock()
            .unwrap()
            .unwrap_or(ExecuteMarketQuote {
                instrument: "BTC-USDT-SWAP",
                index: "BTC-USDT",
                ask: "1000",
                bid: "999.9",
            });
        let product = okx_trade_execution::finance::LinearUsdtContract::parse(quote.instrument)
            .expect("recorded market contract")
            .fill_partition();
        let mut parsed = public.subscribe_market_updates();
        socket.send_public_frame(
            json!({"arg":{"channel":"tickers","instId":quote.instrument},
            "data":[{"instType":product,"instId":quote.instrument,"last":quote.ask,"lastSz":"1",
            "askPx":quote.ask,"askSz":"10","bidPx":quote.bid,"bidSz":"10","ts":timestamp.to_string()}]})
            .to_string(),
        );
        socket.send_public_frame(json!({"arg":{"channel":"mark-price","instId":quote.instrument},
            "data":[{"instType":product,"instId":quote.instrument,"markPx":quote.ask,"ts":timestamp.to_string()}]}).to_string());
        socket.send_public_frame(
            json!({"arg":{"channel":"index-tickers","instId":quote.index},
            "data":[{"instId":quote.index,"idxPx":quote.ask,"ts":timestamp.to_string()}]})
            .to_string(),
        );
        socket.send_public_frame(
            json!({"arg":{"channel":"books","instId":quote.instrument},"action":"update",
            "data":[{"asks":[[quote.ask,"10","0","1"]],"bids":[[quote.bid,"10","0","1"]],
            "seqId":11+index,"prevSeqId":10+index,"ts":timestamp.to_string()}]})
            .to_string(),
        );
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
            loop {
                if public
                    .risk_fresh_snapshot(
                        quote.instrument,
                        jiff::Timestamp::now().as_millisecond() as u64,
                        2000,
                        180000,
                        jiff::Timestamp::now().to_string(),
                    )
                    .await
                    .is_ok_and(|snapshot| {
                        snapshot.order_book.seq_id == i64::try_from(11 + index).ok()
                    })
                {
                    break;
                }
                parsed
                    .changed()
                    .await
                    .expect("market task must remain running");
            }
        })
        .await
        .unwrap_or_else(|_| panic!("finite market observation not parsed: phase={index}"));
    }
}

impl HttpTransport for ExecuteMarketBoundary {
    fn send(&self, request: HttpRequest, deadline: Instant) -> HttpSend<'_> {
        Box::pin(async move {
            let actor_matches = self
                .planning_fee_gate_actor
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|actor| {
                    request
                        .headers()
                        .get("OK-ACCESS-KEY")
                        .and_then(|v| v.to_str().ok())
                        == Some(actor.as_str())
                });
            let skip = if actor_matches && request.url().path() == "/api/v5/account/trade-fee" {
                self.planning_fee_skip
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1))
                    .is_ok()
            } else {
                false
            };
            let planning_gate =
                if actor_matches && !skip && request.url().path() == "/api/v5/account/trade-fee" {
                    self.planning_fee_gate.lock().unwrap().take()
                } else {
                    None
                };
            if let Some(gate) = planning_gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            let last_inventory = request.url().path() == "/api/v5/trade/orders-algo-pending"
                && request
                    .url()
                    .query_pairs()
                    .any(|(k, v)| k == "instType" && v == "FUTURES")
                && request
                    .url()
                    .query_pairs()
                    .any(|(k, v)| k == "ordType" && v == "smart_iceberg");
            let create =
                request.method() == "POST" && request.url().path() == "/api/v5/trade/order";
            // Different accounts may complete inventory concurrently; raw
            // sequence frames still have one ordered physical delivery lane.
            let independent = self.independent_market.load(Ordering::SeqCst);
            let _delivery = if last_inventory && !independent {
                Some(self.market_delivery.lock().await)
            } else {
                None
            };
            let result = self.feed.send(request, deadline).await;
            // A real child process stops after the venue consumed Create,
            // before Execute can persist the transport outcome. Only this
            // precise test flag and original lost-ACK response arm the probe.
            if create
                && matches!(&result, Err(okx_api::OkxError::Response(reason))
                    if reason == "TRANSCRIPT_POST_ACK_LOST_AFTER_SEND")
            {
                let mode = std::env::var("OKX_NATIVE_CRASH_CHILD");
                let marker = {
                    let posts = self.feed.outbound_posts.lock().unwrap();
                    match mode.as_deref() {
                        Ok("POST_CREATE_PRE_RESULT") => {
                            assert_eq!(posts.len(), 1);
                            Some("OKX_NATIVE_OS_CRASH_POST_CREATE_PRE_RESULT")
                        }
                        Ok("AUTO_CLOSE_PRE_RESULT") if posts.len() == 2 => {
                            assert_eq!(posts[1].2["side"], "sell");
                            assert_eq!(posts[1].2["ordType"], "ioc");
                            assert_eq!(posts[1].2["sz"], "0.1");
                            Some("OKX_NATIVE_OS_CRASH_AUTO_CLOSE_PRE_RESULT")
                        }
                        _ => None,
                    }
                };
                if let Some(marker) = marker {
                    assert!(self.feed.lost_create_ack_was_consumed());
                    use std::io::Write;
                    println!("{marker}");
                    std::io::stdout().flush().unwrap();
                    std::future::pending::<()>().await;
                    unreachable!();
                }
            }
            let mut response = result?;
            if create && self.foreign_create_ack.swap(false, Ordering::SeqCst) {
                let mut raw: Value = serde_json::from_slice(&response.body).unwrap();
                raw["data"][0]["clOrdId"] = json!("foreign-client-order");
                response.body = serde_json::to_vec(&raw).unwrap();
            }
            if last_inventory {
                if independent {
                    self.independent_inventory_scans
                        .fetch_add(1, Ordering::SeqCst);
                } else {
                    self.publish_market_observation_locked(deadline).await;
                }
            }
            Ok(response)
        })
    }
}

pub(crate) fn envelope(data: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"code":"0","msg":"","data":data})).unwrap()
}

pub(crate) fn record_fee(feed: &RecordedAccountHttp, observed_at: &str) {
    record_contract_fee(feed, "BTC-USDT-SWAP", observed_at);
}

pub(super) fn record_contract_fee(feed: &RecordedAccountHttp, instrument: &str, observed_at: &str) {
    let contract = okx_trade_execution::finance::LinearUsdtContract::parse(instrument).unwrap();
    let product = contract.fill_partition();
    let family = format!("{}-USDT", contract.base_asset());
    feed.expect_get(RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/trade-fee".into(),
        required_query: vec![
            ("instType".into(), product.into()),
            ("instFamily".into(), family),
        ],
        raw_response: envelope(json!([{"instType":product,"level":"Lv1","ts":observed_at,
            "feeGroup":[{"groupId":"4","maker":"0.0005","taker":"0.0005"}]}])),
    });
}

pub(crate) fn record_leverage(feed: &RecordedAccountHttp) {
    record_contract_leverage(feed, "BTC-USDT-SWAP");
}

pub(super) fn record_contract_leverage(feed: &RecordedAccountHttp, instrument: &str) {
    feed.expect_get(RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/account/leverage-info".into(),
        required_query: vec![
            ("instId".into(), instrument.into()),
            ("mgnMode".into(), "cross".into()),
        ],
        raw_response: envelope(json!([
            {"instId":instrument,"mgnMode":"cross","posSide":"long","lever":"2"},
            {"instId":instrument,"mgnMode":"cross","posSide":"short","lever":"2"}])),
    });
}

/// Finite original venue bytes. Only production WS parsing publishes prices.
pub(super) fn raw_market() -> (
    okx_market_runtime::PublicWsCoordinator,
    okx_market_runtime::PublicWsHandle,
    Arc<RecordedWsConnector>,
) {
    raw_market_with_public_client(None)
}

pub(super) fn raw_market_with_public_client(
    client: Option<okx_api::OkxPublicClient>,
) -> (
    okx_market_runtime::PublicWsCoordinator,
    okx_market_runtime::PublicWsHandle,
    Arc<RecordedWsConnector>,
) {
    let socket = Arc::new(RecordedWsConnector::default());
    let timestamp = jiff::Timestamp::now().as_millisecond();
    let instrument = json!({"instType":"SWAP","instId":"BTC-USDT-SWAP",
        "instFamily":"BTC-USDT","uly":"BTC-USDT","state":"live","ruleType":"normal",
        "settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","minSz":"0.01",
        "maxLmtSz":"1000","maxMktSz":"1000","ctType":"linear","ctVal":"0.01",
        "ctValCcy":"BTC","groupId":"4","lever":"20"});
    let reference = okx_observation::ReferenceRegistry::from_public(
        jiff::Timestamp::now().to_string(),
        vec![serde_json::from_value(instrument).unwrap()],
    )
    .unwrap();
    for (argument, data) in [
        (json!({"channel":"instruments","instType":"SWAP"}), None),
        (json!({"channel":"instruments","instType":"FUTURES"}), None),
        (
            json!({"channel":"tickers","instId":"BTC-USDT-SWAP"}),
            Some(
                json!({"instType":"SWAP","instId":"BTC-USDT-SWAP","last":"1000","lastSz":"1",
                "askPx":"1000","askSz":"10","bidPx":"999.9","bidSz":"10","ts":timestamp.to_string()}),
            ),
        ),
        (
            json!({"channel":"mark-price","instId":"BTC-USDT-SWAP"}),
            Some(
                json!({"instType":"SWAP","instId":"BTC-USDT-SWAP","markPx":"1000","ts":timestamp.to_string()}),
            ),
        ),
        (
            json!({"channel":"index-tickers","instId":"BTC-USDT"}),
            Some(json!({"instId":"BTC-USDT","idxPx":"1000","ts":timestamp.to_string()})),
        ),
        (
            json!({"channel":"funding-rate","instId":"BTC-USDT-SWAP"}),
            Some(
                json!({"instType":"SWAP","instId":"BTC-USDT-SWAP","fundingRate":"0.0001",
                "fundingTime":timestamp.to_string(),"nextFundingTime":(timestamp+28_800_000).to_string(),"ts":timestamp.to_string()}),
            ),
        ),
        (
            json!({"channel":"open-interest","instId":"BTC-USDT-SWAP"}),
            Some(
                json!({"instType":"SWAP","instId":"BTC-USDT-SWAP","oi":"1000","oiCcy":"10","oiUsd":"10000","ts":timestamp.to_string()}),
            ),
        ),
        (
            json!({"channel":"books","instId":"BTC-USDT-SWAP"}),
            Some(
                json!({"asks":[["1000","10","0","1"]],"bids":[["999.9","10","0","1"]],
                "seqId":10,"prevSeqId":-1,"ts":timestamp.to_string()}),
            ),
        ),
    ] {
        let ack = json!({"event":"subscribe","arg":argument,"connId":"native-recorded-market"})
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
    let environment = OkxEnvironment::new(okx_api::Region::Global, false);
    let (coordinator, handle) = if let Some(client) = client {
        okx_market_runtime::PublicWsCoordinator::new_with_connector_and_public_client(
            environment,
            reference,
            client.rate_budget(),
            socket.clone(),
            client,
        )
    } else {
        let rate = RateBudget::new();
        let offline = okx_api::OkxPublicClient::with_http_transport(
            environment,
            rate.clone(),
            Arc::new(RecordedAccountHttp::default()),
        )
        .expect("isolated raw market HTTP boundary");
        okx_market_runtime::PublicWsCoordinator::new_with_connector_and_public_client(
            environment,
            reference,
            rate,
            socket.clone(),
            offline,
        )
    };
    (coordinator, handle, socket)
}

pub(crate) struct NativeFixture {
    pub(crate) root: PathBuf,
    pub(crate) registry: Arc<AccountRuntimeRegistry>,
    pub(crate) owner: UnifiedFinanceHandle,
    pub(crate) _account: Arc<AccountResources>,
    pub(crate) config: VerifiedAccountConfig,
    pub(crate) feed: Arc<RecordedAccountHttp>,
    pub(super) market_boundary: Arc<ExecuteMarketBoundary>,
    pub(super) _market: okx_market_runtime::PublicWsCoordinator,
    pub(crate) trade: Arc<TradeService>,
    pub(crate) authority: CentralGovernanceSnapshot,
    pub(crate) campaign: String,
}

// Test setup can reuse an already completed production capture, never an
// identity-only observation, unfinished page, old generation or stale cutoff.
fn fixture_frontier_fresh(
    cursors: &okx_trade_execution::AccountSourceCursors,
    generation: u64,
    now: i64,
) -> bool {
    generation > 0
        && cursors.completed_through_ms().is_some_and(|through| {
            crate::config::evidence_fresh(through, now, crate::config::ACCOUNT_MAX_AGE_MS)
        })
        && [
            cursors.spot.as_ref(),
            cursors.margin.as_ref(),
            cursors.swap.as_ref(),
            cursors.futures.as_ref(),
            cursors.options.as_ref(),
            cursors.bills.as_ref(),
        ]
        .into_iter()
        .all(|cursor| cursor.is_some_and(|c| u64::try_from(c.generation).ok() == Some(generation)))
}

pub(crate) async fn fixture() -> NativeFixture {
    fixture_for_accounts(&["a"]).await
}

/// Connect the entire desired roster before strict policy application. This
/// exercises the same source/bootstrap path for every account, not SQL seeds.
pub(super) async fn fixture_for_accounts(labels: &[&str]) -> NativeFixture {
    fixture_for_product(labels, false, None).await
}

pub(super) async fn cash_fixture() -> NativeFixture {
    fixture_for_product(&["a"], true, None).await
}

pub(crate) async fn cash_fixture_with_external_algo() -> NativeFixture {
    fixture_for_product(
        &["a"],
        true,
        Some(json!({
            "instType":"SPOT","instId":"BTC-USDT","algoId":"foreign-cash-stop",
            "algoClOrdId":"external001","ordType":"conditional","state":"live"
        })),
    )
    .await
}

// The same signed cash-mode account and complete empty algo census
// are used on new installation and reconnect. Balances are independent
// event-scoped recorded inputs supplied by each scenario.
pub(super) fn record_cash_config_and_empty_inventory(feed: &RecordedAccountHttp) {
    let inventory = [
        "conditional",
        "oco",
        "trigger",
        "move_order_stop",
        "chase",
        "iceberg",
        "twap",
        "smart_iceberg",
    ]
    .into_iter()
    .map(|kind| RecordedGet {
        access_key: "fixture-observer-a".into(),
        path: "/api/v5/trade/orders-algo-pending".into(),
        required_query: vec![
            ("ordType".into(), kind.into()),
            ("limit".into(), "100".into()),
        ],
        raw_response: envelope(json!([])),
    })
    .collect();
    feed.expect_cash_account_algo_inventory(inventory);
    for (actor, permission) in [
        ("fixture-observer-a", "read_only"),
        ("fixture-executor-a", "read_only,trade"),
    ] {
        feed.expect_immutable_signed_phase(
            "cash-account-config",
            RecordedGet {
                access_key: actor.into(),
                path: "/api/v5/account/config".into(),
                required_query: vec![],
                raw_response: envelope(json!([{
                    "uid":"account-001","mainUid":"main-account",
                    "acctLv":"1","posMode":"net_mode","type":"1","perm":permission,
                    "autoLoan":false,"enableSpotBorrow":false,"feeType":"0","ip":"127.0.0.1"
                }])),
            },
        );
    }
}

// libtest buffers panic details until the whole child exits. A group
// watchdog can kill it after FAILED but before that buffered output.
// For native trade fixtures, preserve static panic coordinates
// immediately on the real libtest thread, without disabling capture.
fn native_witness_panic_reason(message: &str) -> &'static str {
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
        "NATIVE_RUNTIME_FINANCE_ROUTE_MISMATCH",
        "ENTRY_OPENING_COHORT_INVALID",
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

fn install_native_witness_panic_observation() {
    if std::env::var_os("OKX_NATIVE_ACCEPTANCE_RUN_ID").is_none() {
        return;
    }
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            if let Some(test) = thread.name()
                && test.starts_with("accounts::native_trade_contracts::")
                && let Some(location) = info.location()
            {
                let path = location.file().replace('\\', "/");
                const FILES: &[&str] = &[
                    "crates/okx-trading-engine/src/accounts_native_public_cohort_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_reserve_recovery_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_source_diagnostic_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_trade_fixture.rs",
                    "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_changed_source_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs",
                    "crates/okx-trading-engine/src/accounts_native_public_fairness_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_stale_diagnostic_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_execute_safety_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_observation_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_add_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_partial_protection_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_crash_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_multiaccount_contract_tests.rs",
                    "crates/okx-trading-engine/src/accounts_native_multiaccount_reserve_contract_tests.rs",
                ];
                let file = FILES.iter().copied().find(|file| *file == path);
                if let Some(file) = file {
                    use std::io::Write;
                    // Direct stderr bypasses libtest's thread-local capture.
                    // Never emit original payloads, runtime IDs or paths.
                    let message = info.payload().downcast_ref::<String>().map(String::as_str)
                        .or_else(|| info.payload().downcast_ref::<&str>().copied())
                        .unwrap_or("");
                    let reason = native_witness_panic_reason(message);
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

async fn fixture_for_product(
    labels: &[&str],
    cash: bool,
    external_cash_algo: Option<Value>,
) -> NativeFixture {
    install_native_witness_panic_observation();
    assert_eq!(labels.first(), Some(&"a"));
    assert_eq!(
        labels
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        labels.len()
    );
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let root = if matches!(
        std::env::var("OKX_NATIVE_CRASH_CHILD").as_deref(),
        Ok("POST_CREATE_PRE_RESULT" | "AUTO_CLOSE_PRE_RESULT" | "SPOT_STOP_TERMINAL_PRE_RELEASE")
    ) {
        let root = PathBuf::from(std::env::var_os("OKX_NATIVE_CRASH_ROOT").unwrap());
        assert!(root.is_absolute());
        assert_eq!(
            root.parent().unwrap().canonicalize().unwrap(),
            std::env::temp_dir().canonicalize().unwrap(),
            "crash fixture must be a direct child of the OS temp directory"
        );
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("okx-native-os-crash-")
        );
        assert!(
            matches!(std::fs::symlink_metadata(&root), Err(error)
            if error.kind() == std::io::ErrorKind::NotFound),
            "crash fixture must create a NEW installation"
        );
        root
    } else {
        std::env::temp_dir().join(format!(
            "okx-native-trade-{:032x}",
            u128::from_le_bytes(nonce)
        ))
    };
    let installation = "installation-native-trade";
    let campaign = format!("sha256:{}", "c".repeat(64));
    initialize_installation(&root, installation).unwrap();
    let initial_owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        okx_trade_execution::NewFinanceInstallation {
            installation_id: installation.into(),
            initialize_request_id: "initialize_native_trade_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    // Initialization already verified the schema and committed the receipt.
    // Do not close and reopen the same sole owner just to compose a fresh
    // trading fixture. The explicit cold-reopen and startup witnesses still
    // exercise physical close, lease release and open_native independently.
    let budget = RateBudget::new();
    let initial_closed = initial_owner.termination_signal();
    let (registry, owner) = AccountRuntimeRegistry::compose_native_catalog(
        &root,
        budget.clone(),
        &campaign,
        account_catalog_store::load(&root).unwrap(),
        initial_owner,
    )
    .await
    .unwrap();
    assert!(
        !*initial_closed.borrow(),
        "fresh fixture must retain its original initialized owner"
    );
    let registry = Arc::new(registry);
    let feed = Arc::new(RecordedAccountHttp::default());
    if cash {
        assert_eq!(labels, ["a"]);
        record_cash_config_and_empty_inventory(&feed);
        let at = jiff::Timestamp::now().as_millisecond().to_string();
        feed.expect_immutable_signed_phase(
            "cash-opening-balance",
            RecordedGet {
                access_key: "fixture-observer-a".into(),
                path: "/api/v5/account/balance".into(),
                required_query: vec![],
                raw_response: envelope(json!([{
                    "totalEq":"100","adjEq":"100","uTime":at,"details":[{
                        "ccy":"USDT","eq":"100","eqUsd":"100","cashBal":"100",
                        "availEq":"100","availBal":"100","frozenBal":"0","liab":"0","uTime":at
                    }]
                }])),
            },
        );
    }
    let market_boundary = Arc::new(ExecuteMarketBoundary {
        feed: feed.clone(),
        market: Mutex::new(None),
        market_quote: Mutex::new(None),
        updates: AtomicUsize::new(0),
        independent_inventory_scans: AtomicUsize::new(0),
        independent_market: std::sync::atomic::AtomicBool::new(false),
        planning_fee_gate: Mutex::new(None),
        planning_fee_gate_actor: Mutex::new(None),
        planning_fee_skip: AtomicUsize::new(0),
        market_updates_expected: AtomicUsize::new(2),
        market_delivery: tokio::sync::Mutex::new(()),
        foreign_create_ack: std::sync::atomic::AtomicBool::new(false),
    });
    let prepared = labels
        .iter()
        .map(|label| {
            prepared_with_socket(
                label,
                market_boundary.clone(),
                Arc::new(RecordedWsConnector::default()),
                budget.clone(),
            )
        })
        .collect::<Vec<_>>();
    let config = prepared[0].0.clone();
    let environment = OkxEnvironment::new(okx_api::Region::Global, false);
    let reference =
        okx_observation::ReferenceRegistry::from_public("native-admission", vec![]).unwrap();
    let (market, public_ws) = if cash {
        let client = okx_api::OkxPublicClient::with_http_transport(
            environment,
            budget.clone(),
            feed.clone(),
        )
        .unwrap();
        okx_market_runtime::PublicWsCoordinator::new_with_connector_and_public_client(
            environment,
            reference,
            budget,
            Arc::new(recorded_support::OfflineSocket),
            client,
        )
    } else {
        okx_market_runtime::PublicWsCoordinator::new_with_connector(
            environment,
            reference,
            budget,
            Arc::new(recorded_support::OfflineSocket),
        )
    };
    let backend = NativeFinanceRisk::from_owner(owner.clone());
    assert!(matches!(
        backend.resolved().await,
        Err("FINANCE_CAMPAIGN_POLICY_REQUIRED")
    ));
    let trade = Arc::new(TradeService::new(
        registry.clone(),
        public_ws,
        NativeRiskClient::local(backend.clone()),
    ));
    let mut authority: CentralGovernanceSnapshot = serde_json::from_value(serde_json::json!({
        "state":{"schema":"okx.governance/v3","revision":2,
            "installation_id":installation,"campaign_id":campaign,
            "campaign_loss_limit_usd":"10","campaign_entry_limit_usd":"10",
            "max_total_modelled_loss_usdt":"10",
            "accounts":[{"id":"account_a","label":"Recorded A","venue":"okx",
                "environment":"real","uid_fingerprint":config.account_key.verified_uid,
                "identity_verified":true,"enabled":true,"explicit_pause":false,
                "policy_revision":2,"account_key":config.account_key.wire(),"strategies":[],
                "limits":{"max_modelled_loss_usdt":"10","max_order_loss_usdt":"5","max_entry_usd":"10",
                    "max_notional_usdt":"1000","max_leverage":"5",
                    "max_daily_realized_loss_usdt":"10","max_drawdown_ratio":"0.5",
                    "allowed_instruments":["BTC-USDT-SWAP"]}}]},
        "issued_at_ms":jiff::Timestamp::now().as_millisecond(),"session_generation":1
    }))
    .unwrap();
    let account_policy = authority.state.accounts[0].clone();
    authority.state.accounts = prepared
        .iter()
        .zip(labels)
        .map(|((config, _), label)| {
            let mut policy = account_policy.clone();
            policy.id = format!("account_{label}");
            policy.label = format!("Recorded {label}");
            policy.account_key = config.account_key.wire();
            policy.uid_fingerprint = config.account_key.verified_uid.clone();
            if cash {
                policy.limits.allowed_instruments = vec!["BTC-USDT".into()];
            }
            policy
        })
        .collect();
    assert!(authority.valid());
    // Same callback used by authenticated PolicySnapshot delivery: first an
    // empty initial configuration, then the desired roster BEFORE connection.
    // Neither observation may create financial authority or tear down transport.
    let mut initial = authority.clone();
    initial.state.revision = 1;
    initial.state.accounts.clear();
    assert!(initial.valid());
    let mut wrong_installation = authority.clone();
    wrong_installation.state.installation_id = "foreign-installation".into();
    assert!(trade.update_governance(&wrong_installation).await.is_err());
    let mut demo = authority.clone();
    demo.state.accounts[0].environment =
        okx_ipc_contracts::account_governance::AccountEnvironment::Demo;
    demo.state.accounts[0].account_key = demo.state.accounts[0]
        .account_key
        .replace(":real:", ":demo:");
    assert!(demo.valid());
    assert!(trade.update_governance(&demo).await.is_err());
    trade.update_governance(&initial).await.unwrap();
    trade.update_governance(&authority).await.unwrap();
    assert_eq!(
        backend.campaign_id(),
        Err("FINANCE_CAMPAIGN_POLICY_REQUIRED"),
        "observed but uncommitted policy cannot bind identity"
    );
    assert!(
        owner
            .connected_account_keys(Instant::now() + Duration::from_secs(2))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        owner
            .configured_campaign(Instant::now() + Duration::from_secs(2))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        NativeFinanceRisk::from_owner(owner.clone())
            .apply_governance(&authority)
            .await
            .is_err(),
        "observed policy is not the strict financial application"
    );
    assert!(
        owner
            .verify_live_authority(Instant::now() + Duration::from_secs(2))
            .await
            .is_err()
    );
    assert!(feed.outbound_posts.lock().unwrap().is_empty());
    let mut connected = Vec::with_capacity(prepared.len());
    for (connected_config, clients) in prepared {
        registry
            .connect_prepared(connected_config.clone(), clients)
            .await
            .unwrap();
        let account = registry.resolve(&connected_config.alias).await.unwrap();
        connected.push((connected_config, account));
    }
    let mut capture_leases = Vec::with_capacity(connected.len());
    for (connected_config, account) in &connected {
        // Only production login, identity validation and capture publish readiness.
        // No fixture mutates verified_source_generation, SQL cursors or NAV.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !account.source_identity_ready().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=SOURCE_IDENTITY");
        // Finish the in-flight production source turn and keep subsequent
        // timer turns outside this explicit fixture setup boundary. Reuse
        // its completed proof only after reading the durable frontiers.
        let lease = tokio::time::timeout(
            Duration::from_secs(10),
            account.recorded_capture_gate.write(),
        )
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=SETUP_CAPTURE_BARRIER");
        capture_leases.push(lease);
        let mut frontier = account
            .execution
            .store
            .source_capture_state(Instant::now() + Duration::from_secs(3))
            .await
            .unwrap();
        let generation = account.private_ws.status().await.connection_generation;
        let now = jiff::Timestamp::now().as_millisecond();
        let completed_capture = {
            let health = account.source_capture_health.read().await;
            health.reason_code.is_none()
                && health.last_success_ms.is_some()
                && health.last_success_ms == health.last_attempt_ms
        };
        let fresh_snapshot = account
            .latest_snapshot
            .read()
            .await
            .as_ref()
            .is_some_and(|s| {
                s.source_received_at
                    .parse::<jiff::Timestamp>()
                    .is_ok_and(|at| {
                        crate::config::evidence_fresh(
                            at.as_millisecond(),
                            now,
                            crate::config::ACCOUNT_MAX_AGE_MS,
                        )
                    })
            });
        let reusable = completed_capture
            && fresh_snapshot
            && account.source_identity_ready().await
            && frontier.account_key == connected_config.account_key.wire()
            && fixture_frontier_fresh(&frontier.cursors, generation, now);
        // Identity publication can precede history/NAV completion. Only a
        // successful real capture plus fresh, same-generation SQL frontiers
        // can eliminate the redundant setup turn. Otherwise capture normally.
        if !reusable {
            crate::source_capture::capture_account_sources_measured(
                &account.observer,
                &account.private_ws,
                &account.execution,
            )
            .await
            .expect("original Native source capture must reach its original SQL owner");
            frontier = account
                .execution
                .store
                .source_capture_state(Instant::now() + Duration::from_secs(3))
                .await
                .unwrap();
        }
        eprintln!("NATIVE_FINANCE_SETUP_CAPTURE reused={reusable}");
        assert_eq!(frontier.account_key, connected_config.account_key.wire());
        assert!(account.source_identity_ready().await);
        assert!(fixture_frontier_fresh(
            &frontier.cursors,
            account.private_ws.status().await.connection_generation,
            jiff::Timestamp::now().as_millisecond(),
        ));
    }
    let account = registry.resolve(&config.alias).await.unwrap();

    // Do not race timer-driven history ingestion against the initial policy
    // transaction. No deadline, financial permission or SQL fact is changed.
    trade
        .update_governance(&authority)
        .await
        .unwrap_or_else(|error| {
            panic!(
                "NATIVE_FINANCE_SETUP_PHASE=GOVERNANCE error={error}; sql_timing={:?}",
                owner.sql_timing()
            )
        });
    assert_eq!(
        owner
            .configured_campaign(Instant::now() + Duration::from_secs(2))
            .await
            .unwrap(),
        Some(campaign.clone())
    );
    assert_eq!(backend.campaign_id().unwrap(), campaign);
    let cold = NativeFinanceRisk::from_owner(owner.clone());
    let bound = cold.resolved().await.unwrap();
    assert_eq!(bound.campaign_id().unwrap(), campaign);
    assert_eq!(cold.campaign_id().unwrap(), campaign);
    drop(bound);
    drop(cold);
    drop(backend);
    let mut foreign = authority.clone();
    foreign.state.campaign_id = format!("sha256:{}", "d".repeat(64));
    assert!(
        NativeFinanceRisk::from_owner(owner.clone())
            .apply_governance(&foreign)
            .await
            .is_err()
    );
    // The opening must be empty. Publish a new, independent external
    // venue order only after the actual account has been connected.
    if let Some(row) = external_cash_algo {
        feed.publish_external_cash_algo(row);
    }
    // Release every source task before the test exercises the actual runtime.
    drop(capture_leases);
    drop(connected);
    NativeFixture {
        root,
        registry,
        owner,
        _account: account,
        config,
        feed,
        market_boundary,
        _market: market,
        trade,
        authority,
        campaign,
    }
}

pub(crate) fn execute() -> TradeRequest {
    serde_json::from_value(serde_json::json!({
        "action":"execute","idempotency_key":"native_opening_required_001",
        "operation":"open","strategy_instance":"manual","instrument":"BTC-USDT-SWAP",
        "side":"long","sizing":{"contracts":"0.10"},
        "order":{"type":"limit","limit_price":"1000","max_entry_usd":"10",
            "max_slippage_bps":0},"protection":{"stop_price":"900"},"expires_in_ms":1000
    }))
    .unwrap()
}

impl NativeFixture {
    pub(crate) async fn expect_trade_reason(&self, response: &Value, expected: &str) {
        if response["reason_code"] != expected {
            let facts = self
                .owner
                .account_diagnostic_snapshot(
                    Instant::now() + Duration::from_secs(3),
                    self.config.account_key.wire(),
                    response["intent_id"].as_str().map(str::to_owned),
                )
                .await;
            panic!(
                "expected trade reason={expected}; actual={response}; current_account_snapshot={facts:?}; historical_failure_cause=NOT_INFERRED"
            );
        }
    }

    pub(super) fn emit_fixture_totals(&self) {
        // The original account rate backend and SQL owner already keep these
        // counters. Read them after source tasks drain, without extra SQL or
        // sleeps. This is summed service time, not exclusive wall time.
        let rate = self.registry.rate_budget.snapshot();
        let sql = self.owner.sql_timing();
        let writes = sql.writes;
        println!(
            "OKX_FINANCE_FIXTURE_TOTALS_V2 rate_wait_us={} rate_wait_count={} rate_late_wakeups={} algo_pending_wait_us={} algo_pending_wait_count={} sql_jobs={} commits={} commit_errors={} commit_us={} apply_us={} queue_us={}",
            rate.total_local_wait_us,
            rate.local_wait_count,
            rate.late_wakeups,
            rate.algo_pending_wait_us,
            rate.algo_pending_wait_count,
            sql.observed_jobs,
            writes.commits,
            writes.commit_errors,
            writes.total_commit_us,
            writes.total_apply_us,
            writes.total_queue_us,
        );
    }

    pub(crate) async fn finish(self) {
        let root = self.shutdown_preserving_storage().await;
        std::fs::remove_dir_all(root).unwrap();
    }

    pub(super) async fn shutdown_preserving_storage(self) -> PathBuf {
        assert!(
            !self.root.join("accounts").exists(),
            "one original financial SQLite only"
        );
        self.registry.shutdown().await;
        self.emit_fixture_totals();
        let root = self.root.clone();
        let closed = self.owner.termination_signal();
        let phase = self.owner.shutdown_phase();
        drop(self);
        await_owner_termination(closed, phase, Duration::from_secs(10), "fixture").await;
        root
    }
}

/// Wait for the original owner's physical termination, not a task/handle drop.
/// Preserve its last reported phase on either timeout or a closed channel.
pub(in crate::accounts) async fn await_owner_termination(
    mut closed: watch::Receiver<bool>,
    phase: watch::Receiver<okx_trade_execution::account_worker::FinanceShutdownPhase>,
    limit: Duration,
    stage: &'static str,
) {
    let started = Instant::now();
    match tokio::time::timeout(limit, closed.wait_for(|v| *v)).await {
        Ok(Ok(_)) => assert_eq!(
            *phase.borrow(),
            okx_trade_execution::account_worker::FinanceShutdownPhase::Terminated
        ),
        Ok(Err(_)) => panic!(
            "FINANCE_OWNER_TERMINATION_CHANNEL_CLOSED stage={stage} elapsed_ms={} owner_phase={:?}",
            started.elapsed().as_millis(),
            *phase.borrow()
        ),
        Err(_) => panic!(
            "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) stage={stage} elapsed_ms={} owner_phase={:?}",
            started.elapsed().as_millis(),
            *phase.borrow()
        ),
    }
}
