//! Research-only graph-grid acceptance on a single SHA-pinned OHLCV source.
//! The fixtures prove that independently authored graphs and parameter
//! variations use the native causal replay; there is no Engine or venue path.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const START: u64 = TF;
const END: u64 = 241 * TF;

fn signal(ema: bool) -> Value {
    let steps = if ema {
        json!([
            {"id":"ema_fast","op":"ema_series","input":"close","period":2},
            {"id":"entry","op":"greater_than_series","input":"close","other":"ema_fast"}
        ])
    } else {
        json!([
            {"id":"return","op":"returns_series","input":"close"},
            {"id":"entry","op":"greater_than","input":"return","threshold":0.0}
        ])
    };
    json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1",
                 "steps":steps,"result_steps":["entry"]},
        "signal_step":"entry","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    })
}

fn input(pinned: &str, key: &str, graph: Value) -> Value {
    json!({
        "action":"graph_backtest","idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":START,"end_ms":END,
        "input":{"kind":"pinned_dataset","artifact_id":pinned},
        "graph_signal":graph,
        "costs":{"maker_fee_bps":8,"taker_fee_bps":10,
                 "slippage_bps":5,"funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":7
    })
}

async fn completed(service: &AnalyticsService, request: Value) -> (String, String) {
    let request: ResearchRequest = serde_json::from_value(request).unwrap();
    let job_id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Interrupted | jobs::State::Cancelled => {
                    panic!("research job failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (job_id, artifact)
}

async fn pinned_source() -> (
    std::path::PathBuf,
    AnalyticsService,
    std::sync::Arc<RecordedGet>,
    String,
) {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let key = cache::SourceKey {
        source: "candles".into(),
        instrument: "BTC-USDT".into(),
        timeframe_ms: TF,
        start_ms: START,
        end_ms: END,
        closed_only: true,
        schema: 1,
    };
    service
        .sources
        .cache
        .load(key, || async {
            Ok((1..=240)
                .map(|i| {
                    // Alternating and trending closes exercise both the returns and EMA
                    // graphs while preserving a canonical complete 1-minute grid.
                    let price = 100.0 + i as f64 * 0.07 + (i % 11) as f64 * 0.3;
                    replay::Bar {
                        time: i * TF,
                        open: price,
                        high: price + 1.0,
                        low: price - 1.0,
                        close: price + 0.2,
                        volume: 10.0,
                        funding_rate: None,
                    }
                })
                .collect())
        })
        .await
        .unwrap();

    // The one allowed fixture materialization uses the public-source cache.
    // Every subsequent experiment must read the immutable artifact only.
    let mut seed = input("unused", "graph_grid_source_seed", signal(false));
    seed.as_object_mut().unwrap().remove("input");
    let (_, original) = completed(&service, seed).await;
    let root_artifact: Value = service.artifacts.read_evidence_json(&original).unwrap();
    let source = root_artifact["dataset_artifact"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!source.is_empty());
    (root, service, transport, source)
}

/// The completed-job marker may briefly precede Windows releasing the last
/// SQLite/artifact handle. Drain the runner, then retry bounded Windows
/// sharing violations. Persistent failures remain hard test failures.
async fn cleanup_fixture(root: std::path::PathBuf, service: AnalyticsService) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service.begin_drain().await.unwrap().active_jobs == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Research runners did not drain before fixture cleanup");
    drop(service);

    for attempt in 0..20 {
        match std::fs::remove_dir_all(&root) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) && attempt < 19 => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(error) => panic!(
                "could not remove Research fixture {}: {error}",
                root.display()
            ),
        }
    }
    unreachable!("last fixture cleanup attempt must return or panic")
}

