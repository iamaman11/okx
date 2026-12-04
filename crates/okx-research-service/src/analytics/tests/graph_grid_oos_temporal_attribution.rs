//! Research owner-loop proof for contiguous OOS temporal attribution.
//! A completed SHA-bound OOS cost-stress job is the only source; attribution
//! partitions its original continuous winner ledger without fitting on OOS.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const START: u64 = TF;
const BAR_COUNT: u64 = 120;
const END: u64 = (BAR_COUNT + 1) * TF;

fn graph() -> Value {
    json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"avg","op":"rolling_mean","input":"close","period":2},
            {"id":"entry","op":"greater_than_series","input":"close","other":"avg"}
        ],"result_steps":["entry"]},
        "signal_step":"entry","target_if_true":1,"target_if_false":0,"missing":"hold"
    })
}

fn source_request(action: &str, key: &str, dataset: Option<&str>) -> Value {
    let mut request = json!({
        "action":action,"idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":START,"end_ms":END,"graph_signal":graph(),
        "costs":{"maker_fee_bps":8.5,"taker_fee_bps":1.25,
            "slippage_bps":2.5,"funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":7
    });
    if let Some(artifact_id) = dataset {
        request["input"] = json!({"kind":"pinned_dataset","artifact_id":artifact_id});
    }
    if action == "graph_grid" {
        request["variants"] = json!([
            {"id":"p2","overrides":[{"step_id":"avg",
                "parameter":{"kind":"period","value":2}}]},
            {"id":"p10","overrides":[{"step_id":"avg",
                "parameter":{"kind":"period","value":10}}]}
        ]);
    }
    request
}

async fn complete(service: &AnalyticsService, value: Value) -> (String, String) {
    let request: ResearchRequest = serde_json::from_value(value).unwrap();
    let submitted = service.research(request).await.unwrap();
    let job_id = submitted["id"].as_str().unwrap().to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Interrupted | jobs::State::Cancelled => {
                    panic!("temporal Research job failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("temporal fixture deadline");
    (job_id, artifact)
}

async fn fixture(
    flat: bool,
) -> (
    std::path::PathBuf,
    AnalyticsService,
    std::sync::Arc<RecordedGet>,
    String,
) {
    let transport = RecordedGet::new(vec![]);
    let (directory, service) = artifact_job_fixtures::service_with_source(transport.client());
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: TF,
                start_ms: START,
                end_ms: END,
                closed_only: true,
                schema: 1,
            },
            || async {
                Ok((1..=BAR_COUNT)
                    .map(|i| {
                        let price = if flat {
                            100.0
                        } else {
                            100.0 + i as f64 * 0.1 + ((i * 7) % 13) as f64 * 0.4
                        };
                        replay::Bar {
                            time: i * TF,
                            open: price,
                            high: price + 1.0,
                            low: price - 1.0,
                            close: if flat { price } else { price + 0.1 },
                            volume: 10.0,
                            funding_rate: None,
                        }
                    })
                    .collect())
            },
        )
        .await
        .unwrap();
    let (_, seed_id) = complete(
        &service,
        source_request("graph_backtest", "temporal_seed", None),
    )
    .await;
    let seed: Value = service.artifacts.read_evidence_json(&seed_id).unwrap();
    let dataset_id = seed["dataset_artifact"].as_str().unwrap().to_owned();
    assert!(transport.routes.lock().unwrap().is_empty());
    (directory, service, transport, dataset_id)
}

async fn seed_chain(
    service: &AnalyticsService,
    dataset: &str,
    prefix: &str,
) -> ((String, String), (String, String), (String, String)) {
    let grid = complete(
        service,
        source_request("graph_grid", &format!("{prefix}_grid"), Some(dataset)),
    )
    .await;
    let stress = complete(
        service,
        json!({
            "action":"graph_grid_cost_stress",
            "idempotency_key":format!("{prefix}_train_stress"),
            "source":{"job_id":grid.0,"result_id":grid.1},
            "scenarios":[
                {"id":"fee_plus_5","taker_fee_delta_bps":5,"slippage_delta_bps":0},
                {"id":"slip_plus_5","taker_fee_delta_bps":0,"slippage_delta_bps":5}
            ]
        }),
    )
    .await;
    let oos = complete(
        service,
        json!({
            "action":"graph_grid_oos_cost_stress",
            "idempotency_key":format!("{prefix}_oos_stress"),
            "source":{"job_id":stress.0,"result_id":stress.1}
        }),
    )
    .await;
    (grid, stress, oos)
}

async fn cleanup(directory: std::path::PathBuf, service: AnalyticsService) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service.begin_drain().await.unwrap().active_jobs == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    for attempt in 0..20 {
        match std::fs::remove_dir_all(&directory) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) && attempt < 19 => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Err(error) => panic!("cleanup {}: {error}", directory.display()),
        }
    }
}

