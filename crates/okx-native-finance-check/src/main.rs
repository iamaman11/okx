//! Fresh contract-witness collector. Partial coverage never becomes full acceptance.
//! Run with --known for existing witnesses, --list for the manifest, or no flags
//! for full acceptance (blocked while any mandatory contract remains missing).
mod budgets;
mod manifest;
mod phase_timing;
mod process;
mod reporting;
mod repository_guards;
mod resources;
mod verify;
use manifest::CONTRACTS;
use process::{Output, command};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};
use tokio::process::Command;
use verify::{
    absent_umbrellas, artifacts, collector_sources_match, incomplete, manifest_json, selected,
    verify_captured_success_output, verify_output,
};

const PACKAGES: [&str; 4] = [
    "okx-trade-execution",
    "okx-trading-engine",
    "okx-ipc-contracts",
    "okx-market-runtime",
];
// Keep the ordinary finance workload concurrent as in the measured baseline.
// Real-clock fixtures can expire under unrelated concurrent OS/SQL work;
// keep those witnesses in a separate child with bounded concurrency.
const FINANCIAL_WITNESS_TEST_THREADS: u64 = 4;
// Run 49145562480 at four-way concurrency failed three Execute witnesses
// under durable COMMIT contention. With batched history, immutable replay
// writes elided and verified startup capture reused, run 49156193153 passed
// all 127 witnesses at three-way concurrency, but took 268948 ms overall
// (234683 ms in the 46-witness clock group). Direct CPU was only 24.52 s.
// Controlled 38-witness group experiment after the partition and source
// changes: compare three external fixtures against the 4/2 baseline
// (190721, 192632, 212907 ms total). WAL V2 shows a steep contention
// curve, but lower commit p95 does not imply lower whole-matrix wall time.
// Keep the 12-witness pair group, every original witness, internal load,
// real source clocks and the existing 240s hard ceiling unchanged.
const CLOCK_SENSITIVE_TEST_THREADS: u64 = 3;
// Independent fixture databases are not the application's internal concurrency.
// Run the repeatedly contended protection/cohort/recovery families with two
// simultaneous installations; retain all intra-witness caller/source races.
// One measured envelope and one immutable witness roster still apply.
const CLOCK_OWNER_PAIR_TEST_THREADS: u64 = 2;
// A liveness watchdog is not the measured acceptance budget in budgets.rs.
// Only the clock-sensitive child gets the longer observation window.
const LIBTEST_GUARD_SECS: u64 = 180;
const CLOCK_SENSITIVE_GUARD_SECS: u64 = 240;
const CLOCK_SENSITIVE_AGENT_WITNESSES: [&str; 50] = [
    // All remain mandatory original-finance witnesses. Their live
    // source readiness, exchange-clock evidence and SQL queue deadlines
    // depend on real monotonic time; unrelated heavy fixtures at four-way
    // concurrency can trigger early fail-closed admission under contention.
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_add_preserves_original_lot_and_protects_increment",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_add_post_claim_clock_refusal_preserves_original",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_short_add_preserves_both_owned_lots_and_stops",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_reduce_across_two_original_orders",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_short_reduce_across_two_original_orders",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_long_reduce_across_two_original_orders",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_short_reduce_across_two_original_orders",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_long_add_preserves_both_owned_lots_and_stops",
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_dated_short_add_preserves_both_owned_lots_and_stops",
    "accounts::native_trade_contracts::native_partial_protection::risk_book_contract_native_short_reduce_resizes_stop_once_after_signed_readback",
    "accounts::native_trade_contracts::native_partial_protection::risk_book_contract_native_dated_long_reduce_resizes_stop_once_after_signed_readback",
    "accounts::native_trade_contracts::native_partial_protection::risk_book_contract_native_dated_short_reduce_resizes_stop_once_after_signed_readback",
    "accounts::native_trade_contracts::native_changed_source::risk_book_contract_native_changed_post_held_fee_releases_unsent_and_replans",
    "accounts::native_trade_contracts::native_diagnostics::risk_book_contract_native_unknown_intent_diagnostic_reads_sql_without_network_or_resend",
    "accounts::native_trade_contracts::native_fee_correction::risk_book_contract_native_late_fee_rebate_and_bound_breach_use_immutable_revisions",
    "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_failed_stop_emergency_close_and_verified_remediation",
    "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_filled_close_settlement_release_and_cold_reopen",
    "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_stop_after_fill_blocks_open_but_closes_and_releases",
    // The new Short witnesses share the original real-clock admission and
    // capture boundaries. Keep them in the same bounded concurrency group.
    "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_fixed_maker_short_full_lifecycle_and_cold_reopen",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_fixed_maker_short_reserves_and_sends_once",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_short_without_price_upper_is_durably_unsent",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_execute_bound_rejection_preserves_code_and_reserve",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_contract_post_claim_clock_refusal_releases",
    "accounts::native_trade_contracts::risk_book_contract_native_cash_buy_post_claim_clock_refusal_releases",
    "accounts::native_trade_contracts::risk_book_contract_native_cash_sale_clock_refusal_rearms_owned_base",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_execute_foreign_rejection_remains_unknown",
    "accounts::native_trade_contracts::native_multi_close::risk_book_contract_native_two_closes_use_remaining_lot_and_retire_partial_terminal",
    // These witnesses also require real source freshness throughout the
    // original public Execute/Status lifecycle. Keep all assertions mandatory.
    "accounts::native_trade_contracts::native_partial_entry::risk_book_contract_native_partial_sources_missing_bill_then_terminal_status_and_replay",
    "accounts::native_trade_contracts::native_partial_protection::risk_book_contract_native_safety_cancel_unavailable_ack_is_not_reposted_or_released",
    "accounts::native_trade_contracts::risk_book_contract_native_public_execute_lost_ack_and_replay_send_once",
    // The original maintenance opening also depends on real capture clocks.
    "accounts::native_trade_contracts::risk_book_contract_native_maintenance_installs_original_opening_before_market_admission",
    // The public A-settlement/B-admission proof uses captured source clocks,
    // an actual two-second maintenance turn and three-second SQL deadlines.
    // Four concurrent heavy fixtures can expire its source freshness window.
    "accounts::native_trade_contracts::native_public_cohort::risk_book_contract_native_public_b_uses_remaining_budget_after_a_settlement",
    // These independent post-HELD/fairness and caller-cancellation proofs
    // hold real source gates while checking 3s SQL and 8s task deadlines.
    // Keep every witness mandatory, but avoid four-way fixture contention.
    "accounts::native_trade_contracts::native_public_cohort::risk_book_contract_native_public_cohort_denied_b_does_not_block_held_a_post",
    "accounts::native_trade_contracts::native_public_fairness::risk_book_contract_native_public_b_executes_and_keeps_reserve_while_a_source_blocked",
    "accounts::native_trade_contracts::native_public_fairness::risk_book_contract_native_public_b_status_and_cancel_leave_blocked_a_held",
    "accounts::native_trade_contracts::native_reserve_recovery::risk_book_contract_native_public_cancel_after_held_replays_and_cold_reopens_without_send",
    // The post-HELD stale-tariff witness gates a live concurrent Execute on
    // actual exchange timestamps and bounded 3s/8s SQL/task deadlines.
    "accounts::native_trade_contracts::native_stale_diagnostic::risk_book_contract_native_stale_post_held_tariff_diagnostic_is_exact_and_read_only",
    "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_public_dated_instrument_spec_precision_and_permission",
    "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_dated_maker_short_full_lifecycle",
    "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_eth_maker_short_full_lifecycle",
    "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_ltc_maker_short_full_lifecycle",
    // CI 48776590839: these fixtures also depend on real source ages,
    // SQL admission deadlines and (for crash recovery) a real child process.
    // Preserve all internal concurrency, deadlines and mandatory assertions.
    "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_add_rejects_fresh_unowned_venue_increment",
    "accounts::native_trade_contracts::native_crash::risk_book_contract_native_os_kill_after_create_recovers_original_unknown",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_execute_100_callers_one_send_policy_cas_and_payload_conflict",
    "accounts::native_trade_contracts::native_execute_safety::risk_book_contract_native_execute_all_failed_envelope_preserves_bound_rejection",
    "accounts::native_trade_contracts::native_multiaccount::risk_book_contract_native_two_accounts_share_budget_and_isolate_public_capital_receipts",
    "accounts::native_trade_contracts::native_multiaccount_reserve::risk_book_contract_native_two_accounts_concurrent_owner_reserves_share_entry_cap",
    "accounts::native_trade_contracts::native_observation::native_order_observation_requires_exact_plan_and_replays_terminal_once",
    // Ready run 48883561728: the four-way group expired before the
    // assertions under test, at actual SQLite close and six-source opening.
    // Keep the original real deadlines and exact witness membership.
    "cloudflare_transport::session_tests::native_session_rejects_foreign_session_and_generation",
    "trade_service::submission::native_contract_tests::deadline_expires_after_commit_before_gateway_send_preserves_durable_no_send",
];
struct LibtestGroup {
    label: &'static str,
    threads: u64,
    names: BTreeSet<String>,
}
impl LibtestGroup {
    fn is_clock_sensitive(&self) -> bool {
        matches!(self.label, "clock_sensitive" | "clock_owner_pair")
    }
}

