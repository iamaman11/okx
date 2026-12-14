use futures_util::{SinkExt, StreamExt};
use okx_analysis::query_plan::ClosedBar;
use okx_research::{
    ResearchArtifactStore,
    graph_signal::{ClosedGraphReplayState, ClosedGraphReplayStream},
    strategy_registry::{Bar, ChunkedDataHash},
};
use okx_research_protocol::{analytics::MarketRequest, research_ipc::*};
use okx_research_service::analytics::jobs::{Jobs, State};
use sha2::{Digest, Sha256};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_util::codec::{FramedRead, FramedWrite, LengthDelimitedCodec};

// These Research-owned, real-process witnesses replace the pre-cutover Engine
// test harness without creating a second Windows IPC test target. The exact
// 10/10 Windows process-test gate remains intact.
#[path = "support/research_extra_witnesses.rs"]
mod research_extra_witnesses;
#[path = "support/research_legacy_witnesses.rs"]
mod research_legacy_witnesses;

fn codec() -> LengthDelimitedCodec {
    LengthDelimitedCodec::builder()
        .max_frame_length(MAX_FRAME_BYTES)
        .new_codec()
}

fn expected_worker_sha256() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| {
        use std::io::Read;
        let mut binary = std::fs::File::open(env!("CARGO_BIN_EXE_okx-research-service"))
            .expect("real Research Worker executable is required");
        let mut hash = Sha256::new();
        let mut page = [0_u8; 64 * 1024];
        loop {
            let bytes = binary.read(&mut page).expect("Research Worker EXE read");
            if bytes == 0 {
                break;
            }
            hash.update(&page[..bytes]);
        }
        format!("{:x}", hash.finalize())
    })
}
async fn send(w: &mut FramedWrite<ChildStdin, LengthDelimitedCodec>, f: HostFrame) {
    w.send(bytes::Bytes::from(serde_json::to_vec(&f).unwrap()))
        .await
        .unwrap();
}
async fn receive(r: &mut FramedRead<ChildStdout, LengthDelimitedCodec>) -> WorkerFrame {
    receive_phase(r, "command_reply").await
}
async fn receive_phase(
    r: &mut FramedRead<ChildStdout, LengthDelimitedCodec>,
    phase: &'static str,
) -> WorkerFrame {
    let started = std::time::Instant::now();
    let bytes = tokio::time::timeout(Duration::from_secs(10), r.next())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "RESEARCH_IPC_RECEIVE_TIMEOUT phase={phase} elapsed_ms={}",
                started.elapsed().as_millis()
            )
        })
        .unwrap_or_else(|| panic!("RESEARCH_IPC_RECEIVE_EOF phase={phase}"))
        .unwrap_or_else(|_| panic!("RESEARCH_IPC_FRAME_INVALID phase={phase}"));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("RESEARCH_IPC_FRAME_DECODE_FAILED phase={phase}"))
}
async fn start(
    root: &Path,
    session: &WorkerSession,
    scope: &ResearchScope,
) -> (
    Child,
    FramedWrite<ChildStdin, LengthDelimitedCodec>,
    FramedRead<ChildStdout, LengthDelimitedCodec>,
) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_okx-research-service"))
        .arg("--root")
        .arg(root)
        .arg("--scope")
        .arg(scope.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = FramedWrite::new(child.stdin.take().unwrap(), codec());
    let mut output = FramedRead::new(child.stdout.take().unwrap(), codec());
    send(
        &mut input,
        HostFrame::Hello {
            protocol: PROTOCOL_VERSION,
            storage: STORAGE_VERSION,
            session: session.clone(),
            scope: scope.clone(),
        },
    )
    .await;
    match receive_phase(&mut output, "startup_hello").await {
        WorkerFrame::Hello {
            session: actual,
            producer_sha256,
            ..
        } if actual == *session => {
            assert_eq!(
                producer_sha256,
                expected_worker_sha256(),
                "real child Hello must identify the exact executable bytes"
            );
        }
        other => panic!("Research child Hello identity mismatch: {other:?}"),
    }
    (child, input, output)
}

