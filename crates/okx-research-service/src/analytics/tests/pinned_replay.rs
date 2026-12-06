//! Contract test across the single Research owner: a stored OHLCV dataset is
//! independently replayed without another public source request or database.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const MS: u64 = 60_000;
const START: u64 = MS;
const END: u64 = 21 * MS;

fn graph_request(key: &str, threshold: f64, pinned: Option<&str>) -> ResearchRequest {
    let mut value = json!({
        "action":"graph_backtest",
        "idempotency_key":key,
        "instruments":["BTC-USDT"],
        "timeframe_ms":MS,"start_ms":START,"end_ms":END,
        "graph_signal":{
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"gain","op":"returns_series","input":"close"},
                {"id":"entry","op":"greater_than","input":"gain","threshold":threshold}
            ],"result_steps":["entry"]},
            "signal_step":"entry","target_if_true":1,"target_if_false":0,
            "missing":"hold"
        },
        "costs":{"maker_fee_bps":8,"taker_fee_bps":10,"slippage_bps":5,
            "funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":7
    });
    if let Some(artifact_id) = pinned {
        value["input"] = json!({"kind":"pinned_dataset","artifact_id":artifact_id});
    }
    serde_json::from_value(value).unwrap()
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> String {
    let id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    completed_job(service, &id).await
}