fn contended_owner_family(name: &str) -> bool {
    // Ready 49450463966 and 49453363799: only this exact long SWAP
    // witness failed twice before Add POST (NAV age 5092ms vs 5000ms).
    // The other three multi-origin directions completed in both runs.
    // Moving all four to two writers gave 131/131 PASS in 49455806473,
    // but the pair group alone took 122584ms and total wall 258108ms.
    // Bound the observed offender's unrelated fixture contention; retain
    // the primary clock group for the three independently passing directions.
    // No change to in-witness concurrency or acceptance limits.
    if name
        == "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_reduce_across_two_original_orders"
    {
        return true;
    }
    matches!(
        name.split("::").nth(2),
        Some(
            "native_partial_protection"
                | "native_public_cohort"
                | "native_public_fairness"
                | "native_reserve_recovery"
                | "native_multiaccount"
                | "native_multiaccount_reserve"
        )
    )
}
fn libtest_groups(package: &str, names: &BTreeSet<String>) -> Result<Vec<LibtestGroup>> {
    if package == manifest::BOUNDED_WORKLOAD.package {
        let workload = manifest::BOUNDED_WORKLOAD.test;
        if !names.contains(workload) {
            return Err("BOUNDED_WORKLOAD_WITNESS_MISSING");
        }
        let mut parallel = names.clone();
        parallel.remove(workload);
        return Ok(vec![
            LibtestGroup {
                label: "parallel",
                threads: FINANCIAL_WITNESS_TEST_THREADS,
                names: parallel,
            },
            // This witness itself runs 16 simultaneous financial requests.
            // Measure that declared load, not unrelated fixture writers.
            LibtestGroup {
                label: "owner_workload",
                threads: 1,
                names: BTreeSet::from([workload.to_owned()]),
            },
        ]);
    }
    if package != "okx-trading-engine" {
        return Ok(vec![LibtestGroup {
            label: "all",
            threads: FINANCIAL_WITNESS_TEST_THREADS,
            names: names.clone(),
        }]);
    }
    if !CLOCK_SENSITIVE_AGENT_WITNESSES
        .iter()
        .all(|name| names.contains(*name))
    {
        return Err("CLOCK_SENSITIVE_WITNESS_MISSING");
    }
    let clock_sensitive: BTreeSet<String> = CLOCK_SENSITIVE_AGENT_WITNESSES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let parallel = names.difference(&clock_sensitive).cloned().collect();
    let (owner_pair, clock_sensitive): (BTreeSet<_>, BTreeSet<_>) = clock_sensitive
        .into_iter()
        .partition(|name| contended_owner_family(name));
    if owner_pair.is_empty() || clock_sensitive.is_empty() {
        return Err("CLOCK_SENSITIVE_PARTITION_EMPTY");
    }
    Ok(vec![
        LibtestGroup {
            label: "parallel",
            threads: FINANCIAL_WITNESS_TEST_THREADS,
            names: parallel,
        },
        LibtestGroup {
            label: "clock_sensitive",
            threads: CLOCK_SENSITIVE_TEST_THREADS,
            names: clock_sensitive,
        },
        LibtestGroup {
            label: "clock_owner_pair",
            threads: CLOCK_OWNER_PAIR_TEST_THREADS,
            names: owner_pair,
        },
    ])
}
type Witnesses = BTreeSet<(String, String)>;
type Result<T> = std::result::Result<T, &'static str>;
fn timing_distribution(mut times: Vec<u64>) -> Value {
    times.sort_unstable();
    json!({"sample_count":times.len(),
        "method":"empirical nearest rank; no population tail guarantee",
        "p50_ms":(times.len()>=3).then(||times[(times.len()*50).div_ceil(100)-1]),
        "p95_ms":(times.len()>=20).then(||times[(times.len()*95).div_ceil(100)-1]),
        "p95_minimum_samples":20,"max_ms":times.last(),"build_excluded":true})
}
async fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo).args(args);
    let out = command(cmd, Duration::from_secs(30)).await?;
    if !out.success {
        return Err("GIT_COMMAND_FAILED");
    }
    String::from_utf8(out.stdout)
        .map(|v| v.trim().to_owned())
        .map_err(|_| "GIT_OUTPUT_INVALID")
}
fn parse_snapshot_revisions(output: &str) -> Result<(String, String)> {
    let mut lines = output.lines();
    let head = lines.next().ok_or("GIT_OUTPUT_INVALID")?;
    let tree = lines.next().ok_or("GIT_OUTPUT_INVALID")?;
    let valid = |oid: &str| {
        matches!(oid.len(), 40 | 64)
            && oid
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    };
    if !valid(head) || !valid(tree) || head.len() != tree.len() || lines.next().is_some() {
        return Err("GIT_OUTPUT_INVALID");
    }
    Ok((head.to_owned(), tree.to_owned()))
}

