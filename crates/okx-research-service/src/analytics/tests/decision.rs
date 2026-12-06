use super::*;
use std::sync::{Arc, Barrier};

fn fixture(service: &AnalyticsService, digit: char) -> (String, String) {
    let result = super::super::artifact_job_fixtures::decision_fixture_result(&service.artifacts);
    let job = digit.to_string().repeat(64);
    service
        .jobs
        .enqueue(format!("decision-{digit}"), job.clone())
        .unwrap();
    service
        .jobs
        .update(&job, jobs::State::Completed, Some(result.clone()), None)
        .unwrap();
    (job, result)
}

fn record(job: &str, result: &str, previous: Option<&str>, hypothesis: &str) -> ResearchRequest {
    ResearchRequest::RecordDecision {
        job_id: job.into(),
        result_id: result.into(),
        expected_decision_id: previous.map(str::to_owned),
        selection_artifact: None,
        name: "Experiment A".into(),
        hypothesis: hypothesis.into(),
        status: ResearchDecisionStatus::Deferred,
        reason: "Await independent evidence".into(),
    }
}
fn read(job: &str, decision: Option<&str>) -> ResearchRequest {
    ResearchRequest::Decision {
        job_id: job.into(),
        decision_id: decision.map(str::to_owned),
    }
}

