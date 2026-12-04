//! Operation-owned, read-only CONTROL status and bounded log observation.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
};

use okx_host_protocol::ResearchRuntimeStatus;

use super::finance_release::FinanceReleaseParity;
use crate::{
    account_catalog::AccountCatalogSummary,
    background_process::hidden_command,
    desired::AgentDesired,
    owner_diagnostics::{EngineEvidence, LauncherEvidence, RuntimeObservation},
    provenance::{InstalledAgentStatus, OwnerReleaseIdentity},
};

const RUNTIME_DIAGNOSTIC_TAIL_BYTES: u64 = 64 * 1024;
const RUNTIME_ROOT: &str = okx_host_launcher::RUNTIME_ROOT;

#[derive(serde::Serialize)]
pub(super) struct StatusWorkspace {
    pub(super) repo_root: &'static str,
    pub(super) repo_present: bool,
    pub(super) repository: &'static str,
    pub(super) head: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) clean: Option<bool>,
    pub(super) origin: Option<String>,
    pub(super) cargo_available: bool,
}

/// Operation-specific CONTROL readback. Internal attestation and admission
/// inspect typed evidence; only the actual wire reply becomes a JSON Value.
#[derive(serde::Serialize)]
pub(crate) struct ControlStatusDetails {
    pub(super) workspace: StatusWorkspace,
    pub(super) installed_agent: crate::provenance::InstalledAgentStatus,
    pub(super) release_parity: FinanceReleaseParity,
    pub(super) research_runtime: Option<ResearchRuntimeStatus>,
    pub(super) owner_diagnostics: RuntimeObservation,
    pub(super) account_catalog: AccountCatalogObservation,
    pub(super) agent_binary_present: bool,
    pub(super) agent_owned_running: bool,
    pub(super) agent_pid: Option<u32>,
    pub(super) agent_incarnation: Option<String>,
    pub(super) agent_desired: AgentDesired,
    pub(super) desired_state_path: PathBuf,
    pub(super) desired_state_error: Option<String>,
    pub(super) job_object_owned: bool,
    pub(super) native_child_control_pipe_attached: bool,
    pub(super) restart_attempt: usize,
    pub(super) retry_in_ms: Option<u128>,
    pub(super) last_reconcile: String,
    pub(super) runtime_diagnostics: RuntimeDiagnostics,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum AccountCatalogObservation {
    Observed(AccountCatalogSummary),
    Unavailable {
        schema: &'static str,
        status: &'static str,
        selectable: bool,
    },
}

impl AccountCatalogObservation {
    pub(super) fn unavailable() -> Self {
        Self::Unavailable {
            schema: "okx.account-catalog/v1",
            status: "CORRUPT_OR_UNAVAILABLE",
            selectable: false,
        }
    }
}

#[derive(serde::Serialize)]
pub(super) struct RuntimeDiagnostics {
    pub(super) engine: RuntimeLogSummary,
}

#[derive(Clone, Debug)]
pub(super) struct AgentLaunchEvidence {
    pub(super) pid: u32,
    pub(super) incarnation: String,
    pub(super) stdout_offset: u64,
    pub(super) stderr_offset: u64,
    pub(super) stdout_health: okx_host_launcher::logging::LogHealth,
    pub(super) stderr_health: okx_host_launcher::logging::LogHealth,
}

/// Immutable facts gathered by the existing process owner. This module owns
/// the public diagnostic projection, not the underlying lifecycle authority.
pub(super) struct StatusFacts<'a> {
    pub(super) workspace: StatusWorkspace,
    pub(super) installed_agent: InstalledAgentStatus,
    pub(super) release_parity: FinanceReleaseParity,
    pub(super) research_runtime: Option<ResearchRuntimeStatus>,
    pub(super) research_identity: Option<OwnerReleaseIdentity>,
    pub(super) account_catalog: AccountCatalogObservation,
    pub(super) agent_binary_present: bool,
    pub(super) agent_owned_running: bool,
    pub(super) agent_pid: Option<u32>,
    pub(super) agent_launch: Option<&'a AgentLaunchEvidence>,
    pub(super) agent_desired: AgentDesired,
    pub(super) desired_state_path: PathBuf,
    pub(super) desired_state_error: Option<String>,
    pub(super) native_child_control_pipe_attached: bool,
    pub(super) restart_attempt: usize,
    pub(super) retry_in_ms: Option<u128>,
    pub(super) last_reconcile: String,
}

