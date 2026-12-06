//! Immutable named capture inputs and the evidence expected on replay.

use okx_research::{ResearchArtifactStore, ResearchError, sha256_bytes};
use okx_research_protocol::{
    named_graph::NamedCapturedGraphSignalRequest,
    research_ipc::{
        CapturedGraphSignalRequest, GraphClosedBar, GraphSignalProposal, ResearchSha256Ref,
        graph_source_preimage,
    },
};
use okx_strategy_core::query_plan::CompositionRevisions;
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "okx.research.named-captured-graph-replay-input/v1";
// Edge requests are at most 64 KiB. Even 1,000 normalized OHLCV rows and the
// enclosing receipt fit in this independently enforced artifact read budget.
const MAX_BYTES: u64 = 512 * 1024;
const INVALID: &str = "NAMED_GRAPH_ARTIFACT_INVALID";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NamedGraphArtifact {
    pub request: NamedCapturedGraphSignalRequest,
    pub bars: Vec<GraphClosedBar>,
    pub proposal: GraphSignalProposal,
    pub definition_snapshot_sha256: ResearchSha256Ref,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_revisions: Option<CompositionRevisions>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    schema: String,
    capture: T,
}

impl NamedGraphArtifact {
    pub(super) fn require_revisions(
        &self,
        expected: &CompositionRevisions,
    ) -> Result<(), &'static str> {
        match &self.operation_revisions {
            None => Err("COMPOSITION_REVISIONS_UNAVAILABLE"),
            Some(actual) if actual == expected => Ok(()),
            Some(_) => Err("COMPOSITION_REVISION_MISMATCH"),
        }
    }

    fn validate_binding(&self) -> Result<(), String> {
        let request = &self.request;
        let proposal = &self.proposal;
        let bars = &self.bars;
        let expected_count = usize::from(request.limit);
        if request.validate_structure().is_err()
            || self.definition_snapshot_sha256 != request.snapshot.content_sha256
            || proposal.schema != GraphSignalProposal::SCHEMA
            || proposal.strategy_id != request.strategy_id
            || proposal.strategy_version != request.strategy_version
            || proposal.instrument != request.instrument
            || proposal.timeframe_ms != request.timeframe_ms
            || proposal.observed_bars as usize != bars.len()
            || bars.len() > expected_count
            || (request.limit > CapturedGraphSignalRequest::SINGLE_PAGE_MAX_CLOSED_BARS
                && bars.len() != expected_count)
            || proposal.produced_at_ms < proposal.available_at_ms
            || !bars.last().is_some_and(|last| {
                last.time_ms == proposal.last_closed_ms
                    && last
                        .time_ms
                        .checked_add(proposal.timeframe_ms)
                        .is_some_and(|closed| closed <= proposal.available_at_ms)
            })
            || !bars.windows(2).all(|pair| {
                pair[0].time_ms.checked_add(proposal.timeframe_ms) == Some(pair[1].time_ms)
            })
            || bars.iter().any(|bar| {
                [bar.open, bar.high, bar.low, bar.close, bar.volume]
                    .iter()
                    .any(Option::is_none)
            })
        {
            return Err(INVALID.into());
        }
        let source = graph_source_preimage(&request.instrument, request.timeframe_ms, bars)
            .map_err(|_| INVALID.to_owned())?;
        if sha256_bytes(&source).strip_prefix("sha256:") != Some(proposal.source_sha256.as_str()) {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

pub(super) fn publish_named_graph_artifact(
    store: &ResearchArtifactStore,
    artifact: &NamedGraphArtifact,
) -> Result<String, String> {
    artifact.validate_binding()?;
    if artifact.operation_revisions.is_none() {
        return Err("COMPOSITION_REVISIONS_UNAVAILABLE".into());
    }
    let bytes = serde_json::to_vec(&Stored {
        schema: SCHEMA.to_owned(),
        capture: artifact,
    })
    .map_err(|_| INVALID.to_owned())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(INVALID.into());
    }
    let id = sha256_bytes(&bytes);
    // This is a captured source for subsequent compilation/reexecution. It
    // belongs in the existing metered source cache. The job evidence sweep
    // only roots catalog-referenced objects and would delete this synchronous
    // read's inputs on restart if publication used that evidence namespace.
    store.publish_source_bytes(&id, &bytes).map_err(|error| {
        if matches!(error, ResearchError::StorageByteQuotaExceeded { .. }) {
            "NAMED_GRAPH_ARTIFACT_QUOTA"
        } else {
            "NAMED_GRAPH_ARTIFACT_PUBLISH_FAILED"
        }
        .to_owned()
    })?;
    Ok(id)
}

pub(super) fn load_named_graph_artifact(
    store: &ResearchArtifactStore,
    artifact_id: &str,
) -> Result<NamedGraphArtifact, String> {
    let bytes = store
        .read_source_bytes_bounded(artifact_id, MAX_BYTES)
        .map_err(|error| match error {
            ResearchError::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
                "NAMED_GRAPH_ARTIFACT_NOT_FOUND".to_owned()
            }
            _ => INVALID.to_owned(),
        })?;
    let stored: Stored<NamedGraphArtifact> =
        serde_json::from_slice(&bytes).map_err(|_| INVALID.to_owned())?;
    if stored.schema != SCHEMA {
        return Err(INVALID.into());
    }
    stored.capture.validate_binding()?;
    Ok(stored.capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research_protocol::{
        named_graph::{
            FormalArgument, FunctionDefinition, FunctionKey, NamedComposition,
            NamedFunctionSnapshot, NamedGraphSignalSpec, SeriesCall, SeriesNode, Unit,
        },
        research_ipc::{
            SignalDefinitionId, SignalDefinitionVersion, SignalInstrumentId, SignalSourceDigest,
        },
        strategy_contract::{GraphAction, MissingSignalPolicy, SeriesOp, SeriesStep},
    };

    fn captured() -> NamedGraphArtifact {
        let frame = 60_000;
        let bars = vec![GraphClosedBar {
            time_ms: frame,
            open: Some(f64::from_bits(0x3ff0_0000_0000_0001)),
            high: Some(2.0),
            low: Some(1.0),
            close: Some(2.0),
            volume: Some(20.0),
        }];
        let key = FunctionKey {
            name: "exact_definition".into(),
            revision: 42,
        };
        let definitions = vec![FunctionDefinition {
            key: key.clone(),
            arguments: vec![FormalArgument {
                name: "price".into(),
                unit: Unit::Price,
            }],
            body: vec![SeriesNode::Step(SeriesStep {
                id: "signal".into(),
                op: SeriesOp::GreaterThan,
                input: "price".into(),
                period: None,
                quantile_bps: None,
                threshold: Some(1.5),
                factor: None,
                when: None,
                other: None,
            })],
            output: "signal".into(),
            output_unit: Unit::Boolean,
        }];
        let snapshot_hash =
            ResearchSha256Ref::new(okx_research::canonical_sha256(&definitions).unwrap()).unwrap();
        let request = NamedCapturedGraphSignalRequest {
            schema: NamedCapturedGraphSignalRequest::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("example".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT".into()).unwrap(),
            timeframe_ms: frame,
            limit: 1,
            spec: NamedGraphSignalSpec {
                graph: NamedComposition {
                    nodes: vec![SeriesNode::Call(SeriesCall {
                        id: "called".into(),
                        function: key,
                        arguments: vec!["close".into()],
                    })],
                    result_steps: vec!["called".into()],
                },
                signal_step: "called".into(),
                target_if_true: 1,
                target_if_false: 0,
                missing: MissingSignalPolicy::Hold,
            },
            snapshot: NamedFunctionSnapshot {
                definitions,
                content_sha256: snapshot_hash.clone(),
            },
        };
        let bytes = graph_source_preimage(&request.instrument, frame, &bars).unwrap();
        let source_hash = sha256_bytes(&bytes);
        let proposal = GraphSignalProposal {
            schema: GraphSignalProposal::SCHEMA.into(),
            strategy_id: request.strategy_id.clone(),
            strategy_version: request.strategy_version.clone(),
            instrument: request.instrument.clone(),
            timeframe_ms: frame,
            graph_sha256: SignalSourceDigest::new("a".repeat(64)).unwrap(),
            source_sha256: SignalSourceDigest::new(source_hash[7..].to_owned()).unwrap(),
            last_closed_ms: frame,
            available_at_ms: 2 * frame,
            produced_at_ms: 2 * frame + 1,
            observed_bars: 1,
            signal_known: false,
            action: GraphAction::Hold,
        };
        let compiled = super::super::super::named_graph::compile_named_graph(
            &request.spec,
            &request.snapshot,
            u64::from(request.limit),
        )
        .ok()
        .unwrap();
        let operation_revisions = CompositionRevisions::capture([&compiled.expanded.graph]);
        NamedGraphArtifact {
            request,
            bars,
            proposal,
            definition_snapshot_sha256: snapshot_hash,
            operation_revisions: Some(operation_revisions),
        }
    }

    #[test]
    fn named_capture_artifact_reopens_with_exact_snapshot_and_source_bits() {
        let temporary = tempfile::tempdir().unwrap();
        let capture = captured();
        let id = {
            let store = ResearchArtifactStore::at(temporary.path());
            let id = publish_named_graph_artifact(&store, &capture).unwrap();
            assert_eq!(publish_named_graph_artifact(&store, &capture).unwrap(), id);
            assert_eq!(store.storage_stats().unwrap().source_files, 1);
            assert!(
                store
                    .begin_evidence_collection()
                    .unwrap()
                    .inventory_evidence(1)
                    .unwrap()
                    .is_empty()
            );
            id
        };
        let reopened = ResearchArtifactStore::at(temporary.path());
        let loaded = load_named_graph_artifact(&reopened, &id).unwrap();
        assert_eq!(loaded.request, capture.request);
        assert_eq!(loaded.proposal, capture.proposal);
        let expected = capture.operation_revisions.as_ref().unwrap();
        assert_eq!(loaded.require_revisions(expected), Ok(()));
        let mut missing = captured();
        missing.operation_revisions = None;
        assert_eq!(
            missing.require_revisions(expected),
            Err("COMPOSITION_REVISIONS_UNAVAILABLE")
        );
        assert_eq!(
            publish_named_graph_artifact(&reopened, &missing).unwrap_err(),
            "COMPOSITION_REVISIONS_UNAVAILABLE"
        );
        let mut mismatched = captured();
        mismatched.operation_revisions = Some(CompositionRevisions::capture([]));
        assert_eq!(
            mismatched.require_revisions(expected),
            Err("COMPOSITION_REVISION_MISMATCH")
        );
        assert_eq!(
            loaded.bars[0].open.unwrap().to_bits(),
            capture.bars[0].open.unwrap().to_bits()
        );
    }

    #[test]
    fn named_capture_artifact_rejects_tampering_mismatched_bindings_and_other_sources() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temporary.path());
        let mut capture = captured();
        let id = publish_named_graph_artifact(&store, &capture).unwrap();
        let path = store.source_cache_dir().join(format!("{}.bin", &id[7..]));
        std::fs::write(path, b"tampered").unwrap();
        assert_eq!(load_named_graph_artifact(&store, &id).unwrap_err(), INVALID);
        assert_eq!(
            publish_named_graph_artifact(&store, &capture).unwrap_err(),
            "NAMED_GRAPH_ARTIFACT_PUBLISH_FAILED"
        );

        let expected_snapshot = capture.definition_snapshot_sha256.clone();
        capture.definition_snapshot_sha256 =
            ResearchSha256Ref::new(sha256_bytes(b"other")).unwrap();
        assert_eq!(
            publish_named_graph_artifact(&store, &capture).unwrap_err(),
            INVALID
        );
        capture.definition_snapshot_sha256 = expected_snapshot;
        capture.request.limit = CapturedGraphSignalRequest::SINGLE_PAGE_MAX_CLOSED_BARS + 1;
        assert_eq!(
            publish_named_graph_artifact(&store, &capture).unwrap_err(),
            INVALID
        );
        capture.request.limit = 1;
        capture.proposal.available_at_ms -= 1;
        assert_eq!(
            publish_named_graph_artifact(&store, &capture).unwrap_err(),
            INVALID
        );
        let bytes = serde_json::to_vec(&Stored {
            schema: SCHEMA.to_owned(),
            capture,
        })
        .unwrap();
        let false_id = sha256_bytes(&bytes);
        store.publish_source_bytes(&false_id, &bytes).unwrap();
        assert_eq!(
            load_named_graph_artifact(&store, &false_id).unwrap_err(),
            INVALID
        );

        let other = b"{}";
        let other_id = sha256_bytes(other);
        store.publish_source_bytes(&other_id, other).unwrap();
        assert_eq!(
            load_named_graph_artifact(&store, &other_id).unwrap_err(),
            INVALID
        );
        assert_eq!(
            load_named_graph_artifact(&store, "../invalid").unwrap_err(),
            INVALID
        );
        let missing = sha256_bytes(b"absent");
        assert_eq!(
            load_named_graph_artifact(&store, &missing).unwrap_err(),
            "NAMED_GRAPH_ARTIFACT_NOT_FOUND"
        );
    }

    #[test]
    fn named_capture_artifact_respects_store_quota_and_independent_read_limit() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at_with_byte_limit(temporary.path(), 1);
        assert_eq!(
            publish_named_graph_artifact(&store, &captured()).unwrap_err(),
            "NAMED_GRAPH_ARTIFACT_QUOTA"
        );
        assert_eq!(store.storage_stats().unwrap().source_files, 0);

        let store = ResearchArtifactStore::at(temporary.path());
        let excessive_bytes = vec![0; MAX_BYTES as usize + 1];
        let id = sha256_bytes(&excessive_bytes);
        store.publish_source_bytes(&id, &excessive_bytes).unwrap();
        assert!(matches!(
            store.read_source_bytes_bounded(&id, MAX_BYTES),
            Err(ResearchError::ArtifactReadLimit)
        ));
        assert_eq!(load_named_graph_artifact(&store, &id).unwrap_err(), INVALID);
    }
}
