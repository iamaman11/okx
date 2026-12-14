//! Incremental post-T0 exchange facts. The account worker commits each page with its cursor.
use crate::{
    AgentError, AgentResult,
    account_bootstrap::{AccountBootstrapError, AccountBootstrapper},
    execution_runtime::ExecutionRuntime,
};
use jiff::{Span, Timestamp, tz::TimeZone};
use okx_api::{AccountBill, FillHistory, MarketDataApi, PublicIndexTicker};
use okx_market_runtime::PrivateWsHandle;
use okx_trade_execution::{
    AccountNavSnapshot, Fill, IngestPage, SourceCursor, StoreError, StoreResult,
    StrategyValuationEvidence, UsdConversionEvidence, ValuationPosition,
    account_worker::CapturedHistoryBatch,
};
use rust_decimal::Decimal;
use sha2::Digest;
use std::{
    collections::BTreeSet,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
#[path = "source_capture_native_nav.rs"]
mod native_nav;

// A test can stop its own capture after durable raw facts, before projection.
// Task-local scope cannot pause another account or a background capture.
#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_AFTER_HISTORY: Arc<tokio::sync::Notify>;
}

fn invalid(reason: &str) -> AgentError {
    AgentError::FinancialCaptureTask(reason.into())
}

/// One safe projection of the original source error for runtime and witnesses.
pub(crate) fn failure_code(error: &AgentError) -> &str {
    let safe = |code: &str| {
        !code.is_empty()
            && code.len() <= 96
            && code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    };
    match error {
        AgentError::FinancialCaptureTask(code) if safe(code) => code.as_str(),
        AgentError::Store(error) => error
            .invalid_reason()
            .filter(|code| safe(code))
            .unwrap_or("ACCOUNT_SOURCE_SQL_FAILURE"),
        AgentError::Okx(_) => "EXCHANGE_SOURCE_UNAVAILABLE",
        _ => "SOURCE_CAPTURE_FAILED",
    }
}

