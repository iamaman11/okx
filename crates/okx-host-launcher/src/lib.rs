pub mod logging;
pub mod stdio_capture;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const REPOSITORY_ID: u64 = 1_388_071_566;
pub const PRODUCT_ROOT: &str = r"C:\okx";
pub const CONTROL_ROOT: &str = r"C:\okx\control";
pub const RUNTIME_ROOT: &str = r"C:\okx\runtime";
pub const WORKSPACE_ROOT: &str = r"C:\okx\workspace";
pub const LAUNCHER_PATH: &str = r"C:\okx\control\okx-host-launcher.exe";
pub const ENTRYPOINT_PATH: &str = r"C:\okx\control\okx-host-control.exe";
pub const VERSIONS_ROOT: &str = r"C:\okx\control\versions";
pub const ACTIVE_PATH: &str = r"C:\okx\control\active-controller.json";
pub const STAGED_PATH: &str = r"C:\okx\control\staged-controller.json";
pub const PENDING_PATH: &str = r"C:\okx\control\activation\pending.json";
pub const READY_PATH: &str = r"C:\okx\control\activation\ready.json";
pub const LAST_RESULT_PATH: &str = r"C:\okx\control\activation\last-result.json";
pub const FAIL_NEXT_PATH: &str = r"C:\okx\control\activation\fail-next.json";

const ACTIVE_SCHEMA_V1: &str = "okx.host-launcher.active/v1";
const STAGED_SCHEMA_V1: &str = "okx.host-launcher.staged/v1";
const ACTIVATION_SCHEMA_V1: &str = "okx.host-launcher.activation/v1";
const READY_SCHEMA_V1: &str = "okx.host-launcher.ready/v1";
const RESULT_SCHEMA_V1: &str = "okx.host-launcher.activation-result/v1";
const FAIL_NEXT_SCHEMA_V1: &str = "okx.host-launcher.fail-next/v1";
#[cfg(windows)]
const CONTROLLER_MUTEX: &str = r"Local\iamaman11-okx-host-control";
#[cfg(windows)]
const LAUNCHER_MUTEX: &str = r"Local\iamaman11-okx-host-launcher";

#[derive(Debug, Error)]
pub enum LauncherError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("launcher state is invalid")]
    InvalidState,
    #[error("launcher root is not installed")]
    RootNotInstalled,
    #[error("launcher root already exists with different immutable content")]
    RootConflict,
    #[error("controller version SHA-256 mismatch")]
    HashMismatch,
    #[error("another controller activation is already pending")]
    ActivationConflict,
    #[error("no staged controller update exists")]
    NotStaged,
    #[error("controller readiness proof is invalid")]
    InvalidReadiness,
    #[error("launcher is already running")]
    AlreadyRunning,
    #[error("Windows launcher runtime is unavailable on this platform")]
    UnsupportedPlatform,
    #[error("controller process launch failed")]
    ControllerLaunch,
}

pub type LauncherResult<T> = Result<T, LauncherError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerVersion {
    pub repository_id: u64,
    pub run_id: u64,
    pub artifact_id: u64,
    pub source_head_sha: String,
    pub source_tree: String,
    pub rust_version: String,
    pub controller_sha256: String,
}

impl ControllerVersion {
    pub fn validate(&self) -> LauncherResult<()> {
        if self.repository_id != REPOSITORY_ID
            || self.run_id == 0
            || self.artifact_id == 0
            || !lower_hex(&self.source_head_sha, 40)
            || !lower_hex(&self.source_tree, 40)
            || !lower_hex(&self.controller_sha256, 64)
            || self.rust_version.trim().is_empty()
        {
            return Err(LauncherError::InvalidState);
        }
        Ok(())
    }

