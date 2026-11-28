//! P1-A3 owner acceptance of a descriptive, source-aware return residual.
//! Two pinned SPOT price streams produce only adjacent dimensionless returns;
//! no inferred hedge, future-trained beta, venue request or financial ledger.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 300_000;

fn candles(prices: &[f64], start_ms: u64, timeframe_ms: u64) -> Vec<replay::Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(index, &close)| replay::Bar {
            time: start_ms + index as u64 * timeframe_ms,
            open: close - 0.5,
            high: close + 1.0,
            low: close - 1.5,
            close,
            volume: 10.0,
            funding_rate: None,
        })
        .collect()
}

fn publish(
    service: &AnalyticsService,
    instrument: &str,
    timeframe_ms: u64,
    bars: &[replay::Bar],
) -> (JointPinnedPort, std::path::PathBuf) {
    let (page_id, page_path) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut checksum = ChunkedDataHash::new(bars.len());
    checksum.update(bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let start_ms = bars[0].time;
    let end_ms = start_ms + timeframe_ms * bars.len() as u64;
    let manifest = json!({
        "schema":pinned_dataset::DATASET_SCHEMA,
        "instrument":instrument,
        "timeframe_ms":timeframe_ms,
        "start_ms":start_ms,
        "end_ms":end_ms,
        "bar_count":bars.len(),
        "dataset_hash":checksum.finish().unwrap(),
        "chunks":[page_id],
        "bar_time_basis":"utc_open_ms",
        "volume_unit":"base_asset",
        "source":{
            "venue":"okx",
            "kind":pinned_dataset::SOURCE_KIND,
            "version":pinned_dataset::SOURCE_VERSION,
            "availability":pinned_dataset::SOURCE_AVAILABILITY,
        },
        "economic_basis":{
            "product":"spot",
            "instrument":instrument,
            "base_asset":base,
            "quote_currency":quote,
            "quantity_unit":"base_asset",
            "price_unit":"quote_currency_per_base_asset",
            "reference_time_basis":"pair_name_only_no_reference_capture",
            "replay_arithmetic":"f64_approximation",
            "historical_rules_verified":false,
            "historical_fees_verified":false,
        }
    });
    let (artifact_id, _) = service.artifacts.publish_evidence(&manifest).unwrap();
    (
        JointPinnedPort {
            instrument: instrument.into(),
            timeframe_ms,
            start_ms,
            end_ms,
            artifact_id,
        },
        page_path,
    )
}

fn study(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    beta: f64,
) -> ResearchRequest {
    ResearchRequest::PairResidualStudy {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::FixedReturnBeta { beta },
        data_mode: ResearchDataMode::Counterfactual,
    }
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("unexpected paired return residual failure: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (id, artifact)
}

async fn result(service: &AnalyticsService, id: &str, view: ResearchResultView) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: id.into(),
            cursor: None,
            limit: 50,
            view,
        })
        .await
        .unwrap()
}

fn assert_close(value: &Value, expected: f64) {
    let actual = value.as_f64().expect("numeric residual");
    assert!(
        (actual - expected).abs() < 1e-11,
        "expected={expected}, got={actual}"
    );
}