pub(crate) fn snapshot_failure_code(error: &AccountBootstrapError) -> &'static str {
    match error {
        AccountBootstrapError::PermissionRejected => "ACCOUNT_PERMISSION_REJECTED",
        AccountBootstrapError::Api(_) => "ACCOUNT_API_UNAVAILABLE",
        AccountBootstrapError::Normalize(_) => "ACCOUNT_SNAPSHOT_NORMALIZATION_FAILED",
        AccountBootstrapError::SourceDeadline => "ACCOUNT_SOURCE_DEADLINE_EXCEEDED",
        AccountBootstrapError::SpotCashSource(reason) => reason,
    }
}
fn d(s: &str) -> StoreResult<Decimal> {
    Decimal::from_str(s).map_err(|_| StoreError::Invalid("SOURCE_DECIMAL_INVALID"))
}
fn source_optional_decimal(value: &str) -> StoreResult<Option<Decimal>> {
    if value.is_empty() {
        Ok(None)
    } else {
        d(value).map(Some)
    }
}
// An absent amount on a real fill or a funding bill is UNKNOWN, not a zero
// commission or zero cashflow. Other bill types explicitly permit empty PnL.
fn required_d(s: &str, reason: &'static str) -> StoreResult<Decimal> {
    if s.is_empty() {
        Err(StoreError::Invalid(reason))
    } else {
        d(s)
    }
}
#[cfg(test)]
fn bill_pnl(sub_type: &str, value: &str) -> StoreResult<Decimal> {
    okx_trade_execution::captured_bill_pnl(sub_type, source_optional_decimal(value)?)
}
#[cfg(test)]
fn residual_bill_component(
    bill_type: &str,
    pnl: &str,
    fee: &str,
) -> StoreResult<Option<&'static str>> {
    okx_trade_execution::captured_bill_residual_component(
        bill_type,
        source_optional_decimal(pnl)?,
        source_optional_decimal(fee)?,
    )
}
fn ts(s: &str) -> StoreResult<i64> {
    s.parse()
        .map_err(|_| StoreError::Invalid("SOURCE_TIMESTAMP_INVALID"))
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

// Preserve the local SQL admission cap without restarting the capture turn.
fn source_sql_deadline(until: Instant) -> Instant {
    deadline().min(until)
}
/// Single-cycle phase timings; source and ledger timestamps stay independent.
#[derive(Clone, Debug, Default)]
pub struct CapturePhaseTimings {
    pub observer_and_cursors_ms: u64,
    pub history_and_ingest_ms: u64,
    pub nav_reconciliation_ms: u64,
    /// Time this NAV job waited in the existing FIFO SQL queue.
    pub nav_sql_queue_wait_ms: Option<u64>,
    /// Actual on-owner execution of this NAV job, excluding queue wait.
    pub nav_sql_owner_ms: Option<u64>,
}

/// Returned only after the full financial capture succeeds.
pub struct CaptureCompleted {
    pub snapshot: okx_observation::AccountSnapshot,
    pub phases: CapturePhaseTimings,
}

#[cfg(test)]
use okx_trade_execution::AccountSourceCursors as CaptureCursors;

/// Preserve the source partition and its own durable cursor as one argument.
struct FillHistorySource {
    partition: &'static str,
    cursor: Option<SourceCursor>,
}

fn phase_elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

// With no allocated strategy capital, a prior gap-free cursor for the same
// source generation already proves NOT_APPLICABLE. Rewriting its watermark
// every NAV cycle forces an unnecessary second synchronous SQLite commit.
// A new generation, missing cursor or previous gap must still be persisted.
fn strategy_cursor_refresh_needed(
    no_strategy_capital: bool,
    gap: &str,
    previous: Option<&SourceCursor>,
    generation: i64,
) -> bool {
    !no_strategy_capital
        || !gap.is_empty()
        || previous.is_none_or(|c| c.generation != generation || !c.coverage_gaps.is_empty())
}

/// The ordinary OKX fills-history and bills-archive endpoints are limited
/// to the last three calendar months. Do not silently certify empty history
/// when a first capture or a resumed page starts outside that venue window.
/// A one-day safety margin avoids claiming the ambiguous boundary as proven.
/// Older campaign history requires an independently verified archival source.
fn verify_history_retrieval_window(begin: i64, now: i64) -> AgentResult<()> {
    let current =
        Timestamp::from_millisecond(now).map_err(|_| invalid("HISTORY_WINDOW_TIME_INVALID"))?;
    let retention_floor = current
        .to_zoned_datetime(TimeZone::UTC)
        .checked_sub(Span::new().months(3))
        .map_err(|_| invalid("HISTORY_WINDOW_TIME_INVALID"))?
        .timestamp()
        .as_millisecond()
        .checked_add(86_400_000)
        .ok_or_else(|| invalid("HISTORY_WINDOW_TIME_INVALID"))?;
    if begin <= 0 || begin > now {
        return Err(invalid("HISTORY_WINDOW_TIME_INVALID"));
    }
    if begin < retention_floor {
        return Err(invalid("HISTORY_OUTSIDE_EXCHANGE_RETENTION_NOT_PROVEN"));
    }
    Ok(())
}

#[derive(Clone)]
struct Window {
    completed_through: i64,
    begin: i64,
    end: i64,
    after: String,
}
impl Window {
    fn resume(cursor: Option<&SourceCursor>, t0: i64, now: i64) -> AgentResult<Self> {
        if let Some(c) = cursor
            && !c.cursor.is_empty()
        {
            let p = c.cursor.split('|').collect::<Vec<_>>();
            if p.len() != 3 {
                return Err(invalid("SOURCE_CURSOR_INVALID"));
            }
            return Ok(Self {
                completed_through: c.watermark,
                begin: p[0].parse().map_err(|_| invalid("SOURCE_CURSOR_INVALID"))?,
                end: p[1].parse().map_err(|_| invalid("SOURCE_CURSOR_INVALID"))?,
                after: p[2].into(),
            });
        }
        // One millisecond overlap is intentional; immutable source keys deduplicate boundaries.
        Ok(Self {
            completed_through: cursor.map_or(t0, |c| c.watermark),
            begin: cursor
                .map_or(t0, |c| c.watermark.max(t0))
                .saturating_sub(1)
                .max(t0),
            end: now,
            after: String::new(),
        })
    }
    fn cursor(
        &self,
        source: &str,
        partition: &str,
        generation: i64,
        last_id: Option<&str>,
        complete: bool,
    ) -> StoreResult<SourceCursor> {
        let id = last_id.unwrap_or("");
        if !complete && (id.is_empty() || id == self.after) {
            return Err(StoreError::Invalid("SOURCE_PAGINATION_STALLED"));
        }
        Ok(SourceCursor {
            source: source.into(),
            stream_partition: partition.into(),
            cursor: if complete {
                String::new()
            } else {
                format!("{}|{}|{id}", self.begin, self.end)
            },
            watermark: if complete {
                self.end
            } else {
                self.completed_through
            },
            generation,
            coverage_gaps: if complete {
                String::new()
            } else {
                "BACKFILL_PENDING".into()
            },
        })
    }
}
/// One fixed capture turn. The same authenticated source window, generation
/// and monotonic no-send deadline must be used by all six monetary streams.
#[derive(Clone, Copy)]
struct CaptureTurn {
    t0: i64,
    now: i64,
    generation: i64,
    until: Instant,
}

// An account-local permit may span I/O to preserve monotonic cursor
// ownership. Queue admission consumes the original financial source budget.
pub(crate) async fn capture_source_permit_until(
    serial: &tokio::sync::Semaphore,
    until: Instant,
) -> AgentResult<tokio::sync::SemaphorePermit<'_>> {
    tokio::time::timeout_at(until.into(), serial.acquire())
        .await
        .map_err(|_| invalid("ACCOUNT_SOURCE_CAPTURE_ADMISSION_DEADLINE"))?
        .map_err(|_| invalid("ACCOUNT_SOURCE_CAPTURE_OWNER_CLOSED"))
}

/// Stable account-snapshot contract also used by trade recovery.
pub async fn capture_account_sources(
    observer: &AccountBootstrapper,
    private_ws: &PrivateWsHandle,
    execution: &ExecutionRuntime,
) -> AgentResult<okx_observation::AccountSnapshot> {
    let completed = capture_account_sources_measured(observer, private_ws, execution).await?;
    Ok(completed.snapshot)
}

/// Source-loop-only measured readback; no change to the recovery contract.
pub async fn capture_account_sources_measured(
    observer: &AccountBootstrapper,
    private_ws: &PrivateWsHandle,
    execution: &ExecutionRuntime,
) -> AgentResult<CaptureCompleted> {
    capture_account_sources_traced(observer, private_ws, execution, None).await
}
pub(crate) async fn capture_account_sources_traced(
    observer: &AccountBootstrapper,
    private_ws: &PrivateWsHandle,
    execution: &ExecutionRuntime,
    trace: Option<(Arc<crate::finance_trace::FinanceTrace>, u64)>,
) -> AgentResult<CaptureCompleted> {
    capture_account_sources_until(
        observer,
        private_ws,
        execution,
        trace,
        Instant::now() + Duration::from_secs(10),
    )
    .await
}

