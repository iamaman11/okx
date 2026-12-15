//! Native financial admission is a finance contract, not owner readiness.
use okx_host_launcher::LauncherSlotState;

use crate::{
    artifact::FinanceCompatibilityProof,
    owner_diagnostics::{EngineEvidence, LauncherEvidence},
};

#[derive(Debug, serde::Serialize)]
pub(super) struct FinanceReleaseParity {
    pub(super) schema: &'static str,
    pub(super) state: FinanceParityState,
    /// The exact installed Engine tree for native operations, never the
    /// controller tree when the owners are independently compatible.
    pub(super) source_tree: Option<String>,
    pub(super) blockers: Vec<FinanceParityBlocker>,
    pub(super) process_recovery_permitted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum FinanceParityState {
    Matched,
    Compatible,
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
    pub(super) fn permits_native(&self) -> bool {
        matches!(
            self.state,
            FinanceParityState::Matched | FinanceParityState::Compatible
        )
    }

    pub(super) fn permits_engine_release(&self, release: &str) -> bool {
        self.permits_native() && self.source_tree.as_deref() == Some(release)
    }
}

/// Until the current agent can attest a fresh quiescent account+ledger state,
/// a raw CONTROL operation cannot change the bound exchange environment.
/// This is intentionally narrower than live trading admission.
pub(super) fn finance_release_parity(
    agent: &EngineEvidence,
    launcher: &LauncherEvidence,
    running_controller_sha256: Option<&str>,
    compatibility: Option<&FinanceCompatibilityProof>,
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
    let compatible = agent_tree != controller_tree
        && matches!(
            (compatibility, agent.identity.as_ref(), launcher.identity.as_ref()),
            (Some(proof), Some(engine), Some(controller)) if proof.matches(engine, controller)
        );
    if controller_tree.is_none()
        || agent_tree.is_none()
        || (controller_tree != agent_tree && !compatible)
    {
        blockers.push(FinanceParityBlocker::ControllerAgentSourceTreeMismatch);
    }
    if expected_controller_sha256.is_none()
        || expected_controller_sha256 != running_controller_sha256
    {
        blockers.push(FinanceParityBlocker::RunningControllerBinaryMismatch);
    }

    FinanceReleaseParity {
        schema: "okx.host-control.release-parity/v1",
        state: if !blockers.is_empty() {
            FinanceParityState::Blocked
        } else if compatible {
            FinanceParityState::Compatible
        } else {
            FinanceParityState::Matched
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
