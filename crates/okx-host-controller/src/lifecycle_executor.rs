use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use okx_host_launcher::LauncherSlotState;
use okx_host_protocol::{HostControlOperation, ResearchRuntimeStatus};
use okx_ipc_contracts::{
    NATIVE_CHILD_CONTROL_MAX_BYTES, NATIVE_CHILD_CONTROL_PREFIX, NATIVE_CHILD_CONTROL_SCHEMA_V1,
    NativeChildOperation, NativeChildReply, NativeChildRequest,
    storage_receipts::{AccountBackupReceipt, AccountRestoreReceipt},
};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::{
    HostControlError, HostControlResult,
    account_catalog::{AccountCatalogStore, AccountCatalogSummary},
    artifact,
    auth::load_native_github_token,
    autostart,
    background_process::hidden_command,
    controller_update,
    desired::{AgentDesired, AgentDesiredState, DesiredStateStore},
    job::AgentJob,
    owner_diagnostics::{EngineEvidence, LauncherEvidence, RuntimeObservation},
    provenance::{InstalledAgentProvenance, InstalledAgentProvenanceStore},
    research_supervisor::ResearchSupervisor,
};

mod contracts;
use contracts::*;
pub use contracts::{BootstrapInstallReceipt, ControllerRecoveryReceipt};

const CANONICAL_ROOT: &str = okx_host_launcher::WORKSPACE_ROOT;
const RUNTIME_ROOT: &str = okx_host_launcher::RUNTIME_ROOT;
const AGENT_MAILBOX_ISSUE: &str = "10";
const AGENT_CLOUDFLARE_WS_URL: &str = "wss://okx-cloudflare-mcp.okx-794.workers.dev/runtime";
const AGENT_CLOUDFLARE_RUNTIME_ID: &str = "windows-primary";
const HOST_CONTROL_CAPABILITIES_SCHEMA_V1: &str = "okx.host-control.capabilities/v1";
const HEALTHY_AGENT_SECS: u64 = 30;
const RESTART_BACKOFF_SECS: [u64; 5] = [1, 5, 15, 30, 60];
const WORKSPACE_STATUS_MAX_CHANGES: usize = 16;
const WORKSPACE_STATUS_MAX_CHANGE_BYTES: usize = 512;
const RUNTIME_DIAGNOSTIC_TAIL_BYTES: u64 = 64 * 1024;
const NATIVE_INITIALIZATION_TIMEOUT: Duration = Duration::from_secs(300);
const ENGINE_CONTRACT_TIMEOUT: Duration = Duration::from_secs(5);
const NATIVE_CREDENTIAL_TIMEOUT: Duration = Duration::from_secs(15);
const NATIVE_IDENTITY_TIMEOUT: Duration = Duration::from_secs(15);
const WORKSPACE_TEST_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
const LOG_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const CHILD_REAP_GRACE: Duration = Duration::from_secs(1);
#[cfg(windows)]
const NATIVE_JOB_ACCOUNTING_GRACE: Duration = Duration::from_millis(500);
const NATIVE_REPLY_MAX_BYTES: u64 = 4096;
const IDENTITY_PROBE_SCHEMA_V1: &str = "okx.agent.identity-probe/v1";
const FINANCE_INSTALLATION_SCHEMA_VERSION: u32 = 8;

/// Fixed, operation-owned WorkspaceStatus projection. All git observations
/// remain in the existing CONTROL owner; JSON is produced only at the public
/// `HostControlResult.details` boundary.
#[derive(Debug, serde::Serialize)]
pub(crate) struct WorkspaceStatusDetails {
    repo_root: &'static str,
    branch: String,
    head: String,
    origin_main: String,
    divergence_left_right: String,
    clean: bool,
    changes_total: usize,
    changes_returned: usize,
    changes: Vec<String>,
    changes_truncated: bool,
}

