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
        assert_eq!(manifest["schema"], "okx.research.graph-grid/v2");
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
    assert_eq!(manifest["schema"], "okx.research.graph-grid/v2");
    assert_eq!(manifest["dataset_artifact"], source);
    assert_eq!(manifest["variant_artifacts"].as_array().unwrap().len(), 100);
    assert!(manifest["row_pages"].as_array().is_some());
    let typed = super::result::read_graph_grid_manifest(&service.artifacts, &result_id).unwrap();
    let across = super::result::graph_grid_rows(&service.artifacts, &typed, 7, 3).unwrap();
    assert_eq!(
        across
            .iter()
            .map(|row| row.variant_id.as_str())
            .collect::<Vec<_>>(),
        vec!["v007", "v008", "v009"]
    );
    let tail = super::result::graph_grid_rows(&service.artifacts, &typed, 98, 2).unwrap();
    assert_eq!(tail[1].variant_id, "v099");
    for (offset, count) in [(0, 0), (99, 2), (usize::MAX, 1)] {
        assert_eq!(
            super::result::graph_grid_rows(&service.artifacts, &typed, offset, count).unwrap_err(),
            "RESULT_CURSOR_OUT_OF_RANGE"
        );
    }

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

fn decide_grid_variant(
    job_id: &str,
    leaf: &str,
    expected_decision_id: Option<&str>,
) -> ResearchRequest {
    serde_json::from_value(json!({
        "action":"record_decision",
        "job_id":job_id,
        "result_id":leaf,
        "expected_decision_id":expected_decision_id,
        "name":"Comparable graph candidate",
        "hypothesis":"Immutable SHA-pinned causal graph",
        "status":"accepted",
        "reason":"Predeclared candidate selected after comparable holdout evidence"
    }))
    .unwrap()
}

