//! P1-A3c2 owner acceptance: expanding chronological OLS folds.
//! The contemporaneous secondary return is explanatory evidence measured at
//! the same close, not an ex-ante forecast or a trading signal.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 300_000;
const N: usize = 300;

fn candles(prices: &[f64], start_ms: u64) -> Vec<replay::Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(index, &close)| replay::Bar {
            time: start_ms + index as u64 * TF,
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
    bars: &[replay::Bar],
) -> (JointPinnedPort, std::path::PathBuf) {
    let (page_id, page_path) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut checksum = ChunkedDataHash::new(bars.len());
    checksum.update(bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let start_ms = bars[0].time;
    let end_ms = start_ms + TF * bars.len() as u64;
    let manifest = json!({
        "schema":pinned_dataset::DATASET_SCHEMA,
        "instrument":instrument,
        "timeframe_ms":TF,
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
            timeframe_ms: TF,
            start_ms,
            end_ms,
            artifact_id,
        },
        page_path,
    )
}

fn walk_forward(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    bps: u16,
    folds: u8,
) -> ResearchRequest {
    ResearchRequest::PairResidualStudy {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
            train_fraction_bps: bps,
            folds,
        },
        data_mode: ResearchDataMode::Counterfactual,
    }
}

fn synthetic_closes(bars: usize) -> (Vec<f64>, Vec<f64>) {
    let mut primary = vec![100.0_f64];
    let mut secondary = vec![200.0_f64];
    for index in 1..bars {
        let r_secondary = match index % 6 {
            0 => 0.012,
            1 => -0.009,
            2 => 0.025,
            3 => -0.019,
            4 => 0.006,
            _ => -0.003,
        };
        let r_primary = 0.002 + 1.75 * r_secondary;
        primary.push(primary[index - 1] * (1.0 + r_primary));
        secondary.push(secondary[index - 1] * (1.0 + r_secondary));
    }
    (primary, secondary)
}

fn independently_fitted_train_mean(primary: &[f64], train_end: usize) -> f64 {
    let returns = (1..train_end)
        .map(|index| primary[index] / primary[index - 1] - 1.0)
        .collect::<Vec<_>>();
    returns.iter().sum::<f64>() / returns.len() as f64
}

fn independent_fold_skill(
    primary: &[f64],
    secondary: &[f64],
    train_end: usize,
    holdout_end: usize,
    alpha: f64,
    beta: f64,
) -> (f64, f64, f64) {
    let train_mean = independently_fitted_train_mean(primary, train_end);
    let mut sse_model = 0.0;
    let mut sse_baseline = 0.0;
    for index in train_end..holdout_end {
        let y = primary[index] / primary[index - 1] - 1.0;
        let x = secondary[index] / secondary[index - 1] - 1.0;
        sse_model += (y - alpha - beta * x).powi(2);
        sse_baseline += (y - train_mean).powi(2);
    }
    let n = (holdout_end - train_end) as f64;
    (
        train_mean,
        (sse_model / n).sqrt(),
        1.0 - sse_model / sse_baseline,
    )
}

