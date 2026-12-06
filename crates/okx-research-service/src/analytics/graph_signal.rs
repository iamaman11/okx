//! Research-owned read-only causal graph projection. Neither this evaluator
//! nor its typed IPC result can claim a financial decision or send an order.
//! The worker uses its existing bounded CPU executor; there is no new job
//! table, transport, outbox, runtime owner, or Engine dependency.
use super::{
    AnalyticsService,
    pinned_dataset::{PinnedExpected, load_pinned_graph_dataset},
};
use okx_analysis::query_plan::ClosedBar;
use okx_research_protocol::research_ipc::{
    CapturedGraphSignalRequest, GraphClosedBar, GraphSignalDiagnostic, GraphSignalInput,
    GraphSignalOutcome, GraphSignalProposal, GraphSignalReason, HistoricalGraphBarDiagnostic,
    HistoricalGraphBarOutcome, HistoricalGraphBarReason, HistoricalGraphDecision,
    HistoricalGraphDiagnostic, HistoricalGraphMode, HistoricalGraphReason,
    HistoricalGraphSignalEvidence, HistoricalGraphSignalOutcome, HistoricalGraphSignalRequest,
    HistoricalGraphSignalRow, HistoricalSourceAvailability, HistoryCandle, ResearchSha256Ref,
    SignalDefinitionId, SignalDefinitionVersion, SignalInstrumentId, SignalSourceDigest,
    graph_source_preimage,
};
use okx_research_protocol::strategy_contract::{CompositionFailureReason, GraphSignalSpec};
use okx_strategy_core::query_plan::CompositionAdmissionError;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, btree_map::Entry};

mod named;
mod named_artifact;

/// A Research-internal source-backed evaluation request. Only the strategy
/// identity, operator recipe and finite closed-bar budget come from its caller;
/// the candle bytes and their observation time MUST come from Research's
/// verified public GET capture. The Edge Research owner adapts its versioned
/// request to this evaluator input.
#[derive(Debug, Clone)]
pub struct CapturedGraphRequest {
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub spec: GraphSignalSpec,
    pub limit: u16,
}

const MAX_CAPTURED_CLOSED_BARS: u16 = CapturedGraphSignalRequest::MAX_CLOSED_BARS;
const CAPTURE_PAGE_ROWS: u16 = CapturedGraphSignalRequest::SINGLE_PAGE_MAX_CLOSED_BARS;
// 1,000 closed candles need at most 11 full pages when the newest candle is
// forming and adjacent pages have one identical overlap. A finite additional
// page allows a short final response without unbounded cursor exploration.
const MAX_CAPTURE_PAGES: usize = 12;

