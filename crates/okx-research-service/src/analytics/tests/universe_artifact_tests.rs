use super::*;

fn market_row(instrument: String, score: f64) -> Value {
    json!({
        "instrument": instrument, "metrics": {"returns": score}, "units": {"returns": "ratio"},
        "parameters": {"ema_period": null, "atr_period": null, "rsi_period": null},
        "source_start_ms": null, "source_end_ms": null, "unclosed_candles_excluded": null,
        "candle_coverage": null, "quality": "complete", "gaps": []
    })
}

fn market_manifest(pages: Vec<String>, total: usize) -> Value {
    json!({
        "kind": "market_pages", "schema": market::MARKET_RESULT_SCHEMA, "producer": null, "row_pages": pages, "total_rows": total,
        "sources": ["candles"], "correlation_matrix": null,
        "source_io": crate::source_io::SourceIoMeter::default().snapshot()
    })
}

fn completed_market(
    artifact: &str,
    rows: &[Value],
    total: usize,
    job: &str,
    request: &MarketRequest,
    page: Option<Value>,
) -> Value {
    let count = rows.len();
    let mut result = json!({
        "kind":"market", "schema":market::MARKET_RESULT_SCHEMA, "result_artifact":artifact, "rows":rows,
        "total_rows":total, "returned_rows":count, "page_limit":count,
        "next_cursor":(count < total).then(|| format!("{job}:{count}")),
        "job_id":job, "sources":["candles"], "correlation_matrix":null,
        "source_io":crate::source_io::SourceIoMeter::default().snapshot(),
        "query_plan":planner::AnalysisPlan::compile_market(request).unwrap(),
        "market_request_fingerprint":okx_research::canonical_sha256(&("market/733.cursor-v2",request,&page)).unwrap(),
    });
    if let Some(page) = page {
        result["universe_page"] = page;
    }
    result
}

fn fixture_request() -> MarketRequest {
    serde_json::from_value(json!({
        "action":"screen","instruments":["BTC-USDT-SWAP"],"fields":["returns"],
        "timeframe_ms":60000,"start_ms":0,"end_ms":6000000,"limit":12
    }))
    .unwrap()
}

fn next_page(store: &ResearchArtifactStore, root: Value, cursor: &str) -> Result<Value, String> {
    let root: market::MarketCompleted = serde_json::from_value(root).map_err(|e| e.to_string())?;
    serde_json::to_value(market::continue_market_page(store, root, cursor)?)
        .map_err(|e| e.to_string())
}

