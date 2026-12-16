//! Failure reporting only: observations here can never grant full acceptance.
use super::{CONTRACTS, Witnesses};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt::Write as _};

pub(super) fn record_verified(report: &mut Value, verified: &Witnesses) {
    report["observed_witnesses"] = json!(
        verified
            .iter()
            .map(|(package, test)| json!({"package":package,"test":test,"status":"ok"}))
            .collect::<Vec<_>>()
    );
}

pub(super) fn record_failures(
    report: &mut Value,
    package: &str,
    bytes: &[u8],
    expected: &BTreeSet<String>,
) {
    let rows = report
        .as_object_mut()
        .unwrap()
        .entry("failed_witnesses")
        .or_insert_with(|| json!([]));
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let failed: BTreeSet<_> = text
        .lines()
        .filter_map(|line| {
            let (name, status) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
            (status == "FAILED" && expected.contains(name)).then_some(name)
        })
        .collect();
    for test in failed {
        let cause = failure_cause(text, test);
        let mut row = json!({"package":package,"test":test,
            "cause_code":cause,
            "quality":"OBSERVED_LIBTEST_FAILURE_NOT_SUCCESS_EVIDENCE"});
        if let Some(section) = witness_section(text, test) {
            if let Some(phase) = teardown_owner_phase(section) {
                row["teardown_owner_phase"] = json!(phase);
            }
            let queue = queue_evidence(section);
            if !queue.is_empty() {
                row["sql_queue_events"] = json!(queue);
            }
            let phases = write_phase_evidence(section);
            if !phases.is_empty() {
                row["sql_write_phases"] = json!(phases);
            }
        }
        if let Some((file, line, column)) = panic_site(text, test) {
            row["panic_site"] = json!({"file":file,"line":line,"column":column});
            if file == "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs" {
                if let Some(reason) = opening_failure_reason(text, test) {
                    row["opening_reason"] = json!(reason);
                }
                if let Some((phase, reason)) = capture_failure(text, test) {
                    row["capture_phase"] = json!(phase);
                    row["capture_reason"] = json!(reason);
                    if reason == "FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT"
                        && let Some((bill_at_ms, snapshot_cutoff_ms)) =
                            source_order_failure(text, test)
                    {
                        row["source_order"] = json!({
                            "bill_at_ms": bill_at_ms,
                            "snapshot_cutoff_ms": snapshot_cutoff_ms,
                        });
                    }
                }
            }
            if matches!(
                file,
                "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs"
                    | "crates/okx-trading-engine/src/accounts_native_add_contract_tests.rs"
                    | "crates/okx-trading-engine/src/accounts_native_public_cohort_contract_tests.rs"
                    | "crates/okx-trading-engine/src/accounts_native_public_fairness_contract_tests.rs"
                    | "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs"
                    | "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs"
                    | "crates/okx-trading-engine/src/accounts_native_changed_source_contract_tests.rs"
            ) && let Some(reason) = lifecycle_failure_reason(text, test)
            {
                row["lifecycle_reason"] = json!(reason);
            }
        }
        rows.as_array_mut().unwrap().push(row);
    }
}

// Recognize only static owner locations audited against the Rust source.
// The async closure spelling is emitted by the current native compiler.
// Unknown names and payloads are omitted, not published as arbitrary text.
fn queue_operation(value: &str) -> Option<&'static str> {
    // Exact command and typed owner operation names.
    const WRITES: &[&str] = &[
        "write.BindEntryEvidence",
        "write.RejectUnsent",
        "write.BindEntrySettlement",
        "write.ReserveAndClaimLocalReduction",
        "write.OperationReceipt",
        "refresh_campaign_cohort_readiness",
        "seal_captured_campaign_baseline",
        "write.ReserveNative",
        "write.ReserveCashSpot",
        "write.InstallReportedOpening",
        "write.AssignBoundCapital",
        "write.AssignCapital",
        "write.CommitStrategyNav",
        "write.ProjectAccountNav",
        "write.ProjectCompleteCaptureNav",
        "write.ProjectEmptyCaptureNav",
        "write.ProjectPendingFills",
        "write.AttributePendingFunding",
        "write.RecordFuturesEventPrice",
        "write.ReconcileFuturesActive",
        "write.ReconcileFuturesDelivery",
        "write.IngestCapturedBills",
        "write.IngestCapturedFills",
        "write.IngestCapturedHistory",
        "write.IngestSourcePageUsd",
        "write.IngestSourcePage",
        "write.RecordSourceBills",
        "write.RecordSourceFills",
        "write.Prepare",
        "write.PrepareCashSpot",
        "write.PrepareCashSpotSale",
        "write.ApplyPolicy",
        "write.InstallEntryOpening",
        "write.Reserve",
        "write.BeginPost",
        "write.SettleEntry",
        "write.SettleBoundEntry",
        "write.ReleaseBoundUnsent",
        "write.ResolveTerminal",
        "write.ReleaseUnsent",
        "write.RecoverPosting",
        "write.RecoverInstallation",
        "write.RecordOutcome",
    ];
    if let Some(name) = WRITES.iter().copied().find(|name| *name == value) {
        return Some(name);
    }
    let path = value.strip_prefix("okx_trade_execution::account_worker::unified::")?;
    let (module, method) = path.split_once(
        "::<impl okx_trade_execution::account_worker::unified::UnifiedFinanceHandle>::",
    )?;
    let method = method
        .strip_suffix("::{{closure}}::{{closure}}")
        .or_else(|| method.strip_suffix("::{{closure}}"))?;
    match (module, method) {
        ("admission_lifecycle", "planning_strategy") => Some("planning_strategy"),
        ("readback", "source_generation_base_until") => Some("source_generation_base"),
        ("owner", "inspect_reservation_until") => Some("inspect_reservation"),
        ("authority_reads", "configured_campaign") => Some("configured_campaign"),
        ("authority_reads", "account_policy") => Some("account_policy"),
        ("campaign_initialization", "apply_campaign_policy") => Some("apply_campaign_policy"),
        ("native_admission", "reserve_reported") => Some("reserve_reported"),
        ("native_admission", "begin_post_reported") => Some("begin_post_reported"),
        ("owner", "apply_financial_write_before") => Some("apply_financial_write_before"),
        ("readback", "source_capture_state") => Some("source_capture_state"),
        ("readback", "source_cursor") => Some("source_cursor"),
        ("readback", "capital_state") => Some("capital_state"),
        ("census_reads", "census_snapshot") => Some("census_snapshot"),
        ("campaign_readiness", "verify_campaign_cohort_readiness") => {
            Some("verify_campaign_cohort_readiness")
        }
        ("campaign_readiness", "refresh_campaign_entry_readiness") => {
            Some("refresh_campaign_entry_readiness")
        }
        ("campaign_readiness", "refresh_campaign_cohort_readiness") => {
            Some("refresh_campaign_cohort_readiness")
        }
        ("campaign_readiness", "seal_captured_campaign_baseline") => {
            Some("seal_captured_campaign_baseline")
        }
        ("source_stops", "resolve_source_stop") => Some("resolve_source_stop"),
        _ => None,
    }
}

fn queue_ms(field: &str, prefix: &str) -> Option<u64> {
    let value = field.strip_prefix(prefix)?;
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok().filter(|ms| *ms <= 3_600_000)
}

fn queue_event(line: &str) -> Option<Value> {
    let (operation, rest) = line
        .strip_prefix("OKX_FINANCE_QUEUE_V1 operation=")?
        .split_once(" phase=")?;
    let operation = queue_operation(operation)?;
    let mut fields = rest.split(' ');
    let row = match fields.next()? {
        "BEFORE_ENQUEUE" => {
            if fields.next()? != "outcome=UNIFIED_FINANCE_QUEUE_DEADLINE" {
                return None;
            }
            json!({"operation":operation,"phase":"BEFORE_ENQUEUE",
                "outcome":"UNIFIED_FINANCE_QUEUE_DEADLINE"})
        }
        "WAIT_EXPIRED" => {
            if fields.next()? != "outcome=UNIFIED_FINANCE_QUEUE_DEADLINE" {
                return None;
            }
            let wait = queue_ms(fields.next()?, "queue_ms=")?;
            json!({"operation":operation,"phase":"WAIT_EXPIRED",
                "outcome":"UNIFIED_FINANCE_QUEUE_DEADLINE","queue_ms":wait})
        }
        "DEQUEUED" => {
            if fields.next()? != "outcome=UNIFIED_FINANCE_QUEUE_DEADLINE" {
                return None;
            }
            let wait = queue_ms(fields.next()?, "queue_ms=")?;
            let previous = queue_ms(fields.next()?, "previous_owner_ms=")?;
            let max = queue_ms(fields.next()?, "max_owner_ms=")?;
            if previous > max {
                return None;
            }
            json!({"operation":operation,"phase":"DEQUEUED",
                "outcome":"UNIFIED_FINANCE_QUEUE_DEADLINE","queue_ms":wait,
                "previous_owner_ms":previous,"max_owner_ms":max})
        }
        "COMPLETED" => {
            let wait = queue_ms(fields.next()?, "queue_ms=")?;
            let owner = queue_ms(fields.next()?, "owner_ms=")?;
            let success = match fields.next()? {
                "success=true" => true,
                "success=false" => false,
                _ => return None,
            };
            json!({"operation":operation,"phase":"COMPLETED",
                "queue_ms":wait,"owner_ms":owner,"success":success})
        }
        _ => return None,
    };
    fields.next().is_none().then_some(row)
}

// Preserve the last bounded set of original events in this failed witness.
// A recorded queue wait is evidence, not proof of which prior job caused it.
fn queue_evidence(section: &str) -> Vec<Value> {
    const MAX_EVENTS: usize = 16;
    let mut events = std::collections::VecDeque::with_capacity(MAX_EVENTS);
    for event in section.lines().filter_map(queue_event) {
        if events.len() == MAX_EVENTS {
            events.pop_front();
        }
        events.push_back(event);
    }
    events.into_iter().collect()
}

