//! Independent public-ingress tests: a Research-owned candle pin must be an
//! immutable, executable source, not a caller-supplied array or a trading path.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const BAR_MS: u64 = 60_000;
const BAR_COUNT: u64 = 40;
const START: u64 = BAR_MS;
const END: u64 = START + BAR_COUNT * BAR_MS;

fn request(key: &str, instrument: &str, start: u64, end: u64) -> ResearchRequest {
    serde_json::from_value(json!({
        "action":"pin_dataset",
        "idempotency_key":key,
        "instrument":instrument,
        "timeframe_ms":BAR_MS,
        "start_ms":start,
        "end_ms":end
    }))
    .unwrap()
}

fn bars() -> Vec<replay::Bar> {
    (0..BAR_COUNT)
        .map(|i| {
            let price = 100.0 + i as f64 * 0.2;
            replay::Bar {
                time: START + i * BAR_MS,
                open: price,
                high: price + 1.0,
                low: price - 1.0,
                close: price + 0.5,
                volume: 10.0 + i as f64,
                funding_rate: None,
            }
        })
        .collect()
}

async fn preseed(service: &AnalyticsService, instrument: &str, rows: Vec<replay::Bar>) {
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: instrument.into(),
                timeframe_ms: BAR_MS,
                start_ms: START,
                end_ms: END,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(rows) },
        )
        .await
        .unwrap();
}

fn recorded_public_candles(unconfirmed: Option<usize>) -> Vec<u8> {
    let data = bars()
        .into_iter()
        .enumerate()
        .rev()
        .map(|(index, bar)| {
            json!([
                bar.time.to_string(),
                bar.open.to_string(),
                bar.high.to_string(),
                bar.low.to_string(),
                bar.close.to_string(),
                bar.volume.to_string(),
                "1000",
                "1000",
                if unconfirmed == Some(index) { "0" } else { "1" }
            ])
        })
        .collect::<Vec<_>>();
    serde_json::to_vec(&json!({"code":"0","msg":"","data":data})).unwrap()
}