pub(crate) async fn capture_account_sources_until(
    observer: &AccountBootstrapper,
    private_ws: &PrivateWsHandle,
    execution: &ExecutionRuntime,
    trace: Option<(Arc<crate::finance_trace::FinanceTrace>, u64)>,
    until: Instant,
) -> AgentResult<CaptureCompleted> {
    // The periodic financial cycle, TradeService Status and recovery use this
    // same account-local capture admission; only one owns a cursor window.
    // The original ten-second source window includes owner queue admission.
    let capture_until = until.min(Instant::now() + Duration::from_secs(10));
    let _capture_owner =
        capture_source_permit_until(&execution.source_capture_serial, capture_until).await?;
    let initial = private_ws.status().await;
    if !initial.logged_in || initial.connection_generation == 0 {
        return Err(invalid("PRIVATE_SOURCE_NOT_READY"));
    }
    let observer_and_cursors_started = Instant::now();
    if let Some((store, id)) = trace.as_ref() {
        store.phase_started(*id, "observer_and_cursors");
    }
    // Read all six monetary history cursors and the opening time in ONE existing
    // AccountStore job, concurrently with the authenticated venue snapshot.
    // No cursor is advanced here; the individual page ingests still own
    // the durable source coverage and failure/replay semantics.
    let observer_result = tokio::try_join!(
        async {
            // The financial source owner must not treat a LOCAL no-send
            // RateBudget defer as missing account data. Use the same fresh
            // authenticated REST snapshot with finite per-cycle admission;
            // never retry a sent request, fall back to stale state, or change
            // financial SQL/cursor ownership.
            observer
                .snapshot_until(capture_until)
                .await
                .map_err(|error| invalid(snapshot_failure_code(&error)))
        },
        async {
            execution
                .store
                .source_capture_state(source_sql_deadline(capture_until))
                .await
                .map(|state| (state.initialized_at, state.cursors))
                .map_err(AgentError::from)
        },
    );
    if let Some((store, id)) = trace.as_ref() {
        store.phase_finished(
            *id,
            "observer_and_cursors",
            u64::try_from(observer_and_cursors_started.elapsed().as_micros()).unwrap_or(u64::MAX),
            observer_result.is_ok(),
        );
    }
    let (snapshot, (t0, cursors)) = observer_result?;
    let observer_and_cursors_ms = phase_elapsed_ms(observer_and_cursors_started);
    if snapshot.account_uid_fingerprint != execution.uid()
        || !execution
            .verified_uid_matches_until(
                &snapshot.account_uid_fingerprint,
                initial.connection_generation,
                capture_until,
            )
            .await?
    {
        return Err(invalid("ACCOUNT_IDENTITY_MISMATCH"));
    }
    let generation = i64::try_from(initial.connection_generation)
        .map_err(|_| invalid("SOURCE_GENERATION_OVERFLOW"))?;
    let now = jiff::Timestamp::now().as_millisecond();
    let fx_source = format!("{:x}", sha2::Sha256::digest(serde_json::to_vec(&snapshot)?));
    let mut usd_per_currency = std::collections::BTreeMap::new();
    usd_per_currency.insert("USD".into(), Decimal::ONE);
    for b in &snapshot.balance.details {
        if let (Ok(equity), Some(usd)) = (Decimal::from_str(&b.equity), b.equity_usd.as_deref())
            && equity > Decimal::ZERO
            && let Ok(usd) = Decimal::from_str(usd)
            && let Some(rate) = usd.checked_div(equity)
            && rate > Decimal::ZERO
        {
            usd_per_currency.insert(b.currency.clone(), rate);
        }
    }
    let fx = UsdConversionEvidence {
        observed_at: now,
        source_digest: fx_source,
        usd_per_currency,
    };
    // Keep validation errors pending until authenticated history has been
    // persisted. Invalid NAV input must never discard independent pages.
    let nav_input = (|| -> StoreResult<AccountNavSnapshot> {
        let equity_usd = d(&snapshot.balance.total_equity_usd)?;
        for position in &snapshot.positions {
            if let Some(mark) = &position.mark_price {
                d(mark)?;
            }
        }
        let balances = snapshot
            .balance
            .details
            .iter()
            .map(|balance| Ok((balance.currency.clone(), d(&balance.equity)?)))
            .collect::<StoreResult<Vec<_>>>()?;
        Ok(AccountNavSnapshot {
            as_of: now,
            generation,
            source_version: format!("{generation}:{}", snapshot.account_generation),
            source_ref: snapshot.source_received_at.clone(),
            equity_usd,
            balances,
            complete: false,
        })
    })();
    // A bounded read per stream per turn; an unfinished window resumes next
    // turn. Concurrent venue reads feed one durable SQL commit for this
    // account. Each original page and cursor still has its own savepoint.
    let history_started = Instant::now();
    if let Some((store, id)) = trace.as_ref() {
        store.phase_started(*id, "history_and_ingest");
    }
    let turn = CaptureTurn {
        t0,
        now,
        generation,
        until: capture_until,
    };
    // Each production stream runs on the same Tokio runtime, but its large
    // finance/SQL async frame lives on the heap. Six inlined frames previously
    // bloated the parent TradeService task and overflowed Rust's test stack.
    let history_result = Box::pin(async {
        let (spot, margin, swap, futures, options, bills) = tokio::join!(
            Box::pin(capture_fills(
                execution,
                private_ws,
                FillHistorySource {
                    partition: "SPOT",
                    cursor: cursors.spot,
                },
                turn,
                &fx,
            )),
            Box::pin(capture_fills(
                execution,
                private_ws,
                FillHistorySource {
                    partition: "MARGIN",
                    cursor: cursors.margin,
                },
                turn,
                &fx,
            )),
            Box::pin(capture_fills(
                execution,
                private_ws,
                FillHistorySource {
                    partition: "SWAP",
                    cursor: cursors.swap,
                },
                turn,
                &fx,
            )),
            Box::pin(capture_fills(
                execution,
                private_ws,
                FillHistorySource {
                    partition: "FUTURES",
                    cursor: cursors.futures,
                },
                turn,
                &fx,
            )),
            Box::pin(capture_fills(
                execution,
                private_ws,
                FillHistorySource {
                    partition: "OPTION",
                    cursor: cursors.options,
                },
                turn,
                &fx,
            )),
            Box::pin(capture_bills(
                execution,
                private_ws,
                cursors.bills,
                turn,
                &fx,
            ))
        );
        let mut first_failure = None;
        let mut pages = Vec::with_capacity(5);
        let mut complete = true;
        for result in [spot, margin, swap, futures, options] {
            match result {
                Ok((page, conversion, finished)) => {
                    complete &= finished;
                    pages.push((page, conversion));
                }
                Err(error) => {
                    if first_failure.is_none() {
                        first_failure = Some(error);
                    }
                }
            }
        }
        let bills = match bills {
            Ok((page, conversion, finished)) => {
                complete &= finished;
                Some((page, conversion))
            }
            Err(error) => {
                if first_failure.is_none() {
                    first_failure = Some(error);
                }
                None
            }
        };
        // A failed independent venue read cannot certify complete coverage.
        // Persist other verified pages only within the original capture budget.
        if private_ws.status().await.connection_generation != initial.connection_generation {
            return Err(invalid("SOURCE_GENERATION_CHANGED"));
        }
        let history = CapturedHistoryBatch {
            fills: pages,
            bills,
        };
        let deadline = source_sql_deadline(capture_until);
        if first_failure.is_none()
            && complete
            && nav_input.is_ok()
            && history.can_join_nav(now, generation)
        {
            return Ok((true, Some((deadline, Box::new(history)))));
        }
        if !history.fills.is_empty() || history.bills.is_some() {
            execution
                .store
                .ingest_captured_history(deadline, history.fills, history.bills)
                .await?;
        }
        match first_failure {
            Some(error) => Err(error),
            None => Ok((complete, None)),
        }
    })
    .await;
    if let Some((store, id)) = trace.as_ref() {
        store.phase_finished(
            *id,
            "history_and_ingest",
            u64::try_from(history_started.elapsed().as_micros()).unwrap_or(u64::MAX),
            history_result.is_ok(),
        );
    }
    let (complete, empty_history) = history_result?;
    #[cfg(test)]
    if empty_history.is_none()
        && let Ok(ready) = TEST_AFTER_HISTORY.try_with(Arc::clone)
    {
        ready.notify_one();
        std::future::pending::<()>().await;
    }
    let history_and_ingest_ms = phase_elapsed_ms(history_started);
    if private_ws.status().await.connection_generation != initial.connection_generation {
        return Err(invalid("SOURCE_GENERATION_CHANGED"));
    }
    // Strategy valuation uses the same account-identity-verified snapshot.
    // Missing marks affect strategy coverage, not account/manual NAV.
    let valuation_positions: StoreResult<Vec<ValuationPosition>> = snapshot
        .positions
        .iter()
        .filter_map(|p| match d(&p.position) {
            Ok(n) if n == Decimal::ZERO => None,
            Ok(n) => Some((|| {
                let signed = match p.position_side.as_str() {
                    "net" => n,
                    "long" => n.abs(),
                    "short" => -n.abs(),
                    _ => {
                        return Err(StoreError::Invalid(
                            "STRATEGY_NAV_POSITION_MODE_UNSUPPORTED",
                        ));
                    }
                };
                let mark = p
                    .mark_price
                    .as_deref()
                    .ok_or(StoreError::Invalid("STRATEGY_NAV_MARK_MISSING"))?;
                Ok(ValuationPosition {
                    instrument_id: p.instrument_id.clone(),
                    signed_contracts: signed,
                    mark_price: d(mark)?,
                })
            })()),
            Err(e) => Some(Err(e)),
        })
        .collect();
    let mut input = nav_input?;
    input.complete = complete;
    let nav_started = Instant::now();
    native_nav::reconcile(
        execution,
        private_ws,
        capture_until,
        native_nav::Projection {
            input,
            empty_history,
        },
        valuation_positions,
        fx,
        &trace,
    )
    .await?;
    let nav_reconciliation_ms = phase_elapsed_ms(nav_started);
    if Instant::now() >= capture_until {
        return Err(invalid("ACCOUNT_SOURCE_DEADLINE_EXCEEDED"));
    }
    if !complete {
        return Err(invalid("FINANCIAL_BACKFILL_PENDING"));
    }
    Ok(CaptureCompleted {
        snapshot,
        phases: CapturePhaseTimings {
            observer_and_cursors_ms,
            history_and_ingest_ms,
            nav_reconciliation_ms,
            nav_sql_queue_wait_ms: None,
            nav_sql_owner_ms: None,
        },
    })
}
// The account balance cannot value a fee in a currency that was entirely
// spent. Obtain an independent, current native USD index, not an old balance
// or an assumed peg. Only negative fees from the authenticated SPOT history
// request this additional evidence. The existing SQL normalizer remains the
// authority for deciding if a new economic event has sufficient evidence.
fn verified_usd_index(
    instrument: &str,
    row: &PublicIndexTicker,
    received_at: i64,
) -> Option<(Decimal, i64)> {
    let source_at = ts(&row.ts).ok()?;
    let rate = d(&row.index_price).ok()?;
    if row.instrument_id != instrument
        || rate <= Decimal::ZERO
        || !crate::config::evidence_fresh(
            source_at,
            received_at,
            crate::config::QUOTE_MAX_AGE_MS as i64,
        )
    {
        return None;
    }
    Some((rate, source_at))
}

