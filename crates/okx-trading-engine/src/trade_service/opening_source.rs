//! Only this TradeService producer can construct the internal opening packet.
use super::*;
// A positive *persisted Worker* bound breach is already proof that the
// campaign cannot accept new entry risk. It can refuse a new command before
// the slower Native source-readiness check; it never authorizes entry, skips
// the Worker summary, or treats a missing/malformed balance as zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CampaignOpeningDecision {
    VerifyNativeReadiness,
    RefuseBoundBreach,
}

pub(super) fn campaign_opening_bound_breach_decision(
    cumulative_breach_usd: &str,
) -> Result<CampaignOpeningDecision, String> {
    let breach = dec(cumulative_breach_usd)?;
    if breach < Decimal::ZERO {
        return Err("ENTRY_BUDGET_BOUND_BREACH_INVALID".into());
    }
    Ok(if breach > Decimal::ZERO {
        CampaignOpeningDecision::RefuseBoundBreach
    } else {
        CampaignOpeningDecision::VerifyNativeReadiness
    })
}

// History cursors can commit before account NAV in the same capture turn.
// An initial opening must not certify a later cutoff than the financial
// snapshot that the independent live census can actually use.
fn opening_nav_through(
    history_through: i64,
    nav: &okx_trade_execution::FinancialRisk,
) -> Result<i64, &'static str> {
    if !nav.nav_complete || nav.source_as_of <= 0 {
        return Err("ENTRY_BASELINE_CAPTURE_PENDING");
    }
    Ok(history_through.min(nav.source_as_of))
}

pub(crate) struct ProducedOpening {
    command: RiskCommand,
    census: NativeRiskCensus,
}
impl TradeService {
    /// Opening may be installed once for the entire authenticated cohort.
    /// Unknown venue events never imply zero. Non-USD historical instruments
    /// remain unsupported until a historical contract+FX source exists.
    /// No historical network pagination is permitted on the POST command
    /// path. Background capture owns source cursors; only the SQL owner can
    /// certify an absence of *unaccounted* campaign events in a fresh window.
    pub(super) async fn ensure_campaign_opening(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
    ) -> Result<CampaignOpeningDecision, String> {
        let summary = self
            .risk
            .request_until(
                until,
                self.risk_command(
                    state,
                    format!("opening_status_{}", now()),
                    RiskCommandAction::Summary {},
                ),
            )
            .await
            .map_err(str::to_owned)?;
        if summary.status != RiskDecisionStatus::Observed {
            return Err("ENTRY_OPENING_CENTRAL_SUMMARY_UNAVAILABLE".into());
        }
        let budget = summary
            .budget
            .ok_or("ENTRY_OPENING_CENTRAL_BUDGET_MISSING")?;
        let entry = budget
            .entry_budget
            .ok_or("BASELINE_RECONCILIATION_REQUIRED")?;
        let origin = budget
            .campaign_origin
            .ok_or("ENTRY_CAMPAIGN_ORIGIN_UNPROVEN")?;
        if origin.installation_id != self.accounts.installation_id()
            || origin.campaign_id != entry.campaign_id
            || origin.campaign_id != state.state.campaign_id
            || origin.started_at_ms > entry.opening_as_of_ms
        {
            return Err("ENTRY_CAMPAIGN_ORIGIN_MISMATCH".into());
        }
        // Validate provenance FIRST. This is a one-way fail-closed denial
        // from authenticated Worker state, not permission to bypass SQL
        // freshness on any campaign that can still admit new risk.
        if campaign_opening_bound_breach_decision(&entry.bound_breach_usd)?
            == CampaignOpeningDecision::RefuseBoundBreach
        {
            return Ok(CampaignOpeningDecision::RefuseBoundBreach);
        }
        let from =
            i64::try_from(origin.started_at_ms).map_err(|_| "ENTRY_OPENING_CUTOFF_INVALID")?;
        let campaign = origin.campaign_id;
        let through = now().saturating_sub(2_000);
        if through <= from {
            return Err("ENTRY_OPENING_CAPTURE_PENDING".into());
        }
        let mut cohort = Vec::new();
        for account in state.state.accounts.iter().filter(|a| {
            a.environment == okx_ipc_contracts::account_governance::AccountEnvironment::Real
        }) {
            if Instant::now() >= until {
                return Err("COMMAND_EXPIRED".into());
            }
            let resource = self.resources(&account.account_key).await?;
            self.verify_runtime_finance_route(&resource)?;
            if !resource.source_identity_ready().await {
                return Err("ENTRY_OPENING_IDENTITY_UNVERIFIED".into());
            }
            cohort.push(account.account_key.clone());
        }
        self.risk
            .finance_owner()
            .verify_campaign_cohort_readiness(until, cohort, campaign, from, through)
            .await
            .map_err(|error| {
                if let okx_trade_execution::StoreError::CampaignReadiness(evidence) = &error {
                    tracing::warn!(
                        owner = "execution.unified_finance",
                        stage = "campaign_readiness",
                        reason = okx_trade_execution::CampaignReadinessEvidence::REASON_CODE,
                        ?evidence,
                        "campaign readiness refused"
                    );
                    #[cfg(test)]
                    eprintln!("NATIVE_FINANCE_CAMPAIGN_READINESS {evidence:?}");
                }
                err(error)
            })?;
        Ok(CampaignOpeningDecision::VerifyNativeReadiness)
    }

