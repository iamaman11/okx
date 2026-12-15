use super::super::{Jobs, State as JobState};
use super::*;
fn jobs(label: &str) -> (Jobs, std::path::PathBuf) {
    let path = std::env::temp_dir()
        .join(format!(
            "okx-job-diagnostic-{label}-{}-{}.sqlite",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ))
        .join("catalog.sqlite");
    (Jobs::open(path.clone()).unwrap(), path)
}

#[tokio::test]
async fn source_and_queue_observations_survive_failed_job_and_restart() {
    use okx_research_protocol::research_ipc::PublicSourceRequest;
    let (jobs, path) = jobs("source-queue");
    let id = "a".repeat(64);
    jobs.enqueue("source-key".into(), id.clone()).unwrap();
    assert!(
        jobs.update_with_observation(&id, JobState::Running, None, None, Some(27), None)
            .unwrap()
    );
    let meter = std::sync::Arc::new(crate::source_io::SourceIoMeter::default());
    crate::source_io::observe(meter.clone(), async {
        let attempt = crate::source_io::request_started(&PublicSourceRequest::Candles {
            instrument: "BTC-USDT-SWAP".into(),
            bar: "1m".into(),
            after: None,
            before: None,
            limit: 100,
            queued: false,
        });
        attempt.finished(&Err("RESEARCH_PUBLIC_HTTP_FAILED".into()));
    })
    .await;
    assert!(
        jobs.update_with_observation(
            &id,
            JobState::Failed,
            None,
            Some("RESEARCH_PUBLIC_HTTP_FAILED".into()),
            None,
            Some(meter.job_observation().unwrap()),
        )
        .unwrap()
    );
    let before = jobs.diagnostic_readback(&id);
    assert_eq!(before["job"]["error_code"], "RESEARCH_PUBLIC_HTTP_FAILED");
    assert_eq!(before["job"]["failure_class"], "source");
    let evidence = &before["job"]["diagnostic_evidence"];
    let source = &evidence["source"];
    let candles = &source["source_calls"]["candles"];
    assert_eq!(evidence["queue_wait_ms"], 27);
    assert_eq!(source["scope"], "research_job_execution");
    assert_eq!(candles["proxy_errors"], 1);
    assert!(candles["host_transport_send_invocations"].is_null());
    assert!(source["venue_http_requests"].is_null());
    assert!(before["job"]["result_ref"].is_null());
    drop(jobs);
    let restored = Jobs::open(path).unwrap().diagnostic_readback(&id);
    assert_eq!(restored["job"]["diagnostic_evidence"], *evidence);
    assert_eq!(restored["job"]["origin"], "durable_startup_subset");
}

#[test]
fn source_and_cache_errors_retain_exact_safe_code_on_live_and_restart_readback() {
    let (jobs, path) = jobs("source-reasons");
    let codes = [
        "RESEARCH_PUBLIC_TRANSPORT_FAILED",
        "RESEARCH_PUBLIC_HTTP_FAILED",
        "RESEARCH_PUBLIC_BODY_TOO_LARGE",
        "FUNDING_REALIZED_RATE_UNAVAILABLE",
        "FUNDING_REALIZED_RATE_INVALID",
        "FUNDING_CONFLICTING_EVENT_TIMESTAMP",
        "CACHE_MEMORY_LIMIT",
        "CANDLE_SOURCE_PAGE_CONFLICT",
        "PINNED_DATASET_INVALID",
        "PINNED_DATASET_MISMATCH",
        "PINNED_DATASET_EXPIRED",
        "PINNED_DATASET_UNAVAILABLE",
        "ANALYTICAL_SOURCE_UNAVAILABLE",
        "PINNED_DATASET_UNVERIFIED",
        "PIN_DATASET_INCOMPLETE_GRID",
        "PIN_DATASET_INVALID_OHLCV",
        "PIN_DATASET_VERIFICATION_FAILED",
        "PIN_DATASET_RESULT_INVALID",
        "PIN_DATASET_RESULT_VIEW_UNSUPPORTED",
        "JOINT_REQUEST_KIND_MISMATCH",
        "JOINT_HISTORICAL_PUBLICATION_UNVERIFIED",
        "JOINT_PRIMARY_RANGE_INVALID",
        "JOINT_SECONDARY_RANGE_INVALID",
        "JOINT_DATASET_RANGE_MISMATCH",
        "JOINT_ECONOMIC_BASIS_MISMATCH",
        "JOINT_QUOTE_CURRENCY_MISMATCH",
        "JOINT_INVALID_MAX_AGE",
        "JOINT_SERIES_INVALID_RANGE",
        "JOINT_SERIES_BAR_LIMIT",
        "JOINT_SERIES_SOURCE_LENGTH_MISMATCH",
        "JOINT_SERIES_NONFINITE_VALUE",
        "JOINT_PEARSON_LENGTH_MISMATCH",
        "JOINT_PEARSON_INVALID_CLOSE",
        "JOINT_PEARSON_RETURN_OVERFLOW",
        "JOINT_PEARSON_STATISTICS_OVERFLOW",
        "JOINT_PEARSON_NUMERIC_INCONSISTENCY",
        "JOINT_GRAPH_REQUEST_KIND_MISMATCH",
        "JOINT_GRAPH_HISTORICAL_PUBLICATION_UNVERIFIED",
        "JOINT_GRAPH_PRIMARY_RANGE_INVALID",
        "JOINT_GRAPH_SECONDARY_RANGE_INVALID",
        "JOINT_GRAPH_DATASET_RANGE_MISMATCH",
        "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH",
        "JOINT_GRAPH_INVALID_MAX_AGE",
        "JOINT_GRAPH_TIMESTAMP_OVERFLOW",
        "JOINT_GRAPH_INVALID_BOOLEAN_SIGNAL",
        "JOINT_GRAPH_RESULT_MANIFEST_INVALID",
        "JOINT_GRAPH_RESULT_SAMPLE_INVALID",
        "JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED",
        "JOINT_GRAPH_RANGE_INVALID",
        "JOINT_GRAPH_NATIVE_GRID_MISMATCH",
        "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED",
        "JOINT_GRAPH_GATE_UNSUPPORTED",
        "JOINT_GRAPH_BOOLEAN_INVALID",
        "JOINT_GRAPH_TOTAL_BARS_LIMIT",
        "JOINT_GRAPH_CELLS_LIMIT",
        "JOINT_GATE_PORTFOLIO_REQUEST_KIND_MISMATCH",
        "JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED",
        "JOINT_GATE_PORTFOLIO_DATASET_COUNT_MISMATCH",
        "JOINT_GATE_PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH",
        "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID",
        "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH",
        "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH",
        "JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED",
        "PAIR_RESIDUAL_REQUEST_KIND_MISMATCH",
        "PAIR_RESIDUAL_HISTORICAL_PUBLICATION_UNVERIFIED",
        "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID",
        "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID",
        "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH",
        "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH",
        "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID",
        "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID",
        "PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED",
        "PAIR_RESIDUAL_INVALID_FIXED_BETA",
        "PAIR_RESIDUAL_TIMEFRAME_MISMATCH",
        "PAIR_RESIDUAL_TOTAL_BARS_LIMIT",
        "PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH",
        "PAIR_RESIDUAL_INVALID_CLOSE",
        "PAIR_RESIDUAL_INTERNAL_GAP",
        "PAIR_RESIDUAL_RETURN_OVERFLOW",
        "PAIR_RESIDUAL_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION",
        "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID",
        "PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS",
        "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID",
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID",
        "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID",
        "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED",
        "PAIR_SENSITIVITY_REQUEST_KIND_MISMATCH",
        "PAIR_SENSITIVITY_RESOURCE_LIMIT",
        "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID",
        "PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED",
        "PAIR_LAGGED_REQUEST_KIND_MISMATCH",
        "PAIR_LAGGED_RESULT_MANIFEST_INVALID",
        "PAIR_LAGGED_RESULT_SAMPLE_INVALID",
        "PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED",
        "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT",
        "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS",
        "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE",
        "SOURCE_ADMISSION_QUEUE_FULL",
        "SOURCE_ADMISSION_TIMEOUT",
        "SOURCE_ADMISSION_CLOSED",
        "RESEARCH_PUBLIC_ADMISSION_QUEUE_FULL",
        "RESEARCH_PUBLIC_ADMISSION_TIMEOUT",
        "RESEARCH_PUBLIC_ADMISSION_CLOSED",
    ];
    for (index, code) in codes.iter().enumerate() {
        let id = format!("{index:064x}");
        jobs.enqueue(format!("key-{index}"), id.clone()).unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        assert_eq!(safe_reason(code), *code);
        assert_eq!(jobs.diagnostic_readback(&id)["job"]["error_code"], *code);
    }
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    for (index, code) in codes.iter().enumerate() {
        assert_eq!(
            reopened.diagnostic_readback(&format!("{index:064x}"))["job"]["error_code"],
            *code
        );
    }
}