fn close(actual: f64, expected: f64) {
    let tolerance = 1e-8 * expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= tolerance,
        "temporal reconciliation {actual} != {expected} (tol {tolerance})"
    );
}

#[tokio::test]
async fn temporal_oos_partitions_original_winner_without_selection_or_sources() {
    let (directory, service, transport, dataset) = fixture(false).await;
    let (grid, stress, oos) = seed_chain(&service, &dataset, "temporal_positive").await;
    let original_grid: Value = service.artifacts.read_evidence_json(&grid.1).unwrap();
    let original_train: Value = service.artifacts.read_evidence_json(&stress.1).unwrap();
    let original_oos: Value = service.artifacts.read_evidence_json(&oos.1).unwrap();
    let request = json!({
        "action":"graph_grid_oos_temporal_attribution",
        "idempotency_key":"temporal_oos_derived",
        "source":{"job_id":oos.0,"result_id":oos.1}
    });
    let (job_id, artifact) = complete(&service, request.clone()).await;
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    // Exact roundtrip through the authoritative native root; malformed
    // immutable evidence must fail before any projection or derived replay.
    let super::result::ResultBody::GraphGridOosTemporalAttribution(typed) =
        super::result::read_result_document(&service.artifacts, &artifact).unwrap()
    else {
        panic!("typed GraphGridOosTemporalAttribution root required");
    };
    typed.validate().unwrap();
    assert_eq!(serde_json::to_value(&*typed).unwrap(), root);
    for (field, replacement) in [
        ("schema", json!("future")),
        ("trading_authority", json!(true)),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = root.clone();
        malformed[field] = replacement;
        let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
        assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    }
    let mut malformed = root.clone();
    malformed["report"]["temporal_attribution_reconciled"] = json!(false);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    let mut malformed = root.clone();
    malformed["report"]["unexpected"] = json!(true);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());

    assert_eq!(root["schema"], "okx.research.graph-grid-oos-temporal/v1");
    assert_eq!(root["kind"], "graph_grid_oos_temporal_attribution");
    assert_eq!(root["source_oos_cost_stress_artifact"], oos.1);
    assert_eq!(root["source_cost_stress_artifact"], stress.1);
    assert_eq!(root["source_grid_artifact"], grid.1);
    assert_eq!(
        root["source_oos_result_hash"],
        original_oos["report"]["result_hash"]
    );
    assert_eq!(root["dataset_artifact"], dataset);
    assert_eq!(
        root["selection_artifact"],
        original_grid["selection_artifact"]
    );
    let report = &root["report"];
    let original_report = &original_oos["report"];
    assert_eq!(
        report["frozen_selected_variant_id"],
        original_report["frozen_selected_variant_id"]
    );
    assert_eq!(
        report["baseline_holdout_result_hash"],
        original_report["baseline_holdout_result_hash"]
    );
    assert_eq!(report["selection_uses_holdout"], false);
    assert_eq!(report["oos_ranking_performed"], false);
    assert_eq!(report["original_grid_selection_unchanged"], true);
    assert_eq!(report["temporal_attribution_reconciled"], true);
    assert_eq!(
        report["selected_original_oos_semantic_reexecution_verified"],
        true
    );
    assert_eq!(report["semantic_reexecution_verified"], false);
    assert_eq!(report["historical_publication_verified"], false);
    assert_eq!(report["statistical_significance_verified"], false);
    assert_eq!(report["trading_authority"], false);
    assert!(report.get("ranked").is_none());
    let windows = report["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    let split = original_report["split_index"].as_u64().unwrap();
    let mut next = split;
    let mut baseline_pnl = 0.0;
    let mut baseline_fees = 0.0;
    let mut baseline_trades = 0u64;
    let mut scenario_delta = [0.0f64; 2];
    let mut scenario_pnl = [0.0f64; 2];
    let mut scenario_fees = [0.0f64; 2];
    let mut scenario_trades = [0u64; 2];
    for (index, window) in windows.iter().enumerate() {
        assert_eq!(window["segment_index"], index as u64);
        assert_eq!(window["start_bar_index"], next);
        let end = window["end_bar_index"].as_u64().unwrap();
        assert!(end > next, "nonempty contiguous OOS windows");
        next = end;
        let baseline = &window["baseline"];
        baseline_pnl += baseline["pnl"].as_f64().unwrap();
        baseline_fees += baseline["fees"].as_f64().unwrap();
        baseline_trades += baseline["trades"].as_u64().unwrap();
        let cases = window["scenarios"].as_array().unwrap();
        assert_eq!(cases.len(), 2);
        for (case_index, case) in cases.iter().enumerate() {
            assert_eq!(case["id"], original_report["scenarios"][case_index]["id"]);
            scenario_delta[case_index] += case["pnl_delta_from_baseline"].as_f64().unwrap();
            let metrics = &case["metrics"];
            scenario_pnl[case_index] += metrics["pnl"].as_f64().unwrap();
            scenario_fees[case_index] += metrics["fees"].as_f64().unwrap();
            scenario_trades[case_index] += metrics["trades"].as_u64().unwrap();
            assert!(case.get("rank").is_none());
            assert!(case.get("selected_from_oos").is_none());
        }
    }
    assert_eq!(next, BAR_COUNT);
    close(
        baseline_pnl,
        original_report["baseline_holdout_summary"]["pnl"]
            .as_f64()
            .unwrap(),
    );
    close(
        baseline_fees,
        original_report["baseline_holdout_summary"]["fees"]
            .as_f64()
            .unwrap(),
    );
    assert_eq!(
        baseline_trades,
        original_report["baseline_holdout_summary"]["trades"]
            .as_u64()
            .unwrap()
    );
    for (i, delta) in scenario_delta.iter().enumerate() {
        let expected = original_report["scenarios"][i]["holdout_summary"]["pnl"]
            .as_f64()
            .unwrap()
            - original_report["baseline_holdout_summary"]["pnl"]
                .as_f64()
                .unwrap();
        close(*delta, expected);
        let full = &original_report["scenarios"][i]["holdout_summary"];
        close(scenario_pnl[i], full["pnl"].as_f64().unwrap());
        close(scenario_fees[i], full["fees"].as_f64().unwrap());
        assert_eq!(scenario_trades[i], full["trades"].as_u64().unwrap());
    }
    assert_eq!(
        root["report"]["frozen_selected_variant_id"],
        original_train["report"]["baseline_selected_variant_id"]
    );
    let selection: Value = service
        .artifacts
        .read_evidence_json(original_grid["selection_artifact"].as_str().unwrap())
        .unwrap();
    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    for expected in [
        artifact.as_str(),
        oos.1.as_str(),
        stress.1.as_str(),
        grid.1.as_str(),
        dataset.as_str(),
        original_grid["selection_artifact"].as_str().unwrap(),
        selection["selected"]["leaf_result"].as_str().unwrap(),
    ] {
        assert!(
            ancestors.contains(expected),
            "retention ancestor missing: {expected}"
        );
    }
    let catalog_before = service.jobs.list(50, None).unwrap();
    let summary = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(summary["windows"].as_array().unwrap().len(), 3);
    assert_eq!(
        summary["metadata"]["frozen_selected_variant_id"],
        report["frozen_selected_variant_id"]
    );
    let first = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(first["returned_rows"], 1);
    assert_eq!(first["total_rows"], 3);
    assert!(first["next_cursor"].as_str().unwrap().starts_with("r1."));
    assert!(first["rows"][0].get("rank").is_none());
    let second = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(first["next_cursor"].as_str().unwrap().to_owned()),
            limit: 2,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(second["returned_rows"], 2);
    assert_eq!(second["total_rows"], 3);
    assert!(second["next_cursor"].is_null());
    let tampered = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(format!("{}A", first["next_cursor"].as_str().unwrap())),
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap_err();
    assert!(tampered.contains("INVALID_CURSOR"), "{tampered}");
    let export = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 4,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["quality"], "partial");
    assert_eq!(
        export["integrity"]["full_original_grid_oos_semantic_reexecution_verified"],
        false
    );
    assert_eq!(export["trading_authority"], false);
    assert_eq!(service.jobs.list(50, None).unwrap(), catalog_before);
    let retried = service
        .research(serde_json::from_value(request).unwrap())
        .await
        .unwrap();
    assert_eq!(retried["id"], job_id);
    assert_eq!(retried["artifact"], artifact);
    assert!(transport.routes.lock().unwrap().is_empty());
    for (id, old) in [
        (&grid.1, &original_grid),
        (&stress.1, &original_train),
        (&oos.1, &original_oos),
    ] {
        assert_eq!(
            &service.artifacts.read_evidence_json::<Value>(id).unwrap(),
            old
        );
    }
    cleanup(directory, service).await;
}

