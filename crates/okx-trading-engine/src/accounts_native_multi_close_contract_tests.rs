//! Two real Close orders after an IOC partial execution, on one Native owner.
use super::filled_fixture::*;
use super::*;
use rust_decimal::Decimal;

const SECOND_CLOSE: &str = "native-second-close-002";
const AUTO_INSTANCE: &str = "native_auto_flat";
const AUTO_TIMEFRAME: u64 = 14_400_000;

#[derive(Clone, Copy)]
enum CloseScenario {
    Manual,
    AutomaticFlat,
    AutomaticShortTarget,
    AutomaticExplicitPolicy,
}

impl CloseScenario {
    fn automatic(self) -> bool {
        !matches!(self, Self::Manual)
    }

    fn explicit_policy(self) -> bool {
        matches!(self, Self::AutomaticExplicitPolicy)
    }

    fn price(self) -> &'static str {
        if self.explicit_policy() {
            "999.2"
        } else {
            "999"
        }
    }

    fn expires(self) -> u64 {
        if self.explicit_policy() {
            15_000
        } else {
            10_000
        }
    }
}

#[tokio::test]
async fn risk_book_contract_native_two_closes_use_remaining_lot_and_retire_partial_terminal() {
    Box::pin(two_closes(CloseScenario::Manual)).await;
}

#[tokio::test]
async fn risk_book_contract_native_automatic_flat_reduces_partial_close_and_settles() {
    Box::pin(two_closes(CloseScenario::AutomaticFlat)).await;
}

#[tokio::test]
async fn risk_book_contract_native_short_target_settles_long_and_refuses_unbounded_entry() {
    Box::pin(two_closes(CloseScenario::AutomaticShortTarget)).await;
}

#[tokio::test]
async fn explicit_policy_automatic_flat_reduces_and_settles_original_lot() {
    Box::pin(two_closes(CloseScenario::AutomaticExplicitPolicy)).await;
}

#[tokio::test]
async fn risk_book_contract_native_os_kill_after_automatic_close_recovers_original_order() {
    Box::pin(automatic_close_crash_witness()).await;
}