#[test]
fn joint_gate_and_reused_decimal_ledger_reasons_preserve_exact_sql_rust_parity() {
    // These are emitted by the new adapter and by the pre-existing shared
    // Decimal portfolio path. An exact whitelist is intentional: raw errors
    // may contain source credentials, parameters, URLs, or SQL internals.
    let known = [
        (
            "GRAPH_GRID_OOS_MULTI_PERIOD_SELECTED_GRAPH_MISMATCH",
            "contract",
        ),
        (
            "GRAPH_GRID_ANCHOR_TRANSFER_INSUFFICIENT_HOLDOUT_BARS",
            "contract",
        ),
        (
            "GRAPH_GRID_ANCHOR_TRANSFER_HOLDOUT_LENGTH_MISMATCH",
            "contract",
        ),
        ("JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED", "contract"),
        ("JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH", "contract"),
        (
            "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH",
            "contract",
        ),
        ("PORTFOLIO_GRAPH_CELLS_LIMIT", "resource"),
        ("PORTFOLIO_BARS_LIMIT:8192", "resource"),
        ("PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN", "contract"),
        ("PORTFOLIO_RESULT_MANIFEST_INVALID", "contract"),
        ("PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH", "contract"),
        ("PIN_DATASET_VERIFICATION_FAILED", "source"),
        ("CANDLE_SOURCE_PAGE_CONFLICT", "source"),
    ];
    let (jobs, path) = jobs("p1-d1-diagnostic-parity");
    for (index, (code, class)) in known.iter().enumerate() {
        let id = format!("{index:064x}");
        jobs.enqueue(format!("private-request-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        let expected = if *code == "PORTFOLIO_BARS_LIMIT:8192" {
            "PORTFOLIO_BARS_LIMIT"
        } else {
            *code
        };
        assert_eq!(safe_reason(code), expected);
        let snapshot = jobs.diagnostic_readback(&id);
        assert_eq!(snapshot["job"]["error_code"], expected);
        assert_eq!(snapshot["job"]["failure_class"], *class);
        assert!(!snapshot.to_string().contains("private-request"));
    }
    let injected = [
        "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH:private-key=DO_NOT_LEAK",
        "PIN_DATASET_VERIFICATION_FAILED:DO_NOT_LEAK",
        "CANDLE_SOURCE_PAGE_CONFLICT\nDO_NOT_LEAK",
        "PORTFOLIO_BARS_LIMIT:999999:DO_NOT_LEAK",
    ];
    for (index, code) in injected.iter().enumerate() {
        let id = format!("{:064x}", index + known.len());
        jobs.enqueue(format!("secret-key-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        assert_eq!(safe_reason(code), "UNCLASSIFIED_RESEARCH_ERROR");
        let snapshot = jobs.diagnostic_readback(&id);
        assert_eq!(snapshot["job"]["error_code"], "UNCLASSIFIED_RESEARCH_ERROR");
        assert_eq!(snapshot["job"]["failure_class"], "unclassified");
        assert!(!snapshot.to_string().contains("DO_NOT_LEAK"));
        assert!(!snapshot.to_string().contains("secret-key"));
    }
    drop(jobs);
    let restored = Jobs::open(path).unwrap();
    for (index, (code, class)) in known.iter().enumerate() {
        let expected = if *code == "PORTFOLIO_BARS_LIMIT:8192" {
            "PORTFOLIO_BARS_LIMIT"
        } else {
            *code
        };
        let snapshot = restored.diagnostic_readback(&format!("{index:064x}"));
        assert_eq!(snapshot["job"]["error_code"], expected);
        assert_eq!(snapshot["job"]["failure_class"], *class);
        assert_eq!(snapshot["job"]["origin"], "durable_startup_subset");
    }
    for index in 0..injected.len() {
        let snapshot = restored.diagnostic_readback(&format!("{:064x}", index + known.len()));
        assert_eq!(snapshot["job"]["error_code"], "UNCLASSIFIED_RESEARCH_ERROR");
        assert!(!snapshot.to_string().contains("DO_NOT_LEAK"));
    }
}

#[test]
fn train_fit_diagnostics_are_bounded_and_identical_before_and_after_restart() {
    let (jobs, path) = jobs("pair-ols-reasons");
    let train_codes = [
        "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION",
        "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID",
        "PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT",
        "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS",
        "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE",
    ];
    for (index, code) in train_codes.iter().enumerate() {
        let id = format!("{index:064x}");
        jobs.enqueue(format!("train-code-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        let live = jobs.diagnostic_readback(&id);
        assert_eq!(live["job"]["error_code"], *code);
        assert_eq!(live["job"]["failure_class"], "contract");
        assert_eq!(safe_reason(code), *code);
    }
    drop(jobs);
    let restored = Jobs::open(path).unwrap();
    for (index, code) in train_codes.iter().enumerate() {
        let snapshot = restored.diagnostic_readback(&format!("{index:064x}"));
        assert_eq!(snapshot["job"]["error_code"], *code);
        assert_eq!(snapshot["job"]["failure_class"], "contract");
        assert!(!snapshot.to_string().contains("train-code-"));
    }
    let injected = "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW:secret=DO_NOT_LEAK";
    assert_eq!(safe_reason(injected), "UNCLASSIFIED_RESEARCH_ERROR");
    let injected_id = "f".repeat(64);
    restored
        .enqueue("private-ols-error".into(), injected_id.clone())
        .unwrap();
    restored
        .update(&injected_id, JobState::Failed, None, Some(injected.into()))
        .unwrap();
    let redacted = restored.diagnostic_readback(&injected_id);
    assert_eq!(redacted["job"]["error_code"], "UNCLASSIFIED_RESEARCH_ERROR");
    assert!(!redacted.to_string().contains("DO_NOT_LEAK"));
    assert!(!redacted.to_string().contains("private-ols-error"));
}

#[test]
fn walk_forward_diagnostics_preserve_safe_stage_codes_across_restart() {
    let (jobs, path) = jobs("pair-walk-forward-reasons");
    let codes = [
        "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS",
        "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID",
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID",
        "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID",
        "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED",
    ];
    for (index, code) in codes.iter().enumerate() {
        let id = format!("{index:064x}");
        jobs.enqueue(format!("walk-forward-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        let snapshot = jobs.diagnostic_readback(&id);
        assert_eq!(safe_reason(code), *code);
        assert_eq!(snapshot["job"]["error_code"], *code);
        assert_eq!(snapshot["job"]["failure_class"], "contract");
        assert!(!snapshot.to_string().contains("walk-forward-"));
    }
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    for (index, code) in codes.iter().enumerate() {
        let snapshot = reopened.diagnostic_readback(&format!("{index:064x}"));
        assert_eq!(snapshot["job"]["error_code"], *code);
        assert_eq!(snapshot["job"]["failure_class"], "contract");
    }
    assert_eq!(
        safe_reason("PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID:api_token=private"),
        "UNCLASSIFIED_RESEARCH_ERROR"
    );
}

#[test]
fn p1a3c3_diagnostics_preserve_safe_codes_after_restart_without_echoing_secrets() {
    let (jobs, path) = jobs("p1-a3c3-reasons");
    let codes = [
        "PAIR_SENSITIVITY_RESOURCE_LIMIT",
        "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID",
        "PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED",
        "PAIR_LAGGED_RESULT_MANIFEST_INVALID",
        "PAIR_LAGGED_RESULT_SAMPLE_INVALID",
        "PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED",
    ];
    for (index, code) in codes.iter().enumerate() {
        let id = format!("{index:064x}");
        jobs.enqueue(format!("private-p1a3c3-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Failed, None, Some((*code).into()))
            .unwrap();
        let evidence = jobs.diagnostic_readback(&id);
        assert_eq!(safe_reason(code), *code);
        assert_eq!(evidence["job"]["error_code"], *code);
        assert_eq!(evidence["job"]["failure_class"], "contract");
        assert!(!evidence.to_string().contains("private-p1a3c3"));
    }
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    for (index, code) in codes.iter().enumerate() {
        assert_eq!(
            reopened.diagnostic_readback(&format!("{index:064x}"))["job"]["error_code"],
            *code
        );
    }
    assert_eq!(
        safe_reason("PAIR_LAGGED_RESULT_SAMPLE_INVALID:api_token=private"),
        "UNCLASSIFIED_RESEARCH_ERROR"
    );
}

#[test]
fn terminal_job_rejects_late_evidence_and_corrupt_evidence_is_never_echoed() {
    let (jobs, _) = jobs("source-fence");
    let id = "c".repeat(64);
    jobs.enqueue("cancelled-source".into(), id.clone()).unwrap();
    jobs.update(&id, JobState::Cancelled, None, Some("CANCELLED".into()))
        .unwrap();
    assert!(
        !jobs
            .update_with_observation(
                &id,
                JobState::Failed,
                None,
                Some("RESEARCH_PUBLIC_HTTP_FAILED".into()),
                Some(100),
                None,
            )
            .unwrap()
    );
    assert!(jobs.diagnostic_readback(&id)["job"]["diagnostic_evidence"].is_null());
    let db = jobs.db.lock().unwrap();
    db.execute(
        "UPDATE research_jobs SET diagnostic_evidence=?2 WHERE id=?1",
        rusqlite::params![id, "{\"secret\":\"DO_NOT_LEAK\"}"],
    )
    .unwrap();
    jobs.diagnostic.publish_id(&db, &id);
    drop(db);
    let snapshot = jobs.diagnostic_readback(&id);
    assert!(snapshot["job"]["diagnostic_evidence"].is_null());
    assert!(!snapshot.to_string().contains("DO_NOT_LEAK"));

    // Corrupt optional telemetry is not permitted to fail an authoritative
    // terminal transition. It remains absent in the read-only projection.
    let active = "d".repeat(64);
    jobs.enqueue("failed-source".into(), active.clone())
        .unwrap();
    let db = jobs.db.lock().unwrap();
    db.execute(
        "UPDATE research_jobs SET diagnostic_evidence=?2 WHERE id=?1",
        rusqlite::params![active, "{\"secret\":\"DO_NOT_LEAK\"}"],
    )
    .unwrap();
    drop(db);
    assert!(
        jobs.update_with_observation(
            &active,
            JobState::Failed,
            None,
            Some("RESEARCH_PUBLIC_HTTP_FAILED".into()),
            Some(99),
            None,
        )
        .unwrap()
    );
    let clean = jobs.diagnostic_readback(&active);
    assert_eq!(clean["job"]["state"], "failed");
    assert!(clean["job"]["diagnostic_evidence"].is_null());
    assert!(!clean.to_string().contains("DO_NOT_LEAK"));
}

#[test]
fn job_diagnostic_is_local_while_catalog_owner_is_busy() {
    let (jobs, _) = jobs("busy");
    jobs.enqueue("private-key".into(), "a".repeat(64)).unwrap();
    jobs.update(&"a".repeat(64), JobState::Running, None, None)
        .unwrap();
    let before = jobs.diagnostic_readback(&"a".repeat(64));
    let lock = jobs.db.lock().unwrap();
    let reader = jobs.clone();
    let (send, recv) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        send.send(reader.diagnostic_readback(&"a".repeat(64)))
            .unwrap()
    });
    let observed = recv.recv_timeout(std::time::Duration::from_millis(200));
    drop(lock);
    thread.join().unwrap();
    let observed = observed.expect("diagnostic waited for catalog SQL mutex");
    assert_eq!(observed["job"]["state"], "running");
    assert_eq!(observed["job"]["progress"], 10);
    assert_eq!(observed["job"]["generation"], before["job"]["generation"]);
    assert!(!observed.to_string().contains("private-key"));
}
#[test]
fn job_diagnostic_contention_is_visible_and_does_not_change_sql_outcomes() {
    let (jobs, _) = jobs("contention");
    let id = "b".repeat(64);
    jobs.enqueue("enqueue".into(), id.clone()).unwrap();
    let held = jobs.diagnostic.state.write().unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&id)["reason_code"],
        "JOB_TRACE_BUSY"
    );
    jobs.update(&id, JobState::Running, None, None).unwrap();
    drop(held);
    let partial = jobs.diagnostic_readback(&id);
    assert_eq!(partial["job"]["state"], "queued");
    assert_eq!(partial["dropped_events"], 1);
    assert_eq!(partial["history"], "UNKNOWN");
    jobs.update(
        &id,
        JobState::Failed,
        None,
        Some("credential=DO_NOT_LEAK".into()),
    )
    .unwrap();
    let current = jobs.diagnostic_readback(&id);
    assert_eq!(current["job"]["state"], "failed");
    assert_eq!(current["job"]["error_code"], "UNCLASSIFIED_RESEARCH_ERROR");
    assert!(!current.to_string().contains("DO_NOT_LEAK"));
    assert_eq!(jobs.get(&id).unwrap().state, JobState::Failed);
}
#[test]
fn job_diagnostic_tracks_cancel_pin_expiry_and_restart_durable_subset() {
    let (jobs, path) = jobs("mutations");
    let cancelled = "c".repeat(64);
    jobs.enqueue("cancel-input".into(), cancelled.clone())
        .unwrap();
    jobs.cancel(&cancelled, "private-cancel-key").unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&cancelled)["job"]["state"],
        "cancelled"
    );
    let id = "d".repeat(64);
    let artifact = "e".repeat(64);
    jobs.enqueue("complete".into(), id.clone()).unwrap();
    jobs.update(&id, JobState::Completed, Some(artifact.clone()), None)
        .unwrap();
    jobs.pin(&id, true).unwrap();
    assert_eq!(jobs.diagnostic_readback(&id)["job"]["pinned"], true);
    jobs.pin(&id, false).unwrap();
    jobs.expire_terminal_artifact(&id, &artifact).unwrap();
    let expired = jobs.diagnostic_readback(&id);
    assert_eq!(expired["job"]["result_ref"], Value::Null);
    assert_eq!(
        expired["job"]["error_code"],
        "RESULT_EXPIRED_BY_7_DAY_RETENTION"
    );
    let active = "f".repeat(64);
    jobs.enqueue("restart-active".into(), active.clone())
        .unwrap();
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    let restored = reopened.diagnostic_readback(&id);
    assert_eq!(restored["job"]["origin"], "durable_startup_subset");
    assert_eq!(restored["job"]["state"], "completed");
    assert_eq!(restored["history"], "UNKNOWN");
    assert_eq!(
        reopened.diagnostic_readback(&active)["job"]["state"],
        "interrupted"
    );
    assert_eq!(
        reopened.diagnostic_readback(&active)["job"]["error_code"],
        "RESEARCH_INTERRUPTED"
    );
    assert!(
        !reopened
            .diagnostic_readback(&cancelled)
            .to_string()
            .contains("private-cancel-key")
    );
}
#[test]
fn completed_sha256_result_reference_survives_restart_without_leaking_bad_references() {
    let (jobs, file) = jobs("canonical-result-ref");
    let completed = "1".repeat(64);
    let result = format!("sha256:{}", "a".repeat(64));
    jobs.enqueue("canonical-result".into(), completed.clone())
        .unwrap();
    jobs.update(&completed, JobState::Completed, Some(result.clone()), None)
        .unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&completed)["job"]["result_ref"],
        result
    );

    let invalid = [
        format!("sha256:{}", "A".repeat(64)),
        format!("sha256:{}x", "a".repeat(63)),
        format!("sha256:{}", "a".repeat(65)),
        format!("sha256{}", "a".repeat(64)),
        "secret=DO_NOT_COPY".into(),
    ];
    for (index, artifact) in invalid.iter().enumerate() {
        let id = format!("{:064x}", index + 2);
        jobs.enqueue(format!("invalid-{index}"), id.clone())
            .unwrap();
        jobs.update(&id, JobState::Completed, Some(artifact.clone()), None)
            .unwrap();
        let projection = jobs.diagnostic_readback(&id);
        assert_eq!(projection["job"]["state"], "completed");
        assert!(projection["job"]["result_ref"].is_null());
        assert!(!projection.to_string().contains("DO_NOT_COPY"));
    }

    let interrupted = "f".repeat(64);
    jobs.enqueue("incomplete-result".into(), interrupted.clone())
        .unwrap();
    jobs.update(&interrupted, JobState::Running, Some(result.clone()), None)
        .unwrap();
    assert!(jobs.diagnostic_readback(&interrupted)["job"]["result_ref"].is_null());

    drop(jobs);
    let restored = Jobs::open(file).unwrap();
    assert_eq!(
        restored.get(&completed).unwrap().artifact,
        Some(result.clone())
    );
    let proof = restored.diagnostic_readback(&completed);
    assert_eq!(proof["job"]["origin"], "durable_startup_subset");
    assert_eq!(proof["job"]["result_ref"], result);
    for index in 0..invalid.len() {
        assert!(
            restored.diagnostic_readback(&format!("{:064x}", index + 2))["job"]["result_ref"]
                .is_null()
        );
    }
    let interrupted_proof = restored.diagnostic_readback(&interrupted);
    assert_eq!(interrupted_proof["job"]["state"], "interrupted");
    assert!(interrupted_proof["job"]["result_ref"].is_null());
}
#[test]
fn legacy_bare_result_ref_rejects_64_byte_non_hex_secret_across_restart() {
    let (jobs, path) = jobs("legacy-bare-result-guard");
    let valid_id = "7".repeat(64);
    let invalid_id = "8".repeat(64);
    let valid = "a".repeat(64);
    let marker = "DO_NOT_DISCLOSE_64_BYTE_SECRET";
    let invalid = format!("{marker}{}", "x".repeat(64 - marker.len()));
    assert_eq!(invalid.len(), 64);

    for (id, label, artifact) in [
        (&valid_id, "valid-legacy-bare-hex", &valid),
        (&invalid_id, "invalid-legacy-bare-hex", &invalid),
    ] {
        jobs.enqueue(label.into(), id.clone()).unwrap();
        jobs.update(id, JobState::Completed, Some(artifact.clone()), None)
            .unwrap();
    }

    let assert_projection = |jobs: &Jobs| {
        let accepted = jobs.diagnostic_readback(&valid_id);
        assert_eq!(accepted["job"]["state"], "completed");
        assert_eq!(accepted["job"]["result_ref"], valid);

        let rejected = jobs.diagnostic_readback(&invalid_id);
        assert_eq!(rejected["job"]["state"], "completed");
        assert!(rejected["job"]["result_ref"].is_null());
        assert!(!rejected.to_string().contains(marker));
        // The catalog still owns its original data; only the read-only
        // diagnostic projection is prohibited from exposing a false digest.
        assert_eq!(
            jobs.get(&invalid_id).unwrap().artifact.as_deref(),
            Some(invalid.as_str())
        );
    };

    assert_projection(&jobs);
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    assert_projection(&reopened);
    assert_eq!(
        reopened.diagnostic_readback(&valid_id)["job"]["origin"],
        "durable_startup_subset"
    );
    assert_eq!(
        reopened.diagnostic_readback(&invalid_id)["job"]["origin"],
        "durable_startup_subset"
    );
}
#[test]
fn t14_partial_artifact_is_never_advertised_as_a_completed_result() {
    let (jobs, file) = jobs("partial-result");
    let pending_id = "a".repeat(64);
    let partial_artifact = "b".repeat(64);
    jobs.enqueue("pending-job".into(), pending_id.clone())
        .unwrap();
    jobs.update(
        &pending_id,
        JobState::Running,
        Some(partial_artifact.clone()),
        None,
    )
    .unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&pending_id)["job"]["state"],
        "running"
    );
    assert!(jobs.diagnostic_readback(&pending_id)["job"]["result_ref"].is_null());
    drop(jobs);
    let restarted = Jobs::open(file).unwrap();
    let durable = restarted.get(&pending_id).unwrap();
    assert_eq!(durable.state, JobState::Interrupted);
    assert_eq!(durable.artifact, Some(partial_artifact));
    let observed = restarted.diagnostic_readback(&pending_id);
    assert_eq!(observed["job"]["state"], "interrupted");
    assert_eq!(observed["job"]["error_code"], "RESEARCH_INTERRUPTED");
    assert!(observed["job"]["result_ref"].is_null());
    assert_eq!(observed["history"], "UNKNOWN");
    assert_eq!(
        restarted
            .update(&pending_id, JobState::Completed, Some("c".repeat(64)), None)
            .unwrap_err(),
        "RESEARCH_TERMINAL_IMMUTABLE"
    );

    let completed_id = "d".repeat(64);
    let complete_artifact = "e".repeat(64);
    restarted
        .enqueue("complete-job".into(), completed_id.clone())
        .unwrap();
    restarted
        .update(
            &completed_id,
            JobState::Completed,
            Some(complete_artifact.clone()),
            None,
        )
        .unwrap();
    assert_eq!(
        restarted.diagnostic_readback(&completed_id)["job"]["result_ref"],
        complete_artifact
    );
}
#[test]
fn job_diagnostic_preserves_known_failure_codes_without_payloads() {
    let (jobs, _) = jobs("reasons");
    for (n, (raw, expected)) in [
        ("CANDLE_INTERIOR_GAP", "CANDLE_INTERIOR_GAP"),
        ("LIMIT_EXCEEDED:RESEARCH_MEMORY", "LIMIT_EXCEEDED"),
        ("RESOURCE_BUSY:RESEARCH_QUEUE_FULL", "RESOURCE_BUSY"),
        (
            "public OKX market API error: OKX rate/backpressure defer: LocalBudget",
            "MARKET_SOURCE_RETRYABLE",
        ),
        ("api_key=DO_NOT_LEAK", "UNCLASSIFIED_RESEARCH_ERROR"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("{n:064x}");
        jobs.enqueue(format!("key{n}"), id.clone()).unwrap();
        jobs.update(&id, JobState::Failed, None, Some(raw.into()))
            .unwrap();
        let observed = jobs.diagnostic_readback(&id);
        assert_eq!(observed["job"]["error_code"], expected);
        assert!(!observed.to_string().contains("DO_NOT_LEAK"));
    }
}
#[test]
fn p7_missing_dataset_job_diagnostic_survives_retry_and_restart_without_inventing_result() {
    use okx_research_protocol::research_ipc::{IdempotencyKey, InvocationId};

    let (jobs, file) = jobs("p7-missing-dataset");
    let original = InvocationId::new("req_missing_dataset_original".into()).unwrap();
    let retry = InvocationId::new("req_missing_dataset_retry".into()).unwrap();
    let key = IdempotencyKey::new("missing-dataset-owner-key".into()).unwrap();
    let id = "f".repeat(64);
    let (created, fresh, _) = jobs
        .enqueue_semantic_with_origin(
            key.clone(),
            id.clone(),
            "p7-dataset-semantic".into(),
            Some(original.clone()),
            None,
        )
        .unwrap();
    assert!(fresh);
    jobs.update(&id, JobState::Running, None, None).unwrap();
    jobs.update(
        &id,
        JobState::Failed,
        None,
        Some("CANDLE_RANGE_UNAVAILABLE".into()),
    )
    .unwrap();
    let (replayed, fresh, _) = jobs
        .enqueue_semantic_with_origin(
            key,
            id.clone(),
            "p7-dataset-semantic".into(),
            Some(retry.clone()),
            None,
        )
        .unwrap();
    assert!(!fresh);
    assert_eq!(replayed.id, created.id);
    assert_eq!(jobs.snapshot().len(), 1);

    for reference in [original.as_str(), retry.as_str()] {
        let observation = jobs.diagnostic_by_invocation(reference);
        assert_eq!(observation["state"], "OBSERVED");
        assert_eq!(observation["reference_kind"], "request_id");
        assert_eq!(observation["matched_request_id"], reference);
        assert_eq!(observation["job"]["id"], id);
        assert_eq!(observation["job"]["state"], "failed");
        assert_eq!(observation["job"]["error_code"], "CANDLE_RANGE_UNAVAILABLE");
        assert!(observation["job"]["result_ref"].is_null());
        assert_eq!(observation["history"], "UNKNOWN");
        assert_eq!(observation["next_action"], "inspect_job_snapshot");
    }
    assert_eq!(
        jobs.diagnostic_by_invocation("req_missing_dataset_unrelated")["state"],
        "NOT_OBSERVED"
    );
    assert_eq!(jobs.snapshot().len(), 1);

    drop(jobs);
    let restored = Jobs::open(file).unwrap();
    assert_eq!(restored.get(&id).unwrap().state, JobState::Failed);
    assert_eq!(restored.snapshot().len(), 1);
    for reference in [original.as_str(), retry.as_str()] {
        let observation = restored.diagnostic_by_invocation(reference);
        assert_eq!(observation["matched_request_id"], reference);
        assert_eq!(observation["job"]["id"], id);
        assert_eq!(observation["job"]["origin"], "durable_startup_subset");
        assert_eq!(observation["job"]["error_code"], "CANDLE_RANGE_UNAVAILABLE");
        assert!(observation["job"]["result_ref"].is_null());
    }
    let missing = restored.diagnostic_by_invocation("req_missing_dataset_unrelated");
    assert_eq!(missing["reason_code"], "UNKNOWN_NOT_RETAINED");
    assert!(missing.get("matched_request_id").is_none());
    assert_eq!(restored.snapshot().len(), 1);
}
#[test]
fn failed_startup_seed_is_explicit_and_does_not_invent_missing_history() {
    let db = Connection::open_in_memory().unwrap();
    let projection = Projection::default();
    // An unreadable/missing catalog cannot be reported as an empty proven catalog.
    projection.restore(&db);
    let observed = projection.read(&"a".repeat(64));
    assert_eq!(observed["state"], "NOT_OBSERVED");
    assert_eq!(observed["reason_code"], "UNKNOWN_NOT_RETAINED");
    assert_eq!(observed["startup_restore_failed"], true);
    assert_eq!(observed["dropped_events"], 1);
    assert_eq!(observed["history"], "UNKNOWN");
    assert!(observed["job"].is_null());
}
#[test]
fn poisoned_projection_is_unavailable_rather_than_contended() {
    let projection = Projection::default();
    let _ = std::panic::catch_unwind(|| {
        let _held = projection.state.write().unwrap();
        panic!("test projection poisoning");
    });
    let observed = projection.read(&"a".repeat(64));
    assert_eq!(observed["state"], "NOT_EVALUATED");
    assert_eq!(observed["reason_code"], "JOB_TRACE_UNAVAILABLE");
    assert_eq!(observed["history"], "UNKNOWN");
}
#[test]
fn job_diagnostic_retention_and_indexed_startup_are_bounded() {
    let (jobs, path) = jobs("bounded");
    for n in 0..130 {
        let id = format!("{n:064x}");
        jobs.enqueue(format!("key{n}"), id.clone()).unwrap();
        jobs.update(&id, JobState::Failed, None, None).unwrap();
    }
    let read = jobs.diagnostic_readback(&format!("{:064x}", 129));
    assert_eq!(read["retained"], 128);
    assert_eq!(read["evicted"], 2);
    assert_eq!(
        jobs.diagnostic_readback(&format!("{:064x}", 0))["reason_code"],
        "UNKNOWN_NOT_RETAINED"
    );
    {
        let db = jobs.db.lock().unwrap();
        let sql = format!(
            "SELECT {COLUMNS} FROM research_jobs ORDER BY created_ms DESC,id DESC LIMIT 129"
        );
        let plan = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(
            plan.contains("idx_research_jobs_diagnostics_recent"),
            "{plan}"
        );
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        assert_eq!(
            db.prepare(&sql)
                .unwrap()
                .query_map([], row)
                .unwrap()
                .count(),
            129
        );
    }
    drop(jobs);
    let reopened = Jobs::open(path).unwrap();
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 0))["retained"],
        128
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 0))["startup_subset_truncated"],
        true
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 129))["job"]["origin"],
        "durable_startup_subset"
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 129))["job"]["state"],
        "failed"
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 0))["state"],
        "NOT_OBSERVED"
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 1))["state"],
        "NOT_OBSERVED"
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 2))["job"]["state"],
        "failed"
    );
    assert_eq!(
        reopened.diagnostic_readback(&format!("{:064x}", 0))["startup_subset_selection"],
        "latest_created_ms_then_id"
    );
    // The bounded diagnostic is not the authority. Older jobs remain
    // available from the original durable catalog when queried by ID.
    assert_eq!(
        reopened.get(&format!("{:064x}", 0)).unwrap().state,
        JobState::Failed
    );
}