async fn capture_spot_fee_usd(
    execution: &ExecutionRuntime,
    until: Instant,
    original: UsdConversionEvidence,
    currencies: BTreeSet<String>,
) -> AgentResult<UsdConversionEvidence> {
    if original.source_digest.is_empty() || original.observed_at <= 0 {
        return Ok(original);
    }
    let mut fx = original.clone();
    let mut earliest_index_at = i64::MAX;
    let market = MarketDataApi::new(execution.clock.public_client());
    for currency in currencies {
        if fx.usd_per_currency.contains_key(&currency)
            || currency.is_empty()
            || !currency
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            continue;
        }
        let instrument = format!("{currency}-USD");
        // No retry, waiting for rate budget, or new deadline. If no valid
        // source exists, leave the currency absent: SQL refuses any new loss
        // requiring it, while an already normalized replay stays idempotent.
        let Ok(Ok(row)) =
            tokio::time::timeout_at(until.into(), market.index_ticker(&instrument)).await
        else {
            continue;
        };
        let received_at = Timestamp::now().as_millisecond();
        let Some((rate, source_at)) = verified_usd_index(&instrument, &row, received_at) else {
            continue;
        };
        // Bind the new observation to the original snapshot digest and time.
        // Its timestamp is not substituted for the old balance timestamp.
        fx.source_digest = format!(
            "{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&(
                "okx.spot-fee-usd-index/v1",
                &fx.source_digest,
                original.observed_at,
                &row,
                received_at,
            ))?)
        );
        fx.usd_per_currency.insert(currency, rate);
        earliest_index_at = earliest_index_at.min(source_at);
    }
    if earliest_index_at == i64::MAX {
        return Ok(original);
    }
    let observed_at = Timestamp::now().as_millisecond();
    if !crate::config::evidence_fresh(
        original.observed_at,
        observed_at,
        crate::config::ACCOUNT_MAX_AGE_MS,
    ) || !crate::config::evidence_fresh(
        earliest_index_at,
        observed_at,
        crate::config::QUOTE_MAX_AGE_MS as i64,
    ) {
        return Ok(original);
    }
    fx.observed_at = observed_at;
    Ok(fx)
}