/// Build one source-backed, reproducible closed-bar window from native queued
/// GET receipts. No normalized cache is trusted here: each page has its own
/// verified exchange bytes, HTTP receipt and Research observation clock.
/// The assembly watermark is the *latest* observed capture, never the first
/// venue publication or a user-supplied timestamp.
async fn capture_closed_graph_window(
    source: &crate::source_api::PublicSourceClient,
    instrument: &str,
    timeframe: &str,
    timeframe_ms: u64,
    wanted_closed: u16,
) -> Result<crate::source_api::VerifiedGraphCandlePage, GraphSignalReason> {
    let mut observed = BTreeMap::<u64, HistoryCandle>::new();
    let mut previous_oldest = None;
    let mut after = None;
    let mut acquired_at_ms = 0;
    for _ in 0..MAX_CAPTURE_PAGES {
        let page = source
            .verified_graph_candles_page_after(
                instrument,
                timeframe,
                after.as_deref(),
                CAPTURE_PAGE_ROWS,
            )
            .await
            .map_err(|reason| match reason.as_str() {
                "RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID" | "RESEARCH_GRAPH_CANDLE_BODY_MISMATCH" => {
                    GraphSignalReason::InvalidInput
                }
                _ => GraphSignalReason::SourceUnavailable,
            })?;
        if page.rows.is_empty() {
            return Err(GraphSignalReason::SourceUnavailable);
        }
        acquired_at_ms = acquired_at_ms.max(page.acquired_at_ms);
        let mut oldest = u64::MAX;
        for row in page.rows {
            let open_ms = row
                .open_time_ms
                .parse::<u64>()
                .map_err(|_| GraphSignalReason::InvalidInput)?;
            if open_ms == 0 || open_ms > i64::MAX as u64 {
                return Err(GraphSignalReason::InvalidInput);
            }
            let end_ms = open_ms
                .checked_add(timeframe_ms)
                .ok_or(GraphSignalReason::InvalidInput)?;
            // A confirmed row may only be used if it had already nominally
            // closed at the time *that page* was obtained. A later page may
            // not retroactively legitimize a future candle from an earlier
            // capture by increasing the assembly watermark.
            if row.confirmed && end_ms > page.acquired_at_ms {
                return Err(GraphSignalReason::SourceUnavailable);
            }
            if previous_oldest.is_some_and(|cursor| open_ms > cursor) {
                return Err(GraphSignalReason::SourceUnavailable);
            }
            oldest = oldest.min(open_ms);
            match observed.entry(open_ms) {
                Entry::Vacant(slot) => {
                    slot.insert(row);
                }
                Entry::Occupied(slot) if slot.get() != &row => {
                    // Even a changed confirm flag at the overlap is a source
                    // contradiction, not an update to silently accept.
                    return Err(GraphSignalReason::SourceUnavailable);
                }
                _ => {}
            }
        }
        if previous_oldest.is_some_and(|cursor| oldest >= cursor) {
            return Err(GraphSignalReason::SourceUnavailable);
        }
        // Only the single globally newest candle may be unconfirmed. Never
        // drop an unconfirmed older page, even if it would otherwise be
        // outside the final last-N window: that would silently heal a gap.
        let (&newest, _) = observed
            .last_key_value()
            .ok_or(GraphSignalReason::SourceUnavailable)?;
        if observed
            .iter()
            .any(|(open_ms, row)| !row.confirmed && *open_ms != newest)
        {
            return Err(GraphSignalReason::SourceUnavailable);
        }
        let closed = observed.values().filter(|row| row.confirmed).count();
        if closed >= usize::from(wanted_closed) {
            let mut rows: Vec<HistoryCandle> = observed.into_values().collect();
            if rows.last().is_some_and(|row| !row.confirmed) {
                rows.pop();
            }
            let keep_from = rows.len() - usize::from(wanted_closed);
            let kept = rows.split_off(keep_from);
            return Ok(crate::source_api::VerifiedGraphCandlePage {
                rows: kept,
                acquired_at_ms,
            });
        }
        previous_oldest = Some(oldest);
        after = Some(oldest.to_string());
    }
    Err(GraphSignalReason::SourceUnavailable)
}

fn input_from_verified_capture(
    request: CapturedGraphRequest,
    capture: crate::source_api::VerifiedGraphCandlePage,
) -> Result<GraphSignalInput, GraphSignalReason> {
    let available_at_ms = capture.acquired_at_ms;
    let bars = bars_from_verified_capture(request.timeframe_ms, capture)?;
    Ok(GraphSignalInput {
        schema: GraphSignalInput::SCHEMA.into(),
        strategy_id: request.strategy_id,
        strategy_version: request.strategy_version,
        instrument: request.instrument,
        timeframe_ms: request.timeframe_ms,
        available_at_ms,
        spec: request.spec,
        bars,
    })
}

