//! Physical owner-loop fixture: one pinned grid, then an independent derived
//! stress job. Source fetching happens only in the seed backtest, not in any
//! cost scenario or result page. The original grid is never rewritten.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const START: u64 = TF;
const END: u64 = 121 * TF;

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

fn request(action: &str, key: &str, source: Option<&str>) -> Value {
    let mut data = json!({
        "action":action,"idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":START,"end_ms":END,
        "graph_signal":graph(),
        "costs":{"maker_fee_bps":8.5,"taker_fee_bps":1.25,
            "slippage_bps":2.5,"funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":7
    });
    if let Some(source) = source {
        data["input"] = json!({"kind":"pinned_dataset","artifact_id":source});
    }
    if action == "graph_grid" {
        data["variants"] = json!([
            {"id":"p2","overrides":[{"step_id":"avg",
                "parameter":{"kind":"period","value":2}}]},
            {"id":"p10","overrides":[{"step_id":"avg",
                "parameter":{"kind":"period","value":10}}]}
        ]);
    }
    data
}

async fn complete(service: &AnalyticsService, value: Value) -> (String, String) {
    let request: ResearchRequest = serde_json::from_value(value).unwrap();
    let job = service.research(request).await.unwrap();
    let id = job["id"].as_str().unwrap().to_owned();
    let artifact = complete_job(service, &id).await;
    (id, artifact)
}

async fn complete_job(service: &AnalyticsService, id: &str) -> String {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Interrupted | jobs::State::Cancelled => {
                    panic!("Research job failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("Research owner fixture deadline")
}

async fn fixture() -> (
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
                Ok((1..=120)
                    .map(|i| {
                        let price = 100.0 + i as f64 * 0.1 + ((i * 7) % 13) as f64 * 0.4;
                        replay::Bar {
                            time: i * TF,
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
    let (_, seed_id) = complete(
        &service,
        request("graph_backtest", "cost_stress_seed", None),
    )
    .await;
    let seed: Value = service.artifacts.read_evidence_json(&seed_id).unwrap();
    let dataset = seed["dataset_artifact"].as_str().unwrap().to_owned();
    assert!(transport.routes.lock().unwrap().is_empty());
    (directory, service, transport, dataset)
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
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) && attempt < 19 => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Err(e) => panic!("cleanup {}: {e}", directory.display()),
        }
    }
}

#[tokio::test]
async fn named_grid_preserves_train_ranking_and_reuses_cost_stress() {
    let (directory, service, transport, dataset) = fixture().await;
    let definitions: Vec<okx_research_protocol::named_graph::FunctionDefinition> =
        serde_json::from_value(json!([{
            "key":{"name":"above","revision":1},
            "arguments":[{"name":"price","unit":"price"},{"name":"average","unit":"price"}],
            "body":[{"type":"step","id":"compare","op":"greater_than_series",
                     "input":"price","other":"average"}],
            "output":"compare","output_unit":"boolean"
        }]))
        .unwrap();
    let snapshot_hash = okx_research::canonical_sha256(&definitions).unwrap();
    let recipe: named_graph::PinnedNamedGraphGridSpec = serde_json::from_value(json!({
        "template":{
            "dataset_artifact_id":dataset,
            "instrument":"BTC-USDT","timeframe_ms":TF,"start_ms":START,"end_ms":END,
            "graph":{
                "graph":{"nodes":[
                    {"type":"step","id":"avg","op":"rolling_mean","input":"close","period":2},
                    {"type":"call","id":"entry","function":{"name":"above","revision":1},
                     "arguments":["close","avg"]}
                ],"result_steps":["entry"]},
                "signal_step":"entry","target_if_true":1,"target_if_false":0,"missing":"hold"
            },
            "snapshot":{"definitions":definitions,"content_sha256":snapshot_hash},
            "costs":{"maker_fee_bps":8.5,"taker_fee_bps":1.25,"slippage_bps":2.5,
                     "observed_funding":false},
            "seed":7
        },
        "variants":[
            {"id":"p2","overrides":[{"step_id":"avg","parameter":{"kind":"period","value":2}}]},
            {"id":"p10","overrides":[{"step_id":"avg","parameter":{"kind":"period","value":10}}]}
        ]
    }))
    .unwrap();

    // Identical effective graphs with distinct IDs must still be rejected
    // by the single ordinary native GraphGrid preflight.
    let mut duplicate = recipe.clone();
    duplicate.variants[1].overrides = duplicate.variants[0].overrides.clone();
    assert!(
        named_graph::prepare_grid_job_input("named-duplicate-proof".into(), duplicate).is_err()
    );

    let job = service
        .research(ResearchRequest::NamedGraphGrid {
            idempotency_key: "named-cost-grid".into(),
            recipe: Box::new(recipe.clone()),
        })
        .await
        .unwrap();
    let job_id = job["id"].as_str().unwrap();
    let artifact = complete_job(&service, job_id).await;
    let completed = service.jobs.get(job_id).unwrap();
    assert_eq!(completed.progress, 100);
    let progress = completed.candidate_progress.clone().unwrap();
    assert_eq!(progress.phase, candidate_progress::Phase::Publishing);
    assert_eq!(progress.completed_candidates, 2);
    assert_eq!(progress.total_candidates, 2);
    assert_eq!(progress.completed_work_units, 7);
    assert_eq!(progress.total_work_units, 7);
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    result::require_grid_lineage(
        &service.artifacts,
        &completed,
        &serde_json::from_value(root.clone()).unwrap(),
    )
    .unwrap();
    let input_id = root["experiment_artifact"].as_str().unwrap();
    let mut input: Value = service.artifacts.read_evidence_json(input_id).unwrap();
    input.as_object_mut().unwrap().remove("named_grid_recipe");
    let mut forged = root.clone();
    forged["experiment_artifact"] = json!(service.artifacts.publish_evidence(&input).unwrap().0);
    assert_eq!(
        result::require_grid_lineage(
            &service.artifacts,
            &completed,
            &serde_json::from_value(forged.clone()).unwrap()
        )
        .unwrap_err(),
        "NAMED_HISTORICAL_LINEAGE_MISSING"
    );
    let selection = graph_grid_selection::verify_grid_train_selection(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(root.clone()).unwrap(),
    )
    .unwrap();
    assert!(selection.selected.is_some());
    let export = service
        .research(ResearchRequest::Result {
            job_id: job_id.into(),
            cursor: None,
            limit: 10,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(
        export["integrity"]["train_selection_semantic_reexecution_verified"],
        true
    );
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);

    // The exact same flat admission is produced by the authored named grid.
    // Change only holdout OHLCV and verify that the whole train selection
    // remains byte-identical while holdout result hashes change.
    let (ordinary, _) =
        named_graph::prepare_grid_job_input("named-cost-native-proof".into(), recipe).unwrap();
    let ResearchRequest::GraphGrid {
        graph_signal,
        variants,
        ..
    } = ordinary
    else {
        panic!("named recipe must route through the ordinary GraphGrid");
    };
    let pinned = pinned_dataset::load_pinned_dataset(
        &service.artifacts,
        &dataset,
        &pinned_dataset::PinnedExpected {
            instrument: "BTC-USDT",
            timeframe_ms: TF,
            start_ms: START,
            end_ms: END,
        },
    )
    .unwrap();
    let admission = okx_research::graph_grid::preflight_graph_grid(
        &graph_signal,
        &variants,
        pinned.bars.len() as u64,
    )
    .unwrap();
    let input: Value = service
        .artifacts
        .read_evidence_json(root["experiment_artifact"].as_str().unwrap())
        .unwrap();
    let execution: replay::ReplayExecution =
        serde_json::from_value(input["execution"].clone()).unwrap();
    let original =
        okx_research::graph_grid::run_graph_grid(&pinned.bars, &execution, &admission, &|| false)
            .unwrap();
    assert_eq!(
        original.selection.selected_variant_id.as_ref(),
        selection.selected.as_ref().map(|winner| &winner.variant_id)
    );
    let mut changed = pinned.bars.as_ref().clone();
    for bar in &mut changed[original.selection.split_index..] {
        bar.open *= 1.5;
        bar.high *= 1.5;
        bar.low *= 1.5;
        bar.close *= 1.5;
    }
    let altered =
        okx_research::graph_grid::run_graph_grid(&changed, &execution, &admission, &|| false)
            .unwrap();
    assert_eq!(json!(original.selection), json!(altered.selection));
    for (before, after) in original.candidates.iter().zip(altered.candidates.iter()) {
        assert_eq!(before.oos.train.hash, after.oos.train.hash);
        assert_ne!(before.oos.test.hash, after.oos.test.hash);
    }

    // Existing derived Research operations accept the same retained lineage.
    let (_, stress) = complete(
        &service,
        json!({
            "action":"graph_grid_cost_stress",
            "idempotency_key":"named-grid-cost-stress",
            "source":{"job_id":job_id,"result_id":artifact},
            "scenarios":[{"id":"fee_only","taker_fee_delta_bps":5,"slippage_delta_bps":0}]
        }),
    )
    .await;
    let result: Value = service.artifacts.read_evidence_json(&stress).unwrap();
    assert_eq!(result["source_grid_artifact"], artifact);
    assert_eq!(result["report"]["no_holdout_inputs_used"], true);
    assert_eq!(result["report"]["selection_uses_holdout"], false);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(directory, service).await;
}

#[tokio::test]
async fn cost_stress_is_shabound_train_only_and_paged_without_new_sources() {
    let (directory, service, transport, dataset) = fixture().await;
    let (grid_job, grid_root) = complete(
        &service,
        request("graph_grid", "cost_stress_grid", Some(dataset.as_str())),
    )
    .await;
    let original: Value = service.artifacts.read_evidence_json(&grid_root).unwrap();
    let stress = json!({
        "action":"graph_grid_cost_stress",
        "idempotency_key":"cost_stress_derived",
        "source":{"job_id":grid_job,"result_id":grid_root},
        "scenarios":[
            {"id":"fee_only","taker_fee_delta_bps":5,"slippage_delta_bps":0},
            {"id":"slip_only","taker_fee_delta_bps":0,"slippage_delta_bps":5}
        ]
    });
    let (job_id, artifact) = complete(&service, stress.clone()).await;
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(root["schema"], "okx.research.graph-grid-cost-stress/v1");
    assert_eq!(root["source_grid_artifact"], grid_root);
    assert_eq!(root["report"]["no_holdout_inputs_used"], true);
    assert_eq!(root["report"]["selection_uses_holdout"], false);
    assert_eq!(root["report"]["trading_authority"], false);
    assert_eq!(root["report"]["scenarios"].as_array().unwrap().len(), 2);
    assert_eq!(
        root["report"]["scenarios"][0]["effective_taker_fee_bps"],
        6.25
    );
    assert_eq!(
        root["report"]["scenarios"][1]["effective_slippage_bps"],
        7.5
    );
    assert_eq!(
        root["report"]["scenarios"][0]["ranked"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // The same contract publishes and reads this immutable report, with no
    // generic specialist JSON fallback. Preserve the exact public fields.
    let super::result::ResultBody::GraphGridCostStress(typed) =
        super::result::read_result_document(&service.artifacts, &artifact).unwrap()
    else {
        panic!("typed cost-stress root required");
    };
    assert_eq!(typed.validate().unwrap(), 4);
    assert_eq!(serde_json::to_value(&*typed).unwrap(), root);

    // Check admission of an actual published leaf, including the distinct
    // immutable wrapper identity. A synthetic kind-only manifest is invalid.
    let wrapper = service
        .artifacts
        .publish_evidence(&json!({
            "kind": "research_wrapper",
            "result_artifact": artifact,
        }))
        .unwrap()
        .0;
    let (wrapped_job, _, _) = service
        .jobs
        .enqueue("cost-stress-prepared-wrapper".into(), "c".repeat(64))
        .unwrap();
    service
        .jobs
        .update(
            &wrapped_job.id,
            jobs::State::Completed,
            Some(wrapper.clone()),
            None,
        )
        .unwrap();
    let prepared = service
        .prepare_result(&wrapped_job.id, ResearchResultView::Export, None)
        .unwrap();
    assert_eq!(
        prepared.kind(),
        super::result::ResultKind::GraphGridCostStress
    );
    assert_eq!(prepared.export_mib, 256);
    assert_eq!(prepared.root_id, wrapper);
    assert_eq!(prepared.leaf_id, artifact);
    service.validate_prepared_job(&prepared).unwrap();

    for (field, replacement) in [
        ("trading_authority", json!(true)),
        ("schema", json!("future")),
        ("selection_artifact", json!("not-a-sha")),
        ("input_scenarios", json!([])),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = root.clone();
        malformed[field] = replacement;
        let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
        assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    }
    for (field, replacement) in [
        ("selection_uses_holdout", json!(true)),
        ("evidence_scope", json!("holdout_rank")),
        ("split_index", json!("80")),
        ("result_hash", json!("bad")),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = root.clone();
        malformed["report"][field] = replacement;
        let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
        assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    }
    let mut malformed = root.clone();
    let duplicate = malformed["report"]["scenarios"][0]["ranked"][0].clone();
    malformed["report"]["scenarios"][0]["ranked"][1] = duplicate;
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());

    let page = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_eq!(page["returned_rows"], 1);
    let cursor = page["next_cursor"].as_str().unwrap().to_owned();
    assert!(cursor.starts_with("r1."));
    let second = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(cursor),
            limit: 1,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap();
    assert_ne!(page["rows"][0], second["rows"][0]);
    let summary = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(summary["scenarios"].as_array().unwrap().len(), 2);
    let export = service
        .research(ResearchRequest::Result {
            job_id,
            cursor: None,
            limit: 1,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    assert_eq!(export["trading_authority"], false);
    assert!(transport.routes.lock().unwrap().is_empty());
    let unchanged: Value = service.artifacts.read_evidence_json(&grid_root).unwrap();
    assert_eq!(unchanged, original);
    cleanup(directory, service).await;
}

#[tokio::test]
async fn cost_stress_refuses_mismatched_source_before_creating_job() {
    let (directory, service, transport, dataset) = fixture().await;
    let (job_id, artifact) = complete(
        &service,
        request("graph_grid", "cost_stress_negative_grid", Some(&dataset)),
    )
    .await;
    let bad = json!({
        "action":"graph_grid_cost_stress",
        "idempotency_key":"cost_stress_bad_root",
        "source":{"job_id":job_id,"result_id":format!("sha256:{}", "a".repeat(64))},
        "scenarios":[{"id":"fee","taker_fee_delta_bps":2,"slippage_delta_bps":0}]
    });
    let decoded: ResearchRequest = serde_json::from_value(bad).unwrap();
    let catalog_before = service.jobs.list(50, None).unwrap();
    assert_eq!(
        service.research(decoded).await.unwrap_err(),
        "GRAPH_GRID_COST_STRESS_JOB_NOT_COMPLETED_OR_MISMATCH"
    );
    assert_eq!(service.jobs.list(50, None).unwrap(), catalog_before);
    let zero = json!({
        "action":"graph_grid_cost_stress","idempotency_key":"cost_stress_zero",
        "source":{"job_id":job_id,"result_id":artifact},
        "scenarios":[{"id":"zero","taker_fee_delta_bps":0,"slippage_delta_bps":0}]
    });
    let request: ResearchRequest = serde_json::from_value(zero).unwrap();
    assert!(request.validate_graph_grid_cost_stress().is_err());
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(directory, service).await;
}
