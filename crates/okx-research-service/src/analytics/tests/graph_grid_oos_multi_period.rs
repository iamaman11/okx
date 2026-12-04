//! End-to-end source-only aggregation over separate chronological OOS clocks.
//! Every child is built through the public Research owner; no network market
//! read, OOS model search, trading authority, or synthetic window reset.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const BARS: u64 = 120;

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

fn source_request(action: &str, key: &str, start: u64, dataset: Option<&str>) -> Value {
    let mut request = json!({
        "action":action,"idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":start,"end_ms":start+BARS*TF,"graph_signal":graph(),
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
                    panic!("multi-period fixture job failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("multi-period fixture deadline");
    (job_id, artifact)
}

async fn cache_span(service: &AnalyticsService, start: u64) {
    let end = start + BARS * TF;
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: TF,
                start_ms: start,
                end_ms: end,
                closed_only: true,
                schema: 1,
            },
            || async {
                Ok((0..BARS)
                    .map(|i| {
                        // Identical relative closed-bar prices yield the same selected
                        // graph despite separate SHA-bound absolute time intervals.
                        let price =
                            100.0 + (i + 1) as f64 * 0.1 + (((i + 1) * 7) % 13) as f64 * 0.4;
                        replay::Bar {
                            time: start + i * TF,
                            open: price,
                            high: price + 1.0,
                            low: price - 1.0,
                            close: price + 0.1,
                            volume: 10.0,
                            funding_rate: None,
                        }
                    })
                    .collect())
            },
        )
        .await
        .unwrap();
}

struct SourceChain {
    dataset: String,
    grid: (String, String),
    stress: (String, String),
    oos: (String, String),
    temporal: (String, String),
}

async fn source_chain(service: &AnalyticsService, start: u64, name: &str) -> SourceChain {
    cache_span(service, start).await;
    let (_, seed) = complete(
        service,
        source_request("graph_backtest", &format!("{name}_seed"), start, None),
    )
    .await;
    let seed_root: Value = service.artifacts.read_evidence_json(&seed).unwrap();
    let dataset = seed_root["dataset_artifact"].as_str().unwrap().to_owned();
    let grid = complete(
        service,
        source_request("graph_grid", &format!("{name}_grid"), start, Some(&dataset)),
    )
    .await;
    let stress = complete(
        service,
        json!({
            "action":"graph_grid_cost_stress",
            "idempotency_key":format!("{name}_train_costs"),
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
            "idempotency_key":format!("{name}_oos_costs"),
            "source":{"job_id":stress.0,"result_id":stress.1}
        }),
    )
    .await;
    let temporal = complete(
        service,
        json!({
            "action":"graph_grid_oos_temporal_attribution",
            "idempotency_key":format!("{name}_temporal"),
            "source":{"job_id":oos.0,"result_id":oos.1}
        }),
    )
    .await;
    SourceChain {
        dataset,
        grid,
        stress,
        oos,
        temporal,
    }
}

fn reference(source: &SourceChain) -> Value {
    json!({"job_id":source.temporal.0,"result_id":source.temporal.1})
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
async fn separate_oos_periods_reconcile_sources_without_selection_or_network() {
    let transport = RecordedGet::new(vec![]);
    let (directory, service) = artifact_job_fixtures::service_with_source(transport.client());
    // Nonoverlapping FULL dataset ranges also ensure strictly disjoint OOS
    // holdouts; no three within-run windows masquerade as independent periods.
    let first = source_chain(&service, TF, "multi_early").await;
    let second = source_chain(&service, (BARS + 1) * TF, "multi_late").await;
    assert_ne!(first.dataset, second.dataset);
    let first_root: Value = service
        .artifacts
        .read_evidence_json(&first.temporal.1)
        .unwrap();
    let second_root: Value = service
        .artifacts
        .read_evidence_json(&second.temporal.1)
        .unwrap();
    assert_eq!(
        first_root["report"]["frozen_selected_graph_hash"],
        second_root["report"]["frozen_selected_graph_hash"]
    );
    assert_eq!(
        first_root["report"]["baseline_execution_hash"],
        second_root["report"]["baseline_execution_hash"]
    );
    let first_windows = first_root["report"]["windows"].as_array().unwrap();
    let second_windows = second_root["report"]["windows"].as_array().unwrap();
    assert!(
        first_windows.last().unwrap()["end_time_ms_exclusive"]
            .as_u64()
            .unwrap()
            <= second_windows.first().unwrap()["start_time_ms"]
                .as_u64()
                .unwrap()
    );

    let request = json!({
        "action":"graph_grid_oos_multi_period_robustness",
        "idempotency_key":"multi_oos_two_disjoint",
        // Deliberately reverse input order: the result must be chronological.
        "sources":[reference(&second),reference(&first)]
    });
    let (job_id, artifact) = complete(&service, request.clone()).await;
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    // Exact roundtrip through the authoritative native root; malformed
    // immutable evidence must fail before any projection or derived replay.
    let super::result::ResultBody::GraphGridOosMultiPeriodRobustness(typed) =
        super::result::read_result_document(&service.artifacts, &artifact).unwrap()
    else {
        panic!("typed GraphGridOosMultiPeriodRobustness root required");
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
    malformed["report"]["global_frozen_selection_verified"] = json!(true);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    let mut malformed = root.clone();
    malformed["report"]["unexpected"] = json!(true);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());

    assert_eq!(
        root["schema"],
        "okx.research.graph-grid-oos-multi-period/v1"
    );
    assert_eq!(root["kind"], "graph_grid_oos_multi_period_robustness");
    assert_eq!(root["trading_authority"], false);
    assert_eq!(root["statistical_significance_verified"], false);
    assert_eq!(root["oos_ranking_performed"], false);
    assert_eq!(root["selection_uses_holdout"], false);
    assert_eq!(root["report"]["statistical_significance_verified"], false);
    assert_eq!(root["report"]["oos_ranking_performed"], false);
    assert_eq!(root["report"]["selection_uses_holdout"], false);
    assert!(root["report"]["baseline_summary"].is_object());
    let periods = root["report"]["periods"].as_array().unwrap();
    assert_eq!(periods.len(), 2);
    assert_eq!(periods[0]["dataset_start_ms"], TF);
    assert_eq!(periods[0]["dataset_end_ms"], (BARS + 1) * TF);
    assert_eq!(periods[1]["dataset_start_ms"], (BARS + 1) * TF);
    assert_eq!(periods[1]["dataset_end_ms"], (2 * BARS + 1) * TF);
    assert_eq!(periods[0]["holdout_bar_count"], BARS * 3 / 10);
    assert_eq!(periods[1]["holdout_bar_count"], BARS * 3 / 10);
    assert!(
        periods[0]["oos_end_ms"].as_u64().unwrap() <= periods[1]["oos_start_ms"].as_u64().unwrap()
    );
    let summary = &root["report"]["baseline_summary"];
    let outcomes = ["positive_periods", "negative_periods", "flat_periods"];
    assert_eq!(
        outcomes
            .iter()
            .map(|key| summary[*key].as_u64().unwrap())
            .sum::<u64>(),
        2
    );
    for key in [
        "mean_return_percent",
        "median_return_percent",
        "min_return_percent",
        "max_return_percent",
    ] {
        assert!(
            summary[key].as_f64().unwrap().is_finite(),
            "missing finite {key}"
        );
    }
    let sources = root["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    for (actual, expected) in sources.iter().zip([&first, &second]) {
        assert_eq!(actual["job_id"], expected.temporal.0);
        assert_eq!(actual["result_artifact"], expected.temporal.1);
        assert_eq!(actual["dataset_artifact"], expected.dataset);
    }

    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    for source in [&first, &second] {
        for id in [
            &source.dataset,
            &source.grid.1,
            &source.stress.1,
            &source.oos.1,
            &source.temporal.1,
        ] {
            assert!(
                ancestors.contains(id),
                "missing retained source ancestor: {id}"
            );
        }
    }
    let catalog = service.jobs.list(50, None).unwrap();
    let summary = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(summary["view"], "summary");
    assert_eq!(summary["metadata"]["trading_authority"], false);
    assert_eq!(
        summary["baseline_summary"],
        root["report"]["baseline_summary"]
    );
    assert_eq!(summary["scenario_summaries"].as_array().unwrap().len(), 2);
    let first_page = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(first_page["returned_rows"], 1);
    assert_eq!(first_page["total_rows"], 2);
    let next = first_page["next_cursor"].as_str().unwrap();
    assert!(next.starts_with("r1."));
    let second_page = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(next.to_owned()),
            limit: 2,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(second_page["returned_rows"], 1);
    assert_eq!(second_page["total_rows"], 2);
    assert!(second_page["next_cursor"].is_null());
    let tampered = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(format!("{next}A")),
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
            limit: 2,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["view"], "export");
    assert_eq!(export["trading_authority"], false);
    assert_eq!(
        export["integrity"]["statistical_significance_verified"],
        false
    );
    assert_eq!(
        export["integrity"]["descriptive_aggregation_recomputed"],
        true
    );
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], false);
    assert_eq!(service.jobs.list(50, None).unwrap(), catalog);
    let retried = service
        .research(serde_json::from_value(request).unwrap())
        .await
        .unwrap();
    assert_eq!(retried["id"], job_id);
    assert_eq!(retried["artifact"], artifact);

    // A third valid SHA-bound source starts before the first holdout ends.
    // Its independent job identity cannot excuse overlapping OOS samples.
    let overlapping = source_chain(&service, 21 * TF, "multi_overlap").await;
    let overlapping_root: Value = service
        .artifacts
        .read_evidence_json(&overlapping.temporal.1)
        .unwrap();
    assert!(
        first_windows.last().unwrap()["end_time_ms_exclusive"]
            .as_u64()
            .unwrap()
            > overlapping_root["report"]["windows"][0]["start_time_ms"]
                .as_u64()
                .unwrap()
    );
    // Source-only failures must not create jobs, read price feeds, or rank OOS.
    let before = service.jobs.list(50, None).unwrap();
    for (suffix, sources) in [
        ("duplicate", json!([reference(&first), reference(&first)])),
        (
            "overlap",
            json!([reference(&first), reference(&overlapping)]),
        ),
        (
            "bad_sha",
            json!([reference(&first),{
                "job_id":second.temporal.0,
                "result_id":format!("sha256:{}","a".repeat(64))
            }]),
        ),
    ] {
        let invalid: ResearchRequest = serde_json::from_value(json!({
            "action":"graph_grid_oos_multi_period_robustness",
            "idempotency_key":format!("multi_oos_{suffix}"),
            "sources":sources
        }))
        .unwrap();
        let error = service.research(invalid).await.unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(service.jobs.list(50, None).unwrap(), before);
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    for (source, original) in [(&first, &first_root), (&second, &second_root)] {
        assert_eq!(
            service
                .artifacts
                .read_evidence_json::<Value>(&source.temporal.1)
                .unwrap(),
            *original
        );
    }
    cleanup(directory, service).await;
}