async fn submit(service: &AnalyticsService, key: &str, instrument: &str) -> jobs::Job {
    let receipt = service
        .research(request(key, instrument, START, END))
        .await
        .unwrap();
    let id = receipt["id"].as_str().expect("durable Research job id");
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let job = service.jobs.get(id).unwrap();
            if matches!(
                job.state,
                jobs::State::Completed
                    | jobs::State::Failed
                    | jobs::State::Cancelled
                    | jobs::State::Interrupted
            ) {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("bounded pin job completion")
}

fn root_manifest(service: &AnalyticsService, job: &jobs::Job) -> Value {
    service
        .artifacts
        .read_evidence_json(job.artifact.as_deref().expect("immutable result id"))
        .unwrap()
}

async fn finish_research_tasks(service: &AnalyticsService) {
    // Completed is a durable catalog state; the asynchronous runner may
    // still hold a Windows SQLite file handle until its cleanup finishes.
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Research runners must drain before fixture disposal");
}

async fn result_view(
    service: &AnalyticsService,
    job_id: &str,
    view: ResearchResultView,
    cursor: Option<&str>,
) -> Result<Value, String> {
    service
        .research(ResearchRequest::Result {
            job_id: job_id.into(),
            cursor: cursor.map(str::to_owned),
            limit: 50,
            view,
        })
        .await
}

#[tokio::test]
async fn two_spot_pins_survive_restart_and_remain_executable_without_public_get() {
    let transport = RecordedGet::new(Vec::new());
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    preseed(&service, "BTC-USDT", bars()).await;
    preseed(&service, "ETH-USDT", bars()).await;

    let first = submit(&service, "p1c3_pin_btc_0001", "BTC-USDT").await;
    let second = submit(&service, "p1c3_pin_eth_0001", "ETH-USDT").await;
    assert_eq!(first.state, jobs::State::Completed, "{:?}", first.error);
    assert_eq!(second.state, jobs::State::Completed, "{:?}", second.error);

    let mut ids = Vec::new();
    for (job, instrument) in [(&first, "BTC-USDT"), (&second, "ETH-USDT")] {
        let result = root_manifest(&service, job);
        let artifact = job.artifact.as_deref().unwrap();
        let super::result::ResultBody::PinnedDataset(typed) =
            super::result::read_result_document(&service.artifacts, artifact).unwrap()
        else {
            panic!("typed pin result required");
        };
        assert_eq!(serde_json::to_value(&*typed).unwrap(), result);
        for (field, replacement) in [
            ("artifact_id", json!("invalid")),
            ("historical_publication_verified", json!(true)),
            ("trading_authority", json!(true)),
            ("unexpected", json!(true)),
        ] {
            let mut forged = result.clone();
            forged[field] = replacement;
            let id = service.artifacts.publish_evidence(&forged).unwrap().0;
            assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
        }
        assert_eq!(result["schema"], "okx.research.pinned-dataset-result/v1");
        assert_eq!(result["kind"], "pinned_dataset");
        assert_eq!(result["bar_count"], BAR_COUNT);
        assert_eq!(result["quality"], "partial");
        assert_eq!(result["historical_publication_verified"], false);
        assert_eq!(result["trading_authority"], false);
        let id = result["dataset_artifact"].as_str().unwrap();
        assert_eq!(result["artifact_id"], id);
        let metadata = pinned_dataset::verify_pinned_dataset(
            &service.artifacts,
            id,
            &pinned_dataset::PinnedExpected {
                instrument,
                timeframe_ms: BAR_MS,
                start_ms: START,
                end_ms: END,
            },
        )
        .unwrap();
        assert_eq!(metadata.bar_count, BAR_COUNT as usize);
        assert_eq!(result["dataset_hash"], metadata.dataset_hash);
        ids.push(id.to_owned());

        let summary = result_view(&service, &job.id, ResearchResultView::Summary, None)
            .await
            .unwrap();
        assert_eq!(summary["schema"], "okx.research.pinned-dataset-result/v1");
        assert_eq!(summary["view"], "summary");
        assert_eq!(summary["dataset_artifact"], id);
        let export = result_view(&service, &job.id, ResearchResultView::Export, None)
            .await
            .unwrap();
        assert_eq!(export["schema"], "okx.research.pinned-dataset-export/v1");
        assert_eq!(export["dataset_artifact"], id);
        assert_eq!(export["dataset_source_sha_verified"], true);
        assert_eq!(export["source_pages_rehashed"], true);
        assert_eq!(export["historical_publication_verified"], false);
        assert_eq!(export["trading_authority"], false);
        assert_eq!(
            result_view(&service, &job.id, ResearchResultView::Trades, None)
                .await
                .unwrap_err(),
            "PIN_DATASET_RESULT_VIEW_UNSUPPORTED"
        );
        assert_eq!(
            result_view(
                &service,
                &job.id,
                ResearchResultView::Summary,
                Some("forged")
            )
            .await
            .unwrap_err(),
            "INVALID_CURSOR"
        );
    }
    assert_ne!(ids[0], ids[1], "instrument identity binds the content hash");

    // Same semantic request must use exactly the original durable job and
    // evidence; changing the instrument while reusing its key is a conflict.
    let original_id = first.id.clone();
    let duplicate = submit(&service, "p1c3_pin_btc_0001", "BTC-USDT").await;
    assert_eq!(duplicate.id, original_id);
    assert_eq!(duplicate.artifact, first.artifact);
    assert_eq!(
        service
            .research(request("p1c3_pin_btc_0001", "ETH-USDT", START, END))
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );

    // Research-only evidence remains retrievable after a new process owns
    // the same store, without any public market source request or Engine.
    finish_research_tasks(&service).await;
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    for (id, instrument) in ids.iter().zip(["BTC-USDT", "ETH-USDT"]) {
        assert_eq!(
            pinned_dataset::verify_pinned_dataset(
                &reopened.artifacts,
                id,
                &pinned_dataset::PinnedExpected {
                    instrument,
                    timeframe_ms: BAR_MS,
                    start_ms: START,
                    end_ms: END,
                },
            )
            .unwrap()
            .bar_count,
            BAR_COUNT as usize
        );
    }
    for job_id in [&first.id, &second.id] {
        assert_eq!(
            result_view(&reopened, job_id, ResearchResultView::Export, None)
                .await
                .unwrap()["dataset_source_sha_verified"],
            true
        );
    }
    let replayed = reopened
        .research(request("p1c3_pin_btc_0001", "BTC-USDT", START, END))
        .await
        .unwrap();
    assert_eq!(replayed["id"], first.id);
    assert_eq!(replayed["artifact"], first.artifact.as_deref().unwrap());
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pin_request_never_accepts_caller_bars_money_or_trading_authority() {
    let request = json!({
        "action":"pin_dataset",
        "idempotency_key":"p1c3_pin_strict_0001",
        "instrument":"BTC-USDT",
        "timeframe_ms":BAR_MS,
        "start_ms":START,
        "end_ms":END
    });
    assert!(serde_json::from_value::<ResearchRequest>(request.clone()).is_ok());
    for (name, value) in [
        ("bars", json!([])),
        ("raw_ohlcv", json!([])),
        ("account", json!("finance")),
        ("costs", json!({"maker_fee_bps":0})),
        ("allow_orders", json!(true)),
        ("quote_currency", json!("USD")),
        ("publication_time_verified", json!(true)),
        ("source", json!("arbitrary_url")),
    ] {
        let mut forged = request.clone();
        forged[name] = value;
        assert!(
            serde_json::from_value::<ResearchRequest>(forged).is_err(),
            "unexpected field accepted: {name}"
        );
    }

    // Resource limits and closed-candle alignment are public admission
    // properties. A malformed request must not wait for public I/O to fail.
    for (label, instrument, timeframe_ms, start_ms, end_ms) in [
        ("undersized", "BTC-USDT", BAR_MS, START, START + 29 * BAR_MS),
        (
            "oversized",
            "BTC-USDT",
            BAR_MS,
            START,
            START + 8193 * BAR_MS,
        ),
        ("wrong_timeframe", "BTC-USDT", 12_345, START, END),
        ("unaligned_start", "BTC-USDT", BAR_MS, START + 1, END),
        ("unaligned_end", "BTC-USDT", BAR_MS, START, END + 1),
        ("dated", "BTC-USDT-261225", BAR_MS, START, END),
        ("same_asset", "BTC-BTC-SWAP", BAR_MS, START, END),
    ] {
        let bad = json!({
            "action":"pin_dataset",
            "idempotency_key":format!("p1c3_invalid_{label}"),
            "instrument":instrument,
            "timeframe_ms":timeframe_ms,
            "start_ms":start_ms,
            "end_ms":end_ms
        });
        let admitted =
            serde_json::from_value::<ResearchRequest>(bad).is_ok_and(|request| request.valid());
        assert!(!admitted, "{label} must fail bounded admission");
    }
}

#[tokio::test]
async fn public_get_pin_requires_every_confirmed_candle_in_exact_requested_grid() {
    for (label, unconfirmed) in [("confirmed", None), ("unconfirmed", Some(12))] {
        let transport = RecordedGet::new(vec![recorded_public_candles(unconfirmed)]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let job = submit(&service, &format!("p1c3_public_pin_{label}"), "BTC-USDT").await;
        if unconfirmed.is_none() {
            assert_eq!(job.state, jobs::State::Completed, "{:?}", job.error);
            let id = root_manifest(&service, &job)["dataset_artifact"]
                .as_str()
                .unwrap()
                .to_owned();
            assert_eq!(
                pinned_dataset::verify_pinned_dataset(
                    &service.artifacts,
                    &id,
                    &pinned_dataset::PinnedExpected {
                        instrument: "BTC-USDT",
                        timeframe_ms: BAR_MS,
                        start_ms: START,
                        end_ms: END,
                    }
                )
                .unwrap()
                .bar_count,
                BAR_COUNT as usize
            );
        } else {
            assert_eq!(job.state, jobs::State::Failed, "{:?}", job.error);
            assert!(job.error.is_some());
        }
        {
            let calls = transport.routes.lock().unwrap();
            assert_eq!(calls.len(), 1, "{label} must use one bounded public GET");
            assert_eq!(calls[0].0, "/api/v5/market/history-candles");
            assert!(
                calls[0]
                    .1
                    .iter()
                    .any(|(name, value)| { *name == "instId" && value == "BTC-USDT" })
            );
        }
        finish_research_tasks(&service).await;
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn corrupt_cached_ohlcv_and_missing_native_grid_cannot_become_pinned_sources() {
    for (label, modify) in [
        ("invalid_ohlcv", 1),
        ("missing_native_bar", 2),
        ("unexpected_funding", 3),
    ] {
        let transport = RecordedGet::new(Vec::new());
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let mut data = bars();
        match modify {
            1 => data[12].low = data[12].high + 2.0,
            2 => {
                data.remove(12);
            }
            _ => data[12].funding_rate = Some(0.001),
        }
        preseed(&service, "BTC-USDT", data).await;
        let job = submit(&service, &format!("p1c3_bad_pin_{label}"), "BTC-USDT").await;
        assert_eq!(job.state, jobs::State::Failed, "{label}: {:?}", job.error);
        assert!(job.error.is_some(), "{label}: must expose typed failure");
        assert!(transport.routes.lock().unwrap().is_empty());
        finish_research_tasks(&service).await;
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn recorded_swap_reference(symbol: &str, contract_type: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "code":"0","msg":"","data":[{
            "instType":"SWAP","instId":symbol,"state":"live","ctType":contract_type,
            "ctVal":"0.01","ctValCcy":"BTC","settleCcy":"USDT"
        }]
    }))
    .unwrap()
}

#[tokio::test]
async fn direct_linear_pin_is_reusable_without_economic_experiment_or_funding() {
    let symbol = "BTC-USDT-SWAP";
    let transport = RecordedGet::new(vec![
        recorded_swap_reference(symbol, "linear"),
        recorded_public_candles(None),
    ]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let job = submit(&service, "direct_linear_pin_0001", symbol).await;
    assert_eq!(job.state, jobs::State::Completed, "{:?}", job.error);
    let summary = result_view(&service, &job.id, ResearchResultView::Summary, None)
        .await
        .unwrap();
    let dataset = summary["dataset_artifact"].as_str().unwrap().to_owned();
    assert_eq!(summary["economic_basis"]["product"], "linear_swap");
    assert_eq!(summary["reference_capture_verified"], true);
    assert_eq!(summary["historical_publication_verified"], false);
    let export = result_view(&service, &job.id, ResearchResultView::Export, None)
        .await
        .unwrap();
    assert_eq!(export["dataset_source_sha_verified"], true);
    assert_eq!(export["reference_capture_verified"], true);
    let manifest: Value = service.artifacts.read_evidence_json(&dataset).unwrap();
    assert_eq!(manifest["volume_unit"], "contracts");
    let reference = manifest["economic_basis"]["reference_capture_artifact"]
        .as_str()
        .unwrap()
        .to_owned();
    let port = JointPinnedPort {
        instrument: symbol.into(),
        timeframe_ms: BAR_MS,
        start_ms: START,
        end_ms: END,
        artifact_id: dataset.clone(),
    };
    let (evidence, closed) = graph_sources::load(&service.artifacts, &port).unwrap();
    assert_eq!(closed.len(), BAR_COUNT as usize);
    assert!(evidence.matches(&port));
    assert_eq!(evidence.port(), port);
    let study: ResearchRequest = serde_json::from_value(json!({
        "action":"event_study",
        "idempotency_key":"direct_linear_event_0001",
        "dataset":port,
        "data_mode":"counterfactual",
        "study":{
            "version":"okx.research.event-study/v1",
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"ret","op":"returns_series","input":"close"},
                {"id":"event","op":"greater_than","input":"ret","threshold":0}
            ],"result_steps":["event"]},
            "horizon_bars":2
        }
    }))
    .unwrap();
    let (study_job, study_artifact) = joint_graph_tests::completed(&service, study).await;
    let study_export = result_view(&service, &study_job, ResearchResultView::Export, None)
        .await
        .unwrap();
    assert_eq!(
        study_export["integrity"]["semantic_reexecution_verified"],
        true
    );
    let mut reachable = std::collections::BTreeSet::new();
    service
        .artifact_graph(job.artifact.as_deref().unwrap(), &mut reachable)
        .unwrap();
    assert!(reachable.contains(&reference));
    let mut study_reachable = std::collections::BTreeSet::new();
    service
        .artifact_graph(&study_artifact, &mut study_reachable)
        .unwrap();
    assert!(study_reachable.contains(&reference));
    assert!(study_reachable.contains(&dataset));
    let expected = pinned_dataset::PinnedExpected {
        instrument: symbol,
        timeframe_ms: BAR_MS,
        start_ms: START,
        end_ms: END,
    };
    // Existing SPOT-only economic consumers must not change their contract.
    assert!(
        pinned_dataset::verify_pinned_dataset(&service.artifacts, &dataset, &expected).is_err()
    );
    let mut forged = manifest.clone();
    forged["economic_basis"]
        .as_object_mut()
        .unwrap()
        .remove("reference_capture_artifact");
    let wrong = service.artifacts.publish_evidence(&forged).unwrap().0;
    assert!(
        graph_sources::verify(
            &service.artifacts,
            &JointPinnedPort {
                artifact_id: wrong,
                ..port.clone()
            },
        )
        .is_err()
    );
    let mut forged = manifest.clone();
    forged["volume_unit"] = json!("base_asset");
    let wrong = service.artifacts.publish_evidence(&forged).unwrap().0;
    assert!(
        graph_sources::verify(
            &service.artifacts,
            &JointPinnedPort {
                artifact_id: wrong,
                ..port.clone()
            },
        )
        .is_err()
    );
    {
        let calls = transport.routes.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "/api/v5/public/instruments");
        assert_eq!(calls[1].0, "/api/v5/market/history-candles");
    }
    finish_research_tasks(&service).await;
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let (_, replayed) = graph_sources::load(&reopened.artifacts, &port).unwrap();
    assert_eq!(replayed.len(), closed.len());
    assert_eq!(replayed[0].close, closed[0].close);
    assert_eq!(transport.routes.lock().unwrap().len(), 2);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn inverse_pin_is_refused_before_any_candle_get() {
    let symbol = "BTC-USD-SWAP";
    let transport = RecordedGet::new(vec![recorded_swap_reference(symbol, "inverse")]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let job = submit(&service, "direct_inverse_pin_0001", symbol).await;
    assert_eq!(job.state, jobs::State::Failed, "{:?}", job.error);
    assert_eq!(transport.routes.lock().unwrap().len(), 1);
    finish_research_tasks(&service).await;
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
