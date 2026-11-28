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
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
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