#[test]
fn restart_truncated_request_projection_never_invents_origin_or_retry_history() {
    use okx_research_protocol::research_ipc::{IdempotencyKey, InvocationId};

    let (jobs, file) = jobs("bounded-request-aliases");
    for n in 0..130 {
        let id = format!("{n:064x}");
        let key = IdempotencyKey::new(format!("retention-key-{n}")).unwrap();
        let origin = InvocationId::new(format!("req_retained_origin_{n}")).unwrap();
        let (created, fresh, _) = jobs
            .enqueue_semantic_with_origin(
                key.clone(),
                id.clone(),
                format!("semantic-{n}"),
                Some(origin),
                None,
            )
            .unwrap();
        assert!(fresh);
        assert_eq!(created.id, id);
        jobs.update(
            &id,
            JobState::Failed,
            None,
            Some("CANDLE_RANGE_UNAVAILABLE".into()),
        )
        .unwrap();
        if n == 0 || n == 129 {
            let retry = InvocationId::new(format!("req_retained_retry_{n}")).unwrap();
            let (same, fresh, _) = jobs
                .enqueue_semantic_with_origin(
                    key,
                    id.clone(),
                    format!("semantic-{n}"),
                    Some(retry),
                    None,
                )
                .unwrap();
            assert!(!fresh);
            assert_eq!(same.id, id);
        }
    }
    drop(jobs);
    let restored = Jobs::open(file).unwrap();
    // The 128-entry projection is still bounded, but the existing catalog
    // indexes recover an exact old original or retained retry alias.
    for (n, reference) in [
        (0, "req_retained_origin_0"),
        (0, "req_retained_retry_0"),
        (129, "req_retained_origin_129"),
        (129, "req_retained_retry_129"),
    ] {
        let observed = restored.diagnostic_by_invocation(reference);
        assert_eq!(observed["state"], "OBSERVED");
        assert_eq!(observed["matched_request_id"], reference);
        assert_eq!(observed["job"]["id"], format!("{n:064x}"));
        let origin = if n == 0 {
            "durable_catalog_lookup"
        } else {
            "durable_startup_subset"
        };
        assert_eq!(observed["job"]["origin"], origin);
        assert_eq!(observed["job"]["error_code"], "CANDLE_RANGE_UNAVAILABLE");
        assert!(observed["job"]["result_ref"].is_null());
        // A direct catalog read cannot inherit observed_at_ms=0 and appear
        // decades old; avoid brittle seconds-scale scheduler assumptions.
        assert!(observed["age_ms"].as_i64().unwrap() < 86_400_000);
        assert_eq!(observed["startup_subset_truncated"], true);
    }
    let missing = restored.diagnostic_by_invocation("req_never_seen_by_research");
    assert_eq!(missing["state"], "NOT_OBSERVED");
    assert_eq!(missing["reason_code"], "UNKNOWN_NOT_RETAINED");
    assert_eq!(missing["quality"], "partial");
    assert_eq!(missing["startup_subset_truncated"], true);
    assert_eq!(missing["history"], "UNKNOWN");
    assert_eq!(missing["next_action"], "retry_read_only_diagnostic");
    assert!(missing.get("matched_request_id").is_none());
    assert!(missing["job"].is_null());
    assert_eq!(
        restored.get(&format!("{:064x}", 0)).unwrap().state,
        JobState::Failed
    );
}