#[tokio::test]
async fn decision_pins_selected_variant_with_versioned_cas_and_retention() {
    let (root, service, transport, source) = pinned_source().await;
    let (job_id, result_id) = completed(&service, grid_request(&source, 2)).await;
    let manifest: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let leaves = manifest["variant_artifacts"].as_array().unwrap();
    let first = leaves[0].as_str().unwrap().to_string();
    let second = leaves[1].as_str().unwrap().to_string();

    // Neither the aggregate grid root nor an artifact from a foreign job is
    // a user-selected candidate. Refusals must not create decision metadata.
    assert!(
        service
            .research(decide_grid_variant(&job_id, &result_id, None))
            .await
            .is_err()
    );
    assert!(
        service
            .jobs
            .get(&job_id)
            .unwrap()
            .decision_artifact
            .is_none()
    );
    let mut foreign_grid = grid_request(&source, 3);
    foreign_grid["idempotency_key"] = json!("graph_decision_foreign_job");
    let (_, foreign_root) = completed(&service, foreign_grid).await;
    let foreign_manifest: Value = service.artifacts.read_evidence_json(&foreign_root).unwrap();
    let foreign_leaf = foreign_manifest["variant_artifacts"][0].as_str().unwrap();
    assert!(
        service
            .research(decide_grid_variant(&job_id, foreign_leaf, None))
            .await
            .is_err()
    );
    assert!(
        service
            .jobs
            .get(&job_id)
            .unwrap()
            .decision_artifact
            .is_none()
    );

    let first_decision = service
        .research(decide_grid_variant(&job_id, &first, None))
        .await
        .unwrap();
    let first_id = first_decision["decision_id"].as_str().unwrap().to_string();
    assert_eq!(
        first_decision["decision"]["schema"],
        "okx.research.decision/v2"
    );
    assert_eq!(first_decision["decision"]["result_artifact"], result_id);
    assert_eq!(
        first_decision["decision"]["graph_variant"]["leaf_result"],
        first
    );
    assert_eq!(
        first_decision["decision"]["graph_variant"]["variant_id"],
        "v000"
    );
    assert_eq!(
        first_decision["decision"]["graph_variant"]["selection_basis"],
        "manual_post_oos_annotation"
    );
    assert!(
        first_decision["decision"]["graph_variant"]["graph_hash"]
            .as_str()
            .is_some()
    );

    let same = service
        .research(decide_grid_variant(&job_id, &first, None))
        .await
        .unwrap();
    assert_eq!(same["decision_id"], first_id);
    assert_eq!(same["decision"]["revision"], 1);

    // The selected leaf is part of the immutable decision identity. Keeping
    // the prose identical must not silently alias a different candidate.
    let second_decision = service
        .research(decide_grid_variant(&job_id, &second, Some(&first_id)))
        .await
        .unwrap();
    let second_id = second_decision["decision_id"].as_str().unwrap().to_string();
    assert_ne!(first_id, second_id);
    assert_eq!(second_decision["decision"]["revision"], 2);
    assert_eq!(
        second_decision["decision"]["graph_variant"]["leaf_result"],
        second
    );
    assert_eq!(
        second_decision["decision"]["graph_variant"]["variant_id"],
        "v001"
    );
    assert!(
        service
            .research(decide_grid_variant(&job_id, &first, Some(&first_id)))
            .await
            .is_err()
    );

    let read = service
        .research(ResearchRequest::Decision {
            job_id: job_id.clone(),
            decision_id: None,
        })
        .await
        .unwrap();
    assert_eq!(read["decision_id"], second_id);
    assert_eq!(read["decision"]["graph_variant"]["leaf_result"], second);
    let previous = service
        .research(ResearchRequest::Decision {
            job_id: job_id.clone(),
            decision_id: Some(first_id),
        })
        .await
        .unwrap();
    assert_eq!(previous["decision"]["graph_variant"]["leaf_result"], first);

    assert!(service.jobs.get(&job_id).unwrap().pinned);
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    service.apply_retention(future).unwrap();
    assert!(service.artifacts.read_evidence(&result_id).is_ok());
    assert!(service.artifacts.read_evidence(&second).is_ok());
    assert!(
        service
            .research(ResearchRequest::Decision {
                job_id: job_id.clone(),
                decision_id: None,
            })
            .await
            .is_ok()
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    service.pin_job(&job_id, false).unwrap();
    service.apply_retention(future).unwrap();
    assert!(
        service
            .research(ResearchRequest::Decision {
                job_id,
                decision_id: None,
            })
            .await
            .is_err()
    );
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn comparison_accepts_two_variants_of_one_grid_but_rejects_a_foreign_leaf() {
    let (root, service, transport, source) = pinned_source().await;
    let (grid_job, grid_root) = completed(&service, grid_request(&source, 2)).await;
    let root_manifest: Value = service.artifacts.read_evidence_json(&grid_root).unwrap();
    let variants = root_manifest["variant_artifacts"].as_array().unwrap();
    let first = variants[0].as_str().unwrap().to_string();
    let second = variants[1].as_str().unwrap().to_string();
    assert_ne!(first, second);

    let before = service.jobs.snapshot().len();
    let result = service
        .research(compare(&grid_job, &first, &grid_job, &second))
        .await
        .unwrap();
    assert_eq!(result["schema"], "okx.research.graph-comparison/v1");
    assert_eq!(result["status"], "comparable");
    assert_eq!(result["results"].as_array().unwrap().len(), 2);
    assert_eq!(result["trading_authority"], false);
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());

    // A similar graph computed by a different job is not authorized as a
    // child of this grid merely because it shares data and economic rules.
    let mut other = grid_request(&source, 3);
    other["idempotency_key"] = json!("graph_compare_foreign_grid");
    let (_, other_root) = completed(&service, other).await;
    let other_manifest: Value = service.artifacts.read_evidence_json(&other_root).unwrap();
    let foreign = other_manifest["variant_artifacts"][0].as_str().unwrap();
    assert_ne!(foreign, first);
    assert_eq!(
        service
            .research(compare(&grid_job, &first, &grid_job, foreign))
            .await
            .unwrap_err(),
        "COMPARISON_RESULT_ID_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn forged_valid_sha_page_with_swapped_variant_reference_fails_closed() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let page_id = original["row_pages"][0].as_str().unwrap();
    let mut rows: Vec<Value> = service.artifacts.read_evidence_json(page_id).unwrap();
    // Re-publish a structurally valid page with a fresh, correct SHA identity,
    // but a row that points at another variant. A valid file hash is not a
    // substitute for the immutable root's row-to-result binding.
    rows[0]["result_id"] = original["variant_artifacts"][1].clone();
    let changed_page = service.artifacts.publish_evidence(&rows).unwrap().0;
    let mut forged_root = original;
    forged_root["row_pages"][0] = json!(changed_page);
    assert_eq!(
        super::result::graph_grid_row(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                .unwrap(),
            0
        )
        .unwrap_err(),
        "GRAPH_GRID_ROW_REFERENCE_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn graph_grid_root_rejects_foreign_schema_and_claims_before_projection() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    for (field, value) in [
        ("foreign_field", json!(1)),
        ("schema", json!("okx.research.graph-grid/v1")),
        ("trading_authority", json!(true)),
        ("total_rows", json!(99)),
    ] {
        let mut forged = original.clone();
        forged[field] = value;
        let id = service.artifacts.publish_evidence(&forged).unwrap().0;
        assert_eq!(
            super::result::read_result_document(&service.artifacts, &id)
                .err()
                .unwrap(),
            "GRAPH_GRID_MANIFEST_INVALID"
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn graph_grid_row_rejects_unknown_fields_and_false_semantic_claim() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let rows: Vec<Value> = service
        .artifacts
        .read_evidence_json(original["row_pages"][0].as_str().unwrap())
        .unwrap();
    for (field, value, reason) in [
        ("foreign_metric", json!(1), "ARTIFACT_CORRUPT"),
        (
            "semantic_reexecution_verified",
            json!(true),
            "GRAPH_GRID_ROW_REFERENCE_MISMATCH",
        ),
        ("proof", json!("verified"), "ARTIFACT_CORRUPT"),
    ] {
        let mut forged = rows.clone();
        forged[0][field] = value;
        let page = service.artifacts.publish_evidence(&forged).unwrap().0;
        let mut manifest = original.clone();
        manifest["row_pages"][0] = json!(page);
        assert_eq!(
            super::result::graph_grid_row(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(manifest.clone())
                    .unwrap(),
                0
            )
            .unwrap_err(),
            reason
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn typed_lineage_refuses_forged_row_identity_and_leaf_experiment() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let page_id = original["row_pages"][0].as_str().unwrap();
    let original_rows: Vec<Value> = service.artifacts.read_evidence_json(page_id).unwrap();

    let mut forged_rows = original_rows.clone();
    forged_rows[0]["variant_id"] = json!("v001");
    let changed_row_page = service.artifacts.publish_evidence(&forged_rows).unwrap().0;
    let mut forged_root = original.clone();
    forged_root["row_pages"][0] = json!(changed_row_page);
    assert_eq!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                .unwrap(),
            0,
        )
        .unwrap_err(),
        "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH"
    );

    // The file checksums are deliberately valid in this forged chain: only
    // typed experiment lineage can detect that a variant's replay is now
    // linked to a different parent input than the owning GraphGrid job.
    let leaf_id = original["variant_artifacts"][0].as_str().unwrap();
    let mut leaf: Value = service.artifacts.read_evidence_json(leaf_id).unwrap();
    let experiment_id = leaf["experiment_artifact"].as_str().unwrap();
    let mut experiment: Value = service.artifacts.read_evidence_json(experiment_id).unwrap();
    experiment["graph_grid_input"] = json!(source);
    let forged_experiment = service.artifacts.publish_evidence(&experiment).unwrap().0;
    leaf["experiment_artifact"] = json!(forged_experiment);
    let forged_leaf = service.artifacts.publish_evidence(&leaf).unwrap().0;
    let mut forged_rows = original_rows;
    forged_rows[0]["result_id"] = json!(forged_leaf);
    let forged_page = service.artifacts.publish_evidence(&forged_rows).unwrap().0;
    let mut forged_root = original;
    forged_root["row_pages"][0] = json!(forged_page);
    forged_root["variant_artifacts"][0] = json!(forged_leaf);
    assert_eq!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                .unwrap(),
            0,
        )
        .unwrap_err(),
        "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH"
    );

    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn grid_recipe_rejects_unknown_fields_and_unsupported_schema() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let recipe: Value = service
        .artifacts
        .read_evidence_json(original["experiment_artifact"].as_str().unwrap())
        .unwrap();
    for (field, value) in [
        ("unknown_business_field", json!(true)),
        ("schema", json!("okx.research.graph-grid-input/v999")),
        ("selection", json!("holdout_ranked")),
    ] {
        let mut forged = recipe.clone();
        forged[field] = value;
        let id = service.artifacts.publish_evidence(&forged).unwrap().0;
        let mut changed_root = original.clone();
        changed_root["experiment_artifact"] = json!(id);
        assert_eq!(
            super::graph_grid_lineage::verify_graph_grid_variant_lineage(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(
                    changed_root.clone()
                )
                .unwrap(),
                0,
            )
            .unwrap_err(),
            "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH"
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
}

#[tokio::test]
async fn archived_code_version_cannot_forge_a_non_70_30_oos_split() {
    let (root, service, transport, source) = pinned_source().await;
    let (_, result_id) = completed(&service, grid_request(&source, 2)).await;
    let original: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let valid = super::graph_grid_lineage::verify_graph_grid_variant_lineage(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(original.clone()).unwrap(),
        0,
    )
    .unwrap();
    let original_rows: Vec<Value> = service
        .artifacts
        .read_evidence_json(original["row_pages"][0].as_str().unwrap())
        .unwrap();
    let mut leaf = serde_json::to_value(valid.leaf).unwrap();
    let mut experiment: Value = service
        .artifacts
        .read_evidence_json(leaf["experiment_artifact"].as_str().unwrap())
        .unwrap();

    // Make an independently content-addressed archive-looking chain. Every
    // immutable reference and time range is rewritten consistently, but the
    // declared 70/30 split is forged to 160/240 instead of the required 168.
    // Merely changing code_version cannot manufacture a different policy.
    let forged_split = 160usize;
    let forged_split_ms = START + forged_split as u64 * TF;
    experiment["code_version"] = json!("legacy-replay-v0");
    experiment["graph_oos_policy"]["split_index"] = json!(forged_split);
    experiment["graph_oos_policy"]["test_score_start_index"] = json!(forged_split);
    let forged_policy = experiment["graph_oos_policy"].clone();
    let forged_experiment = service.artifacts.publish_evidence(&experiment).unwrap().0;

    leaf["code_version"] = json!("legacy-replay-v0");
    leaf["experiment_artifact"] = json!(forged_experiment);
    leaf["graph_oos"]["policy"] = forged_policy;
    leaf["graph_oos"]["train_range"]["end_ms"] = json!(forged_split_ms);
    leaf["graph_oos"]["holdout_range"]["start_ms"] = json!(forged_split_ms);
    let forged_leaf = service.artifacts.publish_evidence(&leaf).unwrap().0;

    let mut rows = original_rows;
    rows[0]["result_id"] = json!(forged_leaf);
    rows[0]["train"]["range"]["end_ms"] = json!(forged_split_ms);
    rows[0]["holdout"]["range"]["start_ms"] = json!(forged_split_ms);
    let forged_page = service.artifacts.publish_evidence(&rows).unwrap().0;
    let mut forged_root = original;
    forged_root["row_pages"][0] = json!(forged_page);
    forged_root["variant_artifacts"][0] = json!(forged_leaf);

    assert_eq!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                .unwrap(),
            0,
        )
        .unwrap_err(),
        "GRAPH_GRID_VARIANT_LINEAGE_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(root, service).await;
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
