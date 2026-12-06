//! P1-C2 independent, SHA-pinned portfolio anchor transfer integration.
//!
//! None of these expected cash, inventory or NAV numbers are obtained from
//! the production money helpers. In particular, a later target's profitable
//! alternative must never alter the last P1-C1 train-only selection.

use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use okx_research_protocol::strategy_contract::GraphSignalSpec;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{str::FromStr, time::Duration};

const TF: u64 = 60_000;
const ANCHOR_BARS: usize = 160;

fn bar(index: usize, open: f64, close: f64) -> replay::Bar {
    replay::Bar {
        time: index as u64 * TF,
        open,
        high: open.max(close),
        low: open.min(close),
        close,
        volume: 100.0,
        funding_rate: None,
    }
}

/// Chronological anchor with an unambiguously profitable BTC-only train
/// candidate and a flat ETH-only alternative. Last-fold selection is known
/// without inspecting the production selector's output to calculate it.
fn anchor_bars() -> (Vec<replay::Bar>, Vec<replay::Bar>) {
    let first = (0..ANCHOR_BARS)
        .map(|i| {
            let price = 100.0 + i as f64 * 0.5;
            bar(i, price, price)
        })
        .collect();
    let second = (0..ANCHOR_BARS).map(|i| bar(i, 50.0, 50.0)).collect();
    (first, second)
}

/// On the first target decision close, prices are 100/50; its next open is
/// also 100/50. Later closes are fixed so all profit is hand-computable:
/// 100 BTC × next_btc plus 0 quote cash for a frozen all-BTC allocation.
fn target_bars(
    start: usize,
    len: usize,
    next_btc: f64,
    next_eth: f64,
) -> (Vec<replay::Bar>, Vec<replay::Bar>) {
    assert!(len >= 32);
    let first = (0..len)
        .map(|i| {
            if i == 0 {
                bar(start + i, 100.0, 100.0)
            } else if i == 1 {
                bar(start + i, 100.0, next_btc)
            } else {
                bar(start + i, next_btc, next_btc)
            }
        })
        .collect();
    let second = (0..len)
        .map(|i| {
            if i == 0 {
                bar(start + i, 50.0, 50.0)
            } else if i == 1 {
                bar(start + i, 50.0, next_eth)
            } else {
                bar(start + i, next_eth, next_eth)
            }
        })
        .collect();
    (first, second)
}

fn cost_gap_bars(start: usize, len: usize) -> (Vec<replay::Bar>, Vec<replay::Bar>) {
    let series = (0..len)
        .map(|i| {
            if i == 0 {
                bar(start + i, 100.0, 100.0)
            } else {
                bar(start + i, 200.0, 200.0)
            }
        })
        .collect::<Vec<_>>();
    (series.clone(), series)
}

fn source(
    service: &AnalyticsService,
    instrument: &str,
    observations: &[replay::Bar],
) -> JointPinnedPort {
    assert!(!observations.is_empty());
    for (index, bar) in observations.iter().enumerate() {
        assert_eq!(bar.time, observations[0].time + index as u64 * TF);
    }
    let (page, _) = service.artifacts.publish_evidence(&observations).unwrap();
    let mut digest = ChunkedDataHash::new(observations.len());
    digest.update(observations).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let start_ms = observations[0].time;
    let end_ms = start_ms + observations.len() as u64 * TF;
    let (artifact_id, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":pinned_dataset::DATASET_SCHEMA,
            "instrument":instrument,
            "timeframe_ms":TF,"start_ms":start_ms,"end_ms":end_ms,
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
        start_ms,
        end_ms,
        artifact_id,
    }
}

fn pinned_pair(
    service: &AnalyticsService,
    first: &[replay::Bar],
    second: &[replay::Bar],
) -> PortfolioTransferTarget {
    PortfolioTransferTarget {
        primary: source(service, "BTC-USDT", first),
        secondary: source(service, "ETH-USDT", second),
    }
}

fn graph() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{
            "version":"okx.market.composition/v1",
            "steps":[{
                "id":"above_zero","op":"greater_than",
                "input":"close","threshold":0
            }],
            "result_steps":["above_zero"]
        },
        "signal_step":"above_zero",
        "target_if_true":1,"target_if_false":0,"missing":"hold"
    }))
    .unwrap()
}

fn weights(primary: u16, secondary: u16) -> (PortfolioSignalWeights, PortfolioSignalWeights) {
    (
        PortfolioSignalWeights {
            on_true_bps: primary,
            on_false_bps: 0,
        },
        PortfolioSignalWeights {
            on_true_bps: secondary,
            on_false_bps: 0,
        },
    )
}