fn bars_from_verified_capture(
    timeframe_ms: u64,
    capture: crate::source_api::VerifiedGraphCandlePage,
) -> Result<Vec<GraphClosedBar>, GraphSignalReason> {
    // OKX's most recent public candle may still be forming. The independently
    // checked source parser has already sorted unique UTC-open times; exclude
    // exactly that newest unconfirmed row from both graph inputs and their
    // source SHA. Any older unconfirmed candle is an unavailable gap, never a
    // missing value to interpolate or an implicit Hold/Flat decision.
    let mut rows = capture.rows;
    if rows.last().is_some_and(|row| !row.confirmed) {
        rows.pop();
    }
    if rows.is_empty() || rows.iter().any(|row| !row.confirmed) {
        return Err(GraphSignalReason::SourceUnavailable);
    }
    let mut bars = Vec::with_capacity(rows.len());
    let mut previous_open = None;
    for row in rows {
        let open_ms = row
            .open_time_ms
            .parse::<u64>()
            .map_err(|_| GraphSignalReason::InvalidInput)?;
        let end_ms = open_ms
            .checked_add(timeframe_ms)
            .ok_or(GraphSignalReason::InvalidInput)?;
        if open_ms == 0 || open_ms > i64::MAX as u64 {
            return Err(GraphSignalReason::InvalidInput);
        }
        if end_ms > capture.acquired_at_ms {
            return Err(GraphSignalReason::SourceUnavailable);
        }
        if let Some(previous) = previous_open {
            if open_ms <= previous {
                return Err(GraphSignalReason::InvalidInput);
            }
            if previous.checked_add(timeframe_ms) != Some(open_ms) {
                return Err(GraphSignalReason::SourceUnavailable);
            }
        }
        previous_open = Some(open_ms);
        let number = |value: &str| -> Result<f64, GraphSignalReason> {
            let parsed = value
                .parse::<f64>()
                .map_err(|_| GraphSignalReason::InvalidInput)?;
            if !parsed.is_finite() {
                return Err(GraphSignalReason::InvalidInput);
            }
            Ok(parsed)
        };
        bars.push(GraphClosedBar {
            time_ms: open_ms,
            open: Some(number(&row.open)?),
            high: Some(number(&row.high)?),
            low: Some(number(&row.low)?),
            close: Some(number(&row.close)?),
            volume: Some(number(&row.volume)?),
        });
    }
    Ok(bars)
}

async fn acquire_verified_graph_capture(
    source: &crate::source_api::PublicSourceClient,
    instrument: &str,
    timeframe_ms: u64,
    limit: u16,
) -> Result<crate::source_api::VerifiedGraphCandlePage, GraphSignalReason> {
    let timeframe =
        super::sources::timeframe(timeframe_ms).map_err(|_| GraphSignalReason::InvalidInput)?;
    // At most 100 observed candles use the original one-page capture with
    // its possibly forming newest candle. Larger requests require last-N
    // closed candles with every page verified.
    if limit <= CAPTURE_PAGE_ROWS {
        source
            .verified_graph_candles_page(instrument, timeframe, limit)
            .await
            .map_err(|reason| match reason.as_str() {
                "RESEARCH_GRAPH_CANDLE_RECEIPT_INVALID" | "RESEARCH_GRAPH_CANDLE_BODY_MISMATCH" => {
                    GraphSignalReason::InvalidInput
                }
                _ => GraphSignalReason::SourceUnavailable,
            })
    } else {
        capture_closed_graph_window(source, instrument, timeframe, timeframe_ms, limit).await
    }
}

fn now_ms() -> u64 {
    jiff::Timestamp::now().as_millisecond().max(0) as u64
}

fn unknown(reason: GraphSignalReason) -> GraphSignalOutcome {
    GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
        reason,
        composition_diagnostic: None,
    })
}

fn error(reason: GraphSignalReason) -> GraphSignalOutcome {
    GraphSignalOutcome::Error(GraphSignalDiagnostic {
        reason,
        composition_diagnostic: None,
    })
}

fn historical_error(reason: HistoricalGraphReason) -> HistoricalGraphSignalOutcome {
    HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
        reason,
        composition_diagnostic: None,
    })
}

fn historical_unknown(reason: HistoricalGraphReason) -> HistoricalGraphSignalOutcome {
    HistoricalGraphSignalOutcome::Unknown(HistoricalGraphDiagnostic {
        reason,
        composition_diagnostic: None,
    })
}

