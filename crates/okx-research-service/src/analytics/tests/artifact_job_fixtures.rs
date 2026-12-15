use super::*;
// Windows clock granularity is not a unique test-directory owner:
// concurrent Rust tests can observe the same timestamp and open one
// SQLite catalog simultaneously, producing a spurious DATABASE_BUSY.
static NEXT_FIXTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn unique_fixture_root() -> PathBuf {
    std::env::temp_dir().join(format!(
        "okx-analytics-{}-{}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
    ))
}
#[tokio::test]
async fn drain_waits_for_runner_after_durable_cancellation() {
    let (_, service) = service();
    let guard = RunnerGuard::new(service.runners.clone());
    let (job, _, _) = service.jobs.enqueue("key".into(), "id".into()).unwrap();
    service.jobs.cancel(&job.id, "cancel").unwrap();
    assert_eq!(
        service.jobs.get(&job.id).unwrap().state,
        jobs::State::Cancelled
    );
    assert_eq!(service.begin_drain().await.unwrap().active_jobs, 1);
    drop(guard);
    assert_eq!(service.begin_drain().await.unwrap().active_jobs, 0);
}
/// Seal admission, then await the original runner count reaching zero.
/// The second SQL observation refuses an incomplete durable transition.
pub(super) async fn drain(service: &AnalyticsService) {
    service.begin_drain().await.unwrap();
    let mut runners = service.runners.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        runners.wait_for(|count| *count == 0).await.unwrap();
    })
    .await
    .expect("Research runner did not release its owner");
    assert_eq!(service.begin_drain().await.unwrap().active_jobs, 0);
}

pub(super) fn service() -> (PathBuf, AnalyticsService) {
    let transport = crate::independent_source::test_support::RecordedGet::new(Vec::new());
    service_with_source(transport.client())
}

pub(super) fn service_with_source(
    source: crate::source_api::PublicSourceClient,
) -> (PathBuf, AnalyticsService) {
    let root = unique_fixture_root();
    let service = AnalyticsService::new(root.clone(), source).unwrap();
    (root, service)
}