#[allow(clippy::too_many_arguments)] // Explicit independent fixture inputs.
fn anchor_request(
    key: &str,
    first: JointPinnedPort,
    second: JointPinnedPort,
    base: (u16, u16),
    alternative: (u16, u16),
    lot: &str,
    fee_bps: f64,
    slip_bps: f64,
) -> ResearchRequest {
    let (primary_weights, secondary_weights) = weights(base.0, base.1);
    let (alternative_primary, alternative_secondary) = weights(alternative.0, alternative.1);
    ResearchRequest::PortfolioBacktest {
        idempotency_key: key.into(),
        primary: first,
        secondary: second,
        primary_graph: Box::new(graph()),
        secondary_graph: Box::new(graph()),
        primary_weights,
        secondary_weights,
        rules: PortfolioExecutionRules {
            primary_lot_size: lot.into(),
            secondary_lot_size: lot.into(),
            min_notional_quote: "0.01".into(),
        },
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: fee_bps,
            slippage_bps: slip_bps,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        validation: Some(PortfolioValidationSpec::ExpandingWalkForward {
            train_fraction_bps: 5000,
            folds: 2,
            candidates: vec![PortfolioWeightCandidate {
                id: "alternative".into(),
                primary_weights: alternative_primary,
                secondary_weights: alternative_secondary,
            }],
        }),
    }
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let job_id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("P1-C2 worker failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (job_id, artifact)
}

// A Completed job is persisted before the asynchronous Research runner
// releases its exclusive SQLite handle. On Windows this must be drained
// before attempting to remove a fixture directory. Retrying the OS's
// transient sharing-violation is the established Research-test convention.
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
    .expect("research drain");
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

async fn anchor(
    service: &AnalyticsService,
    key: &str,
    base: (u16, u16),
    alternative: (u16, u16),
    lot: &str,
    fee_bps: f64,
    slip_bps: f64,
) -> CompareResultRef {
    let (btc, eth) = anchor_bars();
    let request = anchor_request(
        key,
        source(service, "BTC-USDT", &btc),
        source(service, "ETH-USDT", &eth),
        base,
        alternative,
        lot,
        fee_bps,
        slip_bps,
    );
    assert!(request.valid());
    let (job_id, result_id) = completed(service, request).await;
    CompareResultRef { job_id, result_id }
}

fn transfer_request(
    key: &str,
    anchor: CompareResultRef,
    targets: Vec<PortfolioTransferTarget>,
) -> ResearchRequest {
    ResearchRequest::PortfolioAnchorTransfer {
        idempotency_key: key.into(),
        anchor,
        targets,
    }
}

async fn result_page(
    service: &AnalyticsService,
    job_id: &str,
    view: ResearchResultView,
    cursor: Option<String>,
    limit: u16,
) -> Result<Value, String> {
    service
        .research(ResearchRequest::Result {
            job_id: job_id.into(),
            cursor,
            limit,
            view,
        })
        .await
}

#[tokio::test]
async fn two_later_pairs_freeze_last_train_winner_even_when_eth_wins_in_target() {
    let transport = RecordedGet::new(vec![]);
    let (temp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = anchor(
        &service,
        "transfer-anchor-two",
        (10_000, 0),
        (0, 10_000),
        "1",
        0.0,
        0.0,
    )
    .await;
    let anchor_root: Value = service
        .artifacts
        .read_evidence_json(&anchor.result_id)
        .unwrap();
    assert_eq!(anchor_root["computed"]["folds"][1]["selected_id"], "base");

    let (first_btc, first_eth) = target_bars(ANCHOR_BARS, 64, 90.0, 60.0);
    let (next_btc, next_eth) = target_bars(ANCHOR_BARS + 64, 73, 120.0, 40.0);
    let query = transfer_request(
        "transfer-later-two",
        anchor.clone(),
        vec![
            pinned_pair(&service, &first_btc, &first_eth),
            pinned_pair(&service, &next_btc, &next_eth),
        ],
    );
    assert!(query.valid());
    let (job_id, result_id) = completed(&service, query).await;
    let root: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    assert_eq!(root["kind"], "portfolio_anchor_transfer");
    assert_eq!(
        root["schema"],
        "okx.research.spot-portfolio-anchor-transfer/v1"
    );
    assert_eq!(root["anchor"]["selected_id"], "base");
    assert_eq!(root["historical_publication_verified"], false);
    assert_eq!(root["trading_authority"], false);
    assert_eq!(root["side_effects"], "none");
    assert_eq!(root["target_artifacts"].as_array().unwrap().len(), 2);
    let rows = root["computed"]["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["selected_id"], "base");
    assert_eq!(rows[1]["selected_id"], "base");
    assert_eq!(rows[0]["selected_summary"]["net_pnl_exact"], "-1000");
    assert_eq!(rows[1]["selected_summary"]["net_pnl_exact"], "2000");
    assert_eq!(rows[0]["buy_hold_summary"]["net_pnl_exact"], "500");
    assert_eq!(rows[0]["cash_return_fraction"], 0.0);

    // Independent balance-sheet oracle. At previous close 100/50, selected
    // 100% BTC buys exactly 100 BTC at NEXT open 100, paying no fee.
    // First target then marks BTC at 90: 100*90+0=9000, whereas ETH rises
    // to 60. Re-selecting on the future would have chosen profitable ETH.
    let first_leaf: Value = service
        .artifacts
        .read_evidence_json(root["target_artifacts"][0].as_str().unwrap())
        .unwrap();
    assert_eq!(
        first_leaf["selected"]["summary"]["initial_nav_exact"],
        "10000"
    );
    assert_eq!(
        first_leaf["selected"]["summary"]["final_primary_base_exact"],
        "100"
    );
    assert_eq!(
        first_leaf["selected"]["summary"]["final_secondary_base_exact"],
        "0"
    );
    assert_eq!(first_leaf["selected"]["summary"]["final_cash_exact"], "0");
    assert_eq!(first_leaf["selected"]["summary"]["fees_exact"], "0");
    assert_eq!(first_leaf["selected"]["summary"]["final_nav_exact"], "9000");
    assert_eq!(
        first_leaf["selected"]["trades"][0]["time_ms"],
        (ANCHOR_BARS as u64 + 1) * TF
    );
    assert_eq!(first_leaf["selected"]["trades"][0]["quantity_exact"], "100");
    assert_eq!(
        first_leaf["selected"]["trades"][0]["execution_price_exact"],
        "100"
    );
    assert_eq!(
        first_leaf["buy_hold"]["summary"]["final_nav_exact"],
        "10500"
    );
    assert_eq!(
        first_leaf["buy_hold"]["summary"]["final_primary_base_exact"],
        "50"
    );
    assert_eq!(
        first_leaf["buy_hold"]["summary"]["final_secondary_base_exact"],
        "100"
    );

    let second_leaf: Value = service
        .artifacts
        .read_evidence_json(root["target_artifacts"][1].as_str().unwrap())
        .unwrap();
    assert_eq!(
        second_leaf["selected"]["summary"]["initial_nav_exact"],
        "10000"
    );
    assert_eq!(
        second_leaf["selected"]["summary"]["final_nav_exact"],
        "12000"
    );
    assert_eq!(
        second_leaf["selected"]["summary"]["final_primary_base_exact"],
        "100"
    );
    assert_eq!(second_leaf["selected"]["summary"]["final_cash_exact"], "0");
    assert!(first_leaf["stress"].as_array().unwrap().len() >= 3);

    let summary = result_page(&service, &job_id, ResearchResultView::Summary, None, 10)
        .await
        .unwrap();
    assert_eq!(summary["view"], "summary");
    let export = result_page(&service, &job_id, ResearchResultView::Export, None, 10)
        .await
        .unwrap();
    assert_eq!(export["view"], "export");
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(export["integrity"]["operation_revisions_verified"], true);
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(temp, service).await;
}

#[tokio::test]
async fn four_unequal_later_periods_have_independent_cash_and_no_future_suffix_leakage() {
    let transport = RecordedGet::new(vec![]);
    let (temp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = anchor(
        &service,
        "transfer-anchor-four",
        (10_000, 0),
        (0, 10_000),
        "1",
        0.0,
        0.0,
    )
    .await;
    let lengths = [45_usize, 60, 52, 81];
    let mut start = ANCHOR_BARS;
    let mut pairs = Vec::new();
    for (i, len) in lengths.into_iter().enumerate() {
        let (btc, eth) = target_bars(start, len, 90.0 + i as f64 * 10.0, 60.0 - i as f64 * 3.0);
        pairs.push(pinned_pair(&service, &btc, &eth));
        start += len;
    }
    let (_, original_result) = completed(
        &service,
        transfer_request("transfer-four-original", anchor.clone(), pairs.clone()),
    )
    .await;
    let before: Value = service
        .artifacts
        .read_evidence_json(&original_result)
        .unwrap();
    let reports = before["computed"]["targets"].as_array().unwrap();
    assert_eq!(reports.len(), 4);
    for (index, report) in reports.iter().enumerate() {
        let scored = report["scored_bars"].as_u64().unwrap();
        assert!(scored >= 30 && scored <= lengths[index] as u64);
        assert_eq!(report["selected_id"], "base");
        let child: Value = service
            .artifacts
            .read_evidence_json(before["target_artifacts"][index].as_str().unwrap())
            .unwrap();
        assert_eq!(child["selected"]["summary"]["initial_nav_exact"], "10000");
        let balance = Decimal::from_str(
            child["selected"]["summary"]["final_cash_exact"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(balance >= Decimal::ZERO);
    }
    assert_ne!(reports[0]["scored_bars"], reports[3]["scored_bars"]);

    // Alter only a later SHA-pinned target. The first three earlier economic
    // reports and frozen anchor must remain exactly byte-identical.
    let last = &pairs[3];
    let start_bar = (last.primary.start_ms / TF) as usize;
    let (poison_btc, poison_eth) = target_bars(start_bar, lengths[3], 55.0, 75.0);
    pairs[3] = pinned_pair(&service, &poison_btc, &poison_eth);
    let (_, changed_result) = completed(
        &service,
        transfer_request("transfer-four-future-poison", anchor, pairs),
    )
    .await;
    let after: Value = service
        .artifacts
        .read_evidence_json(&changed_result)
        .unwrap();
    assert_eq!(before["anchor"], after["anchor"]);
    for index in 0..3 {
        assert_eq!(
            before["computed"]["targets"][index],
            after["computed"]["targets"][index]
        );
        assert_eq!(
            before["target_artifacts"][index],
            after["target_artifacts"][index]
        );
    }
    assert_ne!(
        before["computed"]["targets"][3],
        after["computed"]["targets"][3]
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(temp, service).await;
}

#[tokio::test]
async fn foreign_overlap_and_tampered_sha_or_anchor_root_are_refused_before_work() {
    let transport = RecordedGet::new(vec![]);
    let (temp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = anchor(
        &service,
        "transfer-anchor-negative",
        (10_000, 0),
        (0, 10_000),
        "1",
        0.0,
        0.0,
    )
    .await;
    let (first, second) = target_bars(ANCHOR_BARS, 60, 90.0, 60.0);
    let accepted = pinned_pair(&service, &first, &second);
    let (later_first, later_second) = target_bars(ANCHOR_BARS + 60, 61, 120.0, 40.0);
    let later = pinned_pair(&service, &later_first, &later_second);

    let overlap_start = ANCHOR_BARS - 1;
    let (overlap_btc, overlap_eth) = target_bars(overlap_start, 60, 90.0, 60.0);
    let overlapping = pinned_pair(&service, &overlap_btc, &overlap_eth);
    assert!(
        service
            .research(transfer_request(
                "transfer-negative-anchor-overlap",
                anchor.clone(),
                vec![overlapping, later.clone()]
            ))
            .await
            .is_err()
    );

    let (foreign_btc, _) = target_bars(ANCHOR_BARS, 60, 90.0, 60.0);
    let mut foreign = accepted.clone();
    foreign.primary = source(&service, "XRP-USDT", &foreign_btc);
    assert!(
        service
            .research(transfer_request(
                "transfer-negative-foreign-symbol",
                anchor.clone(),
                vec![foreign, later.clone()]
            ))
            .await
            .is_err()
    );

    let mut bad_sha = accepted.clone();
    bad_sha.primary.artifact_id = format!("sha256:{}", "f".repeat(64));
    assert!(
        service
            .research(transfer_request(
                "transfer-negative-forged-sha",
                anchor.clone(),
                vec![bad_sha, later.clone()]
            ))
            .await
            .is_err()
    );

    // A valid SHA artifact is not a valid anchor merely because it is a
    // manifest: the completed job must bind exactly its original result ID.
    let forged_root = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"portfolio_validation", "selected_id":"alternative"
        }))
        .unwrap()
        .0;
    let wrong_anchor = CompareResultRef {
        job_id: anchor.job_id,
        result_id: forged_root,
    };
    assert!(
        service
            .research(transfer_request(
                "transfer-negative-forged-root",
                wrong_anchor,
                vec![accepted, later]
            ))
            .await
            .is_err()
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(temp, service).await;
}

#[tokio::test]
async fn inherited_microlot_fee_slippage_repeats_closed_form_money_oracle() {
    let transport = RecordedGet::new(vec![]);
    let (temp, service) = artifact_job_fixtures::service_with_source(transport.client());
    // The anchor's 50/50 allocation beats all-cash on two rising assets.
    // Target data are constructed independently and contain an adverse 2x
    // execution-open gap: the production ledger must do the original
    // shared-cash pro-rata sizing at fixed anchor costs/rules.
    let anchor = anchor(
        &service,
        "transfer-anchor-money",
        (5000, 5000),
        (0, 0),
        "0.001",
        37.0,
        13.0,
    )
    .await;
    let (first, second) = cost_gap_bars(ANCHOR_BARS, 50);
    let (next_btc, next_eth) = target_bars(ANCHOR_BARS + 50, 55, 110.0, 50.0);
    let (_, result_id) = completed(
        &service,
        transfer_request(
            "transfer-money-oracle",
            anchor,
            vec![
                pinned_pair(&service, &first, &second),
                pinned_pair(&service, &next_btc, &next_eth),
            ],
        ),
    )
    .await;
    let root: Value = service.artifacts.read_evidence_json(&result_id).unwrap();
    assert_eq!(root["anchor"]["selected_id"], "base");
    let first_leaf: Value = service
        .artifacts
        .read_evidence_json(root["target_artifacts"][0].as_str().unwrap())
        .unwrap();
    let summary = &first_leaf["selected"]["summary"];
    // Independent fixed-point cash identity, copied from hand arithmetic:
    // each intended 50 units @ previous close=100; execution @ 200.26 with
    // 37 bps fee; common scaling + floor lot0.001 buys 24.875 each.
    // Each notional=4981.4675, fee=18.43142975, total spend=9999.7978595.
    assert_eq!(summary["final_primary_base_exact"], "24.875");
    assert_eq!(summary["final_secondary_base_exact"], "24.875");
    assert_eq!(summary["fees_exact"], "36.8628595");
    assert_eq!(summary["final_cash_exact"], "0.2021405");
    assert_eq!(summary["final_nav_exact"], "9950.2021405");
    assert_eq!(summary["net_pnl_exact"], "-49.7978595");
    for fill in first_leaf["selected"]["trades"].as_array().unwrap() {
        assert_eq!(fill["quantity_exact"], "24.875");
        assert_eq!(fill["execution_price_exact"], "200.26");
        assert_eq!(fill["notional_exact"], "4981.4675");
        assert_eq!(fill["fee_exact"], "18.43142975");
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(temp, service).await;
}

#[tokio::test]
async fn signed_trade_and_equity_pagination_rejects_forged_cursor() {
    let transport = RecordedGet::new(vec![]);
    let (temp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = anchor(
        &service,
        "transfer-anchor-pagination",
        (10_000, 0),
        (0, 10_000),
        "1",
        0.0,
        0.0,
    )
    .await;
    let (btc_a, eth_a) = target_bars(ANCHOR_BARS, 64, 90.0, 60.0);
    let (btc_b, eth_b) = target_bars(ANCHOR_BARS + 64, 70, 120.0, 40.0);
    let (job_id, _) = completed(
        &service,
        transfer_request(
            "transfer-pagination",
            anchor,
            vec![
                pinned_pair(&service, &btc_a, &eth_a),
                pinned_pair(&service, &btc_b, &eth_b),
            ],
        ),
    )
    .await;
    let first = result_page(&service, &job_id, ResearchResultView::Equity, None, 10)
        .await
        .unwrap();
    assert_eq!(first["view"], "equity");
    assert_eq!(first["returned_rows"], 10);
    assert!(first["total_rows"].as_u64().unwrap() > 10);
    let cursor = first["next_cursor"].as_str().unwrap();
    assert!(cursor.starts_with("r1."));
    let following = result_page(
        &service,
        &job_id,
        ResearchResultView::Equity,
        Some(cursor.to_owned()),
        10,
    )
    .await
    .unwrap();
    assert_eq!(following["returned_rows"], 10);
    assert_ne!(first["rows"][0], following["rows"][0]);
    let mut forged = cursor.to_owned();
    forged.push('a');
    assert_eq!(
        result_page(
            &service,
            &job_id,
            ResearchResultView::Equity,
            Some(forged),
            10
        )
        .await
        .unwrap_err(),
        "INVALID_CURSOR"
    );
    let trades = result_page(&service, &job_id, ResearchResultView::Trades, None, 10)
        .await
        .unwrap();
    assert_eq!(trades["view"], "trades");
    assert!(trades["total_rows"].as_u64().unwrap() >= 2);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(temp, service).await;
}