async fn snapshot(repo: &Path) -> Result<(String, String, bool)> {
    // One original Git invocation for both revision identities. Every
    // before/after-stage snapshot still checks the complete worktree.
    let revisions = git(repo, &["rev-parse", "HEAD", "HEAD^{tree}"]).await?;
    let (head, tree) = parse_snapshot_revisions(&revisions)?;
    Ok((
        head,
        tree,
        git(
            repo,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )
        .await?
        .is_empty(),
    ))
}
fn failure(
    report: &mut Value,
    stage: &str,
    package: Option<&str>,
    code: &str,
    output: Option<&Output>,
) {
    let tail = |bytes: &[u8]| {
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(8192)..]).into_owned()
    };
    report["failure"] = json!({"stage":stage,"package":package,"code":code,
        "exit_code":output.and_then(|o| o.exit_code),"child_failure":output.and_then(|o| o.failure),
        "child_failures":output.map(|o|&o.failures),
        "stdout_tail":output.map(|o|tail(&o.stdout)),"stderr_tail":output.map(|o|tail(&o.stderr))});
}
async fn execute(
    repo: &Path,
    baseline: &(String, String, bool),
    wanted: &Witnesses,
    report: &mut Value,
    enforce_resources: bool,
) -> Result<Witnesses> {
    if !baseline.2 {
        return Err("GIT_TREE_DIRTY");
    }
    if wanted.is_empty() {
        return Err("NO_SELECTED_WITNESSES");
    }
    let build_start = Instant::now();
    let build_budget = Duration::from_secs(1800);
    let guard_required = wanted.contains(&("repository".into(), repository_guards::WITNESS.into()));
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    // Resolve and fetch the complete locked workspace before timed witnesses.
    // Architecture checks inspect all target dependencies, not only the
    // packages compiled by the financial test build. No network resolution
    // or competing Cargo subprocess belongs in the measured guard.
    if guard_required {
        let started = Instant::now();
        let mut fetch = Command::new(&cargo);
        fetch.current_dir(repo).args(["fetch", "--locked"]);
        let result = command(fetch, build_budget).await;
        report["dependency_fetch_ms"] = json!(started.elapsed().as_millis());
        match &result {
            Ok(out) if !out.success => failure(
                report,
                "dependency_fetch",
                None,
                out.failure.unwrap_or("LOCKED_DEPENDENCY_FETCH_FAILED"),
                Some(out),
            ),
            Err(code) => failure(report, "dependency_fetch", None, code, None),
            _ => {}
        }
        let fetched = result?;
        if !fetched.success {
            return Err(fetched.failure.unwrap_or("LOCKED_DEPENDENCY_FETCH_FAILED"));
        }
        if snapshot(repo).await? != *baseline {
            return Err("GIT_TREE_CHANGED");
        }
    }
    let mut cmd = Command::new(cargo);
    cmd.current_dir(repo).args([
        "test",
        "--locked",
        "--no-run",
        "--message-format=json",
        "--lib",
    ]);
    for package in PACKAGES {
        cmd.args(["-p", package]);
    }
    let built = command(cmd, build_budget.saturating_sub(build_start.elapsed())).await;
    report["build_ms"] = json!(build_start.elapsed().as_millis());
    match &built {
        Ok(out) if !out.success => failure(
            report,
            "build",
            None,
            out.failure.unwrap_or("BUILD_FAILED"),
            Some(out),
        ),
        Err(code) => failure(report, "build", None, code, None),
        _ => {}
    }
    if snapshot(repo).await? != *baseline {
        return Err("GIT_TREE_CHANGED");
    }
    let built = built?;
    if !built.success {
        return Err(built.failure.unwrap_or("BUILD_FAILED"));
    }
    let binaries = artifacts(repo, &built.stdout).inspect_err(|code| {
        failure(
            report,
            "build_artifact_verification",
            None,
            code,
            Some(&built),
        );
    })?;
    let mut observed = Witnesses::new();
    let runtime_start = Instant::now();
    let measurements = budgets::Measurements::new(report["run_id"].as_str().unwrap())?;
    // Run the same repository guards to completion before financial libtest.
    // In particular, Cargo dependency traversal must not compete with SQL
    // and real-clock source witnesses. Keep the guard inside the measured
    // acceptance runtime and preserve every individual proof.
    let execution: Result<()> = async {
        if guard_required {
            if snapshot(repo).await? != *baseline {
                return Err("GIT_TREE_CHANGED");
            }
            repository_guards::run(repo, report).await?;
            if snapshot(repo).await? != *baseline {
                return Err("GIT_TREE_CHANGED");
            }
            observed.insert(("repository".into(), repository_guards::WITNESS.into()));
            reporting::record_verified(report, &observed);
        }
        for package in PACKAGES {
            let names: BTreeSet<String> = wanted
                .iter()
                .filter(|(p, _)| p == package)
                .map(|(_, n)| n.clone())
                .collect();
            if names.is_empty() {
                continue;
            }
            let mut clock_started: Option<Instant> = None;
            for group in libtest_groups(package, &names)? {
                if group.names.is_empty() {
                    return Err("EMPTY_LIBTEST_GROUP");
                }
                if snapshot(repo).await? != *baseline {
                    return Err("GIT_TREE_CHANGED");
                }
                let mut cmd = Command::new(&binaries[package]);
                let thread_count = group.threads.to_string();
                cmd.current_dir(repo)
                    .args([
                        "--exact",
                        "--format",
                        "pretty",
                        "--color",
                        "never",
                        "--test-threads",
                        &thread_count,
                    ])
                    .args(&group.names);
                if group.is_clock_sensitive() {
                    // Capture successful slow SQL phases for each exact group.
                    cmd.arg("--show-output");
                }
                cmd.env(
                    "OKX_NATIVE_ACCEPTANCE_RUN_ID",
                    report["run_id"].as_str().unwrap(),
                );
                cmd.env("OKX_NATIVE_ACCEPTANCE_WORKLOAD_DIR", measurements.path());
                let stage_started = Instant::now();
                let guard_secs = if group.is_clock_sensitive() {
                    CLOCK_SENSITIVE_GUARD_SECS
                } else {
                    LIBTEST_GUARD_SECS
                };
                // Both clock groups share the previous single watchdog.
                let guard = if group.is_clock_sensitive() {
                    Duration::from_secs(guard_secs)
                        .saturating_sub(clock_started.get_or_insert_with(Instant::now).elapsed())
                } else {
                    Duration::from_secs(guard_secs)
                };
                if guard.is_zero() {
                    return Err("CLOCK_SENSITIVE_SHARED_WATCHDOG_EXPIRED");
                }
                let out = command(cmd, guard).await;
                report["stages"].as_array_mut().unwrap().push(json!({
                    "stage":"libtest", "package":package, "group":group.label,
                    "test_threads":group.threads,"witness_count":group.names.len(),
                    "watchdog_seconds":guard_secs,
                    "remaining_watchdog_ms":guard.as_millis(),
                    "wall_ms":stage_started.elapsed().as_millis(),
                    "success":out.as_ref().is_ok_and(|o|o.success),
                    "direct_process_resources":out.as_ref().ok().map(|o|&o.resources)
                }));
                match &out {
                    Ok(out) if !out.success => failure(
                        report,
                        "libtest",
                        Some(package),
                        out.failure.unwrap_or("LIBTEST_PROCESS_FAILED"),
                        Some(out),
                    ),
                    Err(code) => failure(report, "libtest", Some(package), code, None),
                    _ => {}
                }
                if let Ok(output) = &out
                    && !output.success
                {
                    reporting::record_failures(report, package, &output.stdout, &group.names);
                    reporting::record_group_failure_evidence(
                        report,
                        package,
                        group.label,
                        &output.stdout,
                        &output.stderr,
                        &group.names,
                    );
                    if group.is_clock_sensitive() {
                        report["failed_group_evidence"]["completed_phase_receipts"] =
                            json!(phase_timing::observe_failed_group(
                                measurements.path(),
                                report["run_id"].as_str().unwrap(),
                            ));
                    }
                }
                if snapshot(repo).await? != *baseline {
                    return Err("GIT_TREE_CHANGED");
                }
                let out = out?;
                if !out.success {
                    return Err(out.failure.unwrap_or("LIBTEST_PROCESS_FAILED"));
                }
                let verified = if group.is_clock_sensitive() {
                    verify_captured_success_output(&out.stdout, &group.names).map(
                        |(verified, captured)| {
                            reporting::record_clock_sql_observations(
                                report,
                                group.label,
                                group.threads,
                                captured,
                                &verified,
                            );
                            verified
                        },
                    )
                } else {
                    verify_output(&out.stdout, &group.names)
                }
                .inspect_err(|code| {
                    failure(
                        report,
                        "libtest_output_verification",
                        Some(package),
                        code,
                        Some(&out),
                    );
                })?;
                if group.label == "clock_owner_pair" {
                    // Both clock groups have now passed their exact libtest
                    // proof. Collect all eight original diagnostic receipts;
                    // they never replace functional or resource witnesses.
                    let phases = phase_timing::collect(
                        measurements.path(),
                        report["run_id"].as_str().unwrap(),
                    )
                    .inspect_err(|code| {
                        failure(
                            report,
                            "clock_sensitive_phase_timing",
                            Some(package),
                            code,
                            Some(&out),
                        );
                    })?;
                    report["clock_sensitive_phase_timings"] = json!(phases);
                }
                for name in verified {
                    observed.insert((package.to_owned(), name));
                }
                reporting::record_verified(report, &observed);
            }
        }
        if wanted.contains(&(
            "repository".into(),
            repository_guards::TRANSPORT_WITNESS.into(),
        )) {
            if snapshot(repo).await? != *baseline {
                return Err("GIT_TREE_CHANGED");
            }
            repository_guards::run_transport(repo, report).await?;
            if snapshot(repo).await? != *baseline {
                return Err("GIT_TREE_CHANGED");
            }
            observed.insert((
                "repository".into(),
                repository_guards::TRANSPORT_WITNESS.into(),
            ));
        }
        let core: Witnesses = wanted
            .iter()
            .filter(|(_, n)| n != budgets::WITNESS)
            .cloned()
            .collect();
        if observed != core {
            return Err("SELECTED_WITNESS_MISSING");
        }
        Ok(())
    }
    .await;
    let workload = if execution.is_ok() {
        measurements.finish(report["run_id"].as_str().unwrap())
    } else {
        Err("FUNCTIONAL_WITNESS_FAILED")
    };
    report["runtime_setup_to_teardown_ms"] = json!(runtime_start.elapsed().as_millis());
    // Preserve successful repository guards too when a later external stage fails.
    reporting::record_verified(report, &observed);
    execution?;
    report["owner_workload"] = workload?;
    if budgets::verify(report, &observed)? {
        observed.insert(("repository".into(), budgets::WITNESS.into()));
    } else if enforce_resources {
        return Err("FULL_RESOURCE_COUNTERS_UNAVAILABLE");
    }
    report["observed_witnesses"] = json!(
        observed
            .iter()
            .map(|(p, n)| json!({"package":p,"test":n,"status":"ok"}))
            .collect::<Vec<_>>()
    );
    Ok(observed)
}

