//! P1-A2 owner acceptance: each SPOT graph executes on its own immutable
//! native grid, then its completed Boolean projection joins at decision close.
//! No second graph evaluator, implicit price addition or financial authority.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use okx_research::strategy_registry::ChunkedDataHash;
use okx_research_protocol::strategy_contract::GraphSignalSpec;
use serde_json::{Value, json};
use std::time::Duration;

const MINUTE: u64 = 60_000;
const ETH_TF: u64 = 5 * MINUTE;
const BTC_TF: u64 = 60 * MINUTE;

pub(super) fn candles(prices: &[f64], tf_ms: u64) -> Vec<replay::Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(index, &close)| replay::Bar {
            time: index as u64 * tf_ms,
            open: close - 0.5,
            high: close + 1.0,
            low: close - 1.5,
            close,
            volume: 10.0,
            funding_rate: None,
        })
        .collect()
}

pub(super) fn publish(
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
        "schema":pinned_dataset::DATASET_SCHEMA,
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

fn eth_entry() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"change","op":"returns_series","input":"close"},
            {"id":"entry","op":"greater_than","input":"change","threshold":0.0}
        ],"result_steps":["entry"]},
        "signal_step":"entry","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn btc_native_ema_trend() -> GraphSignalSpec {
    serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"ema","op":"ema_series","input":"close","period":2},
            {"id":"trend","op":"greater_than_series","input":"close","other":"ema"}
        ],"result_steps":["trend"]},
        "signal_step":"trend","target_if_true":1,"target_if_false":0,
        "missing":"hold"
    }))
    .unwrap()
}

fn study(
    key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    gate: JointBooleanGate,
) -> ResearchRequest {
    ResearchRequest::JointGraphStudy {
        idempotency_key: key.into(),
        primary: primary.clone(),
        secondary: secondary.clone(),
        join: JointJoinPolicy::LastCompleted {
            max_age_ms: 10 * MINUTE,
        },
        primary_graph: eth_entry(),
        secondary_graph: btc_native_ema_trend(),
        gate,
        data_mode: ResearchDataMode::Counterfactual,
    }
}