fn projection_failure_reason(error: &CompositionAdmissionError) -> GraphSignalReason {
    match error {
        CompositionAdmissionError::Composition { failure, .. } => {
            if failure.reason == CompositionFailureReason::SourceUnavailable {
                GraphSignalReason::SourceUnavailable
            } else {
                GraphSignalReason::InvalidGraph
            }
        }
        CompositionAdmissionError::Contract(reason) => {
            if reason == "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP" {
                GraphSignalReason::InsufficientWarmup
            } else if reason.starts_with("graph_signal:") || reason.starts_with("composition.") {
                GraphSignalReason::InvalidGraph
            } else {
                GraphSignalReason::EvaluationFailed
            }
        }
    }
}

fn projection_failure(error: CompositionAdmissionError) -> GraphSignalOutcome {
    let reason = projection_failure_reason(&error);
    if reason == GraphSignalReason::InsufficientWarmup {
        return unknown(reason);
    }
    GraphSignalOutcome::Error(GraphSignalDiagnostic {
        reason,
        composition_diagnostic: error.diagnostic(),
    })
}

/// A pinned artifact's identity, graph recipe, and ordered OHLCV bytes are the
/// sole inputs to this historical projection. There is deliberately no clock,
/// live availability timestamp, financial decision or network source here.
fn replay_pinned_graph_at(
    store: &okx_research::ResearchArtifactStore,
    request: HistoricalGraphSignalRequest,
) -> HistoricalGraphSignalOutcome {
    if !request.spec.valid_structure() {
        return historical_error(HistoricalGraphReason::InvalidGraph);
    }
    if !request.valid() {
        return historical_error(HistoricalGraphReason::Invalid);
    }
    let expected = PinnedExpected {
        instrument: request.instrument.as_str(),
        timeframe_ms: request.timeframe_ms,
        start_ms: request.start_ms,
        end_ms: request.end_ms,
    };
    // The pinned loader authenticates the manifest, every page digest, the
    // complete dataset hash, SPOT economic basis and contiguous UTC-open grid.
    // Its 10k-bar cap is checked before any page vector is collected.
    let dataset = match load_pinned_graph_dataset(
        store,
        request.dataset_artifact_id.as_str(),
        &expected,
        HistoricalGraphSignalRequest::MAX_BARS as usize,
    ) {
        Ok(dataset) => dataset,
        Err(reason) => {
            return match reason.as_str() {
                "PINNED_DATASET_UNAVAILABLE" => {
                    historical_unknown(HistoricalGraphReason::PinnedUnavailable)
                }
                "PINNED_DATASET_MISMATCH" => historical_error(HistoricalGraphReason::Mismatch),
                "PINNED_GRAPH_BARS_LIMIT" => historical_error(HistoricalGraphReason::BarsLimit),
                _ => historical_error(HistoricalGraphReason::Invalid),
            };
        }
    };
    let mut bars = Vec::with_capacity(dataset.bars.len());
    let mut fingerprint_bars = Vec::with_capacity(dataset.bars.len());
    for bar in dataset.bars.iter() {
        let Ok(timestamp_ms) = i64::try_from(bar.time) else {
            return historical_error(HistoricalGraphReason::Invalid);
        };
        if timestamp_ms <= 0 || bar.time.checked_add(request.timeframe_ms).is_none() {
            return historical_error(HistoricalGraphReason::Invalid);
        }
        bars.push(ClosedBar {
            timestamp_ms,
            open: Some(bar.open),
            high: Some(bar.high),
            low: Some(bar.low),
            close: Some(bar.close),
            volume: Some(bar.volume),
        });
        fingerprint_bars.push(GraphClosedBar {
            time_ms: bar.time,
            open: Some(bar.open),
            high: Some(bar.high),
            low: Some(bar.low),
            close: Some(bar.close),
            volume: Some(bar.volume),
        });
    }
    let preimage =
        match graph_source_preimage(&request.instrument, request.timeframe_ms, &fingerprint_bars) {
            Ok(preimage) => preimage,
            Err(_) => return historical_error(HistoricalGraphReason::Invalid),
        };
    let source_sha256 = match SignalSourceDigest::new(format!("{:x}", Sha256::digest(preimage))) {
        Ok(digest) => digest,
        Err(_) => return historical_error(HistoricalGraphReason::EvaluationFailed),
    };
    let graph_hash = match okx_research::canonical_sha256(&request.spec) {
        Ok(hash) => hash,
        Err(_) => return historical_error(HistoricalGraphReason::InvalidGraph),
    };
    let graph_sha256 = match graph_hash.strip_prefix("sha256:") {
        Some(hash) => match SignalSourceDigest::new(hash.into()) {
            Ok(digest) => digest,
            Err(_) => return historical_error(HistoricalGraphReason::InvalidGraph),
        },
        None => return historical_error(HistoricalGraphReason::InvalidGraph),
    };
    // The graph compiler and causal stream are Research/Strategy Core-owned.
    // One pass over all bars is O(N), never one compilation per prefix.
    let projections =
        match okx_research::graph_signal::replay_graph_closed_typed(&request.spec, &bars) {
            Ok(projections) => projections,
            Err(error) => {
                let reason = match projection_failure_reason(&error) {
                    GraphSignalReason::EvaluationFailed => HistoricalGraphReason::EvaluationFailed,
                    _ => HistoricalGraphReason::InvalidGraph,
                };
                return HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                    reason,
                    composition_diagnostic: error.diagnostic(),
                });
            }
        };
    let mut rows = Vec::with_capacity(projections.len());
    for projection in projections {
        let Ok(open_ms) = u64::try_from(projection.bar_time_ms) else {
            return historical_error(HistoricalGraphReason::EvaluationFailed);
        };
        let Some(end_ms) = open_ms.checked_add(request.timeframe_ms) else {
            return historical_error(HistoricalGraphReason::EvaluationFailed);
        };
        let outcome = match projection.state {
            okx_research::graph_signal::ClosedGraphReplayState::Warmup => {
                HistoricalGraphBarOutcome::Unknown(HistoricalGraphBarDiagnostic {
                    reason: HistoricalGraphBarReason::InsufficientWarmup,
                })
            }
            okx_research::graph_signal::ClosedGraphReplayState::Decision {
                action,
                signal_known,
            } => HistoricalGraphBarOutcome::Decision(HistoricalGraphDecision {
                action,
                signal_known,
            }),
        };
        rows.push(HistoricalGraphSignalRow {
            bar_open_ms: open_ms,
            bar_end_exclusive_ms: end_ms,
            outcome,
        });
    }
    let dataset_hash = match ResearchSha256Ref::new(dataset.metadata.dataset_hash) {
        Ok(value) => value,
        Err(_) => return historical_error(HistoricalGraphReason::Invalid),
    };
    HistoricalGraphSignalOutcome::Evidence(Box::new(HistoricalGraphSignalEvidence {
        schema: HistoricalGraphSignalEvidence::SCHEMA.into(),
        mode: HistoricalGraphMode::HistoricalCounterfactual,
        source_availability: HistoricalSourceAvailability::PublicationTimeUnverified,
        strategy_id: request.strategy_id,
        strategy_version: request.strategy_version,
        instrument: request.instrument,
        timeframe_ms: request.timeframe_ms,
        start_ms: request.start_ms,
        end_ms: request.end_ms,
        dataset_artifact_id: request.dataset_artifact_id,
        dataset_hash,
        graph_sha256,
        source_sha256,
        rows,
    }))
}

