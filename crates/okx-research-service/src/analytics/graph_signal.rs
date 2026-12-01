//! Research-owned read-only causal graph projection. Neither this evaluator
//! nor its typed IPC result can claim a financial decision or send an order.
//! The worker uses its existing bounded CPU executor; there is no new job
//! table, transport, outbox, runtime owner, or Engine dependency.
use super::AnalyticsService;
use okx_analysis::query_plan::ClosedBar;
use okx_research_protocol::research_ipc::{
    GraphSignalDiagnostic, GraphSignalInput, GraphSignalOutcome, GraphSignalProposal,
    GraphSignalReason, SignalSourceDigest,
};
use sha2::{Digest, Sha256};

fn now_ms() -> u64 {
    jiff::Timestamp::now().as_millisecond().max(0) as u64
}

fn unknown(reason: GraphSignalReason) -> GraphSignalOutcome {
    GraphSignalOutcome::Unknown(GraphSignalDiagnostic { reason })
}

fn error(reason: GraphSignalReason) -> GraphSignalOutcome {
    GraphSignalOutcome::Error(GraphSignalDiagnostic { reason })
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

    let bars: Result<Vec<ClosedBar>, _> = request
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
    let projection = match okx_research::graph_signal::project_graph_closed(&request.spec, &bars) {
        Ok(projection) => projection,
        Err(reason) if reason.contains("INSUFFICIENT_BARS_FOR_WARMUP") => {
            return unknown(GraphSignalReason::InsufficientWarmup);
        }
        Err(reason)
            if reason.contains("SOURCE_NOT_SUPPORTED")
                || reason.contains("SOURCE_UNAVAILABLE") =>
        {
            // This endpoint consumes supplied OHLCV only. An external source
            // declaration cannot be fulfilled here, so the graph is not
            // admissible; it is not a transient market-data observation.
            return error(GraphSignalReason::SourceUnavailable);
        }
        Err(reason)
            if reason.contains("composition.") || reason.contains("graph_signal:") =>
        {
            return error(GraphSignalReason::InvalidGraph);
        }
        Err(_) => return error(GraphSignalReason::EvaluationFailed),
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
            Err(reason) if reason == "CPU_QUEUE_FULL" => {
                unknown(GraphSignalReason::ResourceBusy)
            }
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
        assert_eq!(
            proposal.action,
            GraphAction::SetTarget(GraphPosition::Long)
        );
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
        let holds = input(
            &[Some(100.0), Some(101.0), None],
            MissingSignalPolicy::Hold,
        );
        let flats = input(
            &[Some(100.0), Some(101.0), None],
            MissingSignalPolicy::Flat,
        );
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
        assert_eq!(
            flat.action,
            GraphAction::SetTarget(GraphPosition::Flat)
        );
        assert!(!hold.signal_known);
        assert!(!flat.signal_known);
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
