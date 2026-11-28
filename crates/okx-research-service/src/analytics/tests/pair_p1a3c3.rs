//! P1-A3c3 service acceptance: bounded immutable cross-config diagnostics,
//! causally earlier predictors, parent-child retention and tamper refusal.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

const TF: u64 = 300_000;
const N: usize = 300;

fn candles(prices: &[f64]) -> Vec<replay::Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &close)| replay::Bar {
            time: i as u64 * TF,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 10.0,
            funding_rate: None,
        })
        .collect()
}

fn pin(service: &AnalyticsService, instrument: &str, bars: &[replay::Bar]) -> JointPinnedPort {
    let (page_id, _) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut checksum = ChunkedDataHash::new(bars.len());
    checksum.update(bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let manifest = json!({
        "schema":pinned_dataset::DATASET_SCHEMA,
        "instrument":instrument,
        "timeframe_ms":TF,
        "start_ms":0,
        "end_ms":TF * bars.len() as u64,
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
        },
    });
    let (artifact_id, _) = service.artifacts.publish_evidence(&manifest).unwrap();
    JointPinnedPort {
        instrument: instrument.into(),
        timeframe_ms: TF,
        start_ms: 0,
        end_ms: TF * bars.len() as u64,
        artifact_id,
    }
}

fn paired_closes_count(n: usize, lagged: bool) -> (Vec<f64>, Vec<f64>) {
    let mut first = vec![100.0];
    let mut second = vec![200.0];
    let mut previous_x = 0.0;
    for i in 1..n {
        let x = match i % 6 {
            0 => 0.012,
            1 => -0.009,
            2 => 0.025,
            3 => -0.019,
            4 => 0.006,
            _ => -0.003,
        };
        let y = 0.001 + 1.5 * (if lagged { previous_x } else { x });
        first.push(first[i - 1] * (1.0 + y));
        second.push(second[i - 1] * (1.0 + x));
        previous_x = x;
    }
    (first, second)
}

