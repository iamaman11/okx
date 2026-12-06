//! P1-D1 independent acceptance witnesses. The expected cash, base inventory,
//! fills and NAV come from Decimal arithmetic over the pinned input bars and
//! immutable executed trades, never from the production replay's Money type.
//! All Research requests use only two local, SHA-pinned SPOT datasets.

use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use okx_research_protocol::strategy_contract::GraphSignalSpec;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{str::FromStr, time::Duration};

const TF: u64 = 60_000;

fn bar(index: usize, open: f64, close: f64) -> replay::Bar {
    replay::Bar {
        time: index as u64 * TF,
        open,
        high: open.max(close) + 1.0,
        low: open.min(close) - 1.0,
        close,
        volume: 100.0,
        funding_rate: None,
    }
}

fn oscillating() -> (Vec<replay::Bar>, Vec<replay::Bar>) {
    // Both graphs have a known false at bar 0. At bar 1 only BTC is
    // true; at bar 2 both are true; at bar 3 only ETH is true; at bar 4
    // both are false again. The execution open is deliberately different
    // from the signal close and must never be used in the decision.
    let first = [99.0, 101.0, 101.0, 99.0, 99.0];
    let second = [49.0, 49.0, 51.0, 51.0, 49.0];
    (
        (0..48)
            .map(|i| bar(i, 100.0, *first.get(i).unwrap_or(&99.0)))
            .collect(),
        (0..48)
            .map(|i| bar(i, 50.0, *second.get(i).unwrap_or(&49.0)))
            .collect(),
    )
}

fn publish(
    service: &AnalyticsService,
    instrument: &str,
    bars: &[replay::Bar],
) -> (JointPinnedPort, std::path::PathBuf) {
    let (page, page_path) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut digest = ChunkedDataHash::new(bars.len());
    digest.update(bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let end_ms = bars.len() as u64 * TF;
    let (artifact_id, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":pinned_dataset::DATASET_SCHEMA,
            "instrument":instrument,
            "timeframe_ms":TF,"start_ms":0,"end_ms":end_ms,
            "bar_count":bars.len(),"dataset_hash":digest.finish().unwrap(),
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
                "quantity_unit":"base_asset",
                "price_unit":"quote_currency_per_base_asset",
                "reference_time_basis":"pair_name_only_no_reference_capture",
                "replay_arithmetic":"f64_approximation",
                "historical_rules_verified":false,
                "historical_fees_verified":false,
            }
        }))
        .unwrap();
    (
        JointPinnedPort {
            instrument: instrument.into(),
            timeframe_ms: TF,
            start_ms: 0,
            end_ms,
            artifact_id,
        },
        page_path,
    )
}

fn threshold_graph(threshold: f64) -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"above","op":"greater_than","input":"close","threshold":threshold}
        ],"result_steps":["above"]},
        "signal_step":"above","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn warmup_graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"ema","op":"ema_series","input":"close","period":5},
            {"id":"above","op":"greater_than_series","input":"close","other":"ema"}
        ],"result_steps":["above"]},
        "signal_step":"above","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn native_volume_return_graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"return","op":"returns_series","input":"volume"},
            {"id":"increasing","op":"greater_than","input":"return","threshold":0.0}
        ],"result_steps":["increasing"]},
        "signal_step":"increasing","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn request(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    gate: JointBooleanGate,
) -> ResearchRequest {
    ResearchRequest::JointGatePortfolioBacktest {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        primary_graph: Box::new(threshold_graph(100.0)),
        secondary_graph: Box::new(threshold_graph(50.0)),
        gate,
        targets: JointGatePortfolioTargets {
            on_true: PairWeightBps {
                primary_bps: 4_000,
                secondary_bps: 3_000,
            },
            on_false: PairWeightBps {
                primary_bps: 0,
                secondary_bps: 0,
            },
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
    }
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let job_id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let artifact = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("joint gate worker failed: {:?}", job.error)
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
    job: &str,
    kind: ResearchResultView,
    cursor: Option<String>,
    limit: u16,
) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: job.into(),
            view: kind,
            cursor,
            limit,
        })
        .await
        .unwrap()
}

async fn drain(service: &AnalyticsService) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

