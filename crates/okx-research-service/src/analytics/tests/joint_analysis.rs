//! P1-A1 owner acceptance: two immutable SPOT ports, one causal closed-time
//! projection, durable diagnostics and zero network fallback after restart.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use serde_json::{Value, json};
use std::time::Duration;

const MINUTE: u64 = 60_000;
const PRIMARY_TF: u64 = 5 * MINUTE;
const SECONDARY_TF: u64 = 60 * MINUTE;

fn bars(count: u64, timeframe: u64, price_base: f64) -> Vec<replay::Bar> {
    (0..count)
        .map(|i| {
            let open = price_base + i as f64;
            replay::Bar {
                time: i * timeframe,
                open,
                high: open + 2.0,
                low: open - 1.0,
                close: open + 1.0,
                volume: 10.0,
                funding_rate: None,
            }
        })
        .collect()
}

fn publish_pinned(
    service: &AnalyticsService,
    instrument: &str,
    timeframe_ms: u64,
    bars: &[replay::Bar],
) -> (JointPinnedPort, std::path::PathBuf) {
    let (page_id, page_path) = service.artifacts.publish_evidence(&bars).unwrap();
    let mut checksum = ChunkedDataHash::new(bars.len());
    checksum.update(bars).unwrap();
    let (base, quote) = instrument.split_once('-').unwrap();
    let end_ms = timeframe_ms * bars.len() as u64;
    let manifest = json!({
        "schema": pinned_dataset::DATASET_SCHEMA,
        "instrument":instrument,
        "timeframe_ms":timeframe_ms,
        "start_ms":0,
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
            start_ms: 0,
            end_ms,
            artifact_id,
        },
        page_path,
    )
}

