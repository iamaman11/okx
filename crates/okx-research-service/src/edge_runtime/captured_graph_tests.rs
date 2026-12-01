use super::*;
use crate::independent_source::{GetFuture, PublicGet};
use okx_research_protocol::{
    edge::ResearchRequestEnvelope,
    research_ipc::SignalInstrumentId,
    strategy_contract::{GraphAction, GraphPosition},
};
use serde_json::{Value, json};
use std::sync::Mutex;

const ID: &str = "research_captured_graph_01";
const TIMEFRAME_MS: u64 = 60_000;
const NEWEST_ROW: u64 = 1_100;

#[derive(Default)]
struct RecordedPages {
    cursors: Mutex<Vec<Option<u64>>>,
    unavailable: bool,
}

impl PublicGet for RecordedPages {
    fn get(&self, path: &'static str, query: Vec<(&'static str, String)>) -> GetFuture<'_> {
        Box::pin(async move {
            assert_eq!(path, "/api/v5/market/history-candles");
            let query = query.into_iter().collect::<HashMap<_, _>>();
            assert_eq!(query["instId"], "BTC-USDT-SWAP");
            assert_eq!(query["bar"], "1m");
            assert!(!query.contains_key("before"));
            let high = query.get("after").map(|cursor| {
                let millis = cursor.parse::<u64>().unwrap();
                assert_eq!(millis % TIMEFRAME_MS, 0);
                millis / TIMEFRAME_MS
            });
            self.cursors.lock().unwrap().push(high);
            if self.unavailable {
                return Ok(br#"{"code":"0","data":[]}"#.to_vec());
            }
            let page_limit = query["limit"].parse::<usize>().unwrap();
            assert_eq!(page_limit, 100);
            let data = (1..=high.unwrap_or(NEWEST_ROW))
                .rev()
                .take(page_limit)
                .map(|index| {
                    let open_ms = (index * TIMEFRAME_MS).to_string();
                    let price = index.to_string();
                    [
                        open_ms,
                        price.clone(),
                        price.clone(),
                        price.clone(),
                        price,
                        "1".into(),
                        "1".into(),
                        if index == NEWEST_ROW { "0" } else { "1" }.into(),
                    ]
                })
                .collect::<Vec<_>>();
            Ok(serde_json::to_vec(&json!({"code":"0", "data":data})).unwrap())
        })
    }
}

fn request(limit: u16) -> CapturedGraphSignalRequest {
    serde_json::from_value(json!({
        "schema": CapturedGraphSignalRequest::SCHEMA,
        "strategy_id": "captured-rising",
        "strategy_version": "1",
        "instrument": "BTC-USDT-SWAP",
        "timeframe_ms": TIMEFRAME_MS,
        "limit": limit,
        "spec": {
            "version":"okx.graph-signal/v1",
            "graph": {
                "version":"okx.market.composition/v1",
                "steps":[
                    {"id":"r","op":"returns_series","input":"close"},
                    {"id":"buy","op":"greater_than","input":"r","threshold":0.0}
                ],
                "result_steps":["buy"]
            },
            "signal_step":"buy", "target_if_true":1, "target_if_false":0, "missing":"hold"
        }
    }))
    .unwrap()
}

fn command(operation: Value) -> ResearchCommand {
    let envelope: ResearchRequestEnvelope = serde_json::from_value(json!({
        "schema":"okx.agent.request/v1", "request_id":ID, "operation":operation,
    }))
    .unwrap();
    ResearchCommand::try_from(envelope).unwrap()
}

