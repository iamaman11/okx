//! Adversarial acceptance for a separately content-addressed, train-only
//! GraphGrid selection report. A valid SHA does not by itself prove that the
//! report describes the owning grid or that the winner was selected causally.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const START: u64 = TF;
const END: u64 = 241 * TF;

fn signal() -> Value {
    json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"ema","op":"ema_series","input":"close","period":2},
            {"id":"entry","op":"greater_than_series","input":"close","other":"ema"}
        ],"result_steps":["entry"]},
        "signal_step":"entry","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    })
}

fn variants() -> Vec<Value> {
    [2, 20]
        .into_iter()
        .enumerate()
        .map(|(index, period)| {
            json!({"id":format!("variant_{index}"),"overrides":[{
                "step_id":"ema","parameter":{"kind":"period","value":period}
            }]})
        })
        .collect()
}

fn backtest(source: Option<&str>, key: &str) -> Value {
    let mut value = json!({
        "action":"graph_backtest","idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":START,"end_ms":END,"graph_signal":signal(),
        "costs":{"maker_fee_bps":8,"taker_fee_bps":10,
                 "slippage_bps":5,"funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":7
    });
    if let Some(source) = source {
        value["input"] = json!({"kind":"pinned_dataset","artifact_id":source});
    }
    value
}

fn grid(source: &str, key: &str, reverse: bool) -> ResearchRequest {
    let mut request = backtest(Some(source), key);
    request["action"] = json!("graph_grid");
    let mut declared = variants();
    if reverse {
        declared.reverse();
    }
    request["variants"] = json!(declared);
    serde_json::from_value(request).unwrap()
}

fn wide_grid(source: &str, key: &str) -> ResearchRequest {
    let mut request = backtest(Some(source), key);
    request["action"] = json!("graph_grid");
    request["variants"] = json!(
        (2..=101)
            .enumerate()
            .map(|(index, period)| json!({
                "id":format!("variant_{index}"),"overrides":[{
                    "step_id":"ema","parameter":{"kind":"period","value":period}
                }]
            }))
            .collect::<Vec<_>>()
    );
    serde_json::from_value(request).unwrap()
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Interrupted | jobs::State::Cancelled => {
                    panic!("selection fixture failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("selection fixture timed out");
    (id, artifact)
}

async fn source_fixture(
    change_holdout: bool,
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
                Ok((1..=240)
                    .map(|i| {
                        let original = 100.0 + i as f64 * 0.07 + (i % 11) as f64 * 0.3;
                        // Exactly the final 30% changes. The same source
                        // prefix must produce the same train-only scores.
                        let price = original
                            + if change_holdout && i > 168 {
                                20.0 + (i % 3) as f64
                            } else {
                                0.0
                            };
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
            },
        )
        .await
        .unwrap();

    let (_, backtest_root) = completed(
        &service,
        serde_json::from_value(backtest(None, "graph_selection_pinned_source")).unwrap(),
    )
    .await;
    let backtest: Value = service
        .artifacts
        .read_evidence_json(&backtest_root)
        .unwrap();
    let source = backtest["dataset_artifact"].as_str().unwrap().to_owned();
    assert!(transport.routes.lock().unwrap().is_empty());
    (directory, service, transport, source)
}

async fn cleanup_fixture(directory: std::path::PathBuf, service: AnalyticsService) {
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
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(error) => panic!("could not clean fixture {}: {error}", directory.display()),
        }
    }
}

fn report(service: &AnalyticsService, root: &Value) -> (String, Value) {
    let id = root["selection_artifact"].as_str().unwrap().to_owned();
    let value = service.artifacts.read_evidence_json(&id).unwrap();
    (id, value)
}

async fn variant_page(
    service: &AnalyticsService,
    job_id: &str,
    cursor: Option<String>,
    limit: u16,
) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: job_id.to_owned(),
            cursor,
            limit,
            view: ResearchResultView::Variants,
        })
        .await
        .unwrap()
}

