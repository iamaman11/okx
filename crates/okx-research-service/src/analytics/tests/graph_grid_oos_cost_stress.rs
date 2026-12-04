//! Physical Research owner-loop proof for frozen-winner OOS cost stress.
//! Exactly one original train-selected graph may receive holdout diagnostics;
//! the two SHA-pinned source jobs and their choices are never modified.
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
                    panic!("OOS Research job failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("OOS fixture deadline");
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
        source_request("graph_backtest", "oos_cost_stress_seed", None),
    )
    .await;
    let seed: Value = service.artifacts.read_evidence_json(&seed_id).unwrap();
    let dataset_id = seed["dataset_artifact"].as_str().unwrap().to_owned();
    assert!(transport.routes.lock().unwrap().is_empty());
    (directory, service, transport, dataset_id)
}

async fn seed_stress(
    service: &AnalyticsService,
    dataset_id: &str,
    prefix: &str,
) -> ((String, String), (String, String)) {
    let (grid_job, grid_artifact) = complete(
        service,
        source_request("graph_grid", &format!("{prefix}_grid"), Some(dataset_id)),
    )
    .await;
    let stress = json!({
        "action":"graph_grid_cost_stress",
        "idempotency_key":format!("{prefix}_train_stress"),
        "source":{"job_id":grid_job,"result_id":grid_artifact},
        "scenarios":[
            {"id":"fee_plus_5","taker_fee_delta_bps":5,"slippage_delta_bps":0},
            {"id":"slip_plus_5","taker_fee_delta_bps":0,"slippage_delta_bps":5}
        ]
    });
    let (stress_job, stress_artifact) = complete(service, stress).await;
    ((grid_job, grid_artifact), (stress_job, stress_artifact))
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

#[tokio::test]
async fn oos_stress_replays_only_original_winner_and_preserves_all_sources() {
    let (directory, service, transport, dataset) = fixture(false).await;
    let ((grid_job, grid_artifact), (stress_job, stress_artifact)) =
        seed_stress(&service, &dataset, "oos_cost_stress_positive").await;
    let original_grid: Value = service
        .artifacts
        .read_evidence_json(&grid_artifact)
        .unwrap();
    let original_stress: Value = service
        .artifacts
        .read_evidence_json(&stress_artifact)
        .unwrap();
    let request = json!({
        "action":"graph_grid_oos_cost_stress",
        "idempotency_key":"oos_cost_stress_derived",
        "source":{"job_id":stress_job,"result_id":stress_artifact}
    });
    let (job_id, artifact) = complete(&service, request.clone()).await;
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    // Exact roundtrip through the authoritative native root; malformed
    // immutable evidence must fail before any projection or derived replay.
    let super::result::ResultBody::GraphGridOosCostStress(typed) =
        super::result::read_result_document(&service.artifacts, &artifact).unwrap()
    else {
        panic!("typed GraphGridOosCostStress root required");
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
    malformed["report"]["original_grid_selection_unchanged"] = json!(false);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    let mut malformed = root.clone();
    malformed["report"]["unexpected"] = json!(true);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());

    assert_eq!(root["schema"], "okx.research.graph-grid-oos-cost-stress/v1");
    assert_eq!(root["kind"], "graph_grid_oos_cost_stress");
    assert_eq!(root["source_cost_stress_artifact"], stress_artifact);
    assert_eq!(root["source_grid_artifact"], grid_artifact);
    assert_eq!(root["dataset_artifact"], dataset);
    assert_eq!(
        root["selection_artifact"],
        original_grid["selection_artifact"]
    );
    let report = &root["report"];
    assert_eq!(report["original_grid_selection_unchanged"], true);
    assert_eq!(report["oos_ranking_performed"], false);
    assert_eq!(report["selection_uses_holdout"], false);
    assert_eq!(report["trading_authority"], false);
    assert_eq!(report["historical_publication_verified"], false);
    assert_eq!(report["statistical_significance_verified"], false);
    assert_eq!(
        report["selected_original_oos_semantic_reexecution_verified"],
        true
    );
    assert_eq!(
        report["full_original_grid_oos_semantic_reexecution_verified"],
        false
    );
    assert_eq!(report["scenarios"].as_array().unwrap().len(), 2);
    assert!(
        report.get("ranked").is_none(),
        "holdout must not rank grid variants"
    );
    assert!(report.get("selected_from_oos").is_none());
    for case in report["scenarios"].as_array().unwrap() {
        assert!(case.get("ranked").is_none());
        assert!(case.get("scenario_top_ranked_variant_id").is_none());
        assert!(case["holdout_summary"].is_object());
        assert!(
            case["scenario_hash"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
    }
    let selected = report["frozen_selected_variant_id"].as_str().unwrap();
    assert_eq!(
        report["frozen_selected_variant_id"],
        original_stress["report"]["baseline_selected_variant_id"]
    );
    let selection: Value = service
        .artifacts
        .read_evidence_json(original_grid["selection_artifact"].as_str().unwrap())
        .unwrap();
    assert_eq!(selection["selected"]["variant_id"], selected);
    let leaf: Value = service
        .artifacts
        .read_evidence_json(selection["selected"]["leaf_result"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        report["baseline_holdout_result_hash"],
        leaf["graph_oos"]["holdout"]["result_hash"]
    );
    assert_eq!(report["scenarios"][0]["effective_taker_fee_bps"], 6.25);
    assert_eq!(report["scenarios"][1]["effective_slippage_bps"], 7.5);
    assert_ne!(
        report["baseline_holdout_result_hash"],
        report["scenarios"][0]["holdout_result_hash"]
    );
    // Retaining the derived result must preserve BOTH upstream immutable jobs,
    // their pinned dataset, and the frozen train-selection leaf through GC.
    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    for expected in [
        artifact.as_str(),
        stress_artifact.as_str(),
        grid_artifact.as_str(),
        dataset.as_str(),
        original_grid["selection_artifact"].as_str().unwrap(),
        selection["selected"]["leaf_result"].as_str().unwrap(),
    ] {
        assert!(
            ancestors.contains(expected),
            "missing retained ancestor: {expected}"
        );
    }

    let before_reads = service.jobs.list(50, None).unwrap();
    let summary = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(summary["scenarios"].as_array().unwrap().len(), 2);
    assert!(!summary["baseline"].is_null());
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
    assert_eq!(first["total_rows"], 2);
    assert_eq!(first["rows"][0]["frozen_selected_variant_id"], selected);
    assert!(first["rows"][0].get("rank").is_none());
    let cursor = first["next_cursor"].as_str().unwrap();
    assert!(cursor.starts_with("r1."));
    let second = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(cursor.to_owned()),
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(second["returned_rows"], 1);
    assert_ne!(first["rows"][0], second["rows"][0]);
    assert!(second["next_cursor"].is_null());
    let export = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["quality"], "partial");
    assert_eq!(
        export["integrity"]["semantic_reexecution_scope"],
        "frozen_selected_graph_oos_cost_scenarios_only"
    );
    assert_eq!(
        export["integrity"]["full_original_grid_oos_semantic_reexecution_verified"],
        false
    );
    assert_eq!(export["trading_authority"], false);
    assert_eq!(service.jobs.list(50, None).unwrap(), before_reads);
    let replayed = service
        .research(serde_json::from_value(request).unwrap())
        .await
        .unwrap();
    assert_eq!(replayed["id"], job_id);
    assert_eq!(replayed["artifact"], artifact);
    assert!(transport.routes.lock().unwrap().is_empty());
    assert_eq!(
        service
            .artifacts
            .read_evidence_json::<Value>(&grid_artifact)
            .unwrap(),
        original_grid
    );
    assert_eq!(
        service
            .artifacts
            .read_evidence_json::<Value>(&stress_artifact)
            .unwrap(),
        original_stress
    );
    let original_job = service.jobs.get(&grid_job).unwrap();
    assert_eq!(
        original_job.artifact.as_deref(),
        Some(grid_artifact.as_str())
    );
    cleanup(directory, service).await;
}

#[tokio::test]
async fn oos_stress_refuses_bad_source_and_no_selected_variant_before_queueing() {
    for flat in [false, true] {
        let (directory, service, transport, dataset) = fixture(flat).await;
        let (_, (stress_job, stress_artifact)) = seed_stress(
            &service,
            &dataset,
            if flat {
                "oos_cost_stress_no_winner"
            } else {
                "oos_cost_stress_bad_source"
            },
        )
        .await;
        let catalog_before = service.jobs.list(50, None).unwrap();
        let source_id = if flat {
            stress_artifact.clone()
        } else {
            format!("sha256:{}", "a".repeat(64))
        };
        let request: ResearchRequest = serde_json::from_value(json!({
            "action":"graph_grid_oos_cost_stress",
            "idempotency_key":if flat { "oos_cost_stress_no_winner" } else { "oos_cost_stress_wrong_source" },
            "source":{"job_id":stress_job,"result_id":source_id}
        }))
        .unwrap();
        let error = service.research(request).await.unwrap_err();
        if flat {
            assert!(error.contains("NO_SELECTED_VARIANT"), "{error}");
        } else {
            assert!(error.contains("JOB_NOT_COMPLETED_OR_MISMATCH"), "{error}");
        }
        assert_eq!(service.jobs.list(50, None).unwrap(), catalog_before);
        assert!(transport.routes.lock().unwrap().is_empty());
        cleanup(directory, service).await;
    }
}