async fn completed_job(service: &AnalyticsService, id: &str) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let job = service.jobs.get(id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("unexpected Research failure: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap()
}

fn dataset_of(service: &AnalyticsService, result_id: &str) -> String {
    let result: Value = service.artifacts.read_evidence_json(result_id).unwrap();
    result["dataset_artifact"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn pinned_ohlcv_replays_two_graphs_and_after_restart_without_source_requests() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let key = cache::SourceKey {
        source: "candles".into(),
        instrument: "BTC-USDT".into(),
        timeframe_ms: MS,
        start_ms: START,
        end_ms: END,
        closed_only: true,
        schema: 1,
    };
    service
        .sources
        .cache
        .load(key, || async {
            Ok((1..=20)
                .map(|index| {
                    let price = 100.0 + index as f64;
                    replay::Bar {
                        time: index * MS,
                        open: price,
                        high: price + 1.0,
                        low: price - 1.0,
                        close: price + 0.5,
                        volume: 10.0,
                        funding_rate: None,
                    }
                })
                .collect())
        })
        .await
        .unwrap();

    let original = completed(&service, graph_request("pinned-seed-live", 0.0, None)).await;
    let id = dataset_of(&service, &original);
    let manifest: Value = service.artifacts.read_evidence_json(&id).unwrap();
    assert_eq!(manifest["schema"], pinned_dataset::DATASET_SCHEMA);
    assert_eq!(manifest["bar_count"], 20);
    assert_eq!(manifest["source"]["venue"], "okx");

    let a = completed(&service, graph_request("pinned-a", 0.01, Some(&id))).await;
    let b = completed(&service, graph_request("pinned-b", 0.02, Some(&id))).await;
    assert_ne!(a, b);
    assert_eq!(dataset_of(&service, &a), id);
    assert_eq!(dataset_of(&service, &b), id);
    assert!(transport.routes.lock().unwrap().is_empty());

    let definitions: Vec<okx_research_protocol::named_graph::FunctionDefinition> =
        serde_json::from_value(json!([{
            "key":{"name":"rise","revision":1},
            "arguments":[{"name":"price","unit":"price"}],
            "body":[
                {"type":"step","id":"r","op":"returns_series","input":"price"},
                {"type":"step","id":"positive","op":"greater_than","input":"r","threshold":0.0}
            ],
            "output":"positive","output_unit":"boolean"
        }]))
        .unwrap();
    let snapshot_hash = okx_research::canonical_sha256(&definitions).unwrap();
    let named_request: named_graph::PinnedNamedGraphBacktestSpec = serde_json::from_value(json!({
        "dataset_artifact_id":id,
        "instrument":"BTC-USDT",
        "timeframe_ms":MS,"start_ms":START,"end_ms":END,
        "graph":{
            "graph":{"nodes":[
                {"type":"call","id":"signal","function":{"name":"rise","revision":1},
                 "arguments":["close"]}
            ],"result_steps":["signal"]},
            "signal_step":"signal","target_if_true":1,"target_if_false":0,"missing":"hold"
        },
        "snapshot":{"definitions":definitions,"content_sha256":snapshot_hash},
        "costs":{"maker_fee_bps":8.0,"taker_fee_bps":10.0,"slippage_bps":5.0,
                 "observed_funding":false},
        "seed":7
    }))
    .unwrap();
    let (named_result, named_evidence) =
        named_graph::pinned_named_graph_backtest(&service.artifacts, &named_request, &|| false)
            .unwrap();
    assert_eq!(
        named_evidence.receipt.dataset_hash.as_str(),
        manifest["dataset_hash"].as_str().unwrap()
    );
    let evidence_bytes = serde_json::to_vec(&named_evidence).unwrap();
    let job = service
        .research(ResearchRequest::NamedGraphBacktest {
            idempotency_key: "pinned-named".into(),
            recipe: Box::new(named_request.clone()),
        })
        .await
        .unwrap();
    let job_id = job["id"].as_str().unwrap();
    let named_artifact = completed_job(&service, job_id).await;
    let repeated = service
        .submit_pinned_named_graph("pinned-named".into(), named_request.clone())
        .await
        .unwrap();
    assert_eq!(repeated["id"], job["id"]);
    let mut changed = named_request.clone();
    changed.seed += 1;
    assert_eq!(
        service
            .submit_pinned_named_graph("pinned-named".into(), changed)
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );
    let manifest: Value = service
        .artifacts
        .read_evidence_json(&named_artifact)
        .unwrap();
    let experiment_id = manifest["experiment_artifact"].as_str().unwrap();
    let inputs: Value = service.artifacts.read_evidence_json(experiment_id).unwrap();
    assert_eq!(inputs["named_graph_evidence"], json!(named_evidence));
    let catalog = service.jobs.get(job_id).unwrap();
    assert!(catalog.named_lineage.is_some());
    result::require_named_lineage(&service.artifacts, &catalog, &manifest).unwrap();
    let mut missing = inputs.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("named_graph_evidence");
    let missing_id = service.artifacts.publish_evidence(&missing).unwrap().0;
    let mut forged = manifest.clone();
    forged["experiment_artifact"] = json!(missing_id);
    assert_eq!(
        result::require_named_lineage(&service.artifacts, &catalog, &forged).unwrap_err(),
        "NAMED_HISTORICAL_LINEAGE_MISSING"
    );
    let mut changed_recipe = inputs.clone();
    changed_recipe["named_graph_evidence"]["request"]["seed"] = json!(999);
    let changed_id = service
        .artifacts
        .publish_evidence(&changed_recipe)
        .unwrap()
        .0;
    forged["experiment_artifact"] = json!(changed_id);
    assert_eq!(
        result::require_named_lineage(&service.artifacts, &catalog, &forged).unwrap_err(),
        "NAMED_HISTORICAL_RECIPE_MISMATCH"
    );

    assert_eq!(dataset_of(&service, &named_artifact), id);
    assert!(transport.routes.lock().unwrap().is_empty());

    // Keep an admitted named job queued by occupying the ordinary heavy gate.
    let heavy = service.heavy.clone().acquire_many_owned(2).await.unwrap();
    let queued = service
        .submit_pinned_named_graph("pinned-named-cancel".into(), named_request.clone())
        .await
        .unwrap();
    let queued_id = queued["id"].as_str().unwrap();
    assert_eq!(
        service.jobs.get(queued_id).unwrap().state,
        jobs::State::Queued
    );
    assert_eq!(
        service.jobs.begin_retention().err().unwrap(),
        "RESEARCH_RETENTION_ACTIVE_JOBS"
    );
    let cancelled = service.jobs.cancel(queued_id, "named-cancel-key").unwrap();
    assert_eq!(cancelled.state, jobs::State::Cancelled);
    assert!(cancelled.artifact.is_none());
    drop(heavy);

    // Vary an authored scalar step; a call output is not an authored step.
    let mut template = named_request.clone();
    template.graph.graph.nodes = serde_json::from_value(json!([
        {"type":"call","id":"signal","function":{"name":"rise","revision":1},
         "arguments":["close"]},
        {"type":"step","id":"gain","op":"returns_series","input":"close"},
        {"type":"step","id":"entry","op":"greater_than","input":"gain","threshold":0.0},
        {"type":"step","id":"both","op":"and","input":"signal","other":"entry"}
    ]))
    .unwrap();
    template.graph.graph.result_steps = vec!["both".into()];
    template.graph.signal_step = "both".into();
    let grid: named_graph::PinnedNamedGraphGridSpec = serde_json::from_value(json!({
        "template": template,
        "variants":[
            {"id":"a","overrides":[{"step_id":"entry","parameter":{"kind":"threshold","value":0.0}}]},
            {"id":"b","overrides":[{"step_id":"entry","parameter":{"kind":"threshold","value":0.02}}]}
        ]
    })).unwrap();
    let mut bad = grid.clone();
    bad.variants[0].overrides[0].step_id = "signal".into();
    let before = service.jobs.snapshot().len();
    assert_eq!(
        service
            .submit_pinned_named_grid("named-grid-bad".into(), bad)
            .await
            .unwrap_err(),
        "graph_grid.variants[0]:NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    let grid_job = service
        .submit_pinned_named_grid("named-grid".into(), grid.clone())
        .await
        .unwrap();
    let grid_id = grid_job["id"].as_str().unwrap();
    let grid_artifact = completed_job(&service, grid_id).await;
    let grid_result = result::read_graph_grid_manifest(&service.artifacts, &grid_artifact).unwrap();
    let grid_input: Value = service
        .artifacts
        .read_evidence_json(grid_result.experiment_artifact.as_str())
        .unwrap();
    assert_eq!(grid_input["named_grid_recipe"], json!(grid));
    for index in 0..2 {
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &grid_result,
            index,
        )
        .unwrap();
        let proof = result::verify_replay_with_input(
            &service.artifacts,
            &lineage.leaf,
            Some(&lineage.experiment),
        )
        .unwrap();
        assert!(proof.semantic_reexecution_verified);
    }
    assert!(grid_result.summary.selected_variant_id.is_none());
    service.pin_job(job_id, true).unwrap();
    service.pin_job(grid_id, true).unwrap();

    // Only the owner persists the dataset; after restart the fresh RAM cache
    // is empty, so this proves the absence of a hidden cache/network fallback.
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let c = completed(
        &reopened,
        graph_request("pinned-after-restart", 0.03, Some(&id)),
    )
    .await;
    assert_eq!(dataset_of(&reopened, &c), id);
    assert!(transport.routes.lock().unwrap().is_empty());

    let evidence: named_graph::PinnedNamedGraphBacktestEvidence =
        serde_json::from_slice(&evidence_bytes).unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86400000;
    assert!(reopened.apply_retention(future).unwrap() > 0);
    assert!(reopened.artifacts.read_evidence(&original).is_err());
    assert!(reopened.jobs.get(job_id).unwrap().pinned);
    assert!(reopened.jobs.get(grid_id).unwrap().pinned);
    let grid_result =
        result::read_graph_grid_manifest(&reopened.artifacts, &grid_artifact).unwrap();
    for index in 0..2 {
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &reopened.artifacts,
            &grid_result,
            index,
        )
        .unwrap();
        assert!(
            result::verify_replay_with_input(
                &reopened.artifacts,
                &lineage.leaf,
                Some(&lineage.experiment)
            )
            .unwrap()
            .semantic_reexecution_verified
        );
    }
    assert_eq!(
        reopened.jobs.get(queued_id).unwrap().state,
        jobs::State::Cancelled
    );
    let replayed =
        named_graph::replay_pinned_named_graph_backtest(&reopened.artifacts, &evidence, &|| false)
            .unwrap();
    assert_eq!(replayed.result_sha256, named_result.result_sha256);
    let retained = reopened.jobs.get(job_id).unwrap();
    assert_eq!(retained.artifact.as_deref(), Some(named_artifact.as_str()));
    let manifest: Value = reopened
        .artifacts
        .read_evidence_json(&named_artifact)
        .unwrap();
    let proof = verify_export_manifest(&reopened.artifacts, &manifest).unwrap();
    assert_eq!(proof["semantic_reexecution_verified"], true);
    let mut unavailable = evidence.clone();
    unavailable.operation_revisions = None;
    assert_eq!(
        named_graph::replay_pinned_named_graph_backtest(&reopened.artifacts, &unavailable, &|| {
            false
        })
        .unwrap_err(),
        "COMPOSITION_REVISIONS_UNAVAILABLE"
    );
    let mut tampered = evidence.clone();
    tampered.receipt.result_sha256 = tampered.receipt.graph_sha256.clone();
    assert_eq!(
        named_graph::replay_pinned_named_graph_backtest(&reopened.artifacts, &tampered, &|| false)
            .unwrap_err(),
        "PINNED_NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH"
    );
    let mut wrong_source = evidence.request;
    wrong_source.instrument = "ETH-USDT".into();
    let before = reopened.jobs.snapshot().len();
    assert_eq!(
        reopened
            .submit_pinned_named_graph("pinned-named-wrong-source".into(), wrong_source.clone())
            .await
            .unwrap_err(),
        "PINNED_DATASET_MISMATCH"
    );
    assert_eq!(reopened.jobs.snapshot().len(), before);
    assert_eq!(
        named_graph::pinned_named_graph_backtest(&reopened.artifacts, &wrong_source, &|| false)
            .unwrap_err(),
        "PINNED_DATASET_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    // Admission fails before SQL and source I/O on an incompatible input.
    let before = reopened.jobs.snapshot().len();
    let mut mismatch = graph_request("pinned-mismatch", 0.04, Some(&id));
    if let ResearchRequest::GraphBacktest { instruments, .. } = &mut mismatch {
        *instruments = vec!["ETH-USDT".into()];
    }
    assert_eq!(
        reopened.research(mismatch).await.unwrap_err(),
        "PINNED_DATASET_MISMATCH"
    );
    assert_eq!(reopened.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