#[cfg(windows)]
#[tokio::test]
async fn legacy_and_standalone_workers_cannot_claim_separate_cpu_quotas() {
    use tokio::io::AsyncWriteExt;

    let legacy_root = tempfile::tempdir().unwrap();
    let standalone_root = tempfile::tempdir().unwrap();
    let legacy_scope = ResearchScope::new("legacy-no-overlap-test".into()).unwrap();
    let standalone_scope = ResearchScope::new("standalone-no-overlap-test".into()).unwrap();
    let session = WorkerSession::new("legacy-session".into()).unwrap();
    let (mut legacy, legacy_input, legacy_output) =
        start(legacy_root.path(), &session, &legacy_scope).await;

    // The standalone start gate is a test-only receipt. The second process
    // must fail on the kernel singleton before reading credentials, starting
    // an Edge connection or creating a second resource Job.
    let mut standalone = Command::new(env!("CARGO_BIN_EXE_okx-research-service"))
        .arg("--edge-runtime")
        .arg("--root")
        .arg(standalone_root.path())
        .arg("--scope")
        .arg(standalone_scope.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = standalone.stdin.take().unwrap();
    input
        .write_all(b"RESEARCH_HOST_JOB_ASSIGNED\n")
        .await
        .unwrap();
    drop(input);
    let status = tokio::time::timeout(Duration::from_secs(10), standalone.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(74));
    assert!(
        !standalone_root
            .path()
            .join("research-catalog.sqlite")
            .exists()
    );

    // Direct execution of the built-in provisioning command must not bypass
    // CONTROL's no-rotation-while-running rule or modify Credential Manager.
    let mut provisioner = Command::new(env!("CARGO_BIN_EXE_okx-research-service"))
        .arg("--set-edge-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut token_input = provisioner.stdin.take().unwrap();
    token_input
        .write_all(b"research-test-secret-value-0123456789")
        .await
        .unwrap();
    drop(token_input);
    let credential_status = tokio::time::timeout(Duration::from_secs(10), provisioner.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credential_status.code(), Some(74));

    drop(legacy_input);
    drop(legacy_output);
    legacy.kill().await.unwrap();
    legacy.wait().await.unwrap();
    let (mut reopened, input, output) =
        start(standalone_root.path(), &session, &standalone_scope).await;
    drop(input);
    drop(output);
    reopened.kill().await.unwrap();
    reopened.wait().await.unwrap();
}
#[tokio::test]
async fn child_round_trip_source_and_eof_restart() {
    let root = std::env::temp_dir().join(format!(
        "okx-ipc-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let session = WorkerSession::new("test-session".into()).unwrap();
    let scope = ResearchScope::new("test-scope".into()).unwrap();
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    for (number, command) in [
        (1, ResearchCommand::Capabilities),
        (
            2,
            ResearchCommand::Explain {
                job_id: JobId::new("missing".into()).unwrap(),
            },
        ),
    ] {
        let id = RequestId::new(format!("h{number}")).unwrap();
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: id.clone(),
                session: session.clone(),
                command: Box::new(command),
            },
        )
        .await;
        match receive(&mut output).await {
            WorkerFrame::Response {
                id: got,
                result: Ok(WorkerReply::Product(value)),
                ..
            } if got == id => {
                if number == 1 {
                    assert_eq!(value["schema"], "okx.market.capabilities/v1");
                    assert_eq!(value["limits"]["max_page_rows"], 50);
                    assert!(
                        value["operators"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|operator| {
                                operator["name"] == "returns" && operator["unit"] == "ratio"
                            })
                    );
                }
            }
            other => panic!("unexpected real Worker capability/explain response: {other:?}"),
        }
    }
    let request: MarketRequest = serde_json::from_value(serde_json::json!({"action":"screen","instruments":["BTC-USDT"],"fields":["rolling_mean"],"timeframe_ms":60000,"start_ms":0,"end_ms":6000000})).unwrap();
    let id = RequestId::new("h3".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Market {
                request,
                universe_page: None,
                resolved_instruments: None,
            }),
        },
    )
    .await;
    let mut source_seen = false;
    let mut last_source = None;
    loop {
        match receive(&mut output).await {
            WorkerFrame::SourceRequest { id, session: s, .. } => {
                source_seen = true;
                last_source = Some((id.clone(), s.clone()));
                send(
                    &mut input,
                    HostFrame::SourceReply {
                        id,
                        session: s,
                        result: Err("TEST_SOURCE_UNAVAILABLE".into()),
                    },
                )
                .await;
            }
            WorkerFrame::Response { id: got, .. } if got == id => break,
            _ => panic!("unexpected frame"),
        }
    }
    assert!(source_seen);
    let (id, s) = last_source.unwrap();
    send(
        &mut input,
        HostFrame::SourceReply {
            id,
            session: s,
            result: Err("LATE".into()),
        },
    )
    .await;
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h4".into()).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Capabilities),
        },
    )
    .await;
    assert!(matches!(
        receive(&mut output).await,
        WorkerFrame::Response { result: Ok(_), .. }
    ));

    // One real, isolated Research Worker IPC graph witness on the existing
    // binary and handshake. This shares the process instead of adding another
    // CI integration-test binary or involving the trading Engine.
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../contracts/graph-proposal-golden.json"
    ))
    .unwrap();
    let mut graph: GraphSignalInput = serde_json::from_value(fixture["input"].clone()).unwrap();
    let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    let last_closed = now - 1_000;
    for (index, bar) in graph.bars.iter_mut().enumerate() {
        bar.time_ms = last_closed - (3 - index as u64) * 60_000;
    }
    graph.available_at_ms = now;
    assert!(graph.valid_at(now));
    let request_id = RequestId::new("h5".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: request_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::EvaluateGraphSignal {
                request: graph.clone(),
            }),
        },
    )
    .await;
    let proposal = match receive(&mut output).await {
        WorkerFrame::Response {
            id,
            result: Ok(WorkerReply::GraphSignal(GraphSignalOutcome::Proposal(proposal))),
            ..
        } if id == request_id => proposal,
        other => panic!("real Research graph IPC response mismatch: {other:?}"),
    };
    assert!(proposal.matches_input(&graph));
    assert!(proposal.signal_known);
    assert_eq!(
        serde_json::to_value(proposal.action).unwrap(),
        fixture["expected"]["action"]
    );
    assert_eq!(proposal.last_closed_ms, last_closed);
    assert_eq!(
        proposal.source_sha256.as_str(),
        format!("{:x}", Sha256::digest(graph.source_preimage().unwrap()))
    );
    assert_eq!(
        format!("sha256:{}", proposal.graph_sha256.as_str()),
        okx_research::canonical_sha256(&graph.spec).unwrap()
    );

    let mut malformed = graph.clone();
    malformed.schema = "okx.research.graph-signal-input/unknown".into();
    let invalid_id = RequestId::new("h6".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: invalid_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::EvaluateGraphSignal { request: malformed }),
        },
    )
    .await;
    assert!(matches!(
        receive(&mut output).await,
        WorkerFrame::Response {
            id,
            result: Ok(WorkerReply::GraphSignal(GraphSignalOutcome::Error(
                GraphSignalDiagnostic {
                    reason: GraphSignalReason::InvalidInput,
                    composition_diagnostic: None
                }
            ))),
            ..
        } if id == invalid_id
    ));

    // Historical replay deliberately uses the same Research process, verified
    // local artifact store and graph kernel. No exchange source, Engine, Edge,
    // new child process, integration-test target or CI job is involved.
    let mut pinned_graph = graph;
    pinned_graph.instrument = SignalInstrumentId::new("BTC-USDT".into()).unwrap();
    for (index, bar) in pinned_graph.bars.iter_mut().enumerate() {
        // A fixed historical epoch makes this witness deterministic regardless
        // of the current UTC clock and never pretends that a live bar closed.
        bar.time_ms = (index as u64 + 1) * 60_000;
    }
    let pinned_bars: Vec<Bar> = pinned_graph
        .bars
        .iter()
        .map(|bar| Bar {
            time: bar.time_ms,
            open: bar.open.unwrap(),
            high: bar.high.unwrap(),
            low: bar.low.unwrap(),
            close: bar.close.unwrap(),
            volume: bar.volume.unwrap(),
            funding_rate: None,
        })
        .collect();
    let pinned_start = pinned_bars.first().unwrap().time;
    let pinned_end = pinned_bars.last().unwrap().time + 60_000;
    let mut dataset_hash = ChunkedDataHash::new(pinned_bars.len());
    dataset_hash.update(&pinned_bars).unwrap();
    let dataset_hash = dataset_hash.finish().unwrap();
    let store = ResearchArtifactStore::at(&root);
    let (page_sha, page_path) = store.publish_evidence(&pinned_bars).unwrap();
    let manifest = serde_json::json!({
        "schema":"okx.research.dataset/398.2",
        "instrument":"BTC-USDT",
        "timeframe_ms":60_000,
        "start_ms":pinned_start,
        "end_ms":pinned_end,
        "bar_count":pinned_bars.len(),
        "dataset_hash":dataset_hash,
        "chunks":[page_sha.clone()],
        "bar_time_basis":"utc_open_ms",
        "volume_unit":"base_asset",
        "source":{
            "venue":"okx",
            "kind":"confirmed_closed_candles",
            "version":"okx.public.candles/v1",
            "availability":"closed_bar_confirmed_publication_time_unverified"
        },
        "economic_basis":{
            "product":"spot",
            "instrument":"BTC-USDT",
            "base_asset":"BTC",
            "quote_currency":"USDT",
            "quantity_unit":"base_asset",
            "price_unit":"quote_currency_per_base_asset",
            "reference_time_basis":"pair_name_only_no_reference_capture",
            "replay_arithmetic":"f64_approximation",
            "historical_rules_verified":false,
            "historical_fees_verified":false
        }
    });
    let (manifest_sha, _) = store.publish_evidence(&manifest).unwrap();
    let replay = HistoricalGraphSignalRequest {
        schema: HistoricalGraphSignalRequest::SCHEMA.into(),
        strategy_id: pinned_graph.strategy_id.clone(),
        strategy_version: pinned_graph.strategy_version.clone(),
        instrument: pinned_graph.instrument.clone(),
        timeframe_ms: pinned_graph.timeframe_ms,
        start_ms: pinned_start,
        end_ms: pinned_end,
        dataset_artifact_id: ResearchSha256Ref::new(manifest_sha.clone()).unwrap(),
        spec: pinned_graph.spec.clone(),
    };
    assert!(replay.valid());
    let replay_id = RequestId::new("h7".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: replay_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::ReplayPinnedGraphSignal {
                request: replay.clone(),
            }),
        },
    )
    .await;
    let evidence = match receive(&mut output).await {
        WorkerFrame::Response {
            id,
            result:
                Ok(WorkerReply::HistoricalGraphSignal(HistoricalGraphSignalOutcome::Evidence(evidence))),
            ..
        } if id == replay_id => evidence,
        other => panic!("real Research pinned graph replay mismatch: {other:?}"),
    };
    assert_eq!(evidence.schema, HistoricalGraphSignalEvidence::SCHEMA);
    assert_eq!(evidence.mode, HistoricalGraphMode::HistoricalCounterfactual);
    assert_eq!(
        evidence.source_availability,
        HistoricalSourceAvailability::PublicationTimeUnverified
    );
    assert_eq!(evidence.dataset_artifact_id.as_str(), manifest_sha);
    assert_eq!(evidence.dataset_hash.as_str(), dataset_hash);
    assert_eq!(
        format!("sha256:{}", evidence.graph_sha256.as_str()),
        okx_research::canonical_sha256(&replay.spec).unwrap()
    );
    assert_eq!(
        evidence.source_sha256.as_str(),
        format!(
            "{:x}",
            Sha256::digest(pinned_graph.source_preimage().unwrap())
        )
    );
    assert_eq!(evidence.rows.len(), pinned_bars.len());
    assert!(matches!(
        evidence.rows[0].outcome,
        HistoricalGraphBarOutcome::Unknown(HistoricalGraphBarDiagnostic {
            reason: HistoricalGraphBarReason::InsufficientWarmup
        })
    ));
    assert_eq!(
        evidence.rows.last().unwrap().bar_open_ms,
        pinned_bars.last().unwrap().time
    );
    match evidence.rows.last().unwrap().outcome {
        HistoricalGraphBarOutcome::Decision(HistoricalGraphDecision {
            signal_known: true,
            action,
        }) => assert_eq!(
            serde_json::to_value(action).unwrap(),
            fixture["expected"]["action"]
        ),
        other => panic!("last historical graph action mismatch: {other:?}"),
    }

    // The real child proves its typed reply against a separate caller-owned
    // stepwise kernel and a fresh kernel restored from an immutable prefix.
    // Timestamps below are source candle OPEN times, never publication times.
    let closed = pinned_bars
        .iter()
        .map(|bar| ClosedBar {
            timestamp_ms: i64::try_from(bar.time).unwrap(),
            open: Some(bar.open),
            high: Some(bar.high),
            low: Some(bar.low),
            close: Some(bar.close),
            volume: Some(bar.volume),
        })
        .collect::<Vec<_>>();
    let mut stepwise = ClosedGraphReplayStream::new(&replay.spec, closed.len()).unwrap();
    let observed = closed
        .iter()
        .map(|&bar| stepwise.on_closed_bar(bar).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(observed.len(), evidence.rows.len());
    for (row, projection) in evidence.rows.iter().zip(&observed) {
        assert_eq!(
            row.bar_open_ms,
            u64::try_from(projection.bar_time_ms).unwrap()
        );
        assert_eq!(
            row.bar_end_exclusive_ms,
            row.bar_open_ms + replay.timeframe_ms
        );
        let expected = match projection.state {
            ClosedGraphReplayState::Warmup => {
                HistoricalGraphBarOutcome::Unknown(HistoricalGraphBarDiagnostic {
                    reason: HistoricalGraphBarReason::InsufficientWarmup,
                })
            }
            ClosedGraphReplayState::Decision {
                action,
                signal_known,
            } => HistoricalGraphBarOutcome::Decision(HistoricalGraphDecision {
                action,
                signal_known,
            }),
        };
        assert_eq!(row.outcome, expected);
    }
    let split = 2;
    let mut restored =
        ClosedGraphReplayStream::restore_from_history(&replay.spec, closed.len(), &closed[..split])
            .unwrap();
    let resumed = closed[split..]
        .iter()
        .map(|&bar| restored.on_closed_bar(bar).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(resumed.as_slice(), &observed[split..]);

    // Independent wire-level causality: changing only a future candle cannot
    // rewrite any earlier historical decision. This sibling remains unpinned
    // and must be reclaimed on the next legitimate startup orphan sweep.
    let mut changed_bars = pinned_bars.clone();
    let changed_close = changed_bars[changed_bars.len() - 2].close / 2.0;
    assert!(changed_close.is_finite() && changed_close > 0.0);
    let altered_last = changed_bars.last_mut().unwrap();
    assert_ne!(altered_last.close, changed_close);
    altered_last.close = changed_close;
    altered_last.high = altered_last.high.max(altered_last.open).max(changed_close);
    altered_last.low = altered_last.low.min(altered_last.open).min(changed_close);
    let mut changed_hash = ChunkedDataHash::new(changed_bars.len());
    changed_hash.update(&changed_bars).unwrap();
    let changed_hash = changed_hash.finish().unwrap();
    let (sibling_page_sha, sibling_page_path) = store.publish_evidence(&changed_bars).unwrap();
    assert_ne!(sibling_page_sha, page_sha);
    let mut sibling_manifest = manifest.clone();
    sibling_manifest["dataset_hash"] = serde_json::json!(changed_hash);
    sibling_manifest["chunks"] = serde_json::json!([sibling_page_sha.clone()]);
    let (sibling_manifest_sha, sibling_manifest_path) =
        store.publish_evidence(&sibling_manifest).unwrap();
    assert_ne!(sibling_manifest_sha, manifest_sha);
    let sibling_request = HistoricalGraphSignalRequest {
        dataset_artifact_id: ResearchSha256Ref::new(sibling_manifest_sha.clone()).unwrap(),
        ..replay.clone()
    };
    let sibling_id = RequestId::new("h10".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: sibling_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::ReplayPinnedGraphSignal {
                request: sibling_request,
            }),
        },
    )
    .await;
    let sibling_evidence = match receive(&mut output).await {
        WorkerFrame::Response {
            id,
            result:
                Ok(WorkerReply::HistoricalGraphSignal(HistoricalGraphSignalOutcome::Evidence(sibling))),
            ..
        } if id == sibling_id => sibling,
        other => panic!("real Research changed-future replay mismatch: {other:?}"),
    };
    assert_eq!(&evidence.rows[..3], &sibling_evidence.rows[..3]);
    assert_ne!(
        evidence.rows.last().unwrap().outcome,
        sibling_evidence.rows.last().unwrap().outcome
    );
    assert_eq!(evidence.graph_sha256, sibling_evidence.graph_sha256);
    assert_ne!(evidence.source_sha256, sibling_evidence.source_sha256);
    assert_ne!(evidence.dataset_hash, sibling_evidence.dataset_hash);
    assert_eq!(
        sibling_evidence.source_availability,
        HistoricalSourceAvailability::PublicationTimeUnverified
    );
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );

    // Test-only durable accepted catalog root: retain the exact dataset
    // manifest through the *normal* Research catalog transitions after the
    // first worker has exited and released its exclusive root lease. Startup
    // orphan sweep must still run legitimately on the next worker; ad-hoc
    // unreferenced evidence would otherwise be reclaimed as designed.
    {
        let jobs =
            Jobs::open_existing_scoped(root.join("research-catalog.sqlite"), &scope).unwrap();
        let (job, admitted, _) = jobs
            .enqueue_semantic(
                IdempotencyKey::new("ipc-pinned-graph-replay-fixture".into()).unwrap(),
                manifest_sha.clone(),
                manifest_sha.clone(),
            )
            .unwrap();
        assert!(admitted);
        assert!(
            jobs.update(&job.id, State::Completed, Some(manifest_sha.clone()), None)
                .unwrap()
        );
        jobs.pin(&job.id, true).unwrap();
        let retained = jobs.get(&job.id).unwrap();
        assert!(retained.pinned);
        assert_eq!(retained.artifact.as_deref(), Some(manifest_sha.as_str()));
    }
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    assert!(store.read_evidence(&manifest_sha).is_ok());
    assert!(store.read_evidence(&page_sha).is_ok());
    assert!(
        !sibling_manifest_path.exists() && !sibling_page_path.exists(),
        "startup orphan sweep must delete only the unpinned sibling, not the retained source"
    );
    let restart_id = RequestId::new("h8".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: restart_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::ReplayPinnedGraphSignal {
                request: replay.clone(),
            }),
        },
    )
    .await;
    match receive(&mut output).await {
        WorkerFrame::Response {
            id,
            result:
                Ok(WorkerReply::HistoricalGraphSignal(HistoricalGraphSignalOutcome::Evidence(replayed))),
            ..
        } if id == restart_id => assert_eq!(
            serde_json::to_vec(&replayed).unwrap(),
            serde_json::to_vec(&evidence).unwrap(),
            "same immutable manifest and graph must replay byte-identically after EOF restart"
        ),
        other => panic!("pinned replay after Research restart mismatch: {other:?}"),
    }

    // Content-addressed source must fail closed even when the manifest ID is
    // unchanged. The native worker must not silently reuse the earlier result.
    std::fs::write(page_path, b"tampered-immutable-source").unwrap();
    let tampered_id = RequestId::new("h9".into()).unwrap();
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: tampered_id.clone(),
            session: session.clone(),
            command: Box::new(ResearchCommand::ReplayPinnedGraphSignal { request: replay }),
        },
    )
    .await;
    assert!(matches!(
        receive(&mut output).await,
        WorkerFrame::Response {
            id,
            result: Ok(WorkerReply::HistoricalGraphSignal(
                HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                    reason: HistoricalGraphReason::Invalid,
                    composition_diagnostic: None
                })
            )),
            ..
        } if id == tampered_id
    ));
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
    research_legacy_witnesses::causal_economics_and_portfolio_are_research_only().await;
}

