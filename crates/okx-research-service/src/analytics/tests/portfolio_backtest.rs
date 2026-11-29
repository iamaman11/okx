//! End-to-end P1-B1 witnesses through the existing Research SQL, CPU lease,
//! SHA-pinned datasets and MCP-compatible result projection.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use okx_research_protocol::strategy_contract::GraphSignalSpec;
use serde_json::{Value, json};
use std::time::Duration;

const MINUTE: u64 = 60_000;

fn bars(prices: &[f64]) -> Vec<replay::Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(index, price)| replay::Bar {
            time: index as u64 * MINUTE,
            open: *price,
            high: *price + 1.0,
            low: *price - 1.0,
            close: *price,
            volume: 10.0,
            funding_rate: None,
        })
        .collect()
}

fn publish(
    service: &AnalyticsService,
    instrument: &str,
    observations: &[replay::Bar],
) -> (JointPinnedPort, std::path::PathBuf) {
    let (page, path) = service.artifacts.publish_evidence(&observations).unwrap();
    let mut hash = ChunkedDataHash::new(observations.len());
    hash.update(observations).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let end_ms = observations.len() as u64 * MINUTE;
    let (artifact_id, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":pinned_dataset::DATASET_SCHEMA,
            "instrument":instrument,"timeframe_ms":MINUTE,
            "start_ms":0,"end_ms":end_ms,"bar_count":observations.len(),
            "dataset_hash":hash.finish().unwrap(),"chunks":[page],
            "bar_time_basis":"utc_open_ms","volume_unit":"base_asset",
            "source":{
                "venue":"okx","kind":pinned_dataset::SOURCE_KIND,
                "version":pinned_dataset::SOURCE_VERSION,
                "availability":pinned_dataset::SOURCE_AVAILABILITY,
            },
            "economic_basis":{
                "product":"spot","instrument":instrument,
                "base_asset":base,"quote_currency":quote,
                "quantity_unit":"base_asset",
                "price_unit":"quote_currency_per_base_asset",
                "reference_time_basis":"pair_name_only_no_reference_capture",
                "replay_arithmetic":"f64_approximation",
                "historical_rules_verified":false,"historical_fees_verified":false,
            }
        }))
        .unwrap();
    (
        JointPinnedPort {
            instrument: instrument.into(),
            timeframe_ms: MINUTE,
            start_ms: 0,
            end_ms,
            artifact_id,
        },
        path,
    )
}

fn fixed_graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"true","op":"greater_than","input":"close","threshold":0}
        ],"result_steps":["true"]},
        "signal_step":"true","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn warmup_graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"smooth","op":"ema_series","input":"close","period":5},
            {"id":"trend","op":"greater_than_series","input":"close","other":"smooth"}
        ],"result_steps":["trend"]},
        "signal_step":"trend","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn request(key: &str, primary: &JointPinnedPort, secondary: &JointPinnedPort) -> ResearchRequest {
    ResearchRequest::PortfolioBacktest {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        primary_graph: Box::new(fixed_graph()),
        secondary_graph: Box::new(fixed_graph()),
        primary_weights: PortfolioSignalWeights {
            on_true_bps: 4_000,
            on_false_bps: 0,
        },
        secondary_weights: PortfolioSignalWeights {
            on_true_bps: 3_000,
            on_false_bps: 0,
        },
        rules: PortfolioExecutionRules {
            primary_lot_size: "0.0001".into(),
            secondary_lot_size: "0.0001".into(),
            min_notional_quote: "1".into(),
        },
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 0.0,
            slippage_bps: 0.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        validation: None,
    }
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let job_id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("unexpected portfolio failure: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (job_id, artifact)
}