async fn automatic_close_crash_witness() {
    use okx_trade_execution::{
        IntentState, TradeIntentLookup,
        account_worker::{StrategyCloseOrigin, StrategyDecisionClaimCommand},
    };
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "okx-native-os-crash-{:032x}",
        u128::from_le_bytes(nonce)
    ));
    assert!(matches!(std::fs::symlink_metadata(&root), Err(e)
        if e.kind() == std::io::ErrorKind::NotFound));
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("accounts::native_trade_contracts::native_multi_close::risk_book_contract_native_automatic_flat_reduces_partial_close_and_settles")
        .arg("--nocapture")
        .env("OKX_NATIVE_CRASH_CHILD", "AUTO_CLOSE_PRE_RESULT")
        .env("OKX_NATIVE_CRASH_ROOT", &root)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(25), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("OKX_NATIVE_OS_CRASH_AUTO_CLOSE_PRE_RESULT") {
                return;
            }
        }
        panic!(
            "child exited before automatic Close POST: {:?}",
            child.try_wait()
        );
    })
    .await
    .expect("automatic Close must reach the original POST fence");
    child.kill().await.unwrap();
    assert!(!child.wait().await.unwrap().success());
    let mut authority: CentralGovernanceSnapshot =
        serde_json::from_slice(&std::fs::read(root.join("recorded-authority.json")).unwrap())
            .unwrap();

    // Discover the actual committed identity, not a precomputed test key.
    // The parent uses read-only SQLite solely for evidence discovery.
    let (entry, close, opened_at): (String, String, i64) = {
        let db = rusqlite::Connection::open_with_flags(
            root.join("finance").join("finance.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM intents", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        let entry = db
            .query_row(
                "SELECT intent_id FROM intents WHERE risk_increase=1 AND state='FILLED'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let close = db
            .query_row(
                "SELECT intent_id FROM intents WHERE risk_increase=0 AND state='POSTING'
                 AND begin_post_at>0 AND exchange_order_id IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let opened_at = db
            .query_row(
                "SELECT time FROM fills WHERE intent_id=?1",
                rusqlite::params![entry],
                |row| row.get(0),
            )
            .unwrap();
        (entry, close, opened_at)
    };
    let catalog = account_catalog_store::load(&root).unwrap();
    assert_eq!(catalog.accounts.len(), 1);
    let account = catalog.accounts[0].account_key.wire();
    let deadline = || Instant::now() + Duration::from_secs(3);
    let owner = UnifiedFinanceHandle::open_native(root.clone(), catalog.installation_id.clone())
        .await
        .unwrap();
    let lookup = TradeIntentLookup::Reference(close.clone());
    let before = owner
        .lookup_intent(account.clone(), lookup.clone(), deadline())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before.state, IntentState::Posting);
    assert!(!before.risk_increase);
    assert_eq!(before.plan.strategy_instance, AUTO_INSTANCE);
    assert_eq!(before.plan.quantity, Decimal::new(1, 1));
    let operation = format!("strategy-close-origin:{close}");
    let receipt = owner
        .operation(deadline(), account.clone(), operation.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.kind, "STRATEGY_CLOSE_ORIGIN");
    assert_eq!(receipt.request_hash, before.request_hash);
    let binding: Value = serde_json::from_str(&receipt.result_ref).unwrap();
    assert_eq!(binding["original_intent_id"], entry);
    assert!(binding["predecessor_intent_id"].is_null());
    let campaign = owner
        .configured_campaign(deadline())
        .await
        .unwrap()
        .unwrap();
    let budget = owner.campaign_summary(campaign.clone()).await.unwrap();
    assert_eq!(budget.consumed_entry_usd, "1.0005");
    assert!(budget.reserved_loss_usd.parse::<Decimal>().unwrap() > Decimal::ZERO);
    assert_eq!(
        owner
            .recover_posting(account.clone(), deadline())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        owner
            .recover_posting(account.clone(), deadline())
            .await
            .unwrap(),
        0
    );
    let recovered = owner
        .lookup_intent(account.clone(), lookup.clone(), deadline())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.state, IntentState::Unknown);
    assert_eq!(recovered.client_order_id, before.client_order_id);
    assert_eq!(recovered.request_hash, before.request_hash);
    assert_eq!(recovered.plan_hash, before.plan_hash);
    let after = owner.campaign_summary(campaign.clone()).await.unwrap();
    assert_eq!(after.consumed_entry_usd, budget.consumed_entry_usd);
    assert_eq!(after.reserved_loss_usd, budget.reserved_loss_usd);
    assert_eq!(after.reserved_entry_usd, budget.reserved_entry_usd);
    let mut closed = owner.termination_signal();
    drop(owner);
    tokio::time::timeout(Duration::from_secs(3), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();

    // Reconnect through the existing catalog with a new transport and no
    // recorded Create responses at all. The original signed GET supplies
    // terminal order identity and a positive partial execution, NOT a bill.
    let rate = RateBudget::new();
    let (registry, owner) =
        AccountRuntimeRegistry::open_native_catalog(&root, rate.clone(), &campaign)
            .await
            .unwrap();
    let registry = Arc::new(registry);
    let feed = Arc::new(RecordedAccountHttp::default());
    let (config, clients) = prepared_with_socket(
        "a",
        feed.clone(),
        Arc::new(RecordedWsConnector::default()),
        rate.clone(),
    );
    assert_eq!(config, catalog.accounts[0]);
    registry
        .reconnect_prepared(config.clone(), clients)
        .await
        .unwrap();
    let connected = registry.resolve(&config.alias).await.unwrap();
    let gate = connected.recorded_capture_gate.write().await;
    let venue_at = jiff::Timestamp::now().as_millisecond();
    let at = venue_at.to_string();
    feed.expect_get(RecordedGet {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        required_query: vec![
            ("instId".into(), INSTRUMENT.into()),
            ("clOrdId".into(), before.client_order_id.clone()),
        ],
        raw_response: envelope(json!([{
            "instId":INSTRUMENT,"ordId":CLOSE_ORDER,"clOrdId":before.client_order_id,
            "side":"sell","posSide":"long","tdMode":"cross","ordType":"ioc",
            "px":"999","sz":"0.1","accFillSz":"0.04","avgPx":"1000",
            "state":"canceled","cTime":at,"uTime":at
        }])),
    });
    let (_market, public) = okx_market_runtime::PublicWsCoordinator::new_with_connector(
        OkxEnvironment::new(okx_api::Region::Global, false),
        okx_observation::ReferenceRegistry::from_public("native-close-crash-readback", vec![])
            .unwrap(),
        rate,
        Arc::new(crate::accounts::recorded_support::OfflineSocket),
    );
    let service = TradeService::new(
        registry.clone(),
        public,
        NativeRiskClient::local(NativeFinanceRisk::from_owner(owner.clone())),
    );
    let (observed, order) = service
        .observe_intent_order(&connected, recovered)
        .await
        .unwrap();
    assert_eq!(observed.intent_id, close);
    assert_eq!(observed.state, IntentState::Cancelled);
    assert_eq!(observed.exchange_order_id.as_deref(), Some(CLOSE_ORDER));
    assert_eq!(order.unwrap().accumulated_fill_size, "0.04");
    assert_eq!(observed.client_order_id, before.client_order_id);
    assert_eq!(feed.unconsumed_reads(), 0);
    assert!(feed.outbound_posts.lock().unwrap().is_empty());
    assert!(
        owner
            .operation(
                deadline(),
                account.clone(),
                format!("local-close-evidence:{close}")
            )
            .await
            .unwrap()
            .is_none()
    );

    // The original claim must still select the same close identity; a
    // terminal order readback without the independent fill/bill proof is
    // never a grant for another reducing order.
    let parent = binding["decision_id"].as_str().unwrap().to_owned();
    let (digest, revision, time): (String, i64, i64) = {
        let db = rusqlite::Connection::open_with_flags(
            root.join("finance").join("finance.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row(
            "SELECT input_digest,policy_revision,decision_at FROM decisions
             WHERE installation_id=?1 AND account_key=?2 AND decision_id=?3",
            rusqlite::params![catalog.installation_id, account, parent],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    };
    let instance = owner
        .strategy_instances(deadline(), account.clone())
        .await
        .unwrap()
        .into_iter()
        .find(|instance| instance.instance_id == AUTO_INSTANCE)
        .unwrap();
    let last = binding["last_closed_ms"].as_u64().unwrap();
    let claim = StrategyDecisionClaimCommand {
        instance_id: AUTO_INSTANCE.into(),
        decision_key: StrategyDecisionClaimCommand::key_for(
            &account,
            &instance,
            INSTRUMENT,
            AUTO_TIMEFRAME,
            last,
        )
        .unwrap(),
        instrument: INSTRUMENT.into(),
        timeframe_ms: AUTO_TIMEFRAME,
        last_closed_ms: last,
        input_digest: digest,
        policy_revision: revision,
        expected_version: instance.definition_version,
        activation_revision: instance.policy_revision,
        time,
    };
    let next = owner
        .next_strategy_close_origin(
            deadline(),
            account.clone(),
            StrategyCloseOrigin {
                claim,
                claimed_decision_id: parent,
                original_intent_id: entry,
                predecessor_intent_id: None,
            },
        )
        .await
        .unwrap();
    assert!(next.predecessor_intent_id.is_none());
    assert_eq!(next.close_key().unwrap(), before.idempotency_key);
    let replayed = owner
        .operation(deadline(), account.clone(), operation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replayed.result_ref, receipt.result_ref);
    assert_eq!(replayed.request_hash, receipt.request_hash);

    // An authenticated order alone is insufficient. Exercise the original
    // finance command before and after independently delivered history.
    assert!(
        owner
            .record_local_close_terminal_evidence(
                deadline(),
                account.clone(),
                close.clone(),
                CLOSE_ORDER.into(),
                Decimal::new(4, 2),
                venue_at,
            )
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !connected.private_ws.status().await.logged_in {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reconnected private source must log in");
    // The restarted source task owns generation verification. A direct
    // history capture cannot substitute for that authenticated handshake.
    // If it has not yet verified the new connection, let its real next
    // turn consume the identity snapshot and the financial capture below.
    let identity_pending = !connected.source_identity_ready().await;
    if identity_pending {
        snapshot(&feed, "99.9993", "0.06");
    }
    snapshot(&feed, "99.9993", "0.06");
    history_amount_for_client(
        &feed,
        (CLOSE_ORDER, "multi-close-recovered", "sell", venue_at),
        "0.04",
        "-0.0002",
        &before.client_order_id,
    );
    let gate = if identity_pending {
        drop(gate);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !connected.source_identity_ready().await {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("reconnected source task must verify the actual generation");
        // The write lease waits for the entire original source turn, not
        // just its identity publication, before the next finite phase.
        let lease = tokio::time::timeout(
            Duration::from_secs(10),
            connected.recorded_capture_gate.write(),
        )
        .await
        .expect("reconnected source capture barrier");
        let health = connected.source_capture_health.read().await;
        assert!(
            health.last_success_ms.is_some() && health.reason_code.is_none(),
            "reconnected source capture: {:?}",
            health.reason_code
        );
        lease
    } else {
        Box::pin(crate::source_capture::capture_account_sources_measured(
            &connected.observer,
            &connected.private_ws,
            &connected.execution,
        ))
        .await
        .expect("signed partial close and independent fee bill after reconnect");
        gate
    };
    assert!(connected.source_identity_ready().await);
    let lots = owner
        .active_lots(account.clone(), INSTRUMENT.into(), deadline())
        .await
        .unwrap();
    assert_eq!(lots.len(), 1);
    assert_eq!(
        lots[0].intent_id.as_deref(),
        Some(next.original_intent_id.as_str())
    );
    assert_eq!(lots[0].remaining_qty, Decimal::new(6, 2));
    owner
        .record_local_close_terminal_evidence(
            deadline(),
            account.clone(),
            close.clone(),
            CLOSE_ORDER.into(),
            Decimal::new(4, 2),
            venue_at,
        )
        .await
        .unwrap();
    let proof = owner
        .operation(
            deadline(),
            account.clone(),
            format!("local-close-evidence:{close}"),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(proof.kind, "LOCAL_CLOSE_TERMINAL_EVIDENCE");
    assert_eq!(proof.request_hash, before.request_hash);
    let successor = owner
        .next_strategy_close_origin(deadline(), account.clone(), next)
        .await
        .unwrap();
    assert_eq!(
        successor.predecessor_intent_id.as_deref(),
        Some(close.as_str())
    );
    assert_ne!(successor.close_key().unwrap(), before.idempotency_key);
    assert!(
        owner
            .lookup_intent(
                account.clone(),
                TradeIntentLookup::IdempotencyKey(successor.close_key().unwrap()),
                deadline(),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(feed.unconsumed_reads(), 0);
    assert!(feed.outbound_posts.lock().unwrap().is_empty());
    let retained = owner.campaign_summary(campaign.clone()).await.unwrap();
    assert_eq!(retained.consumed_entry_usd, budget.consumed_entry_usd);
    assert_eq!(retained.reserved_loss_usd, budget.reserved_loss_usd);

    // Reconnect the original approved policy and an independently parsed
    // public market, then execute the shipping decision turn. No caller
    // can supply the residual quantity or bypass its durable origin.
    let (market, public, socket) = raw_market();
    let mut updates = public.subscribe_market_updates();
    let (market_stop, stopped) = watch::channel(false);
    let market_task = tokio::spawn(async move { market.run(stopped).await.unwrap() });
    public.demand_instrument(INSTRUMENT).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if public
                .risk_fresh_snapshot(
                    INSTRUMENT,
                    jiff::Timestamp::now().as_millisecond() as u64,
                    2000,
                    180000,
                    jiff::Timestamp::now().to_string(),
                )
                .await
                .is_ok_and(|snapshot| snapshot.order_book.seq_id == Some(10))
            {
                break;
            }
            updates.changed().await.unwrap();
        }
    })
    .await
    .expect("fresh recovered market snapshot");
    authority.issued_at_ms = jiff::Timestamp::now().as_millisecond() as _;
    assert!(authority.valid());
    let resumed = TradeService::new(
        registry.clone(),
        public.clone(),
        NativeRiskClient::local(NativeFinanceRisk::from_owner(owner.clone())),
    );
    resumed.update_governance(&authority).await.unwrap();
    install_target_source(&resumed, false).await;
    close_market_after_recorded_updates(&socket, &public, 0).await;
    feed.expect_current_public_clock();
    snapshot(&feed, "99.9993", "0.06");
    snapshot(&feed, "99.9993", "0.06");
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":INSTRUMENT,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"sell","posSide":"long",
            "ordType":"ioc","sz":"0.06","px":"999"}),
        raw_response: envelope(
            json!([{"ordId":SECOND_CLOSE,"clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}]),
        ),
    });
    feed.arm_lost_next_create_ack();
    Box::pin(resumed.recorded_strategy_turn()).await;
    assert_eq!(feed.outbound_posts.lock().unwrap().len(), 1);
    let residual = owner
        .lookup_intent(
            account.clone(),
            TradeIntentLookup::IdempotencyKey(successor.close_key().unwrap()),
            deadline(),
        )
        .await
        .unwrap()
        .expect("shipping turn's residual close intent");
    assert_eq!(residual.state, IntentState::Unknown);
    assert!(!residual.risk_increase);
    assert_eq!(residual.plan.quantity, Decimal::new(6, 2));
    let residual_origin = owner
        .operation(
            deadline(),
            account.clone(),
            format!("strategy-close-origin:{}", residual.intent_id),
        )
        .await
        .unwrap()
        .unwrap();
    let residual_binding: Value = serde_json::from_str(&residual_origin.result_ref).unwrap();
    assert_eq!(residual_binding["predecessor_intent_id"], close);
    assert_eq!(residual_binding["decision_id"], binding["decision_id"]);
    assert_eq!(
        residual_binding["original_intent_id"],
        binding["original_intent_id"]
    );

    let second_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&feed, "99.999", "0");
    history_amount(
        &feed,
        Some((
            SECOND_CLOSE,
            "multi-close-recovered-residual",
            "sell",
            second_at,
        )),
        "0.06",
        "-0.0003",
    );
    Box::pin(crate::source_capture::capture_account_sources_measured(
        &connected.observer,
        &connected.private_ws,
        &connected.execution,
    ))
    .await
    .unwrap();
    close_order(
        &feed,
        SECOND_CLOSE,
        second_at,
        "0.06",
        "0.06",
        "filled",
        "999",
    );
    finance_turn(&feed, "99.999", "0");
    let status = |reference: String| {
        let resumed = &resumed;
        let alias = &config.alias;
        async move {
            resumed
                .trade(alias, &TradeRequest::Status { reference }, None)
                .await
                .unwrap()
        }
    };
    let flat = Box::pin(status(residual.intent_id.clone())).await;
    assert_eq!(
        flat["data"]["central_release"]["state"], "verified",
        "{flat}"
    );
    assert!(
        owner
            .active_lots(account.clone(), INSTRUMENT.into(), deadline())
            .await
            .unwrap()
            .is_empty()
    );

    get(
        &feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![("instId", INSTRUMENT), ("clOrdId", &before.client_order_id)],
        json!([{"instId":INSTRUMENT,"ordId":CLOSE_ORDER,"clOrdId":before.client_order_id,
            "side":"sell","posSide":"long","tdMode":"cross","ordType":"ioc",
            "px":"999","sz":"0.1","accFillSz":"0.04","avgPx":"1000","state":"canceled",
            "cTime":venue_at.to_string(),"uTime":venue_at.to_string()}]),
    );
    finance_turn(&feed, "99.999", "0");
    let first = Box::pin(status(close.clone())).await;
    assert_eq!(
        first["data"]["central_release"]["state"], "verified",
        "{first}"
    );
    assert_eq!(first["data"]["financial_complete"], true, "{first}");
    let release = owner
        .operation(
            deadline(),
            account.clone(),
            format!("local-terminal-release:{close}"),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(release.result_ref, proof.result_ref);
    assert_eq!(release.request_hash, proof.request_hash);

    let original = owner
        .lookup_intent(
            account.clone(),
            TradeIntentLookup::Reference(successor.original_intent_id.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    let stop_client = format!("s{}", &original.client_order_id[..31]);
    cleanup(&feed, &stop_client);
    get(
        &feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![
            ("instId", INSTRUMENT),
            ("clOrdId", &original.client_order_id),
        ],
        json!([{"instId":INSTRUMENT,"ordId":OPEN_ORDER,"clOrdId":original.client_order_id,
            "side":"buy","posSide":"long","tdMode":"cross","ordType":"limit",
            "px":"1000","sz":"0.1","accFillSz":"0.1","avgPx":"1000","state":"filled",
            "cTime":opened_at.to_string(),"uTime":opened_at.to_string()}]),
    );
    for _ in 0..5 {
        snapshot(&feed, "99.999", "0");
    }
    history(&feed, None);
    let released = Box::pin(status(original.intent_id)).await;
    assert_eq!(
        released["data"]["central_release"]["state"], "verified",
        "{released}"
    );
    assert_eq!(released["data"]["financial_complete"], true, "{released}");
    let final_book = owner.campaign_summary(campaign).await.unwrap();
    assert_eq!(final_book.global_reserved_usdt, "0");
    assert_eq!(final_book.consumed_entry_usd, "1.0005");
    assert_eq!(final_book.reserved_entry_usd, "0");
    assert_eq!(final_book.reserved_loss_usd, "0");
    let (risk, stops) = owner
        .financial_readiness(account.clone(), None, deadline())
        .await
        .unwrap();
    assert!(risk.nav_complete);
    assert_eq!(risk.daily_loss_usd, Decimal::new(1, 3));
    assert_eq!(stops, 0);

    Box::pin(resumed.recorded_strategy_turn()).await;
    let parent_id = binding["decision_id"].as_str().unwrap();
    let terminal = owner
        .operation(
            deadline(),
            account.clone(),
            format!("strategy-target-flat:{parent_id}"),
        )
        .await
        .unwrap()
        .expect("original automatic decision completes after resumed settlement");
    assert_eq!(terminal.kind, "strategy_target_flat");
    assert_eq!(terminal.result_ref, "TARGET_FLAT_SQL_OBSERVED");
    Box::pin(resumed.recorded_strategy_turn()).await;
    assert_eq!(feed.outbound_posts.lock().unwrap().len(), 2);
    assert_eq!(feed.unconsumed_reads(), 0);
    assert_eq!(feed.unconsumed_posts(), 0);
    assert_eq!(feed.unconsumed_public_clock(), 0);
    assert!(feed.denied_routes.lock().unwrap().is_empty());
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(resumed);
    drop(gate);
    drop(connected);
    registry.shutdown().await;
    let mut closed = owner.termination_signal();
    drop(service);
    drop(registry);
    drop(owner);
    tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|v| *v))
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())")
        .unwrap();
    assert!(!root.join("accounts").exists());
    std::fs::remove_dir_all(root).unwrap();
}

async fn two_closes(scenario: CloseScenario) {
    let automatic = scenario.automatic();
    let short_target = matches!(scenario, CloseScenario::AutomaticShortTarget);
    let mut fixture = fixture().await;
    let configuration_digest = if automatic {
        Some(register_flat_strategy(&mut fixture, scenario).await)
    } else {
        None
    };
    // A bounded complete public SWAP/FUTURES transcript covers on-demand
    // reference refreshes when admission crosses the five-second source age.
    // No stale evidence is accepted.
    let reference_client = okx_api::OkxPublicClient::with_http_transport(
        OkxEnvironment::new(okx_api::Region::Global, false),
        RateBudget::new(),
        Arc::new(super::native_add::AddReferenceHttp::with_refreshes(4)),
    )
    .unwrap();
    let (market_stop, market_task, socket, public) =
        opened_market_with_public_client(&mut fixture, Some(reference_client)).await;
    if let Some(configuration_digest) = configuration_digest {
        Box::pin(activate_strategy(
            &fixture,
            configuration_digest,
            short_target,
        ))
        .await;
    } else {
        // The manual witness needs the same current original campaign
        // evidence as its automatic counterpart, immediately before entry.
        refresh_flat_entry_evidence(&fixture).await;
    }
    let (readiness_stop, readiness_task) = keep_captured_readiness_current(&fixture);
    let (quote_stop, quote_task) = fixture.market_boundary.start_independent_market().await;
    let entry = create_entry(&fixture, automatic).await;
    fixture
        .market_boundary
        .stop_independent_market(quote_stop, quote_task)
        .await;
    stop_captured_readiness(readiness_stop, readiness_task).await;
    let account = fixture._account.clone();
    let timer_capture = account.recorded_capture_gate.write().await;
    *fixture.market_boundary.market.lock().unwrap() = None;
    let original = fixture
        .owner
        .lookup_intent(
            fixture.config.account_key.wire(),
            okx_trade_execution::TradeIntentLookup::Reference(entry.clone()),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap();
    let stop_client = format!("s{}", &original.client_order_id[..31]);
    let opened_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.9995", "0.1");
    history(
        &fixture.feed,
        Some((OPEN_ORDER, "multi-close-open", "buy", opened_at)),
    );
    capture(&fixture).await;
    order(&fixture.feed, OPEN_ORDER, "buy", opened_at);
    protection(&fixture.feed, &stop_client);
    finance_turn(&fixture.feed, "99.9995", "0.1");
    let opened = status(&fixture, &entry).await;
    assert_eq!(
        opened["data"]["central_release"]["reason_code"], "INTENT_EXPOSURE_REMAINS",
        "{opened}"
    );
    let reserved = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(reserved.consumed_entry_usd, "1.0005");

    // The first Close is sized from the actual attributed 0.1 lot. Its IOC
    // order independently executes 0.04 and cancels the unexecuted remainder.
    if std::env::var("OKX_NATIVE_CRASH_CHILD").as_deref() == Ok("AUTO_CLOSE_PRE_RESULT") {
        assert!(automatic);
        std::fs::write(
            fixture.root.join("recorded-authority.json"),
            serde_json::to_vec(&fixture.authority).unwrap(),
        )
        .unwrap();
    }
    let prior_updates = fixture.market_boundary.updates.load(Ordering::SeqCst);
    close_market_after_recorded_updates(&socket, &public, prior_updates).await;
    let (first, first_request) = send_close(
        &fixture,
        close_request("native_multi_close_first", &entry, scenario.expires()),
        CLOSE_ORDER,
        "0.1",
        "0.1",
        "99.9995",
        scenario,
    )
    .await;
    // A lost ACK leaves one durable intent. Repeated Close must share the
    // existing Execute replay owner and must not read the venue or send again
    // while that owner's reconciliation is in flight.
    let replay_owner = account.execute_replay_reconciliation.try_acquire().unwrap();
    if automatic {
        Box::pin(fixture.trade.recorded_strategy_turn()).await;
        assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
    }
    let replay = fixture
        .trade
        .trade(&fixture.config.alias, &first_request, None)
        .await
        .unwrap();
    assert_eq!(replay["status"], "unknown", "{replay}");
    assert_eq!(replay["intent_id"], first);
    assert_eq!(
        replay["reason_code"],
        "ACCOUNT_MUTATION_BUSY_STATUS_NOT_EVALUATED_NO_RESUBMIT"
    );
    let TradeRequest::Close {
        idempotency_key, ..
    } = &first_request
    else {
        unreachable!("Close request");
    };
    let conflicting = close_request(idempotency_key, "different-intent", scenario.expires());
    assert_eq!(
        fixture
            .trade
            .trade(&fixture.config.alias, &conflicting, None)
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    // Persist the Cancel operation at the crash boundary before its POST.
    // Replaying it must share the same reconciliation fence as Close.
    let cancel_key = "native_multi_close_cancel_replay";
    let cancel_request = TradeRequest::Cancel {
        idempotency_key: cancel_key.into(),
        reference: first.clone(),
    };
    let cancel_hash = {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(fixture.config.account_key.wire(), &cancel_request)).unwrap()
            )
        )
    };
    assert!(
        account
            .execution
            .store
            .begin_operation(
                Instant::now() + Duration::from_secs(3),
                crate::execution_store::OperationId::new(cancel_key.into()).unwrap(),
                cancel_hash,
                "cancel".into(),
            )
            .await
            .unwrap()
    );
    let cancel_replay = fixture
        .trade
        .trade(&fixture.config.alias, &cancel_request, None)
        .await
        .unwrap();
    assert_eq!(cancel_replay["status"], "unknown", "{cancel_replay}");
    assert_eq!(cancel_replay["intent_id"], first);
    assert_eq!(
        cancel_replay["reason_code"],
        "ACCOUNT_MUTATION_BUSY_STATUS_NOT_EVALUATED_NO_RESUBMIT"
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    drop(replay_owner);
    let first_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.9993", "0.06");
    history_amount(
        &fixture.feed,
        Some((CLOSE_ORDER, "multi-close-first", "sell", first_at)),
        "0.04",
        "-0.0002",
    );
    capture(&fixture).await;
    close_order(
        &fixture.feed,
        CLOSE_ORDER,
        first_at,
        "0.1",
        "0.04",
        "canceled",
        scenario.price(),
    );
    finance_turn(&fixture.feed, "99.9993", "0.06");
    let partial = fixture
        .trade
        .trade(&fixture.config.alias, &cancel_request, None)
        .await
        .unwrap();
    assert_eq!(fixture.feed.unconsumed_reads(), 0, "{partial}");
    assert_eq!(partial["data"]["intent"]["state"], "CANCELLED", "{partial}");
    assert_eq!(
        partial["data"]["central_release"]["reason_code"], "INTENT_EXPOSURE_REMAINS",
        "{partial}"
    );
    assert_lot(&fixture, &entry, Decimal::new(6, 2)).await;
    // The production Status path must commit the executed-portion witness
    // from signed order, fill and independently linked bill observations.
    // It is not a release of the original position or local marker.
    let account_key = fixture.config.account_key.wire();
    let partial_proof = fixture
        .owner
        .operation(
            Instant::now() + Duration::from_secs(3),
            account_key.clone(),
            format!("local-close-evidence:{first}"),
        )
        .await
        .unwrap()
        .expect("recorded terminal close fill and bill evidence");
    assert_eq!(partial_proof.kind, "LOCAL_CLOSE_TERMINAL_EVIDENCE");
    let stored_first = fixture
        .owner
        .lookup_intent(
            account_key.clone(),
            okx_trade_execution::TradeIntentLookup::Reference(first.clone()),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(partial_proof.request_hash, stored_first.request_hash);
    assert_eq!(partial_proof.result_ref.len(), 64);
    assert!(
        fixture
            .owner
            .operation(
                Instant::now() + Duration::from_secs(3),
                account_key.clone(),
                format!("local-terminal-release:{first}"),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .unwrap(),
        reserved
    );
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 2);

    // A separate named public market update precedes the second Close. No
    // replay of the first Create can substitute for this exact 0.06 request.
    close_market_after_recorded_updates(&socket, &public, prior_updates + 1).await;
    let (second, _) = send_close(
        &fixture,
        close_request("native_multi_close_second", &entry, scenario.expires()),
        SECOND_CLOSE,
        "0.06",
        "0.06",
        "99.9993",
        scenario,
    )
    .await;
    let parent = if automatic {
        let first_origin = close_origin(&fixture, &first).await;
        let second_origin = close_origin(&fixture, &second).await;
        assert_eq!(first_origin["original_intent_id"], entry);
        assert!(first_origin["predecessor_intent_id"].is_null());
        assert_eq!(second_origin["original_intent_id"], entry);
        assert_eq!(second_origin["predecessor_intent_id"], first);
        assert_eq!(first_origin["decision_id"], second_origin["decision_id"]);
        assert_eq!(
            first_origin["last_closed_ms"],
            second_origin["last_closed_ms"]
        );
        Some(first_origin["decision_id"].as_str().unwrap().to_owned())
    } else {
        None
    };
    let second_at = jiff::Timestamp::now().as_millisecond();
    snapshot(&fixture.feed, "99.999", "0");
    history_amount(
        &fixture.feed,
        Some((SECOND_CLOSE, "multi-close-second", "sell", second_at)),
        "0.06",
        "-0.0003",
    );
    capture(&fixture).await;
    close_order(
        &fixture.feed,
        SECOND_CLOSE,
        second_at,
        "0.06",
        "0.06",
        "filled",
        scenario.price(),
    );
    finance_turn(&fixture.feed, "99.999", "0");
    let flat = status(&fixture, &second).await;
    assert_eq!(
        flat["data"]["central_release"]["state"], "verified",
        "{flat}"
    );
    assert_lot(&fixture, &entry, Decimal::ZERO).await;

    // Only independently covered, billed terminal source can retire the old
    // local Close marker. The terminal canceled order really filled 0.04,
    // so its original 0.1 request cannot be used as the execution quantity.
    close_order(
        &fixture.feed,
        CLOSE_ORDER,
        first_at,
        "0.1",
        "0.04",
        "canceled",
        scenario.price(),
    );
    finance_turn(&fixture.feed, "99.999", "0");
    let first_replay = fixture
        .trade
        .trade(&fixture.config.alias, &first_request, None)
        .await
        .unwrap();
    assert_eq!(
        first_replay["data"]["central_release"]["state"], "verified",
        "{first_replay}"
    );
    assert_eq!(
        first_replay["data"]["financial_complete"], true,
        "{first_replay}"
    );
    let final_proof = fixture
        .owner
        .operation(
            Instant::now() + Duration::from_secs(3),
            account_key.clone(),
            format!("local-terminal-release:{first}"),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(final_proof.request_hash, partial_proof.request_hash);
    assert_eq!(final_proof.result_ref, partial_proof.result_ref);
    assert_eq!(
        fixture.feed.outbound_posts.lock().unwrap().len(),
        3,
        "original entry, first Close and second Close only"
    );

    // The stop belongs to the opening intent. It is canceled only after
    // authenticated flat readbacks, then the original reservation releases.
    cleanup(&fixture.feed, &stop_client);
    order(&fixture.feed, OPEN_ORDER, "buy", opened_at);
    snapshot(&fixture.feed, "99.999", "0"); // initial Status
    snapshot(&fixture.feed, "99.999", "0"); // before stop cancellation
    snapshot(&fixture.feed, "99.999", "0"); // after signed cancellation ACK
    snapshot(&fixture.feed, "99.999", "0"); // financial capture
    snapshot(&fixture.feed, "99.999", "0"); // terminal cohort census
    history(&fixture.feed, None);
    let released = status(&fixture, &entry).await;
    assert_eq!(
        released["data"]["central_release"]["state"], "verified",
        "{released}"
    );
    assert_eq!(released["data"]["financial_complete"], true, "{released}");
    let final_book = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .unwrap();
    assert_eq!(final_book.consumed_entry_usd, "1.0005");
    assert_eq!(final_book.reserved_entry_usd, "0");
    assert_eq!(final_book.reserved_loss_usd, "0");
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
    assert_eq!(
        risk.daily_loss_usd,
        Decimal::new(1, 3),
        "entry fee0.0005 + two independently billed exit fees0.0002+0.0003"
    );
    assert_eq!(stops, 0);
    let mut durable_receipts = Vec::new();
    let mut refused_entry = None;
    if let Some(parent) = parent {
        let completion_operation = if short_target {
            // Complete the original Short target's reducing phase first.
            // Revalidate all sources for the independent opposite opening:
            // the existing cost owner must reject its missing upper price.
            snapshot(&fixture.feed, "99.999", "0");
            history(&fixture.feed, None);
            capture(&fixture).await;
            fixture
                .trade
                .install_captured_empty_campaign_opening(
                    &fixture.authority,
                    Instant::now() + Duration::from_secs(4),
                )
                .await
                .unwrap();
            publish_original_instrument_reference(&socket, &public).await;
            close_market_after_recorded_updates(&socket, &public, prior_updates + 2).await;
            let at = jiff::Timestamp::now().as_millisecond().to_string();
            // The unsupported price cap must fail before RESERVE and
            // mutation-clock acquisition. Script no public clock response.
            snapshot(&fixture.feed, "99.999", "0"); // opposite plan
            record_fee(&fixture.feed, &at);
            record_leverage(&fixture.feed);
            snapshot(&fixture.feed, "99.999", "0"); // cost assessment
            record_leverage(&fixture.feed);
            record_fee(&fixture.feed, &at);
            Box::pin(fixture.trade.recorded_strategy_turn()).await;

            let instance = fixture
                .owner
                .strategy_instances(Instant::now() + Duration::from_secs(3), account_key.clone())
                .await
                .unwrap()
                .into_iter()
                .find(|instance| instance.instance_id == AUTO_INSTANCE)
                .unwrap();
            let binding = close_origin(&fixture, &first).await;
            let last = binding["last_closed_ms"].as_u64().unwrap();
            let key = okx_trade_execution::account_worker::StrategyDecisionClaimCommand::key_for(
                &account_key,
                &instance,
                INSTRUMENT,
                AUTO_TIMEFRAME,
                last,
            )
            .unwrap();
            let intent = fixture
                .owner
                .lookup_intent(
                    account_key.clone(),
                    okx_trade_execution::TradeIntentLookup::IdempotencyKey(key),
                    Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap()
                .expect("opposite opening must be recorded under the same decision");
            assert_eq!(intent.state, okx_trade_execution::IntentState::Rejected);
            assert!(intent.risk_increase);
            assert_eq!(intent.plan.position_side, "short");
            assert!(
                account
                    .execution
                    .store
                    .unsent_before_reserve(
                        Instant::now() + Duration::from_secs(3),
                        intent.intent_id.clone(),
                    )
                    .await
                    .unwrap()
            );
            let diagnostic = fixture
                .trade
                .strategies(
                    &fixture.config.alias,
                    &okx_ipc_contracts::trading::StrategyRequest::Status {
                        instance_id: AUTO_INSTANCE.into(),
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                diagnostic["data"]["runtime_observation"]["last_failure_kind"], "LOCAL_REJECTED",
                "{diagnostic}"
            );
            assert_eq!(
                diagnostic["data"]["runtime_observation"]["last_failure_reason"],
                "ENTRY_SELL_PRICE_UPPER_UNPROVEN",
                "{diagnostic}"
            );
            let operation = format!("strategy-open-origin:{}", intent.intent_id);
            let receipt = fixture
                .owner
                .operation(
                    Instant::now() + Duration::from_secs(3),
                    account_key.clone(),
                    operation.clone(),
                )
                .await
                .unwrap()
                .unwrap();
            let open_binding: Value = serde_json::from_str(&receipt.result_ref).unwrap();
            assert_eq!(receipt.kind, "STRATEGY_OPEN_ORIGIN");
            assert_eq!(receipt.request_hash, intent.request_hash);
            assert_eq!(open_binding["decision_id"], parent);
            assert_eq!(open_binding["last_closed_ms"], last);
            assert!(
                fixture
                    .owner
                    .operation(
                        Instant::now() + Duration::from_secs(3),
                        account_key.clone(),
                        format!("strategy-target-flat:{parent}"),
                    )
                    .await
                    .unwrap()
                    .is_none(),
                "a refused reversal must not be reinterpreted as a successful Flat target"
            );
            assert_eq!(
                fixture
                    .owner
                    .campaign_summary(fixture.campaign.clone())
                    .await
                    .unwrap(),
                final_book
            );
            refused_entry = Some(intent.intent_id);
            operation
        } else {
            // Only after both reducing orders and the original reservation
            // settle can the same causal target be completed as flat.
            Box::pin(fixture.trade.recorded_strategy_turn()).await;
            let operation = format!("strategy-target-flat:{parent}");
            let terminal = fixture
                .owner
                .operation(
                    Instant::now() + Duration::from_secs(3),
                    account_key.clone(),
                    operation.clone(),
                )
                .await
                .unwrap()
                .expect("automatic flat completion after verified financial release");
            assert_eq!(terminal.kind, "strategy_target_flat");
            assert_eq!(terminal.result_ref, "TARGET_FLAT_SQL_OBSERVED");
            operation
        };
        Box::pin(fixture.trade.recorded_strategy_turn()).await;
        // Preserve the actual committed source-backed receipts for comparison
        // after the original owner has fully terminated, not a reconstruction.
        for operation in [
            completion_operation,
            format!("strategy-close-origin:{first}"),
            format!("strategy-close-origin:{second}"),
            format!("local-close-evidence:{first}"),
            format!("local-terminal-release:{first}"),
        ] {
            let receipt = fixture
                .owner
                .operation(
                    Instant::now() + Duration::from_secs(3),
                    account_key.clone(),
                    operation.clone(),
                )
                .await
                .unwrap()
                .unwrap();
            durable_receipts.push((operation, receipt));
        }
    }
    assert_eq!(fixture.feed.outbound_posts.lock().unwrap().len(), 4);
    assert_eq!(fixture.feed.unconsumed_reads(), 0);
    assert_eq!(fixture.feed.unconsumed_posts(), 0);
    assert_eq!(fixture.feed.unconsumed_public_clock(), 0);
    assert!(fixture.feed.denied_routes.lock().unwrap().is_empty());
    market_stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), market_task)
        .await
        .unwrap()
        .unwrap();
    drop(timer_capture);
    drop(account);
    if !automatic {
        fixture.finish().await;
        return;
    }
    assert!(!fixture.root.join("accounts").exists());
    fixture.registry.shutdown().await;
    fixture.emit_fixture_totals();
    let root = fixture.root.clone();
    let installation = fixture.owner.installation_id().to_owned();
    let campaign = fixture.campaign.clone();
    let mut closed = fixture.owner.termination_signal();
    drop(fixture);
    tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|v| *v))
        .await
        .expect("NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())")
        .unwrap();
    let owner = okx_trade_execution::account_worker::UnifiedFinanceHandle::open_native(
        root.clone(),
        installation,
    )
    .await
    .unwrap();
    assert_eq!(owner.campaign_summary(campaign).await.unwrap(), final_book);
    assert!(
        owner
            .active_lots(
                account_key.clone(),
                INSTRUMENT.into(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap()
            .is_empty()
    );
    let mut expected_intents = vec![
        (entry, okx_trade_execution::IntentState::Filled),
        (first, okx_trade_execution::IntentState::Cancelled),
        (second, okx_trade_execution::IntentState::Filled),
    ];
    if let Some(intent) = refused_entry {
        expected_intents.push((intent, okx_trade_execution::IntentState::Rejected));
    }
    for (reference, state) in expected_intents {
        let intent = owner
            .lookup_intent(
                account_key.clone(),
                okx_trade_execution::TradeIntentLookup::Reference(reference.clone()),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(intent.state, state);
        assert!(
            owner
                .reservation_receipt(
                    account_key.clone(),
                    reference,
                    okx_trade_execution::CentralReceiptView::ActiveExposure,
                    Instant::now() + Duration::from_secs(3),
                )
                .await
                .unwrap()
                .is_none()
        );
    }
    for (operation, expected) in durable_receipts {
        let receipt = owner
            .operation(
                Instant::now() + Duration::from_secs(3),
                account_key.clone(),
                operation,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.kind, expected.kind);
        assert_eq!(receipt.request_hash, expected.request_hash);
        assert_eq!(receipt.result_ref, expected.result_ref);
    }
    let mut closed = owner.termination_signal();
    drop(owner);
    tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|v| *v))
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

async fn send_close(
    fixture: &NativeFixture,
    request: TradeRequest,
    order_id: &str,
    quantity: &str,
    position: &str,
    equity: &str,
    scenario: CloseScenario,
) -> (String, TradeRequest) {
    fixture.feed.expect_current_public_clock();
    snapshot(&fixture.feed, equity, position); // close plan
    snapshot(&fixture.feed, equity, position); // final signed position
    fixture.feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/order".into(),
        expected_body: json!({"instId":INSTRUMENT,"tdMode":"cross",
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"sell","posSide":"long",
            "ordType":"ioc","sz":quantity,"px":scenario.price()}),
        raw_response: envelope(
            json!([{"ordId":order_id,"clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}]),
        ),
    });
    fixture.feed.arm_lost_next_create_ack();
    if scenario.automatic() {
        let before = fixture.feed.outbound_posts.lock().unwrap().len();
        Box::pin(fixture.trade.recorded_strategy_turn()).await;
        let id = {
            let posts = fixture.feed.outbound_posts.lock().unwrap();
            assert_eq!(posts.len(), before + 1, "one automatic reducing POST");
            let client = posts.last().unwrap().2["clOrdId"].as_str().unwrap();
            format!("intent_{client}")
        };
        let stored = fixture
            .owner
            .lookup_intent(
                fixture.config.account_key.wire(),
                okx_trade_execution::TradeIntentLookup::Reference(id.clone()),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap()
            .expect("original automatic Close intent");
        assert_eq!(stored.state, okx_trade_execution::IntentState::Unknown);
        assert_eq!(stored.plan.strategy_instance, AUTO_INSTANCE);
        assert_eq!(stored.plan.quantity, quantity.parse::<Decimal>().unwrap());
        assert!(!stored.risk_increase);
        assert_eq!(fixture.feed.unconsumed_reads(), 0);
        let TradeRequest::Close { reference, .. } = request else {
            unreachable!("Close request");
        };
        return (
            id,
            close_request(&stored.idempotency_key, &reference, scenario.expires()),
        );
    }
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, None)
        .await
        .unwrap();
    assert_eq!(
        result["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{result}"
    );
    assert_eq!(fixture.feed.unconsumed_reads(), 0, "{result}");
    (result["intent_id"].as_str().unwrap().to_owned(), request)
}

fn close_request(key: &str, entry: &str, expires_in_ms: u64) -> TradeRequest {
    TradeRequest::Close {
        idempotency_key: key.into(),
        reference: entry.into(),
        expires_in_ms,
    }
}

fn close_order(
    feed: &RecordedAccountHttp,
    order_id: &str,
    at: i64,
    planned: &str,
    filled: &str,
    state: &str,
    price: &str,
) {
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![("instId", INSTRUMENT)],
        json!([{"instId":INSTRUMENT,"ordId":order_id,"clOrdId":"__REQUEST_CL_ORD_ID__",
            "side":"sell","posSide":"long","tdMode":"cross","ordType":"ioc",
            "px":price,"sz":planned,"accFillSz":filled,"avgPx":"1000","state":state,
            "cTime":at.to_string(),"uTime":at.to_string()}]),
    );
}

fn finance_turn(feed: &RecordedAccountHttp, equity: &str, position: &str) {
    snapshot(feed, equity, position);
    snapshot(feed, equity, position);
    history(feed, None);
}

async fn status(fixture: &NativeFixture, id: &str) -> Value {
    let result = fixture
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
        fixture.feed.unconsumed_reads(),
        0,
        "exact named Status: {result}; denied={:?}",
        fixture.feed.denied_routes.lock().unwrap()
    );
    result
}

async fn assert_lot(fixture: &NativeFixture, entry: &str, expected: Decimal) {
    let lots = fixture
        .owner
        .active_lots(
            fixture.config.account_key.wire(),
            INSTRUMENT.into(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert!(
        lots.iter()
            .all(|lot| lot.intent_id.as_deref() == Some(entry))
    );
    assert_eq!(
        lots.iter().map(|lot| lot.remaining_qty).sum::<Decimal>(),
        expected
    );
}

async fn create_entry(fixture: &NativeFixture, automatic: bool) -> String {
    let now = jiff::Timestamp::now().as_millisecond().to_string();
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
            "clOrdId":"__REQUEST_CL_ORD_ID__","side":"buy","posSide":"long",
            "ordType":"limit","sz":"0.1","px":"1000",
            "attachAlgoOrds":[{"attachAlgoClOrdId":"__REQUEST_ATTACH_ALGO_ID__",
                "tpTriggerPxType":"mark","slTriggerPx":"900",
                "slTriggerPxType":"mark","slOrdPx":"-1"}]}),
        raw_response: envelope(json!([{"ordId":OPEN_ORDER,
            "clOrdId":"__REQUEST_CL_ORD_ID__","sCode":"0"}])),
    });
    fixture.feed.arm_lost_next_create_ack();
    let mut request = execute();
    if let TradeRequest::Execute {
        expires_in_ms,
        strategy_instance,
        ..
    } = &mut request
    {
        *expires_in_ms = 10_000;
        if automatic {
            *strategy_instance = AUTO_INSTANCE.into();
        }
    }
    let result = fixture
        .trade
        .trade(&fixture.config.alias, &request, Some(&fixture.authority))
        .await
        .unwrap();
    assert_eq!(
        result["reason_code"], "EXCHANGE_POST_OUTCOME_UNKNOWN",
        "{result}"
    );
    result["intent_id"].as_str().unwrap().to_owned()
}

async fn close_origin(fixture: &NativeFixture, intent: &str) -> Value {
    let receipt = fixture
        .owner
        .operation(
            Instant::now() + Duration::from_secs(3),
            fixture.config.account_key.wire(),
            format!("strategy-close-origin:{intent}"),
        )
        .await
        .unwrap()
        .expect("original automatic reducing origin receipt");
    assert_eq!(receipt.kind, "STRATEGY_CLOSE_ORIGIN");
    serde_json::from_str(&receipt.result_ref).unwrap()
}

async fn register_flat_strategy(fixture: &mut NativeFixture, scenario: CloseScenario) -> String {
    use okx_ipc_contracts::{account_governance::StrategyLimits, trading::StrategyRequest};

    let created = fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::Create {
                idempotency_key: "native_auto_flat_create".into(),
                instance_id: AUTO_INSTANCE.into(),
                definition_id: "close_momentum_v2".into(),
                version: 1,
                parameters: if scenario.explicit_policy() {
                    json!({
                        "rule":{"fast":10,"slow":20},
                        "execution_policy":{
                            "entry_order":"fok","exit_order":"ioc",
                            "entry_slippage_bps":4,"exit_slippage_bps":8,
                            "stop_distance_bps":50,"expires_in_ms":15000
                        }
                    })
                } else {
                    json!({"fast":10,"slow":20})
                },
                instruments: vec![INSTRUMENT.into()],
                timeframe_ms: AUTO_TIMEFRAME,
                budget_usd: "1".into(),
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    fixture.authority.state.revision += 1;
    let revision = fixture.authority.state.revision;
    fixture.authority.state.accounts[0].policy_revision = revision;
    fixture.authority.state.accounts[0].strategies = vec![StrategyLimits {
        id: AUTO_INSTANCE.into(),
        enabled: true,
        allocated_capital_usdt: "10".into(),
        max_modelled_loss_usdt: "1".into(),
        max_daily_realized_loss_usdt: Some("1".into()),
        max_drawdown_ratio: Some("0.2".into()),
    }];
    fixture.authority.issued_at_ms = jiff::Timestamp::now().as_millisecond() as _;
    assert!(fixture.authority.valid());
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap();
    created["data"]["configuration_digest"]
        .as_str()
        .unwrap()
        .into()
}

async fn activate_strategy(
    fixture: &NativeFixture,
    configuration_digest: String,
    short_target: bool,
) {
    use okx_ipc_contracts::trading::{CapitalDirection, StrategyRequest};

    fixture
        .trade
        .strategies(
            &fixture.config.alias,
            &StrategyRequest::CapitalAssign {
                idempotency_key: "native_auto_flat_capital".into(),
                instance_id: AUTO_INSTANCE.into(),
                direction: CapitalDirection::Assign,
                amount_usd: "10".into(),
                expected_authority_revision: fixture.authority.state.revision,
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
                idempotency_key: "native_auto_flat_start".into(),
                instance_id: AUTO_INSTANCE.into(),
                expected_revision: 1,
                configuration_digest,
            },
            Some(&fixture.authority),
        )
        .await
        .unwrap();
    assert_eq!(started["data"]["instance"]["enabled"], true);
    install_target_source(&fixture.trade, short_target).await;
    refresh_flat_entry_evidence(fixture).await;
}

async fn install_target_source(service: &TradeService, short_target: bool) {
    use okx_api::{
        HttpRequest, HttpSend, HttpTransport, OkxEnvironment, OkxPublicClient, RateBudget,
        RawHttpResponse, Region,
    };
    // Equal prices request Flat; a lower last close requests Short under
    // the same installed v2 definition. The source remains constant across
    // the full transition; no same-bar history is rewritten.
    struct TargetCloses {
        short_target: bool,
    }
    impl HttpTransport for TargetCloses {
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
            assert_eq!(boundary % AUTO_TIMEFRAME, 0);
            let rows = (1..=100)
                .map(|n| {
                    let close = if self.short_target && n == 1 {
                        "999"
                    } else {
                        "1000"
                    };
                    json!([
                        (boundary - n * AUTO_TIMEFRAME).to_string(),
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
    let client = OkxPublicClient::with_http_transport(
        OkxEnvironment::new(Region::Global, false),
        RateBudget::new(),
        Arc::new(TargetCloses { short_target }),
    )
    .unwrap();
    service
        .set_live_source(okx_market_runtime::live_source::LiveCandleSource::new(
            okx_market_runtime::market_bootstrap::MarketBootstrapper::new(client),
        ))
        .await;
}