/// A separate deterministic clock makes the Research result reproducible in
/// contract tests without introducing a second runtime or business JSON map.
fn evaluate_graph_at(request: &GraphSignalInput, produced_at_ms: u64) -> GraphSignalOutcome {
    if request.spec.validate_structure().is_err() {
        return error(GraphSignalReason::InvalidGraph);
    }
    if !request.valid_at(produced_at_ms) {
        return error(GraphSignalReason::InvalidInput);
    }

    let preimage = match request.source_preimage() {
        Ok(bytes) => bytes,
        Err(_) => return error(GraphSignalReason::InvalidInput),
    };
    let source_sha256 = match SignalSourceDigest::new(format!("{:x}", Sha256::digest(preimage))) {
        Ok(digest) => digest,
        Err(_) => return error(GraphSignalReason::EvaluationFailed),
    };

    // The Research-owned graph hash reuses the established typed manifest
    // fingerprint. It is reproducibility evidence, not authentication.
    let hash = match okx_research::canonical_sha256(&request.spec) {
        Ok(hash) => hash,
        Err(_) => return error(GraphSignalReason::InvalidGraph),
    };
    let graph_sha256 = match hash.strip_prefix("sha256:") {
        Some(hash) => match SignalSourceDigest::new(hash.to_owned()) {
            Ok(digest) => digest,
            Err(_) => return error(GraphSignalReason::InvalidGraph),
        },
        None => return error(GraphSignalReason::InvalidGraph),
    };

    let bars: Result<Vec<ClosedBar>, std::num::TryFromIntError> = request
        .bars
        .iter()
        .map(|bar| {
            Ok(ClosedBar {
                timestamp_ms: i64::try_from(bar.time_ms)?,
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                volume: bar.volume,
            })
        })
        .collect();
    let bars = match bars {
        Ok(bars) => bars,
        Err(_) => return error(GraphSignalReason::InvalidInput),
    };
    let projection =
        match okx_research::graph_signal::project_graph_closed_typed(&request.spec, &bars) {
            Ok(projection) => projection,
            Err(error) => return projection_failure(error),
        };
    let last_closed_ms = match u64::try_from(projection.last_closed_ms) {
        Ok(timestamp) => timestamp,
        Err(_) => return error(GraphSignalReason::EvaluationFailed),
    };
    let observed_bars = match u32::try_from(projection.observed_bars) {
        Ok(count) => count,
        Err(_) => return error(GraphSignalReason::EvaluationFailed),
    };

    GraphSignalOutcome::Proposal(GraphSignalProposal {
        schema: GraphSignalProposal::SCHEMA.to_owned(),
        strategy_id: request.strategy_id.clone(),
        strategy_version: request.strategy_version.clone(),
        instrument: request.instrument.clone(),
        timeframe_ms: request.timeframe_ms,
        graph_sha256,
        source_sha256,
        last_closed_ms,
        available_at_ms: request.available_at_ms,
        produced_at_ms,
        observed_bars,
        action: projection.action,
        signal_known: projection.signal_known,
    })
}