async fn completed(service: &AnalyticsService, request: ResearchRequest) -> (String, String) {
    let id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Failed | jobs::State::Cancelled | jobs::State::Interrupted => {
                    panic!("unexpected walk-forward research failure: {:?}", job.error)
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

fn assert_close(value: &Value, expected: f64, tolerance: f64) {
    let observed = value.as_f64().expect("expected numeric evidence");
    assert!(
        (observed - expected).abs() <= tolerance,
        "expected={expected}, actual={observed}"
    );
}

#[tokio::test]
async fn expanding_folds_have_independent_numeric_oracles_immutable_samples_and_export() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_closes(N);
    let (primary, primary_page) = publish(&service, "ETH-USDT", &candles(&primary_closes, 0));
    let (secondary, _) = publish(&service, "BTC-USDT", &candles(&secondary_closes, 0));
    let request = walk_forward("pair-wf-oracle-300", &primary, &secondary, 6_000, 3);
    assert!(request.valid());
    let (id, artifact) = completed(&service, request).await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(manifest["kind"], "pair_return_walk_forward");
    assert_eq!(
        manifest["schema"],
        "okx.research.pair-return-walk-forward-result/v1"
    );
    assert_eq!(manifest["sample_scope"], "per_fold_head4_tail4");
    assert_eq!(manifest["publication_time_verified"], false);
    assert_eq!(manifest["semantic_reexecution_verified"], false);
    assert_eq!(
        manifest["model"]["kind"],
        "expanding_walk_forward_return_ols_v1"
    );

    let projection = result(&service, &id, ResearchResultView::Summary).await;
    assert_eq!(projection["summary"]["initial_split_index"], 180);
    assert_eq!(projection["summary"]["total_bars"], N as u64);
    assert_eq!(projection["summary"]["holdout_paired_returns"], 120);
    assert_eq!(projection["summary"]["holdout_unavailable_returns"], 0);
    assert_eq!(projection["summary"]["available_folds"], 3);
    assert_eq!(projection["summary"]["negative_skill_folds"], 0);
    assert_eq!(projection["summary"]["forecast_verified"], false);
    assert_eq!(projection["summary"]["stationarity"], "not_tested");
    assert_eq!(
        projection["summary"]["price_cointegration"],
        "not_applicable_to_return_ols"
    );
    assert_eq!(projection["summary"]["trading_profitability"], "not_tested");
    assert!(projection["summary"]["strategy_signal"].is_null());
    assert!(projection["summary"]["portfolio_pnl"].is_null());

    let folds = projection["folds"].as_array().expect("fold evidence");
    assert_eq!(folds.len(), 3);
    for (index, fold) in folds.iter().enumerate() {
        let start = 180 + 40 * index;
        let end = start + 40;
        assert_eq!(fold["fold_index"], index as u64);
        assert_eq!(fold["train_end_index"], start as u64);
        assert_eq!(fold["holdout_start_index"], start as u64);
        assert_eq!(fold["holdout_end_index"], end as u64);
        assert_eq!(fold["holdout_paired_returns"], 40);
        assert_eq!(fold["train_valid_pairs"], (start - 1) as u64);
        assert!(fold["fit_issue"].is_null());
        assert_close(&fold["fitted_alpha"], 0.002, 1e-10);
        assert_close(&fold["fitted_beta"], 1.75, 1e-10);
        let a = &fold["applicability"];
        assert_eq!(a["holdout_status"], "available");
        assert_eq!(a["holdout_scored_pairs"], 40);
        let (train_mean, model_rms, r2) = independent_fold_skill(
            &primary_closes,
            &secondary_closes,
            start,
            end,
            fold["fitted_alpha"].as_f64().unwrap(),
            fold["fitted_beta"].as_f64().unwrap(),
        );
        assert_close(&a["train_mean_primary_return"], train_mean, 1e-12);
        assert_close(&a["holdout_model_rms"], model_rms, 1e-12);
        assert_close(&a["holdout_r_squared_vs_train_mean"], r2, 1e-9);
        assert!(a["holdout_model_rms"].as_f64().unwrap() < 1e-10);
    }

    // A sample is not full result replay. It proves bounded provenance from
    // each fold (first four + last four decisions), in native source order.
    let rows = projection["rows"].as_array().expect("bounded fold sample");
    assert_eq!(rows.len(), 24);
    let (fold_samples, remainder) = rows.as_chunks::<8>();
    assert!(remainder.is_empty());
    for (fold_index, group) in fold_samples.iter().enumerate() {
        let start = 180 + 40 * fold_index;
        let expected = [
            start,
            start + 1,
            start + 2,
            start + 3,
            start + 36,
            start + 37,
            start + 38,
            start + 39,
        ];
        for (row, index) in group.iter().zip(expected) {
            assert_eq!(row["fold_index"], fold_index as u64);
            assert_eq!(row["source_index"], index as u64);
            assert_eq!(row["decision_closed_ms"], (index + 1) as u64 * TF);
            assert!(row["unavailable_reason"].is_null());
            assert_close(&row["residual_return"], 0.0, 1e-10);
        }
    }
    let export = result(&service, &id, ResearchResultView::Export).await;
    assert_eq!(
        export["schema"],
        "okx.research.pair-return-walk-forward-export/v1"
    );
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
    let mut ancestors = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut ancestors).unwrap();
    assert!(ancestors.contains(&primary.artifact_id));
    assert!(ancestors.contains(&secondary.artifact_id));

    // Integrity checks are not an excuse to trust forged summary claims.
    // The versioned projector must fail closed before returning any sample.
    let mut forged_aggregate = manifest.clone();
    forged_aggregate["summary"]["min_oos_r_squared"] = json!(-123.0);
    assert_eq!(
        serde_json::from_value::<pair_contracts::WalkForwardRoot>(forged_aggregate.clone())
            .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID".to_owned())
            .and_then(|typed| {
                pair_walk_forward_result::project(
                    &service.artifacts,
                    &id,
                    &artifact,
                    None,
                    &typed,
                    None,
                    ResearchResultView::Summary,
                )
            })
        .unwrap_err(),
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID"
    );
    let mut forged_fit_issue = manifest.clone();
    forged_fit_issue["folds"][0]["fit_issue"] = json!(123);
    assert_eq!(
        serde_json::from_value::<pair_contracts::WalkForwardRoot>(forged_fit_issue.clone())
            .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID".to_owned())
            .and_then(|typed| {
                pair_walk_forward_result::project(
                    &service.artifacts,
                    &id,
                    &artifact,
                    None,
                    &typed,
                    None,
                    ResearchResultView::Summary,
                )
            })
        .unwrap_err(),
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID"
    );
    let sample_id = manifest["row_pages"][0].as_str().unwrap();
    let mut forged_sample: Value = service.artifacts.read_evidence_json(sample_id).unwrap();
    forged_sample[0]["source_index"] = json!(0);
    let forged_page_id = service
        .artifacts
        .publish_evidence(&forged_sample)
        .unwrap()
        .0;
    let mut forged_sample_root = manifest.clone();
    forged_sample_root["row_pages"][0] = json!(forged_page_id);
    assert_eq!(
        serde_json::from_value::<pair_contracts::WalkForwardRoot>(forged_sample_root.clone())
            .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID".to_owned())
            .and_then(|typed| {
                pair_walk_forward_result::project(
                    &service.artifacts,
                    &id,
                    &artifact,
                    None,
                    &typed,
                    None,
                    ResearchResultView::Summary,
                )
            })
        .unwrap_err(),
        "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID"
    );

    for view in [
        ResearchResultView::Trades,
        ResearchResultView::Equity,
        ResearchResultView::Variants,
    ] {
        let unavailable = service
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 50,
                view,
            })
            .await
            .unwrap_err();
        assert_eq!(unavailable, "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED");
    }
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
    let (reopened_id, reopened_artifact) = completed(
        &reopened,
        walk_forward("pair-wf-restart", &primary, &secondary, 6_000, 3),
    )
    .await;
    let reopened_projection = result(&reopened, &reopened_id, ResearchResultView::Summary).await;
    assert_eq!(projection["summary"], reopened_projection["summary"]);
    assert_eq!(projection["folds"], reopened_projection["folds"]);
    assert_eq!(artifact, reopened_artifact);
    assert_eq!(
        result(&reopened, &reopened_id, ResearchResultView::Export).await["integrity"]["sample_rows_checksum_verified"],
        true
    );
    std::fs::write(&primary_page, b"tampered SHA-pinned primary source page").unwrap();
    assert_eq!(
        reopened
            .research(ResearchRequest::Result {
                job_id: reopened_id,
                cursor: None,
                limit: 50,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap_err(),
        "PINNED_DATASET_INVALID"
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn expanding_walk_forward_prevents_future_fit_leakage_but_relearns_past_regimes() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_closes(N);
    let (primary, _) = publish(&service, "ETH-USDT", &candles(&primary_closes, 0));
    let (secondary, _) = publish(&service, "BTC-USDT", &candles(&secondary_closes, 0));
    let (id, original_artifact) = completed(
        &service,
        walk_forward("pair-wf-leak-base", &primary, &secondary, 6_000, 3),
    )
    .await;
    let original = result(&service, &id, ResearchResultView::Summary).await;
    let original_folds = original["folds"].as_array().unwrap();

    // Change only the last fold's realized closes. Neither earlier-fold
    // train fit nor its OOS decisions can depend on this unseen suffix.
    let mut future = primary_closes.clone();
    for index in 260..N {
        let x = secondary_closes[index] / secondary_closes[index - 1] - 1.0;
        future[index] = future[index - 1] * (1.0 + 0.002 - 1.75 * x);
    }
    let (changed_primary, _) = publish(&service, "ETH-USDT", &candles(&future, 0));
    let (changed_id, changed_artifact) = completed(
        &service,
        walk_forward(
            "pair-wf-leak-future",
            &changed_primary,
            &secondary,
            6_000,
            3,
        ),
    )
    .await;
    assert_ne!(original_artifact, changed_artifact);
    let changed = result(&service, &changed_id, ResearchResultView::Summary).await;
    let changed_folds = changed["folds"].as_array().unwrap();
    assert_eq!(&original_folds[..2], &changed_folds[..2]);
    assert_eq!(
        original_folds[2]["fitted_alpha"],
        changed_folds[2]["fitted_alpha"]
    );
    assert_eq!(
        original_folds[2]["fitted_beta"],
        changed_folds[2]["fitted_beta"]
    );
    assert_eq!(
        original_folds[2]["applicability"]["train_mean_primary_return"],
        changed_folds[2]["applicability"]["train_mean_primary_return"]
    );
    assert!(
        changed_folds[2]["applicability"]["holdout_r_squared_vs_train_mean"]
            .as_f64()
            .unwrap()
            < 0.0
    );
    assert_eq!(changed["summary"]["available_folds"], 3);
    assert_eq!(changed["summary"]["negative_skill_folds"], 1);
    assert!(changed["summary"]["min_oos_r_squared"].as_f64().unwrap() < 0.0);
    assert!(changed["summary"]["max_oos_r_squared"].as_f64().unwrap() > 0.0);
    assert!(changed["summary"]["oos_r_squared_spread"].as_f64().unwrap() > 1.0);

    // Earlier fold0 is NOW past at fold1 training time. It may influence
    // fold1's expanding fit, but cannot retroactively change fold0's fit.
    let mut altered_past = primary_closes.clone();
    for index in 180..220 {
        let x = secondary_closes[index] / secondary_closes[index - 1] - 1.0;
        altered_past[index] = altered_past[index - 1] * (1.0 + 0.002 - 1.75 * x);
    }
    let (past_primary, _) = publish(&service, "ETH-USDT", &candles(&altered_past, 0));
    let (past_id, _) = completed(
        &service,
        walk_forward(
            "pair-wf-previous-fold-reused",
            &past_primary,
            &secondary,
            6_000,
            3,
        ),
    )
    .await;
    let past = result(&service, &past_id, ResearchResultView::Summary).await;
    let past_folds = past["folds"].as_array().unwrap();
    assert_eq!(
        original_folds[0]["fitted_alpha"],
        past_folds[0]["fitted_alpha"]
    );
    assert_eq!(
        original_folds[0]["fitted_beta"],
        past_folds[0]["fitted_beta"]
    );
    assert_ne!(
        original_folds[1]["fitted_beta"],
        past_folds[1]["fitted_beta"]
    );
    assert_eq!(
        original_folds[0]["holdout_start_index"],
        past_folds[0]["holdout_start_index"]
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn expanding_walk_forward_exposes_missing_and_degenerate_folds_without_fabricated_skill() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_closes(N);
    let (primary, _) = publish(&service, "ETH-USDT", &candles(&primary_closes, 0));

    // Missing last twenty exact closes: native fold boundaries stay fixed;
    // an apparently sufficient 40-bar fold has only 20 real return pairs.
    let (short_secondary, _) = publish(&service, "BTC-USDT", &candles(&secondary_closes[..280], 0));
    let (short_id, _) = completed(
        &service,
        walk_forward("pair-wf-source-gap", &primary, &short_secondary, 6_000, 3),
    )
    .await;
    let short = result(&service, &short_id, ResearchResultView::Summary).await;
    let short_folds = short["folds"].as_array().unwrap();
    assert_eq!(short_folds[2]["holdout_start_index"], 260);
    assert_eq!(short_folds[2]["holdout_end_index"], N as u64);
    assert_eq!(short_folds[2]["holdout_paired_returns"], 20);
    assert_eq!(short_folds[2]["applicability"]["holdout_scored_pairs"], 20);
    assert_eq!(
        short_folds[2]["applicability"]["holdout_status"],
        "insufficient_holdout_pairs"
    );
    assert!(short_folds[2]["applicability"]["holdout_r_squared_vs_train_mean"].is_null());
    let short_rows = short["rows"].as_array().unwrap();
    assert_eq!(short_rows.len(), 24);
    assert!(short_rows.last().unwrap()["residual_return"].is_null());
    assert!(short_rows.last().unwrap()["unavailable_reason"].is_string());

    // Refit on a flat predictor is impossible; this is a typed model issue,
    // not an OOS skill of zero. A flat primary instead makes baseline SSE
    // degenerate while the model fit itself is still possible.
    let (flat_secondary, _) = publish(&service, "BTC-USDT", &candles(&[200.0; N], 0));
    let (flat_id, flat_artifact) = completed(
        &service,
        walk_forward(
            "pair-wf-flat-predictor",
            &primary,
            &flat_secondary,
            6_000,
            3,
        ),
    )
    .await;
    let flat = result(&service, &flat_id, ResearchResultView::Summary).await;
    assert_eq!(flat["summary"]["available_folds"], 0);
    assert!(flat["summary"]["min_oos_r_squared"].is_null());
    assert!(flat["summary"]["max_oos_r_squared"].is_null());
    assert!(flat["summary"]["oos_r_squared_spread"].is_null());
    let mut malformed_null = service
        .artifacts
        .read_evidence_json::<Value>(&flat_artifact)
        .unwrap();
    malformed_null["summary"]["min_oos_r_squared"] = json!("none");
    assert_eq!(
        serde_json::from_value::<pair_contracts::WalkForwardRoot>(malformed_null.clone())
            .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID".to_owned())
            .and_then(|typed| {
                pair_walk_forward_result::project(
                    &service.artifacts,
                    &flat_id,
                    &flat_artifact,
                    None,
                    &typed,
                    None,
                    ResearchResultView::Summary,
                )
            })
        .unwrap_err(),
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID"
    );
    for fold in flat["folds"].as_array().unwrap() {
        assert_eq!(
            fold["fit_issue"],
            "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
        );
        assert_eq!(fold["applicability"]["holdout_status"], "model_unavailable");
        assert_eq!(fold["applicability"]["holdout_scored_pairs"], 0);
        assert!(fold["applicability"]["holdout_r_squared_vs_train_mean"].is_null());
    }
    let (complete_secondary, _) = publish(&service, "BTC-USDT", &candles(&secondary_closes, 0));
    let (flat_primary, _) = publish(&service, "ETH-USDT", &candles(&[100.0; N], 0));
    let (baseline_id, _) = completed(
        &service,
        walk_forward(
            "pair-wf-zero-baseline",
            &flat_primary,
            &complete_secondary,
            6_000,
            3,
        ),
    )
    .await;
    let baseline = result(&service, &baseline_id, ResearchResultView::Summary).await;
    for fold in baseline["folds"].as_array().unwrap() {
        assert!(fold["fit_issue"].is_null());
        assert_eq!(
            fold["applicability"]["holdout_status"],
            "degenerate_baseline"
        );
        assert!(fold["applicability"]["holdout_r_squared_vs_train_mean"].is_null());
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn walk_forward_invalid_grid_refuses_pre_sql_and_old_result_versions_stay_readable() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary_closes, secondary_closes) = synthetic_closes(N);
    let (primary, _) = publish(&service, "ETH-USDT", &candles(&primary_closes, 0));
    let (secondary, _) = publish(&service, "BTC-USDT", &candles(&secondary_closes, 0));
    let before = service.jobs.snapshot().len();
    for (index, (bps, folds)) in [
        (4_999_u16, 3_u8),
        (9_001_u16, 3),
        (6_000_u16, 1),
        (6_000_u16, 5),
        (9_000_u16, 4), // 30-bar native holdout split in 300 bars / 4 folds
    ]
    .into_iter()
    .enumerate()
    {
        let invalid = walk_forward(
            &format!("pair-wf-invalid-{index}"),
            &primary,
            &secondary,
            bps,
            folds,
        );
        assert!(!invalid.valid());
        assert!(
            service
                .research(invalid)
                .await
                .unwrap_err()
                .starts_with("research.pair_residual_study.model")
        );
        assert_eq!(service.jobs.snapshot().len(), before);
    }

    // A valid parameter combination can still have an *impossible* native
    // grid. Reject it before creating a durable job or reading source bars.
    let (too_short_primary, _) = publish(&service, "ETH-USDT", &candles(&primary_closes[..100], 0));
    let (too_short_secondary, _) =
        publish(&service, "BTC-USDT", &candles(&secondary_closes[..100], 0));
    let impossible = walk_forward(
        "pair-wf-100bars-twofolds",
        &too_short_primary,
        &too_short_secondary,
        6_000,
        2,
    );
    assert!(!impossible.valid());
    assert!(
        service
            .research(impossible)
            .await
            .unwrap_err()
            .starts_with("research.pair_residual_study.model")
    );
    assert_eq!(service.jobs.snapshot().len(), before);

    for (index, (model, schema)) in [
        (
            PairResidualModel::FixedReturnBeta { beta: 1.75 },
            "okx.research.pair-return-residual-result/v1",
        ),
        (
            PairResidualModel::TrainPrefixReturnOlsV1 {
                train_fraction_bps: 7_000,
            },
            "okx.research.pair-return-residual-result/v2",
        ),
        (
            PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 {
                train_fraction_bps: 7_000,
            },
            "okx.research.pair-return-residual-result/v3",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (id, _) = completed(
            &service,
            ResearchRequest::PairResidualStudy {
                idempotency_key: format!("pair-wf-legacy-{index}"),
                primary: primary.clone(),
                secondary: secondary.clone(),
                model,
                data_mode: ResearchDataMode::Counterfactual,
            },
        )
        .await;
        let old = result(&service, &id, ResearchResultView::Summary).await;
        assert_eq!(old["schema"], schema);
        assert_eq!(old["join"], "exact_closed");
        let old_export = result(&service, &id, ResearchResultView::Export).await;
        assert_eq!(
            old_export["integrity"]["semantic_reexecution_verified"],
            false
        );
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
