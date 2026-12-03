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

fn train_prefix_study(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    train_fraction_bps: u16,
) -> ResearchRequest {
    ResearchRequest::PairResidualStudy {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::TrainPrefixReturnOlsV1 { train_fraction_bps },
        data_mode: ResearchDataMode::Counterfactual,
    }
}

fn train_prefix_diagnostics_study(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    train_fraction_bps: u16,
) -> ResearchRequest {
    ResearchRequest::PairResidualStudy {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps },
        data_mode: ResearchDataMode::Counterfactual,
    }
}

fn closes_from_returns(initial: f64, returns: &[f64]) -> Vec<f64> {
    let mut closes = Vec::with_capacity(returns.len() + 1);
    closes.push(initial);
    for &r in returns {
        closes.push(closes.last().copied().unwrap() * (1.0 + r));
    }
    closes
}

/// 80 closed bars: 55 return pairs in the chronological 70% train prefix.
/// The known 1-factor model has nonzero intercept and slope so a regression
/// through the origin or a future-fitted coefficient cannot pass this oracle.
fn synthetic_ols_closes_with_bars(bar_count: usize) -> (Vec<f64>, Vec<f64>) {
    assert!(bar_count >= 2);
    let secondary_returns = (0..bar_count - 1)
        .map(|index| match index % 6 {
            0 => 0.012,
            1 => -0.009,
            2 => 0.025,
            3 => -0.019,
            4 => 0.006,
            _ => -0.003,
        })
        .collect::<Vec<_>>();
    let primary_returns = secondary_returns
        .iter()
        .map(|&secondary| 0.002 + 1.75 * secondary)
        .collect::<Vec<_>>();
    (
        closes_from_returns(100.0, &primary_returns),
        closes_from_returns(200.0, &secondary_returns),
    )
}

fn synthetic_ols_closes() -> (Vec<f64>, Vec<f64>) {
    synthetic_ols_closes_with_bars(80)
}

