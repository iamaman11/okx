use super::*;
use crate::independent_source::{GetFuture, PublicGet};
use okx_research_protocol::{
    edge::ResearchRequestEnvelope,
    named_graph::FunctionDefinition,
    strategy_contract::{GraphAction, GraphPosition},
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

const ID: &str = "research_named_capture_01";
const EVALUATE: &str = "evaluate_captured_named_graph_signal";
const REPLAY: &str = "replay_captured_named_graph_signal";
const SCHEMA: &str = "okx.research.captured-named-graph-signal-request/v1";
const REPLAY_SCHEMA: &str = "okx.research.captured-named-graph-signal-replay-request/v1";

#[derive(Default)]
struct RecordedPage(AtomicUsize);

impl PublicGet for RecordedPage {
    fn get(&self, path: &'static str, query: Vec<(&'static str, String)>) -> GetFuture<'_> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert_eq!(path, "/api/v5/market/history-candles");
            let query = query.into_iter().collect::<HashMap<_, _>>();
            assert_eq!(query["instId"], "BTC-USDT-SWAP");
            assert_eq!(query["bar"], "1m");
            assert_eq!(query["limit"], "4");
            assert!(!query.contains_key("after"));
            let data = json!({
                "code": "0",
                "data": [
                    ["240000", "1", "1", "1", "1", "1", "1", "0"],
                    ["180000", "12", "12", "12", "12", "1", "1", "1"],
                    ["120000", "11", "11", "11", "11", "1", "1", "1"],
                    ["60000", "10", "10", "10", "10", "1", "1", "1"]
                ]
            });
            Ok(serde_json::to_vec(&data).unwrap())
        })
    }
}

fn service(root: &tempfile::TempDir, source: Arc<IndependentOkxPublicSource>) -> AnalyticsService {
    AnalyticsService::new_scoped(
        root.path().to_path_buf(),
        PublicSourceClient::new(source),
        &ResearchScope::new("named-capture-edge-test".into()).unwrap(),
    )
    .unwrap()
}

fn call(id: &str, name: &str, revision: u32, argument: &str) -> Value {
    json!({
        "type": "call", "id": id, "function": {"name": name, "revision": revision},
        "arguments": [argument]
    })
}

fn refresh_digest(request: &mut Value) {
    let mut definitions: Vec<FunctionDefinition> =
        serde_json::from_value(request["snapshot"]["definitions"].clone()).unwrap();
    definitions.sort_by(|left, right| left.key.cmp(&right.key));
    request["snapshot"]["content_sha256"] =
        json!(okx_research::canonical_sha256(&definitions).unwrap());
}

fn request() -> Value {
    let mut request = json!({
        "schema": SCHEMA, "strategy_id": "named-test", "strategy_version": "1",
        "instrument": "BTC-USDT-SWAP", "timeframe_ms": 60_000, "limit": 4,
        "spec": {
            "graph": {
                "nodes": [call("signal", "rising", 2, "close"), call("alias", "identity", 1, "signal")],
                "result_steps": ["alias", "signal"]
            },
            "signal_step": "alias", "target_if_true": 1, "target_if_false": 0, "missing": "hold"
        },
        "snapshot": {"definitions": [
            {
                "key": {"name": "rising", "revision": 2},
                "arguments": [{"name": "price", "unit": "price"}],
                "body": [
                    {"type": "step", "id": "returns", "op": "returns_series", "input": "price"},
                    {"type": "step", "id": "gate", "op": "greater_than", "input": "returns", "threshold": 0.0}
                ],
                "output": "gate", "output_unit": "boolean"
            },
            {
                "key": {"name": "identity", "revision": 1},
                "arguments": [{"name": "value", "unit": "boolean"}],
                "body": [], "output": "value", "output_unit": "boolean"
            }
        ]}
    });
    refresh_digest(&mut request);
    request
}

async fn invoke(
    service: &AnalyticsService,
    public: &IndependentOkxPublicSource,
    operation: &str,
    request: Value,
) -> Result<Value, String> {
    let envelope: ResearchRequestEnvelope = serde_json::from_value(json!({
        "schema": "okx.agent.request/v1", "request_id": ID,
        "operation": {"type": operation, "request": request}
    }))
    .unwrap();
    dispatch_with_invocation(service, public, ID, ResearchCommand::try_from(envelope)?)
        .await
        .map_err(Into::into)
}