// Keep legacy observations readable. V2 distinguishes an absent COMMIT
// from a sub-microsecond one and never accepts SQL text or account values.
fn write_phase_v2(line: &str) -> Option<Value> {
    let mut fields = line.split(' ');
    let name = fields.next()?;
    if !name.starts_with("write.")
        && !matches!(
            name,
            "refresh_campaign_cohort_readiness" | "seal_captured_campaign_baseline"
        )
    {
        return None;
    }
    let operation = queue_operation(name)?;
    let number = |field: &str, prefix: &str| {
        let digits = field.strip_prefix(prefix)?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u64>().ok().filter(|v| *v <= 3_600_000_000)
    };
    let queue = number(fields.next()?, "queue_us=")?;
    let begin = number(fields.next()?, "begin_us=")?;
    let permission = number(fields.next()?, "permission_us=")?;
    let apply = number(fields.next()?, "apply_us=")?;
    let commit = match fields.next()? {
        "commit_us=none" => None,
        field => Some(number(field, "commit_us=")?),
    };
    let failure = match fields.next()?.strip_prefix("failed_at=")? {
        "none" => None,
        stage @ ("begin" | "permission") if commit.is_none() => Some(stage),
        "apply" => Some("apply"), // includes a committed domain refusal
        "commit" if commit.is_some() => Some("commit"),
        _ => return None,
    };
    let code = number(fields.next()?, "sqlite_code=")?;
    let pid = number(fields.next()?, "pid=")?;
    let stamp = fields.next()?.strip_prefix("observed_unix_us=")?;
    if pid == 0 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let observed = stamp.parse::<u64>().ok()?;
    if code > 65535 || (code != 0 && failure.is_none()) {
        return None;
    }
    let frontier = |field: &str, prefix: &str| {
        let value = field.strip_prefix(prefix)?;
        if value == "none" {
            return Some(Value::Null);
        }
        let (log, done) = value.split_once(':')?;
        let log = number(log, "")?;
        let done = number(done, "")?;
        (done <= log).then(|| json!({"log_frames":log,"checkpointed_frames":done}))
    };
    let mut commit_interval = None;
    let wal = if let Some(first) = fields.next() {
        let before = frontier(first, "wal_before=")?;
        let after = frontier(fields.next()?, "wal_after=")?;
        let probe_us = number(fields.next()?, "wal_probe_us=")?;
        if let Some(field) = fields.next() {
            let value = field.strip_prefix("commit_interval_us=")?;
            if value == "none" {
                if commit.is_some() {
                    return None;
                }
            } else {
                let (start, end) = value.split_once(':')?;
                let monotonic = |digits: &str| {
                    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    digits.parse::<u64>().ok()
                };
                let start = monotonic(start)?;
                let end = monotonic(end)?;
                let elapsed = end.checked_sub(start)?;
                // Independent microsecond rounding can differ by one.
                if elapsed.abs_diff(commit?) > 1 {
                    return None;
                }
                commit_interval = Some(json!({"start_us":start,"end_us":end}));
            }
        }
        if fields.next().is_some()
            || ((commit.is_none() || failure == Some("commit")) && !after.is_null())
        {
            return None;
        }
        Some(json!({"before":before,"after":after,"probe_us":probe_us}))
    } else {
        None
    };
    let mut event = json!({
        "operation":operation, "queue_us":queue, "begin_us":begin, "permission_us":permission,
        "apply_us":apply, "commit_us":commit, "commit_ms":commit.map(|v| v/1000),
        "failed_at":failure, "sqlite_code":(code!=0).then_some(code),
        "pid":pid, "observed_unix_us":(observed!=0).then_some(observed),
        "success":commit.map(|_|failure!=Some("commit"))
    });
    if let Some(wal) = wal {
        event["wal"] = wal;
    }
    if let Some(interval) = commit_interval {
        event["commit_interval_us"] = interval;
    }
    Some(event)
}

fn write_phase_event(line: &str) -> Option<Value> {
    if let Some(fields) = line.strip_prefix("OKX_FINANCE_WRITE_PHASE_V2 operation=") {
        return write_phase_v2(fields);
    }
    let mut fields = line
        .strip_prefix("OKX_FINANCE_WRITE_PHASE_V1 operation=")?
        .split(' ');
    let operation = match fields.next()? {
        "refresh_campaign_entry_readiness" => "refresh_campaign_entry_readiness",
        "refresh_campaign_cohort_readiness" => "refresh_campaign_cohort_readiness",
        "seal_captured_campaign_baseline" => "seal_captured_campaign_baseline",
        name if name.starts_with("write.") => queue_operation(name)?,
        _ => return None,
    };
    let begin = queue_ms(fields.next()?, "begin_ms=")?;
    let permission = queue_ms(fields.next()?, "permission_ms=")?;
    let apply = queue_ms(fields.next()?, "apply_ms=")?;
    let commit = queue_ms(fields.next()?, "commit_ms=")?;
    let success = match fields.next()? {
        "success=true" => true,
        "success=false" => false,
        _ => return None,
    };
    fields.next().is_none().then_some(json!({
        "operation":operation,"begin_ms":begin,"permission_ms":permission,
        "apply_ms":apply,"commit_ms":commit,"success":success
    }))
}

fn write_phase_evidence(section: &str) -> Vec<Value> {
    const MAX_EVENTS: usize = 16;
    let mut events = std::collections::VecDeque::with_capacity(MAX_EVENTS);
    for event in section.lines().filter_map(write_phase_event) {
        if events.len() == MAX_EVENTS {
            events.pop_front();
        }
        events.push_back(event);
    }
    events.into_iter().collect()
}

// Payload-free counters from an already drained fixture. A missing record
// is not zero; several fixtures in one witness may contribute separate rows.
fn fixture_totals(line: &str) -> Option<Value> {
    let mut fields = line
        .strip_prefix("OKX_FINANCE_FIXTURE_TOTALS_V2 ")?
        .split(' ');
    let mut totals = serde_json::Map::new();
    for key in [
        "rate_wait_us",
        "rate_wait_count",
        "rate_late_wakeups",
        "algo_pending_wait_us",
        "algo_pending_wait_count",
        "sql_jobs",
        "commits",
        "commit_errors",
        "commit_us",
        "apply_us",
        "queue_us",
    ] {
        let (name, value) = fields.next()?.split_once('=')?;
        if name != key || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        totals.insert(key.into(), json!(value.parse::<u64>().ok()?));
    }
    if fields.next().is_some()
        || totals.get("algo_pending_wait_us")?.as_u64()? > totals.get("rate_wait_us")?.as_u64()?
        || totals.get("algo_pending_wait_count")?.as_u64()?
            > totals.get("rate_wait_count")?.as_u64()?
        || totals.get("rate_late_wakeups")?.as_u64()? > totals.get("rate_wait_count")?.as_u64()?
    {
        return None;
    }
    Some(Value::Object(totals))
}

/// Only called with the exact successfully verified capture section.
/// Counts and maxima cover all recognized slow events, while the original
/// last-16 records bound the size of the public evidence for each witness.
pub(super) fn successful_sql_observations(captured: &str, verified: &BTreeSet<String>) -> Value {
    let mut rows = Vec::new();
    let mut fixture_rows = Vec::new();
    for test in verified {
        let heading = format!("---- {test} stdout ----");
        let section = captured
            .lines()
            .skip_while(|line| *line != heading)
            .skip(1)
            .take_while(|line| !line.starts_with("---- "));
        let queue: Vec<_> = section.clone().filter_map(queue_event).collect();
        let totals: Vec<_> = section.clone().filter_map(fixture_totals).collect();
        if !totals.is_empty() {
            fixture_rows.push(json!({
                "test":test,
                "fixture_count":totals.len(),
                "fixtures":&totals[totals.len().saturating_sub(16)..]
            }));
        }
        let phases: Vec<_> = section.filter_map(write_phase_event).collect();
        if queue.is_empty() && phases.is_empty() {
            continue;
        }
        let max_field = |events: &[Value], field: &str| {
            events.iter().filter_map(|row| row[field].as_u64()).max()
        };
        rows.push(json!({
            "test":test,
            "queue_event_count":queue.len(),
            "write_phase_event_count":phases.len(),
            "max_queue_ms":max_field(&queue,"queue_ms"),
            "max_owner_ms":max_field(&queue,"owner_ms"),
            "max_commit_ms":max_field(&phases,"commit_ms"),
            "max_commit_us":max_field(&phases,"commit_us"),
            "sql_queue_events":&queue[queue.len().saturating_sub(16)..],
            "sql_write_phases":&phases[phases.len().saturating_sub(16)..]
        }));
    }
    json!({
        "quality":"VERIFIED_LIBTEST_SUCCESS_SLOW_EVENT_OBSERVATIONS_ONLY",
        "slow_event_threshold_ms":250,
        "verified_witness_count":verified.len(),
        "witnesses_with_recognized_events":rows,
        "fixture_totals":fixture_rows
    })
}

/// Keep the same aggregate evidence shape and separately identify each
/// verified execution group; all event rows belong to disjoint witnesses.
pub(super) fn record_clock_sql_observations(
    report: &mut Value,
    group: &str,
    threads: u64,
    captured: &str,
    verified: &BTreeSet<String>,
) {
    let mut observation = successful_sql_observations(captured, verified);
    let aggregate = &mut report["clock_sensitive_sql_observations"];
    if aggregate.is_null() {
        *aggregate = json!({
            "quality":observation["quality"],
            "slow_event_threshold_ms":observation["slow_event_threshold_ms"],
            "verified_witness_count":0,
            "witnesses_with_recognized_events":[],
            "fixture_totals":[],
            "groups":[]
        });
    }
    let count = aggregate["verified_witness_count"].as_u64().unwrap();
    aggregate["verified_witness_count"] = json!(count + verified.len() as u64);
    aggregate["groups"].as_array_mut().unwrap().push(json!({
        "group":group,"test_threads":threads,"verified_witness_count":verified.len()
    }));
    let rows = observation["witnesses_with_recognized_events"]
        .as_array_mut()
        .unwrap();
    aggregate["witnesses_with_recognized_events"]
        .as_array_mut()
        .unwrap()
        .append(rows);
    aggregate["fixture_totals"]
        .as_array_mut()
        .unwrap()
        .append(observation["fixture_totals"].as_array_mut().unwrap());
}

/// A killed libtest group may never print the failed witness's captured
/// section. Preserve the observed group-wide stderr events separately;
/// never attribute them to a particular witness or grant partial PASS.
pub(super) fn record_group_failure_evidence(
    report: &mut Value,
    package: &str,
    group: &str,
    stdout: &[u8],
    stderr: &[u8],
    expected: &BTreeSet<String>,
) {
    let completed: BTreeSet<_> = std::str::from_utf8(stdout)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (name, status) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
            (matches!(status, "ok" | "FAILED" | "ignored") && expected.contains(name))
                .then_some(name.to_owned())
        })
        .collect();
    let incomplete: Vec<_> = expected.difference(&completed).collect();
    let stderr = std::str::from_utf8(stderr).unwrap_or_default();
    let events = queue_evidence(stderr);
    // Associate an immediate panic with a witness only when libtest itself
    // recorded that exact manifest witness as FAILED. A caught panic,
    // unrelated thread or partial stdout never becomes a failure diagnosis.
    if let Some(rows) = report["failed_witnesses"].as_array_mut() {
        for row in rows.iter_mut().filter(|row| row["package"] == package) {
            let Some(test) = row["test"].as_str() else {
                continue;
            };
            if !expected.contains(test) || !completed.contains(test) {
                continue;
            }
            if let Some((file, line, column, reason)) = immediate_panic_site(stderr, test) {
                let site = json!({"file":file,"line":line,"column":column});
                if row["panic_site"].is_null() {
                    row["panic_site"] = site.clone();
                    row["panic_site_source"] = json!("IMMEDIATE_LIBTEST_THREAD_OBSERVATION");
                }
                if row["panic_site"] == site && reason != "UNCLASSIFIED" {
                    row["immediate_panic_actual_operand"] = json!(reason);
                }
            }
        }
    }
    report["failed_group_evidence"] = json!({
        "package":package,
        "group":group,
        "quality":"GROUP_OBSERVATION_NOT_WITNESS_ATTRIBUTION_OR_PASS",
        "witnesses_without_terminal_line":incomplete,
        "sql_queue_events":events,
        "sql_write_phases":write_phase_evidence(stderr),
    });
}

fn immediate_panic_site(
    stderr: &str,
    test: &str,
) -> Option<(&'static str, u64, u64, &'static str)> {
    if !test.starts_with("accounts::native_trade_contracts::") {
        return None;
    }
    let mut site = None;
    for line in stderr.lines() {
        let Some(record) = line.strip_prefix("OKX_NATIVE_WITNESS_PANIC_V1 test=") else {
            continue;
        };
        let mut fields = record.split(' ');
        if fields.next() != Some(test) {
            continue;
        }
        let file = known_panic_file(fields.next()?.strip_prefix("file=")?)?;
        let line = fields.next()?.strip_prefix("line=")?.parse::<u64>().ok()?;
        let column = fields
            .next()?
            .strip_prefix("column=")?
            .parse::<u64>()
            .ok()?;
        let reason = fields.next()?.strip_prefix("reason=")?;
        let reason = match reason {
            "UNCLASSIFIED" => "UNCLASSIFIED",
            "ELAPSED" => "ELAPSED",
            "INSTRUMENT_NOT_ALLOWED" => "INSTRUMENT_NOT_ALLOWED",
            "QUANTITY_NOT_ON_VENUE_LOT" => "QUANTITY_NOT_ON_VENUE_LOT",
            "ENTRY_BUDGET_BELOW_VENUE_MINIMUM" => "ENTRY_BUDGET_BELOW_VENUE_MINIMUM",
            other => known_lifecycle_reason(other)
                .or_else(|| known_opening_reason(other))
                .or_else(|| known_capture_reason(other))?,
        };
        if fields.next().is_some() || !valid_panic_coordinates(line, column) {
            return None;
        }
        let next = (file, line, column, reason);
        if site.is_some_and(|previous| previous != next) {
            return None;
        }
        site = Some(next);
    }
    site
}