fn cleanup(root: std::path::PathBuf) {
    for retry in 0..=20 {
        match std::fs::remove_dir_all(&root) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if error.raw_os_error() == Some(32) && retry < 20 => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => panic!("P1-D1 cleanup failed: {error}"),
        }
    }
}

fn decimal(value: &Value) -> Decimal {
    Decimal::from_str(value.as_str().unwrap()).unwrap()
}

/// Independent financial oracle. It does not call the production money
/// helpers, only interprets persisted immutable trade receipts and externally
/// supplied source prices. Every transition is checked, not only final NAV.
fn assert_cash_inventory_and_next_open(
    ledger: &Value,
    primary: &[replay::Bar],
    secondary: &[replay::Bar],
    fee_bps: u16,
    slippage_bps: u16,
) {
    let start = ledger["score_start"].as_u64().unwrap() as usize;
    let end = ledger["score_end"].as_u64().unwrap() as usize;
    assert!(start > 0 && end <= primary.len());
    let trades = ledger["trades"].as_array().unwrap();
    let equity = ledger["equity"].as_array().unwrap();
    assert_eq!(equity.len(), end - start);
    let mut cash = Decimal::from(10_000);
    let mut base = [Decimal::ZERO; 2];
    let mut total_fees = Decimal::ZERO;
    let mut trade_cursor = 0;
    for index in start..end {
        while let Some(fill) = trades
            .get(trade_cursor)
            .filter(|row| row["time_ms"].as_u64() == Some(primary[index].time))
        {
            let asset = fill["asset_index"].as_u64().unwrap() as usize;
            assert!(asset < 2);
            let quantity = decimal(&fill["quantity_exact"]);
            let price = decimal(&fill["execution_price_exact"]);
            let notional = decimal(&fill["notional_exact"]);
            let fee = decimal(&fill["fee_exact"]);
            let reference_open = if asset == 0 {
                primary[index].open
            } else {
                secondary[index].open
            };
            let reference_open = Decimal::from_str(&reference_open.to_string()).unwrap();
            let slip = Decimal::from(slippage_bps) / Decimal::from(10_000);
            let fee_fraction = Decimal::from(fee_bps) / Decimal::from(10_000);
            let signed_price = if fill["side"] == "buy" {
                reference_open * (Decimal::ONE + slip)
            } else {
                assert_eq!(fill["side"], "sell");
                reference_open * (Decimal::ONE - slip)
            };
            assert_eq!(price, signed_price, "must execute at next candle open");
            assert_eq!(notional, quantity * price);
            assert_eq!(fee, notional * fee_fraction);
            assert!(quantity > Decimal::ZERO);
            assert_eq!(quantity % Decimal::new(1, 4), Decimal::ZERO);
            if fill["side"] == "buy" {
                cash -= notional + fee;
                base[asset] += quantity;
            } else {
                cash += notional - fee;
                base[asset] -= quantity;
            }
            total_fees += fee;
            assert!(cash >= Decimal::ZERO, "must not borrow quote cash");
            assert!(base.iter().all(|amount| *amount >= Decimal::ZERO));
            trade_cursor += 1;
        }
        let row = &equity[index - start];
        assert_eq!(row["time_ms"].as_u64(), Some(primary[index].time + TF));
        assert_eq!(decimal(&row["cash_exact"]), cash);
        assert_eq!(decimal(&row["primary_base_exact"]), base[0]);
        assert_eq!(decimal(&row["secondary_base_exact"]), base[1]);
        let p_close = Decimal::from_str(&primary[index].close.to_string()).unwrap();
        let s_close = Decimal::from_str(&secondary[index].close.to_string()).unwrap();
        let mark_to_market = cash + base[0] * p_close + base[1] * s_close;
        assert_eq!(decimal(&row["nav_exact"]), mark_to_market);
    }
    assert_eq!(trade_cursor, trades.len());
    let summary = &ledger["summary"];
    assert_eq!(decimal(&summary["fees_exact"]), total_fees);
    assert_eq!(decimal(&summary["final_cash_exact"]), cash);
    assert_eq!(decimal(&summary["final_primary_base_exact"]), base[0]);
    assert_eq!(decimal(&summary["final_secondary_base_exact"]), base[1]);
    assert_eq!(
        decimal(&summary["net_pnl_exact"]),
        decimal(&summary["final_nav_exact"]) - Decimal::from(10_000),
    );
}