#[tokio::test]
async fn exact_native_pairs_have_dimensionless_numeric_oracle_and_immutable_export() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&[100.0, 110.0, 99.0, 108.9], 0, TF),
    );
    let (secondary, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&[200.0, 210.0, 189.0, 207.9], 0, TF),
    );
    let request = study("pair-residual-numeric-oracle", &primary, &secondary, 2.0);
    assert!(request.valid());
    let (job_id, artifact) = completed(&service, request).await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(manifest["kind"], "pair_return_residual");
    assert_eq!(
        manifest["schema"],
        "okx.research.pair-return-residual-result/v1"
    );
    assert_eq!(manifest["publication_time_verified"], false);
    assert_eq!(manifest["semantic_reexecution_verified"], false);
    assert!(manifest["summary"]["portfolio_pnl"].is_null());
    assert!(manifest["summary"]["trade_count"].is_null());

    let projected = result(&service, &job_id, ResearchResultView::Summary).await;
    let rows = projected["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(projected["model"]["kind"], "fixed_return_beta");
    assert_eq!(projected["model"]["beta"], 2.0);
    assert_eq!(
        projected["summary"]["beta_origin"],
        "caller_assumption_unverified"
    );
    assert_eq!(projected["summary"]["primary_return_unit"], "ratio");
    assert_eq!(projected["summary"]["secondary_return_unit"], "ratio");
    assert_eq!(projected["summary"]["residual_unit"], "ratio");
    assert_eq!(projected["summary"]["beta_unit"], "coefficient");
    assert_eq!(projected["summary"]["paired_returns"], 3);
    assert_eq!(projected["summary"]["unavailable_returns"], 1);
    assert_eq!(rows[0]["decision_closed_ms"], TF);
    assert_eq!(rows[0]["unavailable_reason"], "PAIR_RESIDUAL_FIRST_BAR");
    assert!(rows[0]["residual_return"].is_null());
    assert_close(&rows[1]["primary_return"], 0.1);
    assert_close(&rows[1]["secondary_return"], 0.05);
    assert_close(&rows[1]["residual_return"], 0.0);
    assert_close(&rows[2]["residual_return"], 0.1);
    assert_close(&rows[3]["residual_return"], -0.1);
    assert_close(&projected["summary"]["mean_residual"], 0.0);

    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    assert!(ancestors.contains(&primary.artifact_id));
    assert!(ancestors.contains(&secondary.artifact_id));
    for view in [
        ResearchResultView::Trades,
        ResearchResultView::Equity,
        ResearchResultView::Variants,
    ] {
        assert_eq!(
            service
                .research(ResearchRequest::Result {
                    job_id: job_id.clone(),
                    cursor: None,
                    limit: 50,
                    view,
                })
                .await
                .unwrap_err(),
            "PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED"
        );
    }
    let exported = result(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(
        exported["integrity"]["source_artifacts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        exported["integrity"]["semantic_reexecution_verified"],
        false
    );
    assert_eq!(
        exported["integrity"]["historical_publication_verified"],
        false
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let (retry_job, retry_artifact) = completed(
        &reopened,
        study("pair-residual-after-restart", &primary, &secondary, 2.0),
    )
    .await;
    assert_eq!(retry_artifact, artifact);
    let retry_result = result(&reopened, &retry_job, ResearchResultView::Summary).await;
    assert_eq!(retry_result["rows"], projected["rows"]);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn missing_exact_neighbor_breaks_adjacency_without_backfill() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&[100.0, 110.0, 99.0, 108.9, 119.79], 0, TF),
    );
    // The secondary starts at open t=2*TF: no t=TF or t=2*TF close,
    // which must invalidate the first otherwise eligible adjacent return.
    let (secondary, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&[200.0, 210.0, 189.0], 2 * TF, TF),
    );
    let (job_id, _) = completed(
        &service,
        study("pair-residual-shifted-window", &primary, &secondary, 1.0),
    )
    .await;
    let rows_value = result(&service, &job_id, ResearchResultView::Summary).await;
    let rows = rows_value["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["unavailable_reason"], "PAIR_RESIDUAL_FIRST_BAR");
    assert_eq!(
        rows[1]["unavailable_reason"],
        "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"
    );
    assert_eq!(
        rows[1]["secondary_source_gap"],
        "JOINT_NO_COMPLETED_SOURCE_BAR"
    );
    assert_eq!(
        rows[2]["unavailable_reason"],
        "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"
    );
    assert_eq!(
        rows[2]["secondary_source_gap"],
        "JOINT_NO_COMPLETED_SOURCE_BAR"
    );
    assert!(rows[2]["residual_return"].is_null());
    assert_close(&rows[3]["residual_return"], 0.05);
    assert_close(&rows[4]["residual_return"], 0.2);
    assert_eq!(rows_value["summary"]["paired_returns"], 2);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn changed_future_source_suffix_cannot_rewrite_past_residuals() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&[100.0, 110.0, 99.0, 108.9], 0, TF),
    );
    let (baseline, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&[200.0, 210.0, 189.0, 207.9], 0, TF),
    );
    let (altered, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&[200.0, 210.0, 189.0, 500.0], 0, TF),
    );
    let (id_a, _) = completed(
        &service,
        study("pair-residual-prefix-a", &primary, &baseline, 2.0),
    )
    .await;
    let (id_b, _) = completed(
        &service,
        study("pair-residual-prefix-b", &primary, &altered, 2.0),
    )
    .await;
    let rows_a = result(&service, &id_a, ResearchResultView::Summary).await;
    let rows_b = result(&service, &id_b, ResearchResultView::Summary).await;
    let a = rows_a["rows"].as_array().unwrap();
    let b = rows_b["rows"].as_array().unwrap();
    assert_eq!(&a[..3], &b[..3]);
    assert_ne!(a[3]["residual_return"], b[3]["residual_return"]);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn pair_contract_and_corrupted_sha_fail_before_job_and_venue_access() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&[100.0, 110.0, 99.0, 108.9], 0, TF),
    );
    let (secondary, page) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&[200.0, 210.0, 189.0, 207.9], 0, TF),
    );
    let (wrong_quote, _) = publish(
        &service,
        "BTC-USDC",
        TF,
        &candles(&[200.0, 210.0, 189.0, 207.9], 0, TF),
    );
    let before = service.jobs.snapshot().len();
    assert_eq!(
        service
            .research(study(
                "pair-residual-mixed-quote",
                &primary,
                &wrong_quote,
                1.0
            ))
            .await
            .unwrap_err(),
        "research.pair_residual_study.quote_currency:MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    let mut wrong_tf = secondary.clone();
    wrong_tf.timeframe_ms = 60_000;
    assert_eq!(
        service
            .research(study("pair-residual-wrong-tf", &primary, &wrong_tf, 1.0))
            .await
            .unwrap_err(),
        "research.pair_residual_study.timeframe_ms:MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    let mut non_spot = secondary.clone();
    non_spot.instrument = "BTC-USDT-SWAP".into();
    assert!(
        service
            .research(study("pair-residual-nonspot", &primary, &non_spot, 1.0))
            .await
            .unwrap_err()
            .contains("INVALID_SPOT_INSTRUMENT")
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    assert_eq!(
        service
            .research(study(
                "pair-residual-beta-invalid",
                &primary,
                &secondary,
                1_001.0
            ))
            .await
            .unwrap_err(),
        "research.pair_residual_study.model.beta:INVALID_DIMENSIONLESS_BETA"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    std::fs::write(&page, b"corrupted immutable source").unwrap();
    assert_eq!(
        service
            .research(study(
                "pair-residual-tampered-sha",
                &primary,
                &secondary,
                1.0
            ))
            .await
            .unwrap_err(),
        "PINNED_DATASET_INVALID"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