#[test]
fn indexed_request_lookup_deduplicates_one_job_and_refuses_ambiguous_catalog() {
    use okx_research_protocol::research_ipc::{IdempotencyKey, InvocationId};
    let (jobs, _) = jobs("catalog-ambiguous-request");
    let shared = InvocationId::new("req_shared_catalog".into()).unwrap();
    let other = InvocationId::new("req_other_catalog".into()).unwrap();
    let first_id = "a".repeat(64);
    let second_id = "b".repeat(64);
    let first_key = IdempotencyKey::new("shared-key".into()).unwrap();
    jobs.enqueue_semantic_with_origin(
        first_key.clone(),
        first_id.clone(),
        "shared-semantic".into(),
        Some(shared.clone()),
        None,
    )
    .unwrap();
    // The same invocation can be present as original and verified retry
    // for the SAME job without creating a false ambiguity.
    jobs.enqueue_semantic_with_origin(
        first_key,
        first_id.clone(),
        "shared-semantic".into(),
        Some(shared.clone()),
        None,
    )
    .unwrap();
    assert_eq!(
        jobs.diagnostic_by_invocation(shared.as_str())["job"]["id"],
        first_id
    );
    jobs.enqueue_semantic_with_origin(
        IdempotencyKey::new("other-key".into()).unwrap(),
        second_id.clone(),
        "other-semantic".into(),
        Some(other),
        None,
    )
    .unwrap();
    // A damaged/replayed alias table is untrusted. Never pick either job.
    jobs.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO research_invocation_links(invocation,job_id) VALUES(?1,?2)",
            rusqlite::params![shared.as_str(), second_id],
        )
        .unwrap();
    let ambiguous = jobs.diagnostic_by_invocation(shared.as_str());
    assert_eq!(ambiguous["state"], "NOT_EVALUATED");
    assert_eq!(ambiguous["reason_code"], "AMBIGUOUS_REQUEST_ORIGIN");
    assert!(ambiguous["job"].is_null());
    assert!(ambiguous.get("matched_request_id").is_none());
}