impl AnalyticsService {
    /// Evaluate only a Research-owned, independently verified real public
    /// candle capture. The supplied request cannot forge candle values or the
    /// Research acquisition timestamp of this particular capture. The source
    /// does not prove first venue publication or first observer availability.
    /// The Edge read wraps this internal result with capture provenance.
    pub async fn evaluate_captured_graph_signal(
        &self,
        request: CapturedGraphRequest,
    ) -> Result<GraphSignalOutcome, String> {
        if !(1..=MAX_CAPTURED_CLOSED_BARS).contains(&request.limit) {
            return Ok(error(GraphSignalReason::InvalidInput));
        }
        if request.spec.validate_structure().is_err() {
            return Ok(error(GraphSignalReason::InvalidGraph));
        }
        let captured = acquire_verified_graph_capture(
            &self.sources.bootstrap,
            request.instrument.as_str(),
            request.timeframe_ms,
            request.limit,
        )
        .await;
        let capture = match captured {
            Ok(capture) => capture,
            Err(GraphSignalReason::SourceUnavailable) => {
                return Ok(unknown(GraphSignalReason::SourceUnavailable));
            }
            Err(reason) => return Ok(error(reason)),
        };
        let input = match input_from_verified_capture(request, capture) {
            Ok(input) => input,
            Err(GraphSignalReason::SourceUnavailable) => {
                return Ok(unknown(GraphSignalReason::SourceUnavailable));
            }
            Err(reason) => return Ok(error(reason)),
        };
        let result = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(evaluate_graph_at(&input, now_ms()))
            })
            .await;
        Ok(match result {
            Ok(outcome) => outcome,
            Err(reason) if reason == "CPU_QUEUE_FULL" => unknown(GraphSignalReason::ResourceBusy),
            Err(_) => error(GraphSignalReason::EvaluationFailed),
        })
    }

    /// Full historical evidence from a bounded, independently verified pinned
    /// SPOT dataset. Never emits a live proposal or sends to trading Engine.
    pub async fn replay_pinned_graph_signal(
        &self,
        request: HistoricalGraphSignalRequest,
    ) -> Result<HistoricalGraphSignalOutcome, String> {
        let store = self.artifacts.clone();
        let result = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(replay_pinned_graph_at(&store, request))
            })
            .await;
        Ok(match result {
            Ok(outcome) => outcome,
            Err(reason) if reason == "CPU_QUEUE_FULL" => {
                historical_unknown(HistoricalGraphReason::ResourceBusy)
            }
            Err(_) => historical_error(HistoricalGraphReason::EvaluationFailed),
        })
    }

    /// Evaluate only finalised caller-supplied candles; no source acquisition,
    /// account state, order sender, financial database or Engine involvement.
    pub async fn evaluate_graph_signal(
        &self,
        request: GraphSignalInput,
    ) -> Result<GraphSignalOutcome, String> {
        // Queuing time is not computation time: stamp the result only when
        // its CPU turn actually begins, after the bounded admission queue.
        let result = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(evaluate_graph_at(&request, now_ms()))
            })
            .await;
        Ok(match result {
            Ok(outcome) => outcome,
            Err(reason) if reason == "CPU_QUEUE_FULL" => unknown(GraphSignalReason::ResourceBusy),
            Err(_) => error(GraphSignalReason::EvaluationFailed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_analysis::query_plan::COMPOSITION_VERSION;
    use okx_research_protocol::{
        research_ipc::{
            GraphClosedBar, SignalDefinitionId, SignalDefinitionVersion, SignalInstrumentId,
        },
        strategy_contract::{
            GRAPH_SIGNAL_VERSION, GraphAction, GraphPosition, GraphSignalSpec, MissingSignalPolicy,
        },
    };

    fn spec(missing: MissingSignalPolicy) -> GraphSignalSpec {
        GraphSignalSpec {
            version: GRAPH_SIGNAL_VERSION.into(),
            graph: serde_json::from_value(serde_json::json!({
                "version":COMPOSITION_VERSION,
                "steps":[
                    {"id":"r","op":"returns_series","input":"close"},
                    {"id":"buy","op":"greater_than","input":"r","threshold":0.0}
                ],
                "result_steps":["buy"]
            }))
            .unwrap(),
            signal_step: "buy".into(),
            target_if_true: 1,
            target_if_false: 0,
            missing,
        }
    }

    fn input(prices: &[Option<f64>], missing: MissingSignalPolicy) -> GraphSignalInput {
        let bars = prices
            .iter()
            .enumerate()
            .map(|(index, close)| GraphClosedBar {
                time_ms: 1_000_000 + u64::try_from(index).unwrap() * 60_000,
                open: *close,
                high: *close,
                low: *close,
                close: *close,
                volume: Some(1.0),
            })
            .collect::<Vec<_>>();
        let available_at_ms = bars.last().unwrap().time_ms + 1_000;
        GraphSignalInput {
            schema: GraphSignalInput::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("research_graph".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("v1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT-SWAP".into()).unwrap(),
            timeframe_ms: 60_000,
            available_at_ms,
            spec: spec(missing),
            bars,
        }
    }

    #[test]
    fn graph_proposal_is_deterministic_research_evidence_without_financial_fields() {
        let request = input(
            &[Some(100.0), Some(105.0), Some(100.0), Some(104.0)],
            MissingSignalPolicy::Hold,
        );
        let first = evaluate_graph_at(&request, request.available_at_ms + 1_000);
        let second = evaluate_graph_at(&request, request.available_at_ms + 1_000);
        assert_eq!(first, second);
        let GraphSignalOutcome::Proposal(proposal) = first else {
            panic!("expected typed proposal");
        };
        assert_eq!(proposal.action, GraphAction::SetTarget(GraphPosition::Long));
        assert!(proposal.signal_known);
        assert_eq!(proposal.observed_bars, 4);
        let wire = serde_json::to_value(proposal).unwrap();
        assert!(wire.get("order_id").is_none());
        assert!(wire.get("account_id").is_none());
        assert!(wire.get("risk_limit").is_none());
        assert!(wire.get("send_enabled").is_none());
    }

    #[test]
    fn missing_observation_preserves_explicit_hold_vs_flat_policy() {
        let holds = input(&[Some(100.0), Some(101.0), None], MissingSignalPolicy::Hold);
        let flats = input(&[Some(100.0), Some(101.0), None], MissingSignalPolicy::Flat);
        let GraphSignalOutcome::Proposal(hold) =
            evaluate_graph_at(&holds, holds.available_at_ms + 1_000)
        else {
            panic!("expected Hold");
        };
        let GraphSignalOutcome::Proposal(flat) =
            evaluate_graph_at(&flats, flats.available_at_ms + 1_000)
        else {
            panic!("expected Flat");
        };
        assert_eq!(hold.action, GraphAction::Hold);
        assert_eq!(flat.action, GraphAction::SetTarget(GraphPosition::Flat));
        assert!(!hold.signal_known);
        assert!(!flat.signal_known);
    }

    #[test]
    fn projection_rejects_unavailable_source_with_canonical_diagnostic() {
        let mut request = input(&[Some(100.0), Some(101.0)], MissingSignalPolicy::Hold);
        request.spec.graph.steps[0].input = "open_interest".into();
        let GraphSignalOutcome::Error(diagnostic) =
            evaluate_graph_at(&request, request.available_at_ms + 1_000)
        else {
            panic!("expected typed source rejection");
        };
        assert_eq!(diagnostic.reason, GraphSignalReason::SourceUnavailable);
        let composition = diagnostic.composition_diagnostic.unwrap();
        assert_eq!(
            composition.reason,
            CompositionFailureReason::SourceUnavailable
        );
        assert_eq!(
            composition.location.to_string(),
            "composition.steps[0].input"
        );
    }

    #[test]
    fn historical_missing_root_is_unavailable_not_invalid_or_expired() {
        let temp = tempfile::tempdir().unwrap();
        let store = okx_research::ResearchArtifactStore::at(temp.path());
        let request = HistoricalGraphSignalRequest {
            schema: HistoricalGraphSignalRequest::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("historical".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("v1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT".into()).unwrap(),
            timeframe_ms: 60_000,
            start_ms: 60_000,
            end_ms: 240_000,
            dataset_artifact_id: ResearchSha256Ref::new(format!("sha256:{}", "a".repeat(64)))
                .unwrap(),
            spec: spec(MissingSignalPolicy::Hold),
        };
        assert_eq!(
            replay_pinned_graph_at(&store, request),
            historical_unknown(HistoricalGraphReason::PinnedUnavailable)
        );
    }

    #[test]
    fn unknown_and_error_are_not_graph_actions() {
        let mut too_short = input(&[Some(100.0)], MissingSignalPolicy::Hold);
        // A valid request with no eligible closed-bar signal is an unknown.
        assert!(matches!(
            evaluate_graph_at(&too_short, too_short.available_at_ms + 1_000),
            GraphSignalOutcome::Unknown(_)
        ));
        too_short.schema = "incorrect".into();
        assert!(matches!(
            evaluate_graph_at(&too_short, too_short.available_at_ms + 1_000),
            GraphSignalOutcome::Error(_)
        ));
    }
}
