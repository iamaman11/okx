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
        store.phase_finished(
            *id,
            phase,
            u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            result.is_ok(),
        );
    }
    result
}

pub(super) async fn reconcile(
    execution: &ExecutionRuntime,
    private_ws: &PrivateWsHandle,
    until: Instant,
    input: AccountNavSnapshot,
    valuation_positions: StoreResult<Vec<ValuationPosition>>,
    fx: UsdConversionEvidence,
    trace: &Option<(Arc<crate::finance_trace::FinanceTrace>, u64)>,
) -> StoreResult<()> {
    let (owner, account) = execution.store.scope();
    let complete = input.complete;
    let now = input.as_of;
    let generation = input.generation;
    let source = input.source_ref.clone();
    let mut account_nav_committed = false;
    if complete {
        match measured(
            trace,
            "fill_projection",
            owner.project_pending_fills(account.into(), 1000),
        )
        .await
        {
            Ok(_) => {}
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED")) => {
                let positions = valuation_positions
                    .as_ref()
                    .map_err(|_| StoreError::Invalid("FUTURES_TERMINAL_POSITION_UNPROVEN"))?;
                // This point describes account money only. Strategy NAV
                // remains incomplete until all pending projections finish.
                owner
                    .project_account_nav(account.into(), input.clone())
                    .await?;
                account_nav_committed = true;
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
                    reconcile_pending_delivery(execution, private_ws, generation, until, evidence),
                )
                .await?;
                owner.project_pending_fills(account.into(), 1000).await?;
            }
            Err(error) => return Err(error),
        }
        measured(
            trace,
            "funding_attribution",
            owner.attribute_pending_funding(account.into(), fx.clone(), 100),
        )
        .await?;
        measured(
            trace,
            "stop_resolution",
            owner.resolve_source_stop(
                deadline(),
                account.into(),
                "usd-conversion-unavailable".into(),
                fx.source_digest.clone(),
            ),
        )
        .await?;
    }
    // The owner's original ProjectAccountNav performs cashflow reads, page
    // construction and ingest in one transaction. Never split its internal
    // timing into invented CashFlows/Build/Commit measurements.
    if !account_nav_committed {
        measured(
            trace,
            "account_nav_projection",
            owner.project_account_nav(account.into(), input),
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
            owner.capital_state(account.into(), now, deadline()),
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
        Err(StoreError::Invalid(reason)) => reason.into(),
        Err(e) => return Err(e),
    };
    if !committed {
        let previous = if no_strategy_capital && gap.is_empty() {
            measured(
                trace,
                "cursor_read",
                owner.source_cursor(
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
    let (family, expiry) = instrument.rsplit_once('-').ok_or_else(invalid)?;
    if !matches!(family, "BTC-USDT" | "ETH-USDT") || expiry.len() != 6 || posted <= 0 {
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
    if !expiry.bytes().all(|b| b.is_ascii_digit())
        || (kind == FuturesEventPriceKind::Delivery && date_suffix != expiry)
        || (kind == FuturesEventPriceKind::DailySettlement && date_suffix.as_str() >= expiry)
    {
        return Err(invalid());
    }
    Ok(at)
}

async fn reconcile_pending_delivery(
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
    let source = owner
        .pending_futures_delivery(account.into(), until)
        .await?
        .ok_or(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"))?;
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
        .reconcile_futures_delivery(account.into(), region, source.side, events, evidence)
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
}