#[tokio::test]
async fn strict_and_or_shift_fills_to_next_open_and_reconstruct_every_decimal_balance() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, second) = oscillating();
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, _) = publish(&service, "ETH-USDT", &second);
    let a = request("joint-gate-spot-AND-v1", &btc, &eth, JointBooleanGate::And);
    let b = request("joint-gate-spot-OR-v1", &btc, &eth, JointBooleanGate::Or);
    assert!(a.valid() && b.valid());
    let (and_job, and_id) = completed(&service, a.clone()).await;
    let (or_job, or_id) = completed(&service, b.clone()).await;
    assert_ne!(and_id, or_id);
    for (job, artifact, gate, first_fill) in [
        (&and_job, &and_id, "and", 3 * TF),
        (&or_job, &or_id, "or", 2 * TF),
    ] {
        let root_manifest: Value = service.artifacts.read_evidence_json(artifact).unwrap();
        assert_eq!(root_manifest["kind"], "joint_gate_portfolio_backtest");
        assert_eq!(
            root_manifest["schema"],
            "okx.research.joint-gate-spot-portfolio/v1"
        );
        assert_eq!(root_manifest["gate_provenance"]["gate"], gate);
        assert_eq!(
            root_manifest["gate_provenance"]["native_join"],
            "exact_closed"
        );
        assert_eq!(root_manifest["gate_provenance"]["unknown_policy"], "hold");
        assert_eq!(root_manifest["trading_authority"], false);
        assert_eq!(root_manifest["historical_publication_verified"], false);
        assert_eq!(root_manifest["side_effects"], "none");
        let trace_id = root_manifest["gate_decisions_artifact"].as_str().unwrap();
        let trace: Value = service.artifacts.read_evidence_json(trace_id).unwrap();
        let decisions = trace.as_array().unwrap();
        assert_eq!(root_manifest["gate_decisions_count"], 48);
        assert_eq!(decisions.len(), 48);
        for (index, decision) in decisions.iter().enumerate() {
            assert_eq!(decision["closed_ms"], (index as u64 + 1) * TF);
            assert_eq!(decision["target"]["kind"], "set_weights");
        }
        assert_eq!(decisions[0]["primary_signal"], 0.0);
        assert_eq!(decisions[0]["secondary_signal"], 0.0);
        assert_eq!(decisions[1]["primary_signal"], 1.0);
        assert_eq!(decisions[1]["secondary_signal"], 0.0);
        assert_eq!(decisions[2]["primary_signal"], 1.0);
        assert_eq!(decisions[2]["secondary_signal"], 1.0);
        assert_eq!(decisions[3]["primary_signal"], 0.0);
        assert_eq!(decisions[3]["secondary_signal"], 1.0);
        assert_eq!(decisions[4]["primary_signal"], 0.0);
        assert_eq!(decisions[4]["secondary_signal"], 0.0);
        for (index, expected) in [false, gate == "or", true, gate == "or", false]
            .iter()
            .enumerate()
        {
            assert_eq!(
                decisions[index]["combined_signal"],
                if *expected { 1.0 } else { 0.0 }
            );
            assert_eq!(
                decisions[index]["target"]["primary_bps"],
                if *expected { 4_000 } else { 0 }
            );
            assert_eq!(
                decisions[index]["target"]["secondary_bps"],
                if *expected { 3_000 } else { 0 }
            );
        }
        let train: Value = service
            .artifacts
            .read_evidence_json(root_manifest["train_result_artifact"].as_str().unwrap())
            .unwrap();
        let oos: Value = service
            .artifacts
            .read_evidence_json(root_manifest["oos_result_artifact"].as_str().unwrap())
            .unwrap();
        assert_cash_inventory_and_next_open(&train, &first, &second, 5, 2);
        assert_cash_inventory_and_next_open(&oos, &first, &second, 5, 2);
        assert_eq!(train["trades"][0]["time_ms"], first_fill);
        assert!(train["trades"].as_array().unwrap().len() >= 4);
        let first_executed_decision = if gate == "or" { 1 } else { 2 };
        assert_eq!(
            train["trades"][0]["time_ms"],
            decisions[first_executed_decision]["closed_ms"]
        );
        assert!(decimal(&train["summary"]["final_cash_exact"]) < Decimal::from(10_000));
        assert_eq!(train["summary"]["final_primary_base_exact"], "0");
        assert_eq!(train["summary"]["final_secondary_base_exact"], "0");
        let summary = view(&service, job, ResearchResultView::Summary, None, 8).await;
        assert_eq!(summary["metadata"]["gate_provenance"]["gate"], gate);
        assert_eq!(summary["train"], root_manifest["train_summary"]);
        assert_eq!(summary["oos"], root_manifest["oos_summary"]);
        let trade_page = view(&service, job, ResearchResultView::Trades, None, 8).await;
        assert_eq!(
            trade_page["rows"][0]["executed_gate_decision"],
            decisions[first_executed_decision]
        );
        let equity_page = view(&service, job, ResearchResultView::Equity, None, 8).await;
        assert!(!equity_page["rows"][0]["next_open_gate_decision"].is_null());
        let export = view(&service, job, ResearchResultView::Export, None, 8).await;
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
        assert_eq!(export["integrity"]["operation_revisions_verified"], true);
        assert_eq!(export["integrity"]["gate_decisions_verified"], true);
        assert_eq!(
            export["integrity"]["semantic_reexecution_windows_verified"],
            2
        );
        assert_eq!(export["integrity"]["source_checksums_verified"], true);
        assert_eq!(
            export["integrity"]["historical_publication_verified"],
            false
        );
        assert!(serde_json::to_vec(&export).unwrap().len() <= 12_000);
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(artifact, &mut referenced).unwrap();
        assert!(referenced.contains(&btc.artifact_id));
        assert!(referenced.contains(&eth.artifact_id));
        assert!(referenced.contains(root_manifest["train_result_artifact"].as_str().unwrap()));
        assert!(referenced.contains(root_manifest["oos_result_artifact"].as_str().unwrap()));
        assert!(referenced.contains(trace_id));
    }
    let again = completed(&service, a).await;
    assert_eq!(again, (and_job, and_id));
    assert_eq!(completed(&service, b).await, (or_job, or_id));
    assert!(transport.routes.lock().unwrap().is_empty());
    drain(&service).await;
    drop(service);
    cleanup(root);
}