pub(super) fn project_status(
    facts: StatusFacts<'_>,
    launcher: &LauncherEvidence,
    controller_sha256: Option<&str>,
) -> ControlStatusDetails {
    let owner_diagnostics = crate::owner_diagnostics::summarize_snapshot(
        launcher,
        controller_sha256,
        &EngineEvidence::from_status(&facts.installed_agent),
        facts.agent_owned_running,
        facts.agent_desired == AgentDesired::Running,
        facts.research_runtime.as_ref(),
        facts.research_identity.as_ref(),
    );
    ControlStatusDetails {
        workspace: facts.workspace,
        installed_agent: facts.installed_agent,
        release_parity: facts.release_parity,
        research_runtime: facts.research_runtime,
        owner_diagnostics,
        account_catalog: facts.account_catalog,
        agent_binary_present: facts.agent_binary_present,
        agent_owned_running: facts.agent_owned_running,
        agent_pid: facts.agent_pid,
        agent_incarnation: facts.agent_launch.map(|e| e.incarnation.clone()),
        agent_desired: facts.agent_desired,
        desired_state_path: facts.desired_state_path,
        desired_state_error: facts.desired_state_error,
        job_object_owned: true,
        native_child_control_pipe_attached: facts.native_child_control_pipe_attached,
        restart_attempt: facts.restart_attempt,
        retry_in_ms: facts.retry_in_ms,
        last_reconcile: facts.last_reconcile,
        runtime_diagnostics: RuntimeDiagnostics {
            engine: runtime_log_summary(facts.agent_launch),
        },
    }
}