#[test]
fn indexed_request_lookup_is_fail_closed_on_lock_and_catalog_failure() {
    use okx_research_protocol::research_ipc::{IdempotencyKey, InvocationId};
    let (jobs, _) = jobs("catalog-request-error");
    let invocation = InvocationId::new("req_catalog_unavailable".into()).unwrap();
    jobs.enqueue_semantic_with_origin(
        IdempotencyKey::new("busy-key".into()).unwrap(),
        "c".repeat(64),
        "busy-semantic".into(),
        Some(invocation.clone()),
        None,
    )
    .unwrap();
    let lock = jobs.db.lock().unwrap();
    let busy = jobs.diagnostic_by_invocation(invocation.as_str());
    assert_eq!(busy["state"], "NOT_EVALUATED");
    assert_eq!(busy["reason_code"], "JOB_TRACE_BUSY");
    assert!(busy.get("matched_request_id").is_none());
    drop(lock);
    jobs.db
        .lock()
        .unwrap()
        .execute("DROP TABLE research_invocation_links", [])
        .unwrap();
    let unavailable = jobs.diagnostic_by_invocation(invocation.as_str());
    assert_eq!(unavailable["state"], "NOT_EVALUATED");
    assert_eq!(unavailable["reason_code"], "JOB_TRACE_UNAVAILABLE");
    assert!(unavailable.get("matched_request_id").is_none());
    let too_long = "a".repeat(129);
    for invalid in ["", too_long.as_str()] {
        let observation = jobs.diagnostic_by_invocation(invalid);
        assert_ne!(observation["state"], "OBSERVED");
        assert!(observation.get("matched_request_id").is_none());
    }
}