/// Purely independent OOS oracle. The baseline mean is fixed on the first
/// `split_index - 1` adjacent training returns, never on the holdout suffix.
fn frozen_train_baseline_rms(primary_closes: &[f64], split_index: usize) -> (f64, f64) {
    let train_returns = (1..split_index)
        .map(|i| primary_closes[i] / primary_closes[i - 1] - 1.0)
        .collect::<Vec<_>>();
    let mean = train_returns.iter().sum::<f64>() / train_returns.len() as f64;
    let baseline_sse = (split_index..primary_closes.len())
        .map(|i| {
            let actual = primary_closes[i] / primary_closes[i - 1] - 1.0;
            (actual - mean).powi(2)
        })
        .sum::<f64>();
    (
        mean,
        (baseline_sse / (primary_closes.len() - split_index) as f64).sqrt(),
    )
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

    // Rehashed evidence still has to satisfy the native residual contract.
    let mut missing_null = manifest.clone();
    missing_null["summary"]
        .as_object_mut()
        .unwrap()
        .remove("portfolio_pnl");
    assert!(serde_json::from_value::<pair_contracts::ResidualRoot>(missing_null).is_err());
    let mut wrong_beta = manifest.clone();
    wrong_beta["summary"]["beta"] = json!(3.0);
    let wrong_beta: pair_contracts::ResidualRoot = serde_json::from_value(wrong_beta).unwrap();
    assert_eq!(
        pair_residual_result::validate(&wrong_beta).unwrap_err(),
        "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID"
    );
    let mut forged_rows = rows.clone();
    forged_rows[1]["residual_return"] = json!(0.25);
    let (forged_page, _) = service.artifacts.publish_evidence(&forged_rows).unwrap();
    let mut forged_root = manifest.clone();
    forged_root["row_pages"][0] = json!(forged_page);
    let forged_root: pair_contracts::ResidualRoot = serde_json::from_value(forged_root).unwrap();
    assert_eq!(
        pair_residual_result::project(
            &service.artifacts,
            &job_id,
            &artifact,
            None,
            &forged_root,
            None,
            ResearchResultView::Summary,
        )
        .unwrap_err(),
        "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID"
    );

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

#[tokio::test]
async fn train_prefix_ols_fits_only_past_then_scores_unchanged_holdout() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_ols_closes();
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));
    let (secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&secondary_closes, 0, TF));
    let mut changed_future_closes = secondary_closes.clone();
    *changed_future_closes.last_mut().unwrap() *= 1.5;
    let (changed_future, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&changed_future_closes, 0, TF),
    );

    let request = train_prefix_study("pair-ols-prefix-baseline", &primary, &secondary, 7_000);
    assert!(request.valid());
    let (job_id, artifact) = completed(&service, request).await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(manifest["kind"], "pair_return_residual");
    assert_eq!(
        manifest["schema"],
        "okx.research.pair-return-residual-result/v2"
    );
    assert_eq!(manifest["semantic_reexecution_verified"], false);
    assert_eq!(manifest["publication_time_verified"], false);
    assert_eq!(manifest["sample_scope"], "holdout_head_25_tail_25");
    assert_eq!(manifest["model"]["kind"], "train_prefix_return_ols_v1");
    assert_eq!(manifest["model"]["train_fraction_bps"], 7_000);

    let projected = result(&service, &job_id, ResearchResultView::Summary).await;
    assert_eq!(projected["summary"]["split_index"], 56);
    assert_eq!(projected["summary"]["train_valid_pairs"], 55);
    assert_eq!(projected["summary"]["holdout_paired_returns"], 24);
    assert!(projected["summary"]["fit_issue"].is_null());
    assert_close(&projected["summary"]["fitted_alpha"], 0.002);
    assert_close(&projected["summary"]["fitted_beta"], 1.75);
    let rows = projected["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 24);
    assert_eq!(rows[0]["source_index"], 56);
    assert_eq!(rows[0]["segment"], "holdout");
    assert_eq!(rows[0]["decision_closed_ms"], 57 * TF);
    for row in rows {
        assert_eq!(row["segment"], "holdout");
        assert!(row["unavailable_reason"].is_null());
        assert_close(&row["residual_return"], 0.0);
    }

    let (altered_id, altered_artifact) = completed(
        &service,
        train_prefix_study(
            "pair-ols-prefix-future-edited",
            &primary,
            &changed_future,
            7_000,
        ),
    )
    .await;
    assert_ne!(
        artifact, altered_artifact,
        "different sources must have different provenance"
    );
    let altered = result(&service, &altered_id, ResearchResultView::Summary).await;
    assert_eq!(
        projected["summary"]["fitted_alpha"], altered["summary"]["fitted_alpha"],
        "holdout suffix must not influence the fitted intercept"
    );
    assert_eq!(
        projected["summary"]["fitted_beta"], altered["summary"]["fitted_beta"],
        "holdout suffix must not influence the fitted coefficient"
    );
    let edited_rows = altered["rows"].as_array().unwrap();
    assert_eq!(
        &rows[..rows.len() - 1],
        &edited_rows[..edited_rows.len() - 1]
    );
    assert_ne!(
        rows.last().unwrap()["residual_return"],
        edited_rows.last().unwrap()["residual_return"]
    );

    let export = result(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], false);
    assert_eq!(
        export["integrity"]["source_artifacts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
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
    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    assert!(ancestors.contains(&primary.artifact_id));
    assert!(ancestors.contains(&secondary.artifact_id));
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
    let (retry_id, retry_artifact) = completed(
        &reopened,
        train_prefix_study("pair-ols-after-restart", &primary, &secondary, 7_000),
    )
    .await;
    assert_eq!(retry_artifact, artifact);
    let retry_result = result(&reopened, &retry_id, ResearchResultView::Summary).await;
    assert_eq!(retry_result["rows"], projected["rows"]);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn train_prefix_ols_rejects_invalid_admission_before_sql_or_exchange() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_ols_closes();
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));
    let (secondary, page) = publish(&service, "BTC-USDT", TF, &candles(&secondary_closes, 0, TF));
    let before = service.jobs.snapshot().len();
    for (key, bps) in [
        ("pair-ols-too-low-fraction", 4_999),
        ("pair-ols-too-high-fraction", 9_001),
    ] {
        assert_eq!(
            service
                .research(train_prefix_study(key, &primary, &secondary, bps))
                .await
                .unwrap_err(),
            "research.pair_residual_study.model.train_fraction_bps:INVALID_TRAIN_FRACTION_BPS"
        );
        assert_eq!(service.jobs.snapshot().len(), before);
    }

    // A perfectly valid pinned range cannot contain the minimum 30 adjacent
    // training pairs after the split; this is knowable before SQL admission.
    let mut short_primary = primary.clone();
    short_primary.end_ms = 40 * TF;
    let mut short_secondary = secondary.clone();
    short_secondary.end_ms = 40 * TF;
    assert_eq!(
        service
            .research(train_prefix_study(
                "pair-ols-insufficient-grid",
                &short_primary,
                &short_secondary,
                7_000
            ))
            .await
            .unwrap_err(),
        "research.pair_residual_study.model.train_fraction_bps:INSUFFICIENT_TRAIN_GRID"
    );
    assert_eq!(service.jobs.snapshot().len(), before);

    let mut wrong_quote = secondary.clone();
    wrong_quote.instrument = "BTC-USDC".into();
    assert_eq!(
        service
            .research(train_prefix_study(
                "pair-ols-wrong-quote",
                &primary,
                &wrong_quote,
                7_000
            ))
            .await
            .unwrap_err(),
        "research.pair_residual_study.quote_currency:MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);

    std::fs::write(&page, b"tampered SHA-pinned secondary page").unwrap();
    assert_eq!(
        service
            .research(train_prefix_study(
                "pair-ols-tampered-secondary",
                &primary,
                &secondary,
                7_000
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

#[tokio::test]
async fn train_prefix_ols_preserves_typed_unavailability_on_ill_conditioned_training() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, _) = synthetic_ols_closes();
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));

    // A flat secondary produces 55 valid pairs but Var(secondary_return)=0.
    // The model must never silently fit beta=0 and pretend to have a signal.
    let (flat_secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&[200.0; 80], 0, TF));
    let (flat_id, _) = completed(
        &service,
        train_prefix_study("pair-ols-zero-variance", &primary, &flat_secondary, 7_000),
    )
    .await;
    let flat = result(&service, &flat_id, ResearchResultView::Summary).await;
    assert_eq!(flat["summary"]["train_valid_pairs"], 55);
    assert_eq!(
        flat["summary"]["fit_issue"],
        "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
    );
    assert!(flat["summary"]["fitted_alpha"].is_null());
    assert!(flat["summary"]["fitted_beta"].is_null());
    assert_eq!(flat["summary"]["holdout_paired_returns"], 0);
    let flat_rows = flat["rows"].as_array().unwrap();
    assert_eq!(flat_rows.len(), 24);
    for row in flat_rows {
        assert!(row["residual_return"].is_null());
        assert_eq!(
            row["unavailable_reason"],
            "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
        );
    }

    // The contract permits a 70/30 grid with >=30 possible train pairs,
    // but an independently pinned secondary source can start much later.
    // Only 25 actual *adjacent* training pairs remain after exact-close join.
    let (_, whole_secondary) = synthetic_ols_closes();
    let (short_secondary, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&whole_secondary[30..], 30 * TF, TF),
    );
    let (short_id, _) = completed(
        &service,
        train_prefix_study(
            "pair-ols-too-few-real-pairs",
            &primary,
            &short_secondary,
            7_000,
        ),
    )
    .await;
    let short = result(&service, &short_id, ResearchResultView::Summary).await;
    assert_eq!(short["summary"]["train_valid_pairs"], 25);
    assert_eq!(
        short["summary"]["fit_issue"],
        "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
    );
    assert!(short["summary"]["fitted_beta"].is_null());
    assert!(short["summary"]["fitted_alpha"].is_null());
    for row in short["rows"].as_array().unwrap() {
        assert!(row["residual_return"].is_null());
        assert_eq!(
            row["unavailable_reason"],
            "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn train_prefix_ols_sample_shows_first_and_last_holdout_not_train_warmup() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_ols_closes_with_bars(200);
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));
    let (secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&secondary_closes, 0, TF));
    let (id, artifact) = completed(
        &service,
        train_prefix_study(
            "pair-ols-stratified-holdout-sample",
            &primary,
            &secondary,
            7_000,
        ),
    )
    .await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(manifest["sample_scope"], "holdout_head_25_tail_25");
    assert_eq!(manifest["sample_rows"], 50);
    let projected = result(&service, &id, ResearchResultView::Summary).await;
    assert_eq!(projected["summary"]["split_index"], 140);
    assert_eq!(projected["summary"]["holdout_paired_returns"], 60);
    let rows = projected["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows[0]["source_index"], 140);
    assert_eq!(rows[24]["source_index"], 164);
    assert_eq!(rows[25]["source_index"], 175);
    assert_eq!(rows[49]["source_index"], 199);
    for row in rows {
        assert_eq!(row["segment"], "holdout");
        assert_close(&row["residual_return"], 0.0);
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn train_prefix_applicability_uses_a_frozen_baseline_and_detects_oos_regime_break() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_ols_closes_with_bars(200);
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));
    let (secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&secondary_closes, 0, TF));

    // The old opt-in train-prefix model must retain its v2 shape and result.
    let (old_id, _) = completed(
        &service,
        train_prefix_study("pair-ols-v2-compat", &primary, &secondary, 7_000),
    )
    .await;
    let old = result(&service, &old_id, ResearchResultView::Summary).await;
    assert_eq!(old["schema"], "okx.research.pair-return-residual-result/v2");
    assert!(old["summary"].get("applicability").is_none());

    let (id, artifact) = completed(
        &service,
        train_prefix_diagnostics_study("pair-ols-oos-perfect", &primary, &secondary, 7_000),
    )
    .await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(
        manifest["schema"],
        "okx.research.pair-return-residual-result/v3"
    );
    assert_eq!(
        manifest["model"]["kind"],
        "train_prefix_return_ols_diagnostics_v1"
    );
    assert_eq!(manifest["semantic_reexecution_verified"], false);
    assert_eq!(manifest["publication_time_verified"], false);
    assert!(manifest["summary"]["strategy_signal"].is_null());
    assert!(manifest["summary"]["portfolio_pnl"].is_null());

    let summary = result(&service, &id, ResearchResultView::Summary).await;
    assert_eq!(summary["summary"]["split_index"], 140);
    assert_eq!(summary["summary"]["train_valid_pairs"], 139);
    assert_eq!(summary["summary"]["holdout_paired_returns"], 60);
    assert_close(&summary["summary"]["fitted_alpha"], 0.002);
    assert_close(&summary["summary"]["fitted_beta"], 1.75);
    let diagnostic = &summary["summary"]["applicability"];
    assert_eq!(diagnostic["holdout_status"], "available");
    assert_eq!(diagnostic["holdout_scored_pairs"], 60);
    assert_eq!(diagnostic["stationarity"], "not_tested");
    assert_eq!(
        diagnostic["price_cointegration"],
        "not_applicable_to_return_ols"
    );
    assert_eq!(diagnostic["trading_profitability"], "not_tested");
    assert_close(&diagnostic["train_r_squared"], 1.0);
    assert_close(&diagnostic["holdout_r_squared_vs_train_mean"], 1.0);
    let (mean, baseline_rms) = frozen_train_baseline_rms(&primary_closes, 140);
    assert_close(&diagnostic["train_mean_primary_return"], mean);
    assert_close(&diagnostic["holdout_baseline_rms"], baseline_rms);
    assert!(baseline_rms > 0.01);
    assert!(diagnostic["holdout_model_rms"].as_f64().unwrap() < 1e-11);
    assert_eq!(summary["sample_scope"], "holdout_head_25_tail_25");
    let rows = summary["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows.first().unwrap()["source_index"], 140);
    assert_eq!(rows.last().unwrap()["source_index"], 199);

    // Perturb only observations AFTER the exact split. The frozen fit and all
    // training diagnostics stay bit-for-bit identical, but holdout skill
    // becomes negative when the actual return slope reverses.
    let mut changed_primary_closes = primary_closes.clone();
    for index in 140..changed_primary_closes.len() {
        let secondary_return = secondary_closes[index] / secondary_closes[index - 1] - 1.0;
        changed_primary_closes[index] =
            changed_primary_closes[index - 1] * (1.0 + 0.002 - 1.75 * secondary_return);
    }
    let (changed_primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&changed_primary_closes, 0, TF),
    );
    let (changed_id, changed_artifact) = completed(
        &service,
        train_prefix_diagnostics_study(
            "pair-ols-oos-regime-flip",
            &changed_primary,
            &secondary,
            7_000,
        ),
    )
    .await;
    assert_ne!(artifact, changed_artifact);
    let changed = result(&service, &changed_id, ResearchResultView::Summary).await;
    let drift = &changed["summary"]["applicability"];
    assert_eq!(
        changed["summary"]["fitted_alpha"],
        summary["summary"]["fitted_alpha"]
    );
    assert_eq!(
        changed["summary"]["fitted_beta"],
        summary["summary"]["fitted_beta"]
    );
    assert_eq!(drift["train_r_squared"], diagnostic["train_r_squared"]);
    assert_eq!(
        drift["train_mean_primary_return"],
        diagnostic["train_mean_primary_return"]
    );
    assert_eq!(drift["holdout_status"], "available");
    assert!(drift["holdout_r_squared_vs_train_mean"].as_f64().unwrap() < 0.0);
    assert!(
        drift["holdout_model_rms"].as_f64().unwrap()
            > drift["holdout_baseline_rms"].as_f64().unwrap()
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    let export = result(&service, &id, ResearchResultView::Export).await;
    assert_eq!(
        export["schema"],
        "okx.research.pair-return-residual-export/v3"
    );
    assert_eq!(export["summary"]["applicability"], *diagnostic);
    assert_eq!(export["integrity"]["sample_rows_checksum_verified"], true);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], false);
    assert_eq!(
        export["integrity"]["historical_publication_verified"],
        false
    );
    assert_eq!(
        export["integrity"]["source_artifacts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let after_restart = result(&reopened, &id, ResearchResultView::Summary).await;
    assert_eq!(after_restart["summary"], summary["summary"]);
    assert_eq!(after_restart["rows"], summary["rows"]);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn train_prefix_applicability_distinguishes_short_holdout_missing_source_and_fit_failure() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_ols_closes_with_bars(200);
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&primary_closes, 0, TF));

    // The training half is numerically well-conditioned, but an 80-bar run
    // has only 24 valid holdout pairs. No precision claim about OOS R² yet.
    let (short_primary_closes, short_secondary_closes) = synthetic_ols_closes();
    let (short_primary, _) = publish(
        &service,
        "ETH-USDT",
        TF,
        &candles(&short_primary_closes, 0, TF),
    );
    let (short_secondary, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&short_secondary_closes, 0, TF),
    );
    let (short_id, _) = completed(
        &service,
        train_prefix_diagnostics_study(
            "pair-ols-short-holdout",
            &short_primary,
            &short_secondary,
            7_000,
        ),
    )
    .await;
    let short = result(&service, &short_id, ResearchResultView::Summary).await;
    let short_diagnostic = &short["summary"]["applicability"];
    assert_eq!(
        short_diagnostic["holdout_status"],
        "insufficient_holdout_pairs"
    );
    assert_eq!(short_diagnostic["holdout_scored_pairs"], 24);
    assert!(short_diagnostic["holdout_r_squared_vs_train_mean"].is_null());
    assert!(short_diagnostic["holdout_baseline_rms"].as_f64().unwrap() > 0.0);
    assert!(short_diagnostic["holdout_model_rms"].as_f64().unwrap() < 1e-11);
    assert_close(&short_diagnostic["train_r_squared"], 1.0);

    // Secondary is pinned with real train closes but has no holdout closes;
    // no forward-fill or cross-gap bridging can invent a single OOS return.
    let (train_only_secondary, _) = publish(
        &service,
        "BTC-USDT",
        TF,
        &candles(&secondary_closes[..140], 0, TF),
    );
    let (missing_id, _) = completed(
        &service,
        train_prefix_diagnostics_study(
            "pair-ols-missing-holdout",
            &primary,
            &train_only_secondary,
            7_000,
        ),
    )
    .await;
    let missing = result(&service, &missing_id, ResearchResultView::Summary).await;
    let missing_diagnostic = &missing["summary"]["applicability"];
    assert_eq!(missing["summary"]["train_valid_pairs"], 139);
    assert_eq!(missing["summary"]["holdout_paired_returns"], 0);
    assert_eq!(missing_diagnostic["holdout_scored_pairs"], 0);
    assert_eq!(
        missing_diagnostic["holdout_status"],
        "insufficient_holdout_pairs"
    );
    assert!(missing_diagnostic["holdout_baseline_rms"].is_null());
    assert!(missing_diagnostic["holdout_model_rms"].is_null());
    assert!(missing_diagnostic["holdout_r_squared_vs_train_mean"].is_null());
    let first_row = &missing["rows"].as_array().unwrap()[0];
    assert!(first_row["residual_return"].is_null());
    assert_eq!(
        first_row["unavailable_reason"],
        "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"
    );

    // All predictor prices are flat: lack of fit is an explicit earlier
    // blocking reason, even though 60 native holdout closes do exist.
    let (flat_secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&[200.0; 200], 0, TF));
    let (failed_id, _) = completed(
        &service,
        train_prefix_diagnostics_study(
            "pair-ols-fit-unavailable",
            &primary,
            &flat_secondary,
            7_000,
        ),
    )
    .await;
    let failed = result(&service, &failed_id, ResearchResultView::Summary).await;
    assert_eq!(
        failed["summary"]["fit_issue"],
        "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
    );
    assert_eq!(
        failed["summary"]["applicability"]["holdout_status"],
        "model_unavailable"
    );
    assert_eq!(
        failed["summary"]["applicability"]["holdout_scored_pairs"],
        0
    );
    assert!(failed["summary"]["applicability"]["holdout_model_rms"].is_null());
    assert!(failed["summary"]["applicability"]["holdout_r_squared_vs_train_mean"].is_null());

    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn train_prefix_applicability_does_not_call_constant_zero_return_variance_r_squared() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (_, secondary_closes) = synthetic_ols_closes_with_bars(200);
    let (primary, _) = publish(&service, "ETH-USDT", TF, &candles(&[100.0; 200], 0, TF));
    let (secondary, _) = publish(&service, "BTC-USDT", TF, &candles(&secondary_closes, 0, TF));
    let (id, _) = completed(
        &service,
        train_prefix_diagnostics_study("pair-ols-degenerate-r2", &primary, &secondary, 7_000),
    )
    .await;
    let summary = result(&service, &id, ResearchResultView::Summary).await;
    let diagnostic = &summary["summary"]["applicability"];
    assert_eq!(summary["summary"]["fit_status"], "fitted");
    assert_eq!(diagnostic["holdout_scored_pairs"], 60);
    assert_eq!(diagnostic["holdout_status"], "degenerate_baseline");
    assert!(diagnostic["train_r_squared"].is_null());
    assert_close(&diagnostic["train_mean_primary_return"], 0.0);
    assert_close(&diagnostic["holdout_baseline_rms"], 0.0);
    assert_close(&diagnostic["holdout_model_rms"], 0.0);
    assert!(diagnostic["holdout_r_squared_vs_train_mean"].is_null());
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
