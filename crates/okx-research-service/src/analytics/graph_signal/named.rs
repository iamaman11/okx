use super::{
    AnalyticsService, acquire_verified_graph_capture, bars_from_verified_capture,
    named_artifact::{NamedGraphArtifact, load_named_graph_artifact, publish_named_graph_artifact},
    now_ms,
};
use okx_analysis::query_plan::{COMPOSITION_VERSION, ClosedBar};
use okx_research::graph_signal::{CheckedGraphSignal, ClosedGraphProjectionEvaluator};
use okx_research::{ResearchArtifactStore, canonical_sha256, sha256_bytes};
use okx_research_protocol::{
    named_graph::{
        NamedCapturedGraphSignalDiagnostic, NamedCapturedGraphSignalEvidence,
        NamedCapturedGraphSignalOutcome as Outcome, NamedCapturedGraphSignalReplayRequest,
        NamedCapturedGraphSignalRequest,
    },
    research_ipc::{
        GraphClosedBar, GraphSignalProposal, GraphSignalReason, ResearchSha256Ref,
        SignalSourceDigest, graph_source_preimage,
    },
};
use okx_strategy_core::named_series::{FunctionSnapshot, compile_named_composition};

struct PreparedNamedGraph {
    evaluator: ClosedGraphProjectionEvaluator,
    graph_sha256: SignalSourceDigest,
}

fn prepare(request: &NamedCapturedGraphSignalRequest) -> Result<PreparedNamedGraph, Outcome> {
    request.validate_structure().map_err(|detail| {
        let reason = if detail == "INVALID_CAPTURED_NAMED_GRAPH_SIGNAL_INPUT" {
            GraphSignalReason::InvalidInput
        } else {
            GraphSignalReason::InvalidGraph
        };
        failure(reason, Some(detail))
    })?;
    let snapshot_hash = canonical_sha256(&request.snapshot.sorted_definitions())
        .map_err(|_| failure(GraphSignalReason::InvalidGraph, None))?;
    if snapshot_hash != request.snapshot.content_sha256.as_str() {
        return Err(failure(
            GraphSignalReason::InvalidGraph,
            Some("snapshot.content_sha256:MISMATCH".into()),
        ));
    }

    let snapshot =
        FunctionSnapshot::new(request.snapshot.definitions.clone()).map_err(compile_failure)?;
    let compiled = compile_named_composition(
        request.spec.graph.clone(),
        &snapshot,
        u64::from(request.limit),
    )
    .map_err(compile_failure)?;
    let (graph, projections) = compiled.into_parts();
    let signal_step = projections
        .get(&request.spec.signal_step)
        .cloned()
        .ok_or_else(|| compile_failure("spec.signal_step:UNPROJECTED".into()))?;

    // Hash the authored recipe, canonical exact definitions identity, and
    // ordered expanded graph together. Both the alias map and resolved
    // signal are included because a named projection can return an alias.
    let steps: Vec<_> = graph.steps().iter().map(|step| &step.step).collect();
    let hash = canonical_sha256(&(
        "okx.research.captured-named-graph-fingerprint/v1",
        &request.snapshot.content_sha256,
        &request.spec,
        COMPOSITION_VERSION,
        steps,
        graph.result_steps(),
        &projections,
        &signal_step,
    ))
    .map_err(|_| failure(GraphSignalReason::EvaluationFailed, None))?;
    let graph_sha256 = digest(&hash)?;
    let checked = CheckedGraphSignal::from_checked(
        graph,
        signal_step.clone(),
        request.spec.target_if_false,
        request.spec.target_if_true,
        request.spec.missing,
    )
    .map_err(|detail| {
        if detail == "graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT" {
            compile_failure(format!(
                "spec.signal_step:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT:resolved={signal_step}"
            ))
        } else {
            compile_failure(detail)
        }
    })?;
    let evaluator = ClosedGraphProjectionEvaluator::new(checked).map_err(compile_failure)?;
    Ok(PreparedNamedGraph {
        evaluator,
        graph_sha256,
    })
}