    /// The existing maintenance owner installs one complete cohort opening,
    /// including independently settled historical native entry USD. External
    /// or unsettled history remains pending, never inferred as zero.
    pub(crate) async fn install_captured_empty_campaign_opening(
        &self,
        state: &CentralGovernanceSnapshot,
        until: Instant,
    ) -> Result<(), String> {
        let summary = self
            .risk
            .request_until(
                until,
                self.risk_command(
                    state,
                    format!("opening_summary_{}", now()),
                    RiskCommandAction::Summary {},
                ),
            )
            .await
            .map_err(str::to_owned)?;
        if summary.status != RiskDecisionStatus::Observed {
            return Err("ENTRY_OPENING_CENTRAL_SUMMARY_UNAVAILABLE".into());
        }
        let budget = summary
            .budget
            .ok_or("ENTRY_OPENING_CENTRAL_BUDGET_MISSING")?;
        let origin = budget
            .campaign_origin
            .ok_or("ENTRY_CAMPAIGN_ORIGIN_UNPROVEN")?;
        let refresh = budget.entry_budget.is_some();
        if origin.installation_id != self.accounts.installation_id()
            || origin.campaign_id != state.state.campaign_id
            || budget.entry_budget.as_ref().is_some_and(|entry| {
                origin.campaign_id != entry.campaign_id
                    || origin.started_at_ms > entry.opening_as_of_ms
            })
        {
            return Err("ENTRY_CAMPAIGN_ORIGIN_MISMATCH".into());
        }
        let from =
            i64::try_from(origin.started_at_ms).map_err(|_| "ENTRY_CAMPAIGN_ORIGIN_INVALID")?;
        let mut rows = Vec::new();
        let cohort = state
            .state
            .accounts
            .iter()
            .filter(|account| {
                account.environment
                    == okx_ipc_contracts::account_governance::AccountEnvironment::Real
            })
            .collect::<Vec<_>>();
        if cohort.is_empty() || cohort.len() > 32 {
            return Err("ENTRY_OPENING_COHORT_INVALID".into());
        }
        if !self.accounts.failures().await.is_empty() {
            return Err("ENTRY_OPENING_COHORT_UNAVAILABLE".into());
        }
        // Initial opening and subsequent maintenance use the SAME completed
        // cohort cutoff. A moving wall-clock target can outrun an independently
        // scheduled capture. Keep the 2s completion lag and 5s age fence;
        // the original SQL owner still verifies each economic/source fact.
        let mut through = now().saturating_sub(2_000);
        if through <= from {
            return Err("ENTRY_BASELINE_CAPTURE_PENDING".into());
        }
        let mut captured_cohort = Vec::with_capacity(cohort.len());
        for account in cohort {
            if Instant::now() >= until {
                return Err("COMMAND_EXPIRED".into());
            }
            let resource = self.resources(&account.account_key).await?;
            if !resource.source_identity_ready().await {
                return Err("ENTRY_OPENING_IDENTITY_UNVERIFIED".into());
            }
            let captured = resource
                .execution
                .store
                .source_capture_state(until)
                .await
                .map_err(err)?;
            if captured.account_key != account.account_key {
                return Err("ENTRY_OPENING_IDENTITY_UNVERIFIED".into());
            }
            through = through.min(
                captured
                    .cursors
                    .completed_through_ms()
                    .ok_or("ENTRY_BASELINE_CAPTURE_PENDING")?,
            );
            if !refresh {
                let (nav, _) = resource
                    .execution
                    .store
                    .financial_readiness(until, None)
                    .await
                    .map_err(err)?;
                through = opening_nav_through(through, &nav)?;
            }
            captured_cohort.push((account, resource));
        }
        if through <= from
            || !crate::config::evidence_fresh(through, now(), crate::config::ACCOUNT_MAX_AGE_MS)
        {
            return Err("ENTRY_BASELINE_CAPTURE_PENDING".into());
        }
        let mut refresh_accounts = Vec::new();
        for (account, resource) in captured_cohort {
            if Instant::now() >= until {
                return Err("COMMAND_EXPIRED".into());
            }
            if !resource.source_identity_ready().await {
                return Err("ENTRY_OPENING_IDENTITY_UNVERIFIED".into());
            }
            if refresh {
                self.verify_runtime_finance_route(&resource)?;
                refresh_accounts.push(account.account_key.clone());
                continue;
            }
            let campaign = origin.campaign_id.clone();
            let (spent, source_digest) = resource
                .execution
                .store
                .seal_captured_campaign_baseline(until, campaign, from, through)
                .await
                .map_err(err)?;
            rows.push(CampaignOpeningAccount {
                account_key: account.account_key.clone(),
                history_from_ms: origin.started_at_ms,
                history_through_ms: u64::try_from(through)
                    .map_err(|_| "ENTRY_OPENING_TIME_INVALID")?,
                consumed_entry_usd: exact(spent),
                order_history_complete: true,
                fill_history_complete: true,
                bill_history_complete: true,
                finance_provenance_sealed: true,
                source_digest,
            });
        }
        if refresh {
            return self
                .risk
                .finance_owner()
                .refresh_campaign_cohort_readiness(
                    until,
                    refresh_accounts,
                    origin.campaign_id,
                    from,
                    through,
                )
                .await
                .map_err(err);
        }
        rows.sort_by(|a, b| a.account_key.cmp(&b.account_key));
        let consumed = rows.iter().try_fold(Decimal::ZERO, |sum, account| {
            sum.checked_add(dec(&account.consumed_entry_usd)?)
                .ok_or_else(|| "MONEY_OVERFLOW".to_owned())
        })?;
        let limit_usd = state
            .state
            .campaign_entry_limit_usd
            .clone()
            .ok_or("ENTRY_CAMPAIGN_LIMIT_MISSING")?;
        let mut source = CampaignOpeningSource {
            campaign_id: origin.campaign_id,
            limit_usd,
            consumed_usd: exact(consumed),
            source_digest: String::new(),
            as_of_ms: u64::try_from(through).map_err(|_| "ENTRY_OPENING_TIME_INVALID")?,
            campaign_started_at_ms: origin.started_at_ms,
            accounts: rows,
        };
        source.source_digest = digest(&(
            "okx.campaign-entry-opening/v1",
            &source.campaign_id,
            &source.limit_usd,
            &source.consumed_usd,
            source.campaign_started_at_ms,
            source.as_of_ms,
            &source.accounts,
        ))?;
        if !source.valid() || Instant::now() >= until {
            return Err("ENTRY_OPENING_SOURCE_INVALID".into());
        }
        // Completed monetary source pages alone do not prove absence of
        // live pending orders, unprotected positions or UNKNOWN obligations.
        // The same authenticated whole-cohort census used for RESERVE must
        // pass before an opening can be installed.
        let packet = self.produce_opening(state, source.clone(), until).await?;
        // The census may consume the remaining source-age budget. Do not
        // enqueue an already stale opening; the SQL owner independently
        // applies the same age fence at its actual execution time.
        if Instant::now() >= until {
            return Err("COMMAND_EXPIRED".into());
        }
        if !crate::config::evidence_fresh(through, now(), crate::config::ACCOUNT_MAX_AGE_MS) {
            return Err("ENTRY_BASELINE_CAPTURE_PENDING".into());
        }
        let result = match self.risk.install_produced_opening(packet, until).await {
            Ok(result) => result,
            // The original owner refuses this exact stale source before any
            // opening write. The next maintenance turn must obtain new facts,
            // just as when the producer's own age check refuses the source.
            // Never replay an uncertain COMMIT or refresh the old timestamp.
            Err("UNIFIED_OPENING_SOURCE_STALE") => {
                return Err("ENTRY_BASELINE_CAPTURE_PENDING".into());
            }
            Err(reason) => return Err(reason.to_owned()),
        };
        if result.status != RiskDecisionStatus::Observed
            || result
                .budget
                .as_ref()
                .and_then(|budget| budget.entry_budget.as_ref())
                .is_none_or(|opened| opened.opening_source_digest != source.source_digest)
        {
            return Err(result
                .reason
                .unwrap_or("ENTRY_OPENING_INSTALL_UNPROVEN".into()));
        }
        Ok(())
    }

