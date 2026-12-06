//! P1-C1 integration across strict request -> source lineage -> CPU ->
//! candidate selection -> immutable multi-fold cash/equity export.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use okx_research_protocol::strategy_contract::GraphSignalSpec;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{str::FromStr, time::Duration};

const TF: u64 = 60_000;

fn candle_series(len: usize, scale: f64) -> Vec<replay::Bar> {
    (0..len)
        .map(|index| {
            let noise = (((index * 13) % 17) as f64 - 8.0) * scale / 500.0;
            let close = scale + noise + (index as f64) * scale / 6000.0;
            replay::Bar {
                time: index as u64 * TF,
                open: close,
                high: close + 1.0,
                low: close - 1.0,
                close,
                volume: 10.0,
                funding_rate: None,
            }
        })
        .collect()
}

fn source(
    service: &AnalyticsService,
    instrument: &str,
    observations: &[replay::Bar],
) -> JointPinnedPort {
    let (page, _) = service.artifacts.publish_evidence(&observations).unwrap();
    let mut digest = ChunkedDataHash::new(observations.len());
    digest.update(observations).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let (artifact_id, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":pinned_dataset::DATASET_SCHEMA,
            "instrument":instrument,
            "timeframe_ms":TF,"start_ms":0,
            "end_ms":observations.len() as u64 * TF,
            "bar_count":observations.len(),"dataset_hash":digest.finish().unwrap(),
            "chunks":[page],"bar_time_basis":"utc_open_ms",
            "volume_unit":"base_asset",
            "source":{
                "venue":"okx","kind":pinned_dataset::SOURCE_KIND,
                "version":pinned_dataset::SOURCE_VERSION,
                "availability":pinned_dataset::SOURCE_AVAILABILITY,
            },
            "economic_basis":{
                "product":"spot","instrument":instrument,
                "base_asset":base,"quote_currency":quote,
                "quantity_unit":"base_asset","price_unit":"quote_currency_per_base_asset",
                "reference_time_basis":"pair_name_only_no_reference_capture",
                "replay_arithmetic":"f64_approximation",
                "historical_rules_verified":false,
                "historical_fees_verified":false,
            }
        }))
        .unwrap();
    JointPinnedPort {
        instrument: instrument.into(),
        timeframe_ms: TF,
        start_ms: 0,
        end_ms: observations.len() as u64 * TF,
        artifact_id,
    }
}

fn native_graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{
            "version":"okx.market.composition/v1",
            "steps":[
                {"id":"median","op":"rolling_quantile","input":"close",
                    "period":5,"quantile_bps":5000},
                {"id":"up","op":"greater_than_series","input":"close","other":"median"}
            ],
            "result_steps":["up"]
        },
        "signal_step":"up",
        "target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn candidate(id: &str, primary_bps: u16, secondary_bps: u16) -> PortfolioWeightCandidate {
    PortfolioWeightCandidate {
        id: id.into(),
        primary_weights: PortfolioSignalWeights {
            on_true_bps: primary_bps,
            on_false_bps: 0,
        },
        secondary_weights: PortfolioSignalWeights {
            on_true_bps: secondary_bps,
            on_false_bps: 0,
        },
    }
}

fn request(key: &str, first: JointPinnedPort, second: JointPinnedPort) -> ResearchRequest {
    ResearchRequest::PortfolioBacktest {
        idempotency_key: key.into(),
        primary: first,
        secondary: second,
        primary_graph: Box::new(native_graph()),
        secondary_graph: Box::new(native_graph()),
        primary_weights: PortfolioSignalWeights {
            on_true_bps: 4000,
            on_false_bps: 0,
        },
        secondary_weights: PortfolioSignalWeights {
            on_true_bps: 3000,
            on_false_bps: 0,
        },
        rules: PortfolioExecutionRules {
            primary_lot_size: "0.0001".into(),
            secondary_lot_size: "0.0001".into(),
            min_notional_quote: "1".into(),
        },
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 5.0,
            slippage_bps: 2.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        validation: Some(PortfolioValidationSpec::ExpandingWalkForward {
            train_fraction_bps: 7000,
            folds: 3,
            candidates: vec![
                candidate("btc_bias", 6000, 2000),
                candidate("eth_bias", 2000, 6000),
            ],
        }),
    }
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let job_id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let result_id = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("P1-C1 worker failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (job_id, result_id)
}

async fn result(service: &AnalyticsService, job_id: &str, view: ResearchResultView) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: job_id.into(),
            cursor: None,
            limit: 10,
            view,
        })
        .await
        .unwrap()
}