fn service(root: &tempfile::TempDir, source: Arc<IndependentOkxPublicSource>) -> AnalyticsService {
    AnalyticsService::new_scoped(
        root.path().to_path_buf(),
        PublicSourceClient::new(source),
        &ResearchScope::new("captured-graph-edge-test".into()).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn captured_graph_route_evaluates_a_bounded_thousand_bar_native_window() {
    let root = tempfile::tempdir().unwrap();
    let pages = Arc::new(RecordedPages::default());
    let public = Arc::new(IndependentOkxPublicSource::with_get(pages.clone()));
    let service = service(&root, public.clone());
    let request = request(1_000);
    let command = command(json!({"type":"evaluate_captured_graph_signal", "request":request}));
    assert_eq!(command.lane(), ResearchLane::Work);

    let admitted_at_ms = jiff::Timestamp::now().as_millisecond() as u64;
    let wire = dispatch_with_invocation(&service, &public, ID, command)
        .await
        .unwrap();
    let outcome = serde_json::from_value::<CapturedGraphSignalOutcome>(wire.clone()).unwrap();
    let CapturedGraphSignalOutcome::Proposal(evidence) = outcome else {
        panic!("expected a verified proposal: {wire}");
    };
    assert_eq!(
        evidence.source_kind,
        CapturedGraphSourceKind::VerifiedResearchCapture
    );
    assert_eq!(
        evidence.proposal.last_closed_ms,
        (NEWEST_ROW - 1) * TIMEFRAME_MS
    );
    assert_eq!(evidence.proposal.observed_bars, 1_000);
    assert!(evidence.proposal.signal_known);
    assert_eq!(
        evidence.proposal.action,
        GraphAction::SetTarget(GraphPosition::Long)
    );
    assert_eq!(
        pages.cursors.lock().unwrap().as_slice(),
        [
            None,
            Some(1_001),
            Some(902),
            Some(803),
            Some(704),
            Some(605),
            Some(506),
            Some(407),
            Some(308),
            Some(209),
            Some(110)
        ]
    );
    assert!(validate_captured_graph_binding(&request, &evidence, admitted_at_ms).is_ok());

    for changed in [
        "graph",
        "instrument",
        "count",
        "capture_clock",
        "production_clock",
    ] {
        let mut forged = evidence.clone();
        match changed {
            "graph" => {
                forged.proposal.graph_sha256 = SignalSourceDigest::new("0".repeat(64)).unwrap()
            }
            "instrument" => {
                forged.proposal.instrument =
                    SignalInstrumentId::new("ETH-USDT-SWAP".into()).unwrap();
            }
            "count" => forged.proposal.observed_bars -= 1,
            "capture_clock" => forged.proposal.available_at_ms = admitted_at_ms - 1,
            "production_clock" => forged.proposal.produced_at_ms = u64::MAX,
            _ => unreachable!(),
        }
        assert_eq!(
            validate_captured_graph_binding(&request, &forged, admitted_at_ms),
            Err("RESEARCH_CAPTURED_GRAPH_BINDING_MISMATCH"),
            "{changed}"
        );
    }
    assert_eq!(
        response_for_captured_graph_signal(ID, Ok(wire)).quality,
        DataQuality::Fresh
    );
    let mut fallback = evidence;
    fallback.proposal.signal_known = false;
    fallback.proposal.action = GraphAction::Hold;
    assert!(validate_captured_graph_binding(&request, &fallback, admitted_at_ms).is_ok());
    let fallback = serde_json::to_value(CapturedGraphSignalOutcome::Proposal(fallback)).unwrap();
    assert_eq!(
        response_for_captured_graph_signal(ID, Ok(fallback)).quality,
        DataQuality::Degraded
    );
}

#[tokio::test]
async fn captured_graph_route_reports_absent_source_without_fresh_evidence() {
    let root = tempfile::tempdir().unwrap();
    let public = Arc::new(IndependentOkxPublicSource::with_get(Arc::new(
        RecordedPages {
            unavailable: true,
            ..Default::default()
        },
    )));
    let service = service(&root, public.clone());
    let command = command(json!({"type":"evaluate_captured_graph_signal", "request":request(100)}));
    let wire = dispatch_with_invocation(&service, &public, ID, command)
        .await
        .unwrap();
    assert_eq!(
        wire,
        json!({"kind":"unknown","data":{"reason":"source_unavailable"}})
    );
    let response = response_for_captured_graph_signal(ID, Ok(wire));
    assert_eq!(response.quality, DataQuality::Degraded);
    assert_eq!(response.status, AgentResponseStatus::Completed);
    let timeout = response_for_captured_graph_signal(ID, Err("RESEARCH_REQUEST_TIMEOUT".into()));
    assert_eq!(timeout.quality, DataQuality::NotReady);
    assert_eq!(timeout.status, AgentResponseStatus::Failed);
    assert!(timeout.failure.unwrap().retryable);
}

#[tokio::test]
async fn captured_graph_capability_is_discovered_only_on_the_edge_overview() {
    let root = tempfile::tempdir().unwrap();
    let public = Arc::new(IndependentOkxPublicSource::with_get(Arc::new(
        RecordedPages::default(),
    )));
    let service = service(&root, public.clone());
    let request = ResearchRequest::Capabilities {
        section: Some(ResearchCapabilitySection::Overview),
    };
    let local = service.research(request.clone()).await.unwrap();
    assert!(local.get("synchronous_reads").is_none());
    let edge = dispatch(&service, &public, ResearchCommand::Research(request))
        .await
        .unwrap();
    let captured = &edge["synchronous_reads"]["evaluate_captured_graph_signal"];
    assert_eq!(captured["source_kind"], "verified_research_capture");
    assert_eq!(captured["first_venue_publication_verified"], false);
    assert_eq!(captured["limit"]["max"], 1_000);
    assert_eq!(captured["trading_authority"], false);

    let legacy = ResearchRequest::Capabilities { section: None };
    assert_eq!(
        dispatch(&service, &public, ResearchCommand::Research(legacy.clone()))
            .await
            .unwrap(),
        service.research(legacy).await.unwrap()
    );
}