/// Native identity is an operation-specific immutable public projection.
/// Strict native validation precedes the JSON `HostControlResult.details` boundary.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum IdentityDisposition {
    Existing,
    Created,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct IdentityInitializationDetails {
    disposition: IdentityDisposition,
    identity: NativeAgentIdentity,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct AgentIdentityDetails {
    identity: NativeAgentIdentity,
}

#[derive(Debug, serde::Serialize)]
struct FinanceReleaseParity {
    schema: &'static str,
    state: FinanceParityState,
    source_tree: Option<String>,
    blockers: Vec<FinanceParityBlocker>,
    process_recovery_permitted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum FinanceParityState {
    Matched,
    Blocked,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum FinanceParityBlocker {
    AgentBinaryOrProvenanceUnverified,
    ActiveControllerUnverified,
    ControllerActivationIncomplete,
    ControllerAgentSourceTreeMismatch,
    RunningControllerBinaryMismatch,
}

impl FinanceReleaseParity {
    fn matched(&self) -> bool {
        self.state == FinanceParityState::Matched
    }
}

#[derive(serde::Serialize)]
struct StatusWorkspace {
    repo_root: &'static str,
    repo_present: bool,
    repository: &'static str,
    head: Option<String>,
    branch: Option<String>,
    clean: Option<bool>,
    origin: Option<String>,
    cargo_available: bool,
}

/// Operation-specific CONTROL readback. Internal attestation and admission
/// inspect typed evidence; only the actual wire reply becomes a JSON Value.
#[derive(serde::Serialize)]
pub(crate) struct ControlStatusDetails {
    workspace: StatusWorkspace,
    installed_agent: crate::provenance::InstalledAgentStatus,
    release_parity: FinanceReleaseParity,
    research_runtime: Option<ResearchRuntimeStatus>,
    owner_diagnostics: RuntimeObservation,
    account_catalog: AccountCatalogObservation,
    agent_binary_present: bool,
    agent_owned_running: bool,
    agent_pid: Option<u32>,
    agent_incarnation: Option<String>,
    agent_desired: AgentDesired,
    desired_state_path: PathBuf,
    desired_state_error: Option<String>,
    job_object_owned: bool,
    native_child_control_pipe_attached: bool,
    restart_attempt: usize,
    retry_in_ms: Option<u128>,
    last_reconcile: String,
    runtime_diagnostics: RuntimeDiagnostics,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum AccountCatalogObservation {
    Observed(AccountCatalogSummary),
    Unavailable {
        schema: &'static str,
        status: &'static str,
        selectable: bool,
    },
}

impl AccountCatalogObservation {
    fn unavailable() -> Self {
        Self::Unavailable {
            schema: "okx.account-catalog/v1",
            status: "CORRUPT_OR_UNAVAILABLE",
            selectable: false,
        }
    }
}

#[derive(serde::Serialize)]
struct RuntimeDiagnostics {
    engine: RuntimeLogSummary,
}

#[derive(serde::Serialize)]
pub(crate) struct TransportStatusDetails {
    host: ControlStatusDetails,
    identity: NativeAgentIdentity,
    autostart: autostart::AutostartStatus,
    controller_update: okx_host_launcher::LauncherStatus,
    controller_capabilities: ControllerCapabilities,
}

/// Closed native CONTROL operation results, including privileged receipts.
#[derive(serde::Serialize)]
#[serde(untagged)]
pub(crate) enum LifecycleResult {
    Status(Box<ControlStatusDetails>),
    Research(Box<ResearchRuntimeStatus>),
    Catalog(crate::account_catalog::AccountCatalogStatus),
    Sync(SyncDetails),
    Launcher(Box<okx_host_launcher::LauncherStatus>),
    Abort(okx_host_launcher::AbortUpdateReceipt),
    Workspace(WorkspaceStatusDetails),
    WorkspaceTest(WorkspaceTestDetails),
    InitIdentity(IdentityInitializationDetails),
    Identity(AgentIdentityDetails),
    Credential(CredentialReceipt),
    RuntimeCredential(RuntimeCredentialReceipt),
    AgentLifecycle(AgentLifecycleDetails),
    Initialization(InitializationReceipt),
    Storage(StorageReceipt),
    Autostart(autostart::AutostartStatus),
    AcceptanceKill(AcceptanceKillDetails),
    ActivationFailureArm(okx_host_launcher::ActivationFailureArmReceipt),
    Transport(Box<TransportStatusDetails>),
    DeployAgent(artifact::DeployAgentReceipt),
    DeployResearch(Box<artifact::DeployResearchReceipt>),
    InstallLauncher(artifact::InstallLauncherRootReceipt),
    UpgradeLauncher(artifact::UpgradeLauncherRootReceipt),
    StageController(okx_host_launcher::StageUpdateReceipt),
    Handoff(Box<okx_host_launcher::HandoffReceipt>),
    AutostartRun(autostart::AutostartRunReceipt),
    AcceptanceCrash(AcceptanceCrashReceipt),
}

#[derive(serde::Serialize)]
pub(crate) struct AcceptanceCrashReceipt {
    pub(crate) autostart_policy_valid: bool,
    pub(crate) crash_after_terminal_ack: bool,
}

impl LifecycleResult {
    pub(crate) fn into_details(self) -> HostControlResult<Value> {
        // A storage command may already have taken effect.
        let irreversible = matches!(&self, Self::Initialization(_) | Self::Storage(_));
        serde_json::to_value(self).map_err(|error| {
            if irreversible {
                HostControlError::NativeStorageOutcomeUnknown
            } else {
                error.into()
            }
        })
    }
}

#[derive(serde::Serialize)]
struct DirectTransportCapabilities {
    configured: bool,
    runtime_id: &'static str,
    ws_url: &'static str,
    github_fallback_preserved: bool,
}

#[derive(serde::Serialize)]
struct EngineCapabilities {
    runtime_root: &'static str,
    mailbox_issue: u64,
    cloudflare_attached: bool,
    single_owner: bool,
}

#[derive(serde::Serialize)]
struct ControllerCapabilities {
    schema: &'static str,
    verified_self_update: bool,
    bounded_control_results: bool,
    bounded_workspace_status: bool,
    self_update_acceptance_marker: &'static str,
    scheduler_action_handoff: bool,
    transient_activator_handoff: bool,
    immutable_launcher_root: bool,
    controller_self_overwrite: bool,
    scheduler_mutation_during_update: bool,
    abort_controller_update: bool,
    acceptance_fail_next_controller_activation: bool,
    background_process_windows: &'static str,
    launcher_console_subsystem: bool,
    remote_launcher_root_upgrade: bool,
    launcher: okx_host_launcher::LauncherStatus,
    cloudflare_direct_transport: DirectTransportCapabilities,
    engine: EngineCapabilities,
}

impl ControllerCapabilities {
    fn new(launcher: okx_host_launcher::LauncherStatus) -> Self {
        Self {
            schema: HOST_CONTROL_CAPABILITIES_SCHEMA_V1,
            verified_self_update: true,
            bounded_control_results: true,
            bounded_workspace_status: true,
            self_update_acceptance_marker: "production-baseline-v1",
            scheduler_action_handoff: false,
            transient_activator_handoff: false,
            immutable_launcher_root: true,
            controller_self_overwrite: false,
            scheduler_mutation_during_update: false,
            abort_controller_update: true,
            acceptance_fail_next_controller_activation: true,
            background_process_windows: "CREATE_NO_WINDOW",
            launcher_console_subsystem: false,
            remote_launcher_root_upgrade: true,
            launcher,
            cloudflare_direct_transport: DirectTransportCapabilities {
                configured: true,
                runtime_id: AGENT_CLOUDFLARE_RUNTIME_ID,
                ws_url: AGENT_CLOUDFLARE_WS_URL,
                github_fallback_preserved: true,
            },
            engine: EngineCapabilities {
                runtime_root: RUNTIME_ROOT,
                mailbox_issue: 10,
                cloudflare_attached: true,
                single_owner: true,
            },
        }
    }
}

/// Native initialization is a potentially irreversible storage mutation.
/// Accept only the exact operation-specific Engine receipt before publishing
/// its unchanged JSON shape in `HostControlResult.details`.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum NativeInitializationStatus {
    Completed,
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct NativeFinanceInitializationReceipt {
    installation_id: String,
    initialize_request_id: String,
    request_sha256: String,
    source_tree: String,
    created_at_ms: i64,
    schema_version: u32,
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeInstallationInitializationReceipt {
    status: NativeInitializationStatus,
    installation_id: String,
    operation_id: String,
    release: String,
    finance: NativeFinanceInitializationReceipt,
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeAccountInitializationReceipt {
    status: NativeInitializationStatus,
    installation_id: String,
    operation_id: String,
    release: String,
    account_key: String,
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum InitializationReceipt {
    Account(NativeAccountInitializationReceipt),
    Installation(NativeInstallationInitializationReceipt),
}

#[derive(Debug, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum StorageReceipt {
    Backup(AccountBackupReceipt),
    Restore(AccountRestoreReceipt),
}

fn parse_native_initialization_receipt(
    bytes: &[u8],
    account: Option<&str>,
    installation: &str,
    release: &str,
    operation: &str,
) -> HostControlResult<InitializationReceipt> {
    // Unknown or malformed outcomes are never downgraded to retryable errors.
    // In particular, account and installation receipts have different fields.
    if let Some(key) = account {
        let receipt: NativeAccountInitializationReceipt = serde_json::from_slice(bytes)
            .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
        if receipt.installation_id != installation
            || receipt.operation_id != operation
            || receipt.release != release
            || receipt.account_key != key
        {
            return Err(HostControlError::NativeStorageOutcomeUnknown);
        }
        Ok(InitializationReceipt::Account(receipt))
    } else {
        let receipt: NativeInstallationInitializationReceipt = serde_json::from_slice(bytes)
            .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
        if receipt.installation_id != installation
            || receipt.operation_id != operation
            || receipt.release != release
            || receipt.finance.installation_id != installation
            || receipt.finance.initialize_request_id != operation
            || receipt.finance.source_tree != release
            || receipt.finance.schema_version != FINANCE_INSTALLATION_SCHEMA_VERSION
            || receipt.finance.created_at_ms <= 0
            || receipt.finance.request_sha256.len() != 64
            || !receipt
                .finance
                .request_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(HostControlError::NativeStorageOutcomeUnknown);
        }
        Ok(InitializationReceipt::Installation(receipt))
    }
}

/// A stopped Native storage operation has already crossed an irreversible
/// process boundary. Decode its exact operation-owned receipt once and fail
/// closed if any owner identity or field disagrees; never repeat the command
/// to discover whether it took effect.
fn parse_native_storage_receipt(
    bytes: &[u8],
    command_name: &str,
    installation: &str,
    expected_release: &str,
    account_key: &str,
    operation_id: Option<&str>,
) -> HostControlResult<StorageReceipt> {
    match (command_name, operation_id) {
        ("backup-account", None) => {
            let receipt: AccountBackupReceipt = serde_json::from_slice(bytes)
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
            if !receipt.valid_for(installation, expected_release, account_key) {
                return Err(HostControlError::NativeStorageOutcomeUnknown);
            }
            Ok(StorageReceipt::Backup(receipt))
        }
        ("restore-account", Some(operation_id)) => {
            let receipt: AccountRestoreReceipt = serde_json::from_slice(bytes)
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
            if !receipt.valid_for(installation, expected_release, account_key, operation_id) {
                return Err(HostControlError::NativeStorageOutcomeUnknown);
            }
            // The original restore wire intentionally has no snapshot_id.
            // Its SQLite/manifest binding is proved by the Engine owner;
            // CONTROL must not infer that missing field from a success flag.
            Ok(StorageReceipt::Restore(receipt))
        }
        _ => Err(HostControlError::NativeStorageOutcomeUnknown),
    }
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct NativeAgentIdentity {
    schema: String,
    key_id: String,
    public_key: String,
}

impl NativeAgentIdentity {
    fn verified(&self) -> bool {
        self.schema == "okx.agent.identity/v1"
            && self.key_id == "agent-key-1"
            && !self.public_key.is_empty()
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "state", deny_unknown_fields)]
enum NativeIdentityProbe {
    #[serde(rename = "PRESENT")]
    Present {
        schema: String,
        identity: NativeAgentIdentity,
    },
    #[serde(rename = "MISSING")]
    Missing { schema: String },
}

fn parse_identity_probe(bytes: &[u8]) -> HostControlResult<Option<NativeAgentIdentity>> {
    let probe: NativeIdentityProbe = serde_json::from_slice(bytes).map_err(|_| {
        HostControlError::ArtifactVerification("native identity probe response invalid")
    })?;
    match probe {
        NativeIdentityProbe::Missing { schema } if schema == IDENTITY_PROBE_SCHEMA_V1 => Ok(None),
        NativeIdentityProbe::Present { schema, identity }
            if schema == IDENTITY_PROBE_SCHEMA_V1 && identity.verified() =>
        {
            Ok(Some(identity))
        }
        _ => Err(HostControlError::ArtifactVerification(
            "native identity probe response invalid",
        )),
    }
}

fn validate_engine_contract(bytes: &[u8]) -> HostControlResult<()> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RuntimeContract<'a> {
        schema: &'a str,
        runtime_owner: &'a str,
        research_child: bool,
    }
    let contract: RuntimeContract<'_> =
        serde_json::from_slice(bytes).map_err(|_| HostControlError::IndependentEngineRequired)?;
    if contract.schema != "okx.engine.runtime-contract/v1"
        || contract.runtime_owner != "engine"
        || contract.research_child
    {
        return Err(HostControlError::IndependentEngineRequired);
    }
    Ok(())
}

fn inspect_engine_contract(binary: &Path) -> HostControlResult<()> {
    let bytes = bounded_native_output(
        hidden_command(binary)
            .arg("runtime-contract")
            .stdin(Stdio::null()),
        ENGINE_CONTRACT_TIMEOUT,
    )
    .map_err(|_| HostControlError::IndependentEngineRequired)?;
    validate_engine_contract(&bytes)
}

/// Termination is best effort. A finite reap prevents an OS cleanup failure
/// from turning an already uncertain native outcome into a host hang.
fn terminate_owned_child(child: &mut Child, job: &AgentJob) {
    let _ = job.terminate();
    let _ = child.kill();
    // Cleanup must not reintroduce an unlimited wait if the OS refuses to
    // terminate the process. Child and Job handles are then simply dropped.
    let reap_deadline = Instant::now() + CHILD_REAP_GRACE;
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= reap_deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_owned_child(
    child: &mut Child,
    job: &AgentJob,
    timeout: Duration,
) -> HostControlResult<Option<ExitStatus>> {
    let millis: u32 = timeout
        .as_millis()
        .try_into()
        .map_err(|_| HostControlError::ControlResponseBudgetInvariant)?;
    if millis == 0 {
        return Err(HostControlError::ControlResponseBudgetInvariant);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        let outcome = unsafe { WaitForSingleObject(child.as_raw_handle() as _, millis) };
        if outcome == WAIT_OBJECT_0
            && let Ok(status) = child.wait()
        {
            return Ok(Some(status));
        }
    }
    #[cfg(not(windows))]
    {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(Some(status)),
                Err(_) => break,
                Ok(None) if Instant::now() >= deadline => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
    terminate_owned_child(child, job);
    Ok(None)
}

/// A signaled process handle can precede the Job's final ActiveProcesses=0
/// accounting update on Windows. Keep the containment proof, but allow that
/// bounded kernel bookkeeping delay before treating the receipt as uncertain.
#[cfg(windows)]
fn native_job_empty_after_exit(job: &AgentJob) -> bool {
    let deadline = Instant::now() + NATIVE_JOB_ACCOUNTING_GRACE;
    loop {
        if job.is_empty().unwrap_or(false) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One native receipt with explicit exit status. Read-only callers may
/// distinguish a failed command; mutating callers require proven success.
fn bounded_native_status_output(
    command: &mut Command,
    timeout: Duration,
) -> HostControlResult<(ExitStatus, Vec<u8>)> {
    #[cfg(not(windows))]
    {
        let _ = (command, timeout);
        Err(HostControlError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        // Validate the deadline before creating a receipt or spawning a child.
        if timeout.is_zero() || timeout.as_millis() > u32::MAX as u128 {
            return Err(HostControlError::ControlResponseBudgetInvariant);
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|error| HostControlError::Random(error.to_string()))?;
        let token = nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let output_path = std::env::temp_dir().join(format!(
            "okx-native-operation-{}-{token}.receipt",
            std::process::id()
        ));
        let mut receipt = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&output_path)?;
        let result = (|| -> HostControlResult<(ExitStatus, Vec<u8>)> {
            let job = AgentJob::new()?;
            let mut child = command
                .stdin(Stdio::null())
                .stdout(Stdio::from(receipt.try_clone()?))
                .stderr(Stdio::null())
                .spawn()?;
            // Spawn already happened: even failed Job assignment may follow a
            // credential/SQL side effect, so this is never a retryable error.
            job.assign(&mut child)
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
            let status = wait_owned_child(&mut child, &job, timeout)?
                .ok_or(HostControlError::NativeStorageOutcomeUnknown)?;
            if !native_job_empty_after_exit(&job) {
                let _ = job.terminate();
                return Err(HostControlError::NativeStorageOutcomeUnknown);
            }
            if receipt
                .metadata()
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?
                .len()
                > NATIVE_REPLY_MAX_BYTES
            {
                return Err(HostControlError::NativeStorageOutcomeUnknown);
            }
            receipt
                .rewind()
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
            let mut bytes = Vec::new();
            receipt
                .read_to_end(&mut bytes)
                .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
            Ok((status, bytes))
        })();
        drop(receipt);
        // A temporary output receipt is never an owner/replay marker.
        let _ = fs::remove_file(output_path);
        result
    }
}

fn bounded_native_output(command: &mut Command, timeout: Duration) -> HostControlResult<Vec<u8>> {
    let (status, bytes) = bounded_native_status_output(command, timeout)?;
    if !status.success() {
        return Err(HostControlError::NativeStorageOutcomeUnknown);
    }
    Ok(bytes)
}

fn bounded_native_identity_output(
    command: &mut Command,
    timeout: Duration,
) -> HostControlResult<Vec<u8>> {
    let (status, bytes) = bounded_native_status_output(command, timeout)?;
    if !status.success() {
        return Err(HostControlError::CommandFailed("okx-trading-engine"));
    }
    Ok(bytes)
}

/// Credential bytes enter a verified native child only after CONTROL assigns
/// its Job. No shell, argv, inherited output or unbounded child wait is used.
fn bounded_native_secret_input(
    command: &mut Command,
    secret: &[u8],
    timeout: Duration,
) -> HostControlResult<()> {
    #[cfg(not(windows))]
    {
        let _ = (command, secret, timeout);
        Err(HostControlError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        let millis: u32 = timeout
            .as_millis()
            .try_into()
            .map_err(|_| HostControlError::ControlResponseBudgetInvariant)?;
        // A short bounded write fits in the Windows anonymous stdin pipe even
        // when a broken child never starts reading from it.
        if millis == 0 || secret.is_empty() || secret.len() > 1024 {
            return Err(HostControlError::ControlResponseBudgetInvariant);
        }
        let job = AgentJob::new()?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        job.assign(&mut child)?;

        let write = (|| -> io::Result<()> {
            let mut input = child.stdin.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "native credential stdin missing")
            })?;
            input.write_all(secret)?;
            input.write_all(b"\n")
        })();
        if write.is_err() {
            terminate_owned_child(&mut child, &job);
            // Child may have consumed some or all of the credential before
            // closing stdin; a failed write is not proof of no external effect.
            return Err(HostControlError::NativeStorageOutcomeUnknown);
        }

        // The child already received the secret. Even a failed native wait or
        // exit-status read leaves the external outcome unknown.
        let status = wait_owned_child(&mut child, &job, timeout)?;
        if !status.is_some_and(|status| status.success()) || !job.is_empty().unwrap_or(false) {
            terminate_owned_child(&mut child, &job);
            return Err(HostControlError::NativeStorageOutcomeUnknown);
        }
        Ok(())
    }
}

const ALLOWED_REMOTES: &[&str] = &[
    "https://github.com/iamaman11/okx",
    "https://github.com/iamaman11/okx.git",
];

#[derive(Clone, Debug)]
struct AgentLaunchEvidence {
    pid: u32,
    incarnation: String,
    stdout_offset: u64,
    stderr_offset: u64,
    stdout_health: okx_host_launcher::logging::LogHealth,
    stderr_health: okx_host_launcher::logging::LogHealth,
}

struct NativeChildPipe {
    input: ChildStdin,
    replies: Receiver<NativeChildReply>,
}

pub struct HostExecutor {
    native_child_pipe: Option<NativeChildPipe>,
    repo_root: PathBuf,
    runtime_root: PathBuf,
    agent_child: Option<Child>,
    agent_started_at: Option<Instant>,
    agent_launch: Option<AgentLaunchEvidence>,
    agent_job: AgentJob,
    research: ResearchSupervisor,
    desired_store: DesiredStateStore,
    desired_agent: AgentDesired,
    desired_error: Option<String>,
    restart_attempt: usize,
    next_restart_at: Option<Instant>,
    last_reconcile: String,
}

impl HostExecutor {
    /// Handoff exits CONTROL and closes its kill-on-close Windows Job handles.
    /// Reject before staging an activation ACK if either independently owned
    /// child or its desired state could be interrupted/restarted by that exit.
    /// The single CONTROL owner loop serializes this check and handoff.
    pub fn ensure_quiescent_controller_handoff(&self) -> HostControlResult<()> {
        if self.desired_error.is_some()
            || self.desired_agent != AgentDesired::Stopped
            || self.agent_child.is_some()
            || self.native_child_pipe.is_some()
            || !self.agent_job.is_empty()?
        {
            return Err(HostControlError::ControllerHandoffNotQuiescent);
        }
        self.research.ensure_stopped_for_controller_handoff()
    }

    /// Independent read-only observation. Keep the supervisor private: callers
    /// cannot use this witness channel to start, stop or reconcile Research.
    pub fn observe_research_read_only(&mut self) -> HostControlResult<ResearchRuntimeStatus> {
        self.research.status_snapshot()
    }

    pub fn canonical() -> HostControlResult<Self> {
        Self::with_lifecycle(
            PathBuf::from(RUNTIME_ROOT),
            DesiredStateStore::canonical(),
            ResearchSupervisor::canonical()?,
        )
    }

    fn with_lifecycle(
        runtime_root: PathBuf,
        desired_store: DesiredStateStore,
        research: ResearchSupervisor,
    ) -> HostControlResult<Self> {
        let (desired_state, desired_error) = match desired_store.load() {
            Ok(desired) => (desired, None),
            Err(error) => (AgentDesiredState::stopped(), Some(error.to_string())),
        };

        Ok(Self {
            native_child_pipe: None,
            repo_root: PathBuf::from(CANONICAL_ROOT),
            runtime_root,
            agent_child: None,
            agent_started_at: None,
            agent_launch: None,
            agent_job: AgentJob::new()?,
            research,
            desired_store,
            desired_agent: desired_state.agent,
            desired_error,
            restart_attempt: 0,
            next_restart_at: None,
            last_reconcile: "NOT_RUN".to_owned(),
        })
    }

    pub(crate) fn execute(
        &mut self,
        operation: HostControlOperation,
    ) -> HostControlResult<LifecycleResult> {
        self.lifecycle_gate(&operation)?;
        match operation {
            HostControlOperation::Status => self
                .status_snapshot()
                .map(|value| LifecycleResult::Status(Box::new(value))),
            HostControlOperation::StatusResearch {} => self
                .research
                .status_snapshot()
                .map(|value| LifecycleResult::Research(Box::new(value))),
            HostControlOperation::StartResearch {
                expected_installed_worker_sha256,
                existing_catalog_scope_sha256,
            } => self
                .research
                .start(
                    &expected_installed_worker_sha256,
                    existing_catalog_scope_sha256.as_deref(),
                )
                .map(|value| LifecycleResult::Research(Box::new(value))),
            HostControlOperation::StopResearch {
                expected_active_worker_sha256,
                expected_process_generation,
            } => self
                .research
                .stop(&expected_active_worker_sha256, expected_process_generation)
                .map(|value| LifecycleResult::Research(Box::new(value))),
            HostControlOperation::ProvisionResearchRuntimeToken {} => self
                .provision_research_runtime_token()
                .map(LifecycleResult::RuntimeCredential),
            HostControlOperation::AccountCatalog => AccountCatalogStore::canonical()
                .status()
                .map(LifecycleResult::Catalog),
            HostControlOperation::Sync => self.sync().map(LifecycleResult::Sync),
            HostControlOperation::BuildAgent => Err(HostControlError::InvalidExecutionPath),
            HostControlOperation::DeployAgent { .. }
            | HostControlOperation::DeployResearch { .. }
            | HostControlOperation::InstallLauncherRoot { .. }
            | HostControlOperation::UpgradeLauncherRoot { .. }
            | HostControlOperation::StageControllerUpdate { .. }
            | HostControlOperation::HandoffControllerUpdate
            | HostControlOperation::HandoffToAutostart
            | HostControlOperation::AcceptanceCrashController => {
                Err(HostControlError::InvalidExecutionPath)
            }
            HostControlOperation::AbortControllerUpdate => {
                controller_update::abort().map(LifecycleResult::Abort)
            }
            HostControlOperation::ControllerUpdateStatus => Ok(LifecycleResult::Launcher(
                Box::new(controller_update::status_snapshot()),
            )),
            HostControlOperation::WorkspaceStatus => {
                self.workspace_status().map(LifecycleResult::Workspace)
            }
            HostControlOperation::TestWorkspace => {
                self.test_workspace().map(LifecycleResult::WorkspaceTest)
            }
            HostControlOperation::InitAgentIdentity => self
                .init_agent_identity()
                .map(LifecycleResult::InitIdentity),
            HostControlOperation::AgentIdentity => {
                self.agent_identity().map(LifecycleResult::Identity)
            }
            HostControlOperation::BootstrapAgentGithubToken => self
                .bootstrap_agent_github_token()
                .map(LifecycleResult::Credential),
            HostControlOperation::ProvisionCloudflareRuntimeToken => self
                .provision_cloudflare_runtime_token()
                .map(LifecycleResult::RuntimeCredential),
            HostControlOperation::StartAgent => {
                self.start_agent().map(LifecycleResult::AgentLifecycle)
            }
            HostControlOperation::StopAgent => {
                self.stop_agent().map(LifecycleResult::AgentLifecycle)
            }
            HostControlOperation::RestartAgent => {
                self.restart_agent().map(LifecycleResult::AgentLifecycle)
            }
            HostControlOperation::InitializeInstallation {
                installation_id,
                expected_release,
                operation_id,
            } => self
                .initialize_native(None, &installation_id, &expected_release, &operation_id)
                .map(LifecycleResult::Initialization),
            HostControlOperation::InitializeAccount {
                account_key,
                installation_id,
                expected_release,
                operation_id,
            } => self
                .initialize_native(
                    Some(&account_key),
                    &installation_id,
                    &expected_release,
                    &operation_id,
                )
                .map(LifecycleResult::Initialization),
            HostControlOperation::BackupAccount { account_key } => self
                .storage_maintenance("backup-account", &account_key, None, None, None)
                .map(LifecycleResult::Storage),
            HostControlOperation::RestoreAccount {
                account_key,
                snapshot_id,
                expected_release,
                operation_id,
            } => self
                .storage_maintenance(
                    "restore-account",
                    &account_key,
                    Some(&snapshot_id),
                    Some(&expected_release),
                    Some(&operation_id),
                )
                .map(LifecycleResult::Storage),
            HostControlOperation::InstallAutostart => {
                autostart::install().map(LifecycleResult::Autostart)
            }
            HostControlOperation::AutostartStatus => {
                autostart::status_snapshot().map(LifecycleResult::Autostart)
            }
            HostControlOperation::AcceptanceKillAgent => self
                .acceptance_kill_agent()
                .map(LifecycleResult::AcceptanceKill),
            HostControlOperation::AcceptanceFailNextControllerActivation => {
                Ok(LifecycleResult::ActivationFailureArm(
                    okx_host_launcher::arm_fail_next_activation()?,
                ))
            }
            HostControlOperation::TransportStatus => self
                .transport_status()
                .map(|value| LifecycleResult::Transport(Box::new(value))),
        }
    }

    /// The accepted archive and live Research process are one CONTROL-owned
    /// transition. Do not publish an installed pointer behind a running
    /// Research Job, or route activation back through the Trading Engine.
    pub async fn deploy_research(
        &mut self,
        github: &okx_github::GitHubClient,
        run_id: u64,
        artifact_id: u64,
        expected_source_tree: &str,
    ) -> HostControlResult<artifact::DeployResearchReceipt> {
        artifact::deploy_research(
            github,
            &mut self.research,
            run_id,
            artifact_id,
            expected_source_tree,
        )
        .await
    }

    /// Single common gate for both ordinary CONTROL dispatch and privileged
    /// runtime operations (release install, launcher and controller handoff).
    /// A corrupt file is not an absent file: its read returns an error.
    pub fn lifecycle_gate(&self, operation: &HostControlOperation) -> HostControlResult<()> {
        if matches!(
            operation,
            HostControlOperation::Status
                | HostControlOperation::StatusResearch {}
                | HostControlOperation::StartResearch { .. }
                | HostControlOperation::StopResearch { .. }
                | HostControlOperation::DeployResearch { .. }
                | HostControlOperation::ProvisionResearchRuntimeToken {}
                | HostControlOperation::AccountCatalog
                | HostControlOperation::TransportStatus
                | HostControlOperation::ControllerUpdateStatus
                | HostControlOperation::AgentIdentity
                | HostControlOperation::AutostartStatus
                | HostControlOperation::StopAgent
        ) {
            return Ok(());
        }
        self.desired_store.load()?;
        Ok(())
    }

    pub fn shutdown(&mut self) {
        let _ = self.research.shutdown();
        let _ = self.terminate_agent_owned();
    }

    pub(crate) fn reconcile_desired(&mut self) -> HostControlResult<ReconcileDetails> {
        let engine_result = self.reconcile_engine_desired();
        // Each owner reports and retries its own reconciliation errors.
        let _ = self.research.reconcile();
        engine_result
    }

    fn reconcile_engine_desired(&mut self) -> HostControlResult<ReconcileDetails> {
        let running = self.agent_is_running()?;

        if let Some(error) = self.desired_error.clone() {
            // Corrupt desired state cannot certify a safe exit. Leave any
            // already owned live process supervising its venue protection.
            self.last_reconcile = "DEGRADED_DESIRED_STATE".to_owned();
            return Ok(ReconcileDetails::Degraded {
                disposition: self.last_reconcile.clone(),
                desired: AgentDesired::Stopped,
                error,
            });
        }

        match self.desired_agent {
            AgentDesired::Stopped => {
                if running {
                    self.terminate_agent_owned()?;
                    self.last_reconcile = "STOPPED_TO_DESIRED".to_owned();
                } else {
                    self.last_reconcile = "NOOP_STOPPED".to_owned();
                }
            }
            AgentDesired::Running => {
                if running {
                    if self.agent_started_at.is_some_and(|started| {
                        started.elapsed() >= Duration::from_secs(HEALTHY_AGENT_SECS)
                    }) {
                        self.restart_attempt = 0;
                        self.next_restart_at = None;
                    }
                    self.last_reconcile = "READY_RUNNING".to_owned();
                } else if self.restart_due() {
                    match self.start_agent_process() {
                        Ok(pid) => {
                            self.last_reconcile = format!("RESTORED_ENGINE_PID_{pid}");
                        }
                        Err(error) => {
                            self.schedule_restart();
                            self.last_reconcile = format!("RESTART_FAILED_{}", error.code());
                            return Err(error);
                        }
                    }
                } else {
                    self.last_reconcile = "WAITING_RESTART_BACKOFF".to_owned();
                }
            }
        }

        Ok(ReconcileDetails::Observed {
            disposition: self.last_reconcile.clone(),
            desired: self.desired_agent,
            running: self.agent_is_running()?,
            restart_attempt: self.restart_attempt,
            retry_in_ms: self.retry_in_ms(),
        })
    }

    fn status_snapshot(&mut self) -> HostControlResult<ControlStatusDetails> {
        let launcher = okx_host_launcher::status_snapshot();
        self.status_snapshot_with_launcher(&launcher)
    }

    fn status_snapshot_with_launcher(
        &mut self,
        launcher: &okx_host_launcher::LauncherStatus,
    ) -> HostControlResult<ControlStatusDetails> {
        let repo_present = self.repo_root.join(".git").is_dir();
        let mut head = None;
        let mut branch = None;
        let mut clean = None;
        let mut origin = None;

        if repo_present {
            origin = self.git(&["remote", "get-url", "origin"]).ok();
            head = self.git(&["rev-parse", "HEAD"]).ok();
            branch = self.git(&["rev-parse", "--abbrev-ref", "HEAD"]).ok();
            clean = self
                .git(&["status", "--porcelain"])
                .ok()
                .map(|value| value.trim().is_empty());
        }

        let running = self.agent_is_running()?;
        let agent_binary = self.agent_binary();
        let installed_agent = self.agent_provenance().status_snapshot(&agent_binary);
        // Read-only release identity: the controller must not mistake an
        // independently updated agent for the same tested release set.
        let launcher_evidence = LauncherEvidence::from_snapshot(launcher);
        let engine_evidence = EngineEvidence::from_status(&installed_agent);
        let current_controller_sha256 = std::env::current_exe()
            .ok()
            .and_then(|path| okx_host_launcher::sha256_file(&path).ok());
        let release_parity = finance_release_parity(
            &engine_evidence,
            &launcher_evidence,
            current_controller_sha256.as_deref(),
        );
        // One existing Status/TransportStatus request now yields the complete
        // LOCAL owner chain. Research status is a bounded, read-only process
        // observation; failure stays explicit instead of hiding Engine status.
        let (research_runtime, research_identity) = self
            .research
            .status_with_release_identity()
            .map(|(status, identity)| (Some(status), identity))
            .unwrap_or_default();
        let owner_diagnostics = crate::owner_diagnostics::summarize_snapshot(
            &launcher_evidence,
            current_controller_sha256.as_deref(),
            &engine_evidence,
            running,
            self.desired_agent == AgentDesired::Running,
            research_runtime.as_ref(),
            research_identity.as_ref(),
        );
        let owned_launch = if running {
            self.agent_launch.as_ref()
        } else {
            None
        };

        Ok(ControlStatusDetails {
            workspace: StatusWorkspace {
                repo_root: CANONICAL_ROOT,
                repo_present,
                repository: "iamaman11/okx",
                head,
                branch,
                clean,
                origin,
                cargo_available: command_available("cargo"),
            },
            installed_agent,
            release_parity,
            research_runtime,
            owner_diagnostics,
            // Catalog errors must be visible but cannot alter the lifecycle owner.
            account_catalog: match AccountCatalogStore::canonical().status_summary() {
                Ok(value) => AccountCatalogObservation::Observed(value),
                Err(_) => AccountCatalogObservation::unavailable(),
            },
            agent_binary_present: agent_binary.is_file(),
            agent_owned_running: running,
            agent_pid: if running {
                self.agent_child.as_ref().map(Child::id)
            } else {
                None
            },
            agent_incarnation: if running {
                self.agent_launch.as_ref().map(|e| e.incarnation.clone())
            } else {
                None
            },
            agent_desired: self.desired_agent,
            desired_state_path: self.desired_store.path().to_path_buf(),
            desired_state_error: self.desired_error.clone(),
            job_object_owned: true,
            native_child_control_pipe_attached: running && self.native_child_pipe.is_some(),
            restart_attempt: self.restart_attempt,
            retry_in_ms: self.retry_in_ms(),
            last_reconcile: self.last_reconcile.clone(),
            runtime_diagnostics: RuntimeDiagnostics {
                engine: runtime_log_summary(owned_launch),
            },
        })
    }

    fn workspace_status(&self) -> HostControlResult<WorkspaceStatusDetails> {
        self.assert_repo(false, false)?;
        self.git(&["fetch", "--prune", "origin", "main"])?;

        let head = self.git(&["rev-parse", "HEAD"])?;
        let branch = self.git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        let origin_main = self.git(&["rev-parse", "origin/main"])?;
        let divergence =
            self.git(&["rev-list", "--left-right", "--count", "HEAD...origin/main"])?;
        let status = self.git(&["status", "--porcelain=v1"])?;
        let change_lines = status
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>();
        let changes_total = change_lines.len();
        let changes = change_lines
            .iter()
            .take(WORKSPACE_STATUS_MAX_CHANGES)
            .map(|line| bounded_utf8(line, WORKSPACE_STATUS_MAX_CHANGE_BYTES))
            .collect::<Vec<_>>();
        let truncated = changes_total > changes.len()
            || change_lines
                .iter()
                .take(WORKSPACE_STATUS_MAX_CHANGES)
                .any(|line| line.len() > WORKSPACE_STATUS_MAX_CHANGE_BYTES);

        Ok(WorkspaceStatusDetails {
            repo_root: CANONICAL_ROOT,
            branch,
            head,
            origin_main,
            divergence_left_right: divergence,
            clean: changes_total == 0,
            changes_total,
            changes_returned: changes.len(),
            changes,
            changes_truncated: truncated,
        })
    }

    fn sync(&mut self) -> HostControlResult<SyncDetails> {
        self.require_agent_stopped()?;
        self.assert_repo(true, false)?;

        self.git(&["fetch", "--prune", "origin", "main"])?;
        let branch = self.git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        if branch != "main" {
            self.git(&["switch", "main"])?;
        }
        self.git(&["merge", "--ff-only", "origin/main"])?;

        Ok(SyncDetails {
            head: self.git(&["rev-parse", "HEAD"])?,
            branch: self.git(&["rev-parse", "--abbrev-ref", "HEAD"])?,
            clean: self.git(&["status", "--porcelain"])?.trim().is_empty(),
        })
    }

    fn test_workspace(&mut self) -> HostControlResult<WorkspaceTestDetails> {
        self.require_agent_stopped()?;
        self.assert_synced_main()?;
        self.run_logged(
            "cargo",
            &["test", "--workspace"],
            "host-control-cargo-test.log",
            "cargo test",
        )?;

        Ok(WorkspaceTestDetails {
            head: self.git(&["rev-parse", "HEAD"])?,
            workspace_tests: "PASS",
        })
    }

    fn init_agent_identity(&mut self) -> HostControlResult<IdentityInitializationDetails> {
        self.require_agent_binary()?;
        let probe = bounded_native_identity_output(
            self.agent_command().arg("identity-probe"),
            NATIVE_IDENTITY_TIMEOUT,
        )?;
        if let Some(identity) = parse_identity_probe(&probe)? {
            return Ok(IdentityInitializationDetails {
                disposition: IdentityDisposition::Existing,
                identity,
            });
        }

        // Only a verified MISSING probe can create a key. After the native
        // invocation begins, even failed output parsing is an unknown effect.
        let output = bounded_native_output(
            self.agent_command().arg("init-key"),
            NATIVE_IDENTITY_TIMEOUT,
        )
        .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
        let identity: NativeAgentIdentity = serde_json::from_slice(&output)
            .map_err(|_| HostControlError::NativeStorageOutcomeUnknown)?;
        if !identity.verified() {
            return Err(HostControlError::NativeStorageOutcomeUnknown);
        }

        Ok(IdentityInitializationDetails {
            disposition: IdentityDisposition::Created,
            identity,
        })
    }

    fn agent_identity(&mut self) -> HostControlResult<AgentIdentityDetails> {
        Ok(AgentIdentityDetails {
            identity: self.read_agent_identity()?,
        })
    }

    fn bootstrap_agent_github_token(&mut self) -> HostControlResult<CredentialReceipt> {
        self.require_independent_agent()?;
        let token = load_native_github_token()?;
        bounded_native_secret_input(
            self.agent_command().arg("set-github-token"),
            token.as_bytes(),
            NATIVE_CREDENTIAL_TIMEOUT,
        )?;

        Ok(CredentialReceipt {
            stored: true,
            destination: "Windows Credential Manager",
        })
    }

    fn provision_cloudflare_runtime_token(
        &mut self,
    ) -> HostControlResult<RuntimeCredentialReceipt> {
        self.require_independent_agent()?;

        let mut random = [0u8; 32];
        getrandom::fill(&mut random)
            .map_err(|error| HostControlError::Random(error.to_string()))?;

        let mut token = String::with_capacity(64);
        for byte in random {
            use std::fmt::Write as _;
            write!(&mut token, "{byte:02x}")
                .map_err(|error| HostControlError::Random(error.to_string()))?;
        }

        let token_sha256 = format!("{:x}", Sha256::digest(token.as_bytes()));
        random.zeroize();
        let write_result = bounded_native_secret_input(
            self.agent_command().arg("set-cloudflare-token"),
            token.as_bytes(),
            NATIVE_CREDENTIAL_TIMEOUT,
        );
        token.zeroize();
        write_result?;

        Ok(RuntimeCredentialReceipt {
            stored: true,
            destination: "Windows Credential Manager",
            runtime_id: AGENT_CLOUDFLARE_RUNTIME_ID,
            runtime_token_sha256: token_sha256,
        })
    }

    /// Research has a distinct CredMan target and never sees the Engine bearer.
    /// The only input to the verified executable is a fresh secret over stdin;
    /// the returned SHA is public setup evidence, not the bearer itself.
    fn provision_research_runtime_token(&mut self) -> HostControlResult<RuntimeCredentialReceipt> {
        #[cfg(not(windows))]
        {
            Err(HostControlError::UnsupportedPlatform)
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
            use windows_sys::Win32::System::Threading::WaitForSingleObject;

            self.research.ensure_stopped_for_provision()?;
            let binary = self.research.verified_installed_image()?;
            let mut random = [0u8; 32];
            getrandom::fill(&mut random)
                .map_err(|error| HostControlError::Random(error.to_string()))?;
            let mut bearer = String::with_capacity(64);
            for byte in random {
                use std::fmt::Write as _;
                write!(&mut bearer, "{byte:02x}")
                    .map_err(|error| HostControlError::Random(error.to_string()))?;
            }
            random.zeroize();
            let token_sha256 = format!("{:x}", Sha256::digest(bearer.as_bytes()));

            let mut command = hidden_command(&binary);
            command
                .env_clear()
                .arg("--set-edge-token")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            for key in [
                "SystemRoot",
                "WINDIR",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "ProgramData",
                "TEMP",
                "TMP",
                "PATH",
                "HOMEDRIVE",
                "HOMEPATH",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            let result = (|| -> HostControlResult<()> {
                let job = AgentJob::new()?;
                let mut child = command.spawn()?;
                job.assign(&mut child)?;
                let send = (|| -> std::io::Result<()> {
                    let mut input = child.stdin.take().ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::BrokenPipe,
                            "research provisioner stdin missing",
                        )
                    })?;
                    input.write_all(bearer.as_bytes())?;
                    input.write_all(b"\n")?;
                    input.flush()?;
                    drop(input);
                    Ok(())
                })();
                if let Err(error) = send {
                    let _ = job.terminate();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error.into());
                }
                let wait = unsafe { WaitForSingleObject(child.as_raw_handle() as _, 15_000) };
                if wait != WAIT_OBJECT_0 {
                    let _ = job.terminate();
                    let _ = child.kill();
                    let _ = child.wait();
                    if wait == WAIT_TIMEOUT {
                        return Err(HostControlError::NativeStorageOutcomeUnknown);
                    }
                    return Err(std::io::Error::last_os_error().into());
                }
                if !child.wait()?.success() {
                    return Err(HostControlError::NativeStorageOutcomeUnknown);
                }
                Ok(())
            })();
            bearer.zeroize();
            result?;
            Ok(RuntimeCredentialReceipt {
                stored: true,
                destination: "Windows Credential Manager (Research-only target)",
                runtime_id: AGENT_CLOUDFLARE_RUNTIME_ID,
                runtime_token_sha256: token_sha256,
            })
        }
    }

    fn start_agent(&mut self) -> HostControlResult<AgentLifecycleDetails> {
        if self.agent_is_running()? {
            self.persist_desired(AgentDesiredState::running())?;
            return Ok(AgentLifecycleDetails::AlreadyRunning);
        }
        self.require_independent_agent()?;
        self.persist_desired(AgentDesiredState::running())?;
        let pid = match self.start_agent_process_inner() {
            Ok(pid) => pid,
            Err(e) => {
                self.schedule_restart();
                return Err(e);
            }
        };
        self.restart_attempt = 0;
        self.next_restart_at = None;
        Ok(AgentLifecycleDetails::Started {
            pid,
            runtime_root: RUNTIME_ROOT,
        })
    }

    /// Stop decisions and drain the owned process before terminating its Job.
    fn stop_agent(&mut self) -> HostControlResult<AgentLifecycleDetails> {
        self.persist_desired(AgentDesiredState::stopped())?;
        self.terminate_agent_owned()?;
        self.restart_attempt = 0;
        self.next_restart_at = None;
        Ok(AgentLifecycleDetails::Stopped { auto_close: false })
    }

    fn restart_agent(&mut self) -> HostControlResult<AgentLifecycleDetails> {
        self.require_independent_agent()?;
        self.persist_desired(AgentDesiredState::running())?;
        self.terminate_agent_owned()?;
        let pid = self.start_agent_process_inner()?;
        Ok(AgentLifecycleDetails::Restarted { pid })
    }

    /// Fresh native ledger genesis with the existing CONTROL as sole owner. It is
    /// impossible to enter this branch while CONTROL desires an active Agent,
    /// while its Job contains a process, or while release provenance differs.
    /// A crash leaves the desired state STOPPED, not an automatic restart.
    fn initialize_native(
        &mut self,
        account: Option<&str>,
        installation: &str,
        release: &str,
        operation: &str,
    ) -> HostControlResult<InitializationReceipt> {
        self.require_storage_stopped()?;
        self.require_release(release)?;
        if let Some(key) = account {
            AccountCatalogStore::canonical().require_account(key, installation)?;
        }
        let mut command = self.agent_command();
        command
            .arg("--root")
            .arg(RUNTIME_ROOT)
            .arg(if account.is_some() {
                "initialize-account"
            } else {
                "initialize-installation"
            })
            .arg("--installation-id")
            .arg(installation)
            .arg("--expected-release")
            .arg(release)
            .arg("--operation-id")
            .arg(operation);
        if let Some(key) = account {
            command.arg("--account-key").arg(key);
        }
        let bytes = bounded_native_output(&mut command, NATIVE_INITIALIZATION_TIMEOUT)?;
        parse_native_initialization_receipt(&bytes, account, installation, release, operation)
    }
    fn require_storage_stopped(&mut self) -> HostControlResult<()> {
        self.require_agent_stopped()?;
        if self.desired_agent != AgentDesired::Stopped
            || !self.agent_job.is_empty()?
            || self.agent_child.is_some()
            || self.native_child_pipe.is_some()
        {
            return Err(HostControlError::AgentRunning);
        }
        Ok(())
    }
    fn require_release(&mut self, release: &str) -> HostControlResult<()> {
        self.require_agent_binary()?;
        let parity = self.status_snapshot()?.release_parity;
        if !parity.matched() || parity.source_tree.as_deref() != Some(release) {
            return Err(HostControlError::ArtifactVerification(
                "native operation requires exact matched ReleaseSet",
            ));
        }
        Ok(())
    }
    fn storage_maintenance(
        &mut self,
        command_name: &str,
        key: &str,
        snapshot: Option<&str>,
        release: Option<&str>,
        operation: Option<&str>,
    ) -> HostControlResult<StorageReceipt> {
        match (command_name, snapshot, release, operation) {
            ("backup-account", None, None, None)
            | ("restore-account", Some(_), Some(_), Some(_)) => {}
            _ => return Err(HostControlError::InvalidExecutionPath),
        }
        self.require_storage_stopped()?;
        // Even read-only backup bytes are produced by an executable that must
        // match CONTROL's installed and verified financial owner.
        self.require_independent_agent()?;
        let c = AccountCatalogStore::canonical().load()?;
        AccountCatalogStore::canonical().require_account(key, &c.installation_id)?;
        let expected_release = if let Some(r) = release {
            self.require_release(r)?;
            r.to_owned()
        } else {
            // Backup supplies no caller release argument, so bind the reply
            // to the already attested installed Engine source identity.
            self.agent_provenance()
                .load()?
                .ok_or(HostControlError::IndependentEngineRequired)?
                .source_tree
        };
        let mut command = self.agent_command();
        command
            .arg("--root")
            .arg(RUNTIME_ROOT)
            .arg(command_name)
            .arg("--account-key")
            .arg(key);
        if let Some(s) = snapshot {
            command.arg("--snapshot-id").arg(s);
        }
        if let Some(r) = release {
            command.arg("--expected-release").arg(r);
        }
        if let Some(o) = operation {
            command.arg("--operation-id").arg(o);
        }
        let bytes = bounded_native_output(&mut command, NATIVE_INITIALIZATION_TIMEOUT)?;
        parse_native_storage_receipt(
            &bytes,
            command_name,
            &c.installation_id,
            &expected_release,
            key,
            operation,
        )
    }

    fn acceptance_kill_agent(&mut self) -> HostControlResult<AcceptanceKillDetails> {
        self.lifecycle_gate(&HostControlOperation::AcceptanceKillAgent)?;
        if !self.agent_is_running()? {
            return Ok(AcceptanceKillDetails::NoOwnedAgent {
                desired: self.desired_agent,
            });
        }

        self.terminate_agent_owned()?;
        if self.desired_agent == AgentDesired::Running {
            self.restart_attempt = 0;
            self.next_restart_at = Some(Instant::now() + Duration::from_secs(1));
        }

        Ok(AcceptanceKillDetails::OwnedAgentTerminated {
            desired: self.desired_agent,
            retry_in_ms: self.retry_in_ms(),
        })
    }

    fn transport_status(&mut self) -> HostControlResult<TransportStatusDetails> {
        let launcher = controller_update::status_snapshot();
        Ok(TransportStatusDetails {
            host: self.status_snapshot_with_launcher(&launcher)?,
            identity: self.read_agent_identity()?,
            autostart: autostart::status_snapshot()?,
            controller_update: launcher.clone(),
            controller_capabilities: ControllerCapabilities::new(launcher),
        })
    }

    fn read_agent_identity(&self) -> HostControlResult<NativeAgentIdentity> {
        self.require_agent_binary()?;
        let output = bounded_native_identity_output(
            self.agent_command().arg("identity"),
            NATIVE_IDENTITY_TIMEOUT,
        )?;
        let identity: NativeAgentIdentity = serde_json::from_slice(&output)?;
        if !identity.verified() {
            return Err(HostControlError::ArtifactVerification(
                "native identity response invalid",
            ));
        }
        Ok(identity)
    }

    fn agent_command(&self) -> Command {
        let mut command = hidden_command(self.agent_binary());
        command.current_dir(self.runtime_dir());
        command
    }

    pub fn fetch_origin_main_tree(&self) -> HostControlResult<String> {
        self.assert_repo(false, false)?;
        self.git(&["fetch", "--prune", "origin", "main"])?;
        self.git(&["rev-parse", "origin/main^{tree}"])
    }

    pub fn install_verified_agent(
        &mut self,
        bytes: &[u8],
        provenance: &InstalledAgentProvenance,
    ) -> HostControlResult<()> {
        let current = self.agent_binary();
        let expected_hash = okx_host_launcher::sha256_bytes(bytes);
        if expected_hash != provenance.agent_sha256 {
            return Err(HostControlError::ArtifactHashMismatch);
        }
        let store = self.agent_provenance();

        // Exact retry must not interrupt an already running Agent, replace
        // its durable backup, or publish a new partially staged executable.
        if current.is_file() && okx_host_launcher::sha256_file(&current)? == expected_hash {
            inspect_engine_contract(&current)?;
            return store.save(provenance);
        }

        fs::create_dir_all(self.runtime_dir())?;

        let staging = self.runtime_dir().join("okx-agent.new.exe");
        let backup = self.runtime_dir().join("okx-agent.exe.previous");

        // Persist and verify the candidate BEFORE changing any last-known
        // executable. This is still the existing production install owner.
        let mut staged = File::create(&staging)?;
        staged.write_all(bytes)?;
        staged.sync_all()?;
        drop(staged);
        if okx_host_launcher::sha256_file(&staging)? != expected_hash {
            return Err(HostControlError::ArtifactHashMismatch);
        }
        if let Err(error) = inspect_engine_contract(&staging) {
            let _ = fs::remove_file(&staging);
            return Err(error);
        }
        let staged_provenance = store.stage(provenance)?;

        let should_restore = self.desired_agent == AgentDesired::Running;
        if self.agent_is_running()? {
            self.terminate_agent_owned()?;
        }

        let had_current = current.exists();
        if had_current {
            // Only discard an older backup while a known current binary still
            // exists. If a crash has already moved current -> backup, that
            // backup is the sole recoverable executable and must survive.
            if backup.exists() {
                fs::remove_file(&backup)?;
            }
            fs::rename(&current, &backup)?;
        }

        if let Err(error) = fs::rename(&staging, &current) {
            if backup.exists() && !current.exists() {
                let _ = fs::rename(&backup, &current);
            }
            return Err(error.into());
        }

        let publish = (|| -> HostControlResult<()> {
            if okx_host_launcher::sha256_file(&current)? != expected_hash {
                return Err(HostControlError::ArtifactHashMismatch);
            }
            store.publish_staged(&staged_provenance)
        })();
        if let Err(error) = publish {
            // Provenance is still bound to the previous image. Restore that
            // pair before another reconciliation can try to start Engine.
            fs::rename(&current, &staging)?;
            if had_current {
                fs::rename(&backup, &current)?;
                if should_restore && let Err(restart) = self.start_agent_process() {
                    self.schedule_restart();
                    self.last_reconcile = format!("ROLLBACK_RESTART_FAILED_{}", restart.code());
                }
            }
            return Err(error);
        }

        if should_restore && let Err(error) = self.start_agent_process_inner() {
            self.schedule_restart();
            return Err(error);
        }

        Ok(())
    }

    fn start_agent_process(&mut self) -> HostControlResult<u32> {
        self.require_independent_agent()?;
        self.start_agent_process_inner()
    }

    fn start_agent_process_inner(&mut self) -> HostControlResult<u32> {
        if self.agent_child.is_some() || !self.agent_job.is_empty()? {
            return Err(HostControlError::AgentRunning);
        }
        self.require_agent_binary()?;
        let runtime_dir = self.runtime_dir();
        fs::create_dir_all(&runtime_dir)?;

        let stdout = okx_host_launcher::logging::RotatingLog::open(
            runtime_dir.join("okx-agent.stdout.log"),
        )?;
        let stderr = okx_host_launcher::logging::RotatingLog::open(
            runtime_dir.join("okx-agent.stderr.log"),
        )?;
        let stdout_offset = stdout.offset();
        let stderr_offset = stderr.offset();
        let stdout_health = stdout.health();
        let stderr_health = stderr.health();
        let args = ENGINE_AGENT_ARGS;
        // Native CONTROL owns one random identity per child; WSS reconnects
        // do not change it, while a new child necessarily gets a new value.
        let mut incarnation_bytes = [0u8; 16];
        getrandom::fill(&mut incarnation_bytes)
            .map_err(|error| HostControlError::Random(error.to_string()))?;
        let incarnation = format!(
            "ctl_{}",
            incarnation_bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let mut child = self
            .agent_command()
            .args(args)
            .arg("--root")
            .arg(runtime_dir)
            .arg("--native-child-control-stdio")
            .env("OKX_CONTROL_AGENT_INCAR", &incarnation)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        self.agent_job.assign(&mut child)?;
        let pid = child.id();
        let child_input = child
            .stdin
            .take()
            .ok_or(HostControlError::InvalidExecutionPath)?;
        let child_stdout = child
            .stdout
            .take()
            .ok_or(HostControlError::InvalidExecutionPath)?;
        okx_host_launcher::logging::spawn_drain(child_stdout, stdout);
        let child_stderr = child
            .stderr
            .take()
            .ok_or(HostControlError::InvalidExecutionPath)?;
        let (reply_tx, reply_rx) = mpsc::channel();
        // The original stderr bytes feed typed child replies independently of
        // the redacted rotating diagnostic sink; sink failures never stop drain.
        let _stderr_reader =
            std::thread::spawn(move || drain_native_stderr(child_stderr, stderr, reply_tx));
        self.native_child_pipe = Some(NativeChildPipe {
            input: child_input,
            replies: reply_rx,
        });
        self.agent_child = Some(child);
        self.agent_started_at = Some(Instant::now());
        self.agent_launch = Some(AgentLaunchEvidence {
            pid,
            incarnation,
            stdout_offset,
            stderr_offset,
            stdout_health,
            stderr_health,
        });
        self.next_restart_at = None;
        Ok(pid)
    }

    fn terminate_agent_owned(&mut self) -> HostControlResult<()> {
        let mut pipe = self.native_child_pipe.take();
        let Some(mut child) = self.agent_child.take() else {
            self.agent_started_at = None;
            self.agent_launch = None;
            return Ok(());
        };
        if child.try_wait()?.is_none() {
            let deadline = Instant::now() + Duration::from_secs(10);
            if let Some(p) = pipe.as_mut() {
                let request_id = format!(
                    "{:x}",
                    Sha256::digest(
                        format!("shutdown:{}:{:?}", child.id(), Instant::now()).as_bytes()
                    )
                );
                let request = NativeChildRequest {
                    schema: NATIVE_CHILD_CONTROL_SCHEMA_V1.into(),
                    request_id: request_id.clone(),
                    operation: NativeChildOperation::Shutdown {
                        drain_timeout_ms: 10000,
                    },
                };
                if let Ok(mut bytes) = serde_json::to_vec(&request) {
                    bytes.push(b'\n');
                    let _ = p.input.write_all(&bytes);
                    let _ = p.input.flush();
                }
            }
            while Instant::now() < deadline && child.try_wait()?.is_none() {
                if let Some(p) = pipe.as_ref() {
                    while p.replies.try_recv().is_ok() {}
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if child.try_wait()?.is_none() {
                self.agent_job.terminate()?;
                child.wait()?;
            }
        }
        drop(pipe);
        if !self.agent_job.is_empty()? {
            self.agent_job.terminate()?;
        }
        self.agent_started_at = None;
        self.agent_launch = None;
        Ok(())
    }

    fn persist_desired(&mut self, state: AgentDesiredState) -> HostControlResult<()> {
        self.desired_store.save(state)?;
        self.desired_agent = state.agent;
        self.desired_error = None;
        Ok(())
    }

    fn schedule_restart(&mut self) {
        let index = self.restart_attempt.min(RESTART_BACKOFF_SECS.len() - 1);
        let delay = RESTART_BACKOFF_SECS[index];
        self.restart_attempt = self.restart_attempt.saturating_add(1);
        self.next_restart_at = Some(Instant::now() + Duration::from_secs(delay));
    }

    fn restart_due(&self) -> bool {
        self.next_restart_at
            .is_none_or(|when| Instant::now() >= when)
    }

    fn retry_in_ms(&self) -> Option<u128> {
        self.next_restart_at
            .map(|when| when.saturating_duration_since(Instant::now()).as_millis())
    }

    fn assert_synced_main(&self) -> HostControlResult<()> {
        self.assert_repo(true, true)?;
        self.git(&["fetch", "--prune", "origin", "main"])?;

        let head = self.git(&["rev-parse", "HEAD"])?;
        let origin_main = self.git(&["rev-parse", "origin/main"])?;
        if head != origin_main {
            return Err(HostControlError::MainNotSynced);
        }

        Ok(())
    }

    fn assert_repo(&self, require_clean: bool, require_main: bool) -> HostControlResult<()> {
        if !self.repo_root.join(".git").is_dir() {
            return Err(HostControlError::RepositoryMissing);
        }

        let remote = self.git(&["remote", "get-url", "origin"])?;
        if !ALLOWED_REMOTES.contains(&remote.as_str()) {
            return Err(HostControlError::OriginMismatch);
        }

        if require_clean && !self.git(&["status", "--porcelain"])?.trim().is_empty() {
            return Err(HostControlError::RepositoryDirty);
        }

        if require_main && self.git(&["rev-parse", "--abbrev-ref", "HEAD"])? != "main" {
            return Err(HostControlError::BranchMismatch);
        }

        Ok(())
    }

    fn require_agent_binary(&self) -> HostControlResult<()> {
        if self.agent_binary().is_file() {
            Ok(())
        } else {
            Err(HostControlError::AgentBinaryMissing)
        }
    }

    fn require_independent_agent(&self) -> HostControlResult<()> {
        self.require_agent_binary()?;
        let binary = self.agent_binary();
        let identity = self
            .agent_provenance()
            .load()?
            .ok_or(HostControlError::IndependentEngineRequired)?;
        if okx_host_launcher::sha256_file(&binary)? != identity.agent_sha256 {
            return Err(HostControlError::ArtifactHashMismatch);
        }
        inspect_engine_contract(&binary)
    }

    fn require_agent_stopped(&mut self) -> HostControlResult<()> {
        if self.agent_is_running()? {
            Err(HostControlError::AgentRunning)
        } else {
            Ok(())
        }
    }

    fn agent_is_running(&mut self) -> HostControlResult<bool> {
        let Some(child) = self.agent_child.as_mut() else {
            return Ok(false);
        };

        if child.try_wait()?.is_some() {
            self.agent_child = None;
            self.agent_started_at = None;
            self.agent_launch = None;
            if self.desired_agent == AgentDesired::Running {
                self.schedule_restart();
            }
            Ok(false)
        } else {
            Ok(true)
        }
    }

    fn git(&self, args: &[&str]) -> HostControlResult<String> {
        let output = direct_git_command(&self.repo_root, args).output()?;

        if !output.status.success() {
            return Err(HostControlError::CommandFailed("git"));
        }

        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn run_logged(
        &self,
        program: &str,
        args: &[&str],
        log_name: &str,
        command_name: &'static str,
    ) -> HostControlResult<()> {
        fs::create_dir_all(self.runtime_dir())?;
        // Separate line collectors prevent stdout/stderr fragments from
        // interleaving around a credential label before redaction.
        let out_log =
            okx_host_launcher::logging::RotatingLog::open(self.runtime_dir().join(log_name))?;
        let err_log = okx_host_launcher::logging::RotatingLog::open(
            self.runtime_dir().join(format!("{log_name}.stderr")),
        )?;
        let mut command = hidden_command(program);
        command.args(args).current_dir(&self.repo_root);
        run_logged_child(
            &mut command,
            out_log,
            err_log,
            WORKSPACE_TEST_TIMEOUT,
            command_name,
        )
    }

    fn agent_binary(&self) -> PathBuf {
        self.runtime_root.join("okx-agent.exe")
    }

    fn runtime_dir(&self) -> PathBuf {
        self.runtime_root.clone()
    }

    fn agent_provenance(&self) -> InstalledAgentProvenanceStore {
        InstalledAgentProvenanceStore::at(self.runtime_root.join("installed-agent.json"))
    }
}

fn joined_log_drains_within(
    stdout: std::thread::JoinHandle<()>,
    stderr: std::thread::JoinHandle<()>,
    grace: Duration,
) -> bool {
    let deadline = Instant::now() + grace;
    while !stdout.is_finished() || !stderr.is_finished() {
        if Instant::now() >= deadline {
            // No unconditional join: an escaped pipe holder must not block
            // CONTROL forever. Job ownership handles native descendants.
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out_ok = stdout.join().is_ok();
    let err_ok = stderr.join().is_ok();
    out_ok && err_ok
}

struct EofObservedReader<R> {
    input: R,
    eof: Arc<AtomicBool>,
}

impl<R: Read> Read for EofObservedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(buffer)?;
        if count == 0 {
            self.eof.store(true, Ordering::Release);
        }
        Ok(count)
    }
}

fn run_logged_child(
    command: &mut Command,
    out_log: okx_host_launcher::logging::RotatingLog,
    err_log: okx_host_launcher::logging::RotatingLog,
    timeout: Duration,
    command_name: &'static str,
) -> HostControlResult<()> {
    let job = AgentJob::new()?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    job.assign(&mut child)?;
    let stdout = child
        .stdout
        .take()
        .ok_or(HostControlError::InvalidExecutionPath)?;
    let stderr = child
        .stderr
        .take()
        .ok_or(HostControlError::InvalidExecutionPath)?;
    let out_eof = Arc::new(AtomicBool::new(false));
    let err_eof = Arc::new(AtomicBool::new(false));
    let out_thread = okx_host_launcher::logging::spawn_drain(
        EofObservedReader {
            input: stdout,
            eof: Arc::clone(&out_eof),
        },
        out_log,
    );
    let err_thread = okx_host_launcher::logging::spawn_drain(
        EofObservedReader {
            input: stderr,
            eof: Arc::clone(&err_eof),
        },
        err_log,
    );

    let status = wait_owned_child(&mut child, &job, timeout)?;
    #[cfg(windows)]
    let quiescent = job.is_empty().unwrap_or(false);
    #[cfg(not(windows))]
    let quiescent = true;
    if !quiescent {
        terminate_owned_child(&mut child, &job);
    }
    // Even an exited cargo parent may have descendants retaining pipe writes.
    // Closing the ephemeral Job before joining the readers guarantees those
    // owned descendants cannot hold the pipe open indefinitely.
    drop(job);
    let drained = joined_log_drains_within(out_thread, err_thread, LOG_DRAIN_TIMEOUT);
    if status.is_none()
        || !quiescent
        || !drained
        || !out_eof.load(Ordering::Acquire)
        || !err_eof.load(Ordering::Acquire)
    {
        return Err(HostControlError::CommandTimedOut(command_name));
    }
    if !status.is_some_and(|status| status.success()) {
        return Err(HostControlError::CommandFailed(command_name));
    }
    Ok(())
}

const ENGINE_AGENT_ARGS: &[&str] = &[
    "run",
    "--mailbox-issue",
    AGENT_MAILBOX_ISSUE,
    "--cloudflare-ws-url",
    AGENT_CLOUDFLARE_WS_URL,
    "--cloudflare-runtime-id",
    AGENT_CLOUDFLARE_RUNTIME_ID,
];

/// Decode CONTROL replies while the one canonical log drain owns every read
/// failure, redaction, bounded interruption retry and completion verdict.
struct NativeStderrReader<R> {
    reader: R,
    replies: mpsc::Sender<NativeChildReply>,
    pending: Vec<u8>,
    overflow: bool,
}

impl<R: Read> Read for NativeStderrReader<R> {
    fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
        let count = self.reader.read(block)?;
        for byte in &block[..count] {
            if *byte == b'\n' {
                if !self.overflow
                    && self
                        .pending
                        .starts_with(NATIVE_CHILD_CONTROL_PREFIX.as_bytes())
                {
                    let payload = &self.pending[NATIVE_CHILD_CONTROL_PREFIX.len()..];
                    if let Ok(reply) = serde_json::from_slice::<NativeChildReply>(payload) {
                        let _ = self.replies.send(reply);
                    }
                }
                self.pending.clear();
                self.overflow = false;
            } else if self.pending.len() < NATIVE_CHILD_CONTROL_MAX_BYTES {
                self.pending.push(*byte);
            } else {
                self.overflow = true;
            }
        }
        Ok(count)
    }
}

fn drain_native_stderr(
    child_stderr: impl Read,
    stderr_log: okx_host_launcher::logging::RotatingLog,
    reply_tx: mpsc::Sender<NativeChildReply>,
) {
    okx_host_launcher::logging::drain(
        NativeStderrReader {
            reader: child_stderr,
            replies: reply_tx,
            pending: Vec::new(),
            overflow: false,
        },
        Arc::new(Mutex::new(stderr_log)),
    );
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
struct RuntimeLogSummary {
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

fn bounded_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }

    let mut end = max_bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn command_available(command: &str) -> bool {
    hidden_command(command)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Until the current agent can attest a fresh quiescent account+ledger state,
/// a raw CONTROL operation cannot change the bound exchange environment.
/// This is intentionally narrower than live trading admission.
fn finance_release_parity(
    agent: &EngineEvidence,
    launcher: &LauncherEvidence,
    running_controller_sha256: Option<&str>,
) -> FinanceReleaseParity {
    let mut blockers = Vec::new();
    let agent_tree = agent
        .identity
        .as_ref()
        .map(|identity| identity.source_tree());
    let controller_tree = launcher
        .identity
        .as_ref()
        .map(|identity| identity.source_tree());
    let expected_controller_sha256 = launcher
        .identity
        .as_ref()
        .map(|identity| identity.image_sha256());

    if agent.identity.is_none() {
        blockers.push(FinanceParityBlocker::AgentBinaryOrProvenanceUnverified);
    }
    if launcher.active_state != LauncherSlotState::Ready || !launcher.entrypoint_is_launcher {
        blockers.push(FinanceParityBlocker::ActiveControllerUnverified);
    }
    if launcher.pending_state != LauncherSlotState::None {
        blockers.push(FinanceParityBlocker::ControllerActivationIncomplete);
    }
    if controller_tree.is_none() || agent_tree.is_none() || controller_tree != agent_tree {
        blockers.push(FinanceParityBlocker::ControllerAgentSourceTreeMismatch);
    }
    if expected_controller_sha256.is_none()
        || expected_controller_sha256 != running_controller_sha256
    {
        blockers.push(FinanceParityBlocker::RunningControllerBinaryMismatch);
    }

    FinanceReleaseParity {
        schema: "okx.host-control.release-parity/v1",
        state: if blockers.is_empty() {
            FinanceParityState::Matched
        } else {
            FinanceParityState::Blocked
        },
        source_tree: if blockers.is_empty() {
            agent_tree.map(str::to_owned)
        } else {
            None
        },
        blockers,
        process_recovery_permitted: true,
    }
}

pub fn install_current_executable(
    destination: &Path,
) -> HostControlResult<BootstrapInstallReceipt<'_>> {
    let source = std::env::current_exe()?;
    if !source.is_file() {
        return Err(HostControlError::InvalidInstallSource);
    }
    let expected_hash = okx_host_launcher::sha256_file(&source)?;

    // An already installed bootstrap entrypoint is immutable. Never truncate
    // or replace it just because a second install was requested.
    match fs::symlink_metadata(destination) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(HostControlError::ArtifactVerification(
                    "bootstrap destination is not a plain file",
                ));
            }
            if okx_host_launcher::sha256_file(destination)? != expected_hash {
                return Err(HostControlError::ArtifactVerification(
                    "bootstrap destination conflicts with the selected release",
                ));
            }
            return Ok(BootstrapInstallReceipt {
                installed: true,
                disposition: BootstrapInstallDisposition::Existing,
                destination,
                sha256: expected_hash,
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }

    // create_new fails rather than overwriting an entrypoint created by
    // another process between the initial check and the write.
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let mut input = File::open(&source)?;
    std::io::copy(&mut input, &mut target)?;
    target.sync_all()?;
    drop(target);
    if okx_host_launcher::sha256_file(destination)? != expected_hash {
        return Err(HostControlError::ArtifactVerification(
            "bootstrap copied executable failed SHA-256 validation",
        ));
    }

    Ok(BootstrapInstallReceipt {
        installed: true,
        disposition: BootstrapInstallDisposition::Created,
        destination,
        sha256: expected_hash,
    })
}

fn write_verified_recovery_copy(
    source: &Path,
    target: &Path,
    expected_sha256: &str,
) -> HostControlResult<()> {
    match fs::symlink_metadata(target) {
        Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
            return Err(HostControlError::InvalidExecutionPath);
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // A crash may leave an incomplete file at this dedicated staging path.
    // Rewriting this file cannot mutate installed controller or account data.
    let mut output = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(target)?;
    let mut input = File::open(source)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    drop(output);
    if okx_host_launcher::sha256_file(target)? != expected_sha256 {
        return Err(HostControlError::ControllerUpdateHashMismatch);
    }
    Ok(())
}

#[cfg(windows)]
fn replace_recovery_entrypoint(staged: &Path, installed: &Path) -> HostControlResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let source = wide(staged);
    let destination = wide(installed);
    let ok = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_recovery_entrypoint(staged: &Path, installed: &Path) -> HostControlResult<()> {
    fs::rename(staged, installed)?;
    Ok(())
}

/// Recover an existing stopped, launcher-less CONTROL with the existing
/// native installer. The caller must attest the source against accepted main.
/// The exact old SHA is mandatory; previous bytes are kept for rollback.
pub fn recover_existing_controller<'a>(
    destination: &'a Path,
    expected_old_sha256: &'a str,
) -> HostControlResult<ControllerRecoveryReceipt<'a>> {
    if expected_old_sha256.len() != 64
        || !expected_old_sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(HostControlError::ControllerUpdateStateInvalid);
    }
    let source = std::env::current_exe()?;
    let new_sha = okx_host_launcher::sha256_file(&source)?;
    if new_sha == expected_old_sha256 {
        return Err(HostControlError::ControllerUpdateStateInvalid);
    }
    let parent = destination
        .parent()
        .ok_or(HostControlError::InvalidExecutionPath)?;
    let parent_meta = fs::symlink_metadata(parent)?;
    if !parent_meta.is_dir() || parent_meta.file_type().is_symlink() {
        return Err(HostControlError::InvalidExecutionPath);
    }
    let meta = fs::symlink_metadata(destination)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(HostControlError::InvalidExecutionPath);
    }
    let installed_sha = okx_host_launcher::sha256_file(destination)?;
    let previous = PathBuf::from(format!("{}.recovery-previous", destination.display()));
    let candidate = PathBuf::from(format!("{}.recovery-new", destination.display()));
    let backup_stage = PathBuf::from(format!(
        "{}.recovery-previous.staging",
        destination.display()
    ));

    // This dedicated recovery backup must never overwrite any existing
    // .previous file used by the normal Controller update/rollback owner.
    match fs::symlink_metadata(&previous) {
        Ok(meta) => {
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || okx_host_launcher::sha256_file(&previous)? != expected_old_sha256
            {
                return Err(HostControlError::ControllerUpdateConflict);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if installed_sha == new_sha {
        if !previous.is_file() {
            return Err(HostControlError::ControllerUpdateStateInvalid);
        }
        return Ok(ControllerRecoveryReceipt::ExistingRecovered {
            installed: true,
            destination,
            sha256: new_sha,
            previous_sha256: expected_old_sha256,
        });
    }
    if installed_sha != expected_old_sha256 {
        return Err(HostControlError::ControllerUpdateHashMismatch);
    }

    // Backup must be durable before the single atomic installed-file switch.
    if !previous.exists() {
        write_verified_recovery_copy(destination, &backup_stage, expected_old_sha256)?;
        fs::rename(&backup_stage, &previous)?;
    }
    write_verified_recovery_copy(&source, &candidate, &new_sha)?;
    if okx_host_launcher::sha256_file(destination)? != expected_old_sha256 {
        return Err(HostControlError::ControllerUpdateHashMismatch);
    }
    replace_recovery_entrypoint(&candidate, destination)?;
    if okx_host_launcher::sha256_file(destination)? != new_sha {
        return Err(HostControlError::ControllerUpdateHashMismatch);
    }
    Ok(ControllerRecoveryReceipt::RecoveredLegacyController {
        installed: true,
        destination,
        sha256: new_sha,
        previous_sha256: expected_old_sha256,
        scheduler_changed: false,
        agent_started: false,
    })
}

/// Git is a verification tool, not a separate transport authority. Its origin/main
/// HTTPS reads must stay direct even when the Windows operator shell is proxied.
/// Keep the override process-local; never modify user or system Git configuration.
fn direct_git_command(repo_root: &Path, args: &[&str]) -> std::process::Command {
    let mut command = hidden_command("git");
    command
        .args([
            "-c",
            "http.proxy=",
            "-c",
            "http.https://github.com/iamaman11/okx.proxy=",
            "-c",
            "http.https://github.com/iamaman11/okx.git.proxy=",
        ])
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );

    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "GIT_PROXY_COMMAND",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }

    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installation_receipts_keep_distinct_wire_shapes() {
        let destination = Path::new("controller.exe");
        let existing = serde_json::to_value(ControllerRecoveryReceipt::ExistingRecovered {
            installed: true,
            destination,
            sha256: "new".into(),
            previous_sha256: "old",
        })
        .unwrap();
        assert_eq!(
            existing,
            json!({"installed":true,"disposition":"EXISTING_RECOVERED",
            "destination":"controller.exe","sha256":"new","previous_sha256":"old"})
        );
        let recovered =
            serde_json::to_value(ControllerRecoveryReceipt::RecoveredLegacyController {
                installed: true,
                destination,
                sha256: "new".into(),
                previous_sha256: "old",
                scheduler_changed: false,
                agent_started: false,
            })
            .unwrap();
        assert_eq!(
            recovered,
            json!({"installed":true,"disposition":"RECOVERED_LEGACY_CONTROLLER",
            "destination":"controller.exe","sha256":"new","previous_sha256":"old",
            "scheduler_changed":false,"agent_started":false})
        );
    }

    #[test]
    fn lifecycle_receipts_preserve_disposition_and_omission() {
        assert_eq!(
            serde_json::to_value(AgentLifecycleDetails::AlreadyRunning).unwrap(),
            json!({"disposition":"ALREADY_RUNNING"})
        );
        assert_eq!(
            serde_json::to_value(AgentLifecycleDetails::Started {
                pid: 7,
                runtime_root: RUNTIME_ROOT,
            })
            .unwrap(),
            json!({"disposition":"STARTED","pid":7,"runtime_root":RUNTIME_ROOT})
        );
        assert_eq!(
            serde_json::to_value(AgentLifecycleDetails::Stopped { auto_close: false }).unwrap(),
            json!({"disposition":"STOPPED","auto_close":false})
        );
    }

    #[test]
    fn reconcile_receipts_distinguish_unknown_from_degraded() {
        let desired = serde_json::to_value(AgentDesired::Stopped).unwrap();
        assert_eq!(
            serde_json::to_value(ReconcileDetails::Degraded {
                disposition: "DEGRADED_DESIRED_STATE".into(),
                desired: AgentDesired::Stopped,
                error: "bad state".into(),
            })
            .unwrap(),
            json!({"disposition":"DEGRADED_DESIRED_STATE","desired":desired,"error":"bad state"})
        );
        assert_eq!(
            serde_json::to_value(ReconcileDetails::Observed {
                disposition: "NOOP_STOPPED".into(),
                desired: AgentDesired::Stopped,
                running: false,
                restart_attempt: 0,
                retry_in_ms: None,
            })
            .unwrap(),
            json!({"disposition":"NOOP_STOPPED","desired":desired,"running":false,
                "restart_attempt":0,"retry_in_ms":null})
        );
    }

    #[test]
    fn identity_operation_receipts_preserve_exact_public_wire() {
        let identity = NativeAgentIdentity {
            schema: "okx.agent.identity/v1".into(),
            key_id: "agent-key-1".into(),
            public_key: "base64-public".into(),
        };
        let existing = serde_json::to_value(IdentityInitializationDetails {
            disposition: IdentityDisposition::Existing,
            identity,
        })
        .unwrap();
        assert_eq!(
            existing,
            json!({"disposition":"EXISTING","identity":{
                "schema":"okx.agent.identity/v1","key_id":"agent-key-1",
                "public_key":"base64-public"
            }})
        );
        assert!(existing["identity"].get("private_key").is_none());
        assert!(existing.get("pid").is_none());

        let created = serde_json::to_value(IdentityInitializationDetails {
            disposition: IdentityDisposition::Created,
            identity: serde_json::from_value(existing["identity"].clone()).unwrap(),
        })
        .unwrap();
        assert_eq!(created["disposition"], "CREATED");
        assert_eq!(created["identity"], existing["identity"]);

        let read = serde_json::to_value(AgentIdentityDetails {
            identity: serde_json::from_value(existing["identity"].clone()).unwrap(),
        })
        .unwrap();
        assert_eq!(read, json!({"identity":existing["identity"]}));
        assert!(read.get("disposition").is_none());
    }

    #[test]
    fn native_identity_dto_does_not_accept_unknown_secret_fields() {
        let extra = json!({"schema":"okx.agent.identity/v1",
            "key_id":"agent-key-1", "public_key":"public", "private_key":"secret"});
        assert!(serde_json::from_value::<NativeAgentIdentity>(extra).is_err());
        let missing = json!({"schema":"okx.agent.identity/v1",
            "key_id":"agent-key-1"});
        assert!(serde_json::from_value::<NativeAgentIdentity>(missing).is_err());

        for invalid in [
            json!({"schema":"okx.agent.identity/v0","key_id":"agent-key-1",
                "public_key":"public"}),
            json!({"schema":"okx.agent.identity/v1","key_id":"wrong-key",
                "public_key":"public"}),
            json!({"schema":"okx.agent.identity/v1","key_id":"agent-key-1",
                "public_key":""}),
        ] {
            let identity: NativeAgentIdentity = serde_json::from_value(invalid).unwrap();
            assert!(
                !identity.verified(),
                "invalid native identity cannot be reported"
            );
        }
    }

    #[test]
    fn release_parity_dto_preserves_exact_wire_and_fails_closed_on_bad_launcher() {
        let tree = "b".repeat(40);
        let controller_hash = "a".repeat(64);
        let mut proof = LauncherEvidence {
            active_state: LauncherSlotState::Ready,
            pending_state: LauncherSlotState::None,
            identity: crate::provenance::OwnerReleaseIdentity::checked(
                okx_github::REPOSITORY_ID,
                1,
                2,
                &"a".repeat(40),
                &tree,
                &controller_hash,
            ),
            entrypoint_is_launcher: true,
        };
        let engine = EngineEvidence {
            identity: crate::provenance::OwnerReleaseIdentity::checked(
                okx_github::REPOSITORY_ID,
                3,
                4,
                &"d".repeat(40),
                &tree,
                &"c".repeat(64),
            ),
        };
        let matched = finance_release_parity(&engine, &proof, Some(&controller_hash));
        assert!(matched.matched());
        assert_eq!(
            serde_json::to_value(matched).unwrap(),
            json!({
                "schema":"okx.host-control.release-parity/v1",
                "state":"MATCHED",
                "source_tree":tree,
                "blockers":[],
                "process_recovery_permitted":true
            })
        );

        // Different independently verified trees cannot authorize native
        // finance operations that require an exact ReleaseSet.
        let independent = EngineEvidence {
            identity: crate::provenance::OwnerReleaseIdentity::checked(
                okx_github::REPOSITORY_ID,
                3,
                4,
                &"d".repeat(40),
                &"e".repeat(40),
                &"c".repeat(64),
            ),
        };
        let distinct = finance_release_parity(&independent, &proof, Some(&controller_hash));
        assert!(!distinct.matched());
        assert_eq!(
            serde_json::to_value(distinct).unwrap()["blockers"],
            json!(["CONTROLLER_AGENT_SOURCE_TREE_MISMATCH"])
        );
        proof.pending_state = LauncherSlotState::Invalid;
        let blocked = finance_release_parity(&engine, &proof, None);
        assert!(!blocked.matched());
        assert_eq!(
            serde_json::to_value(blocked).unwrap(),
            json!({
                "schema":"okx.host-control.release-parity/v1",
                "state":"BLOCKED",
                "source_tree":null,
                "blockers":["CONTROLLER_ACTIVATION_INCOMPLETE", "RUNNING_CONTROLLER_BINARY_MISMATCH"],
                "process_recovery_permitted":true
            })
        );
    }

    #[test]
    fn status_and_transport_dto_keep_exact_wire_nulls_and_nested_shape() {
        let installed_agent = crate::provenance::InstalledAgentStatus {
            state: "UNKNOWN",
            reason: "PROVENANCE_MISSING",
            binary_path: PathBuf::from("runtime/okx-agent.exe"),
            binary_present: false,
            binary_sha256: None,
            provenance_path: PathBuf::from("runtime/installed-agent.json"),
            provenance: None,
            diagnostic: None,
        };
        let launcher_evidence = LauncherEvidence {
            active_state: LauncherSlotState::None,
            pending_state: LauncherSlotState::None,
            identity: None,
            entrypoint_is_launcher: false,
        };
        let engine_evidence = EngineEvidence::from_status(&installed_agent);
        let owner_diagnostics = crate::owner_diagnostics::summarize_snapshot(
            &launcher_evidence,
            None,
            &engine_evidence,
            false,
            false,
            None,
            None,
        );
        let owner_wire = serde_json::to_value(&owner_diagnostics).unwrap();
        let fallback = json!({"schema":"okx.account-catalog/v1",
            "status":"CORRUPT_OR_UNAVAILABLE","selectable":false});
        let status = ControlStatusDetails {
            workspace: StatusWorkspace {
                repo_root: CANONICAL_ROOT,
                repo_present: false,
                repository: "iamaman11/okx",
                head: None,
                branch: None,
                clean: None,
                origin: None,
                cargo_available: false,
            },
            installed_agent,
            release_parity: FinanceReleaseParity {
                schema: "okx.host-control.release-parity/v1",
                state: FinanceParityState::Blocked,
                source_tree: None,
                blockers: vec![FinanceParityBlocker::AgentBinaryOrProvenanceUnverified],
                process_recovery_permitted: true,
            },
            research_runtime: None,
            owner_diagnostics,
            account_catalog: AccountCatalogObservation::unavailable(),
            agent_binary_present: false,
            agent_owned_running: false,
            agent_pid: None,
            agent_incarnation: None,
            agent_desired: AgentDesired::Stopped,
            desired_state_path: PathBuf::from("runtime/engine-state.pb"),
            desired_state_error: None,
            job_object_owned: true,
            native_child_control_pipe_attached: false,
            restart_attempt: 0,
            retry_in_ms: None,
            last_reconcile: "NOT_RUN".into(),
            runtime_diagnostics: RuntimeDiagnostics {
                engine: RuntimeLogSummary {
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
                },
            },
        };
        let status_wire = serde_json::to_value(&status).unwrap();
        assert_eq!(
            status_wire,
            json!({
                "workspace":{"repo_root":CANONICAL_ROOT,"repo_present":false,
                    "repository":"iamaman11/okx","head":null,"branch":null,
                    "clean":null,"origin":null,"cargo_available":false},
                "installed_agent":{"state":"UNKNOWN","reason":"PROVENANCE_MISSING",
                    "binary_path":"runtime/okx-agent.exe","binary_present":false,
                    "binary_sha256":null,"provenance_path":"runtime/installed-agent.json",
                    "provenance":null},
                "release_parity":{"schema":"okx.host-control.release-parity/v1",
                    "state":"BLOCKED","source_tree":null,
                    "blockers":["AGENT_BINARY_OR_PROVENANCE_UNVERIFIED"],
                    "process_recovery_permitted":true},
                "research_runtime":null,
                "owner_diagnostics":owner_wire,
                "account_catalog":fallback,
                "agent_binary_present":false,
                "agent_owned_running":false,
                "agent_pid":null,
                "agent_incarnation":null,
                "agent_desired":"STOPPED",
                "desired_state_path":"runtime/engine-state.pb",
                "desired_state_error":null,
                "job_object_owned":true,
                "native_child_control_pipe_attached":false,
                "restart_attempt":0,
                "retry_in_ms":null,
                "last_reconcile":"NOT_RUN",
                "runtime_diagnostics":{"engine":{
                    "root":"runtime",
                    "log_evidence":{"scope":"retained_engine_file_tail",
                        "current_process_scoped":false,"current_startup_attributed":false},
                    "stdout_present":false,"stdout_bytes":null,
                    "stderr_present":false,"stderr_bytes":null,
                    "runtime_event_state":"NOT_OBSERVED","last_runtime_event":null,
                    "startup_markers":{"reference_registry_ready":false,
                        "mailbox_repository_verified":false,"observer_credential_missing":false,
                        "executor_credential_missing":false},
                    "fatal_error":null,"current_process":null
                }}
            })
        );
        assert!(status_wire["installed_agent"].get("diagnostic").is_none());

        let identity = NativeAgentIdentity {
            schema: "okx.agent.identity/v1".into(),
            key_id: "agent-key-1".into(),
            public_key: "base64-public".into(),
        };
        let autostart = json!({"installed":false,"policy_valid":false,"platform":"non-windows"});
        let launcher = okx_host_launcher::status_snapshot();
        let controller_update = serde_json::to_value(&launcher).unwrap();
        let capabilities = json!({
            "schema":HOST_CONTROL_CAPABILITIES_SCHEMA_V1,
            "verified_self_update":true,
            "bounded_control_results":true,
            "bounded_workspace_status":true,
            "self_update_acceptance_marker":"production-baseline-v1",
            "scheduler_action_handoff":false,
            "transient_activator_handoff":false,
            "immutable_launcher_root":true,
            "controller_self_overwrite":false,
            "scheduler_mutation_during_update":false,
            "abort_controller_update":true,
            "acceptance_fail_next_controller_activation":true,
            "background_process_windows":"CREATE_NO_WINDOW",
            "launcher_console_subsystem":false,
            "remote_launcher_root_upgrade":true,
            "launcher":controller_update,
            "cloudflare_direct_transport":{
                "configured":true,"runtime_id":AGENT_CLOUDFLARE_RUNTIME_ID,
                "ws_url":AGENT_CLOUDFLARE_WS_URL,"github_fallback_preserved":true
            },
            "engine":{"runtime_root":RUNTIME_ROOT,"mailbox_issue":10,
                "cloudflare_attached":true,"single_owner":true}
        });
        let transport = TransportStatusDetails {
            host: status,
            identity,
            autostart: autostart::AutostartStatus::unsupported(),
            controller_update: launcher.clone(),
            controller_capabilities: ControllerCapabilities::new(launcher),
        };
        assert_eq!(
            serde_json::to_value(transport).unwrap(),
            json!({
                "host":status_wire,
                "identity":{"schema":"okx.agent.identity/v1","key_id":"agent-key-1",
                    "public_key":"base64-public"},
                "autostart":autostart,
                "controller_update":controller_update,
                "controller_capabilities":capabilities
            })
        );
    }

    #[test]
    fn workspace_status_dto_keeps_exact_public_wire_and_bounded_change_fields() {
        let details = WorkspaceStatusDetails {
            repo_root: CANONICAL_ROOT,
            branch: "main".into(),
            head: "a".repeat(40),
            origin_main: "b".repeat(40),
            divergence_left_right: "1\t0".into(),
            clean: false,
            changes_total: 3,
            changes_returned: 2,
            changes: vec![" M Cargo.toml".into(), "?? docs/new.md".into()],
            changes_truncated: true,
        };
        let wire = serde_json::to_value(details).unwrap();
        assert_eq!(
            wire,
            json!({
                "repo_root":CANONICAL_ROOT,
                "branch":"main",
                "head":"a".repeat(40),
                "origin_main":"b".repeat(40),
                "divergence_left_right":"1\t0",
                "clean":false,
                "changes_total":3,
                "changes_returned":2,
                "changes":[" M Cargo.toml","?? docs/new.md"],
                "changes_truncated":true,
            })
        );
        assert_eq!(wire.as_object().unwrap().len(), 10);
        assert!(wire.get("schema").is_none());
        assert!(wire.get("operation").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn controller_handoff_job_probe_child() {
        if std::env::var_os("OKX_HANDOFF_JOB_PROBE").is_some() {
            std::thread::sleep(Duration::from_secs(20));
        }
    }

    #[cfg(windows)]
    #[test]
    fn controller_handoff_rejects_live_engine_job_without_terminating_it() {
        let root = std::env::temp_dir().join(format!(
            "okx-engine-handoff-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let control = root.join("control");
        let runtime = root.join("runtime");
        fs::create_dir_all(&control).unwrap();
        let mut owner = HostExecutor::with_lifecycle(
            runtime.clone(),
            DesiredStateStore::at(control.join("engine-state.pb")),
            ResearchSupervisor::at(control, runtime).unwrap(),
        )
        .unwrap();
        assert!(owner.ensure_quiescent_controller_handoff().is_ok());

        owner.desired_agent = AgentDesired::Running;
        assert_eq!(
            owner
                .ensure_quiescent_controller_handoff()
                .unwrap_err()
                .code(),
            "CONTROLLER_HANDOFF_NOT_QUIESCENT"
        );
        owner.desired_agent = AgentDesired::Stopped;

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "lifecycle_executor::tests::controller_handoff_job_probe_child",
            ])
            .env("OKX_HANDOFF_JOB_PROBE", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        owner.agent_job.assign(&mut child).unwrap();
        assert!(!owner.agent_job.is_empty().unwrap());
        assert_eq!(
            owner
                .ensure_quiescent_controller_handoff()
                .unwrap_err()
                .code(),
            "CONTROLLER_HANDOFF_NOT_QUIESCENT"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "quiescence check must not stop the owned process"
        );

        owner.agent_job.terminate().unwrap();
        child.wait().unwrap();
        assert!(owner.ensure_quiescent_controller_handoff().is_ok());
        owner.shutdown();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn research_release_gate_never_requires_a_valid_engine_desired_state() {
        let root = std::env::temp_dir().join(format!(
            "research-independent-gate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let control = root.join("control");
        let runtime = root.join("runtime");
        fs::create_dir_all(&control).unwrap();
        fs::write(control.join("engine-state.pb"), b"corrupt Engine state").unwrap();
        let mut owner = HostExecutor::with_lifecycle(
            runtime.clone(),
            DesiredStateStore::at(control.join("engine-state.pb")),
            ResearchSupervisor::at(control, runtime).unwrap(),
        )
        .unwrap();
        assert!(
            owner
                .lifecycle_gate(&HostControlOperation::DeployResearch {
                    run_id: 1,
                    artifact_id: 2,
                    expected_source_tree: "a".repeat(40),
                })
                .is_ok()
        );
        assert!(
            owner
                .lifecycle_gate(&HostControlOperation::StartAgent)
                .is_err()
        );
        owner.shutdown();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn independent_engine_runtime_receipt_is_strict() {
        assert!(validate_engine_contract(
            br#"{"schema":"okx.engine.runtime-contract/v1","runtime_owner":"engine","research_child":false}"#
        ).is_ok());
        for receipt in [
            br#"{"schema":"okx.engine.runtime-contract/v1","runtime_owner":"engine","research_child":true}"#.as_slice(),
            br#"{"schema":"okx.engine.runtime-contract/v1","runtime_owner":"research","research_child":false}"#,
            br#"{"schema":"okx.engine.runtime-contract/v1","runtime_owner":"engine","research_child":false,"research_child":false}"#,
            br#"{"schema":"okx.engine.runtime-contract/v1","runtime_owner":"engine"}"#,
        ] {
            assert!(matches!(
                validate_engine_contract(receipt),
                Err(HostControlError::IndependentEngineRequired)
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn control_reconciles_research_when_engine_image_is_incompatible() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "okx-cutover-fixture-{}-{nonce}",
            std::process::id()
        ));
        let control = root.join("control");
        let runtime = root.join("runtime");
        fs::create_dir_all(&control).unwrap();
        let engine = DesiredStateStore::at(control.join("engine-state.pb"));
        let open = || {
            HostExecutor::with_lifecycle(
                runtime.clone(),
                engine.clone(),
                ResearchSupervisor::at(control.clone(), runtime.clone()).unwrap(),
            )
            .unwrap()
        };
        let research_state_path = control.join("research-state.json");
        let sha = "a".repeat(64);
        fs::create_dir_all(&runtime).unwrap();
        let engine_image = runtime.join("okx-agent.exe");
        fs::write(&engine_image, b"legacy witness must never start").unwrap();
        engine.save(AgentDesiredState::running()).unwrap();
        let mut owner = open();
        assert!(matches!(
            owner.execute(HostControlOperation::StartResearch {
                expected_installed_worker_sha256: sha.clone(),
                existing_catalog_scope_sha256: None,
            }),
            Err(HostControlError::ArtifactVerification(
                "installed research pointer missing"
            ))
        ));
        assert!(!research_state_path.exists());
        drop(owner);

        fs::write(
            &research_state_path,
            serde_json::to_vec(&json!({
                "schema":"okx.host-control.research-desired/v1",
                "desired_running":true,"expected_worker_sha256":sha,"host_scope":"b".repeat(64),
                "process_generation":0
            }))
            .unwrap(),
        )
        .unwrap();
        let mut conflict = open();
        assert!(matches!(
            conflict.reconcile_desired(),
            Err(HostControlError::IndependentEngineRequired)
        ));
        assert!(conflict.agent_child.is_none());
        let research = conflict.research.status_snapshot().unwrap();
        assert!(research.pid.is_none());
        assert_eq!(
            research.phase,
            okx_host_protocol::ResearchRuntimePhase::InvalidProvenance
        );
        assert!(research.retry_in_ms.is_some());
        drop(conflict);

        engine.save(AgentDesiredState::stopped()).unwrap();
        let mut owner = open();
        for command in [
            HostControlOperation::StartAgent,
            HostControlOperation::RestartAgent,
        ] {
            assert!(matches!(
                owner.execute(command),
                Err(HostControlError::IndependentEngineRequired)
            ));
            assert_eq!(engine.load().unwrap(), AgentDesiredState::stopped());
        }
        assert!(owner.agent_child.is_none());
        // A valid, isolated PE without the runtime-contract command. It
        // returns libtest output for the unmatched command and never starts
        // Engine, opens financial state, or attempts to use credentials.
        let candidate = fs::read(std::env::current_exe().unwrap()).unwrap();
        let provenance = InstalledAgentProvenance::verified(
            1,
            2,
            "a".repeat(40),
            "b".repeat(40),
            "1.100.0".into(),
            okx_host_launcher::sha256_bytes(&candidate),
        );
        assert!(matches!(
            owner.install_verified_agent(&candidate, &provenance),
            Err(HostControlError::IndependentEngineRequired)
        ));
        assert_eq!(
            fs::read(&engine_image).unwrap(),
            b"legacy witness must never start"
        );
        assert!(!runtime.join("installed-agent.json").exists());
        assert!(!runtime.join("okx-agent.new.exe").exists());
        drop(owner);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_bootstrap_install_is_idempotent_and_never_overwrites_a_conflict() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("monotonic wall clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "okx-control-bootstrap-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root).expect("private fixture");
        let entrypoint = root.join("okx-host-control.exe");

        let created = install_current_executable(&entrypoint).expect("first native install");
        assert!(matches!(
            created.disposition,
            BootstrapInstallDisposition::Created
        ));
        let expected_hash =
            okx_host_launcher::sha256_file(&std::env::current_exe().unwrap()).expect("source SHA");
        assert_eq!(
            okx_host_launcher::sha256_file(&entrypoint).unwrap(),
            expected_hash
        );

        let retry = install_current_executable(&entrypoint).expect("exact retry");
        assert!(matches!(
            retry.disposition,
            BootstrapInstallDisposition::Existing
        ));
        fs::write(&entrypoint, b"corrupted installed controller").expect("tamper");
        assert!(install_current_executable(&entrypoint).is_err());
        assert_eq!(
            fs::read(&entrypoint).unwrap(),
            b"corrupted installed controller"
        );

        fs::remove_dir_all(root).expect("fixture cleanup");
    }

    #[test]
    fn legacy_controller_recovery_preserves_backup_and_retries_after_staging_crash() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "okx-control-recovery-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root).expect("private fixture");
        let entrypoint = root.join("okx-host-control.exe");
        let old_bytes = b"stopped historical controller fixture";
        fs::write(&entrypoint, old_bytes).expect("old fixture");
        let old_hash = okx_host_launcher::sha256_file(&entrypoint).unwrap();
        assert!(recover_existing_controller(&entrypoint, &"0".repeat(64)).is_err());
        assert_eq!(fs::read(&entrypoint).unwrap(), old_bytes);

        let previous = PathBuf::from(format!("{}.recovery-previous", entrypoint.display()));
        fs::write(&previous, b"unrelated previous release").unwrap();
        assert!(recover_existing_controller(&entrypoint, &old_hash).is_err());
        assert_eq!(fs::read(&entrypoint).unwrap(), old_bytes);
        fs::remove_file(&previous).unwrap();

        fs::write(format!("{}.recovery-new", entrypoint.display()), b"partial").unwrap();
        fs::write(
            format!("{}.recovery-previous.staging", entrypoint.display()),
            b"partial",
        )
        .unwrap();
        let repaired = recover_existing_controller(&entrypoint, &old_hash).unwrap();
        assert!(matches!(
            repaired,
            ControllerRecoveryReceipt::RecoveredLegacyController { .. }
        ));
        assert_eq!(fs::read(&previous).unwrap(), old_bytes);
        let current_hash =
            okx_host_launcher::sha256_file(&std::env::current_exe().unwrap()).unwrap();
        assert_eq!(
            okx_host_launcher::sha256_file(&entrypoint).unwrap(),
            current_hash
        );
        let repeated = recover_existing_controller(&entrypoint, &old_hash).unwrap();
        assert!(matches!(
            repeated,
            ControllerRecoveryReceipt::ExistingRecovered { .. }
        ));
        assert_eq!(fs::read(&previous).unwrap(), old_bytes);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn git_commands_ignore_shell_proxy_and_global_git_configuration() {
        let command = direct_git_command(
            Path::new(okx_host_launcher::WORKSPACE_ROOT),
            &["fetch", "--prune", "origin", "main"],
        );
        let arguments = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        for setting in [
            "http.proxy=",
            "http.https://github.com/iamaman11/okx.proxy=",
            "http.https://github.com/iamaman11/okx.git.proxy=",
        ] {
            assert!(
                arguments
                    .windows(2)
                    .any(|pair| pair[0] == "-c" && pair[1] == setting)
            );
        }

        for name in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "GIT_PROXY_COMMAND",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(
                command.get_envs().any(|(key, value)| {
                    let same_name = if cfg!(windows) {
                        key.to_string_lossy().eq_ignore_ascii_case(name)
                    } else {
                        key == std::ffi::OsStr::new(name)
                    };
                    same_name && value.is_none()
                }),
                "proxy or inherited Git override not removed: {name}"
            );
        }

        assert!(command.get_envs().any(|(key, value)| {
            key == std::ffi::OsStr::new("GIT_CONFIG_NOSYSTEM")
                && value == Some(std::ffi::OsStr::new("1"))
        }));
        assert!(
            ALLOWED_REMOTES
                .iter()
                .all(|remote| remote.starts_with("https://"))
        );
    }
    #[test]
    fn canonical_root_is_fixed() {
        let executor = HostExecutor::canonical().expect("executor");
        assert_eq!(
            executor.repo_root,
            PathBuf::from(okx_host_launcher::WORKSPACE_ROOT)
        );
    }
    #[test]
    fn installed_agent_command_needs_runtime_not_optional_workspace() {
        let executor = HostExecutor::canonical().expect("executor");
        let command = executor.agent_command();
        assert_eq!(command.get_program(), executor.agent_binary().as_os_str());
        assert_eq!(
            command.get_current_dir(),
            Some(executor.runtime_dir().as_path())
        );
        assert_ne!(
            command.get_current_dir(),
            Some(executor.repo_root.as_path())
        );
        assert_eq!(
            DesiredStateStore::canonical().path(),
            Path::new(okx_host_launcher::CONTROL_ROOT).join("engine-state.pb")
        );
    }
    #[test]
    fn remote_allowlist_is_narrow() {
        assert!(ALLOWED_REMOTES.contains(&"https://github.com/iamaman11/okx.git"));
        assert!(!ALLOWED_REMOTES.contains(&"https://github.com/other/okx.git"));
    }
    #[test]
    fn remote_local_build_is_not_a_valid_execution_path() {
        let mut executor = HostExecutor::canonical().expect("executor");
        let error = executor
            .execute(HostControlOperation::BuildAgent)
            .err()
            .expect("remote local build must fail closed");
        assert!(matches!(error, HostControlError::InvalidExecutionPath));
    }
    #[test]
    fn restart_backoff_is_bounded() {
        assert_eq!(RESTART_BACKOFF_SECS, [1, 5, 15, 30, 60]);
    }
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
    // Native cutover process containment uses Windows Job Objects and cmd.exe.
    // The portable diagnostic tests above remain exercised on every host.
    #[cfg(windows)]
    #[test]
    fn native_cutover_child_has_bounded_output_and_one_terminal_result() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("echo BOUNDED-CUTOVER-RECEIPT");
        let bytes = bounded_native_output(&mut command, Duration::from_secs(15))
            .expect("native completed once");
        assert_eq!(
            String::from_utf8(bytes).expect("UTF-8 receipt").trim(),
            "BOUNDED-CUTOVER-RECEIPT"
        );
    }

    #[cfg(windows)]
    #[test]
    fn fast_native_receipts_survive_delayed_job_accounting() {
        // The process handle can be signaled before Job accounting drops to
        // zero; the same bounded path must accept each proven clean exit.
        for _ in 0..24 {
            let mut command = Command::new("cmd");
            command.arg("/C").arg("echo FAST-NATIVE-RECEIPT");
            let bytes = bounded_native_output(&mut command, Duration::from_secs(5))
                .expect("clean fast child must not depend on immediate Job accounting");
            assert_eq!(
                String::from_utf8(bytes).unwrap().trim(),
                "FAST-NATIVE-RECEIPT"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_receipt_rejects_a_surviving_owned_descendant() {
        // The accounting grace is not permission to treat a live grandchild
        // as a completed native operation.
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("logged_child_inherited_pipe_fixture")
            .arg("--nocapture")
            .env("OKX_INHERITED_PIPE_FIXTURE", "1");
        let started = Instant::now();
        let error = bounded_native_output(&mut command, Duration::from_secs(15))
            .expect_err("a descendant still in the Job must block a PASS");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn identity_probe_accepts_only_explicit_versioned_missing_or_present() {
        let missing = br#"{"schema":"okx.agent.identity-probe/v1","state":"MISSING"}"#;
        assert!(parse_identity_probe(missing).unwrap().is_none());

        let present = br#"{"schema":"okx.agent.identity-probe/v1","state":"PRESENT","identity":{"schema":"okx.agent.identity/v1","key_id":"agent-key-1","public_key":"nonempty"}}"#;
        let identity = parse_identity_probe(present).unwrap().unwrap();
        assert_eq!(identity.key_id, "agent-key-1");

        for invalid in [
            br#"{"schema":"okx.agent.identity-probe/v0","state":"MISSING"}"#.as_slice(),
            br#"{"schema":"okx.agent.identity-probe/v1","state":"MISSING","identity":{"schema":"okx.agent.identity/v1","key_id":"agent-key-1","public_key":"x"}}"#,
            br#"{"schema":"okx.agent.identity-probe/v1","state":"PRESENT"}"#,
            br#"{"schema":"okx.agent.identity-probe/v1","state":"UNKNOWN"}"#,
            br#"{"schema":"okx.agent.identity-probe/v1","state":"PRESENT","identity":{"schema":"okx.agent.identity/v1","key_id":"wrong-key","public_key":"x"}}"#,
            br#"{"schema":"okx.agent.identity-probe/v1","state":"PRESENT","identity":{"schema":"okx.agent.identity/v1","key_id":"agent-key-1","public_key":"x","private_key":"NO"}}"#,
        ] {
            let error = parse_identity_probe(invalid).expect_err("no implicit CREATE on bad probe");
            assert_eq!(error.code(), "ARTIFACT_VERIFICATION_FAILED");
        }
    }

    #[test]
    fn native_initialization_receipts_preserve_exact_operation_wire() {
        // These are the two distinct shapes emitted by Engine storage_commands.
        // No null field is inserted when converting the typed receipt back to
        // the public, deliberately generic HostControlResult.details boundary.
        const RELEASE: &str = "0123456789abcdef0123456789abcdef01234567";
        let installation = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"initialize-identity",
            "release":RELEASE,
            "finance": {
                "installation_id":"install-identity",
                "initialize_request_id":"initialize-identity",
                "request_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "source_tree":RELEASE,
                "created_at_ms":123456789,
                "schema_version":8
            }
        });
        let parsed = parse_native_initialization_receipt(
            &serde_json::to_vec(&installation).unwrap(),
            None,
            "install-identity",
            RELEASE,
            "initialize-identity",
        )
        .unwrap();
        let parsed = serde_json::to_value(parsed).unwrap();
        assert_eq!(parsed, installation);
        assert!(parsed.get("account_key").is_none());

        let account = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"initialize-account-id",
            "release":RELEASE,
            "account_key":"demo:account-one"
        });
        let parsed = parse_native_initialization_receipt(
            &serde_json::to_vec(&account).unwrap(),
            Some("demo:account-one"),
            "install-identity",
            RELEASE,
            "initialize-account-id",
        )
        .unwrap();
        let parsed = serde_json::to_value(parsed).unwrap();
        assert_eq!(parsed, account);
        assert!(parsed.get("finance").is_none());
    }

    #[test]
    fn native_account_storage_receipts_preserve_exact_backup_and_restore_wire() {
        const RELEASE: &str = "0123456789abcdef0123456789abcdef01234567";
        let account_key = format!("okx:real:{}", "a".repeat(64));
        let backup = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"account-123",
            "release":RELEASE,
            "account_key":account_key,
            "snapshot_id":"account-123"
        });
        let decoded = parse_native_storage_receipt(
            &serde_json::to_vec(&backup).unwrap(),
            "backup-account",
            "install-identity",
            RELEASE,
            &account_key,
            None,
        )
        .unwrap();
        let decoded = serde_json::to_value(decoded).unwrap();
        assert_eq!(decoded, backup);
        assert!(decoded.get("reconcile_required").is_none());

        let restored = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"restore-operation",
            "release":RELEASE,
            "account_key":account_key,
            "reconcile_required":true
        });
        let decoded = parse_native_storage_receipt(
            &serde_json::to_vec(&restored).unwrap(),
            "restore-account",
            "install-identity",
            RELEASE,
            &account_key,
            Some("restore-operation"),
        )
        .unwrap();
        let decoded = serde_json::to_value(decoded).unwrap();
        assert_eq!(decoded, restored);
        assert!(decoded.get("snapshot_id").is_none());
    }

    #[test]
    fn native_account_storage_receipts_reject_foreign_incomplete_or_ambiguous_effects() {
        const RELEASE: &str = "0123456789abcdef0123456789abcdef01234567";
        let account_key = format!("okx:real:{}", "a".repeat(64));
        let backup = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"account-123",
            "release":RELEASE,
            "account_key":account_key,
            "snapshot_id":"account-123"
        });
        let restored = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"restore-operation",
            "release":RELEASE,
            "account_key":account_key,
            "reconcile_required":true
        });
        for field in [
            "status",
            "installation_id",
            "operation_id",
            "release",
            "account_key",
            "snapshot_id",
        ] {
            let mut missing = backup.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert_eq!(
                parse_native_storage_receipt(
                    &serde_json::to_vec(&missing).unwrap(),
                    "backup-account",
                    "install-identity",
                    RELEASE,
                    &account_key,
                    None,
                )
                .unwrap_err()
                .code(),
                "NATIVE_STORAGE_OUTCOME_UNKNOWN",
                "missing backup field {field}"
            );
        }

        let mut malformed_backup = Vec::new();
        let mut extra = backup.clone();
        extra["untrusted"] = json!("field");
        malformed_backup.push(extra);
        let mut wrong_status = backup.clone();
        wrong_status["status"] = json!("pending");
        malformed_backup.push(wrong_status);
        let mut wrong_operation = backup.clone();
        wrong_operation["operation_id"] = json!("other-account-123");
        malformed_backup.push(wrong_operation);
        let mut wrong_snapshot = backup.clone();
        wrong_snapshot["snapshot_id"] = json!("wrong-prefix-123");
        malformed_backup.push(wrong_snapshot);
        malformed_backup.push(restored.clone());
        for bad in malformed_backup {
            assert_eq!(
                parse_native_storage_receipt(
                    &serde_json::to_vec(&bad).unwrap(),
                    "backup-account",
                    "install-identity",
                    RELEASE,
                    &account_key,
                    None,
                )
                .unwrap_err()
                .code(),
                "NATIVE_STORAGE_OUTCOME_UNKNOWN"
            );
        }

        let mut malformed_restore = Vec::new();
        let mut not_reconciled = restored.clone();
        not_reconciled["reconcile_required"] = json!(false);
        malformed_restore.push(not_reconciled);
        let mut extra_snapshot = restored.clone();
        extra_snapshot["snapshot_id"] = json!("account-123");
        malformed_restore.push(extra_snapshot);
        malformed_restore.push(backup.clone());
        let mut missing_reconcile = restored.clone();
        missing_reconcile
            .as_object_mut()
            .unwrap()
            .remove("reconcile_required");
        malformed_restore.push(missing_reconcile);
        for field in [
            "status",
            "installation_id",
            "operation_id",
            "release",
            "account_key",
        ] {
            let mut missing = restored.clone();
            missing.as_object_mut().unwrap().remove(field);
            malformed_restore.push(missing);
        }
        for bad in malformed_restore {
            assert_eq!(
                parse_native_storage_receipt(
                    &serde_json::to_vec(&bad).unwrap(),
                    "restore-account",
                    "install-identity",
                    RELEASE,
                    &account_key,
                    Some("restore-operation"),
                )
                .unwrap_err()
                .code(),
                "NATIVE_STORAGE_OUTCOME_UNKNOWN"
            );
        }

        // A syntactically complete receipt from a different owner, release or
        // operation is not evidence that this requested mutation completed.
        for (command, wire, installation, expected_release, requested_account, operation) in [
            (
                "backup-account",
                &backup,
                "different-install",
                RELEASE,
                account_key.as_str(),
                None,
            ),
            (
                "backup-account",
                &backup,
                "install-identity",
                "different-tree",
                account_key.as_str(),
                None,
            ),
            (
                "backup-account",
                &backup,
                "install-identity",
                RELEASE,
                "other-account",
                None,
            ),
            (
                "restore-account",
                &restored,
                "install-identity",
                RELEASE,
                account_key.as_str(),
                Some("other-operation"),
            ),
            (
                "restore-account",
                &restored,
                "different-install",
                RELEASE,
                account_key.as_str(),
                Some("restore-operation"),
            ),
            (
                "restore-account",
                &restored,
                "install-identity",
                RELEASE,
                "other-account",
                Some("restore-operation"),
            ),
            (
                "restore-account",
                &restored,
                "install-identity",
                "different-tree",
                account_key.as_str(),
                Some("restore-operation"),
            ),
        ] {
            assert_eq!(
                parse_native_storage_receipt(
                    &serde_json::to_vec(wire).unwrap(),
                    command,
                    installation,
                    expected_release,
                    requested_account,
                    operation,
                )
                .unwrap_err()
                .code(),
                "NATIVE_STORAGE_OUTCOME_UNKNOWN"
            );
        }
        assert_eq!(
            parse_native_storage_receipt(
                b"not-json",
                "backup-account",
                "install-identity",
                RELEASE,
                &account_key,
                None,
            )
            .unwrap_err()
            .code(),
            "NATIVE_STORAGE_OUTCOME_UNKNOWN"
        );
    }

    #[test]
    fn native_initialization_receipts_fail_closed_on_invalid_or_foreign_effects() {
        const RELEASE: &str = "0123456789abcdef0123456789abcdef01234567";
        let installation = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"initialize-identity",
            "release":RELEASE,
            "finance": {
                "installation_id":"install-identity",
                "initialize_request_id":"initialize-identity",
                "request_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "source_tree":RELEASE,
                "created_at_ms":123456789,
                "schema_version":8
            }
        });
        let account = json!({
            "status":"completed",
            "installation_id":"install-identity",
            "operation_id":"initialize-account-id",
            "release":RELEASE,
            "account_key":"demo:account-one"
        });

        let mut bad = Vec::new();
        let mut missing = installation.clone();
        missing.as_object_mut().unwrap().remove("finance");
        bad.push(("missing finance", missing, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["finance"]["source_tree"] = json!("foreign-tree");
        bad.push((
            "foreign finance release",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["finance"]["installation_id"] = json!("foreign-installation");
        bad.push((
            "foreign finance installation",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["finance"]["initialize_request_id"] = json!("foreign-operation");
        bad.push((
            "foreign finance operation",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["finance"]["schema_version"] = json!("1");
        bad.push(("wrong finance type", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["finance"]["schema_version"] = json!(7);
        bad.push(("wrong finance version", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["finance"]["request_sha256"] = json!("abc");
        bad.push(("short finance digest", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["finance"]["request_sha256"] = json!("A".repeat(64));
        bad.push((
            "uppercase finance digest",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["finance"]["created_at_ms"] = json!(0);
        bad.push(("zero finance timestamp", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["finance"]["created_at_ms"] = json!(-1);
        bad.push((
            "negative finance timestamp",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["finance"]["future_field"] = json!(true);
        bad.push((
            "unknown nested finance field",
            wrong,
            None,
            "initialize-identity",
        ));
        let mut wrong = installation.clone();
        wrong["account_key"] = json!("demo:account-one");
        bad.push(("unexpected account", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["status"] = json!("pending");
        bad.push(("unconfirmed state", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["status"] = json!(null);
        bad.push(("null state", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["release"] = json!("foreign-tree");
        bad.push(("foreign release", wrong, None, "initialize-identity"));
        let mut wrong = installation.clone();
        wrong["operation_id"] = json!("foreign-operation");
        bad.push(("foreign operation", wrong, None, "initialize-identity"));
        let mut wrong = installation;
        wrong["installation_id"] = json!("foreign-installation");
        bad.push(("foreign installation", wrong, None, "initialize-identity"));

        let mut missing = account.clone();
        missing.as_object_mut().unwrap().remove("account_key");
        bad.push((
            "missing account key",
            missing,
            Some("demo:account-one"),
            "initialize-account-id",
        ));
        let mut wrong = account.clone();
        wrong["account_key"] = json!(null);
        bad.push((
            "null account key",
            wrong,
            Some("demo:account-one"),
            "initialize-account-id",
        ));
        let mut wrong = account.clone();
        wrong["account_key"] = json!("demo:other-account");
        bad.push((
            "foreign account key",
            wrong,
            Some("demo:account-one"),
            "initialize-account-id",
        ));
        let mut wrong = account.clone();
        wrong["finance"] = json!({});
        bad.push((
            "unexpected finance",
            wrong,
            Some("demo:account-one"),
            "initialize-account-id",
        ));
        let mut wrong = account.clone();
        wrong["future_field"] = json!(true);
        bad.push((
            "unknown account field",
            wrong,
            Some("demo:account-one"),
            "initialize-account-id",
        ));
        let mut wrong = account;
        wrong["status"] = json!("failed");
        bad.push((
            "failed account",
            wrong,
            Some("demo:account-one"),
            "initialize-account-id",
        ));

        for (case, candidate, account, operation) in bad {
            let outcome = parse_native_initialization_receipt(
                &serde_json::to_vec(&candidate).unwrap(),
                account,
                "install-identity",
                RELEASE,
                operation,
            );
            let error = outcome.expect_err(case);
            assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN", "{case}");
        }
        let error = parse_native_initialization_receipt(
            b"not JSON",
            None,
            "install-identity",
            RELEASE,
            "initialize-identity",
        )
        .expect_err("malformed native output never confirms a mutation");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }

    #[cfg(windows)]
    #[test]
    fn absent_identity_probe_nonzero_is_not_a_storage_mutation_result() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("exit /b 1");
        let error = bounded_native_identity_output(&mut command, Duration::from_secs(15))
            .expect_err("nonzero native identity probe is not a valid MISSING reply");
        assert_eq!(error.code(), "COMMAND_FAILED");
    }

    #[cfg(windows)]
    #[test]
    fn identity_probe_timeout_is_not_interpreted_as_missing() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("ping -n 30 127.0.0.1 >nul");
        let error = bounded_native_identity_output(&mut command, Duration::from_millis(30))
            .expect_err("a hung read-only probe cannot authorize initialization");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }

    #[cfg(windows)]
    #[test]
    fn logged_child_bounded_completion_and_failure_codes() {
        let root =
            std::env::temp_dir().join(format!("okx-logged-child-test-{}", std::process::id()));
        let mut success = Command::new("cmd");
        success.arg("/C").arg("echo completed");
        run_logged_child(
            &mut success,
            okx_host_launcher::logging::RotatingLog::open(root.join("pass.log")).unwrap(),
            okx_host_launcher::logging::RotatingLog::open(root.join("pass.err")).unwrap(),
            Duration::from_secs(15),
            "test fixture",
        )
        .expect("completed child has terminal status and drained logs");

        let mut failed = Command::new("cmd");
        failed.arg("/C").arg("exit /b 7");
        let error = run_logged_child(
            &mut failed,
            okx_host_launcher::logging::RotatingLog::open(root.join("fail.log")).unwrap(),
            okx_host_launcher::logging::RotatingLog::open(root.join("fail.err")).unwrap(),
            Duration::from_secs(15),
            "test fixture",
        )
        .expect_err("failed cargo child is not PASS");
        assert_eq!(error.code(), "COMMAND_FAILED");

        let mut hung = Command::new("cmd");
        hung.arg("/C").arg("ping -n 30 127.0.0.1 >nul");
        let error = run_logged_child(
            &mut hung,
            okx_host_launcher::logging::RotatingLog::open(root.join("hung.log")).unwrap(),
            okx_host_launcher::logging::RotatingLog::open(root.join("hung.err")).unwrap(),
            Duration::from_millis(30),
            "test fixture",
        )
        .expect_err("a hung cargo child must be stopped");
        assert_eq!(error.code(), "COMMAND_TIMED_OUT");
    }

    #[test]
    fn logged_pipe_drain_deadline_does_not_join_a_stuck_reader() {
        let (tx, rx) = mpsc::channel::<()>();
        let stuck = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        let finished = std::thread::spawn(|| {});
        let began = Instant::now();
        assert!(!joined_log_drains_within(
            finished,
            stuck,
            Duration::from_millis(30)
        ));
        assert!(began.elapsed() < Duration::from_secs(2));
        drop(tx);
    }

    #[test]
    fn logged_pipe_observation_requires_real_eof_not_failed_read() {
        struct FailedRead;
        impl Read for FailedRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("injected log pipe loss"))
            }
        }
        let failed_eof = Arc::new(AtomicBool::new(false));
        let mut failed = EofObservedReader {
            input: FailedRead,
            eof: Arc::clone(&failed_eof),
        };
        assert!(failed.read(&mut [0u8; 1]).is_err());
        assert!(!failed_eof.load(Ordering::Acquire));

        let good_eof = Arc::new(AtomicBool::new(false));
        let mut good = EofObservedReader {
            input: io::Cursor::new(b"x"),
            eof: Arc::clone(&good_eof),
        };
        assert_eq!(good.read(&mut [0u8; 1]).unwrap(), 1);
        assert!(!good_eof.load(Ordering::Acquire));
        assert_eq!(good.read(&mut [0u8; 1]).unwrap(), 0);
        assert!(good_eof.load(Ordering::Acquire));
    }

    #[test]
    fn workspace_timeout_has_a_distinct_non_storage_error_code() {
        assert_eq!(
            HostControlError::CommandTimedOut("cargo test").code(),
            "COMMAND_TIMED_OUT"
        );
        assert_ne!(
            HostControlError::CommandTimedOut("cargo test").code(),
            HostControlError::NativeStorageOutcomeUnknown.code()
        );
    }

    #[cfg(windows)]
    #[test]
    fn logged_child_inherited_pipe_fixture() {
        if std::env::var_os("OKX_INHERITED_PIPE_FIXTURE").is_none() {
            return;
        }
        // This child exits successfully while its grandchild retains both
        // logging pipes. The caller must not report a false PASS or hang.
        let mut grandchild = Command::new("cmd")
            .arg("/C")
            .arg("ping -n 30 127.0.0.1 >nul")
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("fixture grandchild launched");
        // Nonblocking reap only: it must still own the inherited pipes when
        // this fixture exits, so the calling Job can prove descendant cleanup.
        let _ = grandchild.try_wait();
    }

    #[cfg(windows)]
    #[test]
    fn logged_child_with_inherited_pipe_descendant_is_not_pass() {
        let root =
            std::env::temp_dir().join(format!("okx-logged-descendant-test-{}", std::process::id()));
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("logged_child_inherited_pipe_fixture")
            .arg("--nocapture")
            .env("OKX_INHERITED_PIPE_FIXTURE", "1");
        let started = Instant::now();
        let error = run_logged_child(
            &mut command,
            okx_host_launcher::logging::RotatingLog::open(root.join("stdout.log")).unwrap(),
            okx_host_launcher::logging::RotatingLog::open(root.join("stderr.log")).unwrap(),
            Duration::from_secs(15),
            "test fixture",
        )
        .expect_err("a successful parent with an active grandchild is not terminal PASS");
        assert_eq!(error.code(), "COMMAND_TIMED_OUT");
        assert!(started.elapsed() < Duration::from_secs(22));
    }

    #[cfg(windows)]
    #[test]
    fn timed_out_native_cutover_is_typed_unknown_not_replayed() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("ping -n 30 127.0.0.1 >nul");
        let error = bounded_native_output(&mut command, Duration::from_millis(30))
            .expect_err("the child must be terminated and its outcome uncertain");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }

    #[cfg(windows)]
    #[test]
    fn oversized_native_mutation_receipt_is_unknown_not_retryable() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(format!(
            "echo {}",
            "x".repeat(NATIVE_REPLY_MAX_BYTES as usize + 64)
        ));
        let error = bounded_native_output(&mut command, Duration::from_secs(15))
            .expect_err("an oversized receipt cannot confirm a completed native effect");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }
    #[cfg(windows)]
    #[test]
    fn credential_child_consumes_stdin_under_job_with_deadline() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("more >nul");
        bounded_native_secret_input(
            &mut command,
            b"fixture-secret-only",
            Duration::from_secs(15),
        )
        .expect("bounded credential child should exit after stdin EOF");
    }
    #[cfg(windows)]
    #[test]
    fn credential_child_timeout_is_unknown_not_success() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("ping -n 30 127.0.0.1 >nul");
        let error = bounded_native_secret_input(
            &mut command,
            b"fixture-secret-only",
            Duration::from_millis(30),
        )
        .expect_err("credential operation without terminal receipt remains unknown");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }
    #[cfg(windows)]
    #[test]
    fn credential_child_failed_exit_does_not_prove_no_effect() {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("more >nul & exit /b 1");
        let error = bounded_native_secret_input(
            &mut command,
            b"fixture-secret-only",
            Duration::from_secs(15),
        )
        .expect_err("a nonzero exit after stdin delivery is an uncertain effect");
        assert_eq!(error.code(), "NATIVE_STORAGE_OUTCOME_UNKNOWN");
    }
    #[test]
    fn workspace_diagnostic_text_is_byte_bounded_and_utf8_safe() {
        let value = "é".repeat(400);
        let bounded = bounded_utf8(&value, WORKSPACE_STATUS_MAX_CHANGE_BYTES);
        assert!(bounded.len() <= WORKSPACE_STATUS_MAX_CHANGE_BYTES);
        assert!(std::str::from_utf8(bounded.as_bytes()).is_ok());
    }
    #[test]
    fn workspace_diagnostic_count_is_intentionally_small() {
        assert_eq!(WORKSPACE_STATUS_MAX_CHANGES, 16);
        assert_eq!(WORKSPACE_STATUS_MAX_CHANGE_BYTES, 512);
    }
    #[test]
    fn rotating_redacted_stderr_preserves_child_shutdown_reply() {
        let root = std::env::temp_dir().join(format!(
            "okx-child-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("stderr.log");
        let reply = NativeChildReply {
            schema: NATIVE_CHILD_CONTROL_SCHEMA_V1.into(),
            request_id: "shutdown_test_0001".into(),
            outcome: "DRAINED".into(),
        };
        let input = format!(
            "apiKey=NEVER_PERSIST_THIS\n{}{}\n",
            NATIVE_CHILD_CONTROL_PREFIX,
            serde_json::to_string(&reply).unwrap()
        );
        let (tx, rx) = mpsc::channel();
        drain_native_stderr(
            std::io::Cursor::new(input),
            okx_host_launcher::logging::RotatingLog::open(&path).unwrap(),
            tx,
        );
        assert!(rx.recv().unwrap().valid_for("shutdown_test_0001"));
        let text = fs::read_to_string(path).unwrap();
        assert!(!text.contains("NEVER_PERSIST_THIS"));
        assert!(text.contains("redacted"));
    }

    #[test]
    fn native_stderr_read_failure_never_claims_complete_log_evidence() {
        struct FailsAfterOneRead {
            bytes: Vec<u8>,
            sent: bool,
        }
        impl Read for FailsAfterOneRead {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.sent {
                    return Err(io::Error::other("injected stderr pipe failure"));
                }
                self.sent = true;
                let len = self.bytes.len();
                buf[..len].copy_from_slice(&self.bytes);
                Ok(len)
            }
        }

        let root = std::env::temp_dir().join(format!(
            "okx-failed-native-stderr-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let log_path = root.join("stderr.log");
        let log = okx_host_launcher::logging::RotatingLog::open(&log_path).unwrap();
        let health = log.health();
        let reply = NativeChildReply {
            schema: NATIVE_CHILD_CONTROL_SCHEMA_V1.into(),
            request_id: "shutdown_failure_test_0001".into(),
            outcome: "DRAINED".into(),
        };
        let bytes = format!(
            "child started\n{}{}\n",
            NATIVE_CHILD_CONTROL_PREFIX,
            serde_json::to_string(&reply).unwrap()
        )
        .into_bytes();
        assert!(bytes.len() < 4096);
        let (tx, rx) = mpsc::channel();
        drain_native_stderr(FailsAfterOneRead { bytes, sent: false }, log, tx);

        assert!(rx.recv().unwrap().valid_for("shutdown_failure_test_0001"));
        assert!(!health.complete(), "a failed pipe read loses log evidence");
        assert!(
            fs::read_to_string(&log_path)
                .unwrap()
                .contains("child started")
        );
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