#[test]
fn conflicting_origin_and_retry_alias_never_selects_a_phantom_job() {
    use okx_research_protocol::research_ipc::InvocationId;

    // Simulate a damaged/replayed bounded projection, not a permitted catalog
    // write: two different jobs claim the same external request identity.
    let shared = InvocationId::new("req_ambiguous_replayed_origin".into()).unwrap();
    let unrelated = InvocationId::new("req_other_job_original".into()).unwrap();
    let original_job = "a".repeat(64);
    let second_job = "b".repeat(64);
    let snapshot = |id: &str, origin: InvocationId, aliases: Vec<InvocationId>| Snapshot {
        id: id.to_owned(),
        state: "failed".into(),
        observed_stage: ObservedStage::Terminal,
        progress: 0,
        candidate_progress: None,
        origin_invocation: Some(origin),
        retry_invocations: aliases,
        producer: None,
        diagnostic_evidence: None,
        result_ref: None,
        error_code: Some("CANDLE_RANGE_UNAVAILABLE".into()),
        failure_class: Some(FailureClass::Source),
        pinned: false,
        observed_at_ms: 0,
        generation: 0,
        origin: "catalog_commit",
    };
    let projection = Projection::default();
    projection.publish(snapshot(&original_job, shared.clone(), vec![]));
    // Republishing the same job is an update, never a second conflicting job.
    projection.publish(snapshot(&original_job, shared.clone(), vec![]));
    let unambiguous = projection.read_by_invocation(shared.as_str());
    assert_eq!(unambiguous["state"], "OBSERVED");
    assert_eq!(unambiguous["matched_request_id"], shared.as_str());
    assert_eq!(unambiguous["retained"], 1);

    projection.publish(snapshot(
        &second_job,
        unrelated.clone(),
        vec![shared.clone()],
    ));
    let collision = projection.read_by_invocation(shared.as_str());
    assert_eq!(collision["state"], "NOT_EVALUATED");
    assert_eq!(collision["reason_code"], "AMBIGUOUS_REQUEST_ORIGIN");
    assert_eq!(collision["next_action"], "supply_exact_job_id");
    assert_eq!(collision["history"], "UNKNOWN");
    assert_eq!(collision["retained"], 2);
    assert!(collision.get("matched_request_id").is_none());
    assert!(collision["job"].is_null());
    // The exact local job IDs remain individually readable without exposing
    // an arbitrary winner for the colliding external request identity.
    assert_eq!(projection.read(&original_job)["job"]["id"], original_job);
    assert_eq!(projection.read(&second_job)["job"]["id"], second_job);

    // Replacing a snapshot must also replace its aliases. An old retry
    // identity cannot survive a catalog projection refresh as a phantom
    // collision; the other job's proven original identity stays intact.
    projection.publish(snapshot(&second_job, unrelated.clone(), vec![]));
    let restored = projection.read_by_invocation(shared.as_str());
    assert_eq!(restored["state"], "OBSERVED");
    assert_eq!(restored["reason_code"], "JOB_SNAPSHOT");
    assert_eq!(restored["matched_request_id"], shared.as_str());
    assert_eq!(restored["job"]["id"], original_job);
    assert_eq!(restored["retained"], 2);
    assert_eq!(
        projection.read_by_invocation(unrelated.as_str())["job"]["id"],
        second_job
    );
}

