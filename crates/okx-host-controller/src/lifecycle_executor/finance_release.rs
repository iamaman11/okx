//! Exact ReleaseSet admission is a finance contract, not owner readiness.
use okx_host_launcher::LauncherSlotState;

use crate::owner_diagnostics::{EngineEvidence, LauncherEvidence};

#[derive(Debug, serde::Serialize)]
pub(super) struct FinanceReleaseParity {
    pub(super) schema: &'static str,
    pub(super) state: FinanceParityState,
    pub(super) source_tree: Option<String>,
    pub(super) blockers: Vec<FinanceParityBlocker>,
    pub(super) process_recovery_permitted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum FinanceParityState {
    Matched,
    Blocked,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum FinanceParityBlocker {
    AgentBinaryOrProvenanceUnverified,
    ActiveControllerUnverified,
    ControllerActivationIncomplete,
    ControllerAgentSourceTreeMismatch,
    RunningControllerBinaryMismatch,
}

impl FinanceReleaseParity {
    pub(super) fn matched(&self) -> bool {
        self.state == FinanceParityState::Matched
    }
}

/// Until the current agent can attest a fresh quiescent account+ledger state,
/// a raw CONTROL operation cannot change the bound exchange environment.
/// This is intentionally narrower than live trading admission.
pub(super) fn finance_release_parity(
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