fn digest(hash: &str) -> Result<SignalSourceDigest, Outcome> {
    hash.strip_prefix("sha256:")
        .and_then(|hash| SignalSourceDigest::new(hash.to_owned()).ok())
        .ok_or_else(|| failure(GraphSignalReason::EvaluationFailed, None))
}

impl PreparedNamedGraph {
    fn project(
        self,
        request: &NamedCapturedGraphSignalRequest,
        bars: &[GraphClosedBar],
        available_at_ms: u64,
        produced_at_ms: u64,
    ) -> Result<GraphSignalProposal, Outcome> {
        let input_error = || failure(GraphSignalReason::InvalidInput, None);
        if produced_at_ms < available_at_ms
            || !bars.last().is_some_and(|last| {
                last.time_ms
                    .checked_add(request.timeframe_ms)
                    .is_some_and(|end| end <= available_at_ms)
            })
        {
            return Err(input_error());
        }
        let source = graph_source_preimage(&request.instrument, request.timeframe_ms, bars)
            .map_err(|_| input_error())?;
        let closed: Vec<_> = bars
            .iter()
            .map(|bar| ClosedBar {
                // graph_source_preimage checked the positive i64 bound.
                timestamp_ms: bar.time_ms as i64,
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                volume: bar.volume,
            })
            .collect();
        let projection = self.evaluator.project(&closed).map_err(|detail| {
            if detail == "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP" {
                unknown(GraphSignalReason::InsufficientWarmup)
            } else {
                failure(GraphSignalReason::EvaluationFailed, None)
            }
        })?;
        Ok(GraphSignalProposal {
            schema: GraphSignalProposal::SCHEMA.into(),
            strategy_id: request.strategy_id.clone(),
            strategy_version: request.strategy_version.clone(),
            instrument: request.instrument.clone(),
            timeframe_ms: request.timeframe_ms,
            graph_sha256: self.graph_sha256,
            source_sha256: digest(&sha256_bytes(&source))?,
            last_closed_ms: projection.last_closed_ms as u64,
            available_at_ms,
            produced_at_ms,
            observed_bars: projection.observed_bars as u32,
            signal_known: projection.signal_known,
            action: projection.action,
        })
    }
}

fn failure(reason: GraphSignalReason, detail: Option<String>) -> Outcome {
    Outcome::Error(NamedCapturedGraphSignalDiagnostic { reason, detail })
}

fn unknown(reason: GraphSignalReason) -> Outcome {
    Outcome::Unknown(NamedCapturedGraphSignalDiagnostic {
        reason,
        detail: None,
    })
}

fn compile_failure(detail: String) -> Outcome {
    if detail == "graph_signal:INSUFFICIENT_BARS_FOR_WARMUP" {
        return unknown(GraphSignalReason::InsufficientWarmup);
    }
    let reason = if detail.contains("SOURCE_NOT_SUPPORTED") {
        GraphSignalReason::SourceUnavailable
    } else {
        GraphSignalReason::InvalidGraph
    };
    // References and identifiers are bounded by the protocol. Keep public
    // diagnostics bounded independently of any compiler message changes.
    let detail = detail
        .is_ascii()
        .then(|| detail.chars().take(1024).collect());
    failure(reason, detail)
}

fn cpu_failure(code: &str) -> Outcome {
    if code == "CPU_QUEUE_FULL" {
        unknown(GraphSignalReason::ResourceBusy)
    } else {
        failure(GraphSignalReason::EvaluationFailed, None)
    }
}

fn capture_failure(reason: GraphSignalReason) -> Outcome {
    if reason == GraphSignalReason::SourceUnavailable {
        unknown(reason)
    } else {
        failure(reason, None)
    }
}

