use super::super::named_graph::{CompileFailure, compile_named_graph};
use super::{
    AnalyticsService, acquire_verified_graph_capture, bars_from_verified_capture,
    named_artifact::{NamedGraphArtifact, load_named_graph_artifact, publish_named_graph_artifact},
    now_ms, projection_failure_reason,
};
use okx_analysis::query_plan::ClosedBar;
use okx_research::graph_signal::ClosedGraphProjectionEvaluator;
use okx_research::{ResearchArtifactStore, sha256_bytes};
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

use okx_strategy_core::query_plan::{CompositionAdmissionError, CompositionRevisions};

struct PreparedNamedGraph {
    evaluator: ClosedGraphProjectionEvaluator,
    graph_sha256: SignalSourceDigest,
    operation_revisions: CompositionRevisions,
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
    let compiled = compile_named_graph(&request.spec, &request.snapshot, u64::from(request.limit))
        .map_err(|error| match error {
            CompileFailure::SnapshotHash => failure(GraphSignalReason::InvalidGraph, None),
            CompileFailure::Graph(detail) => compile_failure(detail.into()),
            CompileFailure::Admission(error) => compile_failure(error),
            CompileFailure::FingerprintHash => failure(GraphSignalReason::EvaluationFailed, None),
        })?;
    let graph_sha256 = digest(compiled.fingerprint.as_str())?;
    let operation_revisions = CompositionRevisions::capture([&compiled.expanded.graph]);
    let checked = compiled.checked;
    let evaluator = ClosedGraphProjectionEvaluator::new_typed(checked).map_err(compile_failure)?;
    Ok(PreparedNamedGraph {
        evaluator,
        graph_sha256,
        operation_revisions,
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
    Outcome::Error(NamedCapturedGraphSignalDiagnostic {
        reason,
        detail,
        composition_diagnostic: None,
    })
}

fn unknown(reason: GraphSignalReason) -> Outcome {
    Outcome::Unknown(NamedCapturedGraphSignalDiagnostic {
        reason,
        detail: None,
        composition_diagnostic: None,
    })
}

fn compile_failure(error: CompositionAdmissionError) -> Outcome {
    let reason = match projection_failure_reason(&error) {
        GraphSignalReason::EvaluationFailed => GraphSignalReason::InvalidGraph,
        reason => reason,
    };
    if reason == GraphSignalReason::InsufficientWarmup {
        return unknown(reason);
    }
    let composition_diagnostic = error.diagnostic();
    let detail = error.to_string();
    // Named signature/structure diagnostics remain independently bounded.
    let detail = detail
        .is_ascii()
        .then(|| detail.chars().take(1024).collect());
    Outcome::Error(NamedCapturedGraphSignalDiagnostic {
        reason,
        detail,
        composition_diagnostic,
    })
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
    if capture.operation_revisions.is_none() {
        return failure(
            GraphSignalReason::InvalidGraph,
            Some("COMPOSITION_REVISIONS_UNAVAILABLE".into()),
        );
    }
    let proposal = prepare(&capture.request).and_then(|prepared| {
        capture
            .require_revisions(&prepared.operation_revisions)
            .map_err(|detail| failure(GraphSignalReason::InvalidGraph, Some(detail.into())))?;
        prepared.project(
            &capture.request,
            &capture.bars,
            capture.proposal.available_at_ms,
            capture.proposal.produced_at_ms,
        )
    });
    match proposal {
        Ok(proposal) if proposal == capture.proposal => evidence(request.artifact_id, capture),
        Err(outcome) => outcome,
        Ok(_) => failure(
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
                let operation_revisions = prepared.operation_revisions.clone();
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
                    operation_revisions: Some(operation_revisions),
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
