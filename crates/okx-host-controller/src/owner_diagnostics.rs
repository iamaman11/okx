//! One bounded, read-only observation of the existing process owners.
//!
//! This module only projects already-observed CONTROL/Engine/Research facts.
//! It never probes Edge, starts an executable, opens finance SQL, or treats an
//! authenticated process claim as independent installation evidence.

use okx_host_launcher::LauncherSlotState;
use okx_host_protocol::{ResearchRuntimePhase, ResearchRuntimeStatus};
use serde::Serialize;
#[cfg(test)]
use serde_json::Value;

use crate::provenance::{InstalledAgentStatus, OwnerReleaseIdentity};

pub const SCHEMA: &str = "okx.host-control.owner-diagnostics/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Owner {
    Control,
    Engine,
    Research,
    Edge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Evidence {
    Observed,
    NotObserved,
    Unverified,
    Blocked,
    NotEvaluated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum NextAction {
    None,
    InspectControllerUpdate,
    InspectEngineProvenance,
    InspectEngineLifecycle,
    InspectResearchStatus,
    InspectEdgeRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum OwnerReason {
    ControlImageObserved,
    ControlImageUnverified,
    EngineProcessObservedInstalledImageVerified,
    EngineImageUnverified,
    EngineProcessNotObserved,
    EngineStoppedAsRequested,
    ResearchProcessAndImageObservedEdgeUnverified,
    ResearchImageInvalid,
    ResearchStoppedAsRequested,
    ResearchStatusUnverified,
    EdgeSessionNotEvaluatedByControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum UnprovenStage {
    ControlImage,
    EngineImage,
    EngineProcess,
    ResearchProcessOrImage,
    EdgeAuthenticatedSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ImageBasis {
    CurrentControllerExecutable,
    InstalledEngineExecutable,
    VerifiedInstalledResearchImage,
    None,
}

#[derive(Serialize)]
struct OwnerObservation {
    owner: Owner,
    reference: &'static str,
    contract_schema: &'static str,
    state: Evidence,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    release: Option<OwnerReleaseIdentity>,
    image_basis: ImageBasis,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_generation: Option<u64>,
    reason_code: OwnerReason,
    next_action: NextAction,
}

#[derive(Serialize)]
pub(crate) struct RuntimeObservation {
    schema: &'static str,
    reference: &'static str,
    read_only: bool,
    quality: &'static str,
    as_of_ms: i64,
    first_unproven_owner: Owner,
    first_unproven_stage: UnprovenStage,
    next_action: NextAction,
    owners: [OwnerObservation; 4],
}

fn exact_hex(value: Option<&str>, length: usize) -> Option<String> {
    value
        .filter(|v| v.len() == length && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
}

/// Native Launcher evidence; no common Engine source tree is required.
pub(crate) struct LauncherEvidence {
    pub active_state: LauncherSlotState,
    pub pending_state: LauncherSlotState,
    pub identity: Option<OwnerReleaseIdentity>,
    pub entrypoint_is_launcher: bool,
}

impl LauncherEvidence {
    pub(crate) fn from_snapshot(value: &okx_host_launcher::LauncherStatus) -> Self {
        Self {
            active_state: value.active_state(),
            pending_state: value.pending_state(),
            identity: value.active_version().and_then(|version| {
                OwnerReleaseIdentity::checked(
                    version.repository_id,
                    version.run_id,
                    version.artifact_id,
                    &version.source_head_sha,
                    &version.source_tree,
                    &version.controller_sha256,
                )
            }),
            entrypoint_is_launcher: value.entrypoint_is_launcher(),
        }
    }

    pub(crate) fn verified_identity(
        &self,
        running_sha256: Option<&str>,
    ) -> Option<&OwnerReleaseIdentity> {
        let identity = self.identity.as_ref()?;
        (self.active_state == LauncherSlotState::Ready
            && self.entrypoint_is_launcher
            && self.pending_state == LauncherSlotState::None
            && running_sha256 == Some(identity.image_sha256()))
        .then_some(identity)
    }
}

pub(crate) struct EngineEvidence {
    pub identity: Option<OwnerReleaseIdentity>,
}

impl EngineEvidence {
    pub(crate) fn from_status(value: &InstalledAgentStatus) -> Self {
        Self {
            identity: value.release_identity(),
        }
    }
}

/// The caller already owns the typed Research status and the independently
/// hashed CONTROL/Engine provenance. All other inputs are immutable snapshots.
pub(crate) fn summarize_snapshot(
    launcher: &LauncherEvidence,
    controller_sha256: Option<&str>,
    installed_agent: &EngineEvidence,
    engine_running: bool,
    engine_desired_running: bool,
    research: Option<&ResearchRuntimeStatus>,
    research_identity: Option<&OwnerReleaseIdentity>,
) -> RuntimeObservation {
    let control_identity = launcher.verified_identity(controller_sha256);
    let control_verified = control_identity.is_some();
    let control = OwnerObservation {
        owner: Owner::Control,
        reference: "active_controller",
        contract_schema: "okx.host-launcher.active/v1",
        state: if control_verified {
            Evidence::Observed
        } else {
            Evidence::Unverified
        },
        release: control_identity.cloned(),
        image_basis: ImageBasis::CurrentControllerExecutable,
        process_generation: None,
        reason_code: if control_verified {
            OwnerReason::ControlImageObserved
        } else {
            OwnerReason::ControlImageUnverified
        },
        next_action: if control_verified {
            NextAction::None
        } else {
            NextAction::InspectControllerUpdate
        },
    };

    let engine_proved = installed_agent.identity.is_some();
    let engine = OwnerObservation {
        owner: Owner::Engine,
        reference: "engine_process_and_installed_image",
        contract_schema: "okx.host-control.installed-agent/v1",
        state: if engine_running && engine_proved {
            Evidence::Observed
        } else if !engine_proved {
            Evidence::Blocked
        } else if engine_desired_running {
            Evidence::Unverified
        } else {
            Evidence::NotObserved
        },
        release: installed_agent.identity.clone(),
        image_basis: ImageBasis::InstalledEngineExecutable,
        process_generation: None,
        reason_code: if engine_running && engine_proved {
            OwnerReason::EngineProcessObservedInstalledImageVerified
        } else if !engine_proved {
            OwnerReason::EngineImageUnverified
        } else if engine_desired_running {
            OwnerReason::EngineProcessNotObserved
        } else {
            OwnerReason::EngineStoppedAsRequested
        },
        next_action: if !engine_proved {
            NextAction::InspectEngineProvenance
        } else if engine_desired_running && !engine_running {
            NextAction::InspectEngineLifecycle
        } else {
            NextAction::None
        },
    };

    let research_release = research_identity.filter(|identity| {
        research.is_some_and(|status| {
            status.installed_worker_sha256.as_deref() == Some(identity.image_sha256())
        })
    });
    let research_proved = research_release.is_some()
        && research.is_some_and(|r| {
            r.phase == ResearchRuntimePhase::RunningUnverified
                && r.desired_running
                && r.process_generation > 0
                && r.pid.is_some_and(|pid| pid > 0)
                && exact_hex(r.active_worker_sha256.as_deref(), 64).is_some()
                && r.active_worker_sha256 == r.installed_worker_sha256
        });
    let research_expected_stopped =
        research.is_some_and(|r| r.phase == ResearchRuntimePhase::Stopped && !r.desired_running);
    let research_invalid =
        research.is_some_and(|r| r.phase == ResearchRuntimePhase::InvalidProvenance);
    let research_owner = OwnerObservation {
        owner: Owner::Research,
        reference: "research_process_and_installed_image",
        contract_schema: "okx.host-control.research-runtime/v1",
        state: if research_proved {
            Evidence::Observed
        } else if research_invalid {
            Evidence::Blocked
        } else if research_expected_stopped {
            Evidence::NotObserved
        } else {
            Evidence::Unverified
        },
        release: research_release.cloned(),
        image_basis: ImageBasis::VerifiedInstalledResearchImage,
        process_generation: research.map(|r| r.process_generation),
        reason_code: if research_proved {
            OwnerReason::ResearchProcessAndImageObservedEdgeUnverified
        } else if research_invalid {
            OwnerReason::ResearchImageInvalid
        } else if research_expected_stopped {
            OwnerReason::ResearchStoppedAsRequested
        } else {
            OwnerReason::ResearchStatusUnverified
        },
        next_action: if research_proved || research_expected_stopped {
            NextAction::None
        } else {
            NextAction::InspectResearchStatus
        },
    };
    // CONTROL has no independent authority to attest the Edge WSS session.
    let edge = OwnerObservation {
        owner: Owner::Edge,
        reference: "authenticated_edge_session",
        contract_schema: "okx.direct-transport.status/v1",
        state: Evidence::NotEvaluated,
        release: None,
        image_basis: ImageBasis::None,
        process_generation: None,
        reason_code: OwnerReason::EdgeSessionNotEvaluatedByControl,
        next_action: NextAction::InspectEdgeRuntime,
    };

    // The first unproven link is deterministic; never infer successful
    // installation from a process-reported PID or a green Cloudflare session.
    let (first_owner, first_stage, next) = if !control_verified {
        (
            Owner::Control,
            UnprovenStage::ControlImage,
            NextAction::InspectControllerUpdate,
        )
    } else if !engine_proved {
        (
            Owner::Engine,
            UnprovenStage::EngineImage,
            NextAction::InspectEngineProvenance,
        )
    } else if engine_desired_running && !engine_running {
        (
            Owner::Engine,
            UnprovenStage::EngineProcess,
            NextAction::InspectEngineLifecycle,
        )
    } else if !research_proved && !research_expected_stopped {
        (
            Owner::Research,
            UnprovenStage::ResearchProcessOrImage,
            NextAction::InspectResearchStatus,
        )
    } else {
        (
            Owner::Edge,
            UnprovenStage::EdgeAuthenticatedSession,
            NextAction::InspectEdgeRuntime,
        )
    };

    RuntimeObservation {
        schema: SCHEMA,
        reference: "runtime",
        read_only: true,
        quality: "partial",
        as_of_ms: jiff::Timestamp::now().as_millisecond(),
        first_unproven_owner: first_owner,
        first_unproven_stage: first_stage,
        next_action: next,
        owners: [control, engine, research_owner, edge],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_host_protocol::{HOST_RESEARCH_RUNTIME_STATUS_SCHEMA_V1, ResearchCatalogMode};

    fn fixture_identity(hash: char, tree: char) -> Option<OwnerReleaseIdentity> {
        OwnerReleaseIdentity::checked(
            okx_github::REPOSITORY_ID,
            1,
            2,
            &"f".repeat(40),
            &tree.to_string().repeat(40),
            &hash.to_string().repeat(64),
        )
    }

    fn launcher() -> LauncherEvidence {
        LauncherEvidence {
            active_state: LauncherSlotState::Ready,
            pending_state: LauncherSlotState::None,
            identity: fixture_identity('a', 'b'),
            entrypoint_is_launcher: true,
        }
    }

    fn agent() -> EngineEvidence {
        EngineEvidence {
            identity: fixture_identity('c', 'e'),
        }
    }
    fn research() -> ResearchRuntimeStatus {
        ResearchRuntimeStatus {
            schema: HOST_RESEARCH_RUNTIME_STATUS_SCHEMA_V1.into(),
            desired_running: true,
            process_generation: 7,
            pid: Some(4321),
            active_worker_sha256: Some("d".repeat(64)),
            installed_worker_sha256: Some("d".repeat(64)),
            phase: ResearchRuntimePhase::RunningUnverified,
            catalog_mode: ResearchCatalogMode::HostIndependent,
            retry_in_ms: None,
            last_error: None,
        }
    }
    fn observe(
        launcher: &LauncherEvidence,
        agent: &EngineEvidence,
        research: Option<&ResearchRuntimeStatus>,
    ) -> Value {
        observe_with_running(launcher, agent, research, true, true)
    }

    fn observe_with_running(
        launcher: &LauncherEvidence,
        agent: &EngineEvidence,
        research: Option<&ResearchRuntimeStatus>,
        running: bool,
        desired_running: bool,
    ) -> Value {
        serde_json::to_value(summarize_snapshot(
            launcher,
            Some(&"a".repeat(64)),
            agent,
            running,
            desired_running,
            research,
            fixture_identity('d', 'f').as_ref(),
        ))
        .unwrap()
    }

    #[test]
    fn combined_runtime_readback_keeps_owner_boundaries_and_edge_unverified() {
        let result = observe(&launcher(), &agent(), Some(&research()));
        assert_eq!(result["schema"], SCHEMA);
        assert_eq!(result["read_only"], true);
        assert_eq!(result["quality"], "partial");
        assert_eq!(result["first_unproven_owner"], "edge");
        assert_eq!(result["first_unproven_stage"], "EDGE_AUTHENTICATED_SESSION");
        assert_eq!(result["owners"].as_array().unwrap().len(), 4);
        assert_eq!(result["owners"][0]["state"], "OBSERVED");
        assert_eq!(result["owners"][1]["state"], "OBSERVED");
        assert_eq!(
            result["owners"][1]["image_basis"],
            "installed_engine_executable"
        );
        assert_eq!(result["owners"][0]["source_tree"], "b".repeat(40));
        assert_eq!(result["owners"][1]["source_tree"], "e".repeat(40));
        assert_eq!(result["owners"][2]["source_tree"], "f".repeat(40));
        for owner in &result["owners"].as_array().unwrap()[..3] {
            assert_eq!(owner["repository_id"], okx_github::REPOSITORY_ID);
            assert_eq!(owner["run_id"], 1);
            assert_eq!(owner["artifact_id"], 2);
            assert_eq!(owner["source_head_sha"], "f".repeat(40));
        }
        assert_eq!(result["owners"][2]["process_generation"], 7);
        assert_eq!(result["owners"][2]["state"], "OBSERVED");
        assert_eq!(result["owners"][3]["state"], "NOT_EVALUATED");
        assert!(result["owners"][3].get("image_sha256").is_none());
        assert!(result.to_string().len() < 4096);
    }

    #[test]
    fn research_status_cannot_certify_unbound_release_identity() {
        let status = research();
        for identity in [None, fixture_identity('e', 'f')] {
            let result = serde_json::to_value(summarize_snapshot(
                &launcher(),
                Some(&"a".repeat(64)),
                &agent(),
                true,
                true,
                Some(&status),
                identity.as_ref(),
            ))
            .unwrap();
            assert_eq!(result["owners"][2]["state"], "UNVERIFIED");
            assert!(result["owners"][2].get("image_sha256").is_none());
            assert_eq!(result["first_unproven_stage"], "RESEARCH_PROCESS_OR_IMAGE");
        }
    }

    #[test]
    fn first_missing_fact_is_stable_and_failed_owners_are_not_hidden() {
        let mut control = launcher();
        control.identity = fixture_identity('f', 'b');
        let result = observe(&control, &agent(), Some(&research()));
        assert_eq!(result["first_unproven_stage"], "CONTROL_IMAGE");
        assert_eq!(result["owners"][0]["state"], "UNVERIFIED");

        let mut untrusted_agent = agent();
        untrusted_agent.identity = None;
        let result = observe(&launcher(), &untrusted_agent, Some(&research()));
        assert_eq!(result["first_unproven_stage"], "ENGINE_IMAGE");
        assert_eq!(result["owners"][1]["state"], "BLOCKED");
        assert!(!result.to_string().contains("SECRET_BEARER"));

        let mut bad_research = research();
        bad_research.phase = ResearchRuntimePhase::InvalidProvenance;
        let result = observe(&launcher(), &agent(), Some(&bad_research));
        assert_eq!(result["first_unproven_stage"], "RESEARCH_PROCESS_OR_IMAGE");
        assert_eq!(result["owners"][2]["state"], "BLOCKED");
        let mut invalid_sha = research();
        invalid_sha.active_worker_sha256 = Some("invalid".into());
        invalid_sha.installed_worker_sha256 = Some("invalid".into());
        let result = observe(&launcher(), &agent(), Some(&invalid_sha));
        assert_eq!(result["owners"][2]["state"], "UNVERIFIED");
        assert_eq!(result["first_unproven_owner"], "research");
        let result = observe(&launcher(), &agent(), None);
        assert_eq!(
            result["owners"][2]["reason_code"],
            "RESEARCH_STATUS_UNVERIFIED"
        );
    }

    #[test]
    fn expected_stopped_owners_are_not_false_failures() {
        let mut stopped = research();
        stopped.desired_running = false;
        stopped.pid = None;
        stopped.active_worker_sha256 = None;
        stopped.phase = ResearchRuntimePhase::Stopped;
        let result = observe_with_running(&launcher(), &agent(), Some(&stopped), false, false);
        assert_eq!(result["owners"][1]["state"], "NOT_OBSERVED");
        assert_eq!(result["owners"][2]["state"], "NOT_OBSERVED");
        assert_eq!(result["first_unproven_stage"], "EDGE_AUTHENTICATED_SESSION");
    }

    #[test]
    fn malformed_launcher_observation_is_fail_closed_without_raw_values() {
        let bad = LauncherEvidence {
            active_state: LauncherSlotState::Invalid,
            pending_state: LauncherSlotState::None,
            identity: OwnerReleaseIdentity::checked(
                okx_github::REPOSITORY_ID,
                1,
                2,
                &"a".repeat(40),
                &"b".repeat(40),
                "SECRET",
            ),
            entrypoint_is_launcher: false,
        };
        let result = observe(&bad, &agent(), Some(&research()));
        assert_eq!(result["first_unproven_stage"], "CONTROL_IMAGE");
        assert_eq!(result["owners"][0]["state"], "UNVERIFIED");
        assert!(!result.to_string().contains("SECRET"));
    }
}