/// MCP responses must fit under the actual 12,288-byte transport ceiling,
/// with enough envelope headroom for the action/result wrapper.
fn assert_compact_wire_view(value: &Value, label: &str) {
    let bytes = serde_json::to_vec(value).unwrap().len();
    assert!(
        bytes <= 12_000,
        "P1-C1 {label} is {bytes} bytes; MCP response limit is 12288 bytes",
    );
}

fn assert_compact_fold_economics(value: &Value, folds: usize, candidates: usize) {
    let rows = value["validation"]["folds"].as_array().unwrap();
    assert_eq!(rows.len(), folds);
    for (index, fold) in rows.iter().enumerate() {
        assert_eq!(fold["fold_index"].as_u64(), Some(index as u64));
        assert!(fold["selected_id"].as_str().is_some());
        // This is enough to audit the exact train-only ordering, rather than
        // projecting kilobytes of redundant full train-ledger summaries.
        let scores = fold["candidates"].as_array().unwrap();
        assert_eq!(scores.len(), candidates);
        for row in scores {
            assert!(row["id"].as_str().is_some());
            Decimal::from_str(row["train_net_pnl_exact"].as_str().unwrap()).unwrap();
        }
        // The chosen frozen OOS economic outcome remains visible without
        // requiring the caller to hydrate immutable full replay evidence.
        Decimal::from_str(
            fold["selected_oos_summary"]["net_pnl_exact"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    }
}

// On Windows a completed Research worker can release its final SQLite/file
// handle just after the service is dropped.  A bounded retry protects the
// test's own temporary fixture cleanup without hiding persistent IO failures.
fn remove_fixture_root(root: std::path::PathBuf) {
    for retry in 0..=20 {
        match std::fs::remove_dir_all(&root) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if error.raw_os_error() == Some(32) && retry < 20 => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("fixture cleanup failed after {retry} retries: {error}"),
        }
    }
}

async fn drain_research_workers(service: &AnalyticsService) {
    // A durable Completed state can precede release of the runner's final
    // SQLite handle. Windows disallows removing the fixture until the owner
    // has actually finished, regardless of filesystem cleanup retries.
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("P1-C1 Research workers must drain before fixture disposal");
}

/// Numeric oracle independent of the portfolio replay's internal Money:
/// sum executed quote cashflows and base inventory from immutable fills,
/// then reconstruct each NAV from external source closes. This runs over
/// every fold's selected train/OOS, passive control and harder cost cases.
fn assert_replay_accounting(ledger: &Value, btc: &[replay::Bar], eth: &[replay::Bar]) {
    let parse = |value: &Value| Decimal::from_str(value.as_str().unwrap()).unwrap();
    let first = ledger["score_start"].as_u64().unwrap() as usize;
    let end = ledger["score_end"].as_u64().unwrap() as usize;
    let mut cash = Decimal::from(10_000);
    let mut balances = [Decimal::ZERO; 2];
    let trades = ledger["trades"].as_array().unwrap();
    let equity = ledger["equity"].as_array().unwrap();
    assert_eq!(equity.len(), end - first);
    let mut cursor = 0;
    for index in first..end {
        let time_ms = btc[index].time;
        while let Some(trade) = trades
            .get(cursor)
            .filter(|row| row["time_ms"].as_u64() == Some(time_ms))
        {
            let asset = trade["asset_index"].as_u64().unwrap() as usize;
            let quantity = parse(&trade["quantity_exact"]);
            let fee = parse(&trade["fee_exact"]);
            let amount = parse(&trade["notional_exact"]);
            let price = parse(&trade["execution_price_exact"]);
            assert_eq!(amount, quantity * price);
            if trade["side"] == "buy" {
                cash -= amount + fee;
                balances[asset] += quantity;
            } else {
                assert_eq!(trade["side"], "sell");
                cash += amount - fee;
                balances[asset] -= quantity;
            }
            cursor += 1;
        }
        let row = &equity[index - first];
        assert_eq!(row["time_ms"].as_u64(), Some(time_ms + TF));
        assert_eq!(parse(&row["cash_exact"]), cash);
        assert_eq!(parse(&row["primary_base_exact"]), balances[0]);
        assert_eq!(parse(&row["secondary_base_exact"]), balances[1]);
        let btc_mark = Decimal::from_str(&btc[index].close.to_string()).unwrap();
        let eth_mark = Decimal::from_str(&eth[index].close.to_string()).unwrap();
        assert_eq!(
            parse(&row["nav_exact"]),
            cash + balances[0] * btc_mark + balances[1] * eth_mark
        );
        assert!(cash >= Decimal::ZERO);
        assert!(balances.iter().all(|value| *value >= Decimal::ZERO));
    }
    assert_eq!(cursor, trades.len());
    assert_eq!(
        parse(&ledger["summary"]["final_nav_exact"]),
        parse(&equity.last().unwrap()["nav_exact"])
    );
    assert_eq!(
        parse(&ledger["summary"]["net_pnl_exact"]),
        parse(&ledger["summary"]["final_nav_exact"]) - Decimal::from(10_000)
    );
}

#[tokio::test]
async fn typed_multi_fold_train_only_selection_and_full_semantic_export_no_source_reads() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let btc = candle_series(360, 100.0);
    let eth = candle_series(360, 50.0);
    let first = source(&service, "BTC-USDT", &btc);
    let second = source(&service, "ETH-USDT", &eth);
    let query = request("portfolio-validation-happy", first.clone(), second.clone());
    assert!(query.valid());
    let (job_id, root_id) = completed(&service, query.clone()).await;
    let manifest: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    assert_eq!(manifest["kind"], "portfolio_validation");
    assert_eq!(manifest["schema"], portfolio_validation::ROOT_SCHEMA);
    assert_eq!(manifest["fold_artifacts"].as_array().unwrap().len(), 3);
    assert_eq!(manifest["computed"]["candidate_count"], 3);
    assert_eq!(manifest["computed"]["fold_count"], 3);
    assert_eq!(manifest["historical_publication_verified"], false);
    assert_eq!(manifest["trading_authority"], false);
    let native: portfolio_contracts::ValidationRoot =
        serde_json::from_value(manifest.clone()).unwrap();
    native.validate().unwrap();
    let mut bad = native.clone();
    bad.computed.folds[0].selected_train_hash = format!("sha256:{}", "f".repeat(64));
    assert!(bad.validate().is_err());
    let mut bad = native.clone();
    bad.computed.folds[0].selected_oos_summary.net_pnl_exact = "999999".into();
    assert!(bad.validate().is_err());
    let mut bad = native.clone();
    bad.computed.folds[0].stress[0].taker_fee_bps += 1.0;
    assert!(bad.validate().is_err());
    let mut unknown = manifest.clone();
    unknown["computed"]["folds"][0]["selected_oos_summary"]["unknown_money_field"] = json!(1);
    assert!(serde_json::from_value::<portfolio_contracts::ValidationRoot>(unknown).is_err());
    for (i, fold) in manifest["computed"]["folds"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let selected = fold["selected_id"].as_str().unwrap();
        assert!(["base", "btc_bias", "eth_bias"].contains(&selected));
        assert_eq!(fold["fold_index"], i as u64);
        assert_eq!(fold["candidates"].as_array().unwrap().len(), 3);
        assert_eq!(fold["stress"].as_array().unwrap().len(), 3);
        assert_eq!(fold["selection_uses_holdout"], false);
        assert_eq!(fold["cash_oos_return_fraction"], 0.0);
        let end = fold["oos_end_index"].as_u64().unwrap();
        let start = fold["oos_start_index"].as_u64().unwrap();
        assert_eq!(end - start, 36);
        let id = manifest["fold_artifacts"][i].as_str().unwrap();
        let evidence: Value = service.artifacts.read_evidence_json(id).unwrap();
        assert_eq!(evidence["selected_id"], selected);
        assert_eq!(evidence["stress"].as_array().unwrap().len(), 3);
        // Independent signed cash accounting: every ledger starts with
        // exactly 10000 quote and never uses leverage.
        for name in ["selected_train", "selected_oos", "buy_hold_oos"] {
            let res = &evidence[name];
            assert_eq!(res["summary"]["initial_nav_exact"], "10000");
            assert_replay_accounting(res, &btc, &eth);
        }
        for stress in evidence["stress"].as_array().unwrap() {
            assert_replay_accounting(&stress["result"], &btc, &eth);
            assert_eq!(evidence["selected_id"], fold["selected_id"]);
        }
    }
    let summary = result(&service, &job_id, ResearchResultView::Summary).await;
    assert_eq!(summary["validation"]["fold_count"], 3);
    assert_compact_wire_view(&summary, "three-fold summary");
    assert_compact_fold_economics(&summary, 3, 3);
    // Prove the new root kind traverses the existing heavy/RAM export gate;
    // all 4096 shared RAM permits are held until this witness releases them.
    let all_memory = service
        .research_memory
        .clone()
        .acquire_many_owned(budget::MEMORY_TOTAL_MIB)
        .await
        .unwrap();
    let export_service = service.clone();
    let export_job = job_id.clone();
    let inflight_export = tokio::spawn(async move {
        result(&export_service, &export_job, ResearchResultView::Export).await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !inflight_export.is_finished(),
        "validation Export bypassed RAM lease"
    );
    drop(all_memory);
    let export = tokio::time::timeout(Duration::from_secs(20), inflight_export)
        .await
        .unwrap()
        .unwrap();
    assert_compact_wire_view(&export, "three-fold export");
    assert_compact_fold_economics(&export, 3, 3);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["operation_revisions_verified"], true);
    assert_eq!(
        export["integrity"]["semantic_reexecution_windows_verified"],
        3
    );
    assert_eq!(export["integrity"]["source_checksums_verified"], true);
    assert_eq!(export["integrity"]["all_candidate_scores_verified"], true);
    assert_eq!(export["integrity"]["frozen_oos_cost_stress_verified"], true);
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    let equity = result(&service, &job_id, ResearchResultView::Equity).await;
    assert_eq!(equity["view"], "equity");
    assert_eq!(equity["returned_rows"], 10);
    assert!(equity["total_rows"].as_u64().unwrap() >= 6 * 30);
    assert!(equity["next_cursor"].as_str().is_some());
    assert_eq!(equity["rows"][0]["fold_index"], 0);
    assert_eq!(equity["rows"][0]["phase"], "selected_train");
    let trades = result(&service, &job_id, ResearchResultView::Trades).await;
    assert_eq!(trades["view"], "trades");
    assert!(trades["returned_rows"].as_u64().unwrap() <= 10);
    assert!(transport.routes.lock().unwrap().is_empty());
    let (again_job, again_root) = completed(&service, query).await;
    assert_eq!((again_job, again_root), (job_id, root_id.clone()));
    let mut reachable = std::collections::BTreeSet::new();
    service.artifact_graph(&root_id, &mut reachable).unwrap();
    assert!(reachable.contains(&first.artifact_id));
    assert!(reachable.contains(&second.artifact_id));
    for child in manifest["fold_artifacts"].as_array().unwrap() {
        assert!(reachable.contains(child.as_str().unwrap()));
    }
    drain_research_workers(&service).await;
    drop(service);
    remove_fixture_root(root);
}