fn request(
    idempotency_key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
) -> ResearchRequest {
    ResearchRequest::JointAnalysis {
        idempotency_key: idempotency_key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        join: JointJoinPolicy::LastCompleted {
            max_age_ms: 10 * MINUTE,
        },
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
                    panic!("unexpected joint Research failure: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .unwrap();
    (id, artifact)
}

async fn view(service: &AnalyticsService, id: &str, view: ResearchResultView) -> Value {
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

#[tokio::test]
async fn two_immutable_spot_series_are_projected_only_after_close_and_survive_restart() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish_pinned(
        &service,
        "ETH-USDT",
        PRIMARY_TF,
        &bars(25, PRIMARY_TF, 100.0),
    );
    let (secondary, _) = publish_pinned(
        &service,
        "BTC-USDT",
        SECONDARY_TF,
        &bars(2, SECONDARY_TF, 1000.0),
    );
    let job_request = request("joint-five-minute-versus-one-hour", &primary, &secondary);
    assert!(job_request.valid());
    let (job_id, artifact) = completed(&service, job_request).await;
    let root_result: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(root_result["kind"], "joint_series");
    assert_eq!(root_result["schema"], joint_series::JOINT_RESULT_SCHEMA);
    assert_eq!(root_result["publication_time_verified"], false);
    assert_eq!(root_result["summary"]["total_decisions"], 25);
    assert_eq!(root_result["summary"]["paired_observations"], 5);
    assert_eq!(root_result["summary"]["missing_no_completed"], 11);
    assert_eq!(root_result["summary"]["stale"], 9);
    assert!(root_result["summary"]["correlation"].is_null());
    assert!(root_result["summary"]["strategy_signal"].is_null());
    assert!(root_result["summary"]["portfolio_pnl"].is_null());
    let mut referenced = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut referenced).unwrap();
    assert!(referenced.contains(&primary.artifact_id));
    assert!(referenced.contains(&secondary.artifact_id));

    let summary = view(&service, &job_id, ResearchResultView::Summary).await;
    let rows = summary["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 25);
    assert!(rows[0]["secondary_close"].is_null());
    assert_eq!(rows[10]["decision_closed_ms"], 55 * MINUTE);
    assert!(rows[10]["secondary_close"].is_null());
    assert_eq!(rows[11]["decision_closed_ms"], 60 * MINUTE);
    assert_eq!(rows[11]["secondary_close"], 1001.0);
    assert_eq!(rows[12]["secondary_close"], 1001.0);
    assert_eq!(rows[13]["secondary_close"], 1001.0);
    assert_eq!(
        rows[14]["secondary_unavailable_reason"],
        "JOINT_SOURCE_BAR_STALE"
    );
    assert_eq!(rows[23]["secondary_close"], 1002.0);
    assert_eq!(rows[24]["secondary_close"], 1002.0);
    assert_eq!(summary["sample_scope"], "first_50_decisions_only");
    let exported = view(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(
        exported["integrity"]["quality"],
        "immutable_sources_verified_publication_unverified"
    );
    assert_eq!(
        exported["integrity"]["source_artifacts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        exported["integrity"]["historical_publication_verified"],
        false
    );
    assert_eq!(exported["integrity"]["sample_rows"], 25);
    assert_eq!(
        service
            .research(ResearchRequest::Result {
                job_id: job_id.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Trades,
            })
            .await
            .unwrap_err(),
        "JOINT_RESULT_VIEW_UNSUPPORTED"
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    // Admission and execution both operate without the old in-memory Source
    // cache. Restarting the Research owner cannot induce a new OKX HTTP read.
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.begin_drain().await.unwrap().active_jobs != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), transport.client()).unwrap();
    let (restarted_id, restarted_artifact) = completed(
        &reopened,
        request("joint-after-research-restart", &primary, &secondary),
    )
    .await;
    assert_eq!(restarted_artifact, artifact);
    assert_eq!(
        view(&reopened, &restarted_id, ResearchResultView::Summary).await["summary"],
        summary["summary"]
    );
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn exact_same_timeframe_reports_paired_return_pearson_from_pure_core() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish_pinned(
        &service,
        "ETH-USDT",
        PRIMARY_TF,
        &bars(40, PRIMARY_TF, 100.0),
    );
    let (secondary, _) = publish_pinned(
        &service,
        "BTC-USDT",
        PRIMARY_TF,
        &bars(40, PRIMARY_TF, 200.0),
    );
    let mut study = request("joint-exact-native-return-pearson", &primary, &secondary);
    if let ResearchRequest::JointAnalysis { join, .. } = &mut study {
        *join = JointJoinPolicy::ExactClosed;
    }
    let (job_id, _) = completed(&service, study).await;
    let summary = view(&service, &job_id, ResearchResultView::Summary).await;
    assert_eq!(summary["summary"]["paired_observations"], 40);
    assert_eq!(summary["summary"]["paired_returns"], 39);
    assert!(summary["summary"]["correlation"].as_f64().unwrap() > 0.99);
    assert!(summary["summary"]["correlation_reason_code"].is_null());
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn mismatched_quote_and_corrupted_source_fail_before_durable_job_or_network() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (primary, _) = publish_pinned(
        &service,
        "ETH-USDT",
        PRIMARY_TF,
        &bars(25, PRIMARY_TF, 100.0),
    );
    let (secondary, path) = publish_pinned(
        &service,
        "BTC-USDT",
        SECONDARY_TF,
        &bars(2, SECONDARY_TF, 1000.0),
    );
    let (wrong_quote, _) = publish_pinned(
        &service,
        "BTC-USDC",
        SECONDARY_TF,
        &bars(2, SECONDARY_TF, 1000.0),
    );
    let before = service.jobs.snapshot().len();
    assert_eq!(
        service
            .research(request("joint-mixed-currency", &primary, &wrong_quote))
            .await
            .unwrap_err(),
        "JOINT_QUOTE_CURRENCY_MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    std::fs::write(&path, b"corrupted source page").unwrap();
    assert_eq!(
        service
            .research(request("joint-corrupted", &primary, &secondary))
            .await
            .unwrap_err(),
        "PINNED_DATASET_INVALID"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