fn read_log_tail(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let start = size.saturating_sub(RUNTIME_DIAGNOSTIC_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((size - start) as usize);
    file.read_to_end(&mut bytes)?;
    Ok((size, String::from_utf8_lossy(&bytes).into_owned()))
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
enum RuntimeMailboxIssue {
    Number(u64),
    Text(String),
}

#[derive(serde::Deserialize)]
struct RuntimeEventInput {
    schema: String,
    state: String,
    root: Option<String>,
    mailbox_issue: Option<RuntimeMailboxIssue>,
}

#[derive(serde::Serialize)]
struct RuntimeEvent {
    // Historical producer text, not a current owner readiness assertion.
    state: String,
    root: Option<String>,
    mailbox_issue: Option<RuntimeMailboxIssue>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum RuntimeEventState {
    NotObserved,
    Absent,
    Invalid,
    Observed,
}

#[derive(serde::Serialize)]
struct RuntimeEventObservation {
    runtime_event_state: RuntimeEventState,
    last_runtime_event: Option<RuntimeEvent>,
}

impl RuntimeEventObservation {
    fn without_event(runtime_event_state: RuntimeEventState) -> Self {
        Self {
            runtime_event_state,
            last_runtime_event: None,
        }
    }
}

fn last_runtime_event(stdout: &str) -> RuntimeEventObservation {
    const SCHEMA: &str = "okx.agent.runtime/v1";
    for line in stdout.lines().rev() {
        match serde_json::from_str::<RuntimeEventInput>(line) {
            Ok(value) if value.schema == SCHEMA => {
                if value.state.trim().is_empty() {
                    return RuntimeEventObservation::without_event(RuntimeEventState::Invalid);
                }
                return RuntimeEventObservation {
                    runtime_event_state: RuntimeEventState::Observed,
                    last_runtime_event: Some(RuntimeEvent {
                        state: value.state,
                        root: value.root,
                        mailbox_issue: value.mailbox_issue,
                    }),
                };
            }
            // Only a recognizable historical event is relevant. Never fall
            // through a broken newest event to an older successful event.
            Err(_) if line.contains(SCHEMA) => {
                return RuntimeEventObservation::without_event(RuntimeEventState::Invalid);
            }
            _ => {}
        }
    }
    RuntimeEventObservation::without_event(RuntimeEventState::Absent)
}

// Existing account writer logs this only after the read-only SQLite backup
// has passed quick_check, hashing, durable manifest and atomic publication.
// Surface a bounded, current-process proof through the existing STATUS
// response without exposing database paths or raw log contents.
#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum BackupOutcome {
    Ok,
    Error,
}

#[derive(serde::Serialize)]
struct AccountBackupEvent {
    schema: &'static str,
    elapsed_ms: u64,
    outcome: BackupOutcome,
}

fn latest_account_backup_event(stderr: &str) -> Option<AccountBackupEvent> {
    // Only the most recent event can attest backup health. A malformed last
    // event must NOT fall back to an earlier successful backup.
    let fields = stderr
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("ACCOUNT_SQL_BACKUP_V1 "))?;
    let mut parts = fields.split_ascii_whitespace();
    let elapsed_ms = parts
        .next()?
        .strip_prefix("elapsed_ms=")?
        .parse::<u64>()
        .ok()?;
    let outcome = match parts.next()?.strip_prefix("outcome=")? {
        "ok" => BackupOutcome::Ok,
        "error" => BackupOutcome::Error,
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(AccountBackupEvent {
        schema: "okx.account-backup-event/v1",
        elapsed_ms,
        outcome,
    })
}

fn extract_okx_api_code(line: &str) -> Option<String> {
    if let Some(rest) = line.split("OKX API error ").nth(1) {
        return rest
            .split(':')
            .next()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
    }
    let rest = line.split("code:").nth(1)?;
    let trimmed = rest.trim_start().trim_start_matches('"');
    let end = trimmed.find(['"', ',', '}']).unwrap_or(trimmed.len());
    let code = trimmed[..end].trim();
    (!code.is_empty()).then(|| code.to_owned())
}

fn fixed_error_code(line: &str) -> Option<&'static str> {
    const CODES: &[(&str, &str)] = &[
        ("EmptySourceTimestamp", "empty_source_timestamp"),
        ("UnsupportedInstrumentType", "unsupported_instrument_type"),
        ("MissingRequiredField", "missing_required_field"),
        ("DuplicateInstrument", "duplicate_instrument"),
        (
            "UnsupportedUpcomingParameter",
            "unsupported_upcoming_parameter",
        ),
        ("MalformedUpcomingParameter", "malformed_upcoming_parameter"),
        ("Serialization(", "serialization"),
        ("IdentityNotFound", "identity_not_found"),
        ("InvalidPrivateKeyLength", "invalid_private_key_length"),
        ("GithubTokenNotFound", "github_token_not_found"),
        ("InvalidGithubToken", "invalid_github_token"),
        (
            "DemoOkxCredentialsNotFound",
            "demo_observer_credential_not_found",
        ),
        (
            "InvalidDemoOkxCredentials",
            "invalid_demo_observer_credential",
        ),
        (
            "DemoExecutorOkxCredentialsNotFound",
            "demo_executor_credential_not_found",
        ),
        (
            "InvalidDemoExecutorOkxCredentials",
            "invalid_demo_executor_credential",
        ),
        (
            "DemoMutationAcceptanceRequiresDemoEnvironment",
            "demo_mutation_requires_demo",
        ),
        ("InvalidMailboxIssue", "invalid_mailbox_issue"),
        ("InvalidPollInterval", "invalid_poll_interval"),
    ];
    CODES
        .iter()
        .find_map(|(needle, code)| line.contains(needle).then_some(*code))
}

fn missing_required_field(line: &str) -> Option<&'static str> {
    ["instId", "state", "tickSz", "lotSz", "minSz"]
        .into_iter()
        .find(|field| {
            line.contains(&format!(r#"field: "{field}""#))
                || line.contains(&format!("required field '{field}'"))
        })
}

#[derive(serde::Serialize)]
struct FatalErrorSummary {
    class: &'static str,
    code: Option<&'static str>,
    missing_field: Option<&'static str>,
    okx_api_code: Option<String>,
}

fn fatal_error_summary(stderr: &str) -> Option<FatalErrorSummary> {
    let line = stderr.lines().rev().find(|line| line.contains("Error:"))?;

    let (class, code) = if line.contains("Reference(") || line.contains("reference data error") {
        ("reference_data", fixed_error_code(line))
    } else if line.contains("SecretStore(") || line.contains("native secret store error") {
        ("native_secret_store", Some("secret_store"))
    } else if line.contains("IdentityNotFound")
        || line.contains("InvalidPrivateKeyLength")
        || line.contains("agent identity")
    {
        ("identity", fixed_error_code(line))
    } else if line.contains("GithubTokenNotFound") || line.contains("InvalidGithubToken") {
        ("github_token", fixed_error_code(line))
    } else if line.contains("Github(") || line.contains("GitHub transport error") {
        ("github", None)
    } else if line.contains("Okx(Api")
        || line.contains("OKX API error")
        || line.contains("Api { code:")
    {
        ("okx_api", None)
    } else if line.contains("Okx(Config") || line.contains("configuration error") {
        ("okx_config", None)
    } else if line.contains("Okx(Response") || line.contains("OKX response error") {
        ("okx_response", None)
    } else if line.contains("Okx(Http") || line.contains("HTTP error") || line.contains("Http(") {
        ("http", None)
    } else if line.contains("Json(") || line.contains("JSON error") {
        ("json", None)
    } else if line.contains("Io(") || line.contains("I/O error") {
        ("io", None)
    } else if line.contains("DemoOkxCredentialsNotFound")
        || line.contains("InvalidDemoOkxCredentials")
        || line.contains("DemoExecutorOkxCredentialsNotFound")
        || line.contains("InvalidDemoExecutorOkxCredentials")
    {
        ("demo_credentials", fixed_error_code(line))
    } else if line.contains("DemoMutationAcceptanceRequiresDemoEnvironment")
        || line.contains("InvalidMailboxIssue")
        || line.contains("InvalidPollInterval")
    {
        ("startup_config", fixed_error_code(line))
    } else if line.contains("ResearchSession") || line.contains("research session") {
        ("research_session", None)
    } else {
        ("other", fixed_error_code(line))
    };

    Some(FatalErrorSummary {
        class,
        code,
        missing_field: if code == Some("missing_required_field") {
            missing_required_field(line)
        } else {
            None
        },
        okx_api_code: if class == "okx_api" {
            extract_okx_api_code(line)
        } else {
            None
        },
    })
}

fn read_owned_launch_tail(path: &Path, start_offset: u64) -> Option<(String, bool)> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    // Rotation, replacement, deletion, or truncation invalidates the lease.
    if size < start_offset {
        return None;
    }
    let start = start_offset.max(size.saturating_sub(RUNTIME_DIAGNOSTIC_TAIL_BYTES));
    file.seek(SeekFrom::Start(start)).ok()?;
    let expected_bytes = size - start;
    let mut bytes = Vec::with_capacity(expected_bytes as usize);
    let received_bytes = file.take(expected_bytes).read_to_end(&mut bytes).ok()?;
    if received_bytes as u64 != expected_bytes {
        return None;
    }
    let mut tail = String::from_utf8_lossy(&bytes).into_owned();
    if start > start_offset {
        // A tail can start mid-line. Do not parse such a fragment as an event.
        tail = tail
            .split_once('\n')
            .map_or(String::new(), |(_, rest)| rest.to_owned());
    }
    Some((tail, start == start_offset))
}

#[derive(serde::Serialize)]
struct StartupMarkers {
    reference_registry_ready: bool,
    mailbox_repository_verified: bool,
    observer_credential_missing: bool,
    executor_credential_missing: bool,
}

impl StartupMarkers {
    fn observe(stderr: &str) -> Self {
        Self {
            reference_registry_ready: stderr.contains("reference registry ready"),
            mailbox_repository_verified: stderr.contains("mailbox repository identity verified"),
            observer_credential_missing: stderr.contains(
                "OKX observer credential for the selected environment is not provisioned",
            ),
            executor_credential_missing: stderr.contains(
                "OKX executor credential for the selected environment is not provisioned",
            ),
        }
    }
}

#[derive(serde::Serialize)]
struct LogEvidence {
    scope: &'static str,
    current_process_scoped: bool,
    current_startup_attributed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    complete_since_launch: Option<bool>,
}

#[derive(serde::Serialize)]
struct CurrentLaunchSummary {
    pid: u32,
    log_evidence: LogEvidence,
    #[serde(flatten)]
    runtime_event: RuntimeEventObservation,
    last_account_backup: Option<AccountBackupEvent>,
    startup_markers: Option<StartupMarkers>,
    fatal_error: Option<FatalErrorSummary>,
}

#[derive(serde::Serialize)]
pub(super) struct RuntimeLogSummary {
    root: PathBuf,
    log_evidence: LogEvidence,
    stdout_present: bool,
    stdout_bytes: Option<u64>,
    stderr_present: bool,
    stderr_bytes: Option<u64>,
    #[serde(flatten)]
    runtime_event: RuntimeEventObservation,
    startup_markers: StartupMarkers,
    fatal_error: Option<FatalErrorSummary>,
    current_process: Option<CurrentLaunchSummary>,
}

fn current_launch_summary(root: &Path, launch: &AgentLaunchEvidence) -> CurrentLaunchSummary {
    let stdout = read_owned_launch_tail(&root.join("okx-agent.stdout.log"), launch.stdout_offset);
    let stderr = read_owned_launch_tail(&root.join("okx-agent.stderr.log"), launch.stderr_offset);
    let fully_observed = stdout.as_ref().is_some_and(|(_, complete)| *complete)
        && stderr.as_ref().is_some_and(|(_, complete)| *complete)
        && launch.stdout_health.complete()
        && launch.stderr_health.complete();
    let stdout_text = stdout.as_ref().map_or("", |(text, _)| text.as_str());
    let stderr_text = stderr.as_ref().map_or("", |(text, _)| text.as_str());
    CurrentLaunchSummary {
        pid: launch.pid,
        log_evidence: LogEvidence {
            scope: "owned_launch_file_offsets",
            current_process_scoped: stdout.is_some() && stderr.is_some(),
            current_startup_attributed: fully_observed,
            complete_since_launch: Some(fully_observed),
        },
        // A cropped / rotated log cannot establish absence of an earlier error.
        runtime_event: if fully_observed {
            last_runtime_event(stdout_text)
        } else {
            RuntimeEventObservation::without_event(RuntimeEventState::NotObserved)
        },
        last_account_backup: fully_observed
            .then(|| latest_account_backup_event(stderr_text))
            .flatten(),
        startup_markers: fully_observed.then(|| StartupMarkers::observe(stderr_text)),
        fatal_error: fully_observed
            .then(|| fatal_error_summary(stderr_text))
            .flatten(),
    }
}

fn runtime_log_summary(launch: Option<&AgentLaunchEvidence>) -> RuntimeLogSummary {
    let root = PathBuf::from(RUNTIME_ROOT);
    let mut retained = runtime_log_summary_from_root(root.clone());
    retained.current_process = launch.map(|value| current_launch_summary(&root, value));
    retained
}

fn runtime_log_summary_from_root(root: PathBuf) -> RuntimeLogSummary {
    let stdout = read_log_tail(&root.join("okx-agent.stdout.log")).ok();
    let stderr = read_log_tail(&root.join("okx-agent.stderr.log")).ok();
    let stdout_text = stdout.as_ref().map_or("", |(_, text)| text.as_str());
    let stderr_text = stderr.as_ref().map_or("", |(_, text)| text.as_str());

    RuntimeLogSummary {
        root,
        // Retained logs are never evidence about the current PID or launch.
        log_evidence: LogEvidence {
            scope: "retained_engine_file_tail",
            current_process_scoped: false,
            current_startup_attributed: false,
            complete_since_launch: None,
        },
        stdout_present: stdout.is_some(),
        stdout_bytes: stdout.as_ref().map(|(size, _)| *size),
        stderr_present: stderr.is_some(),
        stderr_bytes: stderr.as_ref().map(|(size, _)| *size),
        runtime_event: if stdout.is_some() {
            last_runtime_event(stdout_text)
        } else {
            RuntimeEventObservation::without_event(RuntimeEventState::NotObserved)
        },
        startup_markers: StartupMarkers::observe(stderr_text),
        fatal_error: fatal_error_summary(stderr_text),
        current_process: None,
    }
}

pub(super) fn command_available(command: &str) -> bool {
    hidden_command(command)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
pub(super) fn empty_runtime_log_fixture() -> RuntimeLogSummary {
    RuntimeLogSummary {
        root: PathBuf::from("runtime"),
        log_evidence: LogEvidence {
            scope: "retained_engine_file_tail",
            current_process_scoped: false,
            current_startup_attributed: false,
            complete_since_launch: None,
        },
        stdout_present: false,
        stdout_bytes: None,
        stderr_present: false,
        stderr_bytes: None,
        runtime_event: RuntimeEventObservation::without_event(
            RuntimeEventState::NotObserved,
        ),
        startup_markers: StartupMarkers::observe(""),
        fatal_error: None,
        current_process: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    #[test]
    fn backup_status_reports_only_valid_current_process_redacted_receipt() {
        let events = concat!(
            "ACCOUNT_SQL_BACKUP_V1 elapsed_ms=1200 outcome=ok\n",
            "ACCOUNT_SQL_BACKUP_V1 elapsed_ms=1510 outcome=error\n",
        );
        let last = latest_account_backup_event(events).expect("backup event");
        let last = serde_json::to_value(last).unwrap();
        assert_eq!(last["schema"], "okx.account-backup-event/v1");
        assert_eq!(last["elapsed_ms"], 1510);
        assert_eq!(last["outcome"], "error");
        assert!(last.get("path").is_none());
        assert!(
            latest_account_backup_event("ACCOUNT_SQL_BACKUP_V1 elapsed_ms=x outcome=ok").is_none()
        );
        assert!(latest_account_backup_event("unrelated stderr").is_none());
        // A damaged latest event can never be hidden by an older PASS.
        assert!(
            latest_account_backup_event(concat!(
                "ACCOUNT_SQL_BACKUP_V1 elapsed_ms=1200 outcome=ok\\n",
                "ACCOUNT_SQL_BACKUP_V1 elapsed_ms=bad outcome=error\\n"
            ))
            .is_none()
        );
        assert!(
            latest_account_backup_event(
                "ACCOUNT_SQL_BACKUP_V1 elapsed_ms=12 outcome=ok unexpected"
            )
            .is_none()
        );
    }

    #[test]
    fn runtime_log_summary_returns_only_structured_bounded_diagnostics() {
        let root = std::env::temp_dir().join(format!(
            "okx-market-runtime-diagnostics-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let stdout = root.join("stdout.log");
        let stderr = root.join("stderr.log");
        fs::write(
            &stdout,
            concat!(
                "noise\n",
                "{\"schema\":\"okx.agent.runtime/v1\",\"state\":\"DEGRADED_MAILBOX\",",
                "\"root\":\"C:\\\\okx-runtime\\\\demo\",\"key_id\":\"agent-key-1\",",
                "\"public_key\":\"public\",\"mailbox_issue\":234}\n"
            ),
        )
        .expect("stdout");
        fs::write(
            &stderr,
            "reference registry ready generation=x instruments=1\nError: Okx(Api { code: \"50101\", message: \"redacted in summary\" })\n",
        )
        .expect("stderr");

        let (_, stdout_tail) = read_log_tail(&stdout).expect("tail");
        let (_, stderr_tail) = read_log_tail(&stderr).expect("tail");
        let observed = last_runtime_event(&stdout_tail);
        assert!(matches!(
            observed.runtime_event_state,
            RuntimeEventState::Observed
        ));
        let event = serde_json::to_value(observed.last_runtime_event.expect("event")).unwrap();
        assert_eq!(event["state"], "DEGRADED_MAILBOX");
        assert_eq!(event["mailbox_issue"], 234);
        assert!(event.get("public_key").is_none());

        let fatal = fatal_error_summary(&stderr_tail).expect("fatal");
        let fatal = serde_json::to_value(fatal).unwrap();
        assert_eq!(fatal["class"], "okx_api");
        assert_eq!(fatal["okx_api_code"], "50101");
        assert!(!fatal.to_string().contains("redacted in summary"));

        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn retained_log_error_cannot_be_misreported_as_current_runtime_failure() {
        let root = std::env::temp_dir().join(format!(
            "okx-retained-log-provenance-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        fs::write(
            root.join("okx-agent.stdout.log"),
            "{\"schema\":\"okx.agent.runtime/v1\",\"state\":\"READY\"}\n",
        )
        .expect("stdout");
        fs::write(
            root.join("okx-agent.stderr.log"),
            "Error: Reference(MissingRequiredField { instrument_id: \"NO_EXCHANGE_MUTATION\", field: \"instId\" })\n",
        )
        .expect("stderr");

        let summary = runtime_log_summary_from_root(root.clone());
        let summary = serde_json::to_value(summary).unwrap();
        assert_eq!(
            summary["log_evidence"]["scope"],
            "retained_engine_file_tail"
        );
        assert_eq!(summary["log_evidence"]["current_process_scoped"], false);
        assert_eq!(summary["log_evidence"]["current_startup_attributed"], false);
        assert_eq!(summary["last_runtime_event"]["state"], "READY");
        assert_eq!(summary["fatal_error"]["code"], "missing_required_field");
        assert_eq!(summary["fatal_error"]["missing_field"], "instId");
        assert!(!summary.to_string().contains("NO_EXCHANGE_MUTATION"));

        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn current_launch_diagnostics_exclude_history_and_fail_closed_on_log_loss() {
        let root = std::env::temp_dir().join(format!(
            "okx-owned-launch-diagnostics-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let stdout = root.join("okx-agent.stdout.log");
        let stderr = root.join("okx-agent.stderr.log");
        fs::write(
            &stdout,
            "{\"schema\":\"okx.agent.runtime/v1\",\"state\":\"READY\"}\n",
        )
        .expect("stdout");
        fs::write(
            &stderr,
            "Error: Reference(MissingRequiredField { instrument_id: \"OLD\", field: \"instId\" })\n",
        )
        .expect("old stderr");
        let launch = AgentLaunchEvidence {
            pid: 321,
            incarnation: "ctl_00000000000000000000000000000001".into(),
            stdout_offset: fs::metadata(&stdout).expect("stdout metadata").len(),
            stderr_offset: fs::metadata(&stderr).expect("stderr metadata").len(),
            stdout_health: Default::default(),
            stderr_health: Default::default(),
        };
        fs::OpenOptions::new()
            .append(true)
            .open(&stderr)
            .expect("stderr append")
            .write_all(b"reference registry ready\n")
            .expect("new stderr");

        let fresh = current_launch_summary(&root, &launch);
        let fresh = serde_json::to_value(fresh).unwrap();
        assert_eq!(fresh["pid"], 321);
        assert_eq!(fresh["log_evidence"]["complete_since_launch"], true);
        assert_eq!(fresh["startup_markers"]["reference_registry_ready"], true);
        assert!(fresh["fatal_error"].is_null());
        assert_eq!(fresh["runtime_event_state"], "ABSENT");
        assert!(fresh["last_runtime_event"].is_null());
        assert!(!fresh.to_string().contains("OLD"));
        // The previously accepted retained profile diagnostics are still visible
        // as historical, separately labelled evidence.
        let retained = runtime_log_summary_from_root(root.clone());
        let retained = serde_json::to_value(retained).unwrap();
        assert_eq!(retained["fatal_error"]["missing_field"], "instId");
        assert_eq!(retained["log_evidence"]["current_process_scoped"], false);
        assert_eq!(retained["runtime_event_state"], "OBSERVED");
        assert_eq!(retained["last_runtime_event"]["state"], "READY");

        fs::OpenOptions::new()
            .append(true)
            .open(&stderr)
            .expect("stderr append")
            .write_all(
                b"Error: Reference(MissingRequiredField { instrument_id: \"PRIVATE\", field: \"tickSz\" })\n",
            )
            .expect("new fatal");
        let failed = current_launch_summary(&root, &launch);
        let failed = serde_json::to_value(failed).unwrap();
        assert_eq!(failed["fatal_error"]["missing_field"], "tickSz");
        assert!(!failed.to_string().contains("PRIVATE"));

        fs::write(&stderr, b"x").expect("rotated");
        let unavailable = current_launch_summary(&root, &launch);
        let unavailable = serde_json::to_value(unavailable).unwrap();
        assert_eq!(unavailable["log_evidence"]["complete_since_launch"], false);
        assert!(unavailable["startup_markers"].is_null());
        assert!(unavailable["fatal_error"].is_null());
        assert_eq!(unavailable["runtime_event_state"], "NOT_OBSERVED");
        assert!(unavailable["last_runtime_event"].is_null());

        // The bounded tail cannot claim to cover the complete startup.
        let oversized = launch.stderr_offset + RUNTIME_DIAGNOSTIC_TAIL_BYTES + 8;
        fs::write(&stderr, vec![b'x'; oversized as usize]).expect("oversized");
        let truncated = current_launch_summary(&root, &launch);
        let truncated = serde_json::to_value(truncated).unwrap();
        assert_eq!(truncated["log_evidence"]["complete_since_launch"], false);
        assert!(truncated["fatal_error"].is_null());
        assert_eq!(truncated["runtime_event_state"], "NOT_OBSERVED");
        assert!(truncated["last_runtime_event"].is_null());

        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn fatal_error_summary_classifies_early_startup_variants_without_messages() {
        let cases = [
            (
                "Error: Reference(MissingRequiredField { instrument_id: \"secret\", field: \"ctVal\" })",
                "reference_data",
                Some("missing_required_field"),
            ),
            (
                "Error: SecretStore(\"sensitive platform text\")",
                "native_secret_store",
                Some("secret_store"),
            ),
            (
                "Error: IdentityNotFound(\"agent-key-1\")",
                "identity",
                Some("identity_not_found"),
            ),
            (
                "Error: GithubTokenNotFound",
                "github_token",
                Some("github_token_not_found"),
            ),
            (
                "Error: DemoExecutorOkxCredentialsNotFound",
                "demo_credentials",
                Some("demo_executor_credential_not_found"),
            ),
            (
                "Error: DemoMutationAcceptanceRequiresDemoEnvironment",
                "startup_config",
                Some("demo_mutation_requires_demo"),
            ),
        ];

        for (line, class, code) in cases {
            let summary = fatal_error_summary(line).expect("summary");
            let summary = serde_json::to_value(summary).unwrap();
            assert_eq!(summary["class"], class);
            assert_eq!(summary["code"].as_str(), code);
            assert!(!summary.to_string().contains("sensitive platform text"));
            assert!(!summary.to_string().contains("instrument_id"));
            assert!(!summary.to_string().contains("agent-key-1"));
        }
    }
    #[test]
    fn missing_required_field_diagnostic_exposes_only_allowlisted_schema_field() {
        let summary = fatal_error_summary(
            r#"Error: Reference(MissingRequiredField { instrument_id: "SENSITIVE-ID", field: "tickSz" })"#,
        )
        .expect("summary");
        let summary = serde_json::to_value(summary).unwrap();

        assert_eq!(summary["class"], "reference_data");
        assert_eq!(summary["code"], "missing_required_field");
        assert_eq!(summary["missing_field"], "tickSz");
        assert!(!summary.to_string().contains("SENSITIVE-ID"));

        let unknown = fatal_error_summary(
            r#"Error: Reference(MissingRequiredField { instrument_id: "SENSITIVE-ID", field: "futureField" })"#,
        )
        .expect("summary");
        let unknown = serde_json::to_value(unknown).unwrap();
        assert!(unknown["missing_field"].is_null());
        assert!(!unknown.to_string().contains("futureField"));
    }
}

#[cfg(test)]
mod runtime_event_evidence_tests {
    use super::*;

    #[test]
    fn newest_recognized_malformed_event_cannot_attest_earlier_ready() {
        let ready = r#"{"schema":"okx.agent.runtime/v1","state":"READY"}"#;
        for invalid in [
            r#"{"schema":"okx.agent.runtime/v1","state":false}"#,
            r#"{"schema":"okx.agent.runtime/v1","state":null}"#,
            r#"{"schema":"okx.agent.runtime/v1","state":"#,
            r#"{"schema":"okx.agent.runtime/v1"}"#,
            r#"{"schema":"okx.agent.runtime/v1","state":" "}"#,
        ] {
            let observation = last_runtime_event(&format!("{ready}\n{invalid}\n"));
            assert!(matches!(
                observation.runtime_event_state,
                RuntimeEventState::Invalid
            ));
            assert!(observation.last_runtime_event.is_none());
        }
        let observation = last_runtime_event(&format!(
            "{ready}\n{}\nnoise",
            r#"{"schema":"foreign/v1","state":"READY"}"#
        ));
        assert!(matches!(
            observation.runtime_event_state,
            RuntimeEventState::Observed
        ));
        assert_eq!(observation.last_runtime_event.unwrap().state, "READY");
        let missing = last_runtime_event("noise");
        assert!(matches!(
            missing.runtime_event_state,
            RuntimeEventState::Absent
        ));
        assert!(missing.last_runtime_event.is_none());
    }
}