    pub(super) async fn produce_opening(
        &self,
        state: &CentralGovernanceSnapshot,
        source: CampaignOpeningSource,
        until: Instant,
    ) -> Result<ProducedOpening, String> {
        let census = self.census_until(state, until).await?;
        let command = self.risk_command(
            state,
            format!("install_opening_{}", now()),
            RiskCommandAction::InstallEntryOpening { source },
        );
        if !command.valid() || !census.valid() {
            return Err("ENTRY_OPENING_LIVE_CENSUS_INCOMPLETE".into());
        }
        Ok(ProducedOpening { command, census })
    }
}
impl ProducedOpening {
    pub(crate) fn into_parts(self) -> (RiskCommand, NativeRiskCensus) {
        (self.command, self.census)
    }
}

#[cfg(test)]
mod opening_cutoff_tests {
    use super::*;

    #[test]
    fn initial_opening_cannot_outrun_committed_nav() {
        let mut nav = okx_trade_execution::FinancialRisk {
            daily_loss_usd: Decimal::ZERO,
            drawdown_ratio: Decimal::ZERO,
            nav_complete: true,
            source_as_of: 100,
        };
        assert_eq!(opening_nav_through(120, &nav), Ok(100));
        assert_eq!(opening_nav_through(90, &nav), Ok(90));
        nav.source_as_of = 130;
        assert_eq!(opening_nav_through(120, &nav), Ok(120));
        nav.nav_complete = false;
        assert_eq!(
            opening_nav_through(120, &nav),
            Err("ENTRY_BASELINE_CAPTURE_PENDING")
        );
    }
}
