//! Finite external observations for the original Native fill/Close owners.
use super::*;

pub(crate) const INSTRUMENT: &str = "BTC-USDT-SWAP";
pub(crate) const OPEN_ORDER: &str = "native-filled-open-001";
pub(super) const CLOSE_ORDER: &str = "native-filled-close-001";
pub(crate) const STOP: &str = "900000002";

/// Direction of the existing recorded derivative lifecycle, not another executor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LifecycleSide {
    Long,
    Short,
}

impl LifecycleSide {
    pub(super) fn position(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::Short => "short",
        }
    }

    pub(super) fn entry(self) -> &'static str {
        match self {
            Self::Long => "buy",
            Self::Short => "sell",
        }
    }

    pub(super) fn exit(self) -> &'static str {
        match self {
            Self::Long => "sell",
            Self::Short => "buy",
        }
    }

    pub(super) fn entry_type(self) -> &'static str {
        match self {
            Self::Long => "limit",
            Self::Short => "post_only",
        }
    }

    pub(super) fn stop(self) -> &'static str {
        match self {
            Self::Long => "900",
            Self::Short => "1100",
        }
    }

    pub(super) fn exit_price(self) -> &'static str {
        match self {
            Self::Long => "999",
            Self::Short => "1001",
        }
    }

    fn subtype(self, side: &str) -> &'static str {
        match (self, side) {
            (Self::Long, "buy") => "3",
            (Self::Short, "sell") => "4",
            (Self::Long, "sell") => "5",
            (Self::Short, "buy") => "6",
            _ => panic!("invalid recorded execution direction"),
        }
    }
}

/// Test-only phase observations for the selected clock-sensitive financial
/// lifecycle witnesses. A typed identity fixes both the receipt filename and the exact
/// libtest witness; no caller-controlled path or account data is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClockFixture {
    FilledCloseReopen,
    StoppedClose,
    EmergencyClose,
    LateFeeRebate,
    MultiSwapLong,
    MultiSwapShort,
    MultiDatedLong,
    MultiDatedShort,
}

impl ClockFixture {
    const ALL: [Self; 8] = [
        Self::FilledCloseReopen,
        Self::StoppedClose,
        Self::EmergencyClose,
        Self::LateFeeRebate,
        Self::MultiSwapLong,
        Self::MultiSwapShort,
        Self::MultiDatedLong,
        Self::MultiDatedShort,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::FilledCloseReopen => "filled_close_reopen",
            Self::StoppedClose => "stopped_close",
            Self::EmergencyClose => "emergency_close",
            Self::LateFeeRebate => "late_fee_rebate",
            Self::MultiSwapLong => "multi_swap_long",
            Self::MultiSwapShort => "multi_swap_short",
            Self::MultiDatedLong => "multi_dated_long",
            Self::MultiDatedShort => "multi_dated_short",
        }
    }

    const fn witness(self) -> &'static str {
        match self {
            Self::FilledCloseReopen => {
                "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_filled_close_settlement_release_and_cold_reopen"
            }
            Self::StoppedClose => {
                "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_stop_after_fill_blocks_open_but_closes_and_releases"
            }
            Self::EmergencyClose => {
                "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_failed_stop_emergency_close_and_verified_remediation"
            }
            Self::LateFeeRebate => {
                "accounts::native_trade_contracts::native_fee_correction::risk_book_contract_native_late_fee_rebate_and_bound_breach_use_immutable_revisions"
            }
            Self::MultiSwapLong => {
                "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_reduce_across_two_original_orders"
            }
            Self::MultiSwapShort => {
                "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_short_reduce_across_two_original_orders"
            }
            Self::MultiDatedLong => {
                "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_long_reduce_across_two_original_orders"
            }
            Self::MultiDatedShort => {
                "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_short_reduce_across_two_original_orders"
            }
        }
    }
}

pub(super) struct ClockPhaseTimings {
    fixture: ClockFixture,
    started: std::time::Instant,
    previous_ms: u64,
    phases: Vec<serde_json::Value>,
}

impl ClockPhaseTimings {
    pub(super) fn new(fixture: ClockFixture) -> Self {
        let started = std::time::Instant::now();
        Self {
            fixture,
            started,
            previous_ms: 0,
            phases: Vec::new(),
        }
    }

    pub(super) fn mark(&mut self, phase: &'static str) {
        let now = std::time::Instant::now();
        let cumulative_ms = u64::try_from(now.duration_since(self.started).as_millis())
            .expect("bounded finance phase timer");
        self.phases.push(serde_json::json!({
            "phase": phase,
            // Subtract the same integer epoch, so sum(wall_ms) always equals
            // the final cumulative_ms even for sub-millisecond phases.
            "wall_ms": cumulative_ms - self.previous_ms,
            "cumulative_ms": cumulative_ms,
        }));
        self.previous_ms = cumulative_ms;
    }