#[tokio::test]
async fn future_holdout_poison_leaves_train_hash_untouched_and_pages_remain_bounded() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, second) = oscillating();
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, _) = publish(&service, "ETH-USDT", &second);
    let (base_job, base_root) = completed(
        &service,
        request(
            "joint-gate-prefix-base-v1",
            &btc,
            &eth,
            JointBooleanGate::And,
        ),
    )
    .await;
    let baseline: Value = service.artifacts.read_evidence_json(&base_root).unwrap();
    let mut altered = first.clone();
    let mut altered_other = second.clone();
    // 48 bars => train ends at 33. Poison only OOS decisions at 42..47;
    // they must never rewrite a train fill or its immutable hash.
    for index in 42..48 {
        altered[index] = bar(index, 100.0, 101.0);
        altered_other[index] = bar(index, 50.0, 51.0);
    }
    let (changed_btc, _) = publish(&service, "BTC-USDT", &altered);
    let (changed_eth, _) = publish(&service, "ETH-USDT", &altered_other);
    let (_, changed_root) = completed(
        &service,
        request(
            "joint-gate-prefix-poisoned-v1",
            &changed_btc,
            &changed_eth,
            JointBooleanGate::And,
        ),
    )
    .await;
    let changed: Value = service.artifacts.read_evidence_json(&changed_root).unwrap();
    assert_eq!(baseline["split_index"], 33);
    assert_eq!(baseline["split_index"], changed["split_index"]);
    assert_eq!(baseline["train_hash"], changed["train_hash"]);
    assert_eq!(
        baseline["train_result_artifact"],
        changed["train_result_artifact"]
    );
    assert_ne!(baseline["oos_hash"], changed["oos_hash"]);
    // Same job/result, distinct page-offsets, projection cap of 20 despite
    // public per-call limit 50. A signed cursor cannot cross result views.
    let first_page = view(&service, &base_job, ResearchResultView::Equity, None, 50).await;
    assert_eq!(first_page["returned_rows"], 20);
    let continuation = first_page["next_cursor"].as_str().unwrap().to_owned();
    let next_page = view(
        &service,
        &base_job,
        ResearchResultView::Equity,
        Some(continuation.clone()),
        50,
    )
    .await;
    assert_eq!(next_page["returned_rows"], 20);
    assert_ne!(first_page["rows"], next_page["rows"]);
    assert_eq!(
        service
            .research(ResearchRequest::Result {
                job_id: base_job.clone(),
                cursor: Some(continuation),
                limit: 50,
                view: ResearchResultView::Trades,
            })
            .await
            .unwrap_err(),
        "CURSOR_MISMATCH"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drain(&service).await;
    drop(service);
    cleanup(root);
}