// Only phases emitted by the original SQL owner are admissible.
fn known_teardown_owner_phase(phase: &str) -> Option<&'static str> {
    [
        "ReceivingJobs",
        "CheckpointingWal",
        "ConfiguringSqliteClose",
        "ClosingSqlite",
        "ReleasingWriterLease",
        "ReleasingAuthorityLease",
        "Terminated",
    ]
    .into_iter()
    .find(|known| *known == phase)
}

fn teardown_marker(marker: &str) -> Option<&'static str> {
    let marker = marker.strip_prefix("stage=")?;
    let (stage, marker) = marker.split_once(" elapsed_ms=")?;
    if stage.is_empty()
        || stage.len() > 64
        || !stage.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    {
        return None;
    }
    let (elapsed, phase) = marker.split_once(" owner_phase=")?;
    if elapsed.is_empty()
        || !elapsed.bytes().all(|b| b.is_ascii_digit())
        || elapsed.parse::<u64>().ok()? > 3_600_000
    {
        return None;
    }
    known_teardown_owner_phase(phase)
}

fn teardown_owner_phase(section: &str) -> Option<&'static str> {
    let mut phases = section
        .lines()
        .filter_map(|line| line.strip_prefix("NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) "))
        .map(teardown_marker);
    let phase = phases.next()??;
    phases.all(|other| other == Some(phase)).then_some(phase)
}

// Closed repository-relative allowlist. Never emit arbitrary panic paths,
// absolute paths, panic text, thread IDs or raw stdout. Extend deliberately
// when another source file is needed for diagnosing a mandatory witness.
fn known_panic_file(path: &str) -> Option<&'static str> {
    const FILES: &[&str] = &[
        "crates/okx-trading-engine/src/accounts_native_public_cohort_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_reserve_recovery_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_source_diagnostic_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_trade_fixture.rs",
        "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_changed_source_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs",
        "crates/okx-trading-engine/src/accounts_native_public_fairness_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_stale_diagnostic_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_execute_safety_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_observation_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_add_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_partial_protection_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_crash_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_multiaccount_contract_tests.rs",
        "crates/okx-trading-engine/src/accounts_native_multiaccount_reserve_contract_tests.rs",
        "crates/okx-trade-execution/src/account_worker/unified/owner_workload_tests.rs",
    ];
    FILES.iter().copied().find(|file| *file == path)
}

// Only named source-owner refusals are safe to publish. Never pass
// arbitrary error text through, even if it looks like an uppercase code.
fn known_opening_reason(reason: &str) -> Option<&'static str> {
    const REASONS: &[&str] = &[
        "ENTRY_BASELINE_CAPTURE_PENDING",
        "FINANCE_CAMPAIGN_IDENTITY_UNAVAILABLE",
        "COMPLETE_ACCOUNT_CENSUS_UNPROVEN",
        "UNIFIED_OPENING_IDENTITY_INVALID",
        "UNIFIED_OPENING_SOURCE_STALE",
        "UNIFIED_OPENING_SOURCE_FUTURE",
        "UNIFIED_OPENING_CENSUS_INVALID",
        "UNIFIED_FINANCE_QUEUE_DEADLINE",
        "UNIFIED_FINANCE_QUEUE_FULL",
        "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY",
        "ENTRY_OPENING_SOURCE_INVALID",
        "ENTRY_OPENING_IDENTITY_UNVERIFIED",
        "ENTRY_OPENING_LIVE_CENSUS_INCOMPLETE",
        "NATIVE_RUNTIME_FINANCE_ROUTE_MISMATCH",
        "ENTRY_OPENING_COHORT_INVALID",
        "ENTRY_OPENING_FINANCE_PROVENANCE_UNSEALED",
        "ENTRY_OPENING_CENTRAL_SUMMARY_UNAVAILABLE",
        "ENTRY_OPENING_CENTRAL_BUDGET_MISSING",
        "ENTRY_CENSUS_SOURCE_DEADLINE",
        "COHORT_ACCOUNT_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_INCOMPLETE",
        "COHORT_EVIDENCE_STALE",
        "COHORT_ALGO_SOURCE_STALE",
        "COHORT_EVIDENCE_INCOMPLETE",
        "COHORT_SOURCE_GENERATION_UNVERIFIED",
        "COHORT_SOURCE_GENERATION_CHANGED",
        "NATIVE_OPENING_OUTCOME_UNKNOWN",
        "NATIVE_OPENING_READBACK_UNPROVEN",
        "COMMAND_EXPIRED",
    ];
    REASONS.iter().copied().find(|known| *known == reason)
}

fn opening_failure_reason(output: &str, test: &str) -> Option<&'static str> {
    let section = witness_section(output, test)?;
    let mut reasons = section
        .lines()
        .filter_map(|line| line.strip_prefix("production captured-source opening failed: "));
    let reason = known_opening_reason(reasons.next()?)?;
    reasons.all(|other| other == reason).then_some(reason)
}

// Capture diagnostics publish only explicitly recognized phases and reason codes.
fn known_capture_phase(phase: &str) -> Option<&'static str> {
    [
        "ordinary",
        "reduce_flat",
        "reduce_open_fill",
        "reduce_close_fill",
        "reduce_repeat_fill",
        "add_flat",
        "add_open_fill",
        "add_replay",
        "add_refresh",
        "add_increment_fill",
    ]
    .into_iter()
    .find(|known| *known == phase)
}

fn known_capture_reason(reason: &str) -> Option<&'static str> {
    const REASONS: &[&str] = &[
        "ACCOUNT_API_UNAVAILABLE",
        "ACCOUNT_STORAGE_UNAVAILABLE",
        "ACCOUNT_SOURCE_SQL_FAILURE",
        "EXCHANGE_SOURCE_UNAVAILABLE",
        "SOURCE_CAPTURE_FAILED",
        "ACCOUNT_IDENTITY_MISMATCH",
        "ACCOUNT_PERMISSION_REJECTED",
        "ACCOUNT_SNAPSHOT_NORMALIZATION_FAILED",
        "ACCOUNT_SOURCE_DEADLINE_EXCEEDED",
        "ACCOUNT_SOURCE_CAPTURE_ADMISSION_DEADLINE",
        "ACCOUNT_SOURCE_CAPTURE_OWNER_CLOSED",
        "BILLS_SOURCE_UNAVAILABLE",
        "CAPTURE_OTHER_ERROR",
        "CAPTURE_NAV_INCOMPLETE",
        "CAPTURE_PROJECTION_STOP_PRESENT",
        "FINANCIAL_BACKFILL_PENDING",
        "FILL_HISTORY_SOURCE_TYPE_MISMATCH",
        "FILL_HISTORY_SOURCE_UNAVAILABLE",
        "FILL_FEE_SOURCE_UNAVAILABLE",
        "FUTURES_FILLS_SOURCE_UNAVAILABLE",
        "SWAP_FILLS_SOURCE_UNAVAILABLE",
        "SPOT_FILLS_SOURCE_UNAVAILABLE",
        "MARGIN_FILLS_SOURCE_UNAVAILABLE",
        "OPTION_FILLS_SOURCE_UNAVAILABLE",
        "FUNDING_AMOUNT_SOURCE_UNAVAILABLE",
        "SOURCE_DECIMAL_INVALID",
        "SOURCE_TIMESTAMP_INVALID",
        "SOURCE_GENERATION_OVERFLOW",
        "HISTORY_OUTSIDE_EXCHANGE_RETENTION_NOT_PROVEN",
        "FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT",
        "FUTURES_BASIS_ANCHOR_UNRECONCILED",
        "FUTURES_BASIS_ATTRIBUTION_UNRECONCILED",
        "FUTURES_BASIS_CLOSE_PNL_UNRECONCILED",
        "FUTURES_BASIS_FILL_IDENTITY_OR_ORDER_INVALID",
        "FUTURES_BASIS_FLAT_UNRECONCILED",
        "FUTURES_BASIS_HISTORY_INVALID",
        "FUTURES_BASIS_LOT_CONFLICT",
        "FUTURES_BASIS_PRECISION_UNPROVEN",
        "FUTURES_BASIS_VENUE_QUANTITY_MISMATCH",
        "FUTURES_HISTORY_AMOUNT_CONFLICT",
        "FUTURES_HISTORY_AMOUNT_UNPROVEN",
        "FUTURES_HISTORY_BILL_AMBIGUOUS",
        "FUTURES_HISTORY_BILL_OUTSIDE_COVERAGE",
        "FUTURES_HISTORY_BOUNDARY_AMBIGUOUS",
        "FUTURES_HISTORY_CONTRACT_VALUE_CONFLICT",
        "FUTURES_HISTORY_CONTRACT_VALUE_UNPROVEN",
        "FUTURES_HISTORY_COVERAGE_UNPROVEN",
        "FUTURES_HISTORY_DIRECTION_UNPROVEN",
        "FUTURES_HISTORY_FILL_TIME_UNPROVEN",
        "FUTURES_HISTORY_ORDER_READBACK_REQUIRED",
        "FUTURES_HISTORY_OWNER_CONFLICT",
        "FUTURES_HISTORY_OWNER_UNVERIFIED",
        "FUTURES_HISTORY_PAIR_IDENTITY_CONFLICT",
        "FUTURES_HISTORY_PAIR_UNAVAILABLE",
        "FUTURES_HISTORY_RESET_ANCHOR_REQUIRED",
        "FUTURES_HISTORY_UNMATCHED_BILL",
        "FUTURES_HISTORY_WINDOW_INVALID",
        "FUTURES_LIFECYCLE_PROJECTION_REQUIRED",
        "FUTURES_TERMINAL_POSITION_UNPROVEN",
        "HISTORY_WINDOW_TIME_INVALID",
        "IMMUTABLE_FUTURES_FILL_SOURCE_CONFLICT",
        "PRIVATE_SOURCE_NOT_READY",
        "SOURCE_CAPTURE_CURSOR_MISMATCH",
        "SOURCE_CURSOR_INVALID",
        "SOURCE_GENERATION_CHANGED",
        "SOURCE_ORDER_IDENTITY_CONFLICT",
        "SOURCE_PAGINATION_STALLED",
        "UNIFIED_FINANCE_QUEUE_DEADLINE",
        "UNIFIED_FINANCE_QUEUE_FULL",
        "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY",
    ];
    REASONS.iter().copied().find(|known| *known == reason)
}

fn capture_failure(output: &str, test: &str) -> Option<(&'static str, &'static str)> {
    let section = witness_section(output, test)?;
    let mut markers = section
        .lines()
        .filter_map(|line| line.strip_prefix("NATIVE_FINANCE_CAPTURE_FAILED phase="));
    let (phase, reason) = markers.next()?.split_once(" reason=")?;
    let phase = known_capture_phase(phase)?;
    let reason = known_capture_reason(reason)?;
    markers
        .all(|other| other.split_once(" reason=") == Some((phase, reason)))
        .then_some((phase, reason))
}