fn assert_close(actual: &Value, expected: f64, label: &str) {
    let actual = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{label} must be f64"));
    let tolerance = 1e-10_f64.max(expected.abs() * 1e-12);
    assert!(
        actual.is_finite() && (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, observed {actual}"
    );
}

/// These are diagnostic descriptions of SHA-pinned recorded summaries, not
/// proof of significance, historical availability or trading authorization.
fn assert_oos_comparison(row: &Value, selection: &Value) {
    let comparison = &row["oos_comparison"];
    assert_eq!(
        comparison["schema"],
        "okx.research.graph-grid-oos-comparison/v1"
    );
    assert_eq!(comparison["basis"], "common_selection_train_vs_holdout");
    assert_eq!(comparison["evidence_scope"], "sha_bound_recorded_summary");
    for field in [
        "selection_uses_holdout",
        "semantic_reexecution_verified",
        "statistical_significance_verified",
        "historical_publication_verified",
        "trading_authority",
    ] {
        assert_eq!(comparison[field], false, "unproven claim {field}");
    }
    let candidate = selection["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["variant_id"] == row["variant_id"])
        .expect("every row must have one common train candidate");
    let scored_train = selection["common_train"]["split_index"].as_u64().unwrap()
        - selection["common_train"]["start_index"].as_u64().unwrap();
    let scored_holdout = row["holdout"]["range"]["end_ms"]
        .as_u64()
        .unwrap()
        .checked_sub(row["holdout"]["range"]["start_ms"].as_u64().unwrap())
        .unwrap()
        / TF;
    assert!(scored_train > 0 && scored_holdout > 0);
    assert_eq!(comparison["common_train_scored_bars"], scored_train);
    assert_eq!(comparison["holdout_scored_bars"], scored_holdout);
    assert_eq!(comparison["train_rank"], candidate["rank"]);
    assert_eq!(comparison["train_eligible"], candidate["eligible"]);

    let train_sharpe = candidate["sharpe"].as_f64().unwrap();
    let holdout_sharpe = row["holdout"]["summary"]["sharpe"].as_f64().unwrap();
    assert_close(&comparison["train_sharpe"], train_sharpe, "train_sharpe");
    assert_close(
        &comparison["holdout_sharpe"],
        holdout_sharpe,
        "holdout_sharpe",
    );
    assert_close(
        &comparison["sharpe_delta_holdout_minus_train"],
        holdout_sharpe - train_sharpe,
        "holdout_minus_train_sharpe",
    );
    assert_close(
        &comparison["train_trades_per_1000_bars"],
        candidate["trades"].as_f64().unwrap() * 1000.0 / scored_train as f64,
        "train_trades_per_1000_bars",
    );
    assert_close(
        &comparison["holdout_trades_per_1000_bars"],
        row["holdout"]["summary"]["trades"].as_f64().unwrap() * 1000.0 / scored_holdout as f64,
        "holdout_trades_per_1000_bars",
    );
    assert_close(
        &comparison["train_turnover_per_bar"],
        candidate["turnover"].as_f64().unwrap() / scored_train as f64,
        "train_turnover_per_bar",
    );
    assert_close(
        &comparison["holdout_turnover_per_bar"],
        row["holdout"]["summary"]["turnover"].as_f64().unwrap() / scored_holdout as f64,
        "holdout_turnover_per_bar",
    );
    assert_close(
        &comparison["holdout_max_drawdown"],
        row["holdout"]["summary"]["max_drawdown"].as_f64().unwrap(),
        "holdout_max_drawdown",
    );
}

/// Re-publish a self-consistent SHA-valid identity chain after editing one
/// leaf. All immutable references and the separate selection envelope remain
/// bound; the deep proof must detect false economic content, not a bad digest.
fn rebind_leaf(
    service: &AnalyticsService,
    original_root: &Value,
    index: usize,
    leaf: &Value,
) -> Value {
    let mut root = original_root.clone();
    let old_leaf = root["variant_artifacts"][index]
        .as_str()
        .unwrap()
        .to_owned();
    let new_leaf = service.artifacts.publish_evidence(leaf).unwrap().0;
    root["variant_artifacts"][index] = json!(new_leaf);

    let page_index = index / 8;
    let page_id = root["row_pages"][page_index].as_str().unwrap();
    let mut rows: Vec<Value> = service.artifacts.read_evidence_json(page_id).unwrap();
    rows[index % 8]["result_id"] = json!(new_leaf);
    rows[index % 8]["holdout"]["summary"] = leaf["summary"].clone();
    rows[index % 8]["train"]["summary"] = leaf["graph_oos"]["train"]["summary"].clone();
    let new_page = service.artifacts.publish_evidence(&rows).unwrap().0;
    root["row_pages"][page_index] = json!(new_page);

    let (_, mut selection) = report(service, original_root);
    selection["variant_artifacts"][index] = json!(new_leaf);
    selection["row_pages"][page_index] = json!(new_page);
    for candidate in selection["candidates"].as_array_mut().unwrap() {
        if candidate["leaf_result"].as_str() == Some(old_leaf.as_str()) {
            candidate["leaf_result"] = json!(new_leaf);
        }
    }
    if selection["selected"]["leaf_result"].as_str() == Some(old_leaf.as_str()) {
        selection["selected"]["leaf_result"] = json!(new_leaf);
    }
    root["selection_artifact"] = json!(service.artifacts.publish_evidence(&selection).unwrap().0);
    root
}

#[tokio::test]
async fn immutable_report_binds_common_train_scores_and_order_independent_choice() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (first_job, first_id) =
        completed(&service, grid(&source, "graph_selection_order_a", false)).await;
    let (_, reverse_id) = completed(&service, grid(&source, "graph_selection_order_b", true)).await;
    let first: Value = service.artifacts.read_evidence_json(&first_id).unwrap();
    let reverse: Value = service.artifacts.read_evidence_json(&reverse_id).unwrap();
    assert_eq!(first["schema"], "okx.research.graph-grid/v2");
    let (first_report_id, first_report) = report(&service, &first);
    let (_, reverse_report) = report(&service, &reverse);
    assert_eq!(
        first_report["schema"],
        "okx.research.graph-grid-train-selection/v1"
    );
    assert_eq!(first_report["trading_authority"], false);
    assert_eq!(first_report["no_holdout_inputs_used"], true);
    assert_eq!(first_report["semantic_reexecution_verified"], false);
    assert_eq!(first_report["dataset_hash"], first["dataset_hash"]);
    assert_eq!(
        first_report["grid_input_artifact"],
        first["experiment_artifact"]
    );
    assert_eq!(first_report["row_pages"], first["row_pages"]);
    assert_eq!(
        first_report["variant_artifacts"],
        first["variant_artifacts"]
    );
    assert_eq!(first_report["total_rows"], 2);
    assert_eq!(first_report["common_train"]["split_index"], 168);
    assert_eq!(first_report["common_train"]["start_index"], 20);
    assert_eq!(
        first_report["common_train"]["score_policy"],
        "sharpe_desc_turnover_asc_variant_id_asc"
    );
    assert_eq!(
        first_report["selected"]["variant_id"],
        reverse_report["selected"]["variant_id"]
    );
    assert!(first_report["selected"]["leaf_result"].as_str().is_some());
    assert_eq!(first_report["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(
        serde_json::to_value(
            super::graph_grid_selection::verify_grid_train_selection(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(first.clone())
                    .unwrap()
            )
            .unwrap()
        )
        .unwrap(),
        first_report
    );
    assert!(matches!(
        super::graph_grid_selection::verify_grid_train_selection_semantics(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(first.clone()).unwrap(),
        )
        .unwrap(),
        super::graph_grid_selection::TrainSelectionSemanticProof::Verified
    ));
    let export = service
        .research(ResearchRequest::Result {
            job_id: first_job.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(
        export["integrity"]["train_selection_lineage_verified"],
        true
    );
    assert_eq!(
        export["integrity"]["train_selection_semantic_reexecution_verified"],
        true
    );
    assert_eq!(
        export["integrity"]["train_selection_semantic_reexecution_reason_code"],
        Value::Null
    );
    // The export now independently verifies all published variant ledgers,
    // not just the train-only choice. Historical publication is still unproven.
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["reason_code"], Value::Null);
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    assert_eq!(export["trading_authority"], false);
    assert_eq!(export["side_effects"], "none");
    let jobs_before_read = service.jobs.snapshot().len();
    let variants = variant_page(&service, &first_job, None, 8).await;
    assert_eq!(variants["total_rows"], 2);
    assert_eq!(variants["returned_rows"], 2);
    assert!(variants["next_cursor"].is_null());
    assert_eq!(variants["metadata"]["trading_authority"], false);
    for row in variants["rows"].as_array().unwrap() {
        assert_oos_comparison(row, &first_report);
    }
    let summary = service
        .research(ResearchRequest::Result {
            job_id: first_job.clone(),
            cursor: None,
            limit: 8,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    for row in summary["rows"].as_array().unwrap() {
        assert!(row.get("oos_comparison").is_none());
    }
    let stored_rows: Vec<Value> = service
        .artifacts
        .read_evidence_json(first["row_pages"][0].as_str().unwrap())
        .unwrap();
    assert!(
        stored_rows
            .iter()
            .all(|row| row.get("oos_comparison").is_none())
    );
    let repeat = service
        .research(ResearchRequest::Result {
            job_id: first_job.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(repeat, export, "immutable read changed its own evidence");
    assert_eq!(variant_page(&service, &first_job, None, 8).await, variants);
    assert_eq!(service.jobs.snapshot().len(), jobs_before_read);
    assert_eq!(
        service
            .artifacts
            .read_evidence_json::<Value>(&first_report_id)
            .unwrap(),
        first_report
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn holdout_mutations_cannot_change_train_fingerprint_scores_or_winner() {
    let (a_dir, a_service, a_transport, a_source) = source_fixture(false).await;
    let (a_job, a_id) = completed(
        &a_service,
        grid(&a_source, "graph_selection_unchanged", false),
    )
    .await;
    let a_root: Value = a_service.artifacts.read_evidence_json(&a_id).unwrap();
    let (_, a_report) = report(&a_service, &a_root);

    let (b_dir, b_service, b_transport, b_source) = source_fixture(true).await;
    let (b_job, b_id) = completed(
        &b_service,
        grid(&b_source, "graph_selection_changed", false),
    )
    .await;
    let b_root: Value = b_service.artifacts.read_evidence_json(&b_id).unwrap();
    let (_, b_report) = report(&b_service, &b_root);
    assert_ne!(a_root["dataset_hash"], b_root["dataset_hash"]);
    assert_eq!(
        a_report["selected"]["variant_id"],
        b_report["selected"]["variant_id"]
    );
    assert_eq!(
        a_report["common_train"]["train_dataset_hash"],
        b_report["common_train"]["train_dataset_hash"]
    );
    assert!(matches!(
        super::graph_grid_selection::verify_grid_train_selection_semantics(
            &a_service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(a_root.clone()).unwrap(),
        )
        .unwrap(),
        super::graph_grid_selection::TrainSelectionSemanticProof::Verified
    ));
    assert!(matches!(
        super::graph_grid_selection::verify_grid_train_selection_semantics(
            &b_service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(b_root.clone()).unwrap(),
        )
        .unwrap(),
        super::graph_grid_selection::TrainSelectionSemanticProof::Verified
    ));
    for (service, root) in [(&a_service, &a_root), (&b_service, &b_root)] {
        assert!(matches!(
            super::graph_grid_deep_proof::verify_grid_semantics(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(root.clone())
                    .unwrap(),
                super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
            )
            .unwrap(),
            super::graph_grid_deep_proof::GridSemanticProof::Verified { .. }
        ));
    }
    for (a, b) in a_report["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .zip(b_report["candidates"].as_array().unwrap())
    {
        assert_eq!(a["variant_id"], b["variant_id"]);
        for field in [
            "sharpe",
            "turnover",
            "trades",
            "train_result_hash",
            "eligible",
            "rank",
        ] {
            assert_eq!(a[field], b[field], "holdout influenced train field {field}");
        }
    }
    let a_page = variant_page(&a_service, &a_job, None, 8).await;
    let b_page = variant_page(&b_service, &b_job, None, 8).await;
    let a_rows = a_page["rows"].as_array().unwrap();
    let b_rows = b_page["rows"].as_array().unwrap();
    assert_eq!(a_rows.len(), 2);
    assert_eq!(b_rows.len(), 2);
    let mut changed_oos_comparison = false;
    for a_row in a_rows {
        let b_row = b_rows
            .iter()
            .find(|row| row["variant_id"] == a_row["variant_id"])
            .unwrap();
        assert_oos_comparison(a_row, &a_report);
        assert_oos_comparison(b_row, &b_report);
        let a_comparison = &a_row["oos_comparison"];
        let b_comparison = &b_row["oos_comparison"];
        for train_field in [
            "common_train_scored_bars",
            "train_sharpe",
            "train_rank",
            "train_eligible",
            "train_trades_per_1000_bars",
            "train_turnover_per_bar",
        ] {
            assert_eq!(
                a_comparison[train_field], b_comparison[train_field],
                "OOS contaminated the training diagnostic {train_field}"
            );
        }
        changed_oos_comparison |= a_comparison["holdout_sharpe"] != b_comparison["holdout_sharpe"]
            || a_comparison["holdout_turnover_per_bar"] != b_comparison["holdout_turnover_per_bar"]
            || a_comparison["holdout_max_drawdown"] != b_comparison["holdout_max_drawdown"];
    }
    assert!(
        changed_oos_comparison,
        "changed only OOS prices but recorded OOS diagnostics did not change"
    );
    assert!(a_transport.routes.lock().unwrap().is_empty());
    assert!(b_transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(a_dir, a_service).await;
    cleanup_fixture(b_dir, b_service).await;
}

#[tokio::test]
async fn flat_graph_grid_describes_zero_trade_oos_without_inventing_selection_or_significance() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let mut request = backtest(Some(&source), "graph_grid_zero_trade_oos_comparison");
    request["action"] = json!("graph_grid");
    request["variants"] = json!(variants());
    request["graph_signal"]["target_if_true"] = json!(0);
    request["graph_signal"]["target_if_false"] = json!(0);
    let (job_id, root_id) = completed(&service, serde_json::from_value(request).unwrap()).await;
    let root: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    let (_, selection) = report(&service, &root);
    assert_eq!(
        selection["no_selection_reason"],
        "NO_ELIGIBLE_EXECUTED_TRADES"
    );
    assert!(selection["selected"].is_null());

    let before_reads = service.jobs.snapshot().len();
    let page = variant_page(&service, &job_id, None, 8).await;
    assert_eq!(page["total_rows"], 2);
    for row in page["rows"].as_array().unwrap() {
        assert_oos_comparison(row, &selection);
        let comparison = &row["oos_comparison"];
        assert_eq!(comparison["train_eligible"], false);
        assert!(comparison["train_rank"].is_null());
        assert_close(
            &comparison["train_trades_per_1000_bars"],
            0.0,
            "flat train trades",
        );
        assert_close(
            &comparison["holdout_trades_per_1000_bars"],
            0.0,
            "flat holdout trades",
        );
        assert_eq!(comparison["statistical_significance_verified"], false);
        assert_eq!(row["holdout"]["summary"]["trades"], 0);
    }
    assert_eq!(variant_page(&service, &job_id, None, 8).await, page);
    assert_eq!(service.jobs.snapshot().len(), before_reads);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn sha_valid_forged_selection_report_fails_semantic_root_binding() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (_, root_id) = completed(&service, grid(&source, "graph_selection_forgery", false)).await;
    let original: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    let (_, mut changed) = report(&service, &original);
    // Rehashing the whole report still cannot bind candidate A to B's leaf.
    // Economic score values themselves remain *structural*, not independently
    // reexecuted semantic evidence, as the explicit quality flag says.
    changed["candidates"][0]["leaf_result"] = changed["candidates"][1]["leaf_result"].clone();
    let forged_report_id = service.artifacts.publish_evidence(&changed).unwrap().0;
    let mut forged_root = original.clone();
    forged_root["selection_artifact"] = json!(forged_report_id);
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                .unwrap()
        )
        .unwrap_err(),
        "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
    );
    // Even a correctly linked report must refuse a smuggled holdout metric:
    // the selection contract is an allowlisted train-only evidence envelope.
    let (_, mut contaminated) = report(&service, &original);
    contaminated["holdout_sharpe"] = json!(999.0);
    let contaminated_id = service.artifacts.publish_evidence(&contaminated).unwrap().0;
    let mut contaminated_root = original.clone();
    contaminated_root["selection_artifact"] = json!(contaminated_id);
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(
                contaminated_root.clone()
            )
            .unwrap(),
        )
        .unwrap_err(),
        "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
    );
    for field in ["common_train", "candidates"] {
        let (_, mut contaminated) = report(&service, &original);
        if field == "common_train" {
            contaminated[field]["holdout_sharpe"] = json!(999.0);
        } else {
            contaminated[field][0]["holdout_sharpe"] = json!(999.0);
        }
        let id = service.artifacts.publish_evidence(&contaminated).unwrap().0;
        let mut changed_root = original.clone();
        changed_root["selection_artifact"] = json!(id);
        assert_eq!(
            super::graph_grid_selection::verify_grid_train_selection(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(
                    changed_root.clone()
                )
                .unwrap(),
            )
            .unwrap_err(),
            "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
        );
    }
    let (_, mut missing_rank) = report(&service, &original);
    missing_rank["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("rank");
    let id = service.artifacts.publish_evidence(&missing_rank).unwrap().0;
    let mut changed_root = original.clone();
    changed_root["selection_artifact"] = json!(id);
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(changed_root.clone())
                .unwrap()
        )
        .unwrap_err(),
        "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
    );
    // A self-consistent timestamp rewrite cannot move the common score
    // horizon away from the actual maximum typed graph warmup.
    let (_, mut shifted) = report(&service, &original);
    shifted["common_train"]["start_index"] = json!(21);
    shifted["common_train"]["start_ms"] = json!(START + 21 * TF);
    let shifted_id = service.artifacts.publish_evidence(&shifted).unwrap().0;
    let mut shifted_root = original.clone();
    shifted_root["selection_artifact"] = json!(shifted_id);
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(shifted_root.clone())
                .unwrap()
        )
        .unwrap_err(),
        "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
    );
    // Candidate identity is unique within a grid even when duplicated JSON
    // is hashed and published under a legitimate SHA reference.
    let (_, mut duplicated) = report(&service, &original);
    duplicated["candidates"][1] = duplicated["candidates"][0].clone();
    let duplicated_id = service.artifacts.publish_evidence(&duplicated).unwrap().0;
    let mut duplicated_root = original;
    duplicated_root["selection_artifact"] = json!(duplicated_id);
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(duplicated_root.clone())
                .unwrap(),
        )
        .unwrap_err(),
        "GRAPH_GRID_TRAIN_SELECTION_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn independently_replayed_train_scores_reject_sha_valid_self_consistent_forgeries() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (_, root_id) = completed(
        &service,
        grid(&source, "graph_selection_semantic_forgery", false),
    )
    .await;
    let root: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    let (_, original) = report(&service, &root);
    assert!(original["selected"].is_object());

    // None of these modifications breaks the SHA itself: the attacker
    // republishes a syntactically valid, content-addressed report and updates
    // its sole root reference. The ranking and selected leaf remain coherent.
    // Checking only order, counts, warmups and the DAG edges would accept them.
    for field in [
        "sharpe",
        "turnover",
        "trades",
        "train_result_hash",
        "train_dataset_hash",
    ] {
        let mut forged = original.clone();
        match field {
            "sharpe" => {
                let value = forged["candidates"][0]["sharpe"].as_f64().unwrap();
                forged["candidates"][0]["sharpe"] = json!(value + 1000.0);
            }
            "turnover" => {
                let last = forged["candidates"].as_array().unwrap().len() - 1;
                let value = forged["candidates"][last]["turnover"].as_f64().unwrap();
                forged["candidates"][last]["turnover"] = json!(value + 1000.0);
            }
            "trades" => {
                let value = forged["candidates"][0]["trades"].as_u64().unwrap();
                forged["candidates"][0]["trades"] = json!(value + 1);
            }
            "train_result_hash" => {
                forged["candidates"][0]["train_result_hash"] =
                    json!(format!("sha256:{}", "0".repeat(64)));
            }
            "train_dataset_hash" => {
                forged["common_train"]["train_dataset_hash"] =
                    json!(format!("sha256:{}", "f".repeat(64)));
            }
            _ => unreachable!(),
        }
        assert_ne!(forged, original, "fixture did not change {field}");
        let forged_id = service.artifacts.publish_evidence(&forged).unwrap().0;
        let mut forged_root = root.clone();
        forged_root["selection_artifact"] = json!(forged_id);
        assert!(
            super::graph_grid_selection::verify_grid_train_selection_semantics(
                &service.artifacts,
                &serde_json::from_value::<super::contracts::GraphGridManifest>(forged_root.clone())
                    .unwrap(),
            )
            .is_err(),
            "independent train replay accepted modified {field}"
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn deep_grid_proof_rejects_sha_valid_holdout_metrics_with_intact_train_winner() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (_, id) = completed(&service, grid(&source, "deep_grid_holdout_forgery", false)).await;
    let original: Value = service.artifacts.read_evidence_json(&id).unwrap();
    let leaf_id = original["variant_artifacts"][0].as_str().unwrap();
    let mut leaf: Value = service.artifacts.read_evidence_json(leaf_id).unwrap();
    let old = leaf["summary"]["sharpe"].as_f64().unwrap();
    leaf["summary"]["sharpe"] = json!(old + 123.0);
    leaf["graph_oos"]["holdout"]["summary"] = leaf["summary"].clone();
    let forged = rebind_leaf(&service, &original, 0, &leaf);

    // The attacker has rehashed the complete immutable reference chain.
    // Training scores and the selected variant remain structurally valid.
    assert!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged.clone()).unwrap(),
            0,
        )
        .is_ok()
    );
    let original_choice = report(&service, &original).1["selected"]["variant_id"].clone();
    let forged_choice = super::graph_grid_selection::verify_grid_train_selection(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(forged.clone()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        json!(
            forged_choice
                .selected
                .as_ref()
                .map(|selected| &selected.variant_id)
        ),
        original_choice
    );
    assert_eq!(
        super::graph_grid_deep_proof::verify_grid_semantics(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged.clone()).unwrap(),
            super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
        )
        .unwrap_err(),
        "GRAPH_GRID_SEMANTIC_REEXECUTION_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn deep_grid_proof_rejects_sha_valid_modified_trade_page() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (_, id) = completed(&service, grid(&source, "deep_grid_trade_forgery", false)).await;
    let original: Value = service.artifacts.read_evidence_json(&id).unwrap();
    let (index, mut leaf, page_index, mut trades) = original["variant_artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .find_map(|(index, id)| {
            let leaf: Value = service
                .artifacts
                .read_evidence_json(id.as_str().unwrap())
                .unwrap();
            leaf["trade_pages"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .find_map(|(page_index, page_id)| {
                    let trades: Vec<Value> = service
                        .artifacts
                        .read_evidence_json(page_id.as_str().unwrap())
                        .unwrap();
                    (!trades.is_empty()).then_some((index, leaf.clone(), page_index, trades))
                })
        })
        .expect("EMA fixture must execute at least one trade");
    trades[0]["quantity"] = json!(trades[0]["quantity"].as_f64().unwrap() + 1.0);
    let forged_trade_page = service.artifacts.publish_evidence(&trades).unwrap().0;
    leaf["trade_pages"][page_index] = json!(forged_trade_page);
    let forged = rebind_leaf(&service, &original, index, &leaf);
    assert!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged.clone()).unwrap(),
            index,
        )
        .is_ok()
    );
    assert_eq!(
        super::graph_grid_deep_proof::verify_grid_semantics(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(forged.clone()).unwrap(),
            super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
        )
        .unwrap_err(),
        "GRAPH_GRID_SEMANTIC_REEXECUTION_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn deep_grid_proof_reports_unsupported_replay_version_without_forged_verified() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (_, id) = completed(&service, grid(&source, "deep_grid_archived_version", false)).await;
    let root: Value = service.artifacts.read_evidence_json(&id).unwrap();
    let leaf_id = root["variant_artifacts"][0].as_str().unwrap();
    let mut leaf: Value = service.artifacts.read_evidence_json(leaf_id).unwrap();
    let mut experiment: Value = service
        .artifacts
        .read_evidence_json(leaf["experiment_artifact"].as_str().unwrap())
        .unwrap();
    experiment["code_version"] = json!("archived-causal-replay-v0");
    leaf["experiment_artifact"] = json!(service.artifacts.publish_evidence(&experiment).unwrap().0);
    leaf["code_version"] = json!("archived-causal-replay-v0");
    let archived = rebind_leaf(&service, &root, 0, &leaf);
    assert!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(archived.clone())
                .unwrap(),
            0,
        )
        .is_ok()
    );
    assert!(matches!(
        super::graph_grid_deep_proof::verify_grid_semantics(
            &service.artifacts,
            &serde_json::from_value::<super::contracts::GraphGridManifest>(archived.clone())
                .unwrap(),
            super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
        )
        .unwrap(),
        super::graph_grid_deep_proof::GridSemanticProof::NotPerformed(
            "GRAPH_GRID_REPLAY_CODE_VERSION_UNSUPPORTED"
        )
    ));
    // An old replay version cannot gain semantic Verified, but its immutable
    // train/OOS summaries remain inspectable as descriptive evidence.
    let selection = super::graph_grid_selection::verify_grid_train_selection(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(archived.clone()).unwrap(),
    )
    .unwrap();
    let row = super::result::graph_grid_row(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(archived.clone()).unwrap(),
        0,
    )
    .unwrap();
    let comparison = super::graph_grid_oos_diagnostics::describe_grid_row(
        &service.artifacts,
        &serde_json::from_value::<super::contracts::GraphGridManifest>(archived.clone()).unwrap(),
        0,
        &row,
        &selection,
    )
    .unwrap();
    assert_eq!(
        comparison.schema,
        "okx.research.graph-grid-oos-comparison/v1"
    );
    assert!(!comparison.semantic_reexecution_verified);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn stale_operator_revision_is_rejected_before_current_grid_warmup() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let mut request = grid(&source, "stale_operator_revision", false);
    let ResearchRequest::GraphGrid { graph_signal, .. } = &mut request else {
        unreachable!("grid fixture");
    };
    graph_signal.graph.steps[0].op = okx_research_protocol::strategy_contract::SeriesOp::RollingSum;
    let (_, id) = completed(&service, request).await;
    let root: Value = service.artifacts.read_evidence_json(&id).unwrap();
    let leaf_id = root["variant_artifacts"][0].as_str().unwrap();
    let mut leaf: Value = service.artifacts.read_evidence_json(leaf_id).unwrap();
    let mut experiment: Value = service
        .artifacts
        .read_evidence_json(leaf["experiment_artifact"].as_str().unwrap())
        .unwrap();
    let revision = experiment["operation_revisions"]["operations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["op"] == "rolling_sum")
        .unwrap();
    assert_eq!(revision["version"], 2);
    revision["version"] = json!(1);
    // Also invalidate the warmup to prove that revision refusal precedes
    // application of the current native compiler to this archived input.
    experiment["graph_warmup_bars"] = json!(1);
    leaf["experiment_artifact"] = json!(service.artifacts.publish_evidence(&experiment).unwrap().0);
    let stale = rebind_leaf(&service, &root, 0, &leaf);
    let typed = serde_json::from_value::<super::contracts::GraphGridManifest>(stale).unwrap();
    assert_eq!(
        super::graph_grid_lineage::verify_graph_grid_variant_lineage(
            &service.artifacts,
            &typed,
            0,
        )
        .unwrap_err(),
        "COMPOSITION_REVISION_MISMATCH"
    );
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection(&service.artifacts, &typed)
            .err()
            .unwrap(),
        "COMPOSITION_REVISION_MISMATCH"
    );
    assert_eq!(
        super::graph_grid_deep_proof::verify_grid_semantics(
            &service.artifacts,
            &typed,
            super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
        )
        .unwrap_err(),
        "COMPOSITION_REVISION_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn deep_grid_export_preserves_readability_when_semantic_budget_is_exceeded() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (job_id, id) = completed(&service, wide_grid(&source, "deep_grid_bounded_export")).await;
    let root: Value = service.artifacts.read_evidence_json(&id).unwrap();
    assert_eq!(root["total_rows"], 100);
    let jobs_before_read = service.jobs.snapshot().len();
    let export = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: None,
            limit: 8,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["checksums_verified"], true);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], false);
    assert_eq!(
        export["integrity"]["reason_code"],
        "GRAPH_GRID_REEXECUTION_BUDGET_EXCEEDED"
    );
    assert_eq!(export["trading_authority"], false);
    assert_eq!(export["side_effects"], "none");
    let (_, selection) = report(&service, &root);
    let mut cursor = None;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let page = variant_page(&service, &job_id, cursor, 17).await;
        assert_eq!(page["total_rows"], 100);
        assert!(
            serde_json::to_vec(&page).unwrap().len() <= 10_240,
            "GraphGrid diagnostic page exceeded the established Edge limit"
        );
        let rows = page["rows"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= 8);
        for row in rows {
            assert_oos_comparison(row, &selection);
            assert!(seen.insert(row["variant_id"].as_str().unwrap().to_owned()));
        }
        cursor = page["next_cursor"].as_str().map(ToOwned::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(seen.len() < 100, "pagination did not advance");
    }
    assert_eq!(seen.len(), 100);

    let manifest = super::result::read_graph_grid_manifest(&service.artifacts, &id).unwrap();
    let budget = super::result_reexecution::ReplayProofBudget {
        max_bars: 8192,
        max_work_units: 4 * okx_research::graph_grid::MAX_GRAPH_GRID_DECLARED_WORK_UNITS,
    };
    assert_eq!(
        super::graph_grid_selection::verify_grid_train_selection_with_budget(
            &service.artifacts,
            &manifest,
            budget,
            &|| true,
        )
        .unwrap_err(),
        "CANCELLED"
    );
    assert_eq!(
        super::graph_grid_deep_proof::verify_grid_semantics_with_budget(
            &service.artifacts,
            &manifest,
            super::graph_grid_selection::TrainSelectionSemanticProof::Verified,
            budget,
            100,
            &|| true,
        )
        .unwrap_err(),
        "CANCELLED"
    );
    assert_eq!(service.jobs.snapshot().len(), jobs_before_read);
    let request = json!({
        "action":"graph_grid_proof",
        "idempotency_key":"wide_grid_proof_01",
        "source":{"job_id":job_id,"result_id":id}
    });
    let mut wrong = request.clone();
    wrong["source"]["result_id"] = json!(format!("sha256:{}", "a".repeat(64)));
    assert_eq!(
        service
            .research(serde_json::from_value(wrong).unwrap())
            .await
            .unwrap_err(),
        "GRAPH_GRID_PROOF_SOURCE_NOT_COMPLETED_OR_MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), jobs_before_read);
    let (proof_job, proof_id) =
        completed(&service, serde_json::from_value(request.clone()).unwrap()).await;
    let proof = service
        .research(ResearchRequest::Result {
            job_id: proof_job.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(proof["result_id"], proof_id);
    assert_eq!(proof["source_grid_artifact"], id);
    assert_eq!(proof["variants_verified"], 100);
    assert_eq!(proof["train_selection_verified"], true);
    assert_eq!(proof["semantic_reexecution_verified"], true);
    assert_eq!(proof["reexecuted_during_read"], false);
    assert_eq!(proof["trading_authority"], false);
    let again = service
        .research(serde_json::from_value(request).unwrap())
        .await
        .unwrap();
    assert_eq!(again["id"], proof_job);
    assert_eq!(again["artifact"], proof_id);
    assert_eq!(service.jobs.snapshot().len(), jobs_before_read + 1);
    // Original immutable grid remains a bounded synchronous read.
    let original = service
        .research(ResearchRequest::Result {
            job_id,
            cursor: None,
            limit: 1,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(original["result_id"], id);
    assert_eq!(
        original["integrity"]["semantic_reexecution_verified"],
        false
    );
    // Retention must follow the proof's exact source_grid_artifact reference
    // even after the original catalog row ages out.
    service.pin_job(&proof_job, true).unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    service.apply_retention(future).unwrap();
    assert!(service.artifacts.read_evidence(&id).is_ok());
    assert!(service.artifacts.read_evidence(&source).is_ok());
    let retained = service
        .research(ResearchRequest::Result {
            job_id: proof_job.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(retained["result_id"], proof_id);
    assert_eq!(retained["variants_verified"], 100);
    service.pin_job(&proof_job, false).unwrap();
    service.apply_retention(future).unwrap();
    assert!(service.artifacts.read_evidence(&proof_id).is_err());
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}

#[tokio::test]
async fn manual_v2_and_train_only_v3_decisions_keep_distinct_cas_and_retention() {
    let (directory, service, transport, source) = source_fixture(false).await;
    let (job_id, root_id) =
        completed(&service, grid(&source, "graph_selection_decision", false)).await;
    let root: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    let (selection_id, proof) = report(&service, &root);
    let selected = proof["selected"]["leaf_result"]
        .as_str()
        .unwrap()
        .to_owned();
    let different = root["variant_artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|leaf| leaf.as_str().filter(|leaf| *leaf != selected))
        .unwrap()
        .to_owned();
    let make_decision = |leaf: &str, expected: Option<&str>, selection: Option<&str>| {
        serde_json::from_value::<ResearchRequest>(json!({
            "action":"record_decision","job_id":job_id,"result_id":leaf,
            "expected_decision_id":expected,"selection_artifact":selection,
            "name":"Train-only graph hypothesis","hypothesis":"Pinned repeatable experiment",
            "status":"accepted","reason":"Compare common-prefix causal score"
        }))
        .unwrap()
    };

    // Existing v2 manual annotations are not silently upgraded to automatic.
    let manual = service
        .research(make_decision(&different, None, None))
        .await
        .unwrap();
    let manual_id = manual["decision_id"].as_str().unwrap().to_owned();
    assert_eq!(manual["decision"]["schema"], "okx.research.decision/v2");
    assert_eq!(
        manual["decision"]["graph_variant"]["selection_basis"],
        "manual_post_oos_annotation"
    );

    // A train-only proof cannot authorize any other leaf, even if the caller
    // supplies a syntactically valid SHA ID and the current revision.
    assert!(
        service
            .research(make_decision(
                &different,
                Some(&manual_id),
                Some(&selection_id)
            ))
            .await
            .is_err()
    );
    assert_eq!(
        service
            .jobs
            .get(&job_id)
            .unwrap()
            .decision_artifact
            .as_deref(),
        Some(manual_id.as_str())
    );

    let automatic_request = make_decision(&selected, Some(&manual_id), Some(&selection_id));
    let automatic = service.research(automatic_request.clone()).await.unwrap();
    let automatic_id = automatic["decision_id"].as_str().unwrap().to_owned();
    assert_eq!(automatic["decision"]["schema"], "okx.research.decision/v3");
    assert_eq!(
        automatic["decision"]["graph_variant"]["selection_basis"],
        "train_only_deterministic_selection"
    );
    assert_eq!(
        automatic["decision"]["graph_variant"]["selection_artifact"],
        selection_id
    );
    assert_eq!(automatic["decision"]["result_artifact"], root_id);
    assert_eq!(
        service.research(automatic_request).await.unwrap()["decision_id"],
        automatic_id
    );
    assert_eq!(
        service
            .research(ResearchRequest::Decision {
                job_id: job_id.clone(),
                decision_id: Some(manual_id)
            })
            .await
            .unwrap()["decision"]["schema"],
        "okx.research.decision/v2"
    );

    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    service.apply_retention(future).unwrap();
    assert!(service.artifacts.read_evidence(&selection_id).is_ok());
    assert!(service.artifacts.read_evidence(&selected).is_ok());
    service.pin_job(&job_id, false).unwrap();
    service.apply_retention(future).unwrap();
    assert!(service.artifacts.read_evidence(&selection_id).is_err());
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup_fixture(directory, service).await;
}