#[tokio::test]
async fn warmup_no_trade_preserves_distinction_from_explicit_false_cash_allocation() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, second) = oscillating();
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, _) = publish(&service, "ETH-USDT", &second);
    let mut query = request(
        "joint-gate-native-warmup-v1",
        &btc,
        &eth,
        JointBooleanGate::And,
    );
    if let ResearchRequest::JointGatePortfolioBacktest {
        primary_graph,
        secondary_graph,
        targets,
        ..
    } = &mut query
    {
        **primary_graph = warmup_graph();
        **secondary_graph = warmup_graph();
        targets.on_false = PairWeightBps {
            primary_bps: 2_000,
            secondary_bps: 1_000,
        };
    }
    assert!(query.valid());
    let (job_id, result_id) = completed(&service, query).await;
    let frozen: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    let warmup = frozen["warmup_bars"].as_u64().unwrap();
    assert!(warmup >= 5);
    assert_eq!(frozen["no_trade_decisions"], warmup - 1);
    assert_eq!(frozen["unknown_decisions"], 0);
    assert_eq!(frozen["known_decisions"], 48 - (warmup - 1));
    let trace: Value = service
        .artifacts
        .read_evidence_json(frozen["gate_decisions_artifact"].as_str().unwrap())
        .unwrap();
    let decisions = trace.as_array().unwrap();
    for row in &decisions[..(warmup as usize - 1)] {
        assert_eq!(row["target"]["kind"], "no_trade");
    }
    assert!(
        decisions[(warmup - 1) as usize..]
            .iter()
            .all(|row| row["target"]["kind"] == "set_weights")
    );
    let train: Value = service
        .artifacts
        .read_evidence_json(frozen["train_result_artifact"].as_str().unwrap())
        .unwrap();
    assert!(!train["trades"].as_array().unwrap().is_empty());
    assert!(train["trades"][0]["time_ms"].as_u64().unwrap() >= warmup * TF);
    assert_cash_inventory_and_next_open(&train, &first, &second, 5, 2);
    let export = view(&service, &job_id, ResearchResultView::Export, None, 10).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert!(transport.routes.lock().unwrap().is_empty());
    drain(&service).await;
    drop(service);
    cleanup(root);
}