#[tokio::test]
async fn maximum_fold_candidate_projection_stays_below_mcp_response_limit() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    // 420 closed bars = 294 initial train + 126 OOS, so all four OOS folds
    // meet the 30-observation minimum. The eight candidates include `base`.
    let first = source(&service, "BTC-USDT", &candle_series(420, 100.0));
    let second = source(&service, "ETH-USDT", &candle_series(420, 50.0));
    let mut query = request("p1c1-maximum-projection", first, second);
    if let ResearchRequest::PortfolioBacktest {
        validation:
            Some(PortfolioValidationSpec::ExpandingWalkForward {
                folds, candidates, ..
            }),
        ..
    } = &mut query
    {
        *folds = 4;
        *candidates = (0..7)
            .map(|index| {
                candidate(
                    &format!("alternative_{index}"),
                    2_000 + index * 500,
                    2_500 - index * 100,
                )
            })
            .collect();
    }
    assert!(query.valid());
    let (job_id, _) = completed(&service, query).await;
    let summary = result(&service, &job_id, ResearchResultView::Summary).await;
    assert_compact_wire_view(&summary, "four-fold eight-candidate summary");
    assert_compact_fold_economics(&summary, 4, 8);
    let export = result(&service, &job_id, ResearchResultView::Export).await;
    assert_compact_wire_view(&export, "four-fold eight-candidate export");
    assert_compact_fold_economics(&export, 4, 8);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(
        export["integrity"]["semantic_reexecution_windows_verified"],
        4
    );
    assert_eq!(export["integrity"]["source_checksums_verified"], true);
    assert!(transport.routes.lock().unwrap().is_empty());
    drain_research_workers(&service).await;
    drop(service);
    remove_fixture_root(root);
}

