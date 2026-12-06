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
    let artifact = completed_job(service, &job_id).await;
    (job_id, artifact)
}

async fn completed_job(service: &AnalyticsService, job_id: &str) -> String {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let job = service.jobs.get(job_id).unwrap();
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
    .unwrap()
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

fn named_portfolio_recipe(
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
) -> named_portfolio::PinnedNamedPortfolioSpec {
    let definitions: Vec<okx_research_protocol::named_graph::FunctionDefinition> =
        serde_json::from_value(json!([{
            "key":{"name":"direction","revision":1},
            "arguments":[{"name":"price","unit":"price"}],
            "body":[
                {"type":"step","id":"r","op":"returns_series","input":"price"},
                {"type":"step","id":"prior","op":"lag","input":"r","period":1},
                {"type":"step","id":"ratio","op":"divide_series","input":"r","other":"prior"},
                {"type":"step","id":"positive","op":"greater_than","input":"ratio","threshold":0.0}
            ],
            "output":"positive","output_unit":"boolean"
        }]))
        .unwrap();
    let mut definitions = definitions;
    let mut revised = definitions[0].clone();
    revised.key.revision = 2;
    definitions.push(revised);
    let digest = okx_research::canonical_sha256(&definitions).unwrap();
    let graph = |revision| {
        json!({
            "graph":{"nodes":[
                {"type":"call","id":"signal","function":{"name":"direction","revision":revision},
                 "arguments":["close"]}
            ],"result_steps":["signal"]},
            "signal_step":"signal","target_if_true":1,"target_if_false":0,"missing":"hold"
        })
    };
    serde_json::from_value(json!({
        "primary":primary,"secondary":secondary,
        "primary_graph":graph(1),"secondary_graph":graph(2),
        "snapshot":{"definitions":definitions,"content_sha256":digest},
        "primary_weights":{"on_true_bps":4000,"on_false_bps":0},
        "secondary_weights":{"on_true_bps":3000,"on_false_bps":0},
        "rules":{"primary_lot_size":"0.0001","secondary_lot_size":"0.0001",
                 "min_notional_quote":"1"},
        "costs":{"maker_fee_bps":0.0,"taker_fee_bps":5.0,"slippage_bps":2.0,
                 "funding_mode":"zero_assumption"}
    }))
    .unwrap()
}

#[tokio::test]
async fn named_two_spot_portfolio_preserves_shared_ledger_and_replays_both_recipes() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let pattern = [
        100.0, 101.0, 102.0, 103.0, 103.0, 103.0, 104.0, 105.0, 104.0, 103.0,
    ];
    let prices: Vec<_> = (0..40).map(|i| pattern[i % pattern.len()]).collect();
    let other: Vec<_> = prices.iter().map(|price| price / 2.0).collect();
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&prices));
    let (eth, _) = publish(&service, "ETH-USDT", &bars(&other));
    let recipe = named_portfolio_recipe(&btc, &eth);

    // Independent flat reference (not a copy of the compiler output).
    let flat_graph: GraphSignalSpec = serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"r","op":"returns_series","input":"close"},
            {"id":"prior","op":"lag","input":"r","period":1},
            {"id":"ratio","op":"divide_series","input":"r","other":"prior"},
            {"id":"signal","op":"greater_than","input":"ratio","threshold":0.0}
        ],"result_steps":["signal"]},
        "signal_step":"signal","target_if_true":1,"target_if_false":0,"missing":"hold"
    }))
    .unwrap();
    let mut flat = request("named-portfolio-flat-reference", &btc, &eth);
    if let ResearchRequest::PortfolioBacktest {
        primary_graph,
        secondary_graph,
        costs,
        ..
    } = &mut flat
    {
        **primary_graph = flat_graph.clone();
        **secondary_graph = flat_graph;
        *costs = recipe.costs.clone();
    }
    let (_, flat_artifact) = completed(&service, flat).await;
    let flat_root: Value = service
        .artifacts
        .read_evidence_json(&flat_artifact)
        .unwrap();
    assert!(flat_root.get("named_portfolio_evidence").is_none());

    let job = service
        .research(ResearchRequest::NamedPortfolioBacktest {
            idempotency_key: "named-portfolio-shared".into(),
            recipe: Box::new(recipe.clone()),
        })
        .await
        .unwrap();
    let id = job["id"].as_str().unwrap();
    let artifact = completed_job(&service, id).await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    let catalog = service.jobs.get(id).unwrap();
    result::require_named_lineage(&service.artifacts, &catalog, &manifest).unwrap();
    let mut missing = manifest.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("named_portfolio_evidence");
    assert_eq!(
        result::require_named_lineage(&service.artifacts, &catalog, &missing).unwrap_err(),
        "NAMED_HISTORICAL_LINEAGE_MISSING"
    );
    let mut changed_recipe = manifest.clone();
    changed_recipe["named_portfolio_evidence"]["request"]["primary_weights"]["on_true_bps"] =
        json!(3500);
    assert_eq!(
        result::require_named_lineage(&service.artifacts, &catalog, &changed_recipe).unwrap_err(),
        "NAMED_HISTORICAL_RECIPE_MISMATCH"
    );
    let mut missing_revisions = manifest.clone();
    missing_revisions
        .as_object_mut()
        .unwrap()
        .remove("operation_revisions");
    let mut changed_revisions = manifest.clone();
    changed_revisions["operation_revisions"]["operations"][0]["version"] = json!(65535);
    for (value, reason) in [
        (missing_revisions, "COMPOSITION_REVISIONS_UNAVAILABLE"),
        (changed_revisions, "COMPOSITION_REVISION_MISMATCH"),
    ] {
        let decoded: super::portfolio_contracts::PortfolioRoot =
            serde_json::from_value(value).unwrap();
        assert_eq!(
            super::portfolio_backtest::project(
                &service,
                id,
                &artifact,
                None,
                &decoded,
                None,
                1,
                ResearchResultView::Export,
                b"test-signing-key",
            )
            .unwrap_err(),
            reason
        );
    }
    let evidence = &manifest["named_portfolio_evidence"];
    assert_eq!(evidence["request"], json!(recipe));
    assert_ne!(
        evidence["receipt"]["primary_graph_sha256"],
        evidence["receipt"]["secondary_graph_sha256"]
    );
    for field in [
        "train_hash",
        "oos_hash",
        "train_result_artifact",
        "oos_result_artifact",
        "train_summary",
        "oos_summary",
    ] {
        assert_eq!(manifest[field], flat_root[field]);
    }
    for field in ["hold", "flat", "allocated", "unknown"] {
        assert!(
            evidence["decisions"][field].as_u64().unwrap() > 0,
            "{field}"
        );
    }
    let train: Value = service
        .artifacts
        .read_evidence_json(manifest["train_result_artifact"].as_str().unwrap())
        .unwrap();
    assert_eq!(train["summary"]["initial_nav_exact"], "10000");
    assert_ne!(train["summary"]["fees_exact"], "0");
    assert_eq!(
        train["trades"][0]["time_ms"],
        manifest["warmup_bars"].as_u64().unwrap() * MINUTE
    );
    assert!(
        train["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| trade["side"] == "sell")
    );
    let export = view(&service, id, ResearchResultView::Export, None).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["operation_revisions_verified"], true);
    assert_eq!(
        export["integrity"]["named_recipe_reexecution_verified"],
        true
    );
    assert_eq!(
        export["metadata"]["named_portfolio"]["decisions"],
        evidence["decisions"]
    );

    let mut reordered = recipe.clone();
    reordered.snapshot.definitions.reverse();
    let retry = service
        .submit_pinned_named_portfolio("named-portfolio-shared".into(), reordered)
        .await
        .unwrap();
    assert_eq!(retry["id"], id);
    let mut revised = recipe.clone();
    let mut graph = json!(revised.primary_graph);
    graph["graph"]["nodes"][0]["function"]["revision"] = json!(2);
    revised.primary_graph = serde_json::from_value(graph).unwrap();
    assert_eq!(
        service
            .submit_pinned_named_portfolio("named-portfolio-shared".into(), revised)
            .await
            .unwrap_err(),
        "IDEMPOTENCY_CONFLICT"
    );

    let before = service.jobs.snapshot().len();
    let mut invalid = recipe.clone();
    invalid.secondary.instrument = "ETH-USDC".into();
    assert!(
        service
            .submit_pinned_named_portfolio("named-portfolio-wrong-quote".into(), invalid)
            .await
            .is_err()
    );
    let mut invalid = recipe.clone();
    invalid.secondary.artifact_id = btc.artifact_id.clone();
    assert!(
        service
            .submit_pinned_named_portfolio("named-portfolio-duplicate-source".into(), invalid)
            .await
            .is_err()
    );
    let mut invalid = recipe.clone();
    invalid.snapshot.definitions[0].key.revision = 9;
    assert_eq!(
        service
            .submit_pinned_named_portfolio("named-portfolio-forged-snapshot".into(), invalid)
            .await
            .unwrap_err(),
        "snapshot.content_sha256:MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);

    let ordinary: ResearchRequest = serde_json::from_value(manifest["request"].clone()).unwrap();
    for field in [
        "primary_graph_sha256",
        "secondary_dataset_hash",
        "oos_hash",
        "result_sha256",
    ] {
        let mut tampered = manifest.clone();
        tampered["named_portfolio_evidence"]["receipt"][field] =
            json!(format!("sha256:{}", "0".repeat(64)));
        let tampered: portfolio_contracts::PortfolioRoot =
            serde_json::from_value(tampered).unwrap();
        assert!(named_portfolio::verify_root(&tampered, &ordinary).is_err());
    }
    // Even a self-consistent forged receipt cannot claim another target
    // sequence: the ordinary export recomputes it from both closed histories.
    let typed: portfolio_contracts::PortfolioRoot =
        serde_json::from_value(manifest.clone()).unwrap();
    let mut proof = named_portfolio::verify_root(&typed, &ordinary)
        .unwrap()
        .unwrap()
        .decisions;
    proof.target_sha256 = okx_research_protocol::research_ipc::ResearchSha256Ref::new(format!(
        "sha256:{}",
        "0".repeat(64)
    ))
    .unwrap();
    let (_, prepared) =
        named_portfolio::prepare_job_input("named-portfolio-shared".into(), recipe.clone())
            .unwrap();
    let mut forged = manifest.clone();
    forged["named_portfolio_evidence"] = json!(prepared.evidence(&typed, proof).unwrap());
    let forged: portfolio_contracts::PortfolioRoot = serde_json::from_value(forged).unwrap();
    assert_eq!(
        portfolio_backtest::project(
            &service,
            id,
            &artifact,
            None,
            &forged,
            None,
            8,
            ResearchResultView::Export,
            b"test",
        )
        .unwrap_err(),
        "NAMED_PORTFOLIO_TARGET_REPLAY_MISMATCH"
    );

    let mut changed_prices = other.clone();
    changed_prices[39] += 5.0;
    let (changed_eth, _) = publish(&service, "ETH-USDT", &bars(&changed_prices));
    let changed = named_portfolio_recipe(&btc, &changed_eth);
    let changed_job = service
        .submit_pinned_named_portfolio("named-portfolio-holdout-change".into(), changed)
        .await
        .unwrap();
    let changed_artifact = completed_job(&service, changed_job["id"].as_str().unwrap()).await;
    let changed_root: Value = service
        .artifacts
        .read_evidence_json(&changed_artifact)
        .unwrap();
    assert_eq!(changed_root["train_hash"], manifest["train_hash"]);
    assert_ne!(changed_root["oos_hash"], manifest["oos_hash"]);

    service.pin_job(id, true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    assert_eq!(service.apply_retention(future).unwrap(), 2);
    assert!(service.artifacts.read_evidence(&flat_artifact).is_err());
    drop(service);
    let restarted = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let exported = view(&restarted, id, ResearchResultView::Export, None).await;
    assert_eq!(
        exported["integrity"]["named_recipe_reexecution_verified"],
        true
    );
    assert!(restarted.artifacts.read_evidence(&btc.artifact_id).is_ok());
    assert!(restarted.artifacts.read_evidence(&eth.artifact_id).is_ok());
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(restarted);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn named_portfolio_corrupt_source_after_admission_fails_without_result_or_fallback() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (btc, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 40]));
    let (eth, secondary_page) = publish(&service, "ETH-USDT", &bars(&[50.0; 40]));
    let heavy = service.heavy.clone().acquire_many_owned(2).await.unwrap();
    let job = service
        .submit_pinned_named_portfolio(
            "named-portfolio-source-error".into(),
            named_portfolio_recipe(&btc, &eth),
        )
        .await
        .unwrap();
    let id = job["id"].as_str().unwrap();
    assert_eq!(service.jobs.get(id).unwrap().state, jobs::State::Queued);
    // Admission has verified both complete SHA trees. Corrupt only the
    // fixture's secondary page before the existing heavy lease is acquired.
    std::fs::write(secondary_page, b"tampered secondary OHLCV").unwrap();
    drop(heavy);
    let terminal = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let job = service.jobs.get(id).unwrap();
            if !matches!(job.state, jobs::State::Queued | jobs::State::Running) {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(terminal.state, jobs::State::Failed);
    assert!(terminal.artifact.is_none());
    assert!(matches!(
        terminal.error.as_deref(),
        Some("PINNED_DATASET_INVALID" | "ARTIFACT_CORRUPT" | "DATASET_ARTIFACT_CORRUPT")
    ));
    assert!(transport.routes.lock().unwrap().is_empty());
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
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

#[tokio::test]
async fn queued_export_rechecks_retained_job_only_after_shared_heavy_admission() {
    let (root, service) = artifact_job_fixtures::service();
    // No replay is needed: a terminal SQL tombstone must be observed before
    // inspecting even a malformed immutable portfolio root. Otherwise a
    // preloaded snapshot could be projected after retention retired its job.
    let (artifact, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"portfolio_backtest","fixture":"expired-during-queue"}))
        .unwrap();
    let (job, _, _) = service
        .jobs
        .enqueue("portfolio-export-queue-expired".into(), "9".repeat(64))
        .unwrap();
    service
        .jobs
        .update(
            &job.id,
            jobs::State::Completed,
            Some(artifact.clone()),
            None,
        )
        .unwrap();
    let held = service.heavy.clone().acquire_many_owned(2).await.unwrap();
    let mut queued = Box::pin(service.research(ResearchRequest::Result {
        job_id: job.id.clone(),
        cursor: None,
        limit: 8,
        view: ResearchResultView::Export,
    }));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut queued)
            .await
            .is_err(),
        "Export must wait for the existing heavy gate"
    );
    service
        .jobs
        .expire_terminal_artifact(&job.id, &artifact)
        .unwrap();
    assert!(service.jobs.get(&job.id).unwrap().artifact.is_none());
    drop(held);
    let rejected = tokio::time::timeout(Duration::from_secs(5), queued)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(rejected, "RESULT_EXPIRED");
    assert!(service.artifacts.read_evidence(&artifact).is_ok());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn ordinary_export_waits_for_shared_admission_and_cancelled_waiter_leaks_no_permits() {
    let (root, service) = artifact_job_fixtures::service();
    let (artifact, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"legacy_simple_result"}))
        .unwrap();
    let (job, _, _) = service
        .jobs
        .enqueue("ordinary-export-shared-gate".into(), "7".repeat(64))
        .unwrap();
    service
        .jobs
        .update(&job.id, jobs::State::Completed, Some(artifact), None)
        .unwrap();
    let held = service.heavy.clone().acquire_many_owned(2).await.unwrap();
    let mut queued = Box::pin(service.research(ResearchRequest::Result {
        job_id: job.id.clone(),
        cursor: None,
        limit: 8,
        view: ResearchResultView::Export,
    }));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut queued)
            .await
            .is_err(),
        "even ordinary Export must wait before decoding its immutable root"
    );
    // Cancel a caller that never obtained either permit. Its cancellation
    // cannot leave the shared Research queue smaller for subsequent jobs.
    drop(queued);
    drop(held);
    assert_eq!(service.heavy.available_permits(), 2);
    assert_eq!(
        service.research_memory.available_permits(),
        budget::MEMORY_TOTAL_MIB as usize
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn prepared_export_rejects_kind_only_native_roots_before_reserving_replay_memory() {
    let (root, service) = artifact_job_fixtures::service();
    for (index, leaf_kind, expected) in [
        (
            1,
            "portfolio_validation",
            "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID",
        ),
        (
            2,
            "portfolio_anchor_transfer",
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID",
        ),
        (3, "portfolio_backtest", "PORTFOLIO_RESULT_MANIFEST_INVALID"),
        (
            4,
            "joint_gate_portfolio_backtest",
            "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID",
        ),
        (
            5,
            "graph_grid_cost_stress",
            "GRAPH_GRID_COST_STRESS_RESULT_INVALID",
        ),
        (
            6,
            "graph_grid_oos_cost_stress",
            "GRAPH_GRID_OOS_COST_STRESS_RESULT_INVALID",
        ),
        (
            7,
            "graph_grid_oos_temporal_attribution",
            "GRAPH_GRID_OOS_TEMPORAL_RESULT_INVALID",
        ),
        (
            8,
            "graph_grid_oos_multi_period_robustness",
            "GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_INVALID",
        ),
        (
            9,
            "graph_grid_anchor_transfer",
            "GRAPH_GRID_ANCHOR_TRANSFER_RESULT_INVALID",
        ),
    ] {
        let (leaf_id, _) = service
            .artifacts
            .publish_evidence(&json!({"kind":leaf_kind,"fixture":index}))
            .unwrap();
        let (root_id, _) = service
            .artifacts
            .publish_evidence(&json!({"kind":"research_wrapper","result_artifact":leaf_id}))
            .unwrap();
        let (job, _, _) = service
            .jobs
            .enqueue(format!("export-prepared-{index}"), format!("{index:064x}"))
            .unwrap();
        service
            .jobs
            .update(&job.id, jobs::State::Completed, Some(root_id.clone()), None)
            .unwrap();
        let prepared = service.prepare_result(&job.id, ResearchResultView::Export, None);
        // A kind alone cannot establish an immutable native result.
        assert_eq!(prepared.err().as_deref(), Some(expected), "{leaf_kind}");
        // A tagged specialist cannot also act as a wrapper.
        let mixed = service
            .artifacts
            .publish_evidence(&json!({
                "kind":"portfolio_backtest","result_artifact":leaf_id
            }))
            .unwrap()
            .0;
        let (mixed_job, _, _) = service
            .jobs
            .enqueue(
                format!("export-mixed-{index}"),
                format!("{:064x}", index + 10),
            )
            .unwrap();
        service
            .jobs
            .update(&mixed_job.id, jobs::State::Completed, Some(mixed), None)
            .unwrap();
        assert_eq!(
            service
                .prepare_result(&mixed_job.id, ResearchResultView::Export, None)
                .err()
                .as_deref(),
            Some("RESULT_MANIFEST_INVALID")
        );
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn prepared_instrument_export_rejects_foreign_selected_leaf() {
    let (root, service) = artifact_job_fixtures::service();
    let (child, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"portfolio_anchor_transfer"}))
        .unwrap();
    let mut row = artifact_job_fixtures::audited_batch_row(0, "USDT", "0", "0", "0", "0", "0");
    if let BatchInstrument::Completed(completed) = &mut row {
        completed.artifact = ArtifactId::try_from(child).unwrap();
    }
    let (_, manifest) = BatchManifest::publish(&service.artifacts, None, vec![row]).unwrap();
    let (job, _, _) = service
        .jobs
        .enqueue("export-selected-leaf-admission".into(), "8".repeat(64))
        .unwrap();
    service
        .jobs
        .update(&job.id, jobs::State::Completed, Some(manifest), None)
        .unwrap();
    assert_eq!(
        service
            .prepare_result(&job.id, ResearchResultView::Export, Some("instrument:0:0"))
            .err()
            .as_deref(),
        Some("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")
    );
    assert_eq!(
        service
            .prepare_result(&job.id, ResearchResultView::Export, Some("instrument:0:1"))
            .err()
            .as_deref(),
        Some("INVALID_CURSOR")
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn export_rejects_oversized_verified_root_or_wrapper_leaf_before_replay() {
    let (root, service) = artifact_job_fixtures::service();
    // A correctly hashed file can still be too large to materialize in the
    // small 256-MiB admission phase. Bound root and leaf independently.
    let (oversized, _) = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"portfolio_validation",
            "padding":"x".repeat(8 * 1024 * 1024)
        }))
        .unwrap();
    let (wrapper, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"research_wrapper","result_artifact":oversized}))
        .unwrap();
    for (index, artifact) in [oversized, wrapper].into_iter().enumerate() {
        let (job, _, _) = service
            .jobs
            .enqueue(
                format!("oversized-export-{index}"),
                format!("{:064x}", index + 20),
            )
            .unwrap();
        service
            .jobs
            .update(&job.id, jobs::State::Completed, Some(artifact), None)
            .unwrap();
        assert_eq!(
            service
                .prepare_result(&job.id, ResearchResultView::Export, None)
                .err()
                .as_deref(),
            Some("RESULT_MANIFEST_TOO_LARGE")
        );
        assert_eq!(
            service
                .research(ResearchRequest::Result {
                    job_id: job.id,
                    cursor: None,
                    limit: 8,
                    view: ResearchResultView::Export,
                })
                .await
                .unwrap_err(),
            "RESULT_MANIFEST_TOO_LARGE"
        );
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn export_memory_upgrade_revalidates_job_after_retention_while_waiting() {
    let (root, service) = artifact_job_fixtures::service();
    let (primary, _) = publish(&service, "BTC-USDT", &bars(&[100.0; 320]));
    let (secondary, _) = publish(&service, "ETH-USDT", &bars(&[50.0; 320]));
    let mut validation_request = request("upgrade-source", &primary, &secondary);
    let ResearchRequest::PortfolioBacktest { validation, .. } = &mut validation_request else {
        unreachable!();
    };
    *validation = Some(PortfolioValidationSpec::ExpandingWalkForward {
        train_fraction_bps: 7000,
        folds: 2,
        candidates: vec![PortfolioWeightCandidate {
            id: "cash".into(),
            primary_weights: PortfolioSignalWeights {
                on_true_bps: 0,
                on_false_bps: 0,
            },
            secondary_weights: PortfolioSignalWeights {
                on_true_bps: 0,
                on_false_bps: 0,
            },
        }],
    });
    let (_, leaf) = completed(&service, validation_request).await;
    let (artifact, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"research_wrapper","result_artifact":leaf}))
        .unwrap();
    let (job, _, _) = service
        .jobs
        .enqueue("export-upgrade-retired-while-queued".into(), "6".repeat(64))
        .unwrap();
    service
        .jobs
        .update(
            &job.id,
            jobs::State::Completed,
            Some(artifact.clone()),
            None,
        )
        .unwrap();

    // Leave exactly the generic Export reservation free. The request must
    // inspect the verified wrapper+leaf under 256 MiB, retain its heavy slot,
    // then wait to extend to the validation replay's required 2304 MiB.
    let reserved_elsewhere = service
        .research_memory
        .clone()
        .acquire_many_owned(budget::MEMORY_TOTAL_MIB - 256)
        .await
        .unwrap();
    let caller = service.clone();
    let job_id = job.id.clone();
    let inflight = tokio::spawn(async move {
        caller
            .research(ResearchRequest::Result {
                job_id,
                cursor: None,
                limit: 8,
                view: ResearchResultView::Export,
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service.heavy.available_permits() == 1
                && service.research_memory.available_permits() == 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !inflight.is_finished(),
        "validation upgrade must wait for memory"
    );

    service
        .jobs
        .expire_terminal_artifact(&job.id, &artifact)
        .unwrap();
    drop(reserved_elsewhere);
    let denial = tokio::time::timeout(Duration::from_secs(5), inflight)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(denial, "RESULT_EXPIRED");
    assert_eq!(service.heavy.available_permits(), 2);
    assert_eq!(
        service.research_memory.available_permits(),
        budget::MEMORY_TOTAL_MIB as usize
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