#[tokio::test]
async fn named_capture_checks_projected_alias_and_replays_committed_inputs_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    let pages = Arc::new(RecordedPage::default());
    let public = Arc::new(IndependentOkxPublicSource::with_get(pages.clone()));
    let worker = service(&root, public.clone());
    let capabilities = invoke(
        &worker,
        &public,
        "research",
        json!({"action": "capabilities", "section": "overview"}),
    )
    .await
    .unwrap();
    for (action, schema) in [(EVALUATE, SCHEMA), (REPLAY, REPLAY_SCHEMA)] {
        let capability = &capabilities["synchronous_reads"][action];
        assert_eq!(capability["request_schema"], schema);
        assert_eq!(capability["trading_authority"], false);
    }
    assert_eq!(pages.0.load(Ordering::SeqCst), 0);
    let mut request = request();
    let first = invoke(&worker, &public, EVALUATE, request.clone())
        .await
        .unwrap();
    assert_eq!(first["kind"], "proposal", "{first}");
    let proposal = &first["data"]["proposal"];
    assert_eq!(proposal["last_closed_ms"], 180_000);
    assert_eq!(proposal["observed_bars"], 3);
    assert_eq!(proposal["signal_known"], true);
    assert_eq!(
        proposal["action"],
        serde_json::to_value(GraphAction::SetTarget(GraphPosition::Long)).unwrap()
    );
    assert_eq!(
        first["data"]["definition_snapshot_sha256"],
        request["snapshot"]["content_sha256"]
    );
    let definitions = request["snapshot"]["definitions"].as_array_mut().unwrap();
    definitions.reverse();
    let reversed = invoke(&worker, &public, EVALUATE, request.clone())
        .await
        .unwrap();
    assert_eq!(reversed["kind"], "proposal", "{reversed}");
    assert_eq!(
        reversed["data"]["proposal"]["graph_sha256"],
        proposal["graph_sha256"]
    );
    assert_eq!(
        reversed["data"]["proposal"]["source_sha256"],
        proposal["source_sha256"]
    );

    let definitions = request["snapshot"]["definitions"].as_array_mut().unwrap();
    let mut revision = definitions[1].clone();
    revision["key"]["revision"] = json!(3);
    revision["body"][1]["threshold"] = json!(1.0);
    definitions.push(revision);
    refresh_digest(&mut request);
    let old_revision = invoke(&worker, &public, EVALUATE, request.clone())
        .await
        .unwrap();
    assert_eq!(old_revision["kind"], "proposal", "{old_revision}");
    assert_eq!(
        old_revision["data"]["proposal"]["action"],
        proposal["action"]
    );
    assert_ne!(
        old_revision["data"]["proposal"]["graph_sha256"], proposal["graph_sha256"],
        "adding a definition must bind the graph to the changed snapshot"
    );
    request["spec"]["graph"]["nodes"][0]["function"]["revision"] = json!(3);
    let new_revision = invoke(&worker, &public, EVALUATE, request).await.unwrap();
    assert_eq!(new_revision["kind"], "proposal", "{new_revision}");
    assert_eq!(
        new_revision["data"]["proposal"]["action"],
        serde_json::to_value(GraphAction::SetTarget(GraphPosition::Flat)).unwrap()
    );
    assert_ne!(
        new_revision["data"]["proposal"]["graph_sha256"],
        old_revision["data"]["proposal"]["graph_sha256"]
    );
    assert_eq!(pages.0.load(Ordering::SeqCst), 4);

    drop(worker);
    let reopened = service(&root, public.clone());
    for evidence in [first, old_revision, new_revision] {
        let replayed = invoke(
            &reopened,
            &public,
            REPLAY,
            json!({"schema": REPLAY_SCHEMA, "artifact_id": evidence["data"]["artifact_id"]}),
        )
        .await
        .unwrap();
        assert_eq!(replayed, evidence);
    }
    let missing = invoke(
        &reopened,
        &public,
        REPLAY,
        json!({"schema": REPLAY_SCHEMA, "artifact_id": format!("sha256:{}", "0".repeat(64))}),
    )
    .await
    .unwrap();
    assert_eq!(
        missing,
        json!({
            "kind": "error",
            "data": {"reason": "invalid_input", "detail": "NAMED_GRAPH_ARTIFACT_NOT_FOUND"}
        })
    );
    assert_eq!(pages.0.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn named_capture_rejects_bad_identity_and_noncausal_or_excessive_graphs_before_source() {
    let root = tempfile::tempdir().unwrap();
    let pages = Arc::new(RecordedPage::default());
    let public = Arc::new(IndependentOkxPublicSource::with_get(pages.clone()));
    let worker = service(&root, public.clone());

    for (case, reason, location) in [
        ("digest", "MISMATCH", "snapshot.content_sha256"),
        ("version", "MISSING_EXACT_VERSION", "path=signal@rising@1"),
        ("unit", "UNIT_MISMATCH", "path=signal@rising@2"),
        (
            "recursion",
            "CYCLE",
            "path=signal@rising@2/returns@rising@2",
        ),
        ("step", "period:UNEXPECTED", "path=signal@rising@2/gate"),
        ("nodes", "NODE_LIMIT", "spec.graph.nodes"),
        (
            "expansion",
            "EXPANDED_STEP_LIMIT",
            "path=extra_17@rising@2/returns",
        ),
        (
            "forward_label",
            "FORWARD_LABEL_FORBIDDEN",
            "snapshot.definitions[0].body[3]",
        ),
    ] {
        let mut request = request();
        match case {
            "digest" => request["snapshot"]["definitions"][0]["body"][1]["threshold"] = json!(0.5),
            "version" => request["spec"]["graph"]["nodes"][0]["function"]["revision"] = json!(1),
            "unit" => {
                request["snapshot"]["definitions"][0]["arguments"][0]["unit"] = json!("ratio");
                refresh_digest(&mut request);
            }
            "recursion" => {
                request["snapshot"]["definitions"][0]["body"][0] =
                    call("returns", "rising", 2, "price");
                refresh_digest(&mut request);
            }
            "step" => {
                request["snapshot"]["definitions"][0]["body"][1]["period"] = json!(2);
                refresh_digest(&mut request);
            }
            "nodes" => {
                let nodes = request["spec"]["graph"]["nodes"].as_array_mut().unwrap();
                for i in nodes.len()..33 {
                    nodes.push(call(&format!("extra_{i}"), "identity", 1, "signal"));
                }
            }
            "expansion" => {
                let nodes = request["spec"]["graph"]["nodes"].as_array_mut().unwrap();
                for i in nodes.len()..18 {
                    nodes.push(call(&format!("extra_{i}"), "rising", 2, "close"));
                }
            }
            "forward_label" => {
                let body = request["snapshot"]["definitions"][0]["body"]
                    .as_array_mut()
                    .unwrap();
                body.push(
                    json!({"type": "step", "id":"event", "op":"rising_edge", "input":"gate"}),
                );
                body.push(json!({
                    "type":"step", "id":"label", "op":"forward_return_label", "input":"price",
                    "when":"event", "period":2
                }));
                refresh_digest(&mut request);
            }
            _ => unreachable!(),
        }
        let response = response_for_captured_graph_signal(
            ID,
            invoke(&worker, &public, EVALUATE, request).await,
        );
        assert_eq!(response.request_id, ID);
        assert_eq!(response.status, AgentResponseStatus::Completed);
        assert_eq!(response.quality, DataQuality::Degraded);
        let outcome = response.result.unwrap();
        assert_eq!(outcome["kind"], "error", "{case}: {outcome}");
        assert_eq!(
            outcome["data"]["reason"], "invalid_graph",
            "{case}: {outcome}"
        );
        let detail = outcome["data"]["detail"].as_str().unwrap();
        assert!(detail.contains(reason), "{case}: {detail}");
        assert!(detail.contains(location), "{case}: {detail}");
        assert_eq!(pages.0.load(Ordering::SeqCst), 0, "{case}");
    }
}