    pub(super) fn finish(self) {
        // Ordinary Cargo tests produce no telemetry side effects. The current
        // financial collector supplies BOTH variables for its private run dir;
        // a partial environment is an explicit failure, never a silent skip.
        let (dir, run_id) = match (
            std::env::var_os("OKX_NATIVE_ACCEPTANCE_WORKLOAD_DIR"),
            std::env::var_os("OKX_NATIVE_ACCEPTANCE_RUN_ID"),
        ) {
            (None, None) => return,
            (Some(dir), Some(run_id)) => (dir, run_id),
            _ => panic!("INCOMPLETE_FINANCIAL_PHASE_RECEIPT_CONTEXT"),
        };
        let run_id = run_id
            .to_str()
            .expect("financial acceptance run ID is UTF-8");
        assert!(!run_id.is_empty(), "EMPTY_FINANCIAL_PHASE_RECEIPT_RUN_ID");
        assert!(!self.phases.is_empty(), "EMPTY_FINANCIAL_PHASE_TIMINGS");
        let receipt = serde_json::json!({
            "schema": "okx.finance.clock-phase/v1",
            "run_id": run_id,
            "test": self.fixture.slug(),
            "witness": self.fixture.witness(),
            "phases": self.phases,
        });
        let bytes = serde_json::to_vec(&receipt).expect("SERIALIZE_FINANCIAL_PHASE_RECEIPT");
        assert!(bytes.len() < 16 * 1024, "FINANCIAL_PHASE_RECEIPT_TOO_LARGE");
        let path =
            std::path::Path::new(&dir).join(format!("finance-phase-{}.json", self.fixture.slug()));
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .expect("CREATE_UNIQUE_FINANCIAL_PHASE_RECEIPT");
        file.write_all(&bytes)
            .expect("WRITE_FINANCIAL_PHASE_RECEIPT");
        file.write_all(b"\n")
            .expect("FINALIZE_FINANCIAL_PHASE_RECEIPT");
    }
}

/// Exercise the original production campaign-readiness refresh while a
/// different account is deliberately held at an external HTTP boundary.
/// `opened_market` stops bootstrap maintenance before installing finite market
/// transcripts; without this scoped continuation a slow CI executor makes
/// the real five-second SQL readiness fence expire during the test itself.
/// This never changes the clock, source generations, balances or safety rules.
pub(crate) fn keep_captured_readiness_current(
    fixture: &NativeFixture,
) -> (watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let service = fixture.trade.clone();
    let authority = fixture.authority.clone();
    let (stop, mut stopped) = watch::channel(false);
    let task = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut identity_unavailable_since: Option<Instant> = None;
        loop {
            tokio::select! {
                _ = stopped.changed() => {
                    if *stopped.borrow() { break; }
                }
                _ = tick.tick() => {
                    let result = service
                        .install_captured_empty_campaign_opening(
                            &authority,
                            Instant::now() + Duration::from_secs(4),
                        )
                        .await;
                    match result {
                        Ok(()) => identity_unavailable_since = None,
                        // The six original history cursors advance on a separate
                        // two-second source turn. A sliding `now - 2s` cutoff
                        // can briefly overtake that verified watermark; the
                        // production owner correctly refuses to refresh it.
                        // Retry on the next real capture, never fabricate a
                        // cursor or relax the five-second readiness fence.
                        Err(reason) if reason == "ENTRY_BASELINE_CAPTURE_PENDING" => {}
                        // The original SQL owner can temporarily miss its
                        // two-second configured-campaign read under Windows
                        // contention (the opening bootstrap already retries
                        // this exact refusal). Do not infer success: retry on
                        // the existing tick for at most eight wall seconds.
                        Err(reason) if reason == "FINANCE_CAMPAIGN_IDENTITY_UNAVAILABLE" => {
                            let since = identity_unavailable_since.get_or_insert_with(Instant::now);
                            assert!(
                                since.elapsed() < Duration::from_secs(8),
                                "original captured campaign readiness failed: {reason}"
                            );
                        }
                        Err(reason) => panic!("original captured campaign readiness failed: {reason}"),
                    }
                }
            }
        }
    });
    (stop, task)
}

pub(crate) async fn stop_captured_readiness(
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
) {
    // Preserve the original worker panic (if any), not a secondary SendError.
    let _ = stop.send(true);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
}

pub(crate) async fn opened_market(
    fixture: &mut NativeFixture,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    Arc<RecordedWsConnector>,
    okx_market_runtime::PublicWsHandle,
) {
    opened_market_with_public_client(fixture, None).await
}