async fn cached_two_instrument_grid(complete_btc: bool) -> (PathBuf, AnalyticsService) {
    let (root, service) = service();
    for instrument in ["BTC-USDT", "ETH-USDT"] {
        let bars = if complete_btc && instrument == "BTC-USDT" {
            (0..200)
                .map(|i| {
                    let open = 100.0 + i as f64 * 0.2;
                    replay::Bar {
                        time: i * 60_000,
                        open,
                        high: open + 2.0,
                        low: open - 1.0,
                        close: open + 1.0,
                        volume: 10.0,
                        funding_rate: None,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        service
            .sources
            .cache
            .load(
                cache::SourceKey {
                    source: "candles".into(),
                    instrument: instrument.into(),
                    timeframe_ms: 60_000,
                    start_ms: 0,
                    end_ms: 12_000_000,
                    closed_only: true,
                    schema: 1,
                },
                || async { Ok(bars) },
            )
            .await
            .unwrap();
    }
    (root, service)
}

fn two_instrument_grid_request(key: &str) -> ResearchRequest {
    ResearchRequest::Grid {
        idempotency_key: key.into(),
        instruments: vec!["BTC-USDT".into(), "ETH-USDT".into()],
        timeframe_ms: 60_000,
        start_ms: 0,
        end_ms: 12_000_000,
        strategy_id: "ema_cross_v1".into(),
        variants: [3, 4]
            .into_iter()
            .map(|slow| okx_analysis::operators::EmaParameters { fast: 2, slow }.into())
            .collect(),
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 1.0,
            slippage_bps: 0.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: 7,
    }
}

async fn terminal_grid_job(service: &AnalyticsService, request: ResearchRequest) -> jobs::Job {
    let id = service.research(request).await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let job = service.jobs.get(&id).unwrap();
            if matches!(job.state, jobs::State::Completed | jobs::State::Failed) {
                break job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn c3_all_failed_grid_does_not_claim_completion_and_retains_read_only_diagnostics() {
    let (root, service) = cached_two_instrument_grid(false).await;
    let request = two_instrument_grid_request("c3-all-instruments-failed");
    assert!(request.valid());
    let job = terminal_grid_job(&service, request.clone()).await;
    assert_eq!(job.state, jobs::State::Failed);
    assert_eq!(
        job.error.as_deref(),
        Some("RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED")
    );
    assert!(job.progress < 100);
    let candidates = job.candidate_progress.unwrap();
    assert_eq!(candidates.completed_candidates, 0);
    assert_eq!(candidates.total_candidates, 4);
    assert_eq!(candidates.completed_work_units, 0);
    assert_eq!(candidates.phase, candidate_progress::Phase::Preparing);
    let artifact = job.artifact.unwrap();
    let root_evidence: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
    assert_eq!(root_evidence["summary"]["completed"], 0);
    assert_eq!(root_evidence["summary"]["failed"], 2);
    assert_eq!(root_evidence["summary"]["quality"], "partial");
    assert!(
        root_evidence["instruments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| {
                row["state"] == "failed" && row["reason_code"] == "CANDLE_RANGE_INCOMPLETE"
            })
    );
    assert!(service.jobs.diagnostic_readback(&job.id)["result_ref"].is_null());

    let read = |view| ResearchRequest::Result {
        job_id: job.id.clone(),
        cursor: None,
        limit: 20,
        view,
    };
    let summary = service
        .research(read(ResearchResultView::Summary))
        .await
        .unwrap();
    assert_eq!(summary["metadata"]["summary"]["failed"], 2);
    assert_eq!(summary["returned_rows"], 2);
    let export = service
        .research(read(ResearchResultView::Export))
        .await
        .unwrap();
    assert_eq!(export["batch_summary"]["completed"], 0);
    assert_eq!(export["integrity"]["counts_verified"], true);
    assert_eq!(export["read_data_via"], json!(["summary"]));
    for view in [
        ResearchResultView::Trades,
        ResearchResultView::Equity,
        ResearchResultView::Variants,
    ] {
        assert_eq!(
            service.research(read(view)).await.unwrap_err(),
            "RESULT_NOT_READY"
        );
    }
    let replayed = service.research(request).await.unwrap();
    assert_eq!(replayed["id"], job.id);
    assert_eq!(replayed["state"], "failed");
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn c3_mixed_grid_retains_partial_quality_without_inventing_candidate_progress() {
    let (root, service) = cached_two_instrument_grid(true).await;
    let job = terminal_grid_job(
        &service,
        two_instrument_grid_request("c3-one-instrument-failed"),
    )
    .await;
    assert_eq!(job.state, jobs::State::Completed);
    assert!(
        job.progress < 100,
        "missing candidates must not become 100% computed"
    );
    let candidates = job.candidate_progress.unwrap();
    assert_eq!(candidates.completed_candidates, 2);
    assert_eq!(candidates.total_candidates, 4);
    assert_eq!(candidates.completed_work_units, 7);
    let result = service
        .research(ResearchRequest::Result {
            job_id: job.id,
            cursor: None,
            limit: 20,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(result["metadata"]["summary"]["quality"], "partial");
    assert_eq!(result["metadata"]["summary"]["completed"], 1);
    assert_eq!(result["metadata"]["summary"]["failed"], 1);
    assert_eq!(result["rows"][0]["state"], "completed");
    assert_eq!(result["rows"][1]["state"], "failed");
    assert_eq!(result["rows"][1]["reason_code"], "CANDLE_RANGE_INCOMPLETE");
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
// market() promises a bounded synchronous response, NOT completion within
// two seconds under arbitrary simultaneous test CPU load. A queued/running
// job is a valid response; wait for its original durable terminal state,
// then read the same cached artifact. Failure is reported before row access.
async fn completed_market(
    service: &AnalyticsService,
    request: MarketRequest,
    first: Value,
) -> Value {
    if first["rows"].is_array() {
        return first;
    }
    let id = first["id"]
        .as_str()
        .expect("market result must be rows or a typed job")
        .to_owned();
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(10));
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            tick.tick().await;
            let job = service.jobs.get_async(id.clone()).await.unwrap();
            match job.state {
                jobs::State::Completed => break,
                jobs::State::Queued | jobs::State::Running => {}
                _ => panic!(
                    "market job ended before artifact: {:?} {:?}",
                    job.state, job.error
                ),
            }
        }
    })
    .await
    .expect("original market job must publish its artifact");
    let mut first_page = request;
    first_page.cursor = Some(format!("{id}:0"));
    let result = service.market(first_page, None, None).await.unwrap();
    assert_eq!(result["job_id"], id, "same completed market identity");
    result
}
#[test]
fn research_fixture_catalog_roots_are_distinct_even_with_parallel_starts() {
    let roots = (0..128)
        .map(|_| unique_fixture_root())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(roots.len(), 128);
}

#[tokio::test]
async fn t08_public_breakout_grid_persists_typed_selection_and_rejects_65_before_sources() {
    let (root, service) = service();
    let bars = (0..200)
        .map(|i| replay::Bar {
            time: i * 60_000,
            open: 100.0 + i as f64 * 0.2,
            high: 101.0 + i as f64 * 0.2,
            low: 99.0 + i as f64 * 0.2,
            close: 100.5 + i as f64 * 0.2,
            volume: 10.0,
            funding_rate: None,
        })
        .collect();
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60_000,
                start_ms: 0,
                end_ms: 12_000_000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars) },
        )
        .await
        .unwrap();

    let variants = (2..66)
        .map(|lookback| okx_research_protocol::analytics::BreakoutParameters { lookback }.into())
        .collect::<Vec<_>>();
    let mut request = ResearchRequest::Grid {
        idempotency_key: "typed-breakout-grid".into(),
        instruments: vec!["BTC-USDT".into()],
        timeframe_ms: 60_000,
        start_ms: 0,
        end_ms: 12_000_000,
        strategy_id: "close_breakout_v1".into(),
        variants,
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 0.0,
            slippage_bps: 0.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: 7,
    };
    assert!(request.valid());
    if let ResearchRequest::Grid { variants, .. } = &mut request {
        variants.push(okx_research_protocol::analytics::BreakoutParameters { lookback: 66 }.into());
    }
    assert!(!request.valid());
    assert_eq!(
        service.research(request.clone()).await.unwrap_err(),
        "INVALID_RESEARCH_REQUEST"
    );
    assert!(service.jobs.snapshot().is_empty());
    if let ResearchRequest::Grid { variants, .. } = &mut request {
        variants.pop();
    }
    let admitted = service.research(request.clone()).await.unwrap();
    let id = admitted["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let state = service.jobs.get(&id).unwrap();
            if state.state == jobs::State::Completed {
                break;
            }
            assert_ne!(state.state, jobs::State::Failed, "{:?}", state.error);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(service.research(request).await.unwrap()["id"], id);
    let result = service
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(
        result["metadata"]["economic_audit"]["schema"],
        okx_research::economic_audit::REPLAY_ECONOMIC_AUDIT_VERSION
    );
    assert_eq!(
        result["metadata"]["economic_audit"]["net_exact"],
        result["metadata"]["summary"]["pnl_exact"]
    );
    assert_eq!(
        result["metadata"]["economic_audit"]["historical_rules_verified"],
        false
    );
    let export = service
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["quality"], "complete");
    assert_eq!(export["integrity"]["sources_verified"], true);
    assert_eq!(export["integrity"]["summary_trades_reconciled"], true);
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    assert_eq!(
        export["integrity"]["evidence_scope"],
        "result_pages_sources_and_replay_semantics"
    );
    assert_eq!(
        export["integrity"]["reexecution"]["quality"],
        "verified_reexecution"
    );
    assert_eq!(export["integrity"]["reexecution"]["bars_rehydrated"], 200);
    assert_eq!(
        export["integrity"]["reexecution"]["exact_cashflow_reaudited"],
        true
    );
    let mut forged: Value = service
        .artifacts
        .read_evidence_json(&service.jobs.get(&id).unwrap().artifact.unwrap())
        .unwrap();
    forged["economic_audit"]["net_exact"] = json!("999999");
    assert_eq!(
        verify_export_manifest(&service.artifacts, &forged).unwrap_err(),
        "EXPORT_REEXECUTION_MISMATCH"
    );
    let mut changed_selection: Value = service
        .artifacts
        .read_evidence_json(&service.jobs.get(&id).unwrap().artifact.unwrap())
        .unwrap();
    changed_selection["grid"]["selected"] = json!({"lookback":999});
    assert_eq!(
        verify_export_manifest(&service.artifacts, &changed_selection).unwrap_err(),
        "EXPORT_REEXECUTION_MISMATCH"
    );
    let mut forged_count: Value = service
        .artifacts
        .read_evidence_json(&service.jobs.get(&id).unwrap().artifact.unwrap())
        .unwrap();
    forged_count["summary"]["trades"] =
        json!(forged_count["summary"]["trades"].as_u64().unwrap() + 1);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &forged_count).unwrap_err(),
        "EXPORT_REPLAY_COUNT_MISMATCH"
    );
    assert!(result["metadata"]["grid"]["selected"]["lookback"].is_u64());
    assert_eq!(result["metadata"]["grid"]["split_index"], 140);
    assert_eq!(result["metadata"]["grid"]["warmup_bars"], 65);
    assert_eq!(
        result["metadata"]["grid"]["strategy_id"],
        "close_breakout_v1"
    );
    let artifact = result["metadata"]["experiment_artifact"].as_str().unwrap();
    let evidence: Value = service.artifacts.read_evidence_json(artifact).unwrap();
    assert_eq!(evidence["variants"].as_array().unwrap().len(), 64);
    assert_eq!(evidence["variants"][0], json!({"lookback":2}));
    assert_eq!(
        evidence["selection_policy"]["tie_break"][1],
        "lookback_ascending"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t13_reexecution_budget_rejects_large_grids_before_loading_pages() {
    let dataset = format!("sha256:{}", "a".repeat(64));
    let experiment = format!("sha256:{}", "b".repeat(64));
    let mut input = proof_experiment(&dataset, proof_spot_basis(), 1_000_000, false);
    let spec = input.spec.as_ref().unwrap();
    input.selection_policy =
        Some(replay::grid_policy(input.bar_count, &spec.strategy_id, &input.variants).unwrap());
    let mut result = proof_manifest(&dataset, "fixture", &experiment);
    result["economic_audit"] = json!({
        "schema":okx_research::economic_audit::REPLAY_ECONOMIC_AUDIT_VERSION,
        "result_hash":"fixture-result","dataset_hash":"fixture","settlement_currency":"USDT",
        "gross_exact":"0","fees_exact":"0","funding_cost_exact":"0","funding_income_exact":"0",
        "net_exact":"0","trade_entries_checked":0,"equity_points_checked":0,
        "score_start_index":0,"score_end_index":1_000_000,"accounting_identity":"fixture",
        "trade_price_basis":"fixture","funding_price_basis":"fixture",
        "historical_rules_verified":false,"historical_fees_verified":false,
        "historical_publication_time_verified":false
    });
    let result: ReplayManifest = serde_json::from_value(result).unwrap();
    let plan = super::result_reexecution::plan(
        &input,
        &result,
        super::result_reexecution::ReplayProofBudget::SYNCHRONOUS,
    )
    .unwrap();
    let super::result_reexecution::ReexecutionPlan::Skip(proof) = plan else {
        panic!("large replay must not materialize source pages");
    };
    let proof = json!(proof);
    assert_eq!(proof["quality"], "not_verified");
    assert_eq!(proof["reason_code"], "REEXECUTION_BUDGET_EXCEEDED");
    assert_eq!(proof["max_work_units"], 65_536);
}

#[tokio::test]
async fn t13_export_with_verified_sources_but_unverified_budget_is_partial() {
    let (root, service) = service();
    let bars = (0..280)
        .map(|index| replay::Bar {
            time: index * 60_000,
            open: 100.0 + index as f64 * 0.2,
            high: 101.0 + index as f64 * 0.2,
            low: 99.0 + index as f64 * 0.2,
            close: 100.5 + index as f64 * 0.2,
            volume: 10.0,
            funding_rate: None,
        })
        .collect();
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60_000,
                start_ms: 0,
                end_ms: 16_800_000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars) },
        )
        .await
        .unwrap();
    let request = ResearchRequest::Grid {
        idempotency_key: "grid-export-proof-budget".into(),
        instruments: vec!["BTC-USDT".into()],
        timeframe_ms: 60_000,
        start_ms: 0,
        end_ms: 16_800_000,
        strategy_id: "close_breakout_v1".into(),
        variants: (2..66)
            .map(|lookback| {
                okx_research_protocol::analytics::BreakoutParameters { lookback }.into()
            })
            .collect(),
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 0.0,
            slippage_bps: 0.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: 7,
    };
    let admitted = service.research(request).await.unwrap();
    let id = admitted["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let state = service.jobs.get(&id).unwrap();
            if state.state == jobs::State::Completed {
                break;
            }
            assert_ne!(state.state, jobs::State::Failed, "{:?}", state.error);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let export = service
        .result_page(id.clone(), None, 50, ResearchResultView::Export)
        .unwrap();
    let integrity = &export["integrity"];
    assert_eq!(integrity["quality"], "partial");
    assert_eq!(integrity["sources_verified"], true);
    assert_eq!(integrity["summary_trades_reconciled"], true);
    assert_eq!(integrity["semantic_reexecution_verified"], false);
    assert_eq!(integrity["reexecution"]["quality"], "not_verified");
    assert_eq!(
        integrity["reexecution"]["reason_code"],
        "REEXECUTION_BUDGET_EXCEEDED"
    );
    let mut forged: Value = service
        .artifacts
        .read_evidence_json(&service.jobs.get(&id).unwrap().artifact.unwrap())
        .unwrap();
    forged["summary"]["trades"] = json!(forged["summary"]["trades"].as_u64().unwrap() + 1);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &forged).unwrap_err(),
        "EXPORT_REPLAY_COUNT_MISMATCH"
    );
    drop(service);
    // Windows may retain a transient handle from the completed background
    // worker. The assertions above are the test; temporary cleanup is best
    // effort and must not turn a verified proof into an unrelated failure.
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test(flavor = "current_thread")]
async fn t13_replay_reexecution_restarts_preserves_old_reads_and_tracks_changed_seed() {
    let (root, service) = service();
    let bars = (0..240)
        .map(|index| {
            let center = 100.0 + (index as f64 / 11.0).sin() * 8.0 + index as f64 * 0.03;
            replay::Bar {
                time: index * 60_000,
                open: center,
                high: center + 1.0,
                low: center - 1.0,
                close: center + 0.2,
                volume: 10.0,
                funding_rate: None,
            }
        })
        .collect();
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60_000,
                start_ms: 0,
                end_ms: 14_400_000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars) },
        )
        .await
        .unwrap();
    let template = ResearchRequest::Backtest {
        idempotency_key: "t13-repeat-original".into(),
        instruments: vec!["BTC-USDT".into()],
        timeframe_ms: 60_000,
        start_ms: 0,
        end_ms: 14_400_000,
        strategy_id: "ema_cross_v1".into(),
        parameters: EmaParameters { fast: 3, slow: 9 }.into(),
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 1.25,
            slippage_bps: 0.75,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: 73,
    };
    let mut recorded = Vec::new();
    for (key, seed) in [
        ("t13-repeat-original", 73),
        ("t13-repeat-separate", 73),
        ("t13-changed-seed", 74),
    ] {
        let mut request = template.clone();
        if let ResearchRequest::Backtest {
            idempotency_key,
            seed: replay_seed,
            ..
        } = &mut request
        {
            *idempotency_key = key.into();
            *replay_seed = seed;
        }
        let admitted = service.research(request.clone()).await.unwrap();
        let id = admitted["id"].as_str().unwrap().to_owned();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let job = service.jobs.get(&id).unwrap();
                match job.state {
                    jobs::State::Completed => break,
                    jobs::State::Queued | jobs::State::Running => {}
                    other => panic!("T13 replay {other:?}: {:?}", job.error),
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(service.research(request).await.unwrap()["id"], id);
        let export = service
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(
            export["integrity"]["reexecution"]["quality"],
            "verified_reexecution"
        );
        assert_eq!(export["integrity"]["reexecution"]["bars_rehydrated"], 240);
        assert_eq!(
            export["integrity"]["reexecution"]["exact_cashflow_reaudited"],
            true
        );
        recorded.push((id, export));
    }
    assert_ne!(recorded[0].0, recorded[1].0);
    assert_eq!(recorded[0].1["result_hash"], recorded[1].1["result_hash"]);
    assert_eq!(recorded[0].1["result_id"], recorded[1].1["result_id"]);
    assert_eq!(recorded[0].1["dataset_hash"], recorded[2].1["dataset_hash"]);
    assert_ne!(recorded[0].1["result_hash"], recorded[2].1["result_hash"]);
    assert_ne!(recorded[0].1["result_id"], recorded[2].1["result_id"]);
    let bootstrap = service.sources.bootstrap.clone();
    drop(service);
    let reopened = AnalyticsService::new(root.clone(), bootstrap).unwrap();
    for (id, original) in &recorded {
        let repeated = reopened
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(
            &repeated, original,
            "immutable export survives owner restart"
        );
        let summary = reopened
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(summary["metadata"]["result_hash"], original["result_hash"]);
        let first_page = reopened
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 1,
                view: ResearchResultView::Trades,
            })
            .await
            .unwrap();
        assert_eq!(
            first_page["metadata"]["result_hash"],
            original["result_hash"]
        );
        if let Some(cursor) = first_page["next_cursor"].as_str() {
            assert_eq!(
                reopened
                    .research(ResearchRequest::Result {
                        job_id: id.clone(),
                        cursor: Some(cursor.into()),
                        limit: 1,
                        view: ResearchResultView::Trades,
                    })
                    .await
                    .unwrap()["returned_rows"],
                1
            );
        }
    }
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "current_thread")]
async fn market_artifact_publication_and_cached_result_roundtrip() {
    let (root, s) = service();
    let bars = (0..100)
        .map(|i| replay::Bar {
            time: i * 60000,
            open: 100.0 + i as f64,
            high: 102.0 + i as f64,
            low: 99.0 + i as f64,
            close: 101.0 + i as f64,
            volume: 1.0,
            funding_rate: None,
        })
        .collect();
    s.sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60000,
                start_ms: 0,
                end_ms: 6000000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars) },
        )
        .await
        .unwrap();
    let request = MarketRequest {
        action: MarketAction::Screen,
        instruments: vec!["BTC-USDT".into()],
        universe: None,
        fields: vec!["returns".into()],
        timeframe_ms: 60000,
        start_ms: 0,
        end_ms: 6000000,
        limit: 50,
        cursor: None,
        parameters: Default::default(),
        filters: vec![],
        sort: None,
        composition: None,
    };
    // Reproduce the valid queued response deterministically: the REAL CPU
    // owner has no worker available until after market's synchronous budget.
    // No fake job, changed deadline or increased production timeout.
    let workers = s.cpu.hold_all_workers_for_test().await;
    let pending = s.market(request.clone(), None, None).await.unwrap();
    assert!(pending["rows"].is_null());
    assert!(pending["id"].is_string());
    drop(workers);
    let result = completed_market(&s, request.clone(), pending).await;
    assert_eq!(result["returned_rows"], 1);
    assert_eq!(result["source_io"]["schema"], "okx.research.source-io/v1");
    assert_eq!(result["source_io"]["candle_cache_hits"], 1);
    assert_eq!(result["source_io"]["source_calls"], json!({}));
    let manifest: Value = s
        .artifacts
        .read_evidence_json(result["result_artifact"].as_str().unwrap())
        .unwrap();
    assert_eq!(manifest["source_io"], result["source_io"]);
    assert_eq!(s.market(request, None, None).await.unwrap(), result);
    let page = s
        .research(ResearchRequest::Result {
            job_id: result["job_id"].as_str().unwrap().into(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Trades,
        })
        .await
        .unwrap();
    assert_eq!(page["rows"], result["rows"]);
    let summary = s
        .research(ResearchRequest::Result {
            job_id: result["job_id"].as_str().unwrap().into(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    let market_summary = &summary["metadata"]["summary"];
    assert_eq!(market_summary["kind"], "market");
    assert_eq!(market_summary["total_rows"], result["total_rows"]);
    assert_eq!(market_summary["result_artifact"], result["result_artifact"]);
    assert_eq!(market_summary["sources"], result["sources"]);
    assert_eq!(market_summary["read_data_via"], json!(["trades"]));
    assert_eq!(summary["metadata"]["artifact"], page["artifact"]);
    assert_eq!(page["metadata"]["summary"], *market_summary);
    assert_eq!(page["summary"], *market_summary);
    assert_eq!(summary["returned_rows"], 0);
    assert!(summary["next_cursor"].is_null());
    assert!(
        root.canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap())
    );
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn t13_composed_market_route_persists_input_evidence_and_replays_same_job() {
    let (root, service) = service();
    let bars = (0..100)
        .map(|i| replay::Bar {
            time: i * 60000,
            open: 100.0,
            high: 103.0,
            low: 99.0,
            close: 100.0 + i as f64,
            volume: 1.0,
            funding_rate: None,
        })
        .collect::<Vec<_>>();
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60000,
                start_ms: 0,
                end_ms: 6000000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars.clone()) },
        )
        .await
        .unwrap();
    let request: MarketRequest = serde_json::from_value(json!({
        "action":"screen", "instruments":["BTC-USDT"], "fields":["returns"],
        "timeframe_ms":60000, "start_ms":0, "end_ms":6000000,
        "composition":{"version":"okx.market.composition/v1", "steps":[
            {"id":"z","op":"rolling_zscore","input":"close","period":20}
        ],"result_steps":["z"]}
    }))
    .unwrap();
    let admitted = service.market(request.clone(), None, None).await.unwrap();
    let result = completed_market(&service, request.clone(), admitted).await;
    assert_eq!(result["rows"].as_array().unwrap().len(), 1);
    assert!(result["rows"][0]["metrics"]["z"].is_number());
    let captured = &result["rows"][0]["source_captures"]["candles"];
    let id = captured["evidence_artifact"].as_str().unwrap();
    let manifest: Value = service.artifacts.read_evidence_json(id).unwrap();
    assert_eq!(manifest["observed_points"], 100);
    assert_eq!(manifest["capture_hash"], captured["capture_hash"]);
    let reconstructed: Vec<replay::Bar> = service
        .artifacts
        .read_evidence_json(manifest["chunks"][0].as_str().unwrap())
        .unwrap();
    assert_eq!(reconstructed.len(), 100);
    assert_eq!(reconstructed.last().unwrap().close, 199.0);
    assert_eq!(
        result["rows"][0]["source_captures"]["open_interest"],
        Value::Null
    );
    assert_eq!(service.market(request, None, None).await.unwrap(), result);
    let mut graph = std::collections::BTreeSet::new();
    let job_artifact = service
        .jobs
        .get(result["job_id"].as_str().unwrap())
        .unwrap()
        .artifact
        .unwrap();
    service.artifact_graph(&job_artifact, &mut graph).unwrap();
    assert!(graph.contains(id));
    assert!(graph.contains(manifest["chunks"][0].as_str().unwrap()));
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn t10_filtered_composition_does_not_publish_unreachable_source_evidence() {
    let (root, service) = service();
    let bars = (0..100)
        .map(|i| replay::Bar {
            time: i * 60000,
            open: 100.0,
            high: 102.0,
            low: 99.0,
            close: 100.0 + i as f64,
            volume: 1.0,
            funding_rate: None,
        })
        .collect::<Vec<_>>();
    service
        .sources
        .cache
        .load(
            cache::SourceKey {
                source: "candles".into(),
                instrument: "BTC-USDT".into(),
                timeframe_ms: 60000,
                start_ms: 0,
                end_ms: 6000000,
                closed_only: true,
                schema: 1,
            },
            || async { Ok(bars) },
        )
        .await
        .unwrap();
    let request: MarketRequest = serde_json::from_value(json!({
        "action":"screen", "instruments":["BTC-USDT"], "fields":["returns"],
        "timeframe_ms":60000, "start_ms":0, "end_ms":6000000,
        "filters":[{"field":"returns","min":5.0}],
        "composition":{"version":"okx.market.composition/v1", "steps":[
            {"id":"z","op":"rolling_zscore","input":"close","period":20}
        ],"result_steps":["z"]}
    }))
    .unwrap();
    let admitted = service.market(request.clone(), None, None).await.unwrap();
    let result = completed_market(&service, request, admitted).await;
    assert_eq!(result["rows"], json!([]));
    let artifacts = std::fs::read_dir(service.artifacts.evidence_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    // One empty market page-manifest and one completed job envelope;
    // rejected inputs do not leave unreferenced evidence blobs.
    assert_eq!(artifacts.len(), 2, "unexpected evidence: {artifacts:?}");
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test(flavor = "current_thread")]
async fn ordinary_market_cursors_resume_one_job_and_reject_other_queries() {
    let (root, service) = service();
    let instruments = ["BTC-USDT", "ETH-USDT", "SOL-USDT"];
    for instrument in instruments {
        let bars = (0..100)
            .map(|i| replay::Bar {
                time: i * 60000,
                open: 100.0 + i as f64,
                high: 102.0 + i as f64,
                low: 99.0 + i as f64,
                close: 101.0 + i as f64,
                volume: 1.0,
                funding_rate: None,
            })
            .collect::<Vec<_>>();
        service
            .sources
            .cache
            .load(
                cache::SourceKey {
                    source: "candles".into(),
                    instrument: instrument.into(),
                    timeframe_ms: 60000,
                    start_ms: 0,
                    end_ms: 6000000,
                    closed_only: true,
                    schema: 1,
                },
                || async { Ok(bars) },
            )
            .await
            .unwrap();
    }
    let mut query = MarketRequest {
        action: MarketAction::Screen,
        instruments: instruments.iter().map(|s| (*s).into()).collect(),
        universe: None,
        fields: vec!["returns".into()],
        timeframe_ms: 60000,
        start_ms: 0,
        end_ms: 6000000,
        limit: 1,
        cursor: None,
        parameters: Default::default(),
        filters: vec![],
        sort: None,
        composition: None,
    };
    let response = service.market(query.clone(), None, None).await.unwrap();
    let first = completed_market(&service, query.clone(), response).await;
    assert_eq!(first["rows"][0]["instrument"], instruments[0]);
    let job = first["job_id"].as_str().unwrap().to_owned();
    assert_eq!(first["next_cursor"], format!("{job}:1"));
    query.cursor = first["next_cursor"].as_str().map(str::to_owned);
    let second = service.market(query.clone(), None, None).await.unwrap();
    assert_eq!(second["rows"][0]["instrument"], instruments[1]);
    assert_eq!(second["job_id"], job);
    assert_eq!(second["next_cursor"], format!("{job}:2"));
    query.cursor = second["next_cursor"].as_str().map(str::to_owned);
    let third = service.market(query.clone(), None, None).await.unwrap();
    assert_eq!(third["rows"][0]["instrument"], instruments[2]);
    assert!(third["next_cursor"].is_null());
    assert_eq!(service.jobs.snapshot().len(), 1);
    query.fields = vec!["realized_volatility".into()];
    assert_eq!(
        service.market(query, None, None).await.unwrap_err(),
        "MARKET_CURSOR_REQUEST_MISMATCH"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn two_asset_batch_grid_has_independent_artifacts_and_cursors() {
    let (root, s) = service();
    for (symbol, direction) in [("BTC-USDT", 1.0), ("ETH-USD", -1.0)] {
        let bars = (0..400)
            .map(|i| {
                let close = 1000.0 + direction * i as f64;
                replay::Bar {
                    time: i * 60000,
                    open: close,
                    high: close + 1.0,
                    low: close - 1.0,
                    close,
                    volume: 10.0,
                    funding_rate: None,
                }
            })
            .collect();
        s.sources
            .cache
            .load(
                cache::SourceKey {
                    source: "candles".into(),
                    instrument: symbol.into(),
                    timeframe_ms: 60000,
                    start_ms: 0,
                    end_ms: 24000000,
                    closed_only: true,
                    schema: 1,
                },
                || async { Ok(bars) },
            )
            .await
            .unwrap();
    }
    let request = ResearchRequest::Grid {
        idempotency_key: "two-assets-grid".into(),
        instruments: vec!["BTC-USDT".into(), "ETH-USD".into()],
        timeframe_ms: 60000,
        start_ms: 0,
        end_ms: 24000000,
        strategy_id: "ema_cross_v1".into(),
        variants: vec![
            EmaParameters { fast: 2, slow: 5 }.into(),
            EmaParameters { fast: 3, slow: 8 }.into(),
        ],
        costs: ResearchCosts {
            maker_fee_bps: 0.0,
            taker_fee_bps: 1.0,
            slippage_bps: 1.0,
            funding_mode: FundingMode::ZeroAssumption,
        },
        data_mode: ResearchDataMode::Counterfactual,
        seed: 7,
    };
    assert!(request.valid());
    let job = s.research(request.clone()).await.unwrap();
    let id = job["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let j = s.jobs.get(&id).unwrap();
            if j.state == jobs::State::Completed {
                break;
            }
            assert_ne!(j.state, jobs::State::Failed, "{:?}", j.error);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
    assert_eq!(s.research(request).await.unwrap()["id"], id);
    // The parent batch is a summary index; detailed views require an explicit
    // instrument cursor from that summary, never a guessed aggregate page.
    for view in [
        ResearchResultView::Trades,
        ResearchResultView::Variants,
        ResearchResultView::Equity,
    ] {
        let error = s
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: None,
                limit: 50,
                view,
            })
            .await
            .unwrap_err();
        assert_eq!(error, "BATCH_INSTRUMENT_SELECTION_REQUIRED");
    }
    let aggregate_export = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(aggregate_export["view"], "export");
    assert_eq!(aggregate_export["integrity"]["quality"], "partial");
    let summary = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: None,
            limit: 50,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(summary["total_rows"], 2);
    assert_eq!(summary["rows"][0]["trades_cursor"], "instrument:0:0");
    assert_eq!(summary["rows"][1]["trades_cursor"], "instrument:1:0");
    let totals = &summary["metadata"]["summary"];
    assert_eq!(totals["semantics"], "independent_instruments");
    assert_eq!(totals["economic_totals"]["fx_conversion"], "not_performed");
    assert!(totals["economic_totals"]["cross_currency_total"].is_null());
    assert!(totals["economic_totals"]["portfolio_sharpe"].is_null());
    assert_eq!(
        totals["economic_totals"]["by_quote_currency"]
            .as_array()
            .unwrap()
            .iter()
            .map(|bucket| bucket["currency"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["USD", "USDT"]
    );
    for bucket in totals["economic_totals"]["by_quote_currency"]
        .as_array()
        .unwrap()
    {
        assert_eq!(bucket["independent_replay_count"], 1);
        assert!(bucket["net_pnl_exact"].is_string());
    }
    assert_eq!(
        totals["economic_totals"]["cashflow_quality"],
        "reconciled_from_replay_ledger"
    );
    let cashflows = totals["economic_totals"]["cashflow_by_settlement_currency"]
        .as_array()
        .unwrap();
    assert_eq!(cashflows.len(), 2);
    for row in cashflows {
        use std::str::FromStr;
        let money = [
            "gross_exact",
            "fees_exact",
            "funding_cost_exact",
            "net_exact",
        ]
        .map(|field| rust_decimal::Decimal::from_str(row[field].as_str().unwrap()).unwrap());
        assert_eq!(money[0] - money[1] - money[2], money[3]);
    }
    let mut instrument_results = Vec::new();
    for index in 0..2 {
        let result = s
            .research(ResearchRequest::Result {
                job_id: id.clone(),
                cursor: Some(format!("instrument:{index}:0")),
                limit: 50,
                view: ResearchResultView::Variants,
            })
            .await
            .unwrap();
        assert_eq!(result["total_rows"], 2);
        instrument_results.push(result);
    }
    assert_eq!(summary["rows"][0]["quote_currency"], "USDT");
    assert_eq!(summary["rows"][1]["quote_currency"], "USD");
    assert_eq!(
        summary["rows"][0]["economic_audit"]["settlement_currency"],
        "USDT"
    );
    assert_eq!(
        summary["rows"][1]["economic_audit"]["settlement_currency"],
        "USD"
    );
    assert_eq!(summary["rows"][0]["product"], "spot");
    assert_eq!(
        summary["rows"][1]["net_pnl_exact"],
        instrument_results[1]["metadata"]["summary"]["pnl_exact"]
    );
    assert_ne!(
        instrument_results[0]["metadata"]["dataset_hash"],
        instrument_results[1]["metadata"]["dataset_hash"]
    );
    assert_ne!(
        instrument_results[0]["metadata"]["summary"]["pnl"],
        instrument_results[1]["metadata"]["summary"]["pnl"]
    );
    assert!(instrument_results[0]["metadata"]["grid"]["selected"].is_object());
    let trades = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: Some("instrument:0:0".into()),
            limit: 1,
            view: ResearchResultView::Trades,
        })
        .await
        .unwrap();
    assert_eq!(trades["returned_rows"], 1);
    let equity = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: Some("instrument:0:0".into()),
            limit: 2,
            view: ResearchResultView::Equity,
        })
        .await
        .unwrap();
    assert_eq!(equity["returned_rows"], 2);
    let export = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: Some("instrument:0:0".into()),
            limit: 2,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["view"], "export");
    assert_eq!(export["integrity"]["checksums_verified"], true);
    let experiment_id = trades["metadata"]["experiment_artifact"].as_str().unwrap();
    let experiment: Value = s.artifacts.read_evidence_json(experiment_id).unwrap();
    assert_eq!(experiment["schema"], "okx.research.experiment-inputs/v1");
    assert_eq!(experiment["code_version"], replay::CAUSAL_REPLAY_VERSION);
    assert_eq!(experiment["spec"]["seed"], 7);
    assert_eq!(experiment["spec"]["costs"]["taker_fee_bps"], 1.0);
    assert_eq!(experiment["economic_basis"]["product"], "spot");
    assert_eq!(experiment["economic_basis"]["quantity_unit"], "base_asset");
    assert_eq!(
        experiment["economic_basis"]["replay_arithmetic"],
        "f64_approximation"
    );
    assert_eq!(
        experiment["economic_basis"]["historical_rules_verified"],
        false
    );
    assert_eq!(
        experiment["variants"],
        json!([{"fast":2,"slow":5},{"fast":3,"slow":8}])
    );
    assert_eq!(
        experiment["selection_policy"]["selection_metric"],
        "train_sharpe_descending"
    );
    let artifact = s.jobs.get(&id).unwrap().artifact.unwrap();
    let mut graph = std::collections::BTreeSet::new();
    s.artifact_graph(&artifact, &mut graph).unwrap();
    assert!(graph.contains(experiment_id));
    assert!(graph.contains(experiment["dataset_artifact"].as_str().unwrap()));
    assert!(
        s.research(ResearchRequest::Result {
            job_id: id,
            cursor: Some("instrument:8:0".into()),
            limit: 1,
            view: ResearchResultView::Trades,
        })
        .await
        .is_err()
    );
    assert_eq!(s.jobs.snapshot().len(), 1);
    assert!(
        root.canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap())
    );
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn c17_verified_export_reads_all_page_checksums_and_exact_rows() {
    let (root, service) = super::artifact_job_fixtures::service();
    let first = (0..50).map(fixture_trade).collect::<Vec<_>>();
    let second = vec![fixture_trade(50)];
    let (page_a, path_a) = service.artifacts.publish_evidence(&first).unwrap();
    let page_b = service.artifacts.publish_evidence(&second).unwrap().0;
    let equity = service
        .artifacts
        .publish_evidence(&vec![(1, 100.0), (2, 101.0)])
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&fixture_paged_replay(
            &service.artifacts,
            vec![page_a, page_b],
            51,
            vec![equity],
            2,
            None,
        ))
        .unwrap()
        .0;
    let job = "9".repeat(64);
    service
        .jobs
        .enqueue("c17-export".into(), job.clone())
        .unwrap();
    service
        .jobs
        .update(&job, jobs::State::Completed, Some(manifest), None)
        .unwrap();
    let receipt = service
        .result_page(job.clone(), None, 20, ResearchResultView::Export)
        .unwrap();
    assert_eq!(receipt["integrity"]["quality"], "partial");
    assert_eq!(receipt["integrity"]["dataset_verified"], false);
    assert_eq!(receipt["integrity"]["trades"]["rows"], 51);
    assert_eq!(receipt["integrity"]["trades"]["pages"], 2);
    assert_eq!(receipt["integrity"]["equity"]["rows"], 2);
    assert_eq!(receipt["dataset_hash"], "fixture-dataset");
    let data = service
        .result_page(job.clone(), None, 50, ResearchResultView::Trades)
        .unwrap();
    assert_eq!(data["rows"].as_array().unwrap().len(), 50);
    std::fs::write(path_a, b"tampered-page").unwrap();
    assert_eq!(
        service
            .result_page(job, None, 20, ResearchResultView::Export)
            .unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

fn proof_basis(store: &ResearchArtifactStore) -> (EconomicBasis, String) {
    let capture = ReferenceCapture {
        schema: ReferenceCaptureSchema::V1,
        instrument: "BTC-USDT-SWAP".into(),
        raw_body: vec![1, 2, 3],
        reference_generation: "sha256:fixture".into(),
        acquired_at_ms: "123456789".into(),
        contract_type: Some("linear".into()),
        contract_value: Some("0.01".into()),
        contract_value_currency: Some("BTC".into()),
        settle_currency: Some("USDT".into()),
    };
    let hash = okx_research::canonical_sha256(&("okx.public.reference.raw/v1", &capture.raw_body))
        .unwrap();
    let contract = okx_research::economics::LinearContract::from_reference(
        &capture.instrument,
        capture.contract_type.as_deref(),
        capture.contract_value.as_deref(),
        capture.contract_value_currency.as_deref(),
        capture.settle_currency.as_deref(),
    )
    .unwrap();
    let mut basis = EconomicBasis::linear(contract, &capture, hash);
    let id = store.publish_evidence(&capture).unwrap().0;
    basis.bind_reference_capture(id.clone()).unwrap();
    (basis, id)
}

pub(super) fn proof_spot_basis() -> EconomicBasis {
    EconomicBasis::spot(okx_research::economics::SpotPair::from_instrument("BTC-USDT").unwrap())
}

pub(super) fn proof_dataset(
    store: &ResearchArtifactStore,
    basis: &EconomicBasis,
    pages: Vec<String>,
    hash: &str,
    count: usize,
    observed: bool,
) -> String {
    store
        .publish_evidence(&pinned_dataset::DatasetManifest {
            schema: pinned_dataset::DATASET_SCHEMA.into(),
            instrument: basis.instrument_id().into(),
            timeframe_ms: 60_000,
            start_ms: 0,
            end_ms: count as u64 * 60_000,
            bar_count: count,
            dataset_hash: hash.into(),
            chunks: pages
                .into_iter()
                .map(|id| ArtifactId::try_from(id).unwrap())
                .collect(),
            bar_time_basis: "utc_open_ms".into(),
            volume_unit: if basis.product() == "spot" {
                "base_asset"
            } else {
                "contracts"
            }
            .into(),
            source: pinned_dataset::DatasetSource::candles(observed),
            economic_basis: basis.dataset_basis(),
        })
        .unwrap()
        .0
}

pub(super) fn proof_experiment(
    dataset: &str,
    basis: EconomicBasis,
    count: usize,
    observed: bool,
) -> ExperimentInputs {
    let parameters =
        okx_analysis::operators::StrategyParameters::Ema(okx_analysis::operators::EmaParameters {
            fast: 1,
            slow: 2,
        });
    let mechanics = if basis.product() == "spot" {
        Mechanics::Spot
    } else {
        Mechanics::Linear {
            contract_multiplier: 0.01,
        }
    };
    let range = EvidenceRange {
        start_ms: 0,
        end_ms: count as u64 * 60_000,
    };
    ExperimentInputs {
        schema: ExperimentSchema::V1,
        dataset_artifact: ArtifactId::try_from(dataset).unwrap(),
        instrument: basis.instrument_id().into(),
        requested_range: EvidenceRange {
            start_ms: range.start_ms,
            end_ms: range.end_ms,
        },
        effective_range: range,
        bar_count: count,
        timeframe_ms: 60_000,
        code_version: replay::CAUSAL_REPLAY_VERSION.into(),
        producer: None,
        spec: Some(ReplaySpec {
            strategy_id: "ema_cross_v1".into(),
            parameters,
            mechanics,
            costs: Costs {
                maker_fee_bps: 0.0,
                taker_fee_bps: 0.0,
                slippage_bps: 0.0,
                observed_funding: observed,
            },
            timeframe_ms: 60_000,
            historical_observed: false,
            historical_rules: false,
            historical_fees: false,
            seed: 1,
            stop_fraction: None,
            take_profit_fraction: None,
        }),
        variants: vec![parameters],
        selection_policy: None,
        economic_basis: basis,
        result_role: ExperimentRole::CounterfactualResearchOnly,
        graph_input: None,
        graph_spec: None,
        operation_revisions: None,
        graph_warmup_bars: None,
        graph_oos_policy: None,
        named_graph_evidence: None,
        graph_grid_input: None,
        variant_id: None,
        variant_graph_hash: None,
    }
}

/// Shared immutable, strictly typed decision evidence for the service and
/// real loopback MCP consumer tests. No network or trading authority.
pub(crate) fn decision_fixture_result(store: &ResearchArtifactStore) -> String {
    let basis = proof_spot_basis();
    let (pages, hash) = proof_bars(store, &[None, None, None]);
    let dataset = proof_dataset(store, &basis, pages, &hash, 3, false);
    let mut inputs = proof_experiment(&dataset, basis, 3, false);
    let spec = inputs.spec.as_mut().unwrap();
    spec.seed = 7;
    spec.costs.taker_fee_bps = 2.0;
    let experiment = inputs.publish(store).unwrap();
    store
        .publish_evidence(&proof_replay_manifest(&dataset, &hash, Some(&experiment)))
        .unwrap()
        .0
}

pub(super) fn proof_manifest(dataset: &str, hash: &str, experiment: &str) -> Value {
    json!(proof_replay_manifest(dataset, hash, Some(experiment)))
}

fn proof_replay_manifest(dataset: &str, hash: &str, experiment: Option<&str>) -> ReplayManifest {
    ReplayManifest {
        summary: replay::Summary {
            pnl: 0.0,
            pnl_exact: "0".into(),
            fees_exact: "0".into(),
            funding_exact: "0".into(),
            max_drawdown: 0.0,
            sharpe: 0.0,
            trades: 0,
            turnover: 0.0,
            fees: 0.0,
            funding: 0.0,
            benchmark: 0.0,
            assumptions: vec![],
        },
        dataset_hash: hash.into(),
        hash: "fixture-result".into(),
        code_version: replay::CAUSAL_REPLAY_VERSION.into(),
        dataset_artifact: ArtifactId::try_from(dataset).unwrap(),
        experiment_artifact: experiment.map(|id| ArtifactId::try_from(id).unwrap()),
        economic_audit: None,
        producer: None,
        grid: None,
        trade_pages: vec![],
        equity_curve_pages: vec![],
        total_equity_points: 0,
        total_trades: 0,
        graph_oos: None,
        graph_signal: None,
    }
}

fn fixture_trade(time: u64) -> replay::Trade {
    replay::Trade {
        time,
        side: 1,
        price: 100.0,
        quantity: 1.0,
        fee: 0.0,
        reason: "fixture".into(),
    }
}

fn fixture_paged_replay(
    store: &ResearchArtifactStore,
    pages: Vec<String>,
    total: usize,
    equity: Vec<String>,
    equity_total: usize,
    experiment: Option<&str>,
) -> ReplayManifest {
    let (chunks, hash) = proof_bars(store, &[None, None, None]);
    let dataset = proof_dataset(store, &proof_spot_basis(), chunks, &hash, 3, false);
    let mut manifest = proof_replay_manifest(&dataset, "fixture-dataset", experiment);
    manifest.trade_pages = pages
        .into_iter()
        .map(|id| ArtifactId::try_from(id).unwrap())
        .collect();
    manifest.total_trades = total;
    manifest.summary.trades = total;
    manifest.equity_curve_pages = equity
        .into_iter()
        .map(|id| ArtifactId::try_from(id).unwrap())
        .collect();
    manifest.total_equity_points = equity_total;
    manifest
}

pub(super) fn proof_bars(
    store: &ResearchArtifactStore,
    rates: &[Option<f64>],
) -> (Vec<String>, String) {
    let bars = rates
        .iter()
        .enumerate()
        .map(|(index, funding_rate)| replay::Bar {
            time: index as u64 * 60_000,
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: 1.0,
            funding_rate: *funding_rate,
        })
        .collect::<Vec<_>>();
    let mut hasher = replay::ChunkedDataHash::new(bars.len());
    let mut pages = Vec::new();
    for chunk in bars.chunks(4096) {
        hasher.update(chunk).unwrap();
        pages.push(store.publish_evidence(&chunk).unwrap().0);
    }
    (pages, hasher.finish().unwrap())
}

#[test]
fn c17_export_rejects_corrupt_or_mismatched_experiment_provenance() {
    let (root, service) = service();
    let basis = proof_spot_basis();
    let (pages, hash) = proof_bars(&service.artifacts, &[None, None, None]);
    let dataset = proof_dataset(&service.artifacts, &basis, pages, &hash, 3, false);
    let input = proof_experiment(&dataset, basis, 3, false);
    let experiment = input.publish(&service.artifacts).unwrap();
    let mut manifest = proof_manifest(&dataset, &hash, &experiment);
    let export = verify_export_manifest(&service.artifacts, &manifest).unwrap();
    assert_eq!(export["experiment"]["checksum_verified"], true);
    assert_eq!(export["experiment"]["references_match"], true);
    assert_eq!(export["experiment"]["dataset"]["quality"], "verified");
    assert_eq!(export["quality"], "partial");
    manifest["dataset_artifact"] = json!(format!("sha256:{}", "b".repeat(64)));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_PROVENANCE_MISMATCH"
    );
    manifest["dataset_artifact"] = json!(dataset);
    let malformed = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"okx.research.experiment-inputs/v1",
            "dataset_artifact":dataset,
            "code_version":replay::CAUSAL_REPLAY_VERSION
        }))
        .unwrap()
        .0;
    manifest["experiment_artifact"] = json!(malformed);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    manifest["experiment_artifact"] = json!(experiment);
    service.artifacts.remove_evidence(&experiment).unwrap();
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    manifest
        .as_object_mut()
        .unwrap()
        .remove("experiment_artifact");
    assert!(verify_export_manifest(&service.artifacts, &manifest).unwrap()["experiment"].is_null());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t13_export_rechecks_all_replay_dataset_pages_and_exact_content_hash() {
    let (root, service) = service();
    let timeframe = 60_000u64;
    let bars = (0..4097u64)
        .map(|index| replay::Bar {
            time: index * timeframe,
            open: 100.0 + index as f64 / 10.0,
            high: 101.0 + index as f64 / 10.0,
            low: 99.0 + index as f64 / 10.0,
            close: 100.5 + index as f64 / 10.0,
            volume: 1.0,
            funding_rate: None,
        })
        .collect::<Vec<_>>();
    let mut digest = replay::ChunkedDataHash::new(bars.len());
    let mut pages = Vec::new();
    for chunk in bars.chunks(4096) {
        digest.update(chunk).unwrap();
        pages.push(service.artifacts.publish_evidence(&chunk).unwrap().0);
    }
    let dataset_hash = digest.finish().unwrap();
    let end = bars.len() as u64 * timeframe;
    let basis = proof_spot_basis();
    let make_dataset = |pages: Vec<String>| {
        proof_dataset(
            &service.artifacts,
            &basis,
            pages,
            &dataset_hash,
            bars.len(),
            false,
        )
    };
    let dataset = make_dataset(pages.clone());
    let make_experiment = |dataset: String| {
        proof_experiment(&dataset, basis.clone(), bars.len(), false)
            .publish(&service.artifacts)
            .unwrap()
    };
    let experiment = make_experiment(dataset.clone());
    let mut manifest = proof_manifest(&dataset, &dataset_hash, &experiment);
    let verified = verify_export_manifest(&service.artifacts, &manifest).unwrap();
    assert_eq!(verified["quality"], "partial");
    assert_eq!(verified["sources_verified"], true);
    assert_eq!(verified["semantic_reexecution_verified"], false);
    assert_eq!(verified["summary_trades_reconciled"], true);
    assert_eq!(verified["reexecution"]["quality"], "not_verified");
    assert_eq!(
        verified["reexecution"]["reason_code"],
        "LEGACY_REPLAY_AUDIT_NOT_RETAINED"
    );
    assert_eq!(verified["dataset_verified"], true);
    assert_eq!(verified["experiment"]["dataset"]["bar_count"], 4097);
    assert_eq!(verified["experiment"]["dataset"]["pages"], 2);
    assert_eq!(verified["experiment"]["dataset"]["last_closed_ms"], end);

    // All page IDs can be valid yet refer to a different dataset: the replay
    // digest must bind the exact values, not just their count and time range.
    let mut changed = bars[4096].clone();
    changed.close += 0.25;
    let changed_page = service
        .artifacts
        .publish_evidence(&vec![changed])
        .unwrap()
        .0;
    let changed_dataset = make_dataset(vec![pages[0].clone(), changed_page]);
    manifest["dataset_artifact"] = json!(changed_dataset.clone());
    manifest["experiment_artifact"] = json!(make_experiment(changed_dataset));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_DATASET_MISMATCH"
    );

    let mut gap = bars[4096].clone();
    gap.time += timeframe;
    let gap_page = service.artifacts.publish_evidence(&vec![gap]).unwrap().0;
    let gap_dataset = make_dataset(vec![pages[0].clone(), gap_page]);
    manifest["dataset_artifact"] = json!(gap_dataset.clone());
    manifest["experiment_artifact"] = json!(make_experiment(gap_dataset));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "DATASET_TIME_GRID_MISMATCH"
    );

    let missing_page_dataset = make_dataset(vec![pages[0].clone()]);
    manifest["dataset_artifact"] = json!(missing_page_dataset.clone());
    manifest["experiment_artifact"] = json!(make_experiment(missing_page_dataset));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "DATASET_PAGE_COUNT_MISMATCH"
    );

    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t13_export_and_retention_verify_realized_funding_capture_without_lookahead_claims() {
    let (root, service) = service();
    let (mut basis, _) = proof_basis(&service.artifacts);
    let events = vec![(60_000u64, 0.01f64)];
    let capture_hash = okx_research::canonical_sha256(&(
        "okx.research.realized-funding-events/v1",
        "BTC-USDT-SWAP",
        0u64,
        60_001u64,
        &events,
    ))
    .unwrap();
    let captured = FundingCapture {
        schema: FundingCaptureSchema::V1,
        instrument: "BTC-USDT-SWAP".into(),
        source: FundingSource::OkxFundingHistory,
        start_ms: 0,
        end_exclusive_ms: 60_001,
        rate_basis: FundingRateBasis::RealizedSettlementRate,
        events: events.clone(),
        normalized_capture_hash: capture_hash.clone(),
    };
    let funding = service.artifacts.publish_evidence(&captured).unwrap().0;
    let allocation =
        okx_research::economics::allocate_funding_at_bar_close(&[0], 60_000, &events).unwrap();
    basis
        .set_funding_alignment(FundingAlignment::from_allocation(&allocation, capture_hash))
        .unwrap();
    basis.bind_funding_capture(funding.clone()).unwrap();
    let (pages, hash) = proof_bars(&service.artifacts, &[Some(0.01)]);
    let dataset = proof_dataset(&service.artifacts, &basis, pages, &hash, 1, true);
    let experiment = proof_experiment(&dataset, basis.clone(), 1, true)
        .publish(&service.artifacts)
        .unwrap();
    let mut manifest = proof_manifest(&dataset, &hash, &experiment);
    let verified = verify_export_manifest(&service.artifacts, &manifest).unwrap();
    assert_eq!(verified["quality"], "partial");
    assert_eq!(verified["sources_verified"], true);
    assert_eq!(verified["semantic_reexecution_verified"], false);
    assert_eq!(verified["funding_capture_verified"], true);
    assert_eq!(
        verified["experiment"]["funding_replay_attribution_verified"],
        true
    );
    assert_eq!(
        verified["experiment"]["funding_capture"]["observed_events"],
        1
    );
    assert_eq!(
        verified["experiment"]["funding_capture"]["publication_time_verified"],
        false
    );
    let mut graph = std::collections::BTreeSet::new();
    service.artifact_graph(&experiment, &mut graph).unwrap();
    assert!(
        graph.contains(&funding),
        "retention must retain its funding evidence"
    );

    let mut wrong = captured;
    wrong.events[0].1 = 0.02;
    let wrong_id = service.artifacts.publish_evidence(&wrong).unwrap().0;
    let mut wrong_basis = basis.clone();
    wrong_basis.bind_funding_capture(wrong_id).unwrap();
    manifest["experiment_artifact"] = json!(
        proof_experiment(&dataset, wrong_basis, 1, true)
            .publish(&service.artifacts)
            .unwrap()
    );
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_FUNDING_MISMATCH"
    );

    let mut missing = json!(proof_experiment(&dataset, basis, 1, true));
    missing["economic_basis"]
        .as_object_mut()
        .unwrap()
        .remove("funding_capture_artifact");
    manifest["experiment_artifact"] =
        json!(service.artifacts.publish_evidence(&missing).unwrap().0);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_FUNDING_MISMATCH"
    );

    service.artifacts.remove_evidence(&funding).unwrap();
    manifest["experiment_artifact"] = json!(experiment);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t09_t13_export_proves_funding_presence_and_every_replay_bar_from_source_events() {
    let (root, service) = service();
    let events = vec![(60_000u64, 0.0f64), (180_000, -0.01)];
    let capture_hash = okx_research::canonical_sha256(&(
        "okx.research.realized-funding-events/v1",
        "BTC-USDT-SWAP",
        0u64,
        240_001u64,
        &events,
    ))
    .unwrap();
    let capture = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"okx.research.funding-event-capture/v1",
            "instrument":"BTC-USDT-SWAP","source":"okx/funding-rate-history",
            "start_ms":0,"end_exclusive_ms":240_001,
            "rate_basis":"realized_settlement_rate","events":events,
            "normalized_capture_hash":capture_hash
        }))
        .unwrap()
        .0;
    let alignment = json!({
        "allocation_schema":"okx.research.funding-bar-observation/v1",
        "source":"okx/funding-rate-history",
        "rate_basis":"realized_settlement_rate",
        "valuation_price":"candle_close_proxy_not_venue_mark_price",
        "join_semantics":"funding_event_at_preceding_closed_bar_end_no_forward_fill",
        "absence_semantics":"no_observed_settlement_event_not_observed_zero_rate",
        "arithmetic_projection":"unobserved_settlement_contributes_zero_cashflow_not_zero_rate_evidence",
        "observed_events":2,"attributed_events":2,"pre_window_events_ignored":0,
        "observed_zero_rate_events":1,"bars_without_settlement":2,
        "first_event_ms":60_000,"last_event_ms":180_000,
        "max_observed_event_gap_ms":120_000,
        "max_allowed_gap_ms":okx_research::economics::MAX_FUNDING_EVENT_GAP_MS,
        "expected_events":null,
        "historical_cadence_verified":false,"publication_time_verified":false,
        "mark_price_verified":false,"normalized_source_capture_hash":capture_hash
    });
    let (mut basis, _) = proof_basis(&service.artifacts);
    let typed_alignment: FundingAlignment = serde_json::from_value(alignment.clone()).unwrap();
    basis.set_funding_alignment(typed_alignment).unwrap();
    basis.bind_funding_capture(capture.clone()).unwrap();
    let publish_dataset = |rates: [Option<f64>; 4]| {
        let (pages, hash) = proof_bars(&service.artifacts, &rates);
        let id = proof_dataset(&service.artifacts, &basis, pages, &hash, 4, true);
        (id, hash)
    };
    let publish_experiment = |dataset: &str, capture: Option<&str>, alignment: &Value| {
        let mut input = json!(proof_experiment(dataset, basis.clone(), 4, true));
        input["economic_basis"]["funding_capture_artifact"] = json!(capture);
        input["economic_basis"]["funding_event_alignment"] = alignment.clone();
        service.artifacts.publish_evidence(&input).unwrap().0
    };
    let (dataset, dataset_hash) = publish_dataset([Some(0.0), Some(0.0), Some(-0.01), Some(0.0)]);
    let experiment = publish_experiment(&dataset, Some(&capture), &alignment);
    let mut manifest = proof_manifest(&dataset, &dataset_hash, &experiment);
    let result = verify_export_manifest(&service.artifacts, &manifest).unwrap();
    assert_eq!(result["quality"], "partial");
    assert_eq!(result["sources_verified"], true);
    assert_eq!(result["semantic_reexecution_verified"], false);
    assert_eq!(
        result["experiment"]["funding_replay_attribution_verified"],
        true
    );
    assert_eq!(
        result["experiment"]["dataset"]["funding_bar_projection_verified"],
        true
    );
    assert_eq!(
        result["experiment"]["funding_capture"]["observed_zero_rate_events"],
        1
    );
    assert_eq!(
        result["experiment"]["funding_capture"]["bars_without_settlement"],
        2
    );
    assert_eq!(
        result["experiment"]["funding_capture"]["publication_time_verified"],
        false
    );

    // A portfolio consumes the same verified immutable experiment inputs,
    // not its historical strategy result or its result hash.
    let inputs: ExperimentInputs = result::read_bounded_evidence(
        &service.artifacts,
        &ArtifactId::try_from(experiment.as_str()).unwrap(),
    )
    .unwrap();
    let captures =
        experiment_sources::verify_experiment_captures(&service.artifacts, &inputs).unwrap();
    assert!(captures.reference_capture_verified);
    assert_eq!(
        captures.observed_rates.as_deref(),
        Some([Some(0.0), None, Some(-0.01), None].as_slice())
    );
    let (proof, bars, pinned) = experiment_sources::verify_experiment_dataset(
        &service.artifacts,
        &inputs,
        None,
        captures.observed_rates.as_deref(),
        true,
    )
    .unwrap();
    assert!(proof.verified());
    assert_eq!(bars.unwrap().len(), 4);
    assert!(pinned.is_none());
    assert!(
        experiment_sources::verify_experiment_dataset(
            &service.artifacts,
            &inputs,
            Some("wrong-dataset-hash"),
            captures.observed_rates.as_deref(),
            false,
        )
        .is_err()
    );

    // A malicious or buggy producer can write an internally consistent
    // dataset and result hash with the settlement applied one bar too late.
    // Both hashes pass, but the source-to-bar evidence must still fail.
    for bad_rates in [
        [Some(0.02), Some(0.0), Some(-0.01), Some(0.0)],
        [Some(0.0), Some(-0.01), Some(0.0), Some(0.0)],
        [None, Some(0.0), Some(-0.01), Some(0.0)],
    ] {
        let (bad_dataset, bad_hash) = publish_dataset(bad_rates);
        manifest["dataset_artifact"] = json!(bad_dataset);
        manifest["dataset_hash"] = json!(bad_hash);
        manifest["experiment_artifact"] =
            json!(publish_experiment(&bad_dataset, Some(&capture), &alignment,));
        assert_eq!(
            verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
            "EXPERIMENT_FUNDING_BAR_MISMATCH"
        );
        let bad_inputs: ExperimentInputs = result::read_bounded_evidence(
            &service.artifacts,
            &ArtifactId::try_from(manifest["experiment_artifact"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let bad_captures =
            experiment_sources::verify_experiment_captures(&service.artifacts, &bad_inputs)
                .unwrap();
        assert_eq!(
            experiment_sources::verify_experiment_dataset(
                &service.artifacts,
                &bad_inputs,
                None,
                bad_captures.observed_rates.as_deref(),
                true,
            )
            .err()
            .unwrap(),
            "EXPERIMENT_FUNDING_BAR_MISMATCH"
        );
    }
    manifest["dataset_artifact"] = json!(dataset);
    manifest["dataset_hash"] = json!(dataset_hash);
    let mut forged = alignment.clone();
    forged["observed_zero_rate_events"] = json!(0);
    manifest["experiment_artifact"] = json!(publish_experiment(&dataset, Some(&capture), &forged));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_FUNDING_MISMATCH"
    );
    manifest["experiment_artifact"] = json!(publish_experiment(&dataset, None, &alignment));
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPERIMENT_FUNDING_MISMATCH"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn t13_linear_research_source_bytes_are_attested_exported_and_retained() {
    let (root, service) = service();
    let (basis, reference) = proof_basis(&service.artifacts);
    let (pages, hash) = proof_bars(&service.artifacts, &[None, None, None]);
    let dataset = proof_dataset(&service.artifacts, &basis, pages, &hash, 3, false);
    let experiment = proof_experiment(&dataset, basis, 3, false)
        .publish(&service.artifacts)
        .unwrap();
    let manifest = proof_manifest(&dataset, &hash, &experiment);
    let integrity = verify_export_manifest(&service.artifacts, &manifest).unwrap();
    assert_eq!(integrity["experiment"]["reference_capture_verified"], true);
    let mut graph = std::collections::BTreeSet::new();
    service.artifact_graph(&experiment, &mut graph).unwrap();
    assert!(graph.contains(&reference));
    let mut mismatched: Value = service.artifacts.read_evidence_json(&experiment).unwrap();
    mismatched["economic_basis"]["source_settle_currency"] = json!("USD");
    let bad_experiment = service.artifacts.publish_evidence(&mismatched).unwrap().0;
    let mut bad_manifest = manifest.clone();
    bad_manifest["experiment_artifact"] = json!(bad_experiment);
    assert_eq!(
        verify_export_manifest(&service.artifacts, &bad_manifest).unwrap_err(),
        "EXPERIMENT_PROVENANCE_MISMATCH"
    );
    service.artifacts.remove_evidence(&reference).unwrap();
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "ARTIFACT_CORRUPT"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn c17_export_does_not_claim_complete_on_count_mismatch() {
    let (root, service) = super::artifact_job_fixtures::service();
    let page = service
        .artifacts
        .publish_evidence(&vec![json!({"row":1})])
        .unwrap()
        .0;
    let manifest = json!({"trade_pages":[page],"total_trades":2});
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "EXPORT_ROW_COUNT_MISMATCH"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn export_rejects_oversized_verified_result_page_before_decode() {
    let (root, service) = service();
    let page = service
        .artifacts
        .publish_evidence(&vec!["x".repeat(8 * 1024 * 1024)])
        .unwrap()
        .0;
    let manifest = json!({"trade_pages":[page],"total_trades":1});
    assert_eq!(
        verify_export_manifest(&service.artifacts, &manifest).unwrap_err(),
        "RESULT_MANIFEST_TOO_LARGE"
    );
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn c17_retention_keeps_shared_pinned_result_and_expires_only_unpinned_job() {
    let (root, service) = super::artifact_job_fixtures::service();
    let page = service
        .artifacts
        .publish_evidence(&vec![fixture_trade(1)])
        .unwrap()
        .0;
    let experiment = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"okx.research.experiment-inputs/v1",
            "selection_policy":{"selection_metric":"train_sharpe_descending"}
        }))
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&fixture_paged_replay(
            &service.artifacts,
            vec![page.clone()],
            1,
            vec![],
            0,
            Some(&experiment),
        ))
        .unwrap()
        .0;
    let first = "8".repeat(64);
    let second = "7".repeat(64);
    for (key, id) in [("shared-first", &first), ("shared-second", &second)] {
        service.jobs.enqueue(key.into(), id.clone()).unwrap();
        service
            .jobs
            .update(id, jobs::State::Completed, Some(manifest.clone()), None)
            .unwrap();
    }
    service.pin_job(&second, true).unwrap();
    let future = jiff::Timestamp::now().as_millisecond().max(0) as u64 + 8 * 86_400_000;
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    assert_eq!(
        service
            .result_page(first, None, 1, ResearchResultView::Trades)
            .unwrap_err(),
        "RESULT_EXPIRED"
    );
    let still_live = service
        .result_page(second.clone(), None, 1, ResearchResultView::Trades)
        .unwrap();
    assert_eq!(still_live["rows"][0]["time"], 1);
    assert!(service.artifacts.read_evidence(&page).is_ok());
    assert!(service.artifacts.read_evidence(&experiment).is_ok());
    service.pin_job(&second, false).unwrap();
    assert_eq!(service.apply_retention(future).unwrap(), 1);
    assert!(service.artifacts.read_evidence(&page).is_err());
    assert!(service.artifacts.read_evidence(&manifest).is_err());
    assert!(service.artifacts.read_evidence(&experiment).is_err());
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn c17_cursor_survives_catalog_restart_and_is_not_transferable() {
    let (root, service) = super::artifact_job_fixtures::service();
    let page = service
        .artifacts
        .publish_evidence(&vec![fixture_trade(1), fixture_trade(2)])
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&fixture_paged_replay(
            &service.artifacts,
            vec![page],
            2,
            vec![],
            0,
            None,
        ))
        .unwrap()
        .0;
    let id = "e".repeat(64);
    service
        .jobs
        .enqueue("c17-signed".into(), id.clone())
        .unwrap();
    service
        .jobs
        .update(&id, jobs::State::Completed, Some(manifest.clone()), None)
        .unwrap();
    let first = service
        .result_page(id.clone(), None, 1, ResearchResultView::Trades)
        .unwrap();
    let token = first["next_cursor"].as_str().unwrap().to_owned();
    assert!(token.starts_with("r1."));
    let decoded =
        cursor::Cursor::decode(&token, &service.jobs.cursor_signing_key().unwrap()).unwrap();
    assert_eq!(decoded.offset, 1);
    assert_eq!(
        service
            .result_page(
                id.clone(),
                Some(token.clone()),
                1,
                ResearchResultView::Equity
            )
            .unwrap_err(),
        "CURSOR_MISMATCH"
    );
    let other = "f".repeat(64);
    service
        .jobs
        .enqueue("c17-other".into(), other.clone())
        .unwrap();
    service
        .jobs
        .update(&other, jobs::State::Completed, Some(manifest), None)
        .unwrap();
    assert_eq!(
        service
            .result_page(other, Some(token.clone()), 1, ResearchResultView::Trades)
            .unwrap_err(),
        "CURSOR_MISMATCH"
    );
    let mut forged = token.clone().into_bytes();
    let last = forged.len() - 1;
    forged[last] = if forged[last] == b'A' { b'B' } else { b'A' };
    assert_eq!(
        service
            .result_page(
                id.clone(),
                Some(String::from_utf8(forged).unwrap()),
                1,
                ResearchResultView::Trades
            )
            .unwrap_err(),
        "INVALID_CURSOR"
    );
    let signing_key = service.jobs.cursor_signing_key().unwrap();
    let bootstrap = service.sources.bootstrap.clone();
    assert!(
        matches!(jobs::Jobs::open(root.join("research-catalog.sqlite")), Err(e) if e == "RESEARCH_ROOT_LOCKED")
    );
    drop(service);
    let restarted = AnalyticsService::new(root.clone(), bootstrap).unwrap();
    assert_eq!(restarted.jobs.cursor_signing_key().unwrap(), signing_key);
    let second = restarted
        .result_page(id, Some(token), 1, ResearchResultView::Trades)
        .unwrap();
    assert_eq!(second["rows"][0]["time"], 2);
    drop(restarted);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn c17_empty_or_short_manifest_page_fails_without_unbounded_scan() {
    let (root, service) = super::artifact_job_fixtures::service();
    let page_id = service
        .artifacts
        .publish_evidence(&Vec::<Value>::new())
        .unwrap()
        .0;
    let manifest = service
        .artifacts
        .publish_evidence(&fixture_paged_replay(
            &service.artifacts,
            vec![page_id],
            2,
            vec![],
            0,
            None,
        ))
        .unwrap()
        .0;
    let id = "d".repeat(64);
    service
        .jobs
        .enqueue("c17-empty".into(), id.clone())
        .unwrap();
    service
        .jobs
        .update(&id, jobs::State::Completed, Some(manifest.clone()), None)
        .unwrap();
    let err = service
        .result_page(id.clone(), None, 5, ResearchResultView::Trades)
        .unwrap_err();
    assert_eq!(err, "RESULT_PAGE_TRUNCATED");
    let token = cursor::Cursor::new(
        &id,
        &manifest,
        &manifest,
        ResearchResultView::Trades,
        2,
        None,
    )
    .encode(&service.jobs.cursor_signing_key().unwrap())
    .unwrap();
    let err = service
        .result_page(id, Some(token), 5, ResearchResultView::Trades)
        .unwrap_err();
    assert_eq!(err, "RESULT_CURSOR_OUT_OF_RANGE");
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_replay_readback_rejects_non_trade_and_overfull_sha_pages() {
    let (root, service) = service();
    let malformed = service
        .artifacts
        .publish_evidence(&vec![json!({"row":1})])
        .unwrap()
        .0;
    let overfull = service
        .artifacts
        .publish_evidence(&vec![fixture_trade(1), fixture_trade(2)])
        .unwrap()
        .0;
    for (index, page, reason) in [
        (0, malformed, "ARTIFACT_CORRUPT"),
        (1, overfull, "RESULT_PAGE_TRUNCATED"),
    ] {
        let manifest = fixture_paged_replay(&service.artifacts, vec![page], 1, vec![], 0, None);
        let id = service.artifacts.publish_evidence(&manifest).unwrap().0;
        let (job, _, _) = service
            .jobs
            .enqueue(
                format!("native-page-{index}"),
                format!("{:064x}", index + 10),
            )
            .unwrap();
        service
            .jobs
            .update(&job.id, jobs::State::Completed, Some(id), None)
            .unwrap();
        assert_eq!(
            service
                .result_page(job.id, None, 1, ResearchResultView::Trades)
                .unwrap_err(),
            reason
        );
    }
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn immutable_result_pages_and_restart_catalog() {
    let (root, s) = service();
    let data = s
        .artifacts
        .publish_evidence(&json!({"chunks":[]}))
        .unwrap()
        .0;
    let result = replay::ReplayResult {
        dataset_hash: "fixture-hash".into(),
        code_version: "fixture-code".into(),
        hash: "fixture-result".into(),
        summary: replay::Summary {
            pnl: 0.0,
            pnl_exact: "0".into(),
            fees_exact: "1".into(),
            funding_exact: "0".into(),
            max_drawdown: 0.0,
            sharpe: 0.0,
            trades: 120,
            turnover: 120.0,
            fees: 1.0,
            funding: 0.0,
            benchmark: 0.0,
            assumptions: vec!["COUNTERFACTUAL fixture".into()],
        },
        equity: (0..9000).map(|i| (i, 10000.0)).collect(),
        trades: (0..120)
            .map(|i| replay::Trade {
                time: i,
                side: 1,
                price: 1.0,
                quantity: 1.0,
                fee: 0.01,
                reason: "fixture".into(),
            })
            .collect(),
    };
    let artifact = publish_replay(
        &s.artifacts,
        &result,
        &data,
        ReplayPublication {
            grid: None,
            graph_oos: None,
            experiment: None,
            graph_signal: None,
            economic_audit: None,
            producer: None,
        },
        &|| false,
    )
    .unwrap();
    let id = "a".repeat(64);
    s.jobs
        .enqueue("fixture-request".into(), id.clone())
        .unwrap();
    s.jobs
        .update(&id, jobs::State::Completed, Some(artifact.clone()), None)
        .unwrap();
    let page = s
        .research(ResearchRequest::Result {
            job_id: id.clone(),
            cursor: Some(
                cursor::Cursor::new(
                    &id,
                    &artifact,
                    &artifact,
                    ResearchResultView::Trades,
                    47,
                    None,
                )
                .encode(&s.jobs.cursor_signing_key().unwrap())
                .unwrap(),
            ),
            limit: 5,
            view: ResearchResultView::Trades,
        })
        .await
        .unwrap();
    assert_eq!(page["returned_rows"], 5);
    assert_eq!(page["total_rows"], 120);
    assert_eq!(page["rows"][0]["time"], 47);
    assert!(page["next_cursor"].as_str().unwrap().starts_with("r1."));
    let bootstrap = s.sources.bootstrap.clone();
    assert!(
        matches!(jobs::Jobs::open(root.join("research-catalog.sqlite")), Err(e) if e == "RESEARCH_ROOT_LOCKED")
    );
    drop(s);
    let scope =
        okx_research_protocol::research_ipc::ResearchScope::new("fixture-scope".into()).unwrap();
    drop(AnalyticsService::new_scoped(root.clone(), bootstrap.clone(), &scope).unwrap());
    let producer = crate::producer::Producer::new("a".repeat(64), None, None).unwrap();
    let s = AnalyticsService::new_existing_scoped_with_producer(
        root.clone(),
        bootstrap,
        &scope,
        producer,
    )
    .unwrap();
    let adopted_page = crate::edge_runtime::dispatch_research_for_test(
        &s,
        ResearchRequest::Result {
            job_id: id.clone(),
            cursor: None,
            limit: 1,
            view: ResearchResultView::Trades,
        },
    )
    .await
    .unwrap();
    assert_eq!(adopted_page["total_rows"], 120);
    assert_eq!(s.jobs.get(&id).unwrap().state, jobs::State::Completed);
    let legacy = s
        .result_page(id.clone(), None, 1, ResearchResultView::Export)
        .unwrap();
    assert_eq!(legacy["integrity"]["quality"], "partial");
    assert_eq!(
        legacy["integrity"]["reexecution"]["quality"],
        "not_verified"
    );
    assert_eq!(
        legacy["integrity"]["reexecution"]["reason_code"],
        "LEGACY_EXPERIMENT_INPUTS_NOT_RETAINED"
    );
    assert!(
        s.jobs
            .enqueue("fixture-request".into(), "b".repeat(64))
            .unwrap_err()
            .contains("IDEMPOTENCY_CONFLICT")
    );
    s.pin_job(&id, true).unwrap();
    assert_eq!(
        s.apply_retention(jiff::Timestamp::now().as_millisecond() as u64 + 8 * 86400000)
            .unwrap(),
        0
    );
    s.pin_job(&id, false).unwrap();
    assert_eq!(
        s.apply_retention(jiff::Timestamp::now().as_millisecond() as u64 + 8 * 86400000)
            .unwrap(),
        1
    );
    assert!(s.jobs.get(&id).unwrap().artifact.is_none());
    assert!(
        root.canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap())
    );
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

pub(super) fn audited_batch_row(
    index: usize,
    currency: &str,
    gross: &str,
    fees: &str,
    funding_cost: &str,
    income: &str,
    net: &str,
) -> BatchInstrument {
    use okx_research::economic_audit::{REPLAY_ECONOMIC_AUDIT_VERSION, ReplayEconomicAudit};
    BatchInstrument::Completed(Box::new(BatchCompleted {
        index,
        instrument: format!("BTC-{currency}"),
        artifact: ArtifactId::try_from(format!("sha256:{index:064x}")).unwrap(),
        quote_currency: currency.into(),
        product: BatchProduct::Spot,
        summary: replay::Summary {
            pnl: 0.0,
            pnl_exact: net.into(),
            fees_exact: fees.into(),
            funding_exact: income.into(),
            max_drawdown: 0.0,
            sharpe: 0.0,
            trades: 0,
            turnover: 0.0,
            fees: 0.0,
            funding: 0.0,
            benchmark: 0.0,
            assumptions: vec![],
        },
        economic_audit: ReplayEconomicAudit {
            schema: REPLAY_ECONOMIC_AUDIT_VERSION.into(),
            result_hash: "fixture-result".into(),
            dataset_hash: "fixture-dataset".into(),
            settlement_currency: currency.into(),
            gross_exact: gross.into(),
            fees_exact: fees.into(),
            funding_cost_exact: funding_cost.into(),
            funding_income_exact: income.into(),
            net_exact: net.into(),
            trade_entries_checked: 0,
            equity_points_checked: 0,
            score_start_index: 0,
            score_end_index: 1,
            accounting_identity: "fixture".into(),
            trade_price_basis: "fixture".into(),
            funding_price_basis: "fixture".into(),
            historical_rules_verified: false,
            historical_fees_verified: false,
            historical_publication_time_verified: false,
        },
        dataset_hash: "fixture-dataset".into(),
        grid: None,
        trades_cursor: format!("instrument:{index}:0"),
    }))
}

#[tokio::test]
async fn linear_portfolio_uses_captured_experiment_inputs_and_existing_job_replay() {
    let (root, service) = service();
    let (mut basis, reference) = proof_basis(&service.artifacts);
    let events = vec![(60_000u64, 0.0), (180_000, -0.01)];
    let end = 720_001u64;
    let hash = okx_research::canonical_sha256(&(
        "okx.research.realized-funding-events/v1",
        "BTC-USDT-SWAP",
        0u64,
        end,
        &events,
    ))
    .unwrap();
    let captured = FundingCapture {
        schema: FundingCaptureSchema::V1,
        instrument: "BTC-USDT-SWAP".into(),
        source: FundingSource::OkxFundingHistory,
        start_ms: 0,
        end_exclusive_ms: end,
        rate_basis: FundingRateBasis::RealizedSettlementRate,
        events: events.clone(),
        normalized_capture_hash: hash.clone(),
    };
    let funding = service.artifacts.publish_evidence(&captured).unwrap().0;
    let opens = (0..12).map(|i| i * 60_000).collect::<Vec<_>>();
    let allocation =
        okx_research::economics::allocate_funding_at_bar_close(&opens, 60_000, &events).unwrap();
    basis
        .set_funding_alignment(FundingAlignment::from_allocation(&allocation, hash))
        .unwrap();
    basis.bind_funding_capture(funding.clone()).unwrap();
    let rates = allocation
        .bar_rates
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    let (pages, hash) = proof_bars(&service.artifacts, &rates);
    let dataset = proof_dataset(&service.artifacts, &basis, pages, &hash, 12, true);
    let experiment = proof_experiment(&dataset, basis, 12, true)
        .publish(&service.artifacts)
        .unwrap();
    let request: ResearchRequest = serde_json::from_value(json!({
        "action":"linear_backtest","idempotency_key":"linear-portfolio-fixture",
        "data_mode":"counterfactual","study":{"version":LINEAR_STUDY_VERSION,
            "capital":{"currency":"USDT","amount":"1000"},"start_ms":0,"end_ms":720000,
            "timeframe_ms":60000,"train_end_closed_ms":360000,
            "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,"funding_mode":"observed"},
            "legs":[{"instrument":"BTC-USDT-SWAP","experiment_artifact":experiment,
                "graph":{"version":"okx.market.composition/v1","steps":[
                    {"id":"ret","op":"returns_series","input":"close"},
                    {"id":"event","op":"greater_than","input":"ret","threshold":0}
                ],"result_steps":["event"]},
                "on_true_contracts":"1","on_false_contracts":"1","contract_lot":"1",
                "initial_margin_bps":2000,"maintenance_margin_bps":1000}]
        }
    })).unwrap();
    assert!(request.valid());
    let (job, artifact) = super::joint_graph_tests::completed(&service, request.clone()).await;
    let output = service
        .research(ResearchRequest::Result {
            job_id: job.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(output["rows"][0]["kind"], "phase");
    assert_eq!(output["rows"][1]["kind"], "phase");
    let export = service
        .research(ResearchRequest::Result {
            job_id: job,
            cursor: None,
            limit: 1,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
    let mut reachable = std::collections::BTreeSet::new();
    service.artifact_graph(&artifact, &mut reachable).unwrap();
    for id in [&experiment, &dataset, &reference, &funding] {
        assert!(reachable.contains(id));
    }
    let (_, repeated) = super::joint_graph_tests::completed(&service, request.clone()).await;
    assert_eq!(artifact, repeated);

    let prices = (0..12).map(|i| 100.0 + f64::from(i)).collect::<Vec<_>>();
    let bars = super::joint_graph_tests::candles(&prices, 60_000);
    let (port, _) = super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars);
    let ResearchRequest::LinearBacktest { study, .. } = request else {
        unreachable!()
    };
    let mixed = json!({
        "action":"mixed_backtest","idempotency_key":"mixed-portfolio-fixture",
        "data_mode":"counterfactual","study":{"version":MIXED_STUDY_VERSION,
            "linear":study,"spot_legs":[{
                "dataset":port,"graph":study.legs[0].graph,
                "on_true_base":"1","on_false_base":"0","base_lot":"1","min_notional_quote":"1"
            }]
        }
    });
    let decoded: ResearchRequest = serde_json::from_value(mixed.clone()).unwrap();
    assert!(decoded.valid());
    for (field, invalid) in [("on_true_base", json!("-1")), ("base_lot", json!("0"))] {
        let mut bad = mixed.clone();
        bad["study"]["spot_legs"][0][field] = invalid;
        assert!(
            !serde_json::from_value::<ResearchRequest>(bad)
                .unwrap()
                .valid()
        );
    }
    let mut bad_grid = mixed.clone();
    bad_grid["study"]["spot_legs"][0]["dataset"]["end_ms"] = json!(780000);
    assert!(
        !serde_json::from_value::<ResearchRequest>(bad_grid)
            .unwrap()
            .valid()
    );
    let mut bad_roster = mixed.clone();
    bad_roster["study"]["spot_legs"] = json!([port.clone(), port.clone()]);
    assert!(serde_json::from_value::<ResearchRequest>(bad_roster).is_err());
    let (mixed_job, mixed_artifact) =
        super::joint_graph_tests::completed(&service, decoded.clone()).await;
    let mixed_output = service
        .research(ResearchRequest::Result {
            job_id: mixed_job.clone(),
            cursor: None,
            limit: 2,
            view: ResearchResultView::Summary,
        })
        .await
        .unwrap();
    assert_eq!(mixed_output["schema"], "okx.research.mixed-result/v1");
    assert_eq!(mixed_output["rows"][0]["kind"], "phase");
    assert_eq!(mixed_output["rows"][1]["kind"], "phase");
    let mixed_export = service
        .research(ResearchRequest::Result {
            job_id: mixed_job,
            cursor: None,
            limit: 1,
            view: ResearchResultView::Export,
        })
        .await
        .unwrap();
    assert_eq!(
        mixed_export["integrity"]["semantic_reexecution_verified"],
        true
    );
    let mut mixed_reachable = std::collections::BTreeSet::new();
    service
        .artifact_graph(&mixed_artifact, &mut mixed_reachable)
        .unwrap();
    for id in [
        &experiment,
        &dataset,
        &reference,
        &funding,
        &port.artifact_id,
    ] {
        assert!(mixed_reachable.contains(id));
    }
    let (_, repeated_mixed) = super::joint_graph_tests::completed(&service, decoded).await;
    assert_eq!(mixed_artifact, repeated_mixed);
    drop(service);
    std::fs::remove_dir_all(root).unwrap();
}