#[tokio::test]
async fn temporal_attribution_refuses_bad_source_and_no_original_winner_before_queue() {
    let (directory, service, transport, dataset) = fixture(false).await;
    let (_, _, oos) = seed_chain(&service, &dataset, "temporal_bad_source").await;
    let before = service.jobs.list(50, None).unwrap();
    let wrong: ResearchRequest = serde_json::from_value(json!({
        "action":"graph_grid_oos_temporal_attribution",
        "idempotency_key":"temporal_bad_sha",
        "source":{"job_id":oos.0,"result_id":format!("sha256:{}", "a".repeat(64))}
    }))
    .unwrap();
    let error = service.research(wrong).await.unwrap_err();
    assert!(
        error.contains("MISMATCH") || error.contains("INVALID"),
        "{error}"
    );
    assert_eq!(service.jobs.list(50, None).unwrap(), before);
    cleanup(directory, service).await;
    assert!(transport.routes.lock().unwrap().is_empty());

    // A genuine completed OOS CostStress source cannot lack a winner: its
    // owner already rejects that lineage before creating any OOS job.
    let (directory, service, transport, dataset) = fixture(true).await;
    let grid = complete(
        &service,
        source_request("graph_grid", "temporal_no_winner_grid", Some(&dataset)),
    )
    .await;
    let stress = complete(
        &service,
        json!({
            "action":"graph_grid_cost_stress",
            "idempotency_key":"temporal_no_winner_train_stress",
            "source":{"job_id":grid.0,"result_id":grid.1},
            "scenarios":[{"id":"fee_plus_5","taker_fee_delta_bps":5,"slippage_delta_bps":0}]
        }),
    )
    .await;
    let before = service.jobs.list(50, None).unwrap();
    let oos_request: ResearchRequest = serde_json::from_value(json!({
        "action":"graph_grid_oos_cost_stress",
        "idempotency_key":"temporal_no_winner_original_oos",
        "source":{"job_id":stress.0,"result_id":stress.1}
    }))
    .unwrap();
    let error = service.research(oos_request).await.unwrap_err();
    assert!(error.contains("NO_SELECTED_VARIANT"), "{error}");
    let temporal_request: ResearchRequest = serde_json::from_value(json!({
        "action":"graph_grid_oos_temporal_attribution",
        "idempotency_key":"temporal_not_an_oos_source",
        "source":{"job_id":stress.0,"result_id":stress.1}
    }))
    .unwrap();
    assert!(service.research(temporal_request).await.is_err());
    assert_eq!(service.jobs.list(50, None).unwrap(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(directory, service).await;
}
