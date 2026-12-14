//! Native capture composition; financial rules remain in the original SQL owner.
use super::*;

// These are elapsed public-operation timings, including queue admission.
// They are NOT SQL owner/transaction timings; those remain unobserved here.
async fn measured<T>(
    trace: &Option<(Arc<crate::finance_trace::FinanceTrace>, u64)>,
    phase: &'static str,
    operation: impl std::future::Future<Output = StoreResult<T>>,
) -> StoreResult<T> {
    if let Some((store, id)) = trace {
        store.phase_started(*id, phase);
    }
    let started = Instant::now();
    let result = operation.await;
    if let Some((store, id)) = trace {
        if let Err(StoreError::FuturesBillCutoff(evidence)) = &result {
            store.futures_bill_cutoff(*id, *evidence);
        }
        store.phase_finished(
            *id,
            phase,
            u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            result.is_ok(),
        );
    }
    result
}

pub(super) struct Projection {
    pub input: AccountNavSnapshot,
    pub empty_history: Option<(Instant, Box<CapturedHistoryBatch>)>,
}

pub(super) async fn reconcile(
    execution: &ExecutionRuntime,
    private_ws: &PrivateWsHandle,
    until: Instant,
    projection: Projection,
    valuation_positions: StoreResult<Vec<ValuationPosition>>,
    fx: UsdConversionEvidence,
    trace: &Option<(Arc<crate::finance_trace::FinanceTrace>, u64)>,
) -> StoreResult<()> {
    let (owner, account) = execution.store.scope();
    let Projection {
        input,
        empty_history,
    } = projection;
    let complete = input.complete;
    let now = input.as_of;
    let generation = input.generation;
    let source = input.source_ref.clone();
    if complete {
        let joined = empty_history.is_some();
        let project = async {
            if let Some((deadline, history)) = empty_history {
                owner
                    .project_empty_capture_nav(
                        deadline,
                        account.into(),
                        *history,
                        input.clone(),
                        fx.clone(),
                    )
                    .await
            } else {
                owner
                    .project_complete_capture_nav(until, account.into(), input.clone(), fx.clone())
                    .await
            }
        };
        let result = measured(trace, "complete_capture_nav", project).await;
        // A combined turn has no prior history commit. Fence its generation
        // again before reporting success or requesting lifecycle evidence.
        if joined
            && matches!(
                &result,
                Ok(()) | Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"))
            )
            && private_ws.status().await.connection_generation != generation as u64
        {
            return Err(StoreError::Invalid("SOURCE_GENERATION_CHANGED"));
        }
        match result {
            Ok(()) => {}
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED")) => {
                let positions = valuation_positions
                    .as_ref()
                    .map_err(|_| StoreError::Invalid("FUTURES_TERMINAL_POSITION_UNPROVEN"))?;
                // Ordinary fills have committed; the FUTURES branch retains
                // its original account NAV and external evidence boundary.
                owner
                    .project_account_nav(until, account.into(), input)
                    .await?;
                let evidence = StrategyValuationEvidence {
                    account_key: account.into(),
                    account_nav_source: source.clone(),
                    as_of: now,
                    conversion: fx.clone(),
                    venue_positions: positions.clone(),
                };
                measured(
                    trace,
                    "futures_delivery",
                    reconcile_pending_lifecycle(execution, private_ws, generation, until, evidence),
                )
                .await?;
                owner
                    .project_pending_fills(until, account.into(), 1000)
                    .await?;
                measured(
                    trace,
                    "funding_attribution",
                    owner.attribute_pending_funding(until, account.into(), fx.clone(), 100),
                )
                .await?;
                measured(
                    trace,
                    "stop_resolution",
                    owner.resolve_source_stop(
                        source_sql_deadline(until),
                        account.into(),
                        "usd-conversion-unavailable".into(),
                        fx.source_digest.clone(),
                    ),
                )
                .await?;
            }
            Err(error) => return Err(error),
        }
    } else {
        measured(
            trace,
            "account_nav_projection",
            owner.project_account_nav(until, account.into(), input),
        )
        .await?;
    }
    let strategy_cursor = SourceCursor {
        source: "strategy_valuation".into(),
        stream_partition: "account".into(),
        cursor: String::new(),
        watermark: now,
        generation,
        coverage_gaps: String::new(),
    };
    let mut committed = false;
    let mut no_strategy_capital = false;
    let strategy_result = if !complete {
        Err(StoreError::Invalid("FINANCIAL_BACKFILL_PENDING"))
    } else {
        match measured(
            trace,
            "capital",
            owner.capital_state(account.into(), now, source_sql_deadline(until)),
        )
        .await
        {
            Ok(capital) if capital.strategy_principal_usd.is_empty() => {
                no_strategy_capital = true;
                Ok(())
            }
            Ok(_) => match valuation_positions {
                Ok(venue_positions) => {
                    // Preserve the legacy distinction: Invalid becomes a
                    // coverage gap; other storage errors abort this capture.
                    match measured(
                        trace,
                        "strategy_valuation",
                        owner.commit_reconciled_strategy_nav_with_cursor(
                            until,
                            account.into(),
                            StrategyValuationEvidence {
                                account_key: account.into(),
                                account_nav_source: source,
                                as_of: now,
                                conversion: fx,
                                venue_positions,
                            },
                            strategy_cursor.clone(),
                        ),
                    )
                    .await
                    {
                        Ok(_) => {
                            committed = true;
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        }
    };
    let gap = match strategy_result {
        Ok(()) => String::new(),
        Err(
            error @ StoreError::Invalid(
                "UNIFIED_FINANCE_QUEUE_DEADLINE"
                | "UNIFIED_FINANCE_QUEUE_FULL"
                | "UNIFIED_FINANCE_WORKER_STOPPED"
                | "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY",
            ),
        ) => return Err(error),
        Err(StoreError::Invalid(reason)) => reason.into(),
        Err(e) => return Err(e),
    };
    if !committed {
        let previous = if no_strategy_capital && gap.is_empty() {
            measured(
                trace,
                "cursor_read",
                owner.source_cursor(
                    until,
                    account.into(),
                    "strategy_valuation".into(),
                    "account".into(),
                ),
            )
            .await?
        } else {
            None
        };
        if strategy_cursor_refresh_needed(no_strategy_capital, &gap, previous.as_ref(), generation)
        {
            measured(
                trace,
                "cursor_commit",
                owner.ingest_source_page(
                    until,
                    account.into(),
                    IngestPage {
                        cursor: Some(SourceCursor {
                            coverage_gaps: gap,
                            ..strategy_cursor
                        }),
                        ..Default::default()
                    },
                ),
            )
            .await?;
        }
    }
    Ok(())
}

// OKX BTC/ETH USDT expiry contracts settle at 08:00 UTC. This computes a
// request address only: the actual public event must exist at that time.
// Never substitute a nearest price or move a late bill to another day.
fn lifecycle_event_at(
    instrument: &str,
    kind: okx_trade_execution::FuturesEventPriceKind,
    posted: i64,
) -> StoreResult<i64> {
    use okx_trade_execution::FuturesEventPriceKind;
    let invalid = || StoreError::Invalid("FUTURES_LIFECYCLE_EVENT_TIME_UNPROVEN");
    let contract =
        okx_trade_execution::finance::LinearUsdtContract::parse(instrument).ok_or_else(invalid)?;
    let expiry = contract.expiry().ok_or_else(invalid)?;
    if !matches!(contract.base_asset(), "BTC" | "ETH") || posted <= 0 {
        return Err(invalid());
    }
    let at = posted.div_euclid(86_400_000) * 86_400_000 + 28_800_000;
    if at > posted {
        return Err(invalid());
    }
    let date = Timestamp::from_millisecond(at)
        .map_err(|_| invalid())?
        .to_zoned_datetime(TimeZone::UTC);
    let date_suffix = format!(
        "{:02}{:02}{:02}",
        date.year() % 100,
        date.month(),
        date.day()
    );
    if (kind == FuturesEventPriceKind::Delivery && date_suffix != expiry)
        || (kind == FuturesEventPriceKind::DailySettlement && date_suffix.as_str() >= expiry)
    {
        return Err(invalid());
    }
    Ok(at)
}

async fn reconcile_pending_lifecycle(
    execution: &ExecutionRuntime,
    private_ws: &PrivateWsHandle,
    generation: i64,
    until: Instant,
    evidence: StrategyValuationEvidence,
) -> StoreResult<usize> {
    use okx_trade_execution::{
        FuturesEventPriceKind, FuturesEventPriceSource, FuturesLifecycleAddress,
        FuturesSourceRegion,
    };
    let (owner, account) = execution.store.scope();
    let Some(source) = owner
        .pending_futures_delivery(account.into(), until)
        .await?
    else {
        let current = private_ws.status().await;
        if !current.logged_in
            || i64::try_from(current.connection_generation).ok() != Some(generation)
        {
            return Err(StoreError::Invalid("SOURCE_GENERATION_CHANGED"));
        }
        if Instant::now() >= until {
            return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_DEADLINE"));
        }
        return owner
            .reconcile_futures_active(until, account.into(), evidence)
            .await;
    };
    let environment = execution.environment;
    let region = match environment.region {
        okx_api::Region::Global => FuturesSourceRegion::Global,
        okx_api::Region::Eea => FuturesSourceRegion::Eea,
        okx_api::Region::UsAu => FuturesSourceRegion::UsAu,
    };
    let api = okx_api::PublicDataApi::new(execution.clock.public_client());
    let mut events = Vec::with_capacity(source.bills.len());
    for (bill_id, kind, posted) in source.bills {
        let event_at_ms = lifecycle_event_at(&source.instrument_id, kind, posted)?;
        match owner
            .futures_event_price(
                account.into(),
                region,
                source.instrument_id.clone(),
                kind,
                event_at_ms,
                until,
            )
            .await
        {
            Ok(_) => {}
            Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_NOT_FOUND")) => {
                let public_kind = match kind {
                    FuturesEventPriceKind::DailySettlement => {
                        okx_api::FuturesPriceKind::DailySettlement
                    }
                    FuturesEventPriceKind::Delivery => okx_api::FuturesPriceKind::Delivery,
                };
                let captured = tokio::time::timeout_at(
                    until.into(),
                    api.futures_price_captured(public_kind, &source.instrument_id, event_at_ms),
                )
                .await
                .map_err(|_| StoreError::Invalid("FUTURES_PRICE_SOURCE_DEADLINE"))?
                .map_err(|_| StoreError::Invalid("FUTURES_PRICE_SOURCE_UNAVAILABLE"))?;
                if captured.environment != environment {
                    return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_CONFLICT"));
                }
                owner
                    .record_futures_event_price(
                        until,
                        account.into(),
                        FuturesEventPriceSource {
                            kind,
                            region,
                            demo: environment.demo,
                            instrument_id: captured.instrument_id,
                            event_at_ms: captured.event_at_ms,
                            price: captured.price,
                            raw_response: captured.raw_body,
                            http_status: captured.http_delivery.response_status,
                            transport_send_invocations: captured
                                .http_delivery
                                .transport_send_invocations,
                            response_body_bytes: captured.http_delivery.response_body_bytes,
                        },
                    )
                    .await?;
            }
            Err(error) => return Err(error),
        }
        events.push(FuturesLifecycleAddress {
            bill_id,
            event_at_ms,
        });
    }
    let current = private_ws.status().await;
    if !current.logged_in || i64::try_from(current.connection_generation).ok() != Some(generation) {
        return Err(StoreError::Invalid("SOURCE_GENERATION_CHANGED"));
    }
    if Instant::now() >= until {
        return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_DEADLINE"));
    }
    owner
        .reconcile_futures_delivery(until, account.into(), region, source.side, events, evidence)
        .await
}

#[cfg(test)]
mod futures_capture_tests {
    use super::*;
    use okx_trade_execution::FuturesEventPriceKind::{DailySettlement, Delivery};

    #[test]
    fn exact_scheduled_address_is_not_a_nearest_price() {
        let at = Timestamp::from_str("2026-12-25T08:00:00Z")
            .unwrap()
            .as_millisecond();
        assert_eq!(
            lifecycle_event_at("BTC-USDT-261225", Delivery, at + 1).unwrap(),
            at
        );
        assert!(lifecycle_event_at("BTC-USDT-261225", Delivery, at - 1).is_err());
        assert!(lifecycle_event_at("BTC-USDT-261225", DailySettlement, at + 1).is_err());
        assert_eq!(
            lifecycle_event_at("ETH-USDT-261225", DailySettlement, at - 86_400_000 + 1).unwrap(),
            at - 86_400_000
        );
        assert!(lifecycle_event_at("BTC-USDT-261225", Delivery, at + 86_400_000).is_err());
        assert!(lifecycle_event_at("XRP-USDT-261225", Delivery, at).is_err());
    }

    // The existing recorded account fixture owns a real SQL worker and a
    // logged-in private WS. Only the public price transport is substituted.
    // These are synthetic history timestamps, not a live venue observation.
    struct DeliveryPrice {
        instrument: String,
        at: i64,
        reads: std::sync::atomic::AtomicUsize,
    }

    impl okx_api::HttpTransport for DeliveryPrice {
        fn send(&self, request: okx_api::HttpRequest, _until: Instant) -> okx_api::HttpSend<'_> {
            Box::pin(async move {
                assert_eq!(request.method(), "GET");
                assert_eq!(
                    request.url().path(),
                    "/api/v5/public/delivery-exercise-history"
                );
                assert!(!request.headers().contains_key("ok-access-key"));
                let query: std::collections::BTreeMap<_, _> =
                    request.url().query_pairs().into_owned().collect();
                assert_eq!(query["instFamily"], "BTC-USDT");
                assert_eq!(query["instType"], "FUTURES");
                assert_eq!(query["after"], (self.at + 1).to_string());
                self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(okx_api::RawHttpResponse {
                    status: okx_api::HttpStatusCode::OK,
                    headers: Default::default(),
                    body: serde_json::to_vec(&serde_json::json!({
                        "code":"0",
                        "data":[{"ts":self.at.to_string(),"details":[{
                            "insId":self.instrument,"px":"110","type":"delivery"
                        }]}]
                    }))
                    .unwrap(),
                })
            })
        }
    }

    #[tokio::test]
    async fn automatic_delivery_fetches_exact_price_but_refuses_unowned_history() {
        use crate::accounts::native_trade_contracts::fixture::fixture;
        use okx_trade_execution::{
            CapturedBill, CapturedBillPage, CapturedFill, CapturedFillPage, FuturesBillSource,
            FuturesFillSource, FuturesSourceRegion,
        };
        use std::sync::atomic::Ordering;

        let fixture = Box::pin(fixture()).await;
        let gate = fixture._account.recorded_capture_gate.write().await;
        let owner = &fixture.owner;
        let account = fixture.config.account_key.wire();
        let state = fixture
            ._account
            .execution
            .store
            .source_capture_state(deadline())
            .await
            .unwrap();
        let generation = i64::try_from(
            fixture
                ._account
                .private_ws
                .status()
                .await
                .connection_generation,
        )
        .unwrap();
        // An event strictly after the fixture's original flat opening.
        let at = (state.initialized_at.div_euclid(86_400_000) + 1) * 86_400_000 + 28_800_000;
        let date = Timestamp::from_millisecond(at)
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC);
        let instrument = format!(
            "BTC-USDT-{:02}{:02}{:02}",
            date.year() % 100,
            date.month(),
            date.day()
        );
        let as_of = at + 2;
        let cursor = |source: &str, partition: &str| SourceCursor {
            source: source.into(),
            stream_partition: partition.into(),
            cursor: String::new(),
            watermark: as_of,
            generation,
            coverage_gaps: String::new(),
        };
        let fx = UsdConversionEvidence {
            observed_at: as_of,
            source_digest: "f".repeat(64),
            usd_per_currency: std::collections::BTreeMap::from([
                ("USD".into(), Decimal::ONE),
                ("USDT".into(), Decimal::ONE),
            ]),
        };
        owner
            .ingest_captured_fills(
                Instant::now() + Duration::from_secs(10),
                account.clone(),
                CapturedFillPage {
                    partition: "FUTURES".into(),
                    cursor: cursor("fills", "FUTURES"),
                    rows: vec![CapturedFill {
                        fill: Fill {
                            fill_id: format!("{instrument}:external-trade:external-order"),
                            instrument_id: instrument.clone(),
                            trade_id: "external-trade".into(),
                            exchange_order_id: "external-order".into(),
                            intent_id: None,
                            time: at - 2,
                            qty: Decimal::ONE,
                            price: Decimal::from(100),
                            fee: Decimal::ZERO,
                            currency: "USDT".into(),
                            side: "buy".into(),
                        },
                        client_order_id: "external-client".into(),
                        bill_id: "external-open-bill".into(),
                        instrument_type: "FUTURES".into(),
                        sub_type: "3".into(),
                        position_side: "long".into(),
                        futures_source: Some(FuturesFillSource {
                            reported_fill_pnl: "0".into(),
                            reported_fill_time_ms: (at - 2).to_string(),
                            reported_timestamp_ms: (at - 1).to_string(),
                        }),
                    }],
                },
                fx.clone(),
            )
            .await
            .unwrap();
        let opening = CapturedBill {
            bill_id: "external-open-bill".into(),
            client_order_id: "external-client".into(),
            order_id: "external-order".into(),
            instrument_id: instrument.clone(),
            trade_id: "external-trade".into(),
            bill_type: "2".into(),
            bill_sub_type: "3".into(),
            currency: "USDT".into(),
            time: at - 1,
            fee: Some(Decimal::ZERO),
            pnl: Some(Decimal::ZERO),
            balance_change: Some(Decimal::ZERO),
            futures_source: Some(FuturesBillSource {
                instrument_type: "FUTURES".into(),
                margin_mode: "cross".into(),
                reported_size: "1".into(),
                reported_price: "100".into(),
                reported_pnl: "0".into(),
                reported_fee: "0".into(),
                reported_balance_change: "0".into(),
                reported_position_balance_change: String::new(),
                reported_position_balance: String::new(),
                reported_balance: String::new(),
            }),
        };
        let mut delivery = opening.clone();
        delivery.bill_id = "external-delivery-bill".into();
        delivery.client_order_id.clear();
        delivery.order_id.clear();
        delivery.trade_id.clear();
        delivery.bill_type = "3".into();
        delivery.bill_sub_type = "112".into();
        delivery.time = at + 1;
        delivery.pnl = Some(Decimal::from(10));
        delivery.balance_change = Some(Decimal::from(10));
        let source = delivery.futures_source.as_mut().unwrap();
        source.reported_price = "110".into();
        source.reported_pnl = "10".into();
        source.reported_balance_change = "10".into();
        owner
            .ingest_captured_bills(
                Instant::now() + Duration::from_secs(10),
                account.clone(),
                CapturedBillPage {
                    cursor: cursor("bills", "account"),
                    rows: vec![opening, delivery],
                },
                fx.clone(),
            )
            .await
            .unwrap();
        for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
            owner
                .ingest_source_page(
                    std::time::Instant::now() + std::time::Duration::from_secs(10),
                    account.clone(),
                    IngestPage {
                        cursor: Some(cursor("fills", partition)),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        let transport = Arc::new(DeliveryPrice {
            instrument: instrument.clone(),
            at,
            reads: std::sync::atomic::AtomicUsize::new(0),
        });
        let environment = fixture._account.execution.environment;
        let rest = okx_api::OkxRestClient::with_http_transport(
            environment,
            okx_api::Credentials::new("test-key".into(), "test-secret".into(), "pass".into())
                .unwrap(),
            okx_api::RateBudget::new(),
            transport.clone(),
        )
        .unwrap();
        let runtime = ExecutionRuntime::from_client(
            fixture._account.execution.store.clone(),
            rest,
            environment,
            fixture._account.execution.uid().into(),
        );
        let nav = AccountNavSnapshot {
            as_of,
            generation,
            source_version: format!("{generation}:recorded-terminal"),
            source_ref: "recorded-terminal-snapshot".into(),
            equity_usd: Decimal::from(110),
            balances: vec![("USDT".into(), Decimal::from(110))],
            complete: true,
        };
        let until = Instant::now() + Duration::from_secs(10);
        let result = Box::pin(reconcile(
            &runtime,
            &fixture._account.private_ws,
            until,
            Projection {
                input: nav.clone(),
                empty_history: None,
            },
            Ok(Vec::new()),
            fx.clone(),
            &None,
        ))
        .await;
        assert!(
            matches!(
                result,
                Err(StoreError::Invalid("FUTURES_HISTORY_OWNER_UNVERIFIED"))
            ),
            "unexpected automatic reconciliation outcome: {result:?}"
        );
        assert_eq!(transport.reads.load(Ordering::SeqCst), 1);
        let receipt = owner
            .futures_event_price(
                account.clone(),
                FuturesSourceRegion::Global,
                instrument.clone(),
                Delivery,
                at,
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(receipt.price, Decimal::from(110));
        let retry = reconcile_pending_lifecycle(
            &runtime,
            &fixture._account.private_ws,
            generation,
            Instant::now() + Duration::from_secs(10),
            StrategyValuationEvidence {
                account_key: account.clone(),
                account_nav_source: nav.source_ref,
                as_of,
                conversion: fx,
                venue_positions: Vec::new(),
            },
        )
        .await;
        assert!(matches!(
            retry,
            Err(StoreError::Invalid("FUTURES_HISTORY_OWNER_UNVERIFIED"))
        ));
        assert_eq!(transport.reads.load(Ordering::SeqCst), 1);
        assert!(
            owner
                .pending_futures_delivery(account.clone(), deadline())
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            owner
                .active_lots(account, instrument, deadline())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(fixture.feed.outbound_posts.lock().unwrap().is_empty());
        drop(runtime);
        drop(gate);
        fixture.finish().await;
    }
}