// Original owner facts only. Conflicting, malformed or foreign markers are
// not diagnostic evidence; no arbitrary payload is forwarded.
fn source_order_failure(output: &str, test: &str) -> Option<(i64, i64)> {
    let section = witness_section(output, test)?;
    let mut markers = section
        .lines()
        .filter_map(|line| line.strip_prefix("NATIVE_FINANCE_SOURCE_ORDER bill_at_ms="));
    let parse = |marker: &str| {
        let (bill, cutoff) = marker.split_once(" snapshot_cutoff_ms=")?;
        let bill: i64 = bill.parse().ok()?;
        let cutoff: i64 = cutoff.parse().ok()?;
        (cutoff > 0 && bill >= cutoff).then_some((bill, cutoff))
    };
    let pair = parse(markers.next()?)?;
    markers
        .all(|other| parse(other) == Some(pair))
        .then_some(pair)
}

// Parse only the structured assertion payload from the failed witness.
// Never expose arbitrary values, even when they resemble a reason code.
fn known_lifecycle_reason(reason: &str) -> Option<&'static str> {
    const REASONS: &[&str] = &[
        "ENTRY_FEE_SOURCE_STALE",
        "ENTRY_FEE_EXCHANGE_TIME_STALE",
        "FINANCIAL_SOURCE_INCOMPLETE_OR_STALE",
        "INSTANCE_NAV_INCOMPLETE",
        "ACCOUNT_EVIDENCE_EXPIRED_DURING_PLAN",
        "PRICE_FRESHNESS_DEADLINE",
        "POST_ENTRY_QUOTE_EXPIRED",
        "PRIVATE_SOURCE_GENERATION_CHANGED",
        "PUBLIC_SOURCE_GENERATION_CHANGED",
        "ENTRY_REFERENCE_SOURCE_STALE",
        "ENTRY_CENSUS_SOURCE_DEADLINE",
        "ENTRY_BASELINE_CAPTURE_PENDING",
        "ENTRY_OPENING_LIVE_CENSUS_INCOMPLETE",
        "COHORT_ACCOUNT_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_STALE",
        "COHORT_FINANCIAL_SOURCE_INCOMPLETE",
        "COHORT_ALGO_SOURCE_STALE",
        "COHORT_EVIDENCE_STALE",
        "COHORT_EVIDENCE_INCOMPLETE",
        "COHORT_SOURCE_GENERATION_UNVERIFIED",
        "COHORT_SOURCE_GENERATION_CHANGED",
        "COMPLETE_ACCOUNT_CENSUS_UNPROVEN",
        "TERMINAL_CENSUS_NOT_AFTER_POST",
        "TERMINAL_CENSUS_PRECEDES_SETTLEMENT_SOURCE",
        "TERMINAL_CENSUS_FLOOR_AFTER_GENERATION",
        "TERMINAL_CENSUS_GENERATED_IN_FUTURE",
        "TERMINAL_CENSUS_EXPIRED",
        "ORDER_READBACK_TERMINAL_CONFLICT",
        "ORDER_READBACK_TERMINAL_STATE_CONFLICT",
        "ORDER_READBACK_IDENTITY_CONFLICT",
        "UNIFIED_TERMINAL_RECEIPT_CONFLICT",
        "FILL_COVERAGE_INCOMPLETE",
        "FINANCIAL_COVERAGE_INCOMPLETE",
        "INTENT_EXPOSURE_REMAINS",
        "UNIFIED_FINANCE_QUEUE_DEADLINE",
        "UNIFIED_FINANCE_QUEUE_FULL",
        "FINANCE_CAMPAIGN_IDENTITY_UNAVAILABLE",
        "CAMPAIGN_READINESS_STALE",
        "COMMAND_EXPIRED",
        "COMMAND_EXPIRED_BEFORE_SEND",
        "NATIVE_ADMISSION_FINANCIAL_SOURCE_INCOMPLETE",
        "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY",
        "SPOT_STOP_ACCOUNT_SOURCE_UNVERIFIED",
        "SPOT_STOP_ACCOUNT_SOURCE_CHANGED",
        "SPOT_STOP_POST_SOURCE_CHANGED_NO_RESUBMIT",
        "SPOT_STOP_READBACK_DEADLINE",
        "SPOT_STOP_READBACK_PENDING_NO_RESUBMIT",
        "SPOT_STOP_READBACK_UNVERIFIED",
        "SPOT_STOP_REARM_PENDING",
        "SPOT_STOP_OUTCOME_UNKNOWN_NO_RESUBMIT",
        "SPOT_STOP_TERMINAL_WITHOUT_CHILD_EXPOSURE_REMAINS",
        "SPOT_STOP_TRIGGER_FINANCIAL_SETTLEMENT_PENDING",
        "SPOT_STOP_TERMINAL_PROOF_UNPROVEN",
        "SPOT_STOP_OWNED_BELOW_MINIMUM",
        "ACCOUNT_MUTATION_BUSY",
        "EMERGENCY_ACTION_DEADLINE_OR_OUTCOME_UNKNOWN",
        "SAFETY_CANCEL_ORDER_STATE_UNVERIFIED",
        "EXCHANGE_POST_OUTCOME_UNKNOWN",
    ];
    REASONS.iter().copied().find(|known| *known == reason)
}

fn lifecycle_failure_reason(output: &str, test: &str) -> Option<&'static str> {
    let section = witness_section(output, test)?;
    // The failed emergency Status already emits a typed protective blocker.
    // Preserve its reason without exporting intent IDs or the raw JSON.
    // Prefer this causal observation over a later assertion on "attempted".
    if test
        == "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_failed_stop_emergency_close_and_verified_remediation"
    {
        let mut blockers = section
            .lines()
            .filter_map(|line| line.strip_prefix("T10_08_PROTECTIVE_BLOCKER_V1:"));
        if let Some(first) = blockers.next() {
            let parse = |payload: &str| {
                let value: Value = serde_json::from_str(payload).ok()?;
                if value["phase"] != "before_financial_capture"
                    || value["retry_create"] != false
                    || value["elapsed_ms"].as_u64()? > 3_600_000
                {
                    return None;
                }
                known_lifecycle_reason(value["reason_code"].as_str()?)
            };
            let reason = parse(first)?;
            return blockers
                .all(|other| parse(other) == Some(reason))
                .then_some(reason);
        }
    }
    let mut reasons = section.lines().filter_map(|line| {
        if let Some(reason) = line.strip_prefix("NATIVE_FINANCE_ENTRY_FAILED reason=") {
            return known_lifecycle_reason(reason);
        }
        if let Some(fields) = line.strip_prefix("Native public Execute boundary: elapsed_ms=") {
            let (elapsed, reason) = fields.split_once(" reason=")?;
            if elapsed.parse::<u64>().ok()? <= 3_600_000 {
                return known_lifecycle_reason(reason);
            }
            return None;
        }
        let (_, payload) = line.split_once(" failed: ")?;
        let value: Value = serde_json::from_str(payload).ok()?;
        let reason = if test
            == "accounts::native_trade_contracts::risk_book_contract_native_cash_sale_clock_refusal_rearms_owned_base"
        {
            value.pointer("/data/protection/reason_code")?
        } else {
            value
                .pointer("/data/central_release/reason_code")
                .or_else(|| value.get("reason_code"))?
        }
        .as_str()?;
        known_lifecycle_reason(reason)
    });
    let reason = reasons.next()?;
    reasons.all(|other| other == reason).then_some(reason)
}

fn valid_panic_coordinates(line: u64, column: u64) -> bool {
    (1..=100_000).contains(&line) && (1..=1_000).contains(&column)
}

fn witness_section<'a>(output: &'a str, test: &str) -> Option<&'a str> {
    let heading = format!("---- {test} stdout ----");
    let (_, after) = output.split_once(&heading)?;
    Some(after.split_once("\n---- ").map_or(after, |(part, _)| part))
}

fn panic_site(output: &str, test: &str) -> Option<(&'static str, u64, u64)> {
    let mut site = None;
    for line in witness_section(output, test)?.lines() {
        let Some((thread, location)) = line
            .strip_prefix("thread '")
            .and_then(|line| line.split_once("'"))
            .and_then(|(thread, rest)| {
                rest.split_once(" panicked at ")
                    .map(|(_, location)| (thread, location))
            })
        else {
            continue;
        };
        if thread != test {
            continue;
        }
        let location = location.strip_suffix(':')?;
        let (file_line, column) = location.rsplit_once(':')?;
        let (file, line) = file_line.rsplit_once(':')?;
        let file = known_panic_file(&file.replace('\\', "/"))?;
        let line = line.parse::<u64>().ok()?;
        let column = column.parse::<u64>().ok()?;
        if !valid_panic_coordinates(line, column) {
            return None;
        }
        let next = (file, line, column);
        if site.is_some_and(|previous| previous != next) {
            return None;
        }
        site = Some(next);
    }
    site
}

/// Only an explicit, whole-line phase observation can attribute a timeout to
/// readiness or teardown. `Elapsed(())` by itself proves neither: many native
/// finance fixtures wait for their owner to terminate during cleanup.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeoutPhase {
    Readiness,
    SourceIdentity,
    CampaignOpening,
    PostHeldGate,
    ExecuteCompletion,
    Teardown,
    Unknown,
}

fn timeout_phase(section: &str) -> TimeoutPhase {
    let mut phase = TimeoutPhase::Unknown;
    for line in section.lines().map(str::trim) {
        let next = match line {
            // An exact `expect(...)` timeout panic is phase evidence. A
            // marker printed before an await or embedded in a source payload
            // cannot prove where the timeout actually happened.
            "NATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())" => TimeoutPhase::Readiness,
            "NATIVE_FINANCE_TIMEOUT_PHASE=SOURCE_IDENTITY: Elapsed(())" => {
                TimeoutPhase::SourceIdentity
            }
            "NATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING: Elapsed(())"
            | "six real captured source frontiers cover the opening interval: Elapsed(())" => {
                TimeoutPhase::CampaignOpening
            }
            "NATIVE_FINANCE_TIMEOUT_PHASE=POST_HELD_GATE: Elapsed(())" => {
                TimeoutPhase::PostHeldGate
            }
            "NATIVE_FINANCE_TIMEOUT_PHASE=EXECUTE_COMPLETION: Elapsed(())" => {
                TimeoutPhase::ExecuteCompletion
            }
            "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())"
            | "FINANCE_OWNER_SHUTDOWN_TIMEOUT_AFTER_FIXTURE_DROP: Elapsed(())" => {
                TimeoutPhase::Teardown
            }
            marker
                if marker
                    .strip_prefix("NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) ")
                    .and_then(teardown_marker)
                    .is_some() =>
            {
                TimeoutPhase::Teardown
            }
            _ => continue,
        };
        if phase != TimeoutPhase::Unknown && phase != next {
            return TimeoutPhase::Unknown;
        }
        phase = next;
    }
    phase
}

/// Classify a libtest panic without copying untrusted test output (which can
/// contain account data or credentials) into public CI annotations.
fn failure_cause(output: &str, test: &str) -> &'static str {
    let Some(section) = witness_section(output, test) else {
        return "LIBTEST_FAILED";
    };
    if section.contains("unsafe mutation clock evidence") {
        "CLOCK_EVIDENCE_REJECTED"
    } else if section.contains("panicked at") && section.contains("Elapsed(())") {
        match timeout_phase(section) {
            TimeoutPhase::Readiness => "TEST_READINESS_TIMEOUT",
            TimeoutPhase::SourceIdentity => "TEST_SOURCE_IDENTITY_TIMEOUT",
            TimeoutPhase::CampaignOpening => "TEST_CAMPAIGN_OPENING_TIMEOUT",
            TimeoutPhase::PostHeldGate => "TEST_POST_HELD_GATE_TIMEOUT",
            TimeoutPhase::ExecuteCompletion => "TEST_EXECUTE_COMPLETION_TIMEOUT",
            TimeoutPhase::Teardown => "TEST_TEARDOWN_TIMEOUT",
            TimeoutPhase::Unknown => "TEST_TIMEOUT_PHASE_UNKNOWN",
        }
    } else if section.contains("panicked at") {
        "TEST_PANIC"
    } else {
        "LIBTEST_FAILED"
    }
}