#[tokio::test]
async fn native_missing_volume_return_is_unknown_after_warmup_and_holds_both_inventories() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, mut second) = oscillating();
    // Returns on native base volume, not a price: a zero volume observation
    // makes both that return and the following return unavailable. Source
    // volume zero is valid SPOT evidence; missing signal must NOT become a
    // known false / zero-cash target.
    second[2].volume = 200.0;
    second[3].volume = 0.0;
    second[4].volume = 100.0;
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, _) = publish(&service, "ETH-USDT", &second);
    let mut query = request(
        "joint-gate-native-unknown-v1",
        &btc,
        &eth,
        JointBooleanGate::And,
    );
    if let ResearchRequest::JointGatePortfolioBacktest {
        primary_graph,
        secondary_graph,
        ..
    } = &mut query
    {
        **primary_graph = threshold_graph(0.0); // Always known TRUE.
        **secondary_graph = native_volume_return_graph();
    }
    assert!(query.valid());
    let (job_id, result_id) = completed(&service, query).await;
    let frozen: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    assert_eq!(frozen["no_trade_decisions"], 1);
    assert_eq!(frozen["unknown_decisions"], 2);
    let trace: Value = service
        .artifacts
        .read_evidence_json(frozen["gate_decisions_artifact"].as_str().unwrap())
        .unwrap();
    let rows = trace.as_array().unwrap();
    assert_eq!(rows[0]["target"]["kind"], "no_trade");
    assert_eq!(rows[1]["combined_signal"], 0.0);
    assert_eq!(rows[2]["combined_signal"], 1.0);
    assert_eq!(rows[2]["target"]["primary_bps"], 4_000);
    assert_eq!(rows[2]["target"]["secondary_bps"], 3_000);
    for index in [3, 4] {
        assert!(rows[index]["secondary_signal"].is_null());
        assert!(rows[index]["combined_signal"].is_null());
        assert_eq!(rows[index]["target"]["kind"], "unknown");
        assert_eq!(rows[index]["target"]["reason"], "joint_gate_signal_unknown");
    }
    assert_eq!(rows[5]["combined_signal"], 0.0);
    assert_eq!(rows[5]["target"]["kind"], "set_weights");
    assert_eq!(rows[5]["target"]["primary_bps"], 0);
    assert_eq!(rows[5]["target"]["secondary_bps"], 0);
    let train: Value = service
        .artifacts
        .read_evidence_json(frozen["train_result_artifact"].as_str().unwrap())
        .unwrap();
    let trades = train["trades"].as_array().unwrap();
    assert_eq!(trades.len(), 4);
    assert_eq!(trades[0]["time_ms"], 3 * TF);
    assert_eq!(trades[1]["time_ms"], 3 * TF);
    assert_eq!(trades[2]["time_ms"], 6 * TF);
    assert_eq!(trades[3]["time_ms"], 6 * TF);
    let equity = train["equity"].as_array().unwrap();
    for asset in ["primary_base_exact", "secondary_base_exact"] {
        let held = decimal(&equity[1][asset]);
        assert!(held > Decimal::ZERO);
        assert_eq!(decimal(&equity[2][asset]), held);
        assert_eq!(decimal(&equity[3][asset]), held);
    }
    assert_cash_inventory_and_next_open(&train, &first, &second, 5, 2);
    let exported = view(&service, &job_id, ResearchResultView::Export, None, 8).await;
    assert_eq!(exported["integrity"]["gate_decisions_verified"], true);
    assert!(transport.routes.lock().unwrap().is_empty());
    drain(&service).await;
    drop(service);
    cleanup(root);
}