#[test]
fn global_rank_cursor_uses_persisted_pages_without_refetch() {
    let (root, service) = super::artifact_job_fixtures::service();
    let scores = (0..57)
        .map(|i| market_row(format!("A{i:03}"), (57 - i) as f64))
        .collect::<Vec<_>>();
    let first = service
        .artifacts
        .publish_evidence(&scores[..50].to_vec())
        .unwrap()
        .0;
    let second = service
        .artifacts
        .publish_evidence(&scores[50..].to_vec())
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&market_manifest(vec![first, second], 57))
        .unwrap()
        .0;
    let stored: Value = service.artifacts.read_evidence_json(&manifest).unwrap();
    let result::ResultBody::MarketPages(typed) =
        result::read_result_document(&service.artifacts, &manifest).unwrap()
    else {
        panic!("typed MarketPages required");
    };
    assert_eq!(serde_json::to_value(&*typed).unwrap(), stored);
    for (field, replacement) in [
        ("total_rows", json!(512)),
        ("row_pages", json!(["invalid"])),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = stored.clone();
        malformed[field] = replacement;
        let id = service.artifacts.publish_evidence(&malformed).unwrap().0;
        assert!(result::read_result_document(&service.artifacts, &id).is_err());
    }
    let result = completed_market(
        &manifest,
        &scores[..12],
        57,
        &"f".repeat(64),
        &fixture_request(),
        Some(json!({
            "schema":"okx.market.universe-page/v1",
            "source":"venue_reference_registry",
            "reference_generation":"generation-a",
            "reference_received_at":"2026-12-04T00:00:00Z",
            "global_ranking":true,
            "scope":"complete_venue_universe",
            "has_more":true,
            "next_after_instrument":null,
            "universe_size":57,
            "page_count":12
        })),
    );
    let page = next_page(&service.artifacts, result.clone(), "48").unwrap();
    assert_eq!(page["rows"][0]["instrument"], "A048");
    assert_eq!(page["returned_rows"], 9);
    assert_eq!(page["next_cursor"], Value::Null);
    assert_eq!(page["universe_page"]["has_more"], false);
    assert_eq!(
        next_page(&service.artifacts, result, "57").unwrap_err(),
        "GLOBAL_RANK_CURSOR_OUT_OF_RANGE"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn ordinary_market_cursor_reads_exact_persisted_pages() {
    let (root, service) = super::artifact_job_fixtures::service();
    let scores = (0..105)
        .map(|i| market_row(format!("I{i:03}"), i as f64))
        .collect::<Vec<_>>();
    let mut pages = Vec::new();
    for chunk in scores.chunks(50) {
        pages.push(service.artifacts.publish_evidence(&chunk).unwrap().0);
    }
    let manifest = service
        .artifacts
        .publish_evidence(&market_manifest(pages, 105))
        .unwrap()
        .0;
    let job = "a".repeat(64);
    let first = completed_market(
        &manifest,
        &scores[..13],
        105,
        &job,
        &fixture_request(),
        None,
    );
    assert_eq!(first["next_cursor"], format!("{job}:13"));
    assert_eq!(first["page_limit"], 13);
    let next = next_page(&service.artifacts, first, "49").unwrap();
    assert_eq!(next["rows"][0]["instrument"], "I049");
    assert_eq!(next["rows"][1]["instrument"], "I050");
    assert_eq!(next["returned_rows"], 13);
    assert_eq!(next["next_cursor"], format!("{job}:62"));
    assert!(next["universe_page"].is_null());
    assert_eq!(
        next_page(&service.artifacts, next, "105").unwrap_err(),
        "MARKET_CURSOR_OUT_OF_RANGE"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn queued_market_page_zero_reads_the_original_job_after_its_time_bucket() {
    let (root, service) = super::artifact_job_fixtures::service();
    let request: MarketRequest = serde_json::from_value(json!({
        "action":"screen","instruments":["BTC-USDT-SWAP"],
        "fields":["returns"],"timeframe_ms":60000,
        "start_ms":0,"end_ms":6000000,"limit":1
    }))
    .unwrap();
    assert!(request.valid());
    let job_id = "a".repeat(64);
    let row = market_row("BTC-USDT-SWAP".into(), 0.1);
    let row_page = service
        .artifacts
        .publish_evidence(&vec![row.clone()])
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&market_manifest(vec![row_page], 1))
        .unwrap()
        .0;
    let first_page = completed_market(&manifest, &[row], 1, &job_id, &request, None);
    let artifact = service.artifacts.publish_evidence(&first_page).unwrap().0;
    let (_, created, _) = service
        .jobs
        .enqueue(format!("market-{job_id}"), job_id.clone())
        .unwrap();
    assert!(created);
    assert!(
        service
            .jobs
            .update(&job_id, jobs::State::Completed, Some(artifact), None)
            .unwrap()
    );

    let mut resumed = request.clone();
    resumed.cursor = Some(format!("{job_id}:0"));
    assert_eq!(
        service.market(resumed.clone(), None, None).await.unwrap(),
        first_page
    );
    assert_eq!(
        service.jobs.snapshot().len(),
        1,
        "resume must not enqueue again"
    );

    // A job ID alone does not authorize a different typed query to read its result.
    resumed.fields = vec!["log_returns".into()];
    assert_eq!(
        service.market(resumed, None, None).await.unwrap_err(),
        "MARKET_CURSOR_REQUEST_MISMATCH"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t13_t14_retention_traverses_market_source_pages_and_preserves_pinned_twin() {
    let (root, service) = super::artifact_job_fixtures::service();
    let points = service
        .artifacts
        .publish_evidence(&vec![(60000, 2.0)])
        .unwrap()
        .0;
    let source = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"okx.market.normalized-source/v2",
            "source":"open_interest", "chunks":[points], "observed_points":1
        }))
        .unwrap()
        .0;
    let row = json!({
        "instrument":"BTC-USDT-SWAP",
        "source_captures":{"open_interest":{"evidence_artifact":source}}
    });
    let row_page = service
        .artifacts
        .publish_evidence(&vec![row.clone()])
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"market_pages", "row_pages":[row_page], "total_rows":1
        }))
        .unwrap()
        .0;
    let result = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"market", "result_artifact":manifest, "rows":[row],
            "job_id":"f".repeat(64), "total_rows":1
        }))
        .unwrap()
        .0;
    let mut graph = std::collections::BTreeSet::new();
    service.artifact_graph(&result, &mut graph).unwrap();
    assert!(
        graph.contains(&points),
        "source observations must remain reachable"
    );
    assert!(graph.contains(&source));
    assert!(graph.contains(&row_page));
    assert!(graph.contains(&manifest));
    for (key, job_id) in [
        ("market-expiring", "a".repeat(64)),
        ("market-pinned", "b".repeat(64)),
    ] {
        service.jobs.enqueue(key.into(), job_id.clone()).unwrap();
        service
            .jobs
            .update(&job_id, jobs::State::Completed, Some(result.clone()), None)
            .unwrap();
    }
    service.pin_job(&"b".repeat(64), true).unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86400000;
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    for id in [&result, &manifest, &row_page, &source, &points] {
        assert!(
            service.artifacts.read_evidence(id).is_ok(),
            "pinned twin retains {id}"
        );
    }
    service.pin_job(&"b".repeat(64), false).unwrap();
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    for id in [&result, &manifest, &row_page, &source, &points] {
        assert!(service.artifacts.read_evidence(id).is_err(), "expired {id}");
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn market_universe_metadata_persisted_with_final_artifact_and_queue() {
    let page = json!({
        "schema":"okx.market.universe-page/v1",
        "source":"venue_reference_registry",
        "reference_generation":"generation-a",
        "reference_received_at":"2026-12-04T00:00:00Z",
        "next_after_instrument":"BTC-USDT-SWAP",
        "has_more":true,
        "global_ranking":false,
        "scope":"bounded_market_page",
        "universe_size":2,
        "page_count":1
    });
    let (root, service) = super::artifact_job_fixtures::service();
    let manifest = service
        .artifacts
        .publish_evidence(&market_manifest(vec![], 0))
        .unwrap()
        .0;
    let job = "e".repeat(64);
    let complete = completed_market(
        &manifest,
        &[],
        0,
        &job,
        &fixture_request(),
        Some(page.clone()),
    );
    assert_eq!(complete["universe_page"], page);
    assert_eq!(complete["job_id"], job);
    let artifact = service.artifacts.publish_evidence(&complete).unwrap().0;
    let persisted: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(
        persisted["universe_page"]["reference_generation"],
        "generation-a"
    );
    assert_eq!(
        persisted["universe_page"]["next_after_instrument"],
        "BTC-USDT-SWAP"
    );
    let typed: crate::public_catalog::UniversePage = serde_json::from_value(page.clone()).unwrap();
    assert_eq!(
        with_universe_page(json!({"state":"queued"}), Some(&typed)).unwrap()["universe_page"],
        page
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn old_market_result_and_page_contracts_are_rejected() {
    let (root, service) = super::artifact_job_fixtures::service();
    let mut manifest = market_manifest(Vec::new(), 0);
    manifest.as_object_mut().unwrap().remove("schema");
    let id = service.artifacts.publish_evidence(&manifest).unwrap().0;
    assert!(market::read_market_pages(&service.artifacts, &id).is_err());
    let mut result = completed_market(&id, &[], 0, &"f".repeat(64), &fixture_request(), None);
    result.as_object_mut().unwrap().remove("schema");
    assert!(serde_json::from_value::<market::MarketCompleted>(result).is_err());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn obsolete_market_retirement_preserves_current_and_shared_evidence() {
    let (root, service) = super::artifact_job_fixtures::service();
    let shared = service
        .artifacts
        .publish_evidence(&json!([1, 2, 3]))
        .unwrap()
        .0;
    let page = service
        .artifacts
        .publish_evidence(&market_manifest(vec![shared.clone()], 3))
        .unwrap()
        .0;
    let old_id = "a".repeat(64);
    let current_id = "b".repeat(64);
    let old = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"market","job_id":old_id,"result_artifact":page
        }))
        .unwrap()
        .0;
    let current = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"market","schema":market::MARKET_RESULT_SCHEMA,
            "job_id":current_id,"result_artifact":page
        }))
        .unwrap()
        .0;
    for (job, artifact) in [(&old_id, &old), (&current_id, &current)] {
        service
            .jobs
            .enqueue(format!("market-{job}"), job.clone())
            .unwrap();
        service
            .jobs
            .update(job, jobs::State::Completed, Some(artifact.clone()), None)
            .unwrap();
    }
    let retired = service.retire_obsolete_market().unwrap();
    assert_eq!(retired.collected_jobs, 1);
    assert_eq!(retired.removed_artifacts, 1);
    let old_job = service.jobs.get(&old_id).unwrap();
    assert!(old_job.artifact.is_none());
    assert_eq!(
        old_job.error.as_deref(),
        Some("RESULT_OBSOLETE_MARKET_CONTRACT")
    );
    assert!(service.artifacts.read_evidence(&old).is_err());
    for id in [&current, &page, &shared] {
        assert!(service.artifacts.read_evidence(id).is_ok());
    }
    assert_eq!(
        service.jobs.get(&current_id).unwrap().artifact,
        Some(current)
    );
    assert_eq!(service.retire_obsolete_market().unwrap().collected_jobs, 0);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn obsolete_market_retirement_refuses_protected_results() {
    let (root, service) = super::artifact_job_fixtures::service();
    let job = "a".repeat(64);
    let manifest = service
        .artifacts
        .publish_evidence(&market_manifest(Vec::new(), 0))
        .unwrap()
        .0;
    let old = service
        .artifacts
        .publish_evidence(&json!({
            "kind":"market","job_id":job,"result_artifact":manifest
        }))
        .unwrap()
        .0;
    service
        .jobs
        .enqueue(format!("market-{job}"), job.clone())
        .unwrap();
    service
        .jobs
        .update(&job, jobs::State::Completed, Some(old.clone()), None)
        .unwrap();
    service.pin_job(&job, true).unwrap();
    assert_eq!(
        service.retire_obsolete_market().unwrap_err(),
        "RESEARCH_RETENTION_OBSOLETE_MARKET_PROTECTED"
    );
    assert!(service.artifacts.read_evidence(&old).is_ok());
    assert_eq!(service.jobs.get(&job).unwrap().artifact, Some(old));
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
