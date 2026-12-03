//! Operation-owned lifecycle and installation receipts. No side effects.
use crate::desired::AgentDesired;
use std::path::Path;

// Lifecycle receipts represent only effects already performed by CONTROL.
#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum ReconcileDetails {
    Degraded {
        disposition: String,
        desired: AgentDesired,
        error: String,
    },
    Observed {
        disposition: String,
        desired: AgentDesired,
        running: bool,
        restart_attempt: usize,
        retry_in_ms: Option<u128>,
    },
}

#[derive(serde::Serialize)]
#[serde(tag = "disposition", rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum AgentLifecycleDetails {
    AlreadyRunning,
    Started {
        pid: u32,
        runtime_root: &'static str,
    },
    Stopped {
        auto_close: bool,
    },
    Restarted {
        pid: u32,
    },
}

#[derive(serde::Serialize)]
pub(super) struct SyncDetails {
    pub(super) head: String,
    pub(super) branch: String,
    pub(super) clean: bool,
}

#[derive(serde::Serialize)]
pub(super) struct WorkspaceTestDetails {
    pub(super) head: String,
    pub(super) workspace_tests: &'static str,
}

#[derive(serde::Serialize)]
pub(super) struct CredentialReceipt {
    pub(super) stored: bool,
    pub(super) destination: &'static str,
}

#[derive(serde::Serialize)]
pub(super) struct RuntimeCredentialReceipt {
    pub(super) stored: bool,
    pub(super) destination: &'static str,
    pub(super) runtime_id: &'static str,
    pub(super) runtime_token_sha256: String,
}

#[derive(serde::Serialize)]
#[serde(tag = "disposition", rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum AcceptanceKillDetails {
    NoOwnedAgent {
        desired: AgentDesired,
    },
    OwnedAgentTerminated {
        desired: AgentDesired,
        retry_in_ms: Option<u128>,
    },
}

#[derive(serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum BootstrapInstallDisposition {
    Existing,
    Created,
}

#[derive(serde::Serialize)]
pub(super) struct BootstrapInstallReceipt<'a> {
    pub(super) installed: bool,
    pub(super) disposition: BootstrapInstallDisposition,
    pub(super) destination: &'a Path,
    pub(super) sha256: String,
}

#[derive(serde::Serialize)]
#[serde(tag = "disposition", rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum ControllerRecoveryReceipt<'a> {
    ExistingRecovered {
        installed: bool,
        destination: &'a Path,
        sha256: String,
        previous_sha256: &'a str,
    },
    RecoveredLegacyController {
        installed: bool,
        destination: &'a Path,
        sha256: String,
        previous_sha256: &'a str,
        scheduler_changed: bool,
        agent_started: bool,
    },
}