#[tokio::test]
async fn strategy_outbox_publishes_once_and_recovers_committed_proposal_after_restart() {
    let root = test_root("strategy-outbox");
    let session = WorkerSession::new("strategy-session".into()).unwrap();
    let scope = ResearchScope::new("strategy-scope".into()).unwrap();
    let now = jiff::Timestamp::now().as_millisecond() as u64;
    let request = StrategySignalInput {
        instance_id: SignalInstanceId::new("test-instance".into()).unwrap(),
        definition_id: SignalDefinitionId::new("ema_cross_v1".into()).unwrap(),
        definition_version: SignalDefinitionVersion::new("1".into()).unwrap(),
        instrument: SignalInstrumentId::new("BTC-USDT-SWAP".into()).unwrap(),
        timeframe_ms: 60_000,
        available_at_ms: now,
        prices: SignalRequest {
            strategy_id: "ema_cross_v1".into(),
            parameters: okx_research_protocol::analytics::EmaParameters { fast: 1, slow: 2 },
            closes: (0..4)
                .map(|i| ClosedPrice {
                    time_ms: now - (4 - i) * 60_000,
                    close: 100.0 + i as f64,
                })
                .collect(),
        },
    };
    async fn poll_proposal(
        input: &mut FramedWrite<ChildStdin, LengthDelimitedCodec>,
        output: &mut FramedRead<ChildStdout, LengthDelimitedCodec>,
        session: &WorkerSession,
        number: u64,
        request: &StrategySignalInput,
    ) -> Option<StrategySignalProposal> {
        let id = RequestId::new(format!("h{number}")).unwrap();
        send(
            input,
            HostFrame::Request {
                id: id.clone(),
                session: session.clone(),
                invocation: None,
                command: Box::new(ResearchCommand::ProposeStrategySignal {
                    request: request.clone(),
                }),
            },
        )
        .await;
        match receive(output).await {
            WorkerFrame::Response {
                id: actual,
                result: Ok(WorkerReply::StrategyProposal(value)),
                ..
            } => {
                assert_eq!(actual, id);
                value
            }
            other => panic!("unexpected outbox reply: {other:?}"),
        }
    }
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    assert!(
        poll_proposal(&mut input, &mut output, &session, 1, &request)
            .await
            .is_none()
    );
    let proposal = tokio::time::timeout(Duration::from_secs(10), async {
        for number in 2.. {
            if let Some(proposal) =
                poll_proposal(&mut input, &mut output, &session, number, &request).await
            {
                return proposal;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        unreachable!()
    })
    .await
    .unwrap();
    assert_ne!(proposal.position, SignalPosition::Warmup);
    assert_eq!(proposal.last_closed_ms, now - 60_000);
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );

    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    assert_eq!(
        poll_proposal(&mut input, &mut output, &session, 1, &request).await,
        Some(proposal)
    );
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
    research_legacy_witnesses::cancel_and_durable_decision_replay_are_research_only().await;
}

use okx_research_protocol::analytics::ResearchRequest;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;
fn test_root(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "okx-ipc-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}
fn raw_start(
    root: &Path,
    scope: &ResearchScope,
) -> (
    Child,
    FramedWrite<ChildStdin, LengthDelimitedCodec>,
    FramedRead<ChildStdout, LengthDelimitedCodec>,
) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_okx-research-service"))
        .arg("--root")
        .arg(root)
        .arg("--scope")
        .arg(scope.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = FramedWrite::new(child.stdin.take().unwrap(), codec());
    let output = FramedRead::new(child.stdout.take().unwrap(), codec());
    (child, input, output)
}
async fn failed(mut child: Child) {
    assert!(
        !tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
fn hello(session: &WorkerSession, scope: &ResearchScope) -> HostFrame {
    HostFrame::Hello {
        protocol: PROTOCOL_VERSION,
        storage: STORAGE_VERSION,
        session: session.clone(),
        scope: scope.clone(),
    }
}
#[tokio::test]
async fn incompatible_handshake_cannot_create_root() {
    let scope = ResearchScope::new("alice".into()).unwrap();
    let other = ResearchScope::new("bob".into()).unwrap();
    let session = WorkerSession::new("session".into()).unwrap();
    for variant in 0..3 {
        let root = test_root("bad-hello");
        let (child, mut input, _) = raw_start(&root, &scope);
        let mut message = hello(&session, &scope);
        if let HostFrame::Hello {
            protocol,
            storage,
            scope,
            ..
        } = &mut message
        {
            match variant {
                0 => *protocol += 1,
                1 => *storage += 1,
                _ => *scope = other.clone(),
            }
        }
        send(&mut input, message).await;
        failed(child).await;
        assert!(!root.exists());
    }
}
#[tokio::test]
async fn cross_scope_restart_rejected() {
    let root = test_root("cross-scope");
    let alice = ResearchScope::new("alice".into()).unwrap();
    let bob = ResearchScope::new("bob".into()).unwrap();
    let session = WorkerSession::new("session".into()).unwrap();
    let (mut child, input, _) = start(&root, &session, &alice).await;
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let (child, mut input, _) = raw_start(&root, &bob);
    send(&mut input, hello(&session, &bob)).await;
    failed(child).await;
    let (mut child, input, _) = start(&root, &session, &alice).await;
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
    // The same real standalone Research process contract now owns T07/T08
    // causal/holdout, immutable graph, and read-only locked-catalog witnesses.
    research_extra_witnesses::t07_t08_market_and_catalog_witnesses().await;
}
#[tokio::test]
async fn replay_and_wrong_session_terminate_worker() {
    for replay in [true, false] {
        let root = test_root("bad-request");
        let scope = ResearchScope::new("scope".into()).unwrap();
        let session = WorkerSession::new("session".into()).unwrap();
        let (child, mut input, mut output) = start(&root, &session, &scope).await;
        let id = RequestId::new("h1".into()).unwrap();
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: id.clone(),
                session: session.clone(),
                command: Box::new(ResearchCommand::Capabilities),
            },
        )
        .await;
        assert!(
            matches!(receive(&mut output).await, WorkerFrame::Response { id: got, .. } if got == id)
        );
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: if replay {
                    id
                } else {
                    RequestId::new("h2".into()).unwrap()
                },
                session: if replay {
                    session
                } else {
                    WorkerSession::new("old-session".into()).unwrap()
                },
                command: Box::new(ResearchCommand::Capabilities),
            },
        )
        .await;
        failed(child).await;
        std::fs::remove_dir_all(root).unwrap();
    }
}
#[tokio::test]
async fn oversized_and_truncated_wire_terminate_worker() {
    for oversized in [true, false] {
        let root = test_root("bad-frame");
        let scope = ResearchScope::new("scope".into()).unwrap();
        let session = WorkerSession::new("session".into()).unwrap();
        let (child, input, _) = start(&root, &session, &scope).await;
        let mut raw = input.into_inner();
        if oversized {
            raw.write_all(&((MAX_FRAME_BYTES as u32) + 1).to_be_bytes())
                .await
                .unwrap();
        } else {
            raw.write_all(&[0, 0, 0, 10, b'x']).await.unwrap();
        }
        drop(raw);
        failed(child).await;
        std::fs::remove_dir_all(root).unwrap();
    }
}
fn backtest(fast: u64) -> ResearchRequest {
    serde_json::from_value(serde_json::json!({"action":"backtest","idempotency_key":"lost-ack-key","instruments":["BTC-USDT"],"timeframe_ms":60000,"start_ms":0,"end_ms":1200000,"strategy_id":"ema_momentum_confirm_v1","parameters":{"fast":fast,"slow":5},"costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,"funding_mode":"zero_assumption"},"data_mode":"counterfactual","seed":7})).unwrap()
}
#[tokio::test]
async fn lost_enqueue_ack_retry_preserves_job_and_rejects_conflict() {
    let root = test_root("lost-ack");
    let scope = ResearchScope::new("scope".into()).unwrap();
    let session = WorkerSession::new("session-1".into()).unwrap();
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h1".into()).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Research {
                request: backtest(1),
            }),
        },
    )
    .await;
    // Ignore any enqueue response. A source request proves the job was persisted
    // and began execution; deliberately lose the response before killing the worker.
    loop {
        if matches!(
            receive(&mut output).await,
            WorkerFrame::SourceRequest { .. }
        ) {
            break;
        }
    }
    child.kill().await.unwrap();
    let _ = child.wait().await.unwrap();
    drop(input);
    drop(output);
    let db = rusqlite::Connection::open(root.join("research-catalog.sqlite")).unwrap();
    let durable_id: String = db
        .query_row(
            "SELECT id FROM research_jobs WHERE idempotency_key='lost-ack-key'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(db);
    let next = WorkerSession::new("session-2".into()).unwrap();
    let (mut child, mut input, mut output) = start(&root, &next, &scope).await;
    // The old request's response was lost, but its durable state is not a
    // completed result. Observe the actual restarted child before retrying.
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h1".into()).unwrap(),
            session: next.clone(),
            command: Box::new(ResearchCommand::Research {
                request: ResearchRequest::Status {
                    job_id: durable_id.clone(),
                },
            }),
        },
    )
    .await;
    assert!(matches!(receive(&mut output).await,
            WorkerFrame::Response { result: Ok(WorkerReply::Product(value)), .. }
            if value["id"] == durable_id && value["state"] == "interrupted"
                && value["error"] == "process restarted before completion"));
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h2".into()).unwrap(),
            session: next.clone(),
            command: Box::new(ResearchCommand::Research {
                request: ResearchRequest::Result {
                    job_id: durable_id.clone(),
                    cursor: None,
                    limit: 1,
                    view: okx_research_protocol::analytics::ResearchResultView::Summary,
                },
            }),
        },
    )
    .await;
    assert!(matches!(receive(&mut output).await,
        WorkerFrame::Response { result: Err(error), .. } if error == "RESULT_NOT_READY"));
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h3".into()).unwrap(),
            session: next.clone(),
            command: Box::new(ResearchCommand::Research {
                request: backtest(1),
            }),
        },
    )
    .await;
    match receive(&mut output).await {
        WorkerFrame::Response {
            result: Ok(WorkerReply::Product(value)),
            ..
        } => {
            assert_eq!(value["id"].as_str(), Some(durable_id.as_str()));
            assert_eq!(value["state"], "interrupted");
            assert!(value["artifact"].is_null());
        }
        _ => panic!("missing retry response"),
    }
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h4".into()).unwrap(),
            session: next,
            command: Box::new(ResearchCommand::Research {
                request: backtest(2),
            }),
        },
    )
    .await;
    assert!(
        matches!(receive(&mut output).await, WorkerFrame::Response { result: Err(error), .. } if error == "IDEMPOTENCY_CONFLICT")
    );
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn draining_preserves_active_job_and_rejects_new_admission() {
    let root = test_root("drain");
    let scope = ResearchScope::new("scope".into()).unwrap();
    let session = WorkerSession::new("session".into()).unwrap();
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h1".into()).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Research {
                request: backtest(1),
            }),
        },
    )
    .await;
    let mut source = None;
    let mut job = None;
    while source.is_none() || job.is_none() {
        match receive(&mut output).await {
            WorkerFrame::SourceRequest { id, session, .. } => source = Some((id, session)),
            WorkerFrame::Response {
                result: Ok(WorkerReply::Product(value)),
                ..
            } => job = value["id"].as_str().map(str::to_owned),
            _ => panic!("unexpected enqueue frame"),
        }
    }
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h2".into()).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Drain),
        },
    )
    .await;
    assert!(
        matches!(receive(&mut output).await, WorkerFrame::Response { result: Ok(WorkerReply::Draining(v)), .. } if v.active_jobs == 1)
    );
    let mut next = backtest(1);
    if let ResearchRequest::Backtest {
        idempotency_key, ..
    } = &mut next
    {
        *idempotency_key = "new-key".into();
    }
    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new("h3".into()).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Research { request: next }),
        },
    )
    .await;
    assert!(
        matches!(receive(&mut output).await, WorkerFrame::Response { result: Err(error), .. } if error == "RESEARCH_UPDATING")
    );
    let (id, s) = source.unwrap();
    send(
        &mut input,
        HostFrame::SourceReply {
            id,
            session: s,
            result: Err("SOURCE_UNAVAILABLE".into()),
        },
    )
    .await;
    let wait = tokio::time::timeout(Duration::from_secs(10), async {
        for number in 4..10000 {
            let id = RequestId::new(format!("h{number}")).unwrap();
            send(
                &mut input,
                HostFrame::Request {
                    invocation: None,
                    id: id.clone(),
                    session: session.clone(),
                    command: Box::new(ResearchCommand::Drain),
                },
            )
            .await;
            loop {
                match receive(&mut output).await {
                    WorkerFrame::Response {
                        id: got,
                        result: Ok(WorkerReply::Draining(v)),
                        ..
                    } if got == id && v.active_jobs == 0 => return,
                    WorkerFrame::Response {
                        id: got,
                        result: Ok(_),
                        ..
                    } if got == id => {
                        tokio::task::yield_now().await;
                        break;
                    }
                    WorkerFrame::SourceRequest { id, session, .. } => {
                        send(
                            &mut input,
                            HostFrame::SourceReply {
                                id,
                                session,
                                result: Err("SOURCE_UNAVAILABLE".into()),
                            },
                        )
                        .await
                    }
                    _ => panic!("unexpected drain frame"),
                }
            }
        }
        panic!("job never drained")
    })
    .await;
    wait.unwrap();
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// T11/T12: actual child process and actual framed IPC. Thirty-two public
/// validation requests wait on deliberately unanswered source RPCs. The host
/// still must be able to obtain status/capabilities/explain and cancel/drain.
/// No Agent engine, exchange HTTP, finance owner, or order is created here.
#[tokio::test]
async fn t11_t12_real_worker_observation_and_cancel_survive_saturated_work_lane() {
    use std::time::Instant;

    let root = test_root("t11-t12-lane-saturation");
    let scope = ResearchScope::new("isolation".into()).unwrap();
    let session = WorkerSession::new("isolation-session".into()).unwrap();
    let (mut child, mut input, mut output) = start(&root, &session, &scope).await;
    let validation: ResearchRequest = serde_json::from_value(serde_json::json!({
        "action":"validate","instruments":["BTC-USDT"],
        "timeframe_ms":60000,"start_ms":0,"end_ms":12000000,
        "strategy_id":"ema_cross_v1","parameters":{"fast":2,"slow":5},
        "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,
            "funding_mode":"zero_assumption"},
        "data_mode":"counterfactual"
    }))
    .unwrap();
    for number in 1..=MAX_IN_FLIGHT + 1 {
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: RequestId::new(format!("h{number}")).unwrap(),
                session: session.clone(),
                command: Box::new(ResearchCommand::Research {
                    request: validation.clone(),
                }),
            },
        )
        .await;
    }

    let mut source_requests = 0usize;
    let overflow = RequestId::new(format!("h{}", MAX_IN_FLIGHT + 1)).unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut saw_overflow = false;
        // The control response can be written before the scheduled source RPCs.
        while !saw_overflow || source_requests == 0 {
            match receive(&mut output).await {
                WorkerFrame::SourceRequest { .. } => source_requests += 1,
                WorkerFrame::Response {
                    id,
                    result: Err(error),
                    ..
                } if id == overflow => {
                    assert_eq!(error, "RESEARCH_BUSY", "main lane did not saturate");
                    saw_overflow = true;
                }
                other => panic!("work completed while synthetic source was held: {other:?}"),
            }
        }
    })
    .await
    .expect("expected both a source RPC and a rejected overflow request");
    // Public status/cancel validate a full canonical SHA-shaped job ID before
    // querying SQLite. Use a well-formed but absent ID to exercise that path.
    let unknown_job = "f".repeat(64);

    let mut latencies_ms = Vec::new();
    for step in 0..100usize {
        let number = MAX_IN_FLIGHT + 2 + step;
        let id = RequestId::new(format!("h{number}")).unwrap();
        let command = match step % 3 {
            0 => ResearchCommand::Capabilities,
            1 => ResearchCommand::Explain {
                job_id: JobId::new(unknown_job.clone()).unwrap(),
            },
            _ => ResearchCommand::Research {
                request: ResearchRequest::Status {
                    job_id: unknown_job.clone(),
                },
            },
        };
        assert_eq!(command.lane(), ResearchLane::Observation);
        let began = Instant::now();
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: id.clone(),
                session: session.clone(),
                command: Box::new(command),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match receive(&mut output).await {
                    WorkerFrame::SourceRequest { .. } => source_requests += 1,
                    WorkerFrame::Response {
                        id: returned,
                        result,
                        ..
                    } if returned == id => {
                        if step % 3 == 2 {
                            assert!(matches!(result, Err(ref e) if e == "JOB_NOT_FOUND"));
                        } else {
                            assert!(matches!(result, Ok(WorkerReply::Product(_))));
                        }
                        break;
                    }
                    other => panic!("unrelated response in saturated IPC test: {other:?}"),
                }
            }
        })
        .await
        .expect("observation lane blocked by heavy work");
        latencies_ms.push(began.elapsed().as_secs_f64() * 1000.0);
    }

    // Emergency controls have their own two slots, independent of both the
    // saturated work lane and four read-only observation slots.
    for (number, command) in [
        ResearchCommand::Research {
            request: ResearchRequest::Cancel {
                job_id: unknown_job,
                idempotency_key: "cancel-under-load".into(),
            },
        },
        ResearchCommand::Drain,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(command.lane(), ResearchLane::Critical);
        let id = RequestId::new(format!("h{}", MAX_IN_FLIGHT + 102 + number)).unwrap();
        let began = Instant::now();
        send(
            &mut input,
            HostFrame::Request {
                invocation: None,
                id: id.clone(),
                session: session.clone(),
                command: Box::new(command),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match receive(&mut output).await {
                    WorkerFrame::SourceRequest { .. } => source_requests += 1,
                    WorkerFrame::Response {
                        id: got, result, ..
                    } if got == id => {
                        if number == 0 {
                            assert!(matches!(result, Err(ref error) if error == "JOB_NOT_FOUND"));
                        } else {
                            assert!(matches!(result, Ok(WorkerReply::Draining(_))));
                        }
                        break;
                    }
                    other => panic!("unexpected control reply: {other:?}"),
                }
            }
        })
        .await
        .expect("critical lane blocked");
        latencies_ms.push(began.elapsed().as_secs_f64() * 1000.0);
    }
    let mut sorted = latencies_ms.clone();
    sorted.sort_by(f64::total_cmp);
    assert!(
        sorted[96] <= 100.0,
        "T11/T12 warm IPC read-only/control p95 exceeded 100ms: {}",
        sorted[96]
    );
    println!(
        "T11_T12_IPC_ISOLATION_JSON:{}",
        serde_json::json!({
            "schema":"okx.518.t11-t12-ipc-isolation/v1",
            "work_requests_held":MAX_IN_FLIGHT,
            "work_lane_overflow":"RESEARCH_BUSY",
            "observations":100,"critical_commands":2,
            "warm_p95_ms":sorted[96],"warm_max_ms":sorted[101],
            "source_rpc_seen":source_requests,
            "source_policy":"no_reply_no_exchange_http",
            "engine_or_finance_under_load":"not_evaluated",
            "venue_posts":0,"finance_writes":0,
        })
    );

    send(
        &mut input,
        HostFrame::Request {
            invocation: None,
            id: RequestId::new(format!("h{}", MAX_IN_FLIGHT + 104)).unwrap(),
            session: session.clone(),
            command: Box::new(ResearchCommand::Shutdown),
        },
    )
    .await;
    assert!(matches!(
        receive(&mut output).await,
        WorkerFrame::Response {
            result: Ok(WorkerReply::Shutdown),
            ..
        }
    ));
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::remove_dir_all(root).unwrap();
}
