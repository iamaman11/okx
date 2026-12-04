//! Full Research-owner immutable Grid-v2 lineage, fixed-anchor transfer and
//! negative admission tests. Every source candle is cached locally; an empty
//! recorded GET transport makes unintended public reads fail visibly.
use super::*;
use crate::independent_source::test_support::RecordedGet;
use serde_json::{Value, json};
use std::time::Duration;

const TF: u64 = 60_000;
const BARS: u64 = 120;

fn signal() -> Value {
    json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":[
            {"id":"mean","op":"rolling_mean","input":"close","period":2},
            {"id":"buy","op":"greater_than_series","input":"close","other":"mean"}
        ],"result_steps":["buy"]},
        "signal_step":"buy","target_if_true":1,"target_if_false":0,"missing":"hold"
    })
}

fn request(action: &str, key: &str, start: u64, pinned: Option<&str>, candidates: bool) -> Value {
    let mut value = json!({
        "action":action,"idempotency_key":key,
        "instruments":["BTC-USDT"],"timeframe_ms":TF,
        "start_ms":start,"end_ms":start+BARS*TF,
        "graph_signal":signal(),
        "costs":{"maker_fee_bps":0.0,"taker_fee_bps":0.0,
            "slippage_bps":0.0,"funding_mode":"zero_assumption"},
        "data_mode":"counterfactual","seed":19,
    });
    if let Some(artifact) = pinned {
        value["input"] = json!({"kind":"pinned_dataset","artifact_id":artifact});
    }
    if action == "graph_grid" {
        value["variants"] = if candidates {
            json!([
                {"id":"p2","overrides":[{"step_id":"mean","parameter":{"kind":"period","value":2}}]},
                {"id":"p10","overrides":[{"step_id":"mean","parameter":{"kind":"period","value":10}}]}
            ])
        } else {
            json!([
                {"id":"p2","overrides":[{"step_id":"mean","parameter":{"kind":"period","value":2}}]}
            ])
        };
    }
    value
}

fn relative_price(i: u64, mode: u64) -> f64 {
    let t = i as f64;
    match mode {
        0 => 100.0 + t * 0.15 + ((i * 7) % 13) as f64 * 0.4,
        1 => 120.0 - t * 0.1 + ((i * 7) % 11) as f64 * 1.2,
        2 => 100.0 + (t / 3.0).sin() * 5.0 + t * 0.02,
        3 => 100.0 + (t / 7.0).cos() * 8.0 + t * 0.04,
        4 => 100.0 + ((i % 16) as f64 - 8.0) * 1.3,
        5 => 100.0 + ((i * 13 % 29) as f64 - 14.0) * 0.5 + t * 0.03,
        6 => 100.0 + (t / 2.0).sin() * 3.0 + (t / 17.0).cos() * 9.0,
        7 => {
            100.0
                + if (i / 12).is_multiple_of(2) {
                    t * 0.22
                } else {
                    -t * 0.15
                }
        }
        8 => 100.0 + ((i % 9) as f64) * 1.9 - ((i % 3) as f64) * 3.2,
        9 => 100.0 + (t / 12.0).sin() * 15.0 + (t / 2.0).cos() * 1.5,
        10 => 100.0 + (t / 4.0).cos() * 5.0 + (t / 19.0).sin() * 11.0,
        11 => 100.0 + (((i * 71 + 17) % 101) as f64 - 50.0) * 0.28,
        _ => 100.0 + t * 0.03 + ((i * (mode + 7) % 37) as f64 - 18.0) * 0.3,
    }
}

async fn seed_cache(service: &AnalyticsService, start: u64, mode: u64) {
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: TF,
                start_ms: start,
                end_ms: start + BARS * TF,
                closed_only: true,
                schema: 1,
            },
            || async move {
                Ok((0..BARS)
                    .map(|i| {
                        let value = relative_price(i, mode);
                        replay::Bar {
                            time: start + i * TF,
                            open: value,
                            high: value + 2.0,
                            low: value - 2.0,
                            close: value + 0.1,
                            volume: 10.0,
                            funding_rate: None,
                        }
                    })
                    .collect())
            },
        )
        .await
        .unwrap();
}