async fn view(
    service: &AnalyticsService,
    job_id: &str,
    view: ResearchResultView,
    cursor: Option<String>,
) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: job_id.into(),
            cursor,
            limit: 8,
            view,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn two_spot_shared_cash_oos_export_and_signed_paging_without_market_reads() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, _) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let request = request("portfolio-shared-cash-v1", &btc, &eth);
    assert!(request.valid());
    let (job_id, artifact) = completed(&service, request.clone()).await;
    let root_manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(root_manifest["kind"], "portfolio_backtest");
    assert_eq!(root_manifest["schema"], "okx.research.spot-portfolio/v1");
    assert_eq!(root_manifest["historical_publication_verified"], false);
    assert_eq!(root_manifest["trading_authority"], false);
    assert_eq!(root_manifest["side_effects"], "none");
    assert_ne!(root_manifest["train_hash"], root_manifest["oos_hash"]);

    let summary = view(&service, &job_id, ResearchResultView::Summary, None).await;
    assert_eq!(summary["train"]["final_nav_exact"], "10000");
    assert_eq!(summary["oos"]["final_nav_exact"], "10000");
    assert_eq!(summary["train"]["final_cash_exact"], "3000");
    assert_eq!(summary["oos"]["final_cash_exact"], "3000");
    assert!(summary["train"]["trades"].as_u64().unwrap() >= 2);
    let first = view(&service, &job_id, ResearchResultView::Equity, None).await;
    assert_eq!(first["rows"].as_array().unwrap().len(), 8);
    let cursor = first["next_cursor"].as_str().unwrap().to_string();
    let second = view(
        &service,
        &job_id,
        ResearchResultView::Equity,
        Some(cursor.clone()),
    )
    .await;
    assert_eq!(second["rows"].as_array().unwrap().len(), 8);
    let rejected = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some(cursor),
            limit: 8,
            view: ResearchResultView::Trades,
        })
        .await
        .unwrap_err();
    assert_eq!(rejected, "CURSOR_MISMATCH");

    let export = view(&service, &job_id, ResearchResultView::Export, None).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(
        export["integrity"]["semantic_reexecution_windows_verified"],
        2
    );
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    let (retry_id, retry_artifact) = completed(&service, request).await;
    assert_eq!(retry_id, job_id);
    assert_eq!(retry_artifact, artifact);
    let mut reachable = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut reachable).unwrap();
    for key in ["train_result_artifact", "oos_result_artifact"] {
        assert!(reachable.contains(root_manifest[key].as_str().unwrap()));
    }
    assert!(reachable.contains(&btc.artifact_id));
    assert!(reachable.contains(&eth.artifact_id));
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn future_suffix_changes_only_oos_and_bad_sha_is_rejected_before_sql() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, page) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let mut changed = [50.0; 40];
    changed[39] = 55.0;
    let (changed_eth, _) = publish(&service, "ETH-USDT", &bars(&changed));
    let (_, a) = completed(&service, request("portfolio-prefix-a", &btc, &eth)).await;
    let (_, b) = completed(&service, request("portfolio-prefix-b", &btc, &changed_eth)).await;
    let a: Value = service.artifacts.read_evidence_json(&a).unwrap();
    let b: Value = service.artifacts.read_evidence_json(&b).unwrap();
    assert_eq!(a["train_hash"], b["train_hash"]);
    assert_ne!(a["oos_hash"], b["oos_hash"]);
    assert!(transport.routes.lock().unwrap().is_empty());

    let before = service.jobs.snapshot().len();
    let mut invalid = request("portfolio-invalid-grid", &btc, &eth);
    if let ResearchRequest::PortfolioBacktest { secondary, .. } = &mut invalid {
        secondary.timeframe_ms *= 5;
    }
    assert!(
        service
            .research(invalid)
            .await
            .unwrap_err()
            .contains("EXACT_GRID_REQUIRED")
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    std::fs::write(page, b"corrupted immutable source").unwrap();
    let error = service
        .research(request("portfolio-corrupt-sha", &btc, &eth))
        .await
        .unwrap_err();
    assert!(matches!(
        error.as_str(),
        "PINNED_DATASET_INVALID" | "ARTIFACT_CORRUPT" | "DATASET_ARTIFACT_CORRUPT"
    ));
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn full_semantic_exports_share_existing_research_heavy_lease() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, _) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let (id, _) = completed(&service, request("portfolio-export-bounded", &btc, &eth)).await;
    // Two simulated heavy Research owners occupy BOTH existing permits.
    // Export must wait rather than becoming an unbounded parallel replay.
    let held = service.heavy.clone().acquire_many_owned(2).await.unwrap();
    let mut pending = Box::pin(view(&service, &id, ResearchResultView::Export, None));
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut pending)
            .await
            .is_err()
    );
    drop(held);
    let export = tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .unwrap();
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    let (a, b) = tokio::join!(
        view(&service, &id, ResearchResultView::Export, None),
        view(&service, &id, ResearchResultView::Export, None),
    );
    assert_eq!(a["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(b["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(service.heavy.available_permits(), 2);
    assert_eq!(
        service.research_memory.available_permits(),
        budget::MEMORY_TOTAL_MIB as usize
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn warmup_emits_explicit_no_trade_distinct_from_false_cash_signal() {
    let (root, service) = artifact_job_fixtures::service();
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, _) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let mut spec = request("portfolio-warmup-no-trade", &btc, &eth);
    if let ResearchRequest::PortfolioBacktest {
        primary_graph,
        secondary_graph,
        ..
    } = &mut spec
    {
        **primary_graph = warmup_graph();
        **secondary_graph = warmup_graph();
    }
    let (id, artifact) = completed(&service, spec).await;
    let frozen: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    let warmup = frozen["warmup_bars"].as_u64().unwrap();
    assert!(warmup > 1);
    assert_eq!(frozen["no_trade_decisions"], warmup - 1);
    assert_eq!(frozen["unknown_decisions"], 0);
    assert_eq!(frozen["known_decisions"], 40 - (warmup - 1));
    // A valid false signal explicitly allocates zero to this asset: it is
    // still a *known* SetWeights decision, unlike no-intent warmup.
    let summary = view(&service, &id, ResearchResultView::Summary, None).await;
    assert_eq!(summary["train"]["final_cash_exact"], "10000");
    assert_eq!(summary["oos"]["final_cash_exact"], "10000");
    assert_eq!(summary["train"]["trades"], 0);
    let exported = view(&service, &id, ResearchResultView::Export, None).await;
    assert_eq!(exported["integrity"]["semantic_reexecution_verified"], true);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn retention_preserves_both_port_sources_and_full_export_across_restart() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, _) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let (id, manifest_id) = completed(
        &service,
        request("portfolio-retained-source-test", &btc, &eth),
    )
    .await;
    let manifest: Value = service.artifacts.read_evidence_json(&manifest_id).unwrap();
    service.pin_job(&id, true).unwrap();
    // An unpinned, independently completed job shares the primary source;
    // expiring it must not prune the bytes owned by the portfolio root.
    let shared_root = service
        .artifacts
        .publish_evidence(&json!({"dataset_artifact":btc.artifact_id.clone()}))
        .unwrap()
        .0;
    let old_id = "8".repeat(64);
    service
        .jobs
        .enqueue("portfolio-old-shared".into(), old_id.clone())
        .unwrap();
    service
        .jobs
        .update(
            &old_id,
            jobs::State::Completed,
            Some(shared_root.clone()),
            None,
        )
        .unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    assert!(service.artifacts.read_evidence(&shared_root).is_err());
    assert!(service.artifacts.read_evidence(&btc.artifact_id).is_ok());
    assert!(service.artifacts.read_evidence(&eth.artifact_id).is_ok());
    // Completed is persisted before the asynchronous Research owner drops its
    // runner guard and final service clone. Drain that owner before reopening
    // the same root; retaining the exclusive SQLite lock while it is alive
    // is intentional production behavior, not a restart failure.
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);

    let restarted = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let export = view(&restarted, &id, ResearchResultView::Export, None).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert!(
        restarted
            .artifacts
            .read_evidence(manifest["train_result_artifact"].as_str().unwrap())
            .is_ok()
    );
    assert!(
        restarted
            .artifacts
            .read_evidence(manifest["oos_result_artifact"].as_str().unwrap())
            .is_ok()
    );
    restarted.pin_job(&id, false).unwrap();
    assert_eq!(restarted.apply_retention(future).unwrap(), 1);
    for artifact in [manifest_id, btc.artifact_id, eth.artifact_id] {
        assert!(restarted.artifacts.read_evidence(&artifact).is_err());
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(restarted);
    std::fs::remove_dir_all(root).unwrap();
}