/// The only diagnostic strings allowed on stderr. A failed-witness row is
/// selected from the manifest by `record_failures`; this second validation
/// prevents output-control sequences or user payloads from reaching CI logs.
pub(super) fn diagnostic_lines(report: &Value) -> Vec<String> {
    const MAX_LINES: usize = 12;
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for failed in report["failed_witnesses"].as_array().into_iter().flatten() {
        let (Some(package), Some(test), Some(cause)) = (
            failed["package"].as_str(),
            failed["test"].as_str(),
            failed["cause_code"].as_str(),
        ) else {
            continue;
        };
        let safe = |name: &str, max: usize| {
            !name.is_empty()
                && name.len() <= max
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
        };
        if !safe(package, 64)
            || !safe(test, 256)
            || !matches!(
                cause,
                "LIBTEST_FAILED"
                    | "TEST_PANIC"
                    | "CLOCK_EVIDENCE_REJECTED"
                    | "TEST_READINESS_TIMEOUT"
                    | "TEST_SOURCE_IDENTITY_TIMEOUT"
                    | "TEST_CAMPAIGN_OPENING_TIMEOUT"
                    | "TEST_POST_HELD_GATE_TIMEOUT"
                    | "TEST_EXECUTE_COMPLETION_TIMEOUT"
                    | "TEST_TEARDOWN_TIMEOUT"
                    | "TEST_TIMEOUT_PHASE_UNKNOWN"
            )
        {
            continue;
        }
        if seen.insert((package, test)) {
            let mut diagnostic = format!(
                "NATIVE_FINANCE_WITNESS_FAILED package={package} test={test} cause={cause}"
            );
            if let Some(phase) = failed["teardown_owner_phase"]
                .as_str()
                .and_then(known_teardown_owner_phase)
            {
                let _ = write!(diagnostic, " owner_phase={phase}");
            }
            let site = &failed["panic_site"];
            if let (Some(file), Some(line), Some(column)) = (
                site["file"].as_str().and_then(known_panic_file),
                site["line"].as_u64(),
                site["column"].as_u64(),
            ) && valid_panic_coordinates(line, column)
            {
                let _ = write!(diagnostic, " site={file}:{line}:{column}");
                if file == "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs"
                    && let Some(reason) = failed["opening_reason"]
                        .as_str()
                        .and_then(known_opening_reason)
                {
                    let _ = write!(diagnostic, " opening_reason={reason}");
                }
                if file == "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs"
                    && let (Some(phase), Some(reason)) = (
                        failed["capture_phase"]
                            .as_str()
                            .and_then(known_capture_phase),
                        failed["capture_reason"]
                            .as_str()
                            .and_then(known_capture_reason),
                    )
                {
                    let _ = write!(diagnostic, " capture_phase={phase} capture_reason={reason}");
                    if reason == "FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT"
                        && let (Some(bill), Some(cutoff)) = (
                            failed["source_order"]["bill_at_ms"].as_i64(),
                            failed["source_order"]["snapshot_cutoff_ms"].as_i64(),
                        )
                        && cutoff > 0
                        && bill >= cutoff
                    {
                        let _ =
                            write!(diagnostic, " bill_at_ms={bill} snapshot_cutoff_ms={cutoff}");
                    }
                }
                if matches!(
                    file,
                    "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs"
                        | "crates/okx-trading-engine/src/accounts_native_add_contract_tests.rs"
                        | "crates/okx-trading-engine/src/accounts_native_public_cohort_contract_tests.rs"
                        | "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs"
                        | "crates/okx-trading-engine/src/accounts_native_changed_source_contract_tests.rs"
                ) && let Some(reason) = failed["lifecycle_reason"]
                    .as_str()
                    .and_then(known_lifecycle_reason)
                {
                    let _ = write!(diagnostic, " lifecycle_reason={reason}");
                }
            }
            rows.push(diagnostic);
        }
        if rows.len() == MAX_LINES {
            break;
        }
    }
    rows
}