async fn complete(service: &AnalyticsService, value: Value) -> (String, String) {
    let accepted = service
        .research(serde_json::from_value(value).unwrap())
        .await
        .unwrap();
    let id = accepted["id"].as_str().unwrap().to_owned();
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
            match job.state {
                jobs::State::Completed => return job.artifact.unwrap(),
                jobs::State::Cancelled | jobs::State::Failed | jobs::State::Interrupted => {
                    panic!("anchor fixture failed: {:?}", job.error)
                }
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("anchor fixture timeout");
    (id, artifact)
}

async fn period(
    service: &AnalyticsService,
    name: &str,
    start: u64,
    mode: u64,
    candidates: bool,
) -> (String, String) {
    seed_cache(service, start, mode).await;
    let (_, seed) = complete(
        service,
        request(
            "graph_backtest",
            &format!("{name}_seed"),
            start,
            None,
            false,
        ),
    )
    .await;
    let root: Value = service.artifacts.read_evidence_json(&seed).unwrap();
    let pinned = root["dataset_artifact"].as_str().unwrap();
    complete(
        service,
        request(
            "graph_grid",
            &format!("{name}_grid"),
            start,
            Some(pinned),
            candidates,
        ),
    )
    .await
}

fn reference(result: &(String, String)) -> Value {
    json!({"job_id":result.0,"result_id":result.1})
}

fn selected(service: &AnalyticsService, result: &(String, String)) -> Option<String> {
    let root: Value = service.artifacts.read_evidence_json(&result.1).unwrap();
    root["summary"]["selected_variant_id"]
        .as_str()
        .map(str::to_owned)
}

async fn read(
    service: &AnalyticsService,
    job: &str,
    view: ResearchResultView,
    cursor: Option<String>,
) -> Result<Value, String> {
    service
        .research(ResearchRequest::Result {
            job_id: job.to_owned(),
            cursor,
            limit: 1,
            view,
        })
        .await
}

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

#[tokio::test]
async fn frozen_anchor_scores_its_own_oos_even_when_target_train_picks_other_graph() {
    let transport = RecordedGet::new(vec![]);
    let (directory, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = period(&service, "anchor_seed", TF, 0, false).await;
    assert_eq!(selected(&service, &anchor).as_deref(), Some("p2"));
    let mut targets = None;
    // This synthetic TEST FIXTURE scans a fixed family of TRAIN paths to
    // exercise the disagreement branch, never real-world source selection.
    // No OOS result is queried or used to choose a fixture.
    for mode in 0..20u64 {
        let start = (BARS + 1 + mode * (BARS + 1)) * TF;
        let name = format!("anchor_target_{mode}");
        let target = period(&service, &name, start, mode + 1, true).await;
        if selected(&service, &target).as_deref() == Some("p10") {
            targets = Some(target);
            break;
        }
    }
    let target = targets.expect("synthetic target must select p10 on TRAIN");
    // A second later target exercises chronological ordering and signed
    // pagination without selecting or ranking by its OOS metrics.
    let agreeing = period(
        &service,
        "anchor_second_target",
        (BARS + 1 + 50 * (BARS + 1)) * TF,
        0,
        true,
    )
    .await;
    let target_root: Value = service.artifacts.read_evidence_json(&target.1).unwrap();
    let selected_leaf = target_root["selection_artifact"].as_str().unwrap();
    let selection: Value = service.artifacts.read_evidence_json(selected_leaf).unwrap();
    let anchor_candidate = selection["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["variant_id"] == "p2")
        .unwrap();
    let frozen_p2 = anchor_candidate["leaf_result"].as_str().unwrap();
    let p2_leaf: Value = service.artifacts.read_evidence_json(frozen_p2).unwrap();
    let expected_pnl = p2_leaf["summary"]["pnl"].as_f64().unwrap();
    let p10_candidate = selection["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["variant_id"] == "p10")
        .unwrap();
    let p10_leaf: Value = service
        .artifacts
        .read_evidence_json(p10_candidate["leaf_result"].as_str().unwrap())
        .unwrap();
    let request = json!({
        "action":"graph_grid_anchor_transfer",
        "idempotency_key":"anchor_transfer_frozen_p2",
        "anchor":reference(&anchor),
        "targets":[reference(&agreeing),reference(&target)],
    });
    let (job_id, artifact) = complete(&service, request.clone()).await;
    let root: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    // Exact roundtrip through the authoritative native root; malformed
    // immutable evidence must fail before any projection or derived replay.
    let super::result::ResultBody::GraphGridAnchorTransfer(typed) =
        super::result::read_result_document(&service.artifacts, &artifact).unwrap()
    else {
        panic!("typed GraphGridAnchorTransfer root required");
    };
    typed.validate().unwrap();
    assert_eq!(serde_json::to_value(&*typed).unwrap(), root);
    for (field, replacement) in [
        ("schema", json!("future")),
        ("trading_authority", json!(true)),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = root.clone();
        malformed[field] = replacement;
        let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
        assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    }
    let mut malformed = root.clone();
    malformed["report"]["fixed_anchor_choice_verified"] = json!(false);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());
    let mut malformed = root.clone();
    malformed["report"]["unexpected"] = json!(true);
    let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
    assert!(super::result::read_result_document(&service.artifacts, &id).is_err());

    assert_eq!(root["schema"], "okx.research.graph-grid-anchor-transfer/v1");
    assert_eq!(root["report"]["anchor_variant_id"], "p2");
    assert_eq!(
        root["report"]["targets"][0]["local_selected_variant_id"],
        "p10"
    );
    assert_eq!(
        root["report"]["targets"][0]["anchor_holdout"]["pnl"],
        expected_pnl
    );
    assert_ne!(
        p2_leaf["hash"], p10_leaf["hash"],
        "two distinct candidate graphs have distinct immutable OOS leaves"
    );
    assert!(
        root["report"]["local_selection_disagreement_count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_eq!(root["report"]["target_period_count"], 2);
    assert_eq!(root["report"]["fixed_anchor_choice_verified"], true);
    assert_eq!(root["report"]["source_set_preregistration_verified"], false);
    assert_eq!(root["report"]["trading_authority"], false);
    let mut retained = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut retained).unwrap();
    assert!(retained.contains(&anchor.1));
    assert!(retained.contains(&target.1));
    assert!(retained.contains(&agreeing.1));
    let summary = read(&service, &job_id, ResearchResultView::Summary, None)
        .await
        .unwrap();
    assert_eq!(summary["target_summary"], root["report"]["target_summary"]);
    let page = read(&service, &job_id, ResearchResultView::Variants, None)
        .await
        .unwrap();
    assert_eq!(page["rows"][0]["anchor_holdout"]["pnl"], expected_pnl);
    assert_eq!(page["returned_rows"], 1);
    let cursor = page["next_cursor"].as_str().expect("signed cursor");
    assert!(cursor.starts_with("r1."));
    let tail = read(
        &service,
        &job_id,
        ResearchResultView::Variants,
        Some(cursor.to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(tail["returned_rows"], 1);
    assert!(tail["next_cursor"].is_null());
    let tampered = read(
        &service,
        &job_id,
        ResearchResultView::Variants,
        Some(format!("{cursor}A")),
    )
    .await
    .unwrap_err();
    assert!(tampered.contains("INVALID_CURSOR"), "{tampered}");
    let export = read(&service, &job_id, ResearchResultView::Export, None)
        .await
        .unwrap();
    assert_eq!(
        export["integrity"]["descriptive_aggregation_recomputed"],
        true
    );
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], false);
    assert_eq!(
        export["integrity"]["source_set_preregistration_verified"],
        false
    );
    let retry = service
        .research(serde_json::from_value(request).unwrap())
        .await
        .unwrap();
    assert_eq!(retry["id"], job_id);
    assert_eq!(retry["artifact"], artifact);
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(directory, service).await;
}

#[tokio::test]
async fn anchor_transfer_rejects_missing_candidate_and_overlapping_or_bad_sources_before_job() {
    let transport = RecordedGet::new(vec![]);
    let (directory, service) = artifact_job_fixtures::service_with_source(transport.client());
    let anchor = period(&service, "anchor_negative", TF, 0, false).await;
    let target = period(&service, "target_negative", (BARS + 1) * TF, 1, false).await;
    // Remove the anchor p2 candidate by offering only a p10 graph on a
    // complete, independently ranked target root.
    let no_candidate = {
        let mut value = request(
            "graph_grid",
            "target_no_anchor_graph",
            (BARS + 1) * TF,
            None,
            false,
        );
        let target_root: Value = service.artifacts.read_evidence_json(&target.1).unwrap();
        value["input"] = json!({"kind":"pinned_dataset",
            "artifact_id":target_root["dataset_artifact"]});
        value["variants"] = json!([{
            "id":"p10","overrides":[{"step_id":"mean",
                "parameter":{"kind":"period","value":10}}]
        }]);
        complete(&service, value).await
    };
    let different_costs = {
        let mut value = request(
            "graph_grid",
            "target_economics_mismatch",
            (BARS + 1) * TF,
            None,
            false,
        );
        let target_root: Value = service.artifacts.read_evidence_json(&target.1).unwrap();
        value["input"] = json!({"kind":"pinned_dataset",
            "artifact_id":target_root["dataset_artifact"]});
        value["costs"]["taker_fee_bps"] = json!(10.0);
        complete(&service, value).await
    };
    let overlapping = period(&service, "anchor_overlap", 21 * TF, 2, true).await;
    let before = service.jobs.list(50, None).unwrap();
    for (name, source) in [
        ("overlap", reference(&overlapping)),
        ("no_candidate", reference(&no_candidate)),
        ("different_costs", reference(&different_costs)),
        (
            "bad_sha",
            json!({"job_id":target.0,
            "result_id":format!("sha256:{}","a".repeat(64))}),
        ),
    ] {
        let req: ResearchRequest = serde_json::from_value(json!({
            "action":"graph_grid_anchor_transfer",
            "idempotency_key":format!("anchor_negative_{name}"),
            "anchor":reference(&anchor),"targets":[source],
        }))
        .unwrap();
        assert!(service.research(req).await.is_err(), "{name} must reject");
        assert_eq!(service.jobs.list(50, None).unwrap(), before);
    }
    assert!(transport.routes.lock().unwrap().is_empty());
    cleanup(directory, service).await;
}