#[tokio::test]
async fn malformed_gate_root_and_mixed_quote_grid_and_corrupted_sha_are_rejected() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, second) = oscillating();
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, eth_page) = publish(&service, "ETH-USDT", &second);
    let (_, good_id) = completed(
        &service,
        request("joint-gate-good-root-v1", &btc, &eth, JointBooleanGate::And),
    )
    .await;
    let mut forged: Value = service.artifacts.read_evidence_json(&good_id).unwrap();
    // SHA-valid JSON is not semantically valid if it rewrites the Boolean
    // operation without also updating the immutable typed source request.
    forged["gate_provenance"]["gate"] = json!("or");
    let (forged_id, _) = service.artifacts.publish_evidence(&forged).unwrap();
    let fake_job = "7".repeat(64);
    service
        .jobs
        .enqueue("joint-gate-malformed-root".into(), fake_job.clone())
        .unwrap();
    service
        .jobs
        .update(&fake_job, jobs::State::Completed, Some(forged_id), None)
        .unwrap();
    for kind in [ResearchResultView::Summary, ResearchResultView::Export] {
        assert_eq!(
            service
                .research(ResearchRequest::Result {
                    job_id: fake_job.clone(),
                    cursor: None,
                    limit: 8,
                    view: kind,
                })
                .await
                .unwrap_err(),
            "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
        );
    }
    let mut economic: Value = service.artifacts.read_evidence_json(&good_id).unwrap();
    economic["train_summary"]["final_cash_exact"] = json!("999999");
    let (economic_id, _) = service.artifacts.publish_evidence(&economic).unwrap();
    let economic_job = "6".repeat(64);
    service
        .jobs
        .enqueue("joint-gate-forged-economics".into(), economic_job.clone())
        .unwrap();
    service
        .jobs
        .update(
            &economic_job,
            jobs::State::Completed,
            Some(economic_id),
            None,
        )
        .unwrap();
    assert_eq!(
        service
            .research(ResearchRequest::Result {
                job_id: economic_job,
                cursor: None,
                limit: 8,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap_err(),
        "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH"
    );
    // A fully SHA-valid replacement trace with a false historical gate is
    // still economically forged. Export must regenerate every closed graph
    // decision from both pinned datasets before asserting semantic proof.
    let mut forged_trace_root: Value = service.artifacts.read_evidence_json(&good_id).unwrap();
    let trace_id = forged_trace_root["gate_decisions_artifact"]
        .as_str()
        .unwrap();
    let mut trace: Value = service.artifacts.read_evidence_json(trace_id).unwrap();
    trace[2]["secondary_signal"] = json!(0.0);
    trace[2]["combined_signal"] = json!(0.0);
    trace[2]["target"]["primary_bps"] = json!(0);
    trace[2]["target"]["secondary_bps"] = json!(0);
    let (forged_trace_id, _) = service.artifacts.publish_evidence(&trace).unwrap();
    forged_trace_root["gate_decisions_artifact"] = json!(forged_trace_id);
    let (forged_trace_root_id, _) = service
        .artifacts
        .publish_evidence(&forged_trace_root)
        .unwrap();
    let trace_job = "5".repeat(64);
    service
        .jobs
        .enqueue("joint-gate-forged-trace".into(), trace_job.clone())
        .unwrap();
    service
        .jobs
        .update(
            &trace_job,
            jobs::State::Completed,
            Some(forged_trace_root_id),
            None,
        )
        .unwrap();
    assert_eq!(
        service
            .research(ResearchRequest::Result {
                job_id: trace_job,
                cursor: None,
                limit: 8,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap_err(),
        "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
    );
    let initial_jobs = service.jobs.snapshot().len();
    let (usdc, _) = publish(&service, "ETH-USDC", &second);
    let wrong_quote = request(
        "joint-gate-wrong-quote-v1",
        &btc,
        &usdc,
        JointBooleanGate::And,
    );
    assert!(!wrong_quote.valid());
    assert!(
        service
            .research(wrong_quote)
            .await
            .unwrap_err()
            .contains("QUOTE_CURRENCY_MISMATCH")
    );
    let mut different_grid = request(
        "joint-gate-wrong-timeframe-v1",
        &btc,
        &eth,
        JointBooleanGate::And,
    );
    if let ResearchRequest::JointGatePortfolioBacktest { secondary, .. } = &mut different_grid {
        secondary.timeframe_ms *= 5;
        // Keep the modified port itself aligned so admission reaches the
        // cross-port EXACT_GRID_REQUIRED rule, not its earlier range check.
        secondary.end_ms = 45 * TF;
    }
    assert!(!different_grid.valid());
    assert!(
        service
            .research(different_grid)
            .await
            .unwrap_err()
            .contains("EXACT_GRID_REQUIRED")
    );
    let mut leveraged = request(
        "joint-gate-leverage-rejected-v1",
        &btc,
        &eth,
        JointBooleanGate::And,
    );
    if let ResearchRequest::JointGatePortfolioBacktest { targets, .. } = &mut leveraged {
        targets.on_true.primary_bps = 8_000;
        targets.on_true.secondary_bps = 6_000;
    }
    assert!(!leveraged.valid());
    assert!(
        service
            .research(leveraged)
            .await
            .unwrap_err()
            .contains("LEVERAGE_FORBIDDEN")
    );
    assert_eq!(service.jobs.snapshot().len(), initial_jobs);
    // Any changed page byte breaks immutable source checksums at admission;
    // the failed request cannot produce a new job or fall back to HTTP.
    std::fs::write(eth_page, b"not a SHA-valid pinned OHLCV chunk").unwrap();
    let error = service
        .research(request(
            "joint-gate-bad-source-sha-v1",
            &btc,
            &eth,
            JointBooleanGate::And,
        ))
        .await
        .unwrap_err();
    assert!(
        [
            "PINNED_DATASET_INVALID",
            "ARTIFACT_CORRUPT",
            "DATASET_ARTIFACT_CORRUPT"
        ]
        .iter()
        .any(|expected| error.contains(expected)),
        "unexpected source checksum failure: {error}"
    );
    assert_eq!(service.jobs.snapshot().len(), initial_jobs);
    assert!(transport.routes.lock().unwrap().is_empty());
    drain(&service).await;
    drop(service);
    cleanup(root);
}

#[tokio::test]
async fn replay_semantic_export_survives_research_restart_and_queued_cancel_has_no_root() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (first, second) = oscillating();
    let (btc, _) = publish(&service, "BTC-USDT", &first);
    let (eth, _) = publish(&service, "ETH-USDT", &second);
    let (job, manifest_id) = completed(
        &service,
        request(
            "joint-gate-restart-export-v1",
            &btc,
            &eth,
            JointBooleanGate::Or,
        ),
    )
    .await;
    service.pin_job(&job, true).unwrap();
    drain(&service).await;
    drop(service);
    let restarted = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let export = view(&restarted, &job, ResearchResultView::Export, None, 8).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["gate_provenance_verified"], true);
    assert_eq!(
        export["integrity"]["semantic_reexecution_windows_verified"],
        2
    );
    assert_eq!(export["metadata"]["result_id"], manifest_id);

    // Keep both existing heavy permits occupied so a newly admitted action
    // cannot begin replay before its explicit cancellation is durably fenced.
    let held = restarted.heavy.clone().acquire_many_owned(2).await.unwrap();
    let cancel_key = "joint-gate-queued-cancel-v1";
    let cancelled_id = restarted
        .research(request(cancel_key, &btc, &eth, JointBooleanGate::And))
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cancelled = restarted
        .research(ResearchRequest::Cancel {
            job_id: cancelled_id.clone(),
            idempotency_key: "joint-gate-cancel-token-v1".into(),
        })
        .await
        .unwrap();
    assert_eq!(cancelled["state"], "cancelled");
    drop(held);
    drain(&restarted).await;
    let durable = restarted.jobs.get(&cancelled_id).unwrap();
    assert_eq!(durable.state, jobs::State::Cancelled);
    assert!(
        durable.artifact.is_none(),
        "cancelled queue must publish no root"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(restarted);
    cleanup(root);
}

#[test]
fn independent_unknown_hold_is_not_false_liquidation_or_no_trade_warmup() {
    use okx_research::portfolio_replay::{
        PortfolioReplayRules, PortfolioTargetExposure, replay_portfolio,
    };
    let first = (0..8).map(|i| bar(i, 100.0, 100.0)).collect::<Vec<_>>();
    let second = (0..8).map(|i| bar(i, 50.0, 50.0)).collect::<Vec<_>>();
    let targets = vec![
        PortfolioTargetExposure::NoTrade,
        PortfolioTargetExposure::SetWeights {
            primary_bps: 4_000,
            secondary_bps: 3_000,
        },
        PortfolioTargetExposure::Unknown {
            reason: "SECONDARY_NATIVE_GRAPH_UNAVAILABLE".into(),
        },
        PortfolioTargetExposure::Unknown {
            reason: "SECONDARY_NATIVE_GRAPH_UNAVAILABLE".into(),
        },
        // This is a *known* false target and must explicitly sell to cash.
        PortfolioTargetExposure::SetWeights {
            primary_bps: 0,
            secondary_bps: 0,
        },
        PortfolioTargetExposure::NoTrade,
        PortfolioTargetExposure::NoTrade,
        PortfolioTargetExposure::NoTrade,
    ];
    let result = replay_portfolio(
        &first,
        &second,
        &targets,
        &PortfolioReplayRules {
            primary_lot_size: "0.0001".into(),
            secondary_lot_size: "0.0001".into(),
            min_notional_quote: "1".into(),
        },
        0.0,
        0.0,
        TF,
        1,
        8,
        &|| false,
    )
    .unwrap();
    let ledger = serde_json::to_value(result).unwrap();
    let trades = ledger["trades"].as_array().unwrap();
    assert_eq!(trades.len(), 4);
    assert_eq!(trades[0]["time_ms"], 2 * TF);
    assert_eq!(trades[1]["time_ms"], 2 * TF);
    assert_eq!(trades[2]["time_ms"], 5 * TF);
    assert_eq!(trades[3]["time_ms"], 5 * TF);
    assert_eq!(trades[0]["side"], "buy");
    assert_eq!(trades[2]["side"], "sell");
    assert_eq!(ledger["summary"]["unknown_decisions"], 2);
    assert!(ledger["summary"]["no_trade_decisions"].as_u64().unwrap() >= 1);
    assert_cash_inventory_and_next_open(&ledger, &first, &second, 0, 0);
    // The exact first post-UNKNOWN mark retains both positions unchanged.
    assert!(decimal(&ledger["equity"][3]["primary_base_exact"]) > Decimal::ZERO);
    assert!(decimal(&ledger["equity"][3]["secondary_base_exact"]) > Decimal::ZERO);
    assert_eq!(ledger["summary"]["final_cash_exact"], "10000");
}