    pub fn binary_path(&self) -> LauncherResult<PathBuf> {
        self.validate()?;
        Ok(Path::new(VERSIONS_ROOT)
            .join(&self.controller_sha256)
            .join("okx-host-control.exe"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveController {
    pub schema: String,
    pub repository_id: u64,
    pub active: ControllerVersion,
    pub previous: Option<ControllerVersion>,
}

impl ActiveController {
    fn new(active: ControllerVersion, previous: Option<ControllerVersion>) -> Self {
        Self {
            schema: ACTIVE_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            active,
            previous,
        }
    }

    fn validate(&self) -> LauncherResult<()> {
        if self.schema != ACTIVE_SCHEMA_V1 || self.repository_id != REPOSITORY_ID {
            return Err(LauncherError::InvalidState);
        }
        self.active.validate()?;
        if let Some(previous) = &self.previous {
            previous.validate()?;
            if previous.controller_sha256 == self.active.controller_sha256 {
                return Err(LauncherError::InvalidState);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StagedController {
    schema: String,
    repository_id: u64,
    candidate: ControllerVersion,
}

impl StagedController {
    fn new(candidate: ControllerVersion) -> Self {
        Self {
            schema: STAGED_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            candidate,
        }
    }

    fn validate(&self) -> LauncherResult<()> {
        if self.schema != STAGED_SCHEMA_V1 || self.repository_id != REPOSITORY_ID {
            return Err(LauncherError::InvalidState);
        }
        self.candidate.validate()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub creation_time_100ns: u64,
}

impl ProcessIdentity {
    fn validate(&self) -> LauncherResult<()> {
        if self.pid == 0 || self.creation_time_100ns == 0 {
            return Err(LauncherError::InvalidState);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationRecord {
    pub schema: String,
    pub repository_id: u64,
    pub request_id: String,
    pub old_controller: ProcessIdentity,
    pub previous: ControllerVersion,
    pub candidate: ControllerVersion,
    pub terminal_ack: bool,
}

impl ActivationRecord {
    fn validate(&self) -> LauncherResult<()> {
        if self.schema != ACTIVATION_SCHEMA_V1
            || self.repository_id != REPOSITORY_ID
            || !valid_request_id(&self.request_id)
        {
            return Err(LauncherError::InvalidState);
        }
        self.old_controller.validate()?;
        self.previous.validate()?;
        self.candidate.validate()?;
        if self.previous.controller_sha256 == self.candidate.controller_sha256 {
            return Err(LauncherError::InvalidState);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadyRecord {
    schema: String,
    repository_id: u64,
    request_id: String,
    controller_sha256: String,
    controller: ProcessIdentity,
}

impl ReadyRecord {
    fn validate_for(&self, pending: &ActivationRecord) -> LauncherResult<()> {
        if self.schema != READY_SCHEMA_V1
            || self.repository_id != REPOSITORY_ID
            || self.request_id != pending.request_id
            || self.controller_sha256 != pending.candidate.controller_sha256
        {
            return Err(LauncherError::InvalidReadiness);
        }
        self.controller.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FailNextActivation {
    schema: String,
    repository_id: u64,
    candidate_sha256: String,
}

impl FailNextActivation {
    fn validate(&self) -> LauncherResult<()> {
        if self.schema != FAIL_NEXT_SCHEMA_V1
            || self.repository_id != REPOSITORY_ID
            || !lower_hex(&self.candidate_sha256, 64)
        {
            return Err(LauncherError::InvalidState);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ActivationOutcome {
    Committed,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ActivationReason {
    ReadyProofAccepted,
    ProvisionalControllerNotReady,
    ReadyProcessNotRunning,
    CandidateExitedBeforeReady,
}

impl ActivationReason {
    fn outcome(self) -> ActivationOutcome {
        match self {
            Self::ReadyProofAccepted => ActivationOutcome::Committed,
            Self::ProvisionalControllerNotReady
            | Self::ReadyProcessNotRunning
            | Self::CandidateExitedBeforeReady => ActivationOutcome::RolledBack,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivationResult {
    schema: String,
    repository_id: u64,
    request_id: String,
    outcome: ActivationOutcome,
    candidate_sha256: String,
    previous_sha256: String,
    reason: ActivationReason,
}

impl ActivationResult {
    fn validate(&self) -> LauncherResult<()> {
        if self.schema != RESULT_SCHEMA_V1
            || self.repository_id != REPOSITORY_ID
            || !valid_request_id(&self.request_id)
            || !lower_hex(&self.candidate_sha256, 64)
            || !lower_hex(&self.previous_sha256, 64)
            || self.candidate_sha256 == self.previous_sha256
            || self.outcome != self.reason.outcome()
        {
            return Err(LauncherError::InvalidState);
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct InstallRootReceipt {
    installed: bool,
    launcher_path: &'static str,
    launcher_sha256: String,
    active_controller_sha256: String,
    scheduler_action_required: &'static str,
}

pub fn install_root(
    launcher_bytes: &[u8],
    launcher_sha256: &str,
    active: ControllerVersion,
    controller_bytes: &[u8],
) -> LauncherResult<InstallRootReceipt> {
    active.validate()?;
    if !lower_hex(launcher_sha256, 64) || sha256_bytes(launcher_bytes) != launcher_sha256 {
        return Err(LauncherError::HashMismatch);
    }
    if sha256_bytes(controller_bytes) != active.controller_sha256 {
        return Err(LauncherError::HashMismatch);
    }

    // All conflicts are checked before the first directory or binary write.
    match fs::symlink_metadata(CONTROL_ROOT) {
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            return Err(LauncherError::RootConflict);
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    match fs::symlink_metadata(LAUNCHER_PATH) {
        Ok(metadata) => {
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || sha256_file(Path::new(LAUNCHER_PATH))? != launcher_sha256
            {
                return Err(LauncherError::RootConflict);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let prior = load_active()?;
    if prior
        .as_ref()
        .is_some_and(|existing| existing.active != active)
    {
        return Err(LauncherError::RootConflict);
    }
    let version_path = active.binary_path()?;
    match fs::symlink_metadata(&version_path) {
        Ok(metadata) => {
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || sha256_file(&version_path)? != active.controller_sha256
            {
                return Err(LauncherError::HashMismatch);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    fs::create_dir_all(CONTROL_ROOT)?;
    if !Path::new(LAUNCHER_PATH).exists() {
        write_atomic_bytes(Path::new(LAUNCHER_PATH), launcher_bytes)?;
    }
    stage_version(&active, controller_bytes)?;

    if prior.is_none() {
        save_json(
            Path::new(ACTIVE_PATH),
            &ActiveController::new(active.clone(), None),
        )?;
    }

    Ok(InstallRootReceipt {
        installed: true,
        launcher_path: LAUNCHER_PATH,
        launcher_sha256: launcher_sha256.to_owned(),
        active_controller_sha256: active.controller_sha256,
        scheduler_action_required: "okx-host-control.exe run (immutable launcher entrypoint after root migration)",
    })
}

pub fn active_controller_binary_path() -> LauncherResult<PathBuf> {
    let active = load_active()?.ok_or(LauncherError::RootNotInstalled)?;
    verify_version(&active.active)?;
    active.active.binary_path()
}

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum EntrypointDisposition {
    Existing,
    ReplacedControllerEntrypoint,
}

#[derive(Serialize)]
pub struct EntrypointReceipt {
    installed: bool,
    disposition: EntrypointDisposition,
    entrypoint_path: &'static str,
    entrypoint_sha256: String,
}

pub fn install_launcher_entrypoint(
    expected_launcher_sha256: &str,
    expected_controller_sha256: &str,
) -> LauncherResult<EntrypointReceipt> {
    if !lower_hex(expected_launcher_sha256, 64) || !lower_hex(expected_controller_sha256, 64) {
        return Err(LauncherError::InvalidState);
    }
    let launcher = Path::new(LAUNCHER_PATH);
    let entrypoint = Path::new(ENTRYPOINT_PATH);
    if !launcher.is_file() || sha256_file(launcher)? != expected_launcher_sha256 {
        return Err(LauncherError::HashMismatch);
    }
    if !entrypoint.is_file() {
        return Err(LauncherError::RootConflict);
    }

    let current = sha256_file(entrypoint)?;
    if current == expected_launcher_sha256 {
        return Ok(EntrypointReceipt {
            installed: true,
            disposition: EntrypointDisposition::Existing,
            entrypoint_path: ENTRYPOINT_PATH,
            entrypoint_sha256: current,
        });
    }
    if current != expected_controller_sha256 {
        return Err(LauncherError::RootConflict);
    }

    let temp = PathBuf::from(format!("{ENTRYPOINT_PATH}.launcher-new"));
    fs::copy(launcher, &temp)?;
    if sha256_file(&temp)? != expected_launcher_sha256 {
        let _ = fs::remove_file(&temp);
        return Err(LauncherError::HashMismatch);
    }
    atomic_replace(&temp, entrypoint)?;
    if sha256_file(entrypoint)? != expected_launcher_sha256 {
        return Err(LauncherError::HashMismatch);
    }

    Ok(EntrypointReceipt {
        installed: true,
        disposition: EntrypointDisposition::ReplacedControllerEntrypoint,
        entrypoint_path: ENTRYPOINT_PATH,
        entrypoint_sha256: expected_launcher_sha256.to_owned(),
    })
}

#[derive(Serialize)]
#[serde(tag = "disposition", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UpgradeRootReceipt {
    Existing {
        upgraded: bool,
        launcher_sha256: String,
        scheduler_definition_changed: bool,
    },
    Replaced {
        upgraded: bool,
        launcher_sha256: String,
        previous_launcher_sha256: String,
        scheduler_definition_changed: bool,
        entrypoint_path: &'static str,
    },
}

pub fn upgrade_launcher_root(
    candidate_bytes: &[u8],
    candidate_sha256: &str,
    expected_current_sha256: &str,
) -> LauncherResult<UpgradeRootReceipt> {
    if !lower_hex(candidate_sha256, 64)
        || !lower_hex(expected_current_sha256, 64)
        || sha256_bytes(candidate_bytes) != candidate_sha256
    {
        return Err(LauncherError::HashMismatch);
    }

    if load_pending()?.is_some() {
        return Err(LauncherError::ActivationConflict);
    }
    let _guard = LauncherGuard::acquire()?;
    let source = Path::new(LAUNCHER_PATH);
    let entrypoint = Path::new(ENTRYPOINT_PATH);
    if !source.is_file() || !entrypoint.is_file() {
        return Err(LauncherError::RootNotInstalled);
    }

    let source_hash = sha256_file(source)?;
    let entrypoint_hash = sha256_file(entrypoint)?;
    if source_hash == candidate_sha256 && entrypoint_hash == candidate_sha256 {
        return Ok(UpgradeRootReceipt::Existing {
            upgraded: true,
            launcher_sha256: candidate_sha256.to_owned(),
            scheduler_definition_changed: false,
        });
    }

    let recoverable = (source_hash == candidate_sha256 || source_hash == expected_current_sha256)
        && entrypoint_hash == expected_current_sha256;
    if !recoverable {
        return Err(LauncherError::RootConflict);
    }

    if source_hash == expected_current_sha256 {
        write_atomic_bytes(source, candidate_bytes)?;
    }
    if sha256_file(source)? != candidate_sha256 {
        return Err(LauncherError::HashMismatch);
    }

    if entrypoint_hash == expected_current_sha256 {
        write_atomic_bytes(entrypoint, candidate_bytes)?;
    }
    if sha256_file(entrypoint)? != candidate_sha256 {
        return Err(LauncherError::HashMismatch);
    }

    Ok(UpgradeRootReceipt::Replaced {
        upgraded: true,
        launcher_sha256: candidate_sha256.to_owned(),
        previous_launcher_sha256: expected_current_sha256.to_owned(),
        scheduler_definition_changed: false,
        entrypoint_path: ENTRYPOINT_PATH,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ReceiptDisposition {
    Existing,
    Created,
}

#[derive(Serialize)]
pub struct StageUpdateReceipt {
    staged: bool,
    disposition: ReceiptDisposition,
    candidate: ControllerVersion,
}

pub fn stage_update(
    candidate: ControllerVersion,
    bytes: &[u8],
) -> LauncherResult<StageUpdateReceipt> {
    candidate.validate()?;
    let active = load_active()?.ok_or(LauncherError::RootNotInstalled)?;
    if candidate.controller_sha256 == active.active.controller_sha256 {
        return Err(LauncherError::ActivationConflict);
    }
    if load_pending()?.is_some() {
        return Err(LauncherError::ActivationConflict);
    }
    if sha256_bytes(bytes) != candidate.controller_sha256 {
        return Err(LauncherError::HashMismatch);
    }

    if let Some(existing) = load_staged()? {
        if existing.candidate == candidate {
            verify_version(&candidate)?;
            return Ok(StageUpdateReceipt {
                staged: true,
                disposition: ReceiptDisposition::Existing,
                candidate,
            });
        }
        return Err(LauncherError::ActivationConflict);
    }

    stage_version(&candidate, bytes)?;
    save_json(
        Path::new(STAGED_PATH),
        &StagedController::new(candidate.clone()),
    )?;
    Ok(StageUpdateReceipt {
        staged: true,
        disposition: ReceiptDisposition::Created,
        candidate,
    })
}

#[derive(Serialize)]
pub struct HandoffReceipt {
    handoff_prepared: bool,
    disposition: ReceiptDisposition,
    activation: ActivationRecord,
}

pub fn prepare_activation(request_id: &str) -> LauncherResult<HandoffReceipt> {
    if !valid_request_id(request_id) {
        return Err(LauncherError::InvalidState);
    }
    let old_controller = current_process_identity()?;

    if let Some(existing) = load_pending()? {
        if existing.request_id == request_id && existing.old_controller == old_controller {
            return Ok(HandoffReceipt {
                handoff_prepared: true,
                disposition: ReceiptDisposition::Existing,
                activation: existing,
            });
        }
        return Err(LauncherError::ActivationConflict);
    }

    let active = load_active()?.ok_or(LauncherError::RootNotInstalled)?;
    let staged = load_staged()?.ok_or(LauncherError::NotStaged)?;
    verify_version(&active.active)?;
    verify_version(&staged.candidate)?;
    if active.active.controller_sha256 == staged.candidate.controller_sha256 {
        return Err(LauncherError::ActivationConflict);
    }

    let pending = ActivationRecord {
        schema: ACTIVATION_SCHEMA_V1.to_owned(),
        repository_id: REPOSITORY_ID,
        request_id: request_id.to_owned(),
        old_controller,
        previous: active.active,
        candidate: staged.candidate,
        terminal_ack: false,
    };
    pending.validate()?;
    if Path::new(READY_PATH).exists() {
        fs::remove_file(READY_PATH)?;
    }
    save_json(Path::new(PENDING_PATH), &pending)?;

    Ok(HandoffReceipt {
        handoff_prepared: true,
        disposition: ReceiptDisposition::Created,
        activation: pending,
    })
}

#[derive(Serialize)]
pub struct TerminalAckReceipt {
    request_id: String,
    terminal_ack: bool,
}

impl TerminalAckReceipt {
    pub fn confirmed(request_id: String) -> Self {
        Self {
            request_id,
            terminal_ack: true,
        }
    }
}

pub fn mark_terminal_ack(request_id: &str) -> LauncherResult<TerminalAckReceipt> {
    let mut pending = load_pending()?.ok_or(LauncherError::NotStaged)?;
    if pending.request_id != request_id {
        return Err(LauncherError::ActivationConflict);
    }
    if !pending.terminal_ack {
        pending.terminal_ack = true;
        save_json(Path::new(PENDING_PATH), &pending)?;
    }
    Ok(TerminalAckReceipt::confirmed(pending.request_id))
}

pub fn pending_activation() -> LauncherResult<Option<ActivationRecord>> {
    load_pending()
}

#[derive(Serialize)]
pub struct ActivationFailureArmReceipt {
    armed: bool,
    candidate_sha256: String,
}

pub fn arm_fail_next_activation() -> LauncherResult<ActivationFailureArmReceipt> {
    if load_pending()?.is_some() {
        return Err(LauncherError::ActivationConflict);
    }
    let staged = load_staged()?.ok_or(LauncherError::NotStaged)?;
    let marker = FailNextActivation {
        schema: FAIL_NEXT_SCHEMA_V1.to_owned(),
        repository_id: REPOSITORY_ID,
        candidate_sha256: staged.candidate.controller_sha256,
    };
    save_json(Path::new(FAIL_NEXT_PATH), &marker)?;
    Ok(ActivationFailureArmReceipt {
        armed: true,
        candidate_sha256: marker.candidate_sha256,
    })
}

pub fn consume_fail_next_activation(request_id: &str) -> LauncherResult<bool> {
    let Some(marker) = load_optional::<FailNextActivation>(Path::new(FAIL_NEXT_PATH))? else {
        return Ok(false);
    };
    marker.validate()?;
    let pending = load_pending()?.ok_or(LauncherError::InvalidState)?;
    if !pending.terminal_ack
        || pending.request_id != request_id
        || marker.candidate_sha256 != pending.candidate.controller_sha256
        || sha256_file(&std::env::current_exe()?)? != pending.candidate.controller_sha256
    {
        return Err(LauncherError::InvalidState);
    }
    fs::remove_file(FAIL_NEXT_PATH)?;
    Ok(true)
}

#[derive(Serialize)]
pub struct AbortUpdateReceipt {
    aborted: bool,
    disposition: &'static str,
}

pub fn abort_update() -> LauncherResult<AbortUpdateReceipt> {
    if let Some(pending) = load_pending()? {
        if pending.terminal_ack {
            return Err(LauncherError::ActivationConflict);
        }
        fs::remove_file(PENDING_PATH)?;
    }
    if Path::new(STAGED_PATH).exists() {
        fs::remove_file(STAGED_PATH)?;
    }
    if Path::new(READY_PATH).exists() {
        fs::remove_file(READY_PATH)?;
    }
    if Path::new(FAIL_NEXT_PATH).exists() {
        fs::remove_file(FAIL_NEXT_PATH)?;
    }
    Ok(AbortUpdateReceipt {
        aborted: true,
        disposition: "STAGED_OR_UNACKED_ACTIVATION_CLEARED",
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LauncherSlotState {
    None,
    Invalid,
    Ready,
    Staged,
    Pending,
    Recorded,
}

/// A read-only slot observation. Missing and invalid files are distinct
/// from verified owner records; neither can attest an active version.
#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "SCREAMING_SNAKE_CASE")]
enum StatusObservation<T> {
    None,
    Invalid { error: String },
    Ready { value: T },
    Staged { value: T },
    Pending { value: T },
    Recorded { value: T },
}

impl<T> StatusObservation<T> {
    fn observe(result: LauncherResult<Option<T>>, present: impl FnOnce(T) -> Self) -> Self {
        match result {
            Ok(Some(value)) => present(value),
            Ok(None) => Self::None,
            Err(error) => Self::Invalid {
                error: error.to_string(),
            },
        }
    }

    fn state(&self) -> LauncherSlotState {
        match self {
            Self::None => LauncherSlotState::None,
            Self::Invalid { .. } => LauncherSlotState::Invalid,
            Self::Ready { .. } => LauncherSlotState::Ready,
            Self::Staged { .. } => LauncherSlotState::Staged,
            Self::Pending { .. } => LauncherSlotState::Pending,
            Self::Recorded { .. } => LauncherSlotState::Recorded,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct LauncherStatus {
    schema: &'static str,
    launcher_present: bool,
    entrypoint_path: &'static str,
    launcher_sha256: Option<String>,
    entrypoint_sha256: Option<String>,
    entrypoint_is_launcher: bool,
    active: StatusObservation<ActiveController>,
    staged: StatusObservation<StagedController>,
    pending: StatusObservation<ActivationRecord>,
    last_result: StatusObservation<ActivationResult>,
    fail_next_activation_armed: bool,
}

impl LauncherStatus {
    pub fn active_state(&self) -> LauncherSlotState {
        self.active.state()
    }

    pub fn pending_state(&self) -> LauncherSlotState {
        self.pending.state()
    }

    pub fn active_version(&self) -> Option<&ControllerVersion> {
        match &self.active {
            StatusObservation::Ready { value } => Some(&value.active),
            _ => None,
        }
    }

    pub fn entrypoint_is_launcher(&self) -> bool {
        self.entrypoint_is_launcher
    }
}

fn matching_image_hashes(launcher: Option<&str>, entrypoint: Option<&str>) -> bool {
    launcher.is_some() && launcher == entrypoint
}

pub fn status_snapshot() -> LauncherStatus {
    let launcher_sha256 = sha256_file(Path::new(LAUNCHER_PATH)).ok();
    let entrypoint_sha256 = sha256_file(Path::new(ENTRYPOINT_PATH)).ok();
    let entrypoint_is_launcher =
        matching_image_hashes(launcher_sha256.as_deref(), entrypoint_sha256.as_deref());
    LauncherStatus {
        schema: "okx.host-launcher.status/v1",
        launcher_present: Path::new(LAUNCHER_PATH).is_file(),
        entrypoint_path: ENTRYPOINT_PATH,
        launcher_sha256,
        entrypoint_sha256,
        entrypoint_is_launcher,
        active: StatusObservation::observe(load_active(), |value| StatusObservation::Ready {
            value,
        }),
        staged: StatusObservation::observe(load_staged(), |value| StatusObservation::Staged {
            value,
        }),
        pending: StatusObservation::observe(load_pending(), |value| StatusObservation::Pending {
            value,
        }),
        last_result: StatusObservation::observe(load_activation_result(), |value| {
            StatusObservation::Recorded { value }
        }),
        fail_next_activation_armed: Path::new(FAIL_NEXT_PATH).is_file(),
    }
}

#[cfg(test)]
mod status_observation_tests {
    use super::*;

    #[test]
    fn missing_hashes_never_attest_launcher_identity() {
        assert!(!matching_image_hashes(None, None));
        assert!(!matching_image_hashes(Some("a"), None));
        assert!(!matching_image_hashes(None, Some("a")));
        assert!(!matching_image_hashes(Some("a"), Some("b")));
        assert!(matching_image_hashes(Some("a"), Some("a")));
    }

    #[test]
    fn status_slots_preserve_exact_wire_and_distinguish_invalid_from_absent() {
        let missing =
            StatusObservation::<u64>::observe(Ok(None), |value| StatusObservation::Ready { value });
        let invalid =
            StatusObservation::<u64>::observe(Err(LauncherError::InvalidState), |value| {
                StatusObservation::Ready { value }
            });
        let ready =
            StatusObservation::observe(Ok(Some(7_u64)), |value| StatusObservation::Ready { value });
        assert_eq!(
            serde_json::to_value(missing).unwrap(),
            json!({"state":"NONE"})
        );
        assert_eq!(
            serde_json::to_value(invalid).unwrap(),
            json!({"state":"INVALID","error":LauncherError::InvalidState.to_string()})
        );
        assert_eq!(
            serde_json::to_value(ready).unwrap(),
            json!({"state":"READY","value":7})
        );
    }
}

#[derive(Serialize)]
pub struct ControllerReadyReceipt {
    request_id: String,
    controller_pid: u32,
    controller_creation_time_100ns: u64,
    controller_sha256: String,
    ready: bool,
}

pub fn signal_controller_ready(request_id: &str) -> LauncherResult<ControllerReadyReceipt> {
    let pending = load_pending()?.ok_or(LauncherError::NotStaged)?;
    if !pending.terminal_ack || pending.request_id != request_id {
        return Err(LauncherError::InvalidReadiness);
    }

    let current = std::env::current_exe()?;
    if sha256_file(&current)? != pending.candidate.controller_sha256 {
        return Err(LauncherError::InvalidReadiness);
    }

    let ready = ReadyRecord {
        schema: READY_SCHEMA_V1.to_owned(),
        repository_id: REPOSITORY_ID,
        request_id: request_id.to_owned(),
        controller_sha256: pending.candidate.controller_sha256.clone(),
        controller: current_process_identity()?,
    };
    save_json(Path::new(READY_PATH), &ready)?;
    signal_ready_event(request_id)?;

    Ok(ControllerReadyReceipt {
        request_id: ready.request_id,
        controller_pid: ready.controller.pid,
        controller_creation_time_100ns: ready.controller.creation_time_100ns,
        controller_sha256: ready.controller_sha256,
        ready: true,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryDecision {
    ControllerAlreadyRunning,
    StartActive,
    WaitingForTerminalAck,
    RestartPreviousWaitingForAck,
    CommitDurableReady,
    AwaitProvisionalReady,
    RollbackProvisional,
    ActivateCandidate,
}

fn classify_recovery(
    active: &ActiveController,
    pending: Option<&ActivationRecord>,
    controller_running: bool,
    ready_exact_running: bool,
) -> LauncherResult<RecoveryDecision> {
    let Some(pending) = pending else {
        return Ok(if controller_running {
            RecoveryDecision::ControllerAlreadyRunning
        } else {
            RecoveryDecision::StartActive
        });
    };

    pending.validate()?;
    if !pending.terminal_ack {
        return Ok(if controller_running {
            RecoveryDecision::WaitingForTerminalAck
        } else {
            RecoveryDecision::RestartPreviousWaitingForAck
        });
    }

    if active.active.controller_sha256 == pending.candidate.controller_sha256 {
        if ready_exact_running {
            return Ok(RecoveryDecision::CommitDurableReady);
        }
        return Ok(if controller_running {
            RecoveryDecision::AwaitProvisionalReady
        } else {
            RecoveryDecision::RollbackProvisional
        });
    }

    if active.active.controller_sha256 == pending.previous.controller_sha256 {
        return Ok(RecoveryDecision::ActivateCandidate);
    }

    Err(LauncherError::InvalidState)
}

#[derive(Serialize)]
pub struct LauncherRunReceipt {
    schema: &'static str,
    #[serde(flatten)]
    outcome: LauncherRunOutcome,
}

#[derive(Serialize)]
#[serde(tag = "disposition", rename_all = "SCREAMING_SNAKE_CASE")]
enum LauncherRunOutcome {
    ControllerAlreadyRunning {
        active_controller_sha256: String,
    },
    ActiveControllerStarted {
        controller_pid: u32,
        active_controller_sha256: String,
    },
    WaitingForTerminalAck {
        request_id: String,
    },
    PreviousControllerRestartedWaitingForAck {
        controller_pid: u32,
        request_id: String,
    },
    ActivationCommittedFromDurableReady {
        request_id: String,
        controller_pid: u32,
        controller_sha256: String,
    },
    ProvisionalControllerRunningAwaitingReady {
        request_id: String,
    },
    ActivationCommitted {
        request_id: String,
        controller_pid: u32,
        controller_sha256: String,
    },
    ActivationRolledBack {
        reason: ActivationReason,
        request_id: String,
        controller_pid: u32,
        active_controller_sha256: String,
    },
}

impl LauncherRunReceipt {
    fn new(outcome: LauncherRunOutcome) -> Self {
        Self {
            schema: "okx.host-launcher.run/v1",
            outcome,
        }
    }
}

pub fn run() -> LauncherResult<LauncherRunReceipt> {
    let _guard = LauncherGuard::acquire()?;
    let active = load_active()?.ok_or(LauncherError::RootNotInstalled)?;
    verify_version(&active.active)?;
    let pending = load_pending()?;
    let controller_is_running = controller_running()?;
    let ready_exact_running = match (pending.as_ref(), load_ready()?) {
        (Some(pending), Some(ready)) if ready.validate_for(pending).is_ok() => {
            process_identity_matches(ready.controller)?
        }
        _ => false,
    };

    match classify_recovery(
        &active,
        pending.as_ref(),
        controller_is_running,
        ready_exact_running,
    )? {
        RecoveryDecision::ControllerAlreadyRunning => Ok(LauncherRunReceipt::new(
            LauncherRunOutcome::ControllerAlreadyRunning {
                active_controller_sha256: active.active.controller_sha256,
            },
        )),
        RecoveryDecision::StartActive => {
            let child = spawn_controller(&active.active, None)?;
            Ok(LauncherRunReceipt::new(
                LauncherRunOutcome::ActiveControllerStarted {
                    controller_pid: child.id(),
                    active_controller_sha256: active.active.controller_sha256,
                },
            ))
        }
        RecoveryDecision::WaitingForTerminalAck => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            Ok(LauncherRunReceipt::new(
                LauncherRunOutcome::WaitingForTerminalAck {
                    request_id: pending.request_id.clone(),
                },
            ))
        }
        RecoveryDecision::RestartPreviousWaitingForAck => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            verify_version(&pending.previous)?;
            let child = spawn_controller(&pending.previous, None)?;
            Ok(LauncherRunReceipt::new(
                LauncherRunOutcome::PreviousControllerRestartedWaitingForAck {
                    controller_pid: child.id(),
                    request_id: pending.request_id.clone(),
                },
            ))
        }
        RecoveryDecision::CommitDurableReady => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            let ready = load_ready()?.ok_or(LauncherError::InvalidReadiness)?;
            ready.validate_for(pending)?;
            if !process_identity_matches(ready.controller)? {
                return Err(LauncherError::InvalidReadiness);
            }
            commit_activation(pending)?;
            Ok(LauncherRunReceipt::new(
                LauncherRunOutcome::ActivationCommittedFromDurableReady {
                    request_id: pending.request_id.clone(),
                    controller_pid: ready.controller.pid,
                    controller_sha256: pending.candidate.controller_sha256.clone(),
                },
            ))
        }
        RecoveryDecision::AwaitProvisionalReady => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            Ok(LauncherRunReceipt::new(
                LauncherRunOutcome::ProvisionalControllerRunningAwaitingReady {
                    request_id: pending.request_id.clone(),
                },
            ))
        }
        RecoveryDecision::RollbackProvisional => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            rollback_activation(pending, ActivationReason::ProvisionalControllerNotReady)
        }
        RecoveryDecision::ActivateCandidate => {
            let pending = pending.as_ref().ok_or(LauncherError::InvalidState)?;
            wait_for_process_exit(pending.old_controller)?;
            if controller_running()? {
                return Err(LauncherError::ActivationConflict);
            }

            verify_version(&pending.candidate)?;
            save_json(
                Path::new(ACTIVE_PATH),
                &ActiveController::new(pending.candidate.clone(), Some(pending.previous.clone())),
            )?;
            if Path::new(READY_PATH).exists() {
                fs::remove_file(READY_PATH)?;
            }

            let ready_event = ReadyEvent::create(&pending.request_id)?;
            let mut child = spawn_controller(&pending.candidate, Some(&pending.request_id))?;
            match ready_event.wait_with_child(&mut child)? {
                ReadyWait::Ready => {
                    let ready = load_ready()?.ok_or(LauncherError::InvalidReadiness)?;
                    ready.validate_for(pending)?;
                    if ready.controller.pid != child.id()
                        || !process_identity_matches(ready.controller)?
                    {
                        return rollback_activation(
                            pending,
                            ActivationReason::ReadyProcessNotRunning,
                        );
                    }
                    commit_activation(pending)?;
                    Ok(LauncherRunReceipt::new(
                        LauncherRunOutcome::ActivationCommitted {
                            request_id: pending.request_id.clone(),
                            controller_pid: ready.controller.pid,
                            controller_sha256: pending.candidate.controller_sha256.clone(),
                        },
                    ))
                }
                ReadyWait::ChildExited => {
                    rollback_activation(pending, ActivationReason::CandidateExitedBeforeReady)
                }
            }
        }
    }
}

fn rollback_activation(
    pending: &ActivationRecord,
    reason: ActivationReason,
) -> LauncherResult<LauncherRunReceipt> {
    verify_version(&pending.previous)?;
    save_json(
        Path::new(ACTIVE_PATH),
        &ActiveController::new(pending.previous.clone(), None),
    )?;
    save_result(pending, reason)?;
    clear_activation_files()?;
    let child = spawn_controller(&pending.previous, None)?;
    Ok(LauncherRunReceipt::new(
        LauncherRunOutcome::ActivationRolledBack {
            reason,
            request_id: pending.request_id.clone(),
            controller_pid: child.id(),
            active_controller_sha256: pending.previous.controller_sha256.clone(),
        },
    ))
}

fn commit_activation(pending: &ActivationRecord) -> LauncherResult<()> {
    save_result(pending, ActivationReason::ReadyProofAccepted)?;
    clear_activation_files()
}

fn save_result(pending: &ActivationRecord, reason: ActivationReason) -> LauncherResult<()> {
    save_json(
        Path::new(LAST_RESULT_PATH),
        &ActivationResult {
            schema: RESULT_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            request_id: pending.request_id.clone(),
            outcome: reason.outcome(),
            candidate_sha256: pending.candidate.controller_sha256.clone(),
            previous_sha256: pending.previous.controller_sha256.clone(),
            reason,
        },
    )
}

fn clear_activation_files() -> LauncherResult<()> {
    for path in [PENDING_PATH, STAGED_PATH, READY_PATH, FAIL_NEXT_PATH] {
        if Path::new(path).exists() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn stage_version(version: &ControllerVersion, bytes: &[u8]) -> LauncherResult<()> {
    version.validate()?;
    if sha256_bytes(bytes) != version.controller_sha256 {
        return Err(LauncherError::HashMismatch);
    }
    let path = version.binary_path()?;
    if path.is_file() {
        return if sha256_file(&path)? == version.controller_sha256 {
            Ok(())
        } else {
            Err(LauncherError::HashMismatch)
        };
    }
    write_atomic_bytes(&path, bytes)?;
    verify_version(version)
}

fn verify_version(version: &ControllerVersion) -> LauncherResult<()> {
    let path = version.binary_path()?;
    if !path.is_file() || sha256_file(&path)? != version.controller_sha256 {
        return Err(LauncherError::HashMismatch);
    }
    Ok(())
}

fn load_active() -> LauncherResult<Option<ActiveController>> {
    let value = load_optional::<ActiveController>(Path::new(ACTIVE_PATH))?;
    if let Some(value) = &value {
        value.validate()?;
    }
    Ok(value)
}

fn load_staged() -> LauncherResult<Option<StagedController>> {
    let value = load_optional::<StagedController>(Path::new(STAGED_PATH))?;
    if let Some(value) = &value {
        value.validate()?;
    }
    Ok(value)
}

fn load_pending() -> LauncherResult<Option<ActivationRecord>> {
    let value = load_optional::<ActivationRecord>(Path::new(PENDING_PATH))?;
    if let Some(value) = &value {
        value.validate()?;
    }
    Ok(value)
}

fn load_activation_result() -> LauncherResult<Option<ActivationResult>> {
    let value = load_optional::<ActivationResult>(Path::new(LAST_RESULT_PATH))?;
    if let Some(value) = &value {
        value.validate()?;
    }
    Ok(value)
}

fn load_ready() -> LauncherResult<Option<ReadyRecord>> {
    load_optional::<ReadyRecord>(Path::new(READY_PATH))
}

fn load_optional<T: for<'de> Deserialize<'de>>(path: &Path) -> LauncherResult<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
}

fn save_json<T: Serialize>(path: &Path, value: &T) -> LauncherResult<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic_bytes(path, &bytes)
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> LauncherResult<()> {
    let parent = path.parent().ok_or(LauncherError::InvalidState)?;
    fs::create_dir_all(parent)?;
    let temp = PathBuf::from(format!("{}.tmp", path.display()));
    let mut file = File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    atomic_replace(&temp, path)
}

#[cfg(windows)]
fn atomic_replace(source: &Path, destination: &Path) -> LauncherResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    let source_w = wide(source);
    let destination_w = wide(destination);
    let ok = unsafe {
        MoveFileExW(
            source_w.as_ptr(),
            destination_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, destination: &Path) -> LauncherResult<()> {
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    fs::rename(source, destination)?;
    Ok(())
}

fn spawn_controller(
    version: &ControllerVersion,
    activation_request_id: Option<&str>,
) -> LauncherResult<Child> {
    verify_version(version)?;
    let mut command = hidden_command(version.binary_path()?);
    command.arg("run");
    if let Some(request_id) = activation_request_id {
        command.arg("--activation-request-id").arg(request_id);
    }
    command
        .current_dir(CONTROL_ROOT)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| LauncherError::ControllerLaunch)
}

fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(program)
    }
}

fn valid_request_id(value: &str) -> bool {
    value.starts_with("ctl_")
        && (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> LauncherResult<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex(&digest.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(windows)]
fn controller_running() -> LauncherResult<bool> {
    named_mutex_exists(CONTROLLER_MUTEX)
}

#[cfg(not(windows))]
fn controller_running() -> LauncherResult<bool> {
    Ok(false)
}

#[cfg(windows)]
fn named_mutex_exists(name: &str) -> LauncherResult<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };

    let name: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    unsafe { CloseHandle(handle) };
    Ok(exists)
}

#[cfg(windows)]
fn current_process_identity() -> LauncherResult<ProcessIdentity> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let handle = unsafe { GetCurrentProcess() };
    Ok(ProcessIdentity {
        pid: std::process::id(),
        creation_time_100ns: process_creation_time_100ns(handle)?,
    })
}

#[cfg(not(windows))]
fn current_process_identity() -> LauncherResult<ProcessIdentity> {
    Ok(ProcessIdentity {
        pid: std::process::id(),
        creation_time_100ns: 1,
    })
}

#[cfg(windows)]
fn open_process_identity(
    pid: u32,
) -> LauncherResult<Option<windows_sys::Win32::Foundation::HANDLE>> {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
    if pid == 0 {
        return Ok(None);
    }
    let handle = unsafe {
        OpenProcess(
            SYNCHRONIZE_ACCESS | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(87) {
            return Ok(None);
        }
        return Err(error.into());
    }
    Ok(Some(handle))
}

#[cfg(windows)]
fn process_creation_time_100ns(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> LauncherResult<u64> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
}

#[cfg(windows)]
fn process_identity_matches(identity: ProcessIdentity) -> LauncherResult<bool> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::WaitForSingleObject,
    };
    identity.validate()?;
    let Some(handle) = open_process_identity(identity.pid)? else {
        return Ok(false);
    };
    let creation = process_creation_time_100ns(handle);
    let wait = unsafe { WaitForSingleObject(handle, 0) };
    unsafe { CloseHandle(handle) };
    Ok(creation? == identity.creation_time_100ns && wait == WAIT_TIMEOUT)
}

#[cfg(not(windows))]
fn process_identity_matches(_identity: ProcessIdentity) -> LauncherResult<bool> {
    Ok(false)
}

#[cfg(windows)]
fn wait_for_process_exit(identity: ProcessIdentity) -> LauncherResult<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{INFINITE, WaitForSingleObject},
    };
    identity.validate()?;
    let Some(handle) = open_process_identity(identity.pid)? else {
        return Ok(());
    };
    if process_creation_time_100ns(handle)? != identity.creation_time_100ns {
        unsafe { CloseHandle(handle) };
        return Ok(());
    }
    let result = unsafe { WaitForSingleObject(handle, INFINITE) };
    unsafe { CloseHandle(handle) };
    if result == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}

#[cfg(not(windows))]
fn wait_for_process_exit(_identity: ProcessIdentity) -> LauncherResult<()> {
    Err(LauncherError::UnsupportedPlatform)
}

struct LauncherGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl LauncherGuard {
    fn acquire() -> LauncherResult<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::{
                Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError},
                System::Threading::CreateMutexW,
            };
            let name: Vec<u16> = std::ffi::OsStr::new(LAUNCHER_MUTEX)
                .encode_wide()
                .chain(Some(0))
                .collect();
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe { CloseHandle(handle) };
                return Err(LauncherError::AlreadyRunning);
            }
            Ok(Self { handle })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }
}

#[cfg(windows)]
impl Drop for LauncherGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
enum ReadyWait {
    Ready,
    ChildExited,
}

struct ReadyEvent {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl ReadyEvent {
    fn create(request_id: &str) -> LauncherResult<Self> {
        if !valid_request_id(request_id) {
            return Err(LauncherError::InvalidState);
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::Threading::CreateEventW;
            let name = ready_event_name(request_id);
            let name: Vec<u16> = std::ffi::OsStr::new(&name)
                .encode_wide()
                .chain(Some(0))
                .collect();
            let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(Self { handle })
        }
        #[cfg(not(windows))]
        {
            Err(LauncherError::UnsupportedPlatform)
        }
    }

    fn wait_with_child(&self, child: &mut Child) -> LauncherResult<ReadyWait> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::{
                Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0},
                System::Threading::{INFINITE, WaitForMultipleObjects},
            };
            let handles = [self.handle, child.as_raw_handle() as HANDLE];
            let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if result == WAIT_OBJECT_0 {
                Ok(ReadyWait::Ready)
            } else if result == WAIT_OBJECT_0 + 1 {
                Ok(ReadyWait::ChildExited)
            } else if result == WAIT_FAILED {
                Err(std::io::Error::last_os_error().into())
            } else {
                Err(LauncherError::InvalidState)
            }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Err(LauncherError::UnsupportedPlatform)
        }
    }
}

#[cfg(windows)]
impl Drop for ReadyEvent {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

#[cfg(windows)]
fn ready_event_name(request_id: &str) -> String {
    format!(r"Local\iamaman11-okx-controller-ready-{request_id}")
}

#[cfg(windows)]
fn signal_ready_event(request_id: &str) -> LauncherResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent},
    };
    let name = ready_event_name(request_id);
    let name: Vec<u16> = std::ffi::OsStr::new(&name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if handle.is_null() {
        return Ok(());
    }
    let ok = unsafe { SetEvent(handle) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn signal_ready_event(_request_id: &str) -> LauncherResult<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(hash: char) -> ControllerVersion {
        ControllerVersion {
            repository_id: REPOSITORY_ID,
            run_id: 11,
            artifact_id: 22,
            source_head_sha: "a".repeat(40),
            source_tree: "b".repeat(40),
            rust_version: "rustc 1.100.0".to_owned(),
            controller_sha256: hash.to_string().repeat(64),
        }
    }

    #[test]
    fn version_path_is_content_addressed_and_fixed() {
        let value = version('c');
        assert_eq!(
            value.binary_path().expect("path"),
            Path::new(VERSIONS_ROOT)
                .join("c".repeat(64))
                .join("okx-host-control.exe")
        );
        assert!(
            !value
                .binary_path()
                .expect("path")
                .starts_with(WORKSPACE_ROOT)
        );
    }

    #[test]
    fn active_rejects_same_previous_and_active() {
        let value = version('c');
        let active = ActiveController::new(value.clone(), Some(value));
        assert!(active.validate().is_err());
    }

    #[test]
    fn activation_requires_distinct_exact_versions() {
        let pending = ActivationRecord {
            schema: ACTIVATION_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            request_id: "ctl_launcher_test_012345".to_owned(),
            old_controller: ProcessIdentity {
                pid: 42,
                creation_time_100ns: 100,
            },
            previous: version('c'),
            candidate: version('d'),
            terminal_ack: false,
        };
        assert!(pending.validate().is_ok());

        let mut invalid = pending;
        invalid.candidate = invalid.previous.clone();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn request_ids_are_bounded_and_allowlisted() {
        assert!(valid_request_id("ctl_launcher_test_012345"));
        assert!(!valid_request_id("launcher test"));
        assert!(!valid_request_id("ctl_x"));
    }

    #[test]
    fn launcher_root_has_no_mutable_workspace_path() {
        for path in [
            CONTROL_ROOT,
            LAUNCHER_PATH,
            ENTRYPOINT_PATH,
            VERSIONS_ROOT,
            ACTIVE_PATH,
            STAGED_PATH,
            PENDING_PATH,
            READY_PATH,
            LAST_RESULT_PATH,
            FAIL_NEXT_PATH,
        ] {
            assert!(path == CONTROL_ROOT || path.starts_with(&format!("{CONTROL_ROOT}\\")));
            assert!(!Path::new(path).starts_with(WORKSPACE_ROOT));
            assert!(!Path::new(path).starts_with(RUNTIME_ROOT));
        }
    }

    #[test]
    fn installed_roots_share_one_product_root_and_keep_workspace_separate() {
        assert_eq!(CONTROL_ROOT, format!("{PRODUCT_ROOT}\\control"));
        assert_eq!(RUNTIME_ROOT, format!("{PRODUCT_ROOT}\\runtime"));
        assert_eq!(WORKSPACE_ROOT, format!("{PRODUCT_ROOT}\\workspace"));
        assert_ne!(CONTROL_ROOT, RUNTIME_ROOT);
        assert_ne!(CONTROL_ROOT, WORKSPACE_ROOT);
        assert_ne!(RUNTIME_ROOT, WORKSPACE_ROOT);
    }

    #[test]
    fn recovery_matrix_never_activates_before_terminal_ack() {
        let previous = version('c');
        let candidate = version('d');
        let active = ActiveController::new(previous.clone(), None);
        let pending = ActivationRecord {
            schema: ACTIVATION_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            request_id: "ctl_recovery_matrix_012345".to_owned(),
            old_controller: ProcessIdentity {
                pid: 42,
                creation_time_100ns: 100,
            },
            previous,
            candidate,
            terminal_ack: false,
        };

        assert_eq!(
            classify_recovery(&active, Some(&pending), true, false).expect("decision"),
            RecoveryDecision::WaitingForTerminalAck
        );
        assert_eq!(
            classify_recovery(&active, Some(&pending), false, false).expect("decision"),
            RecoveryDecision::RestartPreviousWaitingForAck
        );
    }

    #[test]
    fn recovery_matrix_commits_only_exact_ready_candidate() {
        let previous = version('c');
        let candidate = version('d');
        let active = ActiveController::new(candidate.clone(), Some(previous.clone()));
        let pending = ActivationRecord {
            schema: ACTIVATION_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            request_id: "ctl_recovery_ready_012345".to_owned(),
            old_controller: ProcessIdentity {
                pid: 42,
                creation_time_100ns: 100,
            },
            previous,
            candidate,
            terminal_ack: true,
        };

        assert_eq!(
            classify_recovery(&active, Some(&pending), true, true).expect("decision"),
            RecoveryDecision::CommitDurableReady
        );
        assert_eq!(
            classify_recovery(&active, Some(&pending), true, false).expect("decision"),
            RecoveryDecision::AwaitProvisionalReady
        );
        assert_eq!(
            classify_recovery(&active, Some(&pending), false, false).expect("decision"),
            RecoveryDecision::RollbackProvisional
        );
    }

    #[test]
    fn recovery_matrix_activates_only_from_confirmed_previous() {
        let previous = version('c');
        let candidate = version('d');
        let active = ActiveController::new(previous.clone(), None);
        let pending = ActivationRecord {
            schema: ACTIVATION_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            request_id: "ctl_recovery_activate_012345".to_owned(),
            old_controller: ProcessIdentity {
                pid: 42,
                creation_time_100ns: 100,
            },
            previous,
            candidate,
            terminal_ack: true,
        };
        assert_eq!(
            classify_recovery(&active, Some(&pending), true, false).expect("decision"),
            RecoveryDecision::ActivateCandidate
        );
    }

    #[test]
    fn launcher_spawns_controller_without_desktop_window() {
        let source = include_str!("lib.rs");
        assert!(source.contains("CREATE_NO_WINDOW"));
        let main = include_str!("main.rs");
        assert!(main.contains("windows_subsystem = \"windows\""));
    }

    #[test]
    fn launcher_root_upgrade_is_hash_guarded_and_scheduler_free() {
        let source = include_str!("lib.rs");
        assert!(source.contains("expected_current_sha256"));
        assert!(source.contains("scheduler_definition_changed"));
        let scheduler_cli = ["sch", "tasks"].concat();
        assert!(!source.contains(&scheduler_cli));
    }

    #[test]
    fn windows_background_launcher_has_no_console() {
        let main_source = include_str!("main.rs");
        assert!(main_source.contains(r#"windows_subsystem = "windows""#));
        let source = include_str!("lib.rs");
        assert!(source.contains("CREATE_NO_WINDOW"));
    }

    #[test]
    fn launcher_dependency_boundary_has_no_product_or_transport_crates() {
        let cargo = include_str!("../Cargo.toml");
        for forbidden in [
            "okx-github",
            "okx-api",
            "okx-trading-engine",
            "tokio",
            "reqwest",
        ] {
            assert!(
                !cargo.contains(forbidden),
                "forbidden launcher dependency: {forbidden}"
            );
        }
        let source = include_str!("lib.rs");
        for forbidden in [["sch", "tasks"].concat(), ["Power", "Shell"].concat()] {
            assert!(
                !source.contains(&forbidden),
                "forbidden launcher surface: {forbidden}"
            );
        }
    }
}

#[cfg(test)]
mod privileged_receipt_tests {
    use super::*;

    #[test]
    fn launcher_upgrade_existing_receipt_omits_replaced_fields() {
        let receipt = UpgradeRootReceipt::Existing {
            upgraded: true,
            launcher_sha256: "a".repeat(64),
            scheduler_definition_changed: false,
        };
        assert_eq!(
            serde_json::to_value(receipt).unwrap(),
            json!({"upgraded":true,"disposition":"EXISTING",
                "launcher_sha256":"a".repeat(64),"scheduler_definition_changed":false})
        );
    }
}

#[cfg(test)]
mod native_evidence_receipt_tests {
    use super::*;

    #[test]
    fn run_receipt_has_exact_schema_and_variant_fields() {
        let receipt = LauncherRunReceipt::new(LauncherRunOutcome::WaitingForTerminalAck {
            request_id: "ctl_fixture_0123456789".into(),
        });
        assert_eq!(
            serde_json::to_value(receipt).unwrap(),
            json!({
                "schema":"okx.host-launcher.run/v1",
                "disposition":"WAITING_FOR_TERMINAL_ACK",
                "request_id":"ctl_fixture_0123456789"
            })
        );
    }

    #[test]
    fn recorded_activation_requires_valid_identity_and_coherent_outcome() {
        let mut result = ActivationResult {
            schema: RESULT_SCHEMA_V1.into(),
            repository_id: REPOSITORY_ID,
            request_id: "ctl_fixture_0123456789".into(),
            outcome: ActivationOutcome::Committed,
            candidate_sha256: "a".repeat(64),
            previous_sha256: "b".repeat(64),
            reason: ActivationReason::ReadyProofAccepted,
        };
        assert!(result.validate().is_ok());
        let wire = serde_json::to_value(&result).unwrap();
        assert_eq!(wire["outcome"], "COMMITTED");
        assert_eq!(wire["reason"], "READY_PROOF_ACCEPTED");
        result.reason = ActivationReason::CandidateExitedBeforeReady;
        assert!(result.validate().is_err());
        result.reason = ActivationReason::ReadyProofAccepted;
        result.repository_id += 1;
        assert!(result.validate().is_err());
        result.repository_id = REPOSITORY_ID;
        result.candidate_sha256 = "wrong".into();
        assert!(result.validate().is_err());
        let mut invalid = wire;
        invalid["outcome"] = json!("UNKNOWN");
        assert!(serde_json::from_value::<ActivationResult>(invalid).is_err());
    }
}