#[tokio::test]
async fn future_suffix_poison_cannot_change_initial_train_selection_or_hash() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let base = candle_series(360, 100.0);
    let other = candle_series(360, 50.0);
    let first = source(&service, "BTC-USDT", &base);
    let second = source(&service, "ETH-USDT", &other);
    let original = request("portfolio-validation-original", first, second.clone());
    let (_, original_id) = completed(&service, original).await;
    let before: Value = service.artifacts.read_evidence_json(&original_id).unwrap();
    let mut changed = base;
    for (index, bar) in changed.iter_mut().enumerate().skip(253) {
        let shift = 1.0 + (index as f64 - 250.0) / 100.0;
        bar.open *= shift;
        bar.high *= shift;
        bar.low *= shift;
        bar.close *= shift;
    }
    let altered = source(&service, "BTC-USDT", &changed);
    let after_query = request("portfolio-validation-future", altered, second);
    let (_, altered_id) = completed(&service, after_query).await;
    let after: Value = service.artifacts.read_evidence_json(&altered_id).unwrap();
    assert_eq!(
        before["computed"]["folds"][0]["selected_id"],
        after["computed"]["folds"][0]["selected_id"],
    );
    assert_eq!(
        before["computed"]["folds"][0]["candidates"],
        after["computed"]["folds"][0]["candidates"],
    );
    assert_eq!(
        before["computed"]["folds"][0]["selected_train_hash"],
        after["computed"]["folds"][0]["selected_train_hash"],
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drain_research_workers(&service).await;
    drop(service);
    remove_fixture_root(root);
}

#[tokio::test]
async fn native_warmup_cannot_consume_train_sample_and_is_rejected_before_sql() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let first = source(&service, "BTC-USDT", &candle_series(360, 100.0));
    let second = source(&service, "ETH-USDT", &candle_series(360, 50.0));
    let mut query = request("p1c1-warmup-boundary", first, second);
    if let ResearchRequest::PortfolioBacktest { primary_graph, .. } = &mut query {
        let mut graph = serde_json::to_value(primary_graph.as_ref()).unwrap();
        graph["graph"]["steps"][0]["period"] = json!(220);
        **primary_graph = serde_json::from_value(graph).unwrap();
    }
    // Raw first train = 252, but 220 required warmup leaves only 32 scored
    // observations. This must fail before durable enqueue or source reads.
    assert!(query.valid());
    let before = service.jobs.snapshot().len();
    assert_eq!(
        service.research(query).await.unwrap_err(),
        "PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN",
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    drain_research_workers(&service).await;
    drop(service);
    remove_fixture_root(root);
}