pub(super) async fn opened_market_with_public_client(
    fixture: &mut NativeFixture,
    client: Option<okx_api::OkxPublicClient>,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
    Arc<RecordedWsConnector>,
    okx_market_runtime::PublicWsHandle,
) {
    install_fixture_opening(fixture).await;
    let (market, public, socket) = raw_market_with_public_client(client);
    let mut updates = public.subscribe_market_updates();
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(async move {
        market.run(stopped).await.unwrap();
    });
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
                .is_ok()
            {
                break;
            }
            updates.changed().await.unwrap();
        }
    })
    .await
    .expect("original raw public market parser");
    *fixture.market_boundary.market.lock().unwrap() = Some((socket.clone(), public.clone()));
    fixture.trade = Arc::new(TradeService::new(
        fixture.registry.clone(),
        public.clone(),
        NativeRiskClient::local(NativeFinanceRisk::from_owner(fixture.owner.clone())),
    ));
    fixture
        .trade
        .update_governance(&fixture.authority)
        .await
        .unwrap_or_else(|reason| panic!("NATIVE_FINANCE_ENTRY_FAILED reason={reason}"));
    (stop, task, socket, public)
}

pub(crate) async fn install_fixture_opening(fixture: &NativeFixture) {
    // `fixture()` has already connected the complete governed cohort and
    // committed all six independently captured history frontiers. Invoke the
    // exact strict policy application and captured-source opening producer
    // used by recovery_turn; do not depend on its retry/backoff schedule as
    // fixture synchronization. Neither path grants an unverified opening.
    // No background maintenance producer races this SQL installation.
    NativeFinanceRisk::from_owner(fixture.owner.clone())
        .apply_governance(&fixture.authority)
        .await
        .expect("strict original finance policy applied before opening");
    // The production financial SQL owner requires a nonempty *completed*
    // opening interval: `through = now - 2s` must exceed the campaign's
    // durable inception. The old background scheduler incidentally supplied
    // this delay, but an immediate explicit call does not. Wait only for the
    // remaining real time, measured from the owner's original receipt, and
    // retain the unchanged SQL window validation.
    let started_at_ms = fixture
        .owner
        .campaign_summary(fixture.campaign.clone())
        .await
        .expect("original finance owner returns durable campaign inception")
        .campaign_started_at_ms
        .expect("strict governance has established campaign inception");
    let observed_ms = u64::try_from(jiff::Timestamp::now().as_millisecond())
        .expect("positive native fixture wall-clock millis");
    let earliest_opening_ms = started_at_ms.saturating_add(2_050);
    if earliest_opening_ms > observed_ms {
        tokio::time::sleep(Duration::from_millis(earliest_opening_ms - observed_ms)).await;
    }
    // Account capture is independently scheduled every two seconds. Each
    // outer attempt waits for that real source owner to cover a fixed point
    // in the original opening interval. Recomputing this point on every poll
    // would chase the moving clock and could miss completed captures on a
    // contended Windows runner. The production installation still performs
    // its own fresh-cutoff validation, so this is not a readiness grant.
    let opening_until = Instant::now() + Duration::from_secs(8);
    loop {
        let through_ms = jiff::Timestamp::now()
            .as_millisecond()
            .saturating_sub(1_900);
        tokio::time::timeout_at(opening_until.into(), async {
            loop {
                let state = match fixture
                    ._account
                    .execution
                    .store
                    .source_capture_state(Instant::now() + Duration::from_secs(2))
                    .await
                {
                    Ok(state) => state,
                    // This is a read-only SQL-owner queue *start* deadline,
                    // not an observation of a missing or healthy frontier.
                    // Under contended Windows libtest scheduling, a poll may
                    // expire before it starts. Retry only that exact typed
                    // queue refusal inside the EXISTING eight-second fixture
                    // envelope; do not change the production two-second
                    // per-read budget or manufacture a successful capture.
                    Err(error) if retryable_source_capture_queue_wait(&error) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        continue;
                    }
                    Err(error) => panic!("original account source state unreadable: {error:?}"),
                };
                let complete = [
                    state.cursors.spot.as_ref(),
                    state.cursors.margin.as_ref(),
                    state.cursors.swap.as_ref(),
                    state.cursors.futures.as_ref(),
                    state.cursors.options.as_ref(),
                    state.cursors.bills.as_ref(),
                ]
                .into_iter()
                .all(|cursor| {
                    cursor.is_some_and(|cursor| {
                        cursor.generation > 0
                            && cursor.cursor.is_empty()
                            && cursor.coverage_gaps.is_empty()
                            && cursor.watermark >= through_ms
                    })
                });
                if complete {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("six real captured source frontiers cover the opening interval");
        match fixture
            .trade
            .install_captured_empty_campaign_opening(
                &fixture.authority,
                Instant::now() + Duration::from_secs(4),
            )
            .await
        {
            Ok(()) => break,
            // A read of complete cursors is not atomic with the production
            // opening call: `through = now - 2s` advances meanwhile. The
            // independent SQL owner's configured-campaign read can also fail
            // within its unchanged two-second lookup deadline under Windows
            // test-runner contention; the public error covers other SQL owner
            // failures too, so it never constitutes a readiness proof.
            // The authenticated whole-account census is captured separately
            // from six historical source frontiers. Its NAV read floor may
            // briefly precede the opening cutoff, even when those frontiers
            // are complete. Retry that exact strict census refusal too; the
            // production RiskBook still rejects every incomplete opening.
            // All retries use the SAME original finance owner within the
            // unchanged eight-second fixture window.
            Err(reason)
                if matches!(
                    reason.as_str(),
                    "ENTRY_BASELINE_CAPTURE_PENDING"
                        | "FINANCE_CAMPAIGN_IDENTITY_UNAVAILABLE"
                        | "COMPLETE_ACCOUNT_CENSUS_UNPROVEN"
                ) =>
            {
                assert!(
                    Instant::now() < opening_until,
                    "original source/campaign owner never recovered: {reason}"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(reason) => panic!("production captured-source opening failed: {reason}"),
        }
    }
    assert!(
        fixture
            .owner
            .campaign_summary(fixture.campaign.clone())
            .await
            .expect("finance owner accepts captured opening readback")
            .opening
            .is_some(),
        "production opening must be durably visible in the original finance owner"
    );
}

fn retryable_source_capture_queue_wait(error: &okx_trade_execution::StoreError) -> bool {
    matches!(
        error,
        okx_trade_execution::StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE")
    )
}

#[test]
fn source_read_fixture_retry_is_exact_and_never_accepts_other_finance_errors() {
    use okx_trade_execution::StoreError;

    assert!(retryable_source_capture_queue_wait(&StoreError::Invalid(
        "UNIFIED_FINANCE_QUEUE_DEADLINE"
    )));
    for denial in [
        "UNIFIED_FINANCE_QUEUE_FULL",
        "SOURCE_CURSOR_REGRESSION",
        "UNIFIED_FINANCE_QUEUE_OWNER_GONE",
        "SOURCE_CAPTURE_UNAVAILABLE",
    ] {
        assert!(
            !retryable_source_capture_queue_wait(&StoreError::Invalid(denial)),
            "only the read queue start deadline permits bounded retry: {denial}"
        );
    }
    assert!(!retryable_source_capture_queue_wait(&StoreError::Io(
        std::io::Error::other("disk read failed")
    )));
}

pub(super) fn get(
    feed: &RecordedAccountHttp,
    actor: &str,
    path: &str,
    query: Vec<(&str, &str)>,
    data: Value,
) {
    feed.expect_get(RecordedGet {
        access_key: actor.into(),
        path: path.into(),
        required_query: query
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
        raw_response: envelope(data),
    });
}

/// The positive dated lifecycle transcript reports an already completed venue
/// fill and bill before the subsequent account observation. These are distinct
/// source milliseconds even when the real Windows clock has not ticked between
/// constructing the two raw responses. Do not shift production clocks or
/// explicit negative/replay event timestamps.
pub(super) fn recorded_fill_before_snapshot(instrument: &str) -> i64 {
    let at = jiff::Timestamp::now().as_millisecond();
    let contract = okx_trade_execution::finance::LinearUsdtContract::parse(instrument).unwrap();
    if contract.fill_partition() == "FUTURES" {
        at.checked_sub(1)
            .expect("preceding recorded venue millisecond")
    } else {
        at
    }
}

/// One independently timestamped balance and position snapshot. Repetition is
/// explicit at the caller: each item names a real production assessment.
pub(crate) fn snapshot(feed: &RecordedAccountHttp, equity: &str, quantity: &str) {
    snapshot_for_instrument(feed, INSTRUMENT, equity, quantity);
}

pub(super) fn snapshot_for_instrument(
    feed: &RecordedAccountHttp,
    instrument: &str,
    equity: &str,
    quantity: &str,
) {
    snapshot_for_side(feed, instrument, equity, quantity, LifecycleSide::Long);
}

pub(super) fn snapshot_for_side(
    feed: &RecordedAccountHttp,
    instrument: &str,
    equity: &str,
    quantity: &str,
    direction: LifecycleSide,
) {
    let product = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .fill_partition();
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    get(
        feed,
        "fixture-observer-a",
        "/api/v5/account/balance",
        vec![],
        json!([{
        "totalEq":equity,"adjEq":equity,"uTime":at,"details":[{"ccy":"USDT","eq":equity,
        "liab":"0","availEq":equity,"availBal":equity,"eqUsd":equity,"uTime":at}]}]),
    );
    let positions = if quantity == "0" {
        json!([])
    } else {
        json!([{
        "instType":product,"instId":instrument,"posSide":direction.position(),"pos":quantity,
        "mgnMode":"cross","avgPx":"1000","markPx":"1000","uTime":at}])
    };
    get(
        feed,
        "fixture-observer-a",
        "/api/v5/account/positions",
        vec![],
        positions,
    );
}

/// Exactly one production monetary capture turn, five original partitions and
/// one independently signed bill page. Later turns may be empty incremental
/// windows; immutable prior fills and bills remain in the original SQL owner.
pub(crate) fn history(feed: &RecordedAccountHttp, execution: Option<(&str, &str, &str, i64)>) {
    history_for_instrument(feed, INSTRUMENT, execution);
}

pub(super) fn history_for_instrument(
    feed: &RecordedAccountHttp,
    instrument: &str,
    execution: Option<(&str, &str, &str, i64)>,
) {
    history_for_side(feed, instrument, execution, LifecycleSide::Long);
}

pub(super) fn history_for_side(
    feed: &RecordedAccountHttp,
    instrument: &str,
    execution: Option<(&str, &str, &str, i64)>,
    direction: LifecycleSide,
) {
    history_amount_sources(
        feed,
        execution,
        "0.1",
        "-0.0005",
        true,
        "__REQUEST_CL_ORD_ID__",
        instrument,
        direction,
    );
}

pub(super) fn history_amount(
    feed: &RecordedAccountHttp,
    execution: Option<(&str, &str, &str, i64)>,
    size: &str,
    fee: &str,
) {
    history_amount_for_side(feed, execution, size, fee, LifecycleSide::Long);
}

pub(super) fn history_amount_for_side(
    feed: &RecordedAccountHttp,
    execution: Option<(&str, &str, &str, i64)>,
    size: &str,
    fee: &str,
    direction: LifecycleSide,
) {
    history_amount_for_contract(feed, INSTRUMENT, execution, size, fee, direction);
}

pub(super) fn history_amount_for_contract(
    feed: &RecordedAccountHttp,
    instrument: &str,
    execution: Option<(&str, &str, &str, i64)>,
    size: &str,
    fee: &str,
    direction: LifecycleSide,
) {
    history_amount_sources(
        feed,
        execution,
        size,
        fee,
        true,
        "__REQUEST_CL_ORD_ID__",
        instrument,
        direction,
    );
}

/// A real fill page whose independent fee bill has not arrived yet.
pub(super) fn history_unbilled_amount(
    feed: &RecordedAccountHttp,
    execution: (&str, &str, &str, i64),
    size: &str,
    fee: &str,
) {
    history_amount_sources(
        feed,
        Some(execution),
        size,
        fee,
        false,
        "__REQUEST_CL_ORD_ID__",
        INSTRUMENT,
        LifecycleSide::Long,
    );
}

/// Reconnect transcripts must carry the venue's original client identity,
/// not a placeholder requiring an ACK in the new transport's memory.
pub(super) fn history_amount_for_client(
    feed: &RecordedAccountHttp,
    execution: (&str, &str, &str, i64),
    size: &str,
    fee: &str,
    client: &str,
) {
    history_amount_sources(
        feed,
        Some(execution),
        size,
        fee,
        true,
        client,
        INSTRUMENT,
        LifecycleSide::Long,
    );
}

#[allow(clippy::too_many_arguments)] // One exact external execution and its independently billed fee.
fn history_amount_sources(
    feed: &RecordedAccountHttp,
    execution: Option<(&str, &str, &str, i64)>,
    size: &str,
    fee: &str,
    bill_available: bool,
    client: &str,
    instrument: &str,
    direction: LifecycleSide,
) {
    let product = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .fill_partition();
    let (fills, mut bills) = match execution {
        Some((order, event, side, at)) => {
            let subtype = direction.subtype(side);
            (
                json!([{"instType":product,"instId":instrument,
                "tradeId":format!("{event}-trade"),"ordId":order,"clOrdId":client,
                "billId":format!("{event}-bill"),"subType":subtype,"side":side,"posSide":direction.position(),
                "fillPx":"1000","fillSz":size,"fillPnl":"0","fee":fee,"feeCcy":"USDT",
                "ts":at.to_string(),"fillTime":at.to_string()}]),
                if bill_available {
                    json!([{"billId":format!("{event}-bill"),"instType":product,"instId":instrument,
                "ordId":order,"tradeId":format!("{event}-trade"),"clOrdId":client,
                "ccy":"USDT","type":"2","subType":subtype,"balChg":fee,
                "fee":fee,"pnl":"0","ts":at.to_string()}])
                } else {
                    json!([])
                },
            )
        }
        None => (json!([]), json!([])),
    };
    if product == "FUTURES"
        && let Some(row) = bills.get_mut(0)
    {
        row["mgnMode"] = json!("cross");
        row["sz"] = json!(size);
        row["px"] = json!("1000");
    }
    for partition in ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"] {
        get(
            feed,
            "fixture-executor-a",
            "/api/v5/trade/fills-history",
            vec![("instType", partition)],
            if partition == product {
                fills.clone()
            } else {
                json!([])
            },
        );
    }
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/account/bills-archive",
        vec![],
        bills,
    );
}

pub(crate) fn order(feed: &RecordedAccountHttp, id: &str, side: &str, at: i64) {
    order_for_instrument(feed, INSTRUMENT, id, side, at);
}

pub(super) fn order_for_instrument(
    feed: &RecordedAccountHttp,
    instrument: &str,
    id: &str,
    side: &str,
    at: i64,
) {
    order_for_side(feed, instrument, id, side, at, LifecycleSide::Long);
}

pub(super) fn order_for_side(
    feed: &RecordedAccountHttp,
    instrument: &str,
    id: &str,
    side: &str,
    at: i64,
    direction: LifecycleSide,
) {
    order_cumulative_for_instrument(feed, instrument, id, side, at, "filled", "0.1", direction);
}

pub(super) fn order_cumulative(
    feed: &RecordedAccountHttp,
    id: &str,
    side: &str,
    at: i64,
    state: &str,
    cumulative_size: &str,
) {
    order_cumulative_for_instrument(
        feed,
        INSTRUMENT,
        id,
        side,
        at,
        state,
        cumulative_size,
        LifecycleSide::Long,
    );
}

#[allow(clippy::too_many_arguments)] // Exact recorded venue order fields.
fn order_cumulative_for_instrument(
    feed: &RecordedAccountHttp,
    instrument: &str,
    id: &str,
    side: &str,
    at: i64,
    state: &str,
    cumulative_size: &str,
    direction: LifecycleSide,
) {
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/trade/order",
        vec![("instId", instrument)],
        json!([{
        "instId":instrument,"ordId":id,"clOrdId":"__REQUEST_CL_ORD_ID__","side":side,
        "posSide":direction.position(),"tdMode":"cross","ordType":if side == direction.entry() {direction.entry_type()} else {"ioc"},
        "px":if side == direction.entry() {"1000"} else {direction.exit_price()},"sz":"0.1","accFillSz":cumulative_size,
        "avgPx":"1000","state":state,"cTime":at.to_string(),"uTime":at.to_string()}]),
    );
}

pub(crate) fn protection(feed: &RecordedAccountHttp, client: &str) {
    protection_for_instrument(feed, INSTRUMENT, client);
}

pub(super) fn protection_for_instrument(
    feed: &RecordedAccountHttp,
    instrument: &str,
    client: &str,
) {
    protection_for_side(feed, instrument, client, LifecycleSide::Long);
}

pub(super) fn protection_for_side(
    feed: &RecordedAccountHttp,
    instrument: &str,
    client: &str,
    direction: LifecycleSide,
) {
    get(
        feed,
        "fixture-executor-a",
        "/api/v5/trade/order-algo",
        vec![("algoClOrdId", client)],
        json!([{
        "instId":instrument,"algoId":STOP,"algoClOrdId":client,"state":"live","sz":"0.1",
        "side":direction.exit(),"posSide":direction.position(),"tdMode":"cross","ordType":"conditional",
        "slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"}]),
    );
}

pub(crate) async fn capture(fixture: &NativeFixture) {
    capture_at(fixture, "ordinary").await;
}

pub(super) async fn capture_at(fixture: &NativeFixture, phase: &'static str) {
    if let Err(error) = crate::source_capture::capture_account_sources_measured(
        &fixture._account.observer,
        &fixture._account.private_ws,
        &fixture._account.execution,
    )
    .await
    {
        let reason = crate::source_capture::failure_code(&error);
        if let crate::AgentError::Store(okx_trade_execution::StoreError::FuturesBillCutoff(
            evidence,
        )) = &error
        {
            eprintln!(
                "NATIVE_FINANCE_SOURCE_ORDER bill_at_ms={} snapshot_cutoff_ms={}",
                evidence.bill_at_ms, evidence.snapshot_cutoff_ms
            );
        }
        panic!("NATIVE_FINANCE_CAPTURE_FAILED phase={phase} reason={reason}");
    }
    let (risk, stops) = fixture
        .owner
        .financial_readiness(
            fixture.config.account_key.wire(),
            None,
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert!(
        risk.nav_complete,
        "NATIVE_FINANCE_CAPTURE_FAILED phase={phase} reason=CAPTURE_NAV_INCOMPLETE"
    );
    assert!(
        stops == 0,
        "NATIVE_FINANCE_CAPTURE_FAILED phase={phase} reason=CAPTURE_PROJECTION_STOP_PRESENT"
    );
}

/// Publish one finite original instruments-channel frame through the existing
/// PublicWsCoordinator. The observation revision, not timestamp inequality,
/// acknowledges parsing; content and generation must remain unchanged.
pub(super) async fn publish_original_instrument_reference(
    socket: &RecordedWsConnector,
    public: &okx_market_runtime::PublicWsHandle,
) {
    let before = public.instrument_rules(INSTRUMENT).await.unwrap();
    let before_revision = public.reference_revision();
    socket.send_public_frame(
        json!({
            "arg":{"channel":"instruments","instType":"SWAP"},
            "data":[{"instType":"SWAP","instId":"BTC-USDT-SWAP",
                "instFamily":"BTC-USDT","uly":"BTC-USDT","state":"live",
                "ruleType":"normal","settleCcy":"USDT","tickSz":"0.1",
                "lotSz":"0.01","minSz":"0.01","maxLmtSz":"1000",
                "maxMktSz":"1000","ctType":"linear","ctVal":"0.01",
                "ctValCcy":"BTC","groupId":"4","lever":"20"}]
        })
        .to_string(),
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            // The real coordinator increments this existing revision after
            // parsing each reference publication. Its millisecond wall clock
            // can legitimately be identical for consecutive frames (the first
            // interval tick is immediate). A timestamp inequality is not ACK.
            if public.reference_revision() > before_revision {
                let current = public.instrument_rules(INSTRUMENT).await.unwrap();
                assert_eq!(public.reference_revision(), before_revision + 1);
                assert_eq!(current.reference_generation, before.reference_generation);
                let current_at = current
                    .source_received_at
                    .parse::<jiff::Timestamp>()
                    .unwrap();
                let before_at = before
                    .source_received_at
                    .parse::<jiff::Timestamp>()
                    .unwrap();
                assert!(current_at >= before_at);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("finite original instruments frame must be parsed");
}

/// Capture and advance the original campaign to the completed SQL frontier.
/// The caller controls timer capture and instrument-specific market delivery.
pub(super) async fn refresh_flat_campaign(fixture: &NativeFixture, phase: &'static str) {
    let capture_started = Instant::now();
    capture_at(fixture, phase).await;
    let capture_elapsed_ms = capture_started.elapsed().as_millis();
    let refresh_started = Instant::now();
    fixture
        .trade
        .install_captured_empty_campaign_opening(
            &fixture.authority,
            refresh_started + Duration::from_secs(4),
        )
        .await
        .unwrap_or_else(|reason| {
            panic!(
                "original campaign readiness before first Execute: {reason}; capture_ms={capture_elapsed_ms} refresh_ms={}",
                refresh_started.elapsed().as_millis()
            )
        });
}

/// Refresh the original flat account evidence before its first independent
/// Execute. Every observation passes through the production owners; no
/// readiness, reference timestamp or book sequence is fabricated.
pub(crate) async fn refresh_flat_entry_evidence(fixture: &NativeFixture) {
    refresh_flat_campaign(fixture, "ordinary").await;
    let (socket, public) = fixture
        .market_boundary
        .market
        .lock()
        .unwrap()
        .clone()
        .expect("original public market owner is installed");
    publish_original_instrument_reference(&socket, &public).await;
    fixture
        .market_boundary
        .market_updates_expected
        .store(3, Ordering::SeqCst);
    fixture
        .market_boundary
        .publish_market_observation(Instant::now() + Duration::from_secs(3))
        .await;
}

pub(super) async fn close_market(
    socket: &RecordedWsConnector,
    public: &okx_market_runtime::PublicWsHandle,
) {
    // Historical callers use exactly two inventory-triggered observations.
    close_market_after_recorded_updates(socket, public, 2).await;
}

pub(super) async fn close_market_after_recorded_updates(
    socket: &RecordedWsConnector,
    public: &okx_market_runtime::PublicWsHandle,
    prior_updates: usize,
) {
    close_market_for_instrument(socket, public, prior_updates, INSTRUMENT).await;
}

pub(super) async fn close_market_for_instrument(
    socket: &RecordedWsConnector,
    public: &okx_market_runtime::PublicWsHandle,
    prior_updates: usize,
    instrument: &str,
) {
    let contract = okx_trade_execution::finance::LinearUsdtContract::parse(instrument).unwrap();
    let product = contract.fill_partition();
    let index = format!("{}-USDT", contract.base_asset());
    // The raw snapshot starts at books seqId=10. Every subsequent recorded
    // market observation advances this same parser-owned contiguous sequence.
    // The first Execute may need finite additional observations on slow CI;
    // its Close must continue from the actual last parsed book frame.
    let prior_updates = i64::try_from(prior_updates).expect("bounded recorded market updates");
    let previous_sequence = 10_i64
        .checked_add(prior_updates)
        .expect("bounded previous Close books sequence");
    let sequence = previous_sequence
        .checked_add(1)
        .expect("bounded next Close books sequence");
    let at = jiff::Timestamp::now().as_millisecond().to_string();
    let mut parsed = public.subscribe_market_updates();
    socket.send_public_frame(
        json!({"arg":{"channel":"tickers","instId":instrument},"data":[{
        "instType":product,"instId":instrument,"last":"1000","lastSz":"1","askPx":"1000",
        "askSz":"10","bidPx":"999.9","bidSz":"10","ts":at}]})
        .to_string(),
    );
    socket.send_public_frame(
        json!({"arg":{"channel":"mark-price","instId":instrument},"data":[{
        "instType":product,"instId":instrument,"markPx":"1000","ts":at}]})
        .to_string(),
    );
    socket.send_public_frame(
        json!({"arg":{"channel":"index-tickers","instId":index},"data":[{
        "instId":index,"idxPx":"1000","ts":at}]})
        .to_string(),
    );
    socket.send_public_frame(
        json!({"arg":{"channel":"books","instId":instrument},"action":"update","data":[{
        "asks":[["1000","10","0","1"]],"bids":[["999.9","10","0","1"]],
        "seqId":sequence,"prevSeqId":previous_sequence,"ts":at}]})
        .to_string(),
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            parsed.changed().await.unwrap();
            if public
                .risk_fresh_snapshot(
                    instrument,
                    jiff::Timestamp::now().as_millisecond() as u64,
                    2000,
                    180000,
                    jiff::Timestamp::now().to_string(),
                )
                .await
                .is_ok_and(|snapshot| snapshot.order_book.seq_id == Some(sequence))
            {
                break;
            }
        }
    })
    .await
    .expect("single named Close market observation reaches its exact sequence");
}

pub(super) fn cleanup(feed: &RecordedAccountHttp, stop_client: &str) {
    cleanup_for_instrument(feed, stop_client, INSTRUMENT);
}

pub(super) fn cleanup_for_instrument(
    feed: &RecordedAccountHttp,
    stop_client: &str,
    instrument: &str,
) {
    cleanup_for_side(feed, stop_client, instrument, LifecycleSide::Long);
}

pub(super) fn cleanup_for_side(
    feed: &RecordedAccountHttp,
    stop_client: &str,
    instrument: &str,
    direction: LifecycleSide,
) {
    cleanup_stop_for_side(feed, STOP, stop_client, "0.1", instrument, direction);
}

pub(super) fn cleanup_stop_for_side(
    feed: &RecordedAccountHttp,
    algo_id: &str,
    stop_client: &str,
    quantity: &str,
    instrument: &str,
    direction: LifecycleSide,
) {
    cleanup_stop_with_peers(
        feed,
        (algo_id, stop_client, quantity),
        &[],
        instrument,
        direction,
    );
}

// Model only the targeted cancel; all other live stops remain in the
// independently signed inventory until their own cancellation occurs.
pub(super) fn cleanup_stop_with_peers(
    feed: &RecordedAccountHttp,
    stop: (&str, &str, &str),
    peers: &[(&str, &str, &str)],
    instrument: &str,
    direction: LifecycleSide,
) {
    let (algo_id, _, _) = stop;
    let product = okx_trade_execution::finance::LinearUsdtContract::parse(instrument)
        .unwrap()
        .fill_partition();
    let mut before = vec![];
    let mut after = vec![];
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
            let query = vec![
                ("instType".into(), kind.into()),
                ("ordType".into(), order_type.into()),
                ("limit".into(), "100".into()),
            ];
            let page = |data| RecordedGet {
                access_key: "fixture-observer-a".into(),
                path: "/api/v5/trade/orders-algo-pending".into(),
                required_query: query.clone(),
                raw_response: envelope(data),
            };
            let row = |(id, client, quantity): (&str, &str, &str)| {
                json!({
                    "instType":product,"instId":instrument,"algoId":id,"algoClOrdId":client,
                    "ordType":"conditional","state":"live","side":direction.exit(),"posSide":direction.position(),"tdMode":"cross",
                    "sz":quantity,"slTriggerPx":direction.stop(),"slTriggerPxType":"mark","slOrdPx":"-1"
                })
            };
            let remaining: Vec<_> = if kind == product && order_type == "conditional" {
                peers.iter().copied().map(row).collect()
            } else {
                vec![]
            };
            let mut original = remaining.clone();
            if kind == product && order_type == "conditional" {
                original.push(row(stop));
            }
            before.push(page(json!(original)));
            after.push(page(json!(remaining)));
        }
    }
    feed.expect_causal_algo_inventory(algo_id, before, after);
    feed.expect_current_public_clock();
    feed.expect_post(RecordedPost {
        access_key: "fixture-executor-a".into(),
        path: "/api/v5/trade/cancel-algos".into(),
        expected_body: json!([{"instId":instrument,"algoId":algo_id}]),
        raw_response: envelope(json!([{"algoId":algo_id,"sCode":"0"}])),
    });
}

#[cfg(test)]
mod clock_phase_tests {
    use super::*;

    #[test]
    fn clock_phase_receipts_have_distinct_fixed_safe_identities() {
        let mut slugs = std::collections::BTreeSet::new();
        let mut witnesses = std::collections::BTreeSet::new();
        for fixture in ClockFixture::ALL {
            let slug = fixture.slug();
            assert!(slug.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'));
            assert!(slugs.insert(slug));
            assert!(witnesses.insert(fixture.witness()));
            assert!(
                fixture
                    .witness()
                    .starts_with("accounts::native_trade_contracts::")
            );
        }
        assert_eq!(slugs.len(), ClockFixture::ALL.len());
        assert_eq!(witnesses.len(), ClockFixture::ALL.len());
    }

    #[test]
    fn clock_phase_deltas_sum_to_the_same_monotonic_epoch() {
        let mut timings = ClockPhaseTimings::new(ClockFixture::FilledCloseReopen);
        for phase in ["fixture_setup", "market_open", "shutdown"] {
            timings.mark(phase);
        }
        let mut elapsed = 0_u64;
        for sample in &timings.phases {
            elapsed += sample["wall_ms"].as_u64().unwrap();
            assert_eq!(sample["cumulative_ms"].as_u64(), Some(elapsed));
        }
        assert_eq!(timings.phases.len(), 3);
    }
}