async fn capture_fills(
    execution: &ExecutionRuntime,
    ws: &PrivateWsHandle,
    source: FillHistorySource,
    turn: CaptureTurn,
    fx: &UsdConversionEvidence,
) -> AgentResult<(
    okx_trade_execution::CapturedFillPage,
    UsdConversionEvidence,
    bool,
)> {
    let CaptureTurn {
        t0,
        now,
        generation,
        until,
    } = turn;
    let fx = fx.clone();
    let partition = source.partition;
    let window = Window::resume(source.cursor.as_ref(), t0, now)?;
    verify_history_retrieval_window(window.begin, now)?;
    let rows: Vec<FillHistory> = execution
        .history
        .fills_history_page_until(
            partition,
            window.begin,
            window.end,
            if window.after.is_empty() {
                None
            } else {
                Some(&window.after)
            },
            until,
        )
        .await
        .map_err(|_| {
            invalid(match partition {
                "SPOT" => "SPOT_FILLS_SOURCE_UNAVAILABLE",
                "MARGIN" => "MARGIN_FILLS_SOURCE_UNAVAILABLE",
                "SWAP" => "SWAP_FILLS_SOURCE_UNAVAILABLE",
                "FUTURES" => "FUTURES_FILLS_SOURCE_UNAVAILABLE",
                "OPTION" => "OPTION_FILLS_SOURCE_UNAVAILABLE",
                _ => "FILL_HISTORY_SOURCE_UNAVAILABLE",
            })
        })?;
    if ws.status().await.connection_generation != generation as u64 {
        return Err(invalid("SOURCE_GENERATION_CHANGED"));
    }
    // Validate the entire raw response before deriving the pagination cursor,
    // including rows older than this installation that are not booked.
    if rows.iter().any(|row| row.instrument_type != partition) {
        return Err(invalid("FILL_HISTORY_SOURCE_TYPE_MISMATCH"));
    }
    let complete = rows.len() < 100;
    let next = window.cursor(
        "fills",
        partition,
        generation,
        rows.last().map(|r| r.bill_id.as_str()),
        complete,
    )?;
    let mut parsed = Vec::with_capacity(rows.len());
    for r in rows {
        let time = ts(if r.fill_time_ms.is_empty() {
            &r.timestamp_ms
        } else {
            &r.fill_time_ms
        })?;
        if time < t0 {
            continue;
        }
        let fee = required_d(&r.fee, "FILL_FEE_SOURCE_UNAVAILABLE")?;
        if r.fee_currency.is_empty() {
            return Err(StoreError::Invalid("FILL_FEE_CURRENCY_UNAVAILABLE").into());
        }
        let futures_source =
            (partition == "FUTURES").then_some(okx_trade_execution::FuturesFillSource {
                reported_fill_pnl: r.fill_pnl,
                reported_fill_time_ms: r.fill_time_ms,
                reported_timestamp_ms: r.timestamp_ms,
            });
        parsed.push(okx_trade_execution::CapturedFill {
            futures_source,
            client_order_id: r.client_order_id,
            bill_id: r.bill_id,
            instrument_type: r.instrument_type,
            sub_type: r.sub_type,
            position_side: r.position_side,
            fill: Fill {
                fill_id: format!("{}:{}:{}", r.instrument_id, r.trade_id, r.order_id),
                instrument_id: r.instrument_id,
                trade_id: r.trade_id,
                exchange_order_id: r.order_id,
                intent_id: None,
                time,
                qty: d(&r.fill_size)?,
                price: d(&r.fill_price)?,
                fee,
                currency: r.fee_currency,
                side: r.side,
            },
        });
    }
    let currencies = if partition == "SPOT" {
        parsed
            .iter()
            .filter(|row| row.fill.fee < Decimal::ZERO)
            .map(|row| row.fill.currency.clone())
            .collect()
    } else {
        BTreeSet::new()
    };
    let fx = capture_spot_fee_usd(execution, until, fx, currencies).await?;
    if ws.status().await.connection_generation != generation as u64 {
        return Err(invalid("SOURCE_GENERATION_CHANGED"));
    }
    Ok((
        okx_trade_execution::CapturedFillPage {
            partition: partition.into(),
            cursor: next,
            rows: parsed,
        },
        fx,
        complete,
    ))
}
// The signed account history provides the product separately from bill
// subtype. A daily settlement is a cross-margin FUTURES event; delivery is
// not an option exercise or a SWAP order. Missing margin mode is not positive
// evidence of cross: the later position projection must prove it separately.
fn verify_lifecycle_bill_product(row: &AccountBill) -> StoreResult<()> {
    if matches!(row.bill_sub_type.as_str(), "355" | "112" | "113")
        && row.instrument_type != "FUTURES"
    {
        return Err(StoreError::Invalid("LIFECYCLE_BILL_PRODUCT_UNVERIFIED"));
    }
    if row.bill_sub_type == "355" && !row.margin_mode.is_empty() && row.margin_mode != "cross" {
        return Err(StoreError::Invalid("SETTLEMENT_MARGIN_MODE_CONFLICT"));
    }
    Ok(())
}