pub(super) async fn completed(
    service: &AnalyticsService,
    request: ResearchRequest,
) -> (String, String) {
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
                    panic!("unexpected native joint graph failure: {:?}", job.error)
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

fn rising_eth() -> Vec<replay::Bar> {
    let prices = (0..48)
        .map(|index| 100.0 + index as f64)
        .collect::<Vec<_>>();
    candles(&prices, ETH_TF)
}

#[tokio::test]
async fn native_hourly_ema_gates_eth_only_after_closed_source_with_strict_null_and_stale() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (eth, _) = publish(&service, "ETH-USDT", ETH_TF, &rising_eth());
    // Native EMA2 on [100, 200, 180]: [unknown, 166.66..., 175.55...].
    // At 03:00 close=180 is ABOVE its native EMA. Repeating the 02:00
    // close=200 twelve times on ETH 5m would incorrectly turn it BELOW EMA.
    let (btc, _) = publish(
        &service,
        "BTC-USDT",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 210.0], BTC_TF),
    );
    let request = study(
        "joint-graph-hourly-native-ema",
        &eth,
        &btc,
        JointBooleanGate::And,
    );
    assert!(request.valid());
    let (job_id, artifact) = completed(&service, request).await;
    let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(manifest["kind"], "joint_graph");
    assert_eq!(manifest["schema"], "okx.research.joint-graph-result/v1");
    assert_eq!(manifest["publication_time_verified"], false);
    assert!(manifest["summary"]["portfolio_pnl"].is_null());
    assert!(manifest["summary"]["trade_count"].is_null());

    let projected = result(&service, &job_id, ResearchResultView::Summary).await;
    let rows = projected["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 48);
    assert_eq!(rows[10]["decision_closed_ms"], 55 * MINUTE);
    assert!(rows[10]["secondary_signal"].is_null());
    assert!(rows[10]["combined_signal"].is_null());
    assert_eq!(rows[11]["decision_closed_ms"], 60 * MINUTE);
    assert!(rows[11]["secondary_signal"].is_null()); // Native EMA warmup.
    assert!(rows[11]["combined_signal"].is_null());
    assert_eq!(rows[35]["decision_closed_ms"], 180 * MINUTE);
    assert_eq!(rows[35]["primary_signal"].as_f64(), Some(1.0));
    assert_eq!(rows[35]["secondary_signal"].as_f64(), Some(1.0));
    assert_eq!(rows[35]["combined_signal"].as_f64(), Some(1.0));
    assert_eq!(
        rows[38]["secondary_unavailable_reason"],
        "JOINT_SOURCE_BAR_STALE"
    );
    assert!(transport.routes.lock().unwrap().is_empty());

    let mut referenced = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut referenced).unwrap();
    assert!(referenced.contains(&eth.artifact_id));
    assert!(referenced.contains(&btc.artifact_id));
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
        "JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED"
    );
    let exported = result(&service, &job_id, ResearchResultView::Export).await;
    assert_eq!(exported["integrity"]["operation_revisions_verified"], true);
    assert_eq!(
        exported["integrity"]["semantic_reexecution_verified"],
        false
    );
    assert_eq!(
        exported["integrity"]["operation_revisions"],
        manifest["operation_revisions"]
    );
    assert!(
        manifest["operation_revisions"]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|operation| operation["op"] == "and")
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
    let (id, repeated_artifact) = completed(
        &reopened,
        study(
            "joint-graph-after-restart",
            &eth,
            &btc,
            JointBooleanGate::And,
        ),
    )
    .await;
    assert_eq!(repeated_artifact, artifact);
    let repeat_rows = result(&reopened, &id, ResearchResultView::Summary).await;
    assert_eq!(repeat_rows["rows"], projected["rows"]);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn boolean_or_is_distinct_from_and_but_unknown_never_becomes_false() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let mut eth_bars = rising_eth();
    // At t=55 min the primary is explicitly false, but BTC 1h remains
    // unknown. The graph's And and Or both remain unknown (strict null).
    eth_bars[10] = candles(&[90.0], ETH_TF)[0].clone();
    eth_bars[10].time = 10 * ETH_TF;
    // At t=180 min BTC's native EMA trend is true while primary is false.
    eth_bars[35] = candles(&[90.0], ETH_TF)[0].clone();
    eth_bars[35].time = 35 * ETH_TF;
    let (eth, _) = publish(&service, "ETH-USDT", ETH_TF, &eth_bars);
    let (btc, _) = publish(
        &service,
        "BTC-USDT",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 210.0], BTC_TF),
    );
    let (and_id, _) = completed(
        &service,
        study("joint-graph-strict-and", &eth, &btc, JointBooleanGate::And),
    )
    .await;
    let (or_id, _) = completed(
        &service,
        study("joint-graph-strict-or", &eth, &btc, JointBooleanGate::Or),
    )
    .await;
    let and = result(&service, &and_id, ResearchResultView::Summary).await;
    let or = result(&service, &or_id, ResearchResultView::Summary).await;
    let a = and["rows"].as_array().unwrap();
    let b = or["rows"].as_array().unwrap();
    assert_eq!(a[10]["primary_signal"].as_f64(), Some(0.0));
    assert!(a[10]["combined_signal"].is_null());
    assert!(b[10]["combined_signal"].is_null());
    assert_eq!(a[35]["primary_signal"].as_f64(), Some(0.0));
    assert_eq!(a[35]["secondary_signal"].as_f64(), Some(1.0));
    assert_eq!(a[35]["combined_signal"].as_f64(), Some(0.0));
    assert_eq!(b[35]["combined_signal"].as_f64(), Some(1.0));
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn future_native_hour_suffix_cannot_rewrite_earlier_eth_decisions() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (eth, _) = publish(&service, "ETH-USDT", ETH_TF, &rising_eth());
    let (baseline, _) = publish(
        &service,
        "BTC-USDT",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 210.0], BTC_TF),
    );
    let (changed_suffix, _) = publish(
        &service,
        "BTC-USDT",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 100.0], BTC_TF),
    );
    let (first, _) = completed(
        &service,
        study(
            "joint-graph-native-prefix-a",
            &eth,
            &baseline,
            JointBooleanGate::And,
        ),
    )
    .await;
    let (second, _) = completed(
        &service,
        study(
            "joint-graph-native-prefix-b",
            &eth,
            &changed_suffix,
            JointBooleanGate::And,
        ),
    )
    .await;
    let a = result(&service, &first, ResearchResultView::Summary).await;
    let b = result(&service, &second, ResearchResultView::Summary).await;
    let a = a["rows"].as_array().unwrap();
    let b = b["rows"].as_array().unwrap();
    assert_eq!(&a[..47], &b[..47]); // All decisions before BTC hour 4 closes.
    assert_ne!(a[47]["secondary_signal"], b[47]["secondary_signal"]);
    assert!(transport.routes.lock().unwrap().is_empty());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn incompatible_quote_spot_port_and_corrupted_sha_reject_before_job_or_http() {
    let transport = RecordedGet::new(vec![]);
    let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
    let (eth, _) = publish(&service, "ETH-USDT", ETH_TF, &rising_eth());
    let (btc, page) = publish(
        &service,
        "BTC-USDT",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 210.0], BTC_TF),
    );
    let (wrong_quote, _) = publish(
        &service,
        "BTC-USDC",
        BTC_TF,
        &candles(&[100.0, 200.0, 180.0, 210.0], BTC_TF),
    );
    let before = service.jobs.snapshot().len();
    assert_eq!(
        service
            .research(study(
                "joint-graph-mixed-currency",
                &eth,
                &wrong_quote,
                JointBooleanGate::And
            ))
            .await
            .unwrap_err(),
        "JOINT_QUOTE_CURRENCY_MISMATCH"
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    let mut non_spot = btc.clone();
    non_spot.instrument = "BTC-USDT-SWAP".into();
    assert!(
        service
            .research(study(
                "joint-graph-swap-port",
                &eth,
                &non_spot,
                JointBooleanGate::And
            ))
            .await
            .unwrap_err()
            .contains("INVALID_SPOT_INSTRUMENT")
    );
    assert_eq!(service.jobs.snapshot().len(), before);
    std::fs::write(&page, b"corrupted immutable source").unwrap();
    assert_eq!(
        service
            .research(study(
                "joint-graph-broken-sha",
                &eth,
                &btc,
                JointBooleanGate::And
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