/// Sample count changes repetition only. The default retains every full
/// acceptance requirement for each run, including direct resource counters.
fn run_options(args: &[String]) -> Option<(&'static str, usize)> {
    let (mode, rest) = match args {
        [arg] if arg == "--list" => return Some(("list", 1)),
        [arg, rest @ ..] if arg == "--known" => ("known", rest),
        _ => ("full", args),
    };
    let samples = match rest {
        [] => 1,
        [flag, count] if flag == "--samples" => count
            .parse::<usize>()
            .ok()
            .filter(|n| (2..=100).contains(n))?,
        _ => return None,
    };
    Some((mode, samples))
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((mode, samples)) = run_options(&args) else {
        eprintln!("ARGUMENTS_INVALID");
        std::process::exit(1);
    };
    if mode == "list" {
        println!("{}", json!({"contracts":manifest_json()}));
        return;
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let mut nonce = [0_u8; 16];
    if getrandom::fill(&mut nonce).is_err() {
        eprintln!("RUN_ID_UNAVAILABLE");
        std::process::exit(1);
    }
    let run_id: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let mut report = json!({"schema":"okx.native-finance-acceptance/v1", "run_id":run_id,"mode":mode,
        "head":null,"tree":null,"git_clean":false,"build_ms":null,"runtime_setup_to_teardown_ms":null,
        "observed_witnesses":[],"repository_guards":[],"stages":[],"clock_sensitive_phase_timings":[],"contracts":[],"overall":"FAIL","timeout_guards_seconds":{"build":1800,"per_libtest_group":LIBTEST_GUARD_SECS,"clock_sensitive_group":CLOCK_SENSITIVE_GUARD_SECS},"test_threads":FINANCIAL_WITNESS_TEST_THREADS,"clock_sensitive_test_threads":CLOCK_SENSITIVE_TEST_THREADS,"clock_owner_pair_test_threads":CLOCK_OWNER_PAIR_TEST_THREADS,
        "test_schedule":format!("repository_then_execution_{FINANCIAL_WITNESS_TEST_THREADS}_then_owner_workload_1_then_engine_{FINANCIAL_WITNESS_TEST_THREADS}_then_clock_sensitive_{CLOCK_SENSITIVE_TEST_THREADS}_then_clock_owner_pair_{CLOCK_OWNER_PAIR_TEST_THREADS}")});
    report["requested_samples"] = json!(samples);
    let result: Result<Witnesses> = async {
        collector_sources_match(repo)?;
        report["collector_source_binding"] = json!("VERIFIED");
        let baseline = snapshot(repo).await?;
        report["head"] = json!(baseline.0);
        report["tree"] = json!(baseline.1);
        report["git_clean"] = json!(baseline.2);
        let mut compiler=Command::new("rustc");
        compiler.arg("--version");
        let compiler=command(compiler,Duration::from_secs(30)).await?;
        if !compiler.success { return Err("TOOLCHAIN_IDENTITY_UNAVAILABLE"); }
        report["environment"]=json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
            "logical_processors":std::thread::available_parallelism().ok().map(|n|n.get()),
            "processor_identifier":std::env::var("PROCESSOR_IDENTIFIER").ok(),
            "toolchain":String::from_utf8_lossy(&compiler.stdout).trim(),
            "profile":"Cargo test debug","test_threads":FINANCIAL_WITNESS_TEST_THREADS,
            "clock_sensitive_test_threads":CLOCK_SENSITIVE_TEST_THREADS,
            "clock_owner_pair_test_threads":CLOCK_OWNER_PAIR_TEST_THREADS});
        let wanted = selected()?;
        if mode == "full" && incomplete() {
            report["overall"] = json!("BLOCKED");
            return Ok(Witnesses::new());
        }
        let mut observed = Witnesses::new();
        let mut measurements = Vec::new();
        let root_run_id = report["run_id"].as_str().unwrap().to_owned();
        for sample in 0..samples {
            report["run_id"] = json!(format!("{root_run_id}_{sample}"));
            report["stages"] = json!([]);
            report["dependency_fetch_ms"] = Value::Null;
            report["build_ms"] = Value::Null;
            report["runtime_setup_to_teardown_ms"] = Value::Null;
            report["clock_sensitive_phase_timings"] = json!([]);
            report["clock_sensitive_sql_observations"] = Value::Null;
            report["observed_witnesses"] = json!([]);
            report["failed_witnesses"] = json!([]);
            report["failure"] = Value::Null;
            report["repository_guards"] = json!([]);
            report["resource_budgets"] = Value::Null;
            report["owner_workload"] = Value::Null;
            observed = execute(repo, &baseline, &wanted, &mut report, mode=="full").await?;
            measurements.push(json!({"sample":sample,"run_id":report["run_id"],
                "head":baseline.0,"tree":baseline.1,"build_ms":report["build_ms"],
                "runtime_setup_to_teardown_ms":report["runtime_setup_to_teardown_ms"],
                "stages":report["stages"],"clock_sensitive_phase_timings":report["clock_sensitive_phase_timings"],
                "owner_workload":report["owner_workload"],
                "clock_sensitive_sql_observations":report["clock_sensitive_sql_observations"],
                "resource_budgets":report["resource_budgets"],"executed_witnesses":observed.len()}));
            report["samples"] = json!(measurements);
        }
        // The fixed baseline also has to survive the final teardown.
        if snapshot(repo).await? != baseline {
            return Err("GIT_TREE_CHANGED");
        }
        let times: Vec<u64> = measurements
            .iter()
            .map(|m| m["runtime_setup_to_teardown_ms"].as_u64().unwrap())
            .collect();
        report["timing_distribution"] = timing_distribution(times);
        report["overall"] = json!(if mode == "full" {
            "FULL_PASS"
        } else {
            "PARTIAL"
        });
        Ok(observed)
    }
    .await;
    let mut contracts = reporting::contracts(&report);
    contracts.extend(
        absent_umbrellas()
            .into_iter()
            .map(|id| json!({"id":id,"status":"MISSING","missing":"RB_ID_NOT_IN_MANIFEST"})),
    );
    report["contracts"] = json!(contracts);
    if let Err(code) = result {
        report["error"] = json!(code);
        eprintln!("{code}");
    }
    // The full JSON evidence remains the canonical report. These bounded,
    // manifest-matched diagnostics are safe to show directly in CI logs when
    // a libtest child fails; never print captured stdout/stderr verbatim.
    for line in reporting::diagnostic_lines(&report) {
        eprintln!("{line}");
    }
    println!("{report}");
    if report["overall"] == "BLOCKED" {
        std::process::exit(2);
    }
    if report["overall"] == "FAIL" {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    #[test]
    fn repeat_count_never_relaxes_full_acceptance() {
        let options = |args: &str| {
            run_options(
                &args
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(options(""), Some(("full", 1)));
        assert_eq!(options("--samples 3"), Some(("full", 3)));
        assert_eq!(options("--known --samples 3"), Some(("known", 3)));
        assert_eq!(options("--known"), Some(("known", 1)));
        assert_eq!(options("--list"), Some(("list", 1)));
        for bad in [
            "--samples 0",
            "--samples 1",
            "--samples 101",
            "--samples",
            "--list --samples 3",
            "--samples 3 --known",
            "--known --known",
        ] {
            assert_eq!(options(bad), None);
        }
    }

    #[test]
    fn snapshot_revision_pair_requires_two_exact_object_ids() {
        let head = "a".repeat(40);
        let tree = "b".repeat(40);
        assert_eq!(
            parse_snapshot_revisions(&format!("{head}\n{tree}")).unwrap(),
            (head.clone(), tree.clone())
        );
        assert_eq!(
            parse_snapshot_revisions(&format!("{head}\r\n{tree}\r\n")).unwrap(),
            (head.clone(), tree.clone())
        );
        for malformed in [
            head.clone(),
            format!("{head}\n"),
            format!("{head}\n{tree}\nextra"),
            format!("{head}\n{}", "c".repeat(64)),
            format!("{head}\n{}", "g".repeat(40)),
        ] {
            assert_eq!(
                parse_snapshot_revisions(&malformed),
                Err("GIT_OUTPUT_INVALID")
            );
        }
    }

    #[test]
    fn timing_requires_samples_and_uses_nearest_rank() {
        assert!(timing_distribution(vec![])["max_ms"].is_null());
        assert!(timing_distribution(vec![42])["p95_ms"].is_null());
        assert!(timing_distribution(vec![42])["p50_ms"].is_null());
        assert_eq!(timing_distribution(vec![3, 1, 2])["p50_ms"], 2);
        let r = timing_distribution((1..=20).rev().collect());
        assert_eq!(r["p50_ms"], 10);
        assert_eq!(r["p95_ms"], 19);
        assert_eq!(r["max_ms"], 20);
    }
    #[test]
    fn bounded_owner_workload_partition_is_exact_and_mandatory() {
        let package = manifest::BOUNDED_WORKLOAD.package;
        let workload = manifest::BOUNDED_WORKLOAD.test;
        let names: BTreeSet<String> = selected()
            .unwrap()
            .into_iter()
            .filter(|(p, _)| p == package)
            .map(|(_, name)| name)
            .collect();
        let groups = libtest_groups(package, &names).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!((groups[0].label, groups[0].threads), ("parallel", 4));
        assert_eq!((groups[1].label, groups[1].threads), ("owner_workload", 1));
        assert_eq!(groups[1].names, BTreeSet::from([workload.to_owned()]));
        assert!(groups[0].names.is_disjoint(&groups[1].names));
        assert_eq!(
            groups[0]
                .names
                .union(&groups[1].names)
                .cloned()
                .collect::<BTreeSet<_>>(),
            names
        );
        let mut missing = names;
        assert!(missing.remove(workload));
        assert!(matches!(
            libtest_groups(package, &missing),
            Err("BOUNDED_WORKLOAD_WITNESS_MISSING")
        ));
    }
    #[test]
    fn clock_sensitive_partition_is_exact_and_never_drops_a_witness() {
        assert_eq!(FINANCIAL_WITNESS_TEST_THREADS, 4);
        assert_eq!(CLOCK_SENSITIVE_TEST_THREADS, 3);
        assert_eq!(CLOCK_OWNER_PAIR_TEST_THREADS, 2);
        let mut names: BTreeSet<String> = CLOCK_SENSITIVE_AGENT_WITNESSES
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        assert_eq!(names.len(), CLOCK_SENSITIVE_AGENT_WITNESSES.len());
        names.insert("another-financial-witness".into());
        let groups = libtest_groups("okx-trading-engine", &names).unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!((groups[0].label, groups[0].threads), ("parallel", 4));
        assert_eq!(
            (groups[1].label, groups[1].threads),
            ("clock_sensitive", CLOCK_SENSITIVE_TEST_THREADS)
        );
        assert_eq!(
            (groups[2].label, groups[2].threads),
            ("clock_owner_pair", CLOCK_OWNER_PAIR_TEST_THREADS)
        );
        let mut partition = BTreeSet::new();
        for group in &groups {
            for name in &group.names {
                assert!(partition.insert(name.clone()), "duplicate: {name}");
            }
        }
        assert_eq!(partition, names);
        // Every individual missing protected clock witness fails closed;
        // neither a partial group nor a duplicate can be accepted as full.
        for omitted in CLOCK_SENSITIVE_AGENT_WITNESSES {
            let mut missing = names.clone();
            assert!(missing.remove(omitted));
            assert!(matches!(
                libtest_groups("okx-trading-engine", &missing),
                Err("CLOCK_SENSITIVE_WITNESS_MISSING")
            ));
        }
        let agent_names: BTreeSet<String> = selected()
            .unwrap()
            .into_iter()
            .filter(|(package, _)| package == "okx-trading-engine")
            .map(|(_, name)| name)
            .collect();
        let actual = libtest_groups("okx-trading-engine", &agent_names).unwrap();
        let mut partition = BTreeSet::new();
        for group in &actual {
            for name in &group.names {
                assert!(partition.insert(name.clone()), "duplicate: {name}");
            }
        }
        assert_eq!(partition, agent_names);
        assert_eq!(
            actual[1].names.len() + actual[2].names.len(),
            CLOCK_SENSITIVE_AGENT_WITNESSES.len()
        );
        for name in CLOCK_SENSITIVE_AGENT_WITNESSES {
            assert_eq!(actual[2].names.contains(name), contended_owner_family(name));
            assert_ne!(
                actual[1].names.contains(name),
                actual[2].names.contains(name)
            );
            assert!(!actual[0].names.contains(name));
        }
        // The Add fixture uses a real signed exchange-clock GET and an exact
        // transcript. It remains mandatory within the bounded clock group.
        let public_add = "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_add_preserves_original_lot_and_protects_increment";
        assert!(!actual[0].names.contains(public_add));
        assert!(actual[1].names.contains(public_add));
        // The observed repeat failure stays isolated; the three passing
        // directions remain mandatory in the primary clock-sensitive group.
        let multi_origin: Vec<_> = CLOCK_SENSITIVE_AGENT_WITNESSES
            .iter()
            .copied()
            .filter(|name| {
                name.split("::").nth(2) == Some("native_add")
                    && name.ends_with("_reduce_across_two_original_orders")
            })
            .collect();
        assert_eq!(multi_origin.len(), 4);
        let repeated_failure = "accounts::native_trade_contracts::native_add::risk_book_contract_native_public_reduce_across_two_original_orders";
        for name in multi_origin {
            assert_eq!(actual[2].names.contains(name), name == repeated_failure);
            assert_eq!(actual[1].names.contains(name), name != repeated_failure);
            assert!(!actual[0].names.contains(name));
        }
        let public_b = "accounts::native_trade_contracts::native_public_cohort::risk_book_contract_native_public_b_uses_remaining_budget_after_a_settlement";
        assert!(!actual[0].names.contains(public_b));
        assert!(actual[2].names.contains(public_b));
        let post_held = "accounts::native_trade_contracts::native_stale_diagnostic::risk_book_contract_native_stale_post_held_tariff_diagnostic_is_exact_and_read_only";
        assert!(!actual[0].names.contains(post_held));
        assert!(actual[1].names.contains(post_held));
        let opening = "accounts::native_trade_contracts::risk_book_contract_native_maintenance_installs_original_opening_before_market_admission";
        assert!(!actual[0].names.contains(opening));
        assert!(actual[1].names.contains(opening));
        // The reviewed manifest owns the exact roster. Its partition is
        // checked by set equality above, not a second fixed parallel count.
        // No other package may silently acquire a relaxed schedule.
        for package in ["okx-ipc-contracts", "okx-market-runtime"] {
            let original = BTreeSet::from(["mandatory-witness".to_owned()]);
            let groups = libtest_groups(package, &original).unwrap();
            assert_eq!(groups.len(), 1);
            assert_eq!((groups[0].label, groups[0].threads), ("all", 4));
            assert_eq!(groups[0].names, original);
        }
    }
}