#[test]
fn terminal_reason_classification_matches_live_reason_and_durable_sql_projection() {
    // One stable reason contract across live Research/Market observations,
    // the bounded job projection, and a catalog restart. Exact matching also
    // prevents arbitrary secret-bearing prefixes from being reclassified as
    // resource failure or source backpressure.
    let (jobs, file) = jobs("reason-parity");
    let cases = [
        ("NONFINITE_SOURCE", "NONFINITE_SOURCE", "source"),
        ("INVALID_FUNDING", "INVALID_FUNDING", "source"),
        (
            "GLOBAL_RANK_SOURCE_INCOMPLETE",
            "GLOBAL_RANK_SOURCE_INCOMPLETE",
            "source",
        ),
        ("RESEARCH_MEMORY_LIMIT", "RESEARCH_MEMORY_LIMIT", "resource"),
        ("LIMIT_TOTAL_BARS:1000000", "LIMIT_TOTAL_BARS", "resource"),
        ("LIMIT_BARS:1000000", "LIMIT_BARS", "resource"),
        ("LIMIT_EXCEEDED:WORK_UNITS", "LIMIT_EXCEEDED", "resource"),
        ("RESOURCE_BUSY:QUEUE_FULL", "RESOURCE_BUSY", "resource"),
        (
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:used=4096,new=512,limit=4096",
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED",
            "resource",
        ),
        (
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:used=4096,new=512,limit=4096;PRIVATE_QUOTA_DETAILS",
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED",
            "resource",
        ),
        (
            "UNSUPPORTED_INSTRUMENT_TYPE",
            "UNSUPPORTED_INSTRUMENT_TYPE",
            "contract",
        ),
        (
            "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED",
            "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED",
            "batch",
        ),
        (
            "RESEARCH_BATCH_SOURCE_RETRYABLE",
            "RESEARCH_BATCH_SOURCE_RETRYABLE",
            "batch",
        ),
        (
            "RESULT_EXPIRED_BY_7_DAY_RETENTION",
            "RESULT_EXPIRED_BY_7_DAY_RETENTION",
            "lifecycle",
        ),
        (
            "process restarted before completion",
            "RESEARCH_INTERRUPTED",
            "lifecycle",
        ),
        (
            "OKX rate/backpressure defer: limited",
            "MARKET_SOURCE_RETRYABLE",
            "source",
        ),
        (
            "public OKX market API error: OKX rate/backpressure defer: limited",
            "MARKET_SOURCE_RETRYABLE",
            "source",
        ),
        (
            "LIMIT_NOT_A_REAL_CODE:private",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
        (
            "credential=OKX rate/backpressure defer: secret",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
        (
            "limit_bars:private",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
        (
            "RESOURCE-BUSY:private",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
        (
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED_suffix:private",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
        (
            "okx rate/backpressure defer: secret",
            "UNCLASSIFIED_RESEARCH_ERROR",
            "unclassified",
        ),
    ];
    for (index, &(raw, code, class)) in cases.iter().enumerate() {
        assert_eq!(safe_reason(raw), code, "live classifier: {index}");
        let id = format!("{index:064x}");
        jobs.enqueue(format!("parity-{index}"), id.clone()).unwrap();
        jobs.update(&id, JobState::Failed, None, Some(raw.to_owned()))
            .unwrap();
        let observed = jobs.diagnostic_readback(&id);
        assert_eq!(observed["job"]["error_code"], code, "SQL: {index}");
        assert_eq!(observed["job"]["failure_class"], class, "class: {index}");
        assert_eq!(observed["job"]["observed_stage"], "terminal");
        assert!(!observed.to_string().contains("secret"));
        assert!(!observed.to_string().contains("private"));
        assert!(!observed.to_string().contains("PRIVATE_QUOTA_DETAILS"));
    }

    let waiting = "f".repeat(64);
    jobs.enqueue("waiting-parity".into(), waiting.clone())
        .unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&waiting)["job"]["observed_stage"],
        "admission"
    );
    jobs.update(&waiting, JobState::Running, None, None)
        .unwrap();
    assert_eq!(
        jobs.diagnostic_readback(&waiting)["job"]["observed_stage"],
        "execution"
    );

    drop(jobs);
    let reopened = Jobs::open(file).unwrap();
    for (index, &(_, code, class)) in cases.iter().enumerate() {
        let observed = reopened.diagnostic_readback(&format!("{index:064x}"));
        assert_eq!(
            observed["job"]["error_code"], code,
            "restored code: {index}"
        );
        assert_eq!(
            observed["job"]["failure_class"], class,
            "restored class: {index}"
        );
        assert_eq!(observed["job"]["observed_stage"], "terminal");
        assert_eq!(observed["job"]["origin"], "durable_startup_subset");
        assert!(!observed.to_string().contains("PRIVATE_QUOTA_DETAILS"));
    }
}

#[test]
fn durable_origin_and_verified_retry_collision_stays_ambiguous_after_restart() {
    use okx_research_protocol::research_ipc::{IdempotencyKey, InvocationId};

    // A real retry link can collide with a different job's original request
    // identity. Neither a catalog commit nor startup restoration may silently
    // pick the completed job (or disclose its result) for that request ID.
    let (jobs, file) = jobs("durable-origin-retry-collision");
    let shared = InvocationId::new("req_shared_across_jobs".into()).unwrap();
    let second_origin = InvocationId::new("req_second_job_original".into()).unwrap();
    let first_id = "a".repeat(64);
    let second_id = "b".repeat(64);
    let result_ref = format!("sha256:{}", "c".repeat(64));
    let first_key = IdempotencyKey::new("original-collision-key".into()).unwrap();
    let second_key = IdempotencyKey::new("retry-collision-key".into()).unwrap();

    let (first, fresh, _) = jobs
        .enqueue_semantic_with_origin(
            first_key,
            first_id.clone(),
            "semantic-first".into(),
            Some(shared.clone()),
            None,
        )
        .unwrap();
    assert!(fresh);
    jobs.update(
        &first.id,
        JobState::Completed,
        Some(result_ref.clone()),
        None,
    )
    .unwrap();
    let (second, fresh, _) = jobs
        .enqueue_semantic_with_origin(
            second_key.clone(),
            second_id.clone(),
            "semantic-second".into(),
            Some(second_origin.clone()),
            None,
        )
        .unwrap();
    assert!(fresh);
    jobs.update(
        &second.id,
        JobState::Failed,
        None,
        Some("private=DO_NOT_DISCLOSE".into()),
    )
    .unwrap();
    assert_eq!(
        jobs.diagnostic_by_invocation(shared.as_str())["job"]["id"],
        first_id
    );

    // The replay is proven by the same key and semantic hash, not by a
    // request-ID-only association or an artificially seeded Projection.
    let (replayed, fresh, _) = jobs
        .enqueue_semantic_with_origin(
            second_key,
            second_id.clone(),
            "semantic-second".into(),
            Some(shared.clone()),
            None,
        )
        .unwrap();
    assert!(!fresh);
    assert_eq!(replayed.id, second.id);
    assert_eq!(replayed.origin_invocation, Some(second_origin.clone()));
    let link_count: i64 = jobs
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM research_invocation_links WHERE invocation=?1 AND job_id=?2",
            [shared.as_str(), second_id.as_str()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(link_count, 1);

    let assert_fail_closed = |jobs: &Jobs| {
        let collision = jobs.diagnostic_by_invocation(shared.as_str());
        assert_eq!(collision["state"], "NOT_EVALUATED");
        assert_eq!(collision["reason_code"], "AMBIGUOUS_REQUEST_ORIGIN");
        assert_eq!(collision["next_action"], "supply_exact_job_id");
        assert_eq!(collision["history"], "UNKNOWN");
        assert!(collision["job"].is_null());
        assert!(collision.get("matched_request_id").is_none());
        assert!(!collision.to_string().contains(result_ref.as_str()));
        assert!(!collision.to_string().contains("DO_NOT_DISCLOSE"));

        // Recovery is by exact job ID, with no fabricated winner or loss of
        // the two independent durable outcomes.
        assert_eq!(
            jobs.diagnostic_readback(&first_id)["job"]["result_ref"],
            result_ref
        );
        assert_eq!(
            jobs.diagnostic_readback(&second_id)["job"]["state"],
            "failed"
        );
        assert!(
            jobs.diagnostic_readback(&second_id)["job"]
                .get("retry_invocations")
                .is_none()
        );
        assert_eq!(
            jobs.diagnostic_by_invocation(second_origin.as_str())["job"]["id"],
            second_id
        );
    };
    assert_fail_closed(&jobs);
    drop(jobs);
    let restored = Jobs::open(file).unwrap();
    assert_fail_closed(&restored);
    assert_eq!(
        restored.diagnostic_readback(&first_id)["job"]["origin"],
        "durable_startup_subset"
    );
    assert_eq!(
        restored.diagnostic_readback(&second_id)["job"]["origin"],
        "durable_startup_subset"
    );
}