fn paired_closes(lagged: bool) -> (Vec<f64>, Vec<f64>) {
    paired_closes_count(N, lagged)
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
                    panic!("P1-A3c3 Research failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (job_id, result_id)
}

async fn view(service: &AnalyticsService, id: &str, selected: ResearchResultView) -> Value {
    service
        .research(ResearchRequest::Result {
            job_id: id.into(),
            cursor: None,
            limit: 50,
            view: selected,
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn sensitivity_cases_are_separate_unranked_and_reachable_after_retention_walk() {
    let transport = RecordedGet::new(vec![]);
    let (_tmp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (a, b) = paired_closes(false);
    let primary = pin(&service, "ETH-USDT", &candles(&a));
    let secondary = pin(&service, "BTC-USDT", &candles(&b));
    let request = ResearchRequest::PairResidualStudy {
        idempotency_key: "p1a3c3-sensitivity-four-cases".into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::SensitivityWalkForwardV1 {
            fraction_start_bps: 6_000,
            fraction_step_bps: 1_000,
            fraction_count: 2,
            folds_start: 2,
            folds_count: 2,
        },
        data_mode: ResearchDataMode::Counterfactual,
    };
    assert!(request.valid());
    let (job_id, root_id) = completed(&service, request).await;
    let raw: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    assert_eq!(raw["kind"], "pair_return_sensitivity");
    assert_eq!(raw["semantic_reexecution_verified"], false);
    assert_eq!(raw["summary"]["selection"], "none");
    assert_eq!(
        raw["summary"]["comparability"],
        "not_proven_distinct_train_and_holdout_clocks"
    );
    let summary = view(&service, &job_id, ResearchResultView::Summary).await;
    let cases = summary["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for (index, case) in cases.iter().enumerate() {
        assert_eq!(
            case["train_fraction_bps"],
            if index < 2 { 6_000 } else { 7_000 }
        );
        assert_eq!(case["folds"], if index % 2 == 0 { 2 } else { 3 });
        assert_eq!(
            case["fold_evidence"].as_array().unwrap().len(),
            if index % 2 == 0 { 2 } else { 3 }
        );
        assert_eq!(case["sample_checksum_verified"], true);
        assert!(case["sample_first_last_per_fold"].is_null());
        assert!(case["fold_evidence"][0].get("fitted_alpha").is_none());
        assert!(
            case["fold_evidence"][0]
                .get("holdout_r_squared_vs_train_mean")
                .is_some()
        );
        assert_eq!(case["case_cursor"], format!("case:{index}"));
    }
    let selected = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some("case:0".into()),
            limit: 50,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(selected["cases"].as_array().unwrap().len(), 1);
    assert_eq!(
        selected["cases"][0]["sample_first_last_per_fold"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(serde_json::to_vec(&selected).unwrap().len() <= 32_768);
    assert!(
        selected["cases"][0]["fold_evidence"][0]
            .get("fitted_alpha")
            .is_some()
    );
    let invalid_cursor = service
        .research(ResearchRequest::Result {
            job_id: job_id.clone(),
            cursor: Some("case:00".into()),
            limit: 50,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap_err();
    assert_eq!(invalid_cursor, "INVALID_CURSOR");
    let exported = view(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(
        exported["integrity"]["case_samples_checksum_verified"],
        true
    );
    assert_eq!(
        exported["integrity"]["semantic_reexecution_verified"],
        false
    );

    // This exact reachable graph is used by cleanup/pin accounting. A child
    // walk-forward manifest must never be deleted while its parent is live.
    let mut reachable = BTreeSet::new();
    service.artifact_graph(&root_id, &mut reachable).unwrap();
    assert!(reachable.contains(&root_id));
    assert!(reachable.contains(&primary.artifact_id));
    assert!(reachable.contains(&secondary.artifact_id));
    for case in raw["cases"].as_array().unwrap() {
        assert!(reachable.contains(case["result_artifact"].as_str().unwrap()));
    }

    let mut tampered = raw.clone();
    tampered["cases"][0]["result_artifact"] = raw["cases"][1]["result_artifact"].clone();
    assert_eq!(
        pair_sensitivity_result::project(
            &service.artifacts,
            &job_id,
            &root_id,
            None,
            &tampered,
            None,
            ResearchResultView::Summary
        )
        .unwrap_err(),
        "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID"
    );
    let mut broken_ancestor = raw.clone();
    broken_ancestor["cases"][0]["result_artifact"] = Value::Null;
    let (broken_id, _) = service
        .artifacts
        .publish_evidence(&broken_ancestor)
        .unwrap();
    let mut broken_seen = BTreeSet::new();
    assert_eq!(
        service
            .artifact_graph(&broken_id, &mut broken_seen)
            .unwrap_err(),
        "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID"
    );
}

#[tokio::test]
async fn eight_sensitivity_cases_fit_bounded_default_response_without_hidden_ranking() {
    let transport = RecordedGet::new(vec![]);
    let (_tmp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (a, b) = paired_closes_count(1_000, false);
    let primary = pin(&service, "ETH-USDT", &candles(&a));
    let secondary = pin(&service, "BTC-USDT", &candles(&b));
    let (job_id, _) = completed(
        &service,
        ResearchRequest::PairResidualStudy {
            idempotency_key: "p1a3c3-eight-bounded-cases".into(),
            primary,
            secondary,
            model: PairResidualModel::SensitivityWalkForwardV1 {
                fraction_start_bps: 5_000,
                fraction_step_bps: 500,
                fraction_count: 8,
                folds_start: 4,
                folds_count: 1,
            },
            data_mode: ResearchDataMode::Counterfactual,
        },
    )
    .await;
    let summary = view(&service, &job_id, ResearchResultView::Summary).await;
    assert_eq!(summary["cases"].as_array().unwrap().len(), 8);
    assert!(
        summary["cases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|case| case["fold_evidence"].as_array().unwrap().len() == 4)
    );
    assert_eq!(summary["summary"]["selection"], "none");
    assert!(serde_json::to_vec(&summary).unwrap().len() <= 32_768);
}

#[tokio::test]
async fn prior_bar_model_is_causal_and_reports_unverified_publication_time() {
    let transport = RecordedGet::new(vec![]);
    let (_tmp, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (a, b) = paired_closes(true);
    let primary = pin(&service, "ETH-USDT", &candles(&a));
    let secondary = pin(&service, "BTC-USDT", &candles(&b));
    let request = ResearchRequest::PairResidualStudy {
        idempotency_key: "p1a3c3-lagged-one-bar".into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::LaggedReturnOlsV1 {
            train_fraction_bps: 7_000,
        },
        data_mode: ResearchDataMode::Counterfactual,
    };
    assert!(request.valid());
    let (job_id, root_id) = completed(&service, request).await;
    let raw: Value = service.artifacts.read_evidence_json(&root_id).unwrap();
    assert_eq!(raw["kind"], "pair_return_lagged_ols");
    assert_eq!(raw["publication_time_verified"], false);
    assert_eq!(raw["summary"]["historical_publication_verified"], false);
    assert_eq!(raw["summary"]["predictor_coverage"]["warmup_bars"], 2);
    assert_eq!(
        raw["summary"]["predictor_coverage"]["matched_predictors"],
        (N - 2) as u64
    );
    assert_eq!(
        raw["summary"]["predictor_coverage"]["unavailable_predictors"],
        0
    );
    assert_eq!(raw["summary"]["fit_status"], "fitted");
    assert!((raw["summary"]["fitted_beta"].as_f64().unwrap() - 1.5).abs() < 1e-9);
    let projected = view(&service, &job_id, ResearchResultView::Summary).await;
    for row in projected["rows"].as_array().unwrap() {
        assert!(
            row["predictor_closed_ms"].as_u64().unwrap()
                < row["decision_closed_ms"].as_u64().unwrap()
        );
        assert_eq!(
            row["decision_closed_ms"].as_u64().unwrap()
                - row["predictor_closed_ms"].as_u64().unwrap(),
            TF
        );
    }
    let exported = view(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(exported["integrity"]["sample_rows_checksum_verified"], true);
    assert_eq!(exported["integrity"]["live_forecast_verified"], false);
    let mut reachable = BTreeSet::new();
    service.artifact_graph(&root_id, &mut reachable).unwrap();
    assert!(reachable.contains(&primary.artifact_id));
    assert!(reachable.contains(&secondary.artifact_id));

    let mut forged = raw.clone();
    forged["summary"]["availability_basis"] = json!("real_venue_publication_proven");
    assert_eq!(
        pair_lagged_result::project(
            &service.artifacts,
            &job_id,
            &root_id,
            None,
            &forged,
            None,
            ResearchResultView::Summary
        )
        .unwrap_err(),
        "PAIR_LAGGED_RESULT_MANIFEST_INVALID"
    );
    let mut forged_sample = raw.clone();
    forged_sample["row_pages"][0] = json!("f".repeat(64));
    assert_eq!(
        pair_lagged_result::project(
            &service.artifacts,
            &job_id,
            &root_id,
            None,
            &forged_sample,
            None,
            ResearchResultView::Summary
        )
        .unwrap_err(),
        "PAIR_LAGGED_RESULT_SAMPLE_INVALID"
    );
}

#[tokio::test]
async fn lagged_source_gaps_never_fill_missing_predictors_and_readback_survives_restart() {
    let transport = RecordedGet::new(vec![]);
    let (root_dir, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (a, b) = paired_closes(true);
    let primary = pin(&service, "ETH-USDT", &candles(&a));
    let secondary = pin(&service, "BTC-USDT", &candles(&b[..230]));
    let request = || ResearchRequest::PairResidualStudy {
        idempotency_key: "p1a3c3-lagged-gaps-restart".into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        model: PairResidualModel::LaggedReturnOlsV1 {
            train_fraction_bps: 7_000,
        },
        data_mode: ResearchDataMode::Counterfactual,
    };
    let (id, artifact) = completed(&service, request()).await;
    let before = view(&service, &id, ResearchResultView::Summary).await;
    assert!(
        before["summary"]["predictor_coverage"]["unavailable_predictors"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        before["summary"]["raw_source_exact_closed_observations"]
            .as_u64()
            .unwrap()
            < N as u64
    );
    assert!(before["rows"].as_array().unwrap().iter().any(|row| {
        row["lagged_secondary_return"].is_null()
            && row["residual_return"].is_null()
            && row["unavailable_reason"].is_string()
    }));
    let raw: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    let mut off_grid = raw.clone();
    let first_gap = off_grid["summary"]["predictor_coverage"]["first_unavailable_target_ms"]
        .as_u64()
        .unwrap();
    off_grid["summary"]["predictor_coverage"]["first_unavailable_target_ms"] = json!(first_gap + 1);
    assert_eq!(
        pair_lagged_result::project(
            &service.artifacts,
            &id,
            &artifact,
            None,
            &off_grid,
            None,
            ResearchResultView::Summary
        )
        .unwrap_err(),
        "PAIR_LAGGED_RESULT_MANIFEST_INVALID"
    );
    let sample_id = raw["row_pages"][0].as_str().unwrap();
    let mut sample: Vec<Value> = service.artifacts.read_evidence_json(sample_id).unwrap();
    let missing = sample
        .iter_mut()
        .find(|row| row["secondary_source_gap"].is_string())
        .unwrap();
    missing["secondary_source_gap"] = Value::Null;
    let (forged_page, _) = service.artifacts.publish_evidence(&sample).unwrap();
    let mut bad_sample_root = raw.clone();
    bad_sample_root["row_pages"][0] = json!(forged_page);
    assert_eq!(
        pair_lagged_result::project(
            &service.artifacts,
            &id,
            &artifact,
            None,
            &bad_sample_root,
            None,
            ResearchResultView::Summary
        )
        .unwrap_err(),
        "PAIR_LAGGED_RESULT_SAMPLE_INVALID"
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    let reopened = AnalyticsService::new(root_dir.clone(), transport.client()).unwrap();
    let (reopened_id, reopened_artifact) = completed(&reopened, request()).await;
    assert_eq!(artifact, reopened_artifact);
    assert_eq!(
        before,
        view(&reopened, &reopened_id, ResearchResultView::Summary).await
    );
    drop(reopened);
    std::fs::remove_dir_all(root_dir).unwrap();
}

#[test]
fn both_new_publishers_honor_cancellation_before_emitting_a_result_root() {
    use okx_strategy_core::{
        joint_series::ClosedSeries, pair_lagged::paired_return_lagged_prefix_ols,
        pair_sensitivity::paired_return_sensitivity_ols,
    };
    let transport = RecordedGet::new(vec![]);
    let (_root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (a, b) = paired_closes(true);
    let primary = pin(&service, "ETH-USDT", &candles(&a));
    let secondary = pin(&service, "BTC-USDT", &candles(&b));
    let verified = pair_sources::load_pinned_spot_pair(
        &service.artifacts,
        &primary,
        &secondary,
        || false,
        pair_sources::PairStudyKind::PairResidual,
    )
    .unwrap();
    let x = verified
        .secondary
        .bars
        .iter()
        .map(|bar| Some(bar.close))
        .collect::<Vec<_>>();
    let y = verified
        .primary
        .bars
        .iter()
        .map(|bar| bar.close)
        .collect::<Vec<_>>();
    let sensitivity_model = PairResidualModel::SensitivityWalkForwardV1 {
        fraction_start_bps: 6_000,
        fraction_step_bps: 0,
        fraction_count: 1,
        folds_start: 2,
        folds_count: 1,
    };
    let grid = paired_return_sensitivity_ols(
        verified.primary_range,
        &y,
        ClosedSeries {
            range: verified.secondary_range,
            values: &x,
        },
        6_000,
        0,
        1,
        2,
        1,
    )
    .unwrap();
    assert_eq!(
        pair_sensitivity::publish(
            &service.artifacts,
            &primary,
            &secondary,
            &verified,
            sensitivity_model,
            grid,
            || true,
        )
        .unwrap_err(),
        "CANCELLED"
    );
    let model = PairResidualModel::LaggedReturnOlsV1 {
        train_fraction_bps: 7_000,
    };
    let evaluated = paired_return_lagged_prefix_ols(
        verified.primary_range,
        &y,
        ClosedSeries {
            range: verified.secondary_range,
            values: &x,
        },
        7_000,
    )
    .unwrap();
    assert_eq!(
        pair_lagged::publish(
            &service.artifacts,
            &primary,
            &secondary,
            &verified,
            model,
            evaluated,
            || true,
        )
        .unwrap_err(),
        "CANCELLED"
    );
}