#[tokio::test]
async fn two_unregistered_graphs_share_one_immutable_source_and_reexecute() {
    let (root, service, transport, source) = pinned_source().await;
    let (a_job, a) = completed(
        &service,
        input(&source, "graph_grid_two_graphs_returns", signal(false)),
    )
    .await;
    let (b_job, b) = completed(
        &service,
        input(&source, "graph_grid_two_graphs_ema", signal(true)),
    )
    .await;
    assert_ne!(a, b);
    for (job, result_id) in [(a_job, a), (b_job, b)] {
        let manifest: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
        assert_eq!(manifest["dataset_artifact"], source);
        assert_eq!(manifest["graph_oos"]["policy"]["split_index"], 168);
        let export = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: None,
                limit: 20,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(
            export["integrity"]["reexecution"]["quality"],
            "verified_reexecution"
        );
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

fn grid_request(source: &str, count: usize) -> Value {
    let mut value = input(source, "graph_grid_100_variants", signal(true));
    value["action"] = json!("graph_grid");
    value["variants"] = Value::Array(
        (0..count)
            .map(|i| {
                json!({"id":format!("v{i:03}"),"overrides":[
                    {"step_id":"ema_fast","parameter":{"kind":"period","value":i + 2}}
                ]})
            })
            .collect(),
    );
    value
}

fn reusable_ema_fragment() -> Value {
    let template: okx_research_protocol::strategy_contract::GraphSignalSpec =
        serde_json::from_value(signal(true)).unwrap();
    let steps = vec![template.graph.steps[0].clone()];
    json!({
        "version":"okx.graph-fragment/v1",
        "content_sha256":okx_research::canonical_sha256(&steps).unwrap(),
        "steps":steps
    })
}

#[tokio::test]
async fn same_versioned_fragment_is_reused_in_two_distinct_graph_templates() {
    let (root, service, transport, source) = pinned_source().await;
    let fragment = reusable_ema_fragment();
    let mut first = grid_request(&source, 2);
    first["idempotency_key"] = json!("graph_grid_shared_fragment_a");
    first["fragment"] = fragment.clone();
    let mut second = grid_request(&source, 2);
    second["idempotency_key"] = json!("graph_grid_shared_fragment_b");
    second["graph_signal"]["graph"]["steps"][1]["op"] = json!("less_than_series");
    second["fragment"] = fragment.clone();
    let (_, first_artifact) = completed(&service, first).await;
    let (_, second_artifact) = completed(&service, second).await;
    assert_ne!(first_artifact, second_artifact);
    for artifact in [first_artifact, second_artifact] {
        let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
        assert_eq!(manifest["dataset_artifact"], source);
        assert_eq!(manifest["schema"], "okx.research.graph-grid/v1");
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn graph_grid_100_variants_share_pinned_source_and_reject_101_before_job() {
    let (root, service, transport, source) = pinned_source().await;

    let malformed: ResearchRequest = serde_json::from_value(grid_request(&source, 101)).unwrap();
    let before = service.jobs.snapshot().len();
    assert!(service.research(malformed).await.is_err());
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());

    // A graph grid cannot silently fall back to current venue candles: the
    // data source must be an explicit immutable artifact before job creation.
    let mut live = grid_request(&source, 2);
    live.as_object_mut().unwrap().remove("input");
    if let Ok(request) = serde_json::from_value::<ResearchRequest>(live) {
        assert!(service.research(request).await.is_err());
    }
    assert_eq!(service.jobs.snapshot().len(), before);

    // A versioned fragment is only reusable if its declared content digest
    // actually matches the immutable definition. Never accept forged refs.
    let mut forged = grid_request(&source, 2);
    forged["fragment"] = json!({
        "version":"okx.graph-fragment/v1",
        "content_sha256":format!("sha256:{}", "0".repeat(64)),
        "steps":[{"id":"ema_fast","op":"ema_series","input":"close","period":2}]
    });
    if let Ok(request) = serde_json::from_value::<ResearchRequest>(forged) {
        assert!(service.research(request).await.is_err());
    }
    assert_eq!(service.jobs.snapshot().len(), before);

    let (job_id, result_id) = completed(&service, grid_request(&source, 100)).await;
    let manifest: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    assert_eq!(manifest["schema"], "okx.research.graph-grid/v1");
    assert_eq!(manifest["dataset_artifact"], source);
    assert_eq!(manifest["variant_artifacts"].as_array().unwrap().len(), 100);
    assert!(manifest["row_pages"].as_array().is_some());

    // The immutable rows are stored in 8-row pages, not the legacy 50-row
    // trade-page format. Exercise offsets beyond two page boundaries and the
    // bounded Edge response size, including a rejecting tampered cursor.
    let mut cursor = None;
    let mut seen = Vec::new();
    let mut signed_first_cursor = None;
    loop {
        let page = service
            .research(ResearchRequest::Result {
                job_id: job_id.clone(),
                cursor: cursor.clone(),
                limit: 17,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(page["total_rows"], 100);
        assert!(serde_json::to_vec(&page).unwrap().len() < 11_500);
        let rows = page["rows"].as_array().unwrap();
        assert!(!rows.is_empty());
        for row in rows {
            seen.push(row["variant_id"].as_str().unwrap().to_string());
        }
        let next = page["next_cursor"].as_str().map(ToOwned::to_owned);
        if signed_first_cursor.is_none() {
            signed_first_cursor = next.clone();
        }
        if next.is_none() {
            break;
        }
        assert!(seen.len() < 100);
        cursor = next;
    }
    let expected = (0..100).map(|i| format!("v{i:03}")).collect::<Vec<_>>();
    assert_eq!(seen, expected);
    let token = signed_first_cursor.unwrap();
    let mut forged = token.into_bytes();
    let middle = forged.len() / 2;
    forged[middle] = if forged[middle] == b'a' { b'b' } else { b'a' };
    let corrupted = String::from_utf8(forged).unwrap();
    assert!(
        service
            .research(ResearchRequest::Result {
                job_id: job_id.clone(),
                cursor: Some(corrupted),
                limit: 17,
                view: ResearchResultView::Summary,
            })
            .await
            .is_err()
    );

    let export = service
        .research(ResearchRequest::Result {
            job_id,
            cursor: None,
            limit: 10,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["dataset_artifact"], source);
    assert!(transport.routes.lock().unwrap().is_empty());

    cleanup_fixture(root, service).await;
}

fn compare(a_job: &str, a_result: &str, b_job: &str, b_result: &str) -> ResearchRequest {
    serde_json::from_value(json!({
        "action":"compare_results", "results":[
            {"job_id":a_job,"result_id":a_result},
            {"job_id":b_job,"result_id":b_result}
        ]
    }))
    .unwrap()
}

#[tokio::test]
async fn comparison_is_read_only_and_fails_closed_on_different_economics() {
    let (root, service, transport, source) = pinned_source().await;
    let (a_job, a) = completed(
        &service,
        input(&source, "graph_compare_returns", signal(false)),
    )
    .await;
    let (b_job, b) = completed(&service, input(&source, "graph_compare_ema", signal(true))).await;
    let before = service.jobs.snapshot().len();
    let same = service
        .research(compare(&a_job, &a, &b_job, &b))
        .await
        .unwrap();
    assert_eq!(same["schema"], "okx.research.graph-comparison/v1");
    assert_eq!(same["status"], "comparable");
    assert_eq!(same["trading_authority"], false);
    assert_eq!(same["results"].as_array().unwrap().len(), 2);
    // Comparison is a pure read of immutable Research artifacts, not a job,
    // a market-source request, a trade, or a financial database mutation.
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());

    let mut different_cost = input(&source, "graph_compare_different_fees", signal(true));
    different_cost["costs"]["taker_fee_bps"] = json!(11);
    let (c_job, c) = completed(&service, different_cost).await;
    let rejected = service
        .research(compare(&a_job, &a, &c_job, &c))
        .await
        .unwrap();
    assert_eq!(rejected["status"], "not_comparable");
    assert!(
        rejected["reasons"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
    assert_eq!(rejected["results"], json!([]));
    assert!(transport.routes.lock().unwrap().is_empty());

    cleanup_fixture(root, service).await;
}