async fn capture_bills(
    execution: &ExecutionRuntime,
    ws: &PrivateWsHandle,
    cursor: Option<SourceCursor>,
    turn: CaptureTurn,
    fx: &UsdConversionEvidence,
) -> AgentResult<(
    okx_trade_execution::CapturedBillPage,
    UsdConversionEvidence,
    bool,
)> {
    let CaptureTurn {
        t0,
        now,
        generation,
        until,
    } = turn;
    let fx = fx.clone();
    let window = Window::resume(cursor.as_ref(), t0, now)?;
    verify_history_retrieval_window(window.begin, now)?;
    let rows: Vec<AccountBill> = execution
        .history
        .bills_history_page_until(
            window.begin,
            window.end,
            if window.after.is_empty() {
                None
            } else {
                Some(&window.after)
            },
            until,
        )
        .await
        .map_err(|_| invalid("BILLS_SOURCE_UNAVAILABLE"))?;
    if ws.status().await.connection_generation != generation as u64 {
        return Err(invalid("SOURCE_GENERATION_CHANGED"));
    }
    for row in &rows {
        verify_lifecycle_bill_product(row)?;
    }
    let complete = rows.len() < 100;
    let next = window.cursor(
        "bills",
        "account",
        generation,
        rows.last().map(|r| r.bill_id.as_str()),
        complete,
    )?;
    let mut parsed = Vec::with_capacity(rows.len());
    let mut currencies = BTreeSet::new();
    for row in rows {
        let time = ts(&row.timestamp_ms)?;
        if time < t0 {
            continue;
        }
        let fee = source_optional_decimal(&row.fee)?;
        if row.instrument_type == "SPOT" && fee.is_some_and(|value| value < Decimal::ZERO) {
            currencies.insert(row.ccy.clone());
        }
        // Retain every original FUTURES bill, even when its economic
        // classification is not yet supported by the history replay.
        let futures_source =
            (row.instrument_type == "FUTURES").then(|| okx_trade_execution::FuturesBillSource {
                instrument_type: row.instrument_type,
                margin_mode: row.margin_mode,
                reported_size: row.sz,
                reported_price: row.px,
                reported_pnl: row.pnl.clone(),
                reported_fee: row.fee.clone(),
                reported_balance_change: row.balance_change.clone(),
                reported_position_balance_change: row.position_balance_change,
                reported_position_balance: row.position_balance,
                reported_balance: row.bal,
            });
        parsed.push(okx_trade_execution::CapturedBill {
            bill_id: row.bill_id,
            client_order_id: row.client_order_id,
            order_id: row.order_id,
            instrument_id: row.instrument_id,
            trade_id: row.trade_id,
            bill_type: row.bill_type,
            bill_sub_type: row.bill_sub_type,
            currency: row.ccy,
            time,
            fee,
            pnl: source_optional_decimal(&row.pnl)?,
            balance_change: source_optional_decimal(&row.balance_change)?,
            futures_source,
        });
    }
    let fx = capture_spot_fee_usd(execution, until, fx, currencies).await?;
    if ws.status().await.connection_generation != generation as u64 {
        return Err(invalid("SOURCE_GENERATION_CHANGED"));
    }
    Ok((
        okx_trade_execution::CapturedBillPage {
            cursor: next,
            rows: parsed,
        },
        fx,
        complete,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_fee_usd_index_requires_exact_current_positive_source() {
        let mut row: PublicIndexTicker = serde_json::from_value(serde_json::json!({
            "instId": "BTC-USD",
            "idxPx": "1000",
            "ts": "9000"
        }))
        .unwrap();
        assert_eq!(
            verified_usd_index("BTC-USD", &row, 10_000),
            Some((Decimal::new(1000, 0), 9000))
        );
        assert_eq!(verified_usd_index("ETH-USD", &row, 10_000), None);
        assert_eq!(verified_usd_index("BTC-USD", &row, 11_001), None);
        assert_eq!(verified_usd_index("BTC-USD", &row, 8999), None);
        row.index_price = "0".into();
        assert_eq!(verified_usd_index("BTC-USD", &row, 10_000), None);
        row.index_price = "-1".into();
        assert_eq!(verified_usd_index("BTC-USD", &row, 10_000), None);
        row.index_price = "not-a-price".into();
        assert_eq!(verified_usd_index("BTC-USD", &row, 10_000), None);
    }

    #[test]
    fn lifecycle_bill_product_and_margin_mode_cannot_be_inferred_from_subtype() {
        let bill: AccountBill = serde_json::from_value(serde_json::json!({
            "instType": "FUTURES",
            "instId": "BTC-USDT-261225",
            "type": "34",
            "subType": "355",
            "mgnMode": "cross"
        }))
        .unwrap();
        assert!(verify_lifecycle_bill_product(&bill).is_ok());
        let mut wrong = bill.clone();
        wrong.instrument_type = "SWAP".into();
        assert!(matches!(
            verify_lifecycle_bill_product(&wrong),
            Err(StoreError::Invalid("LIFECYCLE_BILL_PRODUCT_UNVERIFIED"))
        ));
        wrong.instrument_type.clear();
        assert!(verify_lifecycle_bill_product(&wrong).is_err());
        wrong = bill.clone();
        wrong.margin_mode = "isolated".into();
        assert!(matches!(
            verify_lifecycle_bill_product(&wrong),
            Err(StoreError::Invalid("SETTLEMENT_MARGIN_MODE_CONFLICT"))
        ));
        wrong.margin_mode.clear();
        assert!(verify_lifecycle_bill_product(&wrong).is_ok());
        for sub_type in ["112", "113"] {
            wrong.bill_sub_type = sub_type.into();
            wrong.bill_type = "3".into();
            assert!(verify_lifecycle_bill_product(&wrong).is_ok());
            wrong.instrument_type = "OPTION".into();
            assert!(verify_lifecycle_bill_product(&wrong).is_err());
            wrong.instrument_type = "FUTURES".into();
        }
        wrong.instrument_type = "SWAP".into();
        wrong.bill_sub_type = "173".into();
        assert!(verify_lifecycle_bill_product(&wrong).is_ok());
    }

    #[test]
    fn account_snapshot_failures_keep_their_stage_code_at_capture_boundary() {
        assert_eq!(
            snapshot_failure_code(&AccountBootstrapError::SourceDeadline),
            "ACCOUNT_SOURCE_DEADLINE_EXCEEDED"
        );
        assert_eq!(
            snapshot_failure_code(&AccountBootstrapError::PermissionRejected),
            "ACCOUNT_PERMISSION_REJECTED"
        );
    }
    #[test]
    fn source_window_retry_preserves_range_and_overlap() {
        let w = Window {
            completed_through: 10,
            begin: 10,
            end: 100,
            after: String::new(),
        };
        let c = w.cursor("fills", "SWAP", 1, Some("last"), false).unwrap();
        let r = Window::resume(Some(&c), 1, 200).unwrap();
        assert_eq!((r.begin, r.end, r.after.as_str()), (10, 100, "last"));
        let c = r.cursor("fills", "SWAP", 1, None, true).unwrap();
        let next = Window::resume(Some(&c), 1, 200).unwrap();
        assert_eq!(next.begin, 99);
        assert_eq!(next.end, 200);
        let pending = next.cursor("fills", "SWAP", 1, Some("123"), false).unwrap();
        assert_eq!(pending.watermark, 100);
    }
    #[test]
    fn five_independent_cursors_keep_unfinished_pages_and_reject_corruption() {
        let earlier = Window {
            completed_through: 55,
            begin: 55,
            end: 100,
            after: String::new(),
        };
        let future_page = earlier
            .cursor("fills", "FUTURES", 7, Some("fill-page"), false)
            .unwrap();
        let bill_page = Window {
            completed_through: 88,
            begin: 88,
            end: 100,
            after: String::new(),
        }
        .cursor("bills", "account", 7, Some("bill-page"), false)
        .unwrap();
        let cursors = CaptureCursors {
            spot: None,
            margin: None,
            swap: None,
            futures: Some(future_page),
            options: None,
            bills: Some(bill_page),
        };
        let spot = Window::resume(cursors.spot.as_ref(), 1, 200).unwrap();
        let futures = Window::resume(cursors.futures.as_ref(), 1, 200).unwrap();
        let bills = Window::resume(cursors.bills.as_ref(), 1, 200).unwrap();
        assert_eq!(spot.begin, 1);
        assert_eq!(
            (futures.begin, futures.end, futures.after.as_str()),
            (55, 100, "fill-page")
        );
        assert_eq!(
            (bills.begin, bills.end, bills.after.as_str()),
            (88, 100, "bill-page")
        );
        assert!(earlier.cursor("fills", "FUTURES", 7, None, false).is_err());
        let corrupt = SourceCursor {
            source: "fills".into(),
            stream_partition: "FUTURES".into(),
            cursor: "not-a-window".into(),
            watermark: 55,
            generation: 7,
            coverage_gaps: "BACKFILL_PENDING".into(),
        };
        assert!(Window::resume(Some(&corrupt), 1, 200).is_err());
    }

    #[test]
    fn campaign_history_cannot_be_inferred_from_expired_okx_fills_or_bills_window() {
        // A calendar boundary, not an arbitrary 90-day threshold, protects
        // E1.1 when data retention differs across months/leap years.
        let now = jiff::Timestamp::from_str("2026-10-30T12:00:00Z")
            .unwrap()
            .as_millisecond();
        let now_dt = Timestamp::from_millisecond(now).unwrap();
        let three_months_ago = now_dt
            .to_zoned_datetime(TimeZone::UTC)
            .checked_sub(Span::new().months(3))
            .unwrap()
            .timestamp()
            .as_millisecond();
        assert!(verify_history_retrieval_window(now - 86_400_000, now).is_ok());
        assert!(verify_history_retrieval_window(three_months_ago + 86_400_000, now).is_ok());
        assert!(verify_history_retrieval_window(three_months_ago, now).is_err());
        assert!(verify_history_retrieval_window(three_months_ago - 1, now).is_err());
        assert!(verify_history_retrieval_window(now + 1, now).is_err());
        assert!(verify_history_retrieval_window(0, now).is_err());

        // A seemingly gap-free but still uncompleted history page is NOT
        // safe merely because the cursor is well-formed.
        let old = SourceCursor {
            source: "fills".into(),
            stream_partition: "SWAP".into(),
            cursor: format!("{}|{}|cursor-id", three_months_ago, now),
            watermark: three_months_ago,
            generation: 1,
            coverage_gaps: "BACKFILL_PENDING".into(),
        };
        let resumed = Window::resume(Some(&old), three_months_ago, now).unwrap();
        assert_eq!(resumed.begin, three_months_ago);
        assert!(verify_history_retrieval_window(resumed.begin, now).is_err());
    }

    #[test]
    fn unallocated_strategy_valuation_avoids_repeated_durable_cursor_commits() {
        let current = SourceCursor {
            source: "strategy_valuation".into(),
            stream_partition: "account".into(),
            cursor: String::new(),
            watermark: 100,
            generation: 7,
            coverage_gaps: String::new(),
        };
        // After the first accepted no-capital cycle, no second write is
        // needed for subsequent account-only NAV snapshots.
        assert!(!strategy_cursor_refresh_needed(true, "", Some(&current), 7));
        // A new generation, initial state or prior gap must be recorded.
        assert!(strategy_cursor_refresh_needed(true, "", None, 7));
        assert!(strategy_cursor_refresh_needed(true, "", Some(&current), 8));
        let with_gap = SourceCursor {
            coverage_gaps: "STRATEGY_NAV_MARK_MISSING".into(),
            ..current.clone()
        };
        assert!(strategy_cursor_refresh_needed(true, "", Some(&with_gap), 7));
        // Incomplete source and genuine strategy capital never skip their
        // fail-closed cursor; strategy NAV reconciliation remains unchanged.
        assert!(strategy_cursor_refresh_needed(
            true,
            "FINANCIAL_BACKFILL_PENDING",
            Some(&current),
            7
        ));
        assert!(strategy_cursor_refresh_needed(false, "", Some(&current), 7));
    }

    #[test]
    fn unknown_currency_and_decimal_do_not_become_zero() {
        assert!(d("NaN").is_err());
        assert!(ts("unknown").is_err());
    }

    #[test]
    fn interest_bill_has_one_explicit_component_and_ambiguous_sources_fail_closed() {
        assert_eq!(
            residual_bill_component("7", "", "").unwrap(),
            Some("INTEREST")
        );
        assert_eq!(
            residual_bill_component("7", "0", "0").unwrap(),
            Some("INTEREST")
        );
        assert!(matches!(
            residual_bill_component("7", "", "-0.01"),
            Err(StoreError::Invalid("INTEREST_BILL_AMBIGUOUS"))
        ));
        assert!(matches!(
            residual_bill_component("7", "0.01", ""),
            Err(StoreError::Invalid("INTEREST_BILL_AMBIGUOUS"))
        ));
        assert_eq!(
            residual_bill_component("1", "", "").unwrap(),
            Some("UNATTRIBUTED")
        );
        assert_eq!(residual_bill_component("8", "0", "0").unwrap(), None);
    }

    #[test]
    fn trade_fee_and_funding_are_required_economic_facts() {
        assert!(matches!(
            required_d("", "FILL_FEE_SOURCE_UNAVAILABLE"),
            Err(StoreError::Invalid("FILL_FEE_SOURCE_UNAVAILABLE"))
        ));
        assert_eq!(
            required_d("0", "FILL_FEE_SOURCE_UNAVAILABLE").unwrap(),
            Decimal::ZERO
        );
        assert_eq!(
            required_d("-0.001", "FILL_FEE_SOURCE_UNAVAILABLE").unwrap(),
            Decimal::new(-1, 3)
        );
        for subtype in ["173", "174"] {
            assert!(matches!(
                bill_pnl(subtype, ""),
                Err(StoreError::Invalid("FUNDING_AMOUNT_SOURCE_UNAVAILABLE"))
            ));
            assert_eq!(bill_pnl(subtype, "0").unwrap(), Decimal::ZERO);
            assert_eq!(bill_pnl(subtype, "-0.05").unwrap(), Decimal::new(-5, 2));
        }
        // A transfer or non-funding bill may legitimately omit PnL.
        assert_eq!(bill_pnl("11", "").unwrap(), Decimal::ZERO);
        assert_eq!(bill_pnl("12", "").unwrap(), Decimal::ZERO);
    }
}

#[cfg(test)]
mod bounded_source_owner_tests {
    use super::*;

    #[test]
    fn sql_admission_never_extends_original_capture_window() {
        let expired = Instant::now() - Duration::from_secs(1);
        assert_eq!(source_sql_deadline(expired), expired);
        let short = Instant::now() + Duration::from_secs(1);
        assert_eq!(source_sql_deadline(short), short);
        let long = Instant::now() + Duration::from_secs(30);
        let capped = source_sql_deadline(long);
        assert!(capped < long);
        assert!(capped <= Instant::now() + Duration::from_secs(5));
    }

    #[tokio::test]
    async fn occupied_a_expires_b_proceeds_and_a_recovers() {
        let a = tokio::sync::Semaphore::new(1);
        let b = tokio::sync::Semaphore::new(1);
        let held = capture_source_permit_until(&a, Instant::now() + Duration::from_secs(1))
            .await
            .unwrap();
        assert!(
            capture_source_permit_until(&a, Instant::now() + Duration::from_millis(80),)
                .await
                .is_err()
        );
        let b_owner = capture_source_permit_until(&b, Instant::now() + Duration::from_secs(1))
            .await
            .unwrap();
        drop(b_owner);
        drop(held);
        let recovered = capture_source_permit_until(&a, Instant::now() + Duration::from_secs(1))
            .await
            .unwrap();
        drop(recovered);
    }

    #[tokio::test]
    async fn cancelled_waiter_cannot_hold_capture_permit() {
        let owner = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let held = owner.acquire().await.unwrap();
        let waiting = std::sync::Arc::clone(&owner);
        let task = tokio::spawn(async move {
            capture_source_permit_until(&waiting, Instant::now() + Duration::from_secs(5))
                .await
                .is_ok()
        });
        tokio::task::yield_now().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        drop(held);
        assert_eq!(owner.available_permits(), 1);
    }
}
