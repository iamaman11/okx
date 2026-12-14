//! One local financial authority; Cloudflare is authenticated delivery only.
//! A stopped owner supports inspection and never grants write permission.
use crate::admission_failure::{AdmissionFailure, AdmissionStage};
use crate::native_finance_risk::{NativeFinanceRisk, NativePolicyObservation};
use okx_ipc_contracts::account_governance::CentralGovernanceSnapshot;
use okx_ipc_contracts::risk_authority::{RiskCommand, RiskResult};
use okx_trade_execution::account_worker::UnifiedFinanceHandle;

/// No constructor can route financial commands to a remote worker.
/// ```compile_fail,E0599
/// let _ = okx_trading_engine::risk_bridge::NativeRiskClient::new;
/// ```
#[derive(Clone)]
pub struct NativeRiskClient {
    backend: NativeFinanceRisk,
    mode: FinanceMode,
}
#[derive(Clone, Copy)]
enum FinanceMode {
    Active,
    Stopped,
}

impl NativeRiskClient {
    pub(crate) fn is_active(&self) -> bool {
        matches!(self.mode, FinanceMode::Active)
    }
    pub(crate) fn finance_owner(&self) -> UnifiedFinanceHandle {
        self.backend.owner.clone()
    }
    pub fn local(backend: NativeFinanceRisk) -> Self {
        Self {
            backend,
            mode: FinanceMode::Active,
        }
    }
    pub fn local_stopped(backend: NativeFinanceRisk) -> Self {
        Self {
            backend,
            mode: FinanceMode::Stopped,
        }
    }
    pub(crate) async fn reserve_produced(
        &self,
        until: std::time::Instant,
        packet: crate::trade_service::ProducedReserve,
    ) -> Result<crate::native_finance_admission::ReserveAdmission, AdmissionFailure> {
        self.backend
            .resolved_until(until)
            .await
            .map_err(|code| AdmissionFailure::local(AdmissionStage::ReserveResolve, code))?
            .reserve_produced(until, packet)
            .await
    }
    pub(crate) async fn post_produced(
        &self,
        until: std::time::Instant,
        packet: crate::trade_service::ProducedPost,
    ) -> Result<crate::native_finance_admission::PostAdmission, AdmissionFailure> {
        self.backend
            .resolved_until(until)
            .await
            .map_err(|code| AdmissionFailure::local(AdmissionStage::PostResolve, code))?
            .post_produced(until, packet)
            .await
    }
    pub(crate) async fn install_produced_opening(
        &self,
        packet: crate::trade_service::ProducedOpening,
        until: std::time::Instant,
    ) -> Result<RiskResult, &'static str> {
        self.backend
            .resolved_until(until)
            .await?
            .install_produced_opening(packet, until)
            .await
    }
    /// Observing host policy and granting a financial operation are distinct.
    pub async fn observe_required_governance(
        &self,
        snapshot: &CentralGovernanceSnapshot,
        until: std::time::Instant,
    ) -> Result<NativePolicyObservation, String> {
        match self.mode {
            FinanceMode::Active => self.backend.observe_governance_until(until, snapshot).await,
            FinanceMode::Stopped => {
                self.backend.verify_stopped_observation(snapshot).await?;
                Ok(NativePolicyObservation::Applied)
            }
        }
    }
    pub async fn apply_required_governance(
        &self,
        snapshot: &CentralGovernanceSnapshot,
        until: std::time::Instant,
    ) -> Result<(), String> {
        match self.mode {
            FinanceMode::Active => self.backend.apply_governance_until(until, snapshot).await,
            FinanceMode::Stopped => self.backend.verify_stopped_observation(snapshot).await,
        }
    }
    pub async fn request(&self, command: RiskCommand) -> Result<RiskResult, &'static str> {
        self.request_until(
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            command,
        )
        .await
    }

    pub(crate) async fn request_until(
        &self,
        until: std::time::Instant,
        command: RiskCommand,
    ) -> Result<RiskResult, &'static str> {
        if !command.valid() {
            return Err("INVALID_RISK_COMMAND");
        }
        self.backend
            .resolved_until(until)
            .await?
            .request_until(until, command)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_ipc_contracts::risk_authority::{RISK_COMMAND_SCHEMA_V1, RiskCommandAction};

    #[tokio::test]
    async fn invalid_command_never_enters_the_financial_owner() {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "okx-local-risk-{:032x}",
            u128::from_le_bytes(nonce)
        ));
        std::fs::create_dir(&root).unwrap();
        let owner = UnifiedFinanceHandle::initialize_new(
            root.clone(),
            okx_trade_execution::NewFinanceInstallation {
                installation_id: "installation-local-risk".into(),
                initialize_request_id: "initialize_local_risk_001".into(),
                source_tree: "a".repeat(40),
            },
        )
        .await
        .unwrap();
        let client = NativeRiskClient::local(NativeFinanceRisk::from_owner(owner.clone()));
        assert_eq!(
            client.finance_owner().installation_id(),
            owner.installation_id()
        );
        let jobs = owner.sql_timing().observed_jobs;
        let result = client
            .request(RiskCommand {
                schema: RISK_COMMAND_SCHEMA_V1.into(),
                command_id: String::new(),
                installation_id: owner.installation_id().into(),
                action: RiskCommandAction::Summary {},
            })
            .await;
        assert_eq!(result.err(), Some("INVALID_RISK_COMMAND"));
        assert_eq!(owner.sql_timing().observed_jobs, jobs);

        // A bound campaign must not bypass the absolute caller deadline.
        // Valid wire envelopes reach the same owner's pre-start gate; no
        // read or release is admitted and no proof is inferred from expiry.
        let bounded = NativeRiskClient::local(
            NativeFinanceRisk::new(
                owner.clone(),
                owner.installation_id().to_owned(),
                "campaign".into(),
            )
            .unwrap(),
        );
        let account_key = format!("okx:real:{}", "a".repeat(64));
        let plan_hash = "b".repeat(64);
        let actions = [
            RiskCommandAction::Summary {},
            RiskCommandAction::AccountSummary {
                account_key: account_key.clone(),
            },
            RiskCommandAction::Inspect {
                reservation_key: "reservation".into(),
                plan_sha256: plan_hash.clone(),
            },
            RiskCommandAction::SettleEntry {
                reservation_key: "reservation".into(),
                plan_sha256: plan_hash.clone(),
                expected_risk_book_sequence: 1,
                cumulative_entry_usd: "0".into(),
                settlement_revision: 1,
                source_digest: "c".repeat(64),
            },
            RiskCommandAction::ReleaseUnsent {
                reservation_key: "reservation".into(),
                plan_sha256: plan_hash.clone(),
                expected_risk_book_sequence: 1,
                proof: okx_ipc_contracts::risk_authority::UnsentRiskReleaseProof {
                    reservation_key: "reservation".into(),
                    account_key,
                    intent_id: "intent_expired_001".into(),
                    plan_hash,
                    request_hash: "d".repeat(64),
                    reason: "COMMAND_EXPIRED".into(),
                    record_digest: "e".repeat(64),
                },
            },
        ];
        let before = owner.sql_timing();
        let until = std::time::Instant::now();
        for action in actions {
            let command = RiskCommand {
                schema: RISK_COMMAND_SCHEMA_V1.into(),
                command_id: "expired_risk_command".into(),
                installation_id: owner.installation_id().into(),
                action,
            };
            assert!(command.valid());
            assert_eq!(
                bounded.request_until(until, command).await.err(),
                Some("UNIFIED_FINANCE_QUEUE_DEADLINE")
            );
        }
        let after = owner.sql_timing();
        assert_eq!(after.observed_jobs, before.observed_jobs);
        assert_eq!(
            after.expired_before_enqueue,
            before.expired_before_enqueue + 5
        );
        drop(bounded);
        let mut terminated = owner.termination_signal();
        drop(client);
        drop(owner);
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            terminated.wait_for(|v| *v),
        )
        .await
        .unwrap()
        .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