fn evidence(artifact_id: ResearchSha256Ref, capture: NamedGraphArtifact) -> Outcome {
    Outcome::Proposal(Box::new(NamedCapturedGraphSignalEvidence {
        schema: NamedCapturedGraphSignalEvidence::SCHEMA.into(),
        artifact_id,
        definition_snapshot_sha256: capture.definition_snapshot_sha256,
        proposal: capture.proposal,
    }))
}

fn replay(
    store: &ResearchArtifactStore,
    request: NamedCapturedGraphSignalReplayRequest,
) -> Outcome {
    if let Err(detail) = request.validate_structure() {
        return failure(GraphSignalReason::InvalidInput, Some(detail));
    }
    let capture = match load_named_graph_artifact(store, request.artifact_id.as_str()) {
        Ok(capture) => capture,
        Err(detail) => return failure(GraphSignalReason::InvalidInput, Some(detail)),
    };
    let proposal = prepare(&capture.request).and_then(|prepared| {
        prepared.project(
            &capture.request,
            &capture.bars,
            capture.proposal.available_at_ms,
            capture.proposal.produced_at_ms,
        )
    });
    match proposal {
        Ok(proposal) if proposal == capture.proposal => evidence(request.artifact_id, capture),
        _ => failure(
            GraphSignalReason::EvaluationFailed,
            Some("NAMED_GRAPH_ARTIFACT_REPLAY_MISMATCH".into()),
        ),
    }
}

impl AnalyticsService {
    pub async fn evaluate_captured_named_graph_signal(
        &self,
        request: NamedCapturedGraphSignalRequest,
    ) -> Outcome {
        let admitted_at_ms = now_ms();
        let prepared = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(prepare(&request).map(|p| (p, request)))
            })
            .await;
        let (prepared, mut request) = match prepared {
            Ok(Ok(admitted)) => admitted,
            Ok(Err(outcome)) => return outcome,
            Err(code) => return cpu_failure(&code),
        };
        let captured = acquire_verified_graph_capture(
            &self.sources.bootstrap,
            request.instrument.as_str(),
            request.timeframe_ms,
            request.limit,
        )
        .await;
        let captured = match captured {
            Ok(captured) => captured,
            Err(reason) => return capture_failure(reason),
        };
        let available_at_ms = captured.acquired_at_ms;
        if available_at_ms < admitted_at_ms {
            return failure(GraphSignalReason::InvalidInput, None);
        }
        let bars = match bars_from_verified_capture(request.timeframe_ms, captured) {
            Ok(bars) => bars,
            Err(reason) => return capture_failure(reason),
        };
        let store = self.artifacts.clone();
        let result = self
            .cpu
            .run(Default::default(), move |_| {
                let proposal = match prepared.project(&request, &bars, available_at_ms, now_ms()) {
                    Ok(proposal) => proposal,
                    Err(outcome) => return Ok(outcome),
                };
                request
                    .snapshot
                    .definitions
                    .sort_by(|left, right| left.key.cmp(&right.key));
                let capture = NamedGraphArtifact {
                    definition_snapshot_sha256: request.snapshot.content_sha256.clone(),
                    request,
                    bars,
                    proposal,
                };
                let artifact_id = match publish_named_graph_artifact(&store, &capture) {
                    Ok(id) => ResearchSha256Ref::new(id)
                        .map_err(|_| "NAMED_GRAPH_ARTIFACT_INVALID".to_owned())?,
                    Err(detail) => {
                        return Ok(failure(GraphSignalReason::EvaluationFailed, Some(detail)));
                    }
                };
                Ok(evidence(artifact_id, capture))
            })
            .await;
        result.unwrap_or_else(|code| cpu_failure(&code))
    }

    pub async fn replay_captured_named_graph_signal(
        &self,
        request: NamedCapturedGraphSignalReplayRequest,
    ) -> Outcome {
        let store = self.artifacts.clone();
        self.cpu
            .run(Default::default(), move |_| Ok(replay(&store, request)))
            .await
            .unwrap_or_else(|code| cpu_failure(&code))
    }
}