#[test]
fn recording_decision_pins_result_through_retention_and_replay_is_stable() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (saved_job, saved_result) = fixture(&service, 'a');
    let (unsaved_job, _) = fixture(&service, 'b');
    let request = record(&saved_job, &saved_result, None, "Persistent hypothesis");
    let first = service.research_decision(request.clone()).unwrap();
    let decision_id = first["decision_id"].as_str().unwrap();
    let wire: Value = service.artifacts.read_evidence_json(decision_id).unwrap();
    let typed: Decision = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    for (field, replacement) in [
        ("schema", json!("future")),
        ("result_artifact", json!("not-an-artifact")),
        ("experiment_artifact", json!("not-an-artifact")),
        ("previous_decision_artifact", json!("not-an-artifact")),
        ("unexpected", json!(true)),
    ] {
        let mut malformed = wire.clone();
        malformed[field] = replacement;
        assert!(serde_json::from_value::<Decision>(malformed).is_err());
    }

    let pinned = service.jobs.get(&saved_job).unwrap();
    assert!(pinned.pinned);
    assert!(pinned.expires_at_ms.is_none());
    assert_eq!(
        pinned.decision_artifact.as_deref(),
        first["decision_id"].as_str()
    );
    assert_eq!(service.research_decision(request).unwrap(), first);
    assert!(service.jobs.get(&saved_job).unwrap().pinned);

    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    assert_eq!(
        service.research_decision(read(&saved_job, None)).unwrap(),
        first
    );
    assert_eq!(service.jobs.get(&unsaved_job).unwrap().artifact, None);
    assert_eq!(
        service
            .research_decision(read(&unsaved_job, None))
            .unwrap_err(),
        "RESULT_EXPIRED"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn expired_result_cannot_commit_decision_or_pin_job() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'c');
    let old = (jiff::Timestamp::now().as_millisecond() - 8 * 86_400_000).max(0);
    service.jobs.set_created_ms_for_test(&job, old).unwrap();
    assert_eq!(
        service
            .research_decision(record(&job, &result, None, "Expired case"))
            .unwrap_err(),
        "RESULT_EXPIRED"
    );
    let observed = service.jobs.get(&job).unwrap();
    assert!(!observed.pinned);
    assert!(observed.decision_artifact.is_none());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn service_decision_replay_revision_and_real_catalog_reopen_preserve_original_bytes() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'a');
    let original_result = service.artifacts.read_evidence(&result).unwrap();
    // Closing the heavy admission paths makes accidental submit fail. The
    // metadata branch has no source loader, replay admission or TradeService.
    service.heavy.close();
    service.research_memory.close();
    let first_request = record(&job, &result, None, "Original hypothesis");
    let first = service.research(first_request.clone()).await.unwrap();
    let first_id = first["decision_id"].as_str().unwrap().to_owned();
    let original_decision = service.artifacts.read_evidence(&first_id).unwrap();
    assert_eq!(first["experiment"]["spec"]["seed"], 7);
    assert_eq!(first["experiment"]["spec"]["costs"]["taker_fee_bps"], 2.0);
    assert_eq!(first["trading_authority"], false);
    assert_eq!(service.research(first_request).await.unwrap(), first);
    let second = service
        .research(record(&job, &result, Some(&first_id), "Revised hypothesis"))
        .await
        .unwrap();
    assert_eq!(second["decision"]["revision"], 2);
    assert_eq!(second["decision"]["previous_decision_artifact"], first_id);
    assert_eq!(
        service
            .research(record(
                &job,
                &result,
                Some(&first_id),
                "Stale conflicting hypothesis"
            ))
            .await
            .unwrap_err(),
        "DECISION_REVISION_CONFLICT"
    );
    assert_eq!(
        service.research(read(&job, Some(&first_id))).await.unwrap(),
        first
    );
    assert_eq!(
        service.artifacts.read_evidence(&result).unwrap(),
        original_result
    );
    assert_eq!(
        service.artifacts.read_evidence(&first_id).unwrap(),
        original_decision
    );
    assert_eq!(service.jobs.snapshot().len(), 1);
    let bootstrap = service.sources.bootstrap.clone();
    drop(service);
    let scope =
        okx_research_protocol::research_ipc::ResearchScope::new("decision-scope".into()).unwrap();
    drop(AnalyticsService::new_scoped(root.clone(), bootstrap.clone(), &scope).unwrap());
    let producer = crate::producer::Producer::new("a".repeat(64), None, None).unwrap();
    let reopened = AnalyticsService::new_existing_scoped_with_producer(
        root.clone(),
        bootstrap,
        &scope,
        producer,
    )
    .unwrap();
    let status = crate::edge_runtime::dispatch_research_for_test(
        &reopened,
        ResearchRequest::Status {
            job_id: job.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(status["state"], "completed");
    assert_eq!(status["artifact"], result);
    assert_eq!(
        crate::edge_runtime::dispatch_research_for_test(&reopened, read(&job, None))
            .await
            .unwrap(),
        second
    );
    assert_eq!(
        crate::edge_runtime::dispatch_research_for_test(
            &reopened,
            record(&job, &result, Some(&first_id), "Revised hypothesis")
        )
        .await
        .unwrap(),
        second
    );
    assert_eq!(
        reopened
            .research(read(&job, Some(&first_id)))
            .await
            .unwrap(),
        first
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn concurrent_decision_cas_commits_only_one_revision_and_replay_keeps_id() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'b');
    let barrier = Arc::new(Barrier::new(3));
    let handles = ["Hypothesis one", "Hypothesis two"].map(|hypothesis| {
        let service = service.clone();
        let job = job.clone();
        let result = result.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            service.research_decision(record(&job, &result, None, hypothesis))
        })
    });
    barrier.wait();
    let outcomes = handles.map(|handle| handle.join().unwrap());
    assert_eq!(outcomes.iter().filter(|value| value.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|value| value
                .as_ref()
                .is_err_and(|e| e == "DECISION_REVISION_CONFLICT"))
            .count(),
        1
    );
    let winner = outcomes.into_iter().find_map(Result::ok).unwrap();
    assert_eq!(winner["decision"]["revision"], 1);
    let observed = service.jobs.get(&job).unwrap();
    assert!(observed.pinned);
    assert!(observed.expires_at_ms.is_none());
    assert_eq!(
        observed.decision_artifact.as_deref(),
        winner["decision_id"].as_str()
    );
    let request = record(
        &job,
        &result,
        None,
        winner["decision"]["hypothesis"].as_str().unwrap(),
    );
    assert_eq!(service.research_decision(request).unwrap(), winner);
    assert!(service.jobs.get(&job).unwrap().pinned);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn simultaneous_identical_decisions_return_one_id_and_first_revision() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'b');
    let barrier = Arc::new(Barrier::new(3));
    let handles = [0, 1].map(|_| {
        let service = service.clone();
        let request = record(&job, &result, None, "Identical hypothesis");
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            service.research_decision(request).unwrap()
        })
    });
    barrier.wait();
    let [first, second] = handles.map(|handle| handle.join().unwrap());
    assert_eq!(first, second);
    assert_eq!(first["decision"]["revision"], 1);
    assert!(first["decision"]["previous_decision_artifact"].is_null());
    assert_eq!(service.research_decision(read(&job, None)).unwrap(), first);
    assert_eq!(service.jobs.snapshot().len(), 1);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn decision_rejects_foreign_unreachable_corrupt_expired_and_incomplete_results() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (a, result) = fixture(&service, 'a');
    let (b, _) = fixture(&service, 'b');
    let first = service
        .research_decision(record(&a, &result, None, "A"))
        .unwrap();
    let first_id = first["decision_id"].as_str().unwrap();
    // Same immutable result belongs to two jobs; history remains job-bound.
    service
        .research_decision(record(&b, &result, None, "B"))
        .unwrap();
    assert_eq!(
        service
            .research_decision(read(&b, Some(first_id)))
            .unwrap_err(),
        "DECISION_NOT_FOUND"
    );
    let orphan: Decision = serde_json::from_value(first["decision"].clone()).unwrap();
    let mut orphan = orphan;
    orphan.hypothesis = "Unreachable but well formed".into();
    let orphan_id = service.artifacts.publish_evidence(&orphan).unwrap().0;
    assert_eq!(
        service
            .research_decision(read(&a, Some(&orphan_id)))
            .unwrap_err(),
        "DECISION_NOT_FOUND"
    );
    let wrong_result = service
        .artifacts
        .publish_evidence(&json!({"other":true}))
        .unwrap()
        .0;
    assert_eq!(
        service
            .research_decision(record(&a, &wrong_result, Some(first_id), "Changed"))
            .unwrap_err(),
        "DECISION_RESULT_MISMATCH"
    );
    let pending = "c".repeat(64);
    service
        .jobs
        .enqueue("pending-decision".into(), pending.clone())
        .unwrap();
    assert_eq!(
        service
            .research_decision(record(&pending, &result, None, "Pending"))
            .unwrap_err(),
        "RESULT_NOT_READY"
    );
    let result_path = service
        .artifacts
        .evidence_dir()
        .join(format!("{}.json", result.strip_prefix("sha256:").unwrap()));
    let bytes = std::fs::read(&result_path).unwrap();
    std::fs::write(&result_path, b"corrupt").unwrap();
    assert_eq!(
        service
            .research_decision(record(&a, &result, Some(first_id), "Corrupt"))
            .unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    std::fs::write(&result_path, bytes).unwrap();
    // A recorded decision now pins its verified source automatically. The
    // retention CAS must refuse to tombstone either immutable reference.
    assert_eq!(
        service
            .jobs
            .expire_terminal_artifact(&a, &result)
            .unwrap_err(),
        "RESEARCH_RETENTION_CONFLICT"
    );
    assert_eq!(service.research_decision(read(&a, None)).unwrap(), first);
    assert_eq!(
        service.jobs.get(&a).unwrap().decision_artifact.as_deref(),
        Some(first_id)
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn decision_rejects_legacy_and_batch_provenance_without_committing_metadata() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    for (digit, manifest) in [
        ('a', json!({"trade_pages":[],"total_trades":0})),
        (
            'b',
            json!({"kind":"research_batch","row_pages":[],"total_rows":0,"instrument_artifacts":[]}),
        ),
    ] {
        let (job, _) = fixture(&service, digit);
        // Immutable legacy rows are fixture inserts, not overwritten results.
        let legacy = digit
            .to_string()
            .repeat(64)
            .replace(digit, if digit == 'a' { "c" } else { "d" });
        let result = service.artifacts.publish_evidence(&manifest).unwrap().0;
        service
            .jobs
            .enqueue(format!("legacy-{digit}"), legacy.clone())
            .unwrap();
        service
            .jobs
            .update(&legacy, jobs::State::Completed, Some(result.clone()), None)
            .unwrap();
        assert_eq!(
            service
                .research_decision(record(&legacy, &result, None, "Legacy"))
                .unwrap_err(),
            "DECISION_PROVENANCE_UNAVAILABLE"
        );
        assert!(
            service
                .jobs
                .get(&legacy)
                .unwrap()
                .decision_artifact
                .is_none()
        );
        assert!(service.jobs.get(&job).unwrap().decision_artifact.is_none());
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pinned_decision_chain_survives_shared_result_retention_then_expires() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (a, result) = fixture(&service, 'a');
    let (b, _) = fixture(&service, 'b');
    let first = service
        .research_decision(record(&a, &result, None, "First"))
        .unwrap();
    let first_id = first["decision_id"].as_str().unwrap();
    let second = service
        .research_decision(record(&a, &result, Some(first_id), "Second"))
        .unwrap();
    let second_id = second["decision_id"].as_str().unwrap();
    let other = service
        .research_decision(record(&b, &result, None, "Other job"))
        .unwrap();
    let other_id = other["decision_id"].as_str().unwrap();
    assert!(service.jobs.get(&a).unwrap().pinned);
    assert!(service.jobs.get(&b).unwrap().pinned);
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    assert_eq!(service.apply_retention(future).unwrap(), 0);
    // Explicitly unpin only B to test shared evidence ownership: A's
    // automatically pinned decision must continue protecting its result.
    service.pin_job(&b, false).unwrap();
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    assert!(service.artifacts.read_evidence(other_id).is_err());
    assert!(service.artifacts.read_evidence(&result).is_ok());
    assert_eq!(
        service.research_decision(read(&a, Some(first_id))).unwrap(),
        first
    );
    assert_eq!(service.research_decision(read(&a, None)).unwrap(), second);
    assert_eq!(
        service.research_decision(read(&b, None)).unwrap_err(),
        "RESULT_EXPIRED"
    );
    service.pin_job(&a, false).unwrap();
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    for id in [first_id, second_id, result.as_str()] {
        assert!(service.artifacts.read_evidence(id).is_err());
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pre_decision_sqlite_catalog_migrates_and_preserves_existing_result_and_head() {
    let (root, mut service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'e');
    let legacy_path = root.join("legacy.sqlite");
    let legacy = rusqlite::Connection::open(&legacy_path).unwrap();
    legacy.execute_batch("CREATE TABLE research_jobs(
        id TEXT PRIMARY KEY,request_hash TEXT NOT NULL,idempotency_key TEXT NOT NULL UNIQUE,
        state TEXT NOT NULL,progress INTEGER NOT NULL,artifact TEXT,error TEXT,created_ms INTEGER NOT NULL,pinned INTEGER NOT NULL
    ) STRICT;").unwrap();
    legacy
        .execute(
            "INSERT INTO research_jobs VALUES(?1,?1,'legacy','completed',100,?2,NULL,?3,0)",
            rusqlite::params![job, result, jiff::Timestamp::now().as_millisecond()],
        )
        .unwrap();
    drop(legacy);
    drop(service.jobs);
    service.jobs = jobs::Jobs::open(legacy_path.clone()).unwrap();
    assert!(service.jobs.get(&job).unwrap().decision_artifact.is_none());
    let original_result = service.artifacts.read_evidence(&result).unwrap();
    let decision = service
        .research_decision(record(&job, &result, None, "Migrated"))
        .unwrap();
    // Existing whole-row lifecycle updates preserve the metadata head.
    assert!(
        service
            .jobs
            .update(&job, jobs::State::Completed, Some(result.clone()), None)
            .is_err()
    );
    assert_eq!(
        service.research_decision(read(&job, None)).unwrap(),
        decision
    );
    drop(service.jobs);
    service.jobs = jobs::Jobs::open(legacy_path).unwrap();
    assert_eq!(
        service.research_decision(read(&job, None)).unwrap(),
        decision
    );
    assert_eq!(
        service.artifacts.read_evidence(&result).unwrap(),
        original_result
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn accepted_rejected_deferred_and_tampered_dataset_or_decision_are_explicit() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    let (job, result) = fixture(&service, 'f');
    let mut previous = None;
    for status in [
        ResearchDecisionStatus::Accepted,
        ResearchDecisionStatus::Rejected,
        ResearchDecisionStatus::Deferred,
    ] {
        let mut request = record(&job, &result, previous.as_deref(), "Status annotation");
        if let ResearchRequest::RecordDecision { status: value, .. } = &mut request {
            *value = status;
        }
        let response = service.research_decision(request).unwrap();
        assert_eq!(
            response["decision"]["status"],
            serde_json::to_value(status).unwrap()
        );
        assert_eq!(response["trading_authority"], false);
        previous = Some(response["decision_id"].as_str().unwrap().to_owned());
    }
    let head = previous.unwrap();
    let decision_path = service
        .artifacts
        .evidence_dir()
        .join(format!("{}.json", head.strip_prefix("sha256:").unwrap()));
    let decision_bytes = std::fs::read(&decision_path).unwrap();
    std::fs::write(&decision_path, b"tampered").unwrap();
    assert_eq!(
        service.research_decision(read(&job, None)).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    std::fs::write(&decision_path, decision_bytes).unwrap();
    let manifest: Value = service.artifacts.read_evidence_json(&result).unwrap();
    let dataset = manifest["dataset_artifact"].as_str().unwrap();
    let dataset_path = service
        .artifacts
        .evidence_dir()
        .join(format!("{}.json", dataset.strip_prefix("sha256:").unwrap()));
    std::fs::write(dataset_path, b"tampered").unwrap();
    assert_eq!(
        service.research_decision(read(&job, None)).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    assert_eq!(service.jobs.snapshot().len(), 1);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn decision_response_keeps_full_annotation_and_references_within_public_packet_budget() {
    let (root, service) = super::super::artifact_job_fixtures::service();
    use super::super::artifact_job_fixtures::{
        proof_bars, proof_dataset, proof_experiment, proof_manifest, proof_spot_basis,
    };
    use super::super::contracts::ReplayManifest;
    use okx_research::strategy_registry::{GraphReplaySpec, ReplayExecution};

    let basis = proof_spot_basis();
    let (pages, hash) = proof_bars(&service.artifacts, &[None, None, None]);
    let dataset = proof_dataset(&service.artifacts, &basis, pages, &hash, 3, false);
    let mut inputs = proof_experiment(&dataset, basis, 3, false);
    let execution = ReplayExecution::from(inputs.spec.as_ref().unwrap());
    // A legal, large typed graph, not an unknown padding field. Every
    // step contributes to the final boolean signal.
    let mut steps = Vec::new();
    let mut level = (0..16)
        .map(|index| {
            let id = format!("scaled_price_component_{index:02}");
            steps.push(json!({"id":id,"op":"add_series","input":"close","other":"close"}));
            id
        })
        .collect::<Vec<_>>();
    // Balanced tree: 32 steps, depth six, within the compiler's native limit.
    while level.len() > 1 {
        level = level
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let id = format!("scaled_price_component_{:02}", steps.len());
                steps.push(json!({"id":id,"op":"add_series","input":pair[0],"other":pair[1]}));
                id
            })
            .collect();
    }
    steps.push(json!({"id":"entry","op":"greater_than_series","input":level[0],"other":"close"}));
    let graph: okx_research::graph_signal::GraphSignalSpec = serde_json::from_value(json!({
        "version":"okx.graph-signal/v1",
        "graph":{"version":"okx.market.composition/v1","steps":steps,"result_steps":["entry"]},
        "signal_step":"entry","target_if_true":1,"target_if_false":0,"missing":"hold"
    }))
    .unwrap();
    let warmup = okx_research::graph_signal::preflight_graph(&graph, 3).unwrap();
    inputs.spec = None;
    inputs.variants.clear();
    inputs.operation_revisions = Some(
        okx_strategy_core::query_plan::CompositionRevisions::capture([&graph.graph]),
    );
    inputs.graph_spec = Some(GraphReplaySpec { graph, execution });
    inputs.graph_warmup_bars = Some(warmup);
    let experiment = inputs.publish(&service.artifacts).unwrap();
    let mut manifest: ReplayManifest =
        serde_json::from_value(proof_manifest(&dataset, &hash, &experiment)).unwrap();
    manifest.graph_signal = inputs.graph_spec.as_ref().map(|spec| spec.graph.clone());
    let result = service.artifacts.publish_evidence(&manifest).unwrap().0;
    let job = "a".repeat(64);
    service
        .jobs
        .enqueue("budget-decision".into(), job.clone())
        .unwrap();
    service
        .jobs
        .update(&job, jobs::State::Completed, Some(result.clone()), None)
        .unwrap();
    // Legal UTF-8 bytes and near-maximum serialized annotation tuple.
    let mut request = record(&job, &result, None, &"я".repeat(2048));
    if let ResearchRequest::RecordDecision { reason, .. } = &mut request {
        *reason = "\"\\\t".repeat(300);
    }
    assert!(request.valid());
    let response = service.research_decision(request).unwrap();
    assert_eq!(response["decision"]["hypothesis"], "я".repeat(2048));
    assert_eq!(response["decision"]["experiment_artifact"], experiment);
    assert_eq!(
        response["experiment_body_omitted"],
        "RESPONSE_BUDGET_USE_IMMUTABLE_EXPERIMENT_REFERENCE"
    );
    assert!(response.get("experiment").is_none());
    let packet =
        json!({"schema":"okx.agent.response/v1","request_id":"a".repeat(64),"result":response});
    assert!(serde_json::to_vec(&packet).unwrap().len() <= 12288);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
