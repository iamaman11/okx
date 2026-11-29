//! P1-B1 live owner envelope, synthetic SHA-pinned source files only.
//! No exchange client is permitted to receive any request in this suite.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;

fn publish_port(service: &AnalyticsService, instrument: &str, prices: &[f64]) -> JointPinnedPort {
    let bars = prices.iter().enumerate().map(|(index, price)| replay::Bar {
        time: index as u64 * TF, open: *price, high: *price, low: *price,
        close: *price, volume: 10.0, funding_rate: None,
    }).collect::<Vec<_>>();
    let (chunk, _) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut checksum = ChunkedDataHash::new(bars.len());
    checksum.update(&bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let end_ms = TF * bars.len() as u64;
    let (artifact_id, _) = service.artifacts.publish_evidence(&json!({
        "schema":pinned_dataset::DATASET_SCHEMA,
        "instrument":instrument,
        "timeframe_ms":TF,
        "start_ms":0,
        "end_ms":end_ms,
        "bar_count":bars.len(),
        "dataset_hash":checksum.finish().unwrap(),
        "chunks":[chunk],
        "bar_time_basis":"utc_open_ms",
        "volume_unit":"base_asset",
        "source":{
            "venue":"okx", "kind":pinned_dataset::SOURCE_KIND,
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
    })).unwrap();
    JointPinnedPort {instrument:instrument.into(),timeframe_ms:TF,
        start_ms:0,end_ms,artifact_id}
}

fn request(primary: JointPinnedPort, secondary: JointPinnedPort) -> ResearchRequest {
    ResearchRequest::SpotPortfolioBacktest {
        idempotency_key:"spot_portfolio_b1_end_to_end".into(),
        primary, secondary,
        initial_cash_exact:"1000".into(),
        taker_fee_bps:0,slippage_bps:0,
        targets:vec![SpotPortfolioTarget {decision_ms:TF,primary_bps:5000,secondary_bps:5000}],
        data_mode:ResearchDataMode::Counterfactual,
    }
}

async fn page(service: &AnalyticsService, id: &str, view: ResearchResultView,
    cursor: Option<String>, limit: u16) -> Value {
    service.research(ResearchRequest::Result {
        job_id:id.into(),cursor,view,limit,
    }).await.unwrap()
}

#[tokio::test]
async fn two_spot_jobs_reconcile_and_keep_signed_pages_and_source_graph() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let primary = publish_port(&service,"BTC-USDT", &[100.0,100.0,110.0,110.0]);
    let secondary = publish_port(&service,"ETH-USDT", &[200.0,200.0,200.0,200.0]);
    let req = request(primary.clone(),secondary.clone());
    let job_id = service.research(req.clone()).await.unwrap()["id"].as_str().unwrap().to_owned();
    assert_eq!(service.research(req).await.unwrap()["id"],job_id);
    let artifact = tokio::time::timeout(Duration::from_secs(15),async {
        loop {
            let job = service.jobs.get(&job_id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed|jobs::State::Cancelled|jobs::State::Interrupted =>
                    panic!("portfolio Research job failed: {:?}",job.error),
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    }).await.unwrap();
    let saved:Value=service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(saved["kind"],"spot_portfolio_backtest");
    assert_eq!(saved["total_fills"],2);
    assert_eq!(saved["total_marks"],4);
    assert_eq!(saved["summary"]["net_pnl_exact"],"50");
    assert_eq!(saved["trading_authority"],false);
    assert_eq!(saved["historical_publication_verified"],false);
    let mut reachable=std::collections::BTreeSet::new();
    service.artifact_graph(&artifact,&mut reachable).unwrap();
    for id in [&primary.artifact_id,&secondary.artifact_id,
        saved["equity_artifact"].as_str().unwrap(),
        saved["fills_artifact"].as_str().unwrap()] {
        assert!(reachable.contains(id),"missing reachable evidence {id}");
    }
    let summary=page(&service,&job_id,ResearchResultView::Summary,None,50).await;
    assert_eq!(summary["summary"]["ending_equity_exact"],"1050");
    let first=page(&service,&job_id,ResearchResultView::Equity,None,1).await;
    assert_eq!(first["rows"].as_array().unwrap().len(),1);
    let next=first["next_cursor"].as_str().unwrap();
    assert!(next.starts_with("r1."));
    let second=page(&service,&job_id,ResearchResultView::Equity,Some(next.into()),1).await;
    assert_eq!(second["rows"][0]["closed_ms"],2*TF);
    assert_eq!(service.research(ResearchRequest::Result {
        job_id:job_id.clone(),cursor:Some(next.into()),view:ResearchResultView::Trades,
        limit:1,
    }).await.unwrap_err(),"CURSOR_MISMATCH");
    let fills=page(&service,&job_id,ResearchResultView::Trades,None,50).await;
    assert_eq!(fills["rows"].as_array().unwrap().len(),2);
    assert!(fills["rows"].as_array().unwrap().iter().all(|row|row["execution_ms"]==TF));
    let export=page(&service,&job_id,ResearchResultView::Export,None,50).await;
    assert_eq!(export["integrity"]["source_sha256_verified"],true);
    assert_eq!(export["integrity"]["ledger_pages_sha256_verified"],true);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"],false);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