pub(super) fn contracts(report: &Value) -> Vec<Value> {
    let pairs = |key: &str| -> Witnesses {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                Some((
                    v["package"].as_str()?.to_owned(),
                    v["test"].as_str()?.to_owned(),
                ))
            })
            .collect()
    };
    let verified = pairs("observed_witnesses");
    let mut failed = pairs("failed_witnesses");
    match report["failure"]["stage"].as_str() {
        Some("retained_transport") => {
            failed.insert((
                "repository".into(),
                super::repository_guards::TRANSPORT_WITNESS.into(),
            ));
        }
        Some("repository_guard") => {
            failed.insert((
                "repository".into(),
                super::repository_guards::WITNESS.into(),
            ));
        }
        _ => {}
    }
    let started: BTreeSet<_> = report["stages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["package"].as_str())
        .collect();
    CONTRACTS
        .iter()
        .map(|c| {
            let missing = c.missing.or(if c.witnesses.is_empty() {
                Some("NO_WITNESS")
            } else if c
                .witnesses
                .iter()
                .any(|w| w.test == super::budgets::WITNESS)
                && report["resource_budgets"]["status"] != "VERIFIED"
            {
                Some("RESOURCE_MEASUREMENTS_NOT_VERIFIED")
            } else {
                None
            });
            let (status, reason) = if let Some(missing) = missing {
                ("MISSING", Some(missing))
            } else if report["overall"] == "BLOCKED" {
                ("NOT_RUN", Some("FULL_MODE_BLOCKED_BY_MISSING_CONTRACTS"))
            } else if c
                .witnesses
                .iter()
                .all(|w| verified.contains(&(w.package.into(), w.test.into())))
            {
                ("PASS", None)
            } else if c
                .witnesses
                .iter()
                .any(|w| failed.contains(&(w.package.into(), w.test.into())))
            {
                ("FAIL", Some("WITNESS_TEST_FAILED"))
            } else if c.witnesses.iter().any(|w| started.contains(w.package)) {
                (
                    "NOT_PROVEN",
                    Some("PACKAGE_DID_NOT_PRODUCE_COMPLETE_VERIFIED_EVIDENCE"),
                )
            } else {
                ("NOT_RUN", Some("WITNESS_NOT_EXECUTED"))
            };
            json!({"id":c.id,"status":status,"missing":missing,"reason":reason})
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn immediate_panic_requires_exact_failed_witness_and_unambiguous_coordinates() {
        let test = "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_eth_maker_short_full_lifecycle";
        let other = "accounts::native_trade_contracts::native_second_instrument::risk_book_contract_native_ltc_maker_short_full_lifecycle";
        let path =
            "crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs";
        let expected = BTreeSet::from([test.to_owned(), other.to_owned()]);
        let stdout = format!("test {test} ... FAILED\ntest {other} ... ok\n");
        let event = format!(
            "OKX_NATIVE_WITNESS_PANIC_V1 test={test} file={path} line=340 column=25 reason=PRICE_FRESHNESS_DEADLINE"
        );
        let other_event = event.replace(test, other);
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            stdout.as_bytes(),
            &expected,
        );
        record_group_failure_evidence(
            &mut report,
            "okx-trading-engine",
            "clock_sensitive",
            stdout.as_bytes(),
            format!("{event}\n{other_event}\n").as_bytes(),
            &expected,
        );
        let rows = report["failed_witnesses"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["panic_site"],
            json!({"file":path,"line":340,"column":25})
        );
        assert_eq!(
            rows[0]["panic_site_source"],
            "IMMEDIATE_LIBTEST_THREAD_OBSERVATION"
        );
        assert_eq!(
            rows[0]["immediate_panic_actual_operand"],
            "PRICE_FRESHNESS_DEADLINE"
        );
        assert!(
            immediate_panic_site(
                &event.replace("PRICE_FRESHNESS_DEADLINE", "SECRET_ACCOUNT"),
                test
            )
            .is_none()
        );
        assert_eq!(report["overall"], "FAIL");
        assert!(
            immediate_panic_site(
                &format!("{event}\n{}", event.replace("line=340", "line=341")),
                test
            )
            .is_none()
        );
        assert!(immediate_panic_site(&format!("{event} secret=SECRET_ACCOUNT"), test).is_none());
        assert!(immediate_panic_site(&event.replace(path, "C:/private/secret.rs"), test).is_none());
    }

    #[test]
    fn immediate_panic_covers_owner_pair_without_granting_success() {
        let test = "accounts::native_trade_contracts::native_multiaccount::risk_book_contract_native_two_accounts_share_budget_and_isolate_public_capital_receipts";
        let other = "accounts::native_trade_contracts::native_partial_protection::risk_book_contract_native_dated_long_reduce_resizes_stop_once_after_signed_readback";
        let path = "crates/okx-trading-engine/src/accounts_native_multiaccount_contract_tests.rs";
        let expected = BTreeSet::from([test.to_owned(), other.to_owned()]);
        let stdout = format!("test {test} ... FAILED\n");
        let event = format!(
            "OKX_NATIVE_WITNESS_PANIC_V1 test={test} file={path} line=198 column=5 reason=ACCOUNT_SOURCE_DEADLINE_EXCEEDED"
        );
        let other_event = event.replace(test, other);
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            stdout.as_bytes(),
            &expected,
        );
        record_group_failure_evidence(
            &mut report,
            "okx-trading-engine",
            "clock_owner_pair",
            stdout.as_bytes(),
            format!("{event}\n{other_event}\n").as_bytes(),
            &expected,
        );
        let rows = report["failed_witnesses"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["panic_site"],
            json!({"file":path,"line":198,"column":5})
        );
        assert_eq!(
            rows[0]["immediate_panic_actual_operand"],
            "ACCOUNT_SOURCE_DEADLINE_EXCEEDED"
        );
        assert_eq!(
            report["failed_group_evidence"]["witnesses_without_terminal_line"],
            json!([other])
        );
        assert_eq!(report["overall"], "FAIL");
    }

    #[test]
    fn killed_group_reports_unfinished_witnesses_without_inventing_attribution() {
        let expected = BTreeSet::from([
            "native::ok".to_owned(),
            "native::failed".to_owned(),
            "native::unfinished".to_owned(),
        ]);
        let stdout = b"test native::ok ... ok\ntest native::failed ... FAILED\ntest foreign::secret ... FAILED\n";
        let stderr = b"OKX_FINANCE_QUEUE_V1 operation=write.ProjectAccountNav phase=COMPLETED queue_ms=1212 owner_ms=348 success=true\nOKX_FINANCE_QUEUE_V1 operation=write.SECRET_ACCOUNT phase=COMPLETED queue_ms=0 owner_ms=333 success=true\n";
        let mut report = json!({"overall":"FAIL"});
        record_group_failure_evidence(
            &mut report,
            "okx-trading-engine",
            "clock_sensitive",
            stdout,
            stderr,
            &expected,
        );
        let evidence = &report["failed_group_evidence"];
        assert_eq!(
            evidence["witnesses_without_terminal_line"],
            json!(["native::unfinished"])
        );
        assert_eq!(evidence["sql_queue_events"].as_array().unwrap().len(), 1);
        assert_eq!(
            evidence["sql_queue_events"][0]["operation"],
            "write.ProjectAccountNav"
        );
        assert_eq!(evidence["sql_queue_events"][0]["queue_ms"], 1212);
        assert!(report["observed_witnesses"].is_null());
        assert!(report["failed_witnesses"].is_null());
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        assert!(!report.to_string().contains("foreign::secret"));
    }

    #[test]
    fn queue_evidence_is_bounded_and_preserves_only_known_owner_fields() {
        let test = "native::queue_failure";
        let operation = "okx_trade_execution::account_worker::unified::authority_reads::<impl okx_trade_execution::account_worker::unified::UnifiedFinanceHandle>::configured_campaign::{{closure}}::{{closure}}";
        let slow = format!(
            "OKX_FINANCE_QUEUE_V1 operation={operation} phase=COMPLETED queue_ms=0 owner_ms=3330 success=true"
        );
        let expired = format!(
            "OKX_FINANCE_QUEUE_V1 operation={operation} phase=DEQUEUED outcome=UNIFIED_FINANCE_QUEUE_DEADLINE queue_ms=3300 previous_owner_ms=3330 max_owner_ms=3330"
        );
        let before = format!(
            "OKX_FINANCE_QUEUE_V1 operation={operation} phase=BEFORE_ENQUEUE outcome=UNIFIED_FINANCE_QUEUE_DEADLINE"
        );
        let mut output = format!("test {test} ... FAILED\n---- {test} stdout ----\n");
        for _ in 0..20 {
            output.push_str(&format!("{slow}\n"));
        }
        output.push_str(&format!(
            "{expired}\n{before}\n{expired} secret=SECRET_ACCOUNT\n"
        ));
        output.push_str(&format!(
            "{}\n",
            expired.replace("configured_campaign", "SECRET_ACCOUNT")
        ));
        output.push_str(&format!("{}\n", expired.replace("3300", "-1")));
        output.push_str(&format!(
            "{}\n",
            expired.replace("max_owner_ms=3330", "max_owner_ms=1")
        ));
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        let rows = report["failed_witnesses"][0]["sql_queue_events"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 16);
        assert_eq!(rows[13]["phase"], "COMPLETED");
        assert_eq!(rows[14]["phase"], "DEQUEUED");
        assert_eq!(rows[14]["queue_ms"], 3300);
        assert_eq!(rows[14]["previous_owner_ms"], 3330);
        assert_eq!(rows[15]["phase"], "BEFORE_ENQUEUE");
        assert_eq!(rows[15]["operation"], "configured_campaign");
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        assert_eq!(report["overall"], "FAIL");
    }

    #[test]
    fn successful_observations_preserve_maximum_before_bounded_event_tail() {
        let test = "native::ok";
        let mut captured = format!("---- {test} stdout ----\n");
        captured.push_str("OKX_FINANCE_WRITE_PHASE_V1 operation=write.ProjectAccountNav begin_ms=0 permission_ms=0 apply_ms=1 commit_ms=2300 success=true\n");
        for _ in 0..20 {
            captured.push_str("OKX_FINANCE_WRITE_PHASE_V1 operation=write.ProjectAccountNav begin_ms=0 permission_ms=0 apply_ms=1 commit_ms=300 success=true\n");
        }
        captured.push_str("SECRET_ACCOUNT\n---- foreign::test stdout ----\nOKX_FINANCE_WRITE_PHASE_V1 operation=write.ProjectAccountNav begin_ms=0 permission_ms=0 apply_ms=1 commit_ms=9999 success=true\n");
        let verified = BTreeSet::from([test.to_owned(), "native::quiet".into()]);
        let report = successful_sql_observations(&captured, &verified);
        assert_eq!(report["verified_witness_count"], 2);
        let rows = report["witnesses_with_recognized_events"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["test"], test);
        assert_eq!(rows[0]["max_commit_ms"], 2300);
        assert_eq!(rows[0]["write_phase_event_count"], 21);
        assert_eq!(rows[0]["sql_write_phases"].as_array().unwrap().len(), 16);
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        assert!(!report.to_string().contains("foreign::test"));
    }

    #[test]
    fn clock_groups_accumulate_without_losing_first_group_observations() {
        let captured = "---- native::a stdout ----\nOKX_FINANCE_WRITE_PHASE_V1 operation=write.ProjectAccountNav begin_ms=0 permission_ms=0 apply_ms=1 commit_ms=2300 success=true\n";
        let mut report = json!({});
        record_clock_sql_observations(
            &mut report,
            "clock_sensitive",
            4,
            captured,
            &BTreeSet::from(["native::a".into()]),
        );
        record_clock_sql_observations(
            &mut report,
            "clock_owner_pair",
            2,
            "",
            &BTreeSet::from(["native::b".into()]),
        );
        let aggregate = &report["clock_sensitive_sql_observations"];
        assert_eq!(aggregate["verified_witness_count"], 2);
        assert_eq!(aggregate["groups"].as_array().unwrap().len(), 2);
        assert_eq!(
            aggregate["witnesses_with_recognized_events"][0]["max_commit_ms"],
            2300
        );
    }

    #[test]
    fn fixture_totals_preserve_fast_witnesses_without_raw_payload() {
        let line = "OKX_FINANCE_FIXTURE_TOTALS_V2 rate_wait_us=2000000 rate_wait_count=2 rate_late_wakeups=0 algo_pending_wait_us=1500000 algo_pending_wait_count=1 sql_jobs=10 commits=8 commit_errors=0 commit_us=400000 apply_us=2000 queue_us=1000";
        let value = fixture_totals(line).unwrap();
        assert_eq!(value["rate_wait_us"], 2000000);
        assert_eq!(value["algo_pending_wait_us"], 1500000);
        assert_eq!(value["algo_pending_wait_count"], 1);
        assert_eq!(value["commit_us"], 400000);
        for malformed in [
            format!("{line} extra=SECRET"),
            line.replace("rate_wait_count=2", "rate_wait_count=-2"),
            line.replace("commit_us=400000", "commit_us=SECRET"),
            line.replace(
                "algo_pending_wait_us=1500000",
                "algo_pending_wait_us=2000001",
            ),
            line.replace("algo_pending_wait_count=1", "algo_pending_wait_count=3"),
            line.replace("rate_late_wakeups=0", "rate_late_wakeups=3"),
            line.replace(" algo_pending_wait_count=1", ""),
        ] {
            assert!(fixture_totals(&malformed).is_none());
        }
        let captured =
            format!("---- native::a stdout ----\n{line}\n---- foreign::b stdout ----\n{line}\n");
        let verified = BTreeSet::from(["native::a".into()]);
        let observation = successful_sql_observations(&captured, &verified);
        assert!(
            observation["witnesses_with_recognized_events"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(observation["fixture_totals"].as_array().unwrap().len(), 1);
        assert_eq!(observation["fixture_totals"][0]["test"], "native::a");
        let mut report = json!({});
        record_clock_sql_observations(&mut report, "clock_sensitive", 4, &captured, &verified);
        assert_eq!(
            report["clock_sensitive_sql_observations"]["fixture_totals"][0]["fixtures"][0]["commits"],
            8
        );
    }

    #[test]
    fn microsecond_events_distinguish_wait_failure_and_missing_commit() {
        let wait = "OKX_FINANCE_QUEUE_V1 operation=write.Prepare phase=WAIT_EXPIRED outcome=UNIFIED_FINANCE_QUEUE_DEADLINE queue_ms=79";
        assert_eq!(queue_event(wait).unwrap()["queue_ms"], 79);
        assert!(queue_event(&format!("{wait} foreign=value")).is_none());
        let line = "OKX_FINANCE_WRITE_PHASE_V2 operation=write.BeginPost queue_us=110 begin_us=12 permission_us=51 apply_us=199 commit_us=314159 failed_at=commit sqlite_code=787 pid=123 observed_unix_us=1700000000000001";
        let event = write_phase_event(line).unwrap();
        assert_eq!(event["commit_us"], 314159);
        assert_eq!(event["pid"], 123);
        assert_eq!(event["observed_unix_us"], 1_700_000_000_000_001_u64);
        assert_eq!(event["commit_ms"], 314);
        assert_eq!(event["success"], false);
        let refused = line
            .replace("314159", "none")
            .replace("failed_at=commit", "failed_at=permission")
            .replace("787", "0");
        assert!(write_phase_event(&refused).unwrap()["commit_us"].is_null());
        let with_wal = format!("{line} wal_before=17:4 wal_after=none wal_probe_us=9");
        let event = write_phase_event(&with_wal).unwrap();
        assert_eq!(event["wal"]["before"]["log_frames"], 17);
        assert_eq!(event["wal"]["before"]["checkpointed_frames"], 4);
        assert!(event["wal"]["after"].is_null());
        assert_eq!(event["wal"]["probe_us"], 9);
        let successful = with_wal
            .replace("failed_at=commit", "failed_at=none")
            .replace("sqlite_code=787", "sqlite_code=0")
            .replace("wal_after=none", "wal_after=18:18");
        assert_eq!(
            write_phase_event(&successful).unwrap()["wal"]["after"]["checkpointed_frames"],
            18
        );
        let exact = format!("{successful} commit_interval_us=1000000:1314159");
        let event = write_phase_event(&exact).unwrap();
        assert_eq!(event["commit_interval_us"]["start_us"], 1000000);
        assert_eq!(event["commit_interval_us"]["end_us"], 1314159);
        assert!(
            write_phase_event(&format!("{successful} commit_interval_us=1000000:1314160"))
                .is_some()
        );
        assert!(
            write_phase_event(&format!("{successful} commit_interval_us=1000000:1314161"))
                .is_none()
        );
        assert!(
            write_phase_event(&format!("{successful} commit_interval_us=1000000:999999")).is_none()
        );
        assert!(write_phase_event(&format!("{successful} commit_interval_us=none")).is_none());
        for malformed in [
            with_wal.replace("17:4", "4:17"),
            with_wal.replace("wal_after=none", "wal_after=18:18"),
            with_wal.replace("wal_probe_us=9", "wal_probe_us=SECRET"),
            line.replace("314159", "none"),
            line.replace("314159", "-1"),
            line.replace("BeginPost", "SECRET"),
            line.replace("787", "100000"),
            line.replace("pid=123", "pid=0"),
            line.replace("1700000000000001", "SECRET"),
            line.replace("failed_at=commit", "failed_at=SECRET"),
            format!("{line} text=SECRET"),
        ] {
            assert!(write_phase_event(&malformed).is_none());
        }
    }

    #[test]
    fn write_phases_preserve_commit_latency_without_raw_output() {
        let test = "native::write_phase_failure";
        let mut output = format!("test {test} ... FAILED\n---- {test} stdout ----\n");
        let nav = "OKX_FINANCE_WRITE_PHASE_V1 operation=write.ProjectAccountNav begin_ms=1 permission_ms=2 apply_ms=4 commit_ms=2176 success=true";
        let readiness = "OKX_FINANCE_WRITE_PHASE_V1 operation=refresh_campaign_cohort_readiness begin_ms=0 permission_ms=0 apply_ms=3 commit_ms=1520 success=false";
        let history = "OKX_FINANCE_WRITE_PHASE_V1 operation=write.IngestCapturedHistory begin_ms=0 permission_ms=0 apply_ms=2 commit_ms=2488 success=true";
        assert_eq!(write_phase_event(history).unwrap()["commit_ms"], 2488);
        for _ in 0..20 {
            output.push_str(nav);
            output.push('\n');
        }
        output.push_str(readiness);
        output.push('\n');
        for malformed in [
            nav.replace("write.ProjectAccountNav", "write.SECRET_ACCOUNT"),
            nav.replace("commit_ms=2176", "commit_ms=-1"),
            nav.replace("commit_ms=2176", "commit_ms=3600001"),
            format!("{nav} secret=SECRET_ACCOUNT"),
        ] {
            output.push_str(&malformed);
            output.push('\n');
        }
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        let rows = report["failed_witnesses"][0]["sql_write_phases"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 16);
        assert_eq!(rows[14]["operation"], "write.ProjectAccountNav");
        assert_eq!(rows[14]["commit_ms"], 2176);
        assert_eq!(rows[15]["operation"], "refresh_campaign_cohort_readiness");
        assert_eq!(rows[15]["apply_ms"], 3);
        assert_eq!(rows[15]["success"], false);
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        assert_eq!(report["overall"], "FAIL");
    }

    #[test]
    fn external_failure_is_not_unstarted_and_does_not_erase_guard_proof() {
        let mut report = json!({"overall":"FAIL","failure":{"stage":"retained_transport"}});
        record_verified(
            &mut report,
            &Witnesses::from([(
                "repository".into(),
                super::super::repository_guards::WITNESS.into(),
            )]),
        );
        let rows = contracts(&report);
        for c in CONTRACTS.iter().filter(|c| {
            c.witnesses
                .iter()
                .any(|w| w.test == super::super::repository_guards::TRANSPORT_WITNESS)
        }) {
            assert_eq!(
                rows.iter().find(|r| r["id"] == c.id).unwrap()["status"],
                "FAIL"
            );
        }
        let guard = rows
            .iter()
            .find(|r| r["id"] == "RB13.layer_visibility_and_negative_architecture_guards")
            .unwrap();
        assert_eq!(guard["status"], "PASS");
        assert_eq!(report["overall"], "FAIL");
    }
    #[test]
    fn package_failure_preserves_prior_proof_and_does_not_invent_other_failures() {
        let golden = CONTRACTS
            .iter()
            .find(|c| c.id == "RB02.independent_cumulative_settlement_goldens")
            .unwrap();
        let public = CONTRACTS
            .iter()
            .find(|c| c.id == "RB02.second_instrument_public_spec_permission_and_precision")
            .unwrap();
        let failed = public
            .witnesses
            .iter()
            .find(|w| w.test.contains("native_second_instrument"))
            .unwrap();
        let mut report = json!({"overall":"FAIL","stages":[{"package":"okx-trade-execution"},{"package":"okx-trading-engine"}]});
        let verified = golden
            .witnesses
            .iter()
            .map(|w| (w.package.into(), w.test.into()))
            .collect();
        record_verified(&mut report, &verified);
        let expected = BTreeSet::from([failed.test.to_owned()]);
        record_failures(
            &mut report,
            failed.package,
            format!(
                "test {} ... FAILED\ntest foreign::fake ... FAILED\n",
                failed.test
            )
            .as_bytes(),
            &expected,
        );
        let rows = contracts(&report);
        let status = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap()["status"].clone();
        assert_eq!(status(golden.id), "PASS");
        assert_eq!(status(public.id), "FAIL");
        assert!(rows.iter().any(|r| r["status"] == "NOT_RUN"));
        assert!(rows.iter().any(|r| r["status"] == "NOT_PROVEN"));
        assert_eq!(report["failed_witnesses"].as_array().unwrap().len(), 1);
        assert_eq!(report["overall"], "FAIL");
    }

    #[test]
    fn failed_manifest_witnesses_receive_safe_finite_causes() {
        let mut report = json!({"overall":"FAIL"});
        let first = "accounts::native_trade_contracts::native_observation::native_stop_blocks_open";
        let second = "accounts::native_trade_contracts::native_partial_entry::risk_book_contract_native_partial";
        let expected = BTreeSet::from([first.to_string(), second.to_string()]);
        let output = format!(
            "test {first} ... FAILED\ntest foreign::not_selected ... FAILED\ntest {second} ... FAILED\n\
             ---- {first} stdout ----\nthread 'x' panicked at 'unsafe mutation clock evidence: secret=TOKEN'\n\
             ---- {second} stdout ----\nthread 'x' panicked at 'Elapsed(()) secret=PASSWORD'\n"
        );
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &expected,
        );
        let witnesses = report["failed_witnesses"].as_array().unwrap();
        assert_eq!(witnesses.len(), 2);
        assert_eq!(witnesses[0]["test"], first);
        assert_eq!(witnesses[0]["cause_code"], "CLOCK_EVIDENCE_REJECTED");
        assert_eq!(witnesses[1]["test"], second);
        assert_eq!(witnesses[1]["cause_code"], "TEST_TIMEOUT_PHASE_UNKNOWN");
        let lines = diagnostic_lines(&report);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("cause=CLOCK_EVIDENCE_REJECTED"));
        assert!(lines[1].contains("cause=TEST_TIMEOUT_PHASE_UNKNOWN"));
        assert!(!lines.join("\n").contains("TOKEN"));
        assert!(!lines.join("\n").contains("PASSWORD"));
    }

    #[test]
    fn unknown_panic_and_missing_section_fall_back_to_finite_codes() {
        let first = "test::with_panic";
        let second = "test::without_output";
        let expected = BTreeSet::from([first.to_string(), second.to_string()]);
        let mut report = json!({"overall":"FAIL"});
        let output = format!(
            "test {first} ... FAILED\ntest {second} ... FAILED\n\
             ---- {first} stdout ----\nthread 'test' panicked at arbitrary untrusted payload\n"
        );
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &expected,
        );
        assert_eq!(report["failed_witnesses"][0]["cause_code"], "TEST_PANIC");
        assert_eq!(
            report["failed_witnesses"][1]["cause_code"],
            "LIBTEST_FAILED"
        );
    }

    #[test]
    fn timeout_cause_requires_a_unique_explicit_phase() {
        let test = "native::witness";
        let cases = [
            ("Elapsed(())", "TEST_TIMEOUT_PHASE_UNKNOWN"),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=POST_HELD_GATE: Elapsed(())",
                "TEST_POST_HELD_GATE_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=EXECUTE_COMPLETION: Elapsed(())",
                "TEST_EXECUTE_COMPLETION_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=SOURCE_IDENTITY: Elapsed(())",
                "TEST_SOURCE_IDENTITY_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING: Elapsed(())",
                "TEST_CAMPAIGN_OPENING_TIMEOUT",
            ),
            (
                "six real captured source frontiers cover the opening interval: Elapsed(())",
                "TEST_CAMPAIGN_OPENING_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=SOURCE_IDENTITY: Elapsed(())\nNATIVE_FINANCE_TIMEOUT_PHASE=CAMPAIGN_OPENING: Elapsed(())",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())",
                "TEST_READINESS_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())",
                "TEST_TEARDOWN_TIMEOUT",
            ),
            (
                "FINANCE_OWNER_SHUTDOWN_TIMEOUT_AFTER_FIXTURE_DROP: Elapsed(())",
                "TEST_TEARDOWN_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) stage=reserve_recovery_reopen elapsed_ms=3016 owner_phase=CheckpointingWal",
                "TEST_TEARDOWN_TIMEOUT",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) stage=fixture elapsed_ms=-1 owner_phase=ClosingSqlite",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())\nNATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            (
                "FINANCE_OWNER_SHUTDOWN_TIMEOUT_AFTER_FIXTURE_DROP: Elapsed(())\nNATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            (
                "Elapsed(()) NATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            (
                "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) secret=PASSWORD",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
            ("NATIVE_FINANCE_TIMEOUT_PHASE=READINESS", "TEST_PANIC"),
            (
                "Elapsed(())\nNATIVE_FINANCE_TIMEOUT_PHASE=READINESS",
                "TEST_TIMEOUT_PHASE_UNKNOWN",
            ),
        ];
        for (index, (panic, expected)) in cases.into_iter().enumerate() {
            let output = format!(
                "test {test} ... FAILED\n---- {test} stdout ----\nthread 'x' panicked at\n{panic}\n"
            );
            assert_eq!(failure_cause(&output, test), expected, "case={index}");
        }
        let not_a_panic = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nElapsed(())\nNATIVE_FINANCE_TIMEOUT_PHASE=READINESS: Elapsed(())\n"
        );
        assert_eq!(failure_cause(&not_a_panic, test), "LIBTEST_FAILED");
    }

    #[test]
    fn another_witness_cannot_supply_a_timeout_phase() {
        let first = "native::first";
        let second = "native::second";
        let expected = BTreeSet::from([first.to_owned(), second.to_owned()]);
        let output = format!(
            "test {first} ... FAILED\ntest {second} ... FAILED\n\
             ---- {first} stdout ----\nthread 'a' panicked at\nElapsed(())\n\
             ---- {second} stdout ----\nthread 'b' panicked at\nNATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(())\nsecret=DO_NOT_EMIT\n"
        );
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &expected,
        );
        assert_eq!(
            report["failed_witnesses"][0]["cause_code"],
            "TEST_TIMEOUT_PHASE_UNKNOWN"
        );
        assert_eq!(
            report["failed_witnesses"][1]["cause_code"],
            "TEST_TEARDOWN_TIMEOUT"
        );
        let lines = diagnostic_lines(&report);
        assert_eq!(lines.len(), 2);
        assert!(!lines.join("\n").contains("DO_NOT_EMIT"));
    }

    #[test]
    fn diagnostics_reject_injection_unknown_causes_and_duplicates() {
        let report = json!({"failed_witnesses":[
            {"package":"okx-trading-engine","test":"valid::witness","cause_code":"TEST_PANIC"},
            {"package":"okx-trading-engine","test":"valid::witness","cause_code":"TEST_PANIC"},
            {"package":"okx-trading-engine","test":"evil\n::warning::injection","cause_code":"TEST_PANIC"},
            {"package":"okx-trading-engine","test":"valid::other","cause_code":"SECRET=PASSWORD"},
            {"package":"okx-trading-engine\u{001b}[0m","test":"valid::other","cause_code":"TEST_PANIC"},
            {"package":"okx-trading-engine","test":"valid::other","cause_code":"CLOCK_EVIDENCE_REJECTED"}
        ]});
        assert_eq!(
            diagnostic_lines(&report),
            vec![
                "NATIVE_FINANCE_WITNESS_FAILED package=okx-trading-engine test=valid::witness cause=TEST_PANIC",
                "NATIVE_FINANCE_WITNESS_FAILED package=okx-trading-engine test=valid::other cause=CLOCK_EVIDENCE_REJECTED",
            ]
        );
        assert!(diagnostic_lines(&json!({"failed_witnesses":{"not":"an array"}})).is_empty());
    }

    #[test]
    fn teardown_phase_requires_exact_bounded_owner_evidence() {
        let prefix = "NATIVE_FINANCE_TIMEOUT_PHASE=TEARDOWN: Elapsed(()) stage=fixture elapsed_ms=3000 owner_phase=";
        let first = format!("{prefix}ClosingSqlite");
        assert_eq!(teardown_owner_phase(&first), Some("ClosingSqlite"));
        let conflicting = format!("{first}\n{prefix}ReceivingJobs");
        assert_eq!(teardown_owner_phase(&conflicting), None);
        let foreign = format!("{prefix}ClosingSqlite secret=VALUE");
        assert_eq!(teardown_owner_phase(&foreign), None);
        let mixed = format!("{first}\n{foreign}");
        assert_eq!(teardown_owner_phase(&mixed), None);
    }

    #[test]
    fn panic_location_is_bounded_to_known_relative_files_and_exact_witness() {
        let test = "native::witness";
        let file = "crates/okx-trading-engine/src/accounts_native_public_cohort_contract_tests.rs";
        let heading = format!("test {test} ... FAILED\n---- {test} stdout ----\n");
        let output = format!(
            "{heading}thread '{test}' (1234) panicked at {}:543:10:\nsecret=DO_NOT_EMIT\n",
            file.replace('/', "\\")
        );
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        let lines = diagnostic_lines(&report);
        assert_eq!(
            lines,
            vec![format!(
                "NATIVE_FINANCE_WITNESS_FAILED package=okx-trading-engine test={test} cause=TEST_PANIC site={file}:543:10"
            )]
        );
        assert!(!report.to_string().contains("DO_NOT_EMIT"));
        for location in [
            format!("C:/secret/{file}:543:10:"),
            format!("{file}:0:10:"),
            format!("{file}:543:1001:"),
            format!("{file}:543:10: secret"),
            "crates/secret.rs:543:10:".into(),
        ] {
            let forged = format!("{heading}thread '{test}' panicked at {location}\n");
            assert!(panic_site(&forged, test).is_none());
        }
        let second_instrument =
            "crates/okx-trading-engine/src/accounts_native_second_instrument_contract_tests.rs";
        let output = format!("{heading}thread '{test}' panicked at {second_instrument}:543:10:\n");
        assert_eq!(
            panic_site(&output, test),
            Some((second_instrument, 543, 10))
        );
        let cash_lifecycle =
            "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs";
        let output = format!("{heading}thread '{test}' panicked at {cash_lifecycle}:543:10:\n");
        assert_eq!(panic_site(&output, test), Some((cash_lifecycle, 543, 10)));
        let foreign = format!("{heading}thread 'another::witness' panicked at {file}:543:10:\n");
        assert!(panic_site(&foreign, test).is_none());
        let conflicting = format!(
            "{heading}thread '{test}' panicked at {file}:543:10:\nthread '{test}' panicked at {file}:544:10:\n"
        );
        assert!(panic_site(&conflicting, test).is_none());
        report["failed_witnesses"][0]["panic_site"]["file"] = json!("secret=DO_NOT_EMIT");
        assert!(!diagnostic_lines(&report)[0].contains("site="));
    }

    #[test]
    fn lifecycle_failure_reason_only_reports_known_structured_refusals() {
        let test = "native::witness";
        let file = "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:408:5:\n"
        );
        let output = format!(
            "{heading}assertion `left == right` failed: {}\n",
            json!({"data":{"central_release":{"reason_code":"TERMINAL_CENSUS_EXPIRED"}},
                "account":"SECRET_ACCOUNT"})
        );
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert!(diagnostic_lines(&report)[0].ends_with("lifecycle_reason=TERMINAL_CENSUS_EXPIRED"));
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        report["failed_witnesses"][0]["lifecycle_reason"] = json!("SECRET_PASSWORD");
        assert!(!diagnostic_lines(&report)[0].contains("lifecycle_reason="));
        let unknown = format!(
            "{heading}assertion failed: {}",
            json!({"reason_code":"SECRET_PASSWORD"})
        );
        assert!(lifecycle_failure_reason(&unknown, test).is_none());
    }

    #[test]
    fn public_execute_and_spot_protection_refusals_preserve_only_known_codes() {
        let file = "crates/okx-trading-engine/src/accounts_native_trade_contract_tests.rs";
        let cases = [
            (
                "accounts::native_trade_contracts::risk_book_contract_native_public_execute_lost_ack_and_replay_send_once",
                "Native public Execute boundary: elapsed_ms=9821 reason=COMMAND_EXPIRED_BEFORE_SEND",
                "COMMAND_EXPIRED_BEFORE_SEND",
            ),
            (
                "accounts::native_trade_contracts::risk_book_contract_native_cash_sale_clock_refusal_rearms_owned_base",
                r#"assertion failed: {"data":{"protection":{"state":"pending","reason_code":"SPOT_STOP_READBACK_DEADLINE"},"central_release":{"reason_code":"COMMAND_EXPIRED"}},"account":"SECRET_ACCOUNT"}"#,
                "SPOT_STOP_READBACK_DEADLINE",
            ),
        ];
        for (test, message, reason) in cases {
            let output = format!(
                "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:408:5:\n{message}\n"
            );
            let mut report = json!({"overall":"FAIL"});
            record_failures(
                &mut report,
                "okx-trading-engine",
                output.as_bytes(),
                &BTreeSet::from([test.to_owned()]),
            );
            assert_eq!(report["failed_witnesses"][0]["lifecycle_reason"], reason);
            assert!(diagnostic_lines(&report)[0].ends_with(&format!("lifecycle_reason={reason}")));
            assert!(!report.to_string().contains("SECRET_ACCOUNT"));
            let unknown = output.replace(reason, "SECRET_PASSWORD");
            assert!(lifecycle_failure_reason(&unknown, test).is_none());
        }
    }

    #[test]
    fn emergency_close_failure_retains_the_original_bounded_blocker() {
        let test = "accounts::native_trade_contracts::native_filled_close::risk_book_contract_native_failed_stop_emergency_close_and_verified_remediation";
        let file = "crates/okx-trading-engine/src/accounts_native_filled_close_contract_tests.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:523:9:\n"
        );
        let marker = "T10_08_PROTECTIVE_BLOCKER_V1:";
        let proof = json!({
            "intent_id":"SECRET_ACCOUNT",
            "elapsed_ms":2001,
            "reason_code":"EMERGENCY_ACTION_DEADLINE_OR_OUTCOME_UNKNOWN",
            "phase":"before_financial_capture",
            "retry_create":false
        });
        let output = format!("{heading}{marker}{proof}\n");
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert_eq!(
            report["failed_witnesses"][0]["lifecycle_reason"],
            "EMERGENCY_ACTION_DEADLINE_OR_OUTCOME_UNKNOWN"
        );
        assert!(!report.to_string().contains("SECRET_ACCOUNT"));
        for (field, invalid) in [
            ("reason_code", json!("SECRET_PASSWORD")),
            ("retry_create", json!(true)),
            ("phase", json!("after_financial_capture")),
            ("elapsed_ms", json!(3_600_001)),
        ] {
            let mut malformed = proof.clone();
            malformed[field] = invalid;
            let output = format!("{heading}{marker}{malformed}\n");
            assert!(lifecycle_failure_reason(&output, test).is_none());
        }
        let mut conflicting = proof.clone();
        conflicting["reason_code"] = json!("UNIFIED_FINANCE_QUEUE_DEADLINE");
        let output = format!("{heading}{marker}{proof}\n{marker}{conflicting}\n");
        assert!(lifecycle_failure_reason(&output, test).is_none());
    }

    #[test]
    fn initial_entry_failure_reports_only_known_reason() {
        let test = "native::entry";
        let file = "crates/okx-trading-engine/src/accounts_native_add_contract_tests.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:717:10:\n"
        );
        let output =
            format!("{heading}NATIVE_FINANCE_ENTRY_FAILED reason=ENTRY_FEE_EXCHANGE_TIME_STALE\n");
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert!(
            diagnostic_lines(&report)[0]
                .ends_with("lifecycle_reason=ENTRY_FEE_EXCHANGE_TIME_STALE")
        );
        for reason in [
            "SECRET_PASSWORD",
            "ENTRY_FEE_EXCHANGE_TIME_STALE secret=payload",
        ] {
            let output = format!("{heading}NATIVE_FINANCE_ENTRY_FAILED reason={reason}\n");
            assert!(lifecycle_failure_reason(&output, test).is_none());
        }
    }

    #[test]
    fn opening_failure_reason_is_finite_and_never_copies_payloads() {
        let test = "native::witness";
        let file = "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:385:28:\n"
        );
        let output = format!(
            "{heading}production captured-source opening failed: UNIFIED_OPENING_IDENTITY_INVALID\n"
        );
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert!(
            diagnostic_lines(&report)[0]
                .ends_with("opening_reason=UNIFIED_OPENING_IDENTITY_INVALID")
        );
        report["failed_witnesses"][0]["opening_reason"] = json!("SECRET_PASSWORD");
        assert!(!diagnostic_lines(&report)[0].contains("opening_reason="));
        for unknown in ["SECRET_PASSWORD", "COMMAND_EXPIRED secret=payload"] {
            let output = format!("{heading}production captured-source opening failed: {unknown}\n");
            assert!(opening_failure_reason(&output, test).is_none());
        }
        let incomplete = format!(
            "{heading}production captured-source opening failed: COHORT_FINANCIAL_SOURCE_INCOMPLETE\n"
        );
        assert_eq!(
            opening_failure_reason(&incomplete, test),
            Some("COHORT_FINANCIAL_SOURCE_INCOMPLETE")
        );
        let conflicting =
            format!("{output}production captured-source opening failed: COMMAND_EXPIRED\n");
        assert!(opening_failure_reason(&conflicting, test).is_none());
    }

    #[test]
    fn capture_failure_only_reports_known_phase_and_reason() {
        let test = "native::witness";
        let file = "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:842:6:\n"
        );
        let marker = "NATIVE_FINANCE_CAPTURE_FAILED phase=reduce_close_fill reason=FUTURES_HISTORY_PAIR_UNAVAILABLE";
        let output = format!("{heading}{marker}\n");
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert!(diagnostic_lines(&report)[0].ends_with(
            "capture_phase=reduce_close_fill capture_reason=FUTURES_HISTORY_PAIR_UNAVAILABLE"
        ));
        let opening = format!(
            "{heading}NATIVE_FINANCE_CAPTURE_FAILED phase=reduce_open_fill reason=FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT\n"
        );
        assert_eq!(
            capture_failure(&opening, test),
            Some((
                "reduce_open_fill",
                "FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT"
            ))
        );
        report["failed_witnesses"][0]["capture_reason"] = json!("SECRET_PASSWORD");
        assert!(!diagnostic_lines(&report)[0].contains("capture_reason="));
        for invalid in [
            "phase=unknown reason=FUTURES_HISTORY_PAIR_UNAVAILABLE",
            "phase=reduce_close_fill reason=SECRET_PASSWORD",
            "phase=reduce_close_fill reason=FUTURES_HISTORY_PAIR_UNAVAILABLE secret=payload",
        ] {
            let output = format!("{heading}NATIVE_FINANCE_CAPTURE_FAILED {invalid}\n");
            assert!(capture_failure(&output, test).is_none());
        }
        let conflicting = format!(
            "{output}NATIVE_FINANCE_CAPTURE_FAILED phase=reduce_open_fill reason=ACCOUNT_API_UNAVAILABLE\n"
        );
        assert!(capture_failure(&conflicting, test).is_none());
    }

    #[test]
    fn source_order_failure_preserves_only_exact_numeric_owner_facts() {
        let test = "native::witness";
        let file = "crates/okx-trading-engine/src/accounts_native_filled_fixture.rs";
        let heading = format!(
            "test {test} ... FAILED\n---- {test} stdout ----\nthread '{test}' panicked at {file}:842:6:\nNATIVE_FINANCE_CAPTURE_FAILED phase=reduce_open_fill reason=FUTURES_ACTIVE_BILL_NOT_BEFORE_SNAPSHOT\n"
        );
        let marker = "NATIVE_FINANCE_SOURCE_ORDER bill_at_ms=151 snapshot_cutoff_ms=151";
        let output = format!("{heading}{marker}\n");
        let mut report = json!({"overall":"FAIL"});
        record_failures(
            &mut report,
            "okx-trading-engine",
            output.as_bytes(),
            &BTreeSet::from([test.to_owned()]),
        );
        assert!(diagnostic_lines(&report)[0].ends_with("bill_at_ms=151 snapshot_cutoff_ms=151"));
        assert_eq!(
            report["failed_witnesses"][0]["source_order"]["bill_at_ms"],
            151
        );
        for bad in [
            "bill_at_ms=150 snapshot_cutoff_ms=151",
            "bill_at_ms=151 snapshot_cutoff_ms=151 secret=payload",
            "bill_at_ms=151 snapshot_cutoff_ms=0",
        ] {
            let output = format!("{heading}NATIVE_FINANCE_SOURCE_ORDER {bad}\n");
            assert!(source_order_failure(&output, test).is_none());
        }
        let conflicting =
            format!("{output}NATIVE_FINANCE_SOURCE_ORDER bill_at_ms=152 snapshot_cutoff_ms=151\n");
        assert!(source_order_failure(&conflicting, test).is_none());
    }

    #[test]
    fn diagnostic_output_is_bounded_to_twelve_rows() {
        let report = json!({"failed_witnesses": (0..30).map(|i| json!({
            "package":"okx-trading-engine",
            "test":format!("valid::witness_{i}"),
            "cause_code":"LIBTEST_FAILED"
        })).collect::<Vec<_>>()});
        let lines = diagnostic_lines(&report);
        assert_eq!(lines.len(), 12);
        assert!(lines[0].contains("valid::witness_0"));
        assert!(lines[11].contains("valid::witness_11"));
    }
}
