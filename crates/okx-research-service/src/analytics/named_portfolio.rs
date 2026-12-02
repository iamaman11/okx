//! Authored two-SPOT portfolio recipes. This module owns only compilation
//! and immutable provenance; portfolio_backtest owns the one existing ledger.
use super::named_graph::compile_named_graph;
use okx_analysis::time_series::ClosedRange;
use okx_research::{canonical_sha256, portfolio_replay::PortfolioTargetExposure};
use okx_research_protocol::{
    analytics::{
        JointPinnedPort, PortfolioExecutionRules, PortfolioSignalWeights, ResearchCosts,
        ResearchDataMode, ResearchRequest,
    },
    named_graph::{NamedFunctionSnapshot, NamedGraphSignalSpec},
    research_ipc::ResearchSha256Ref,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SCHEMA: &str = "okx.research.pinned-named-portfolio/v1";
const MISMATCH: &str = "NAMED_PORTFOLIO_LINEAGE_MISMATCH";

/// Both graphs refer to exact function revisions in one immutable snapshot.
/// Portfolio inputs retain the existing typed SPOT, weight and cost contracts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedPortfolioSpec {
    pub primary: JointPinnedPort,
    pub secondary: JointPinnedPort,
    pub primary_graph: NamedGraphSignalSpec,
    pub secondary_graph: NamedGraphSignalSpec,
    pub snapshot: NamedFunctionSnapshot,
    pub primary_weights: PortfolioSignalWeights,
    pub secondary_weights: PortfolioSignalWeights,
    pub rules: PortfolioExecutionRules,
    pub costs: ResearchCosts,
}

pub(super) struct NamedPortfolioJobInput {
    pub(super) request: PinnedNamedPortfolioSpec,
    primary_fingerprint: ResearchSha256Ref,
    secondary_fingerprint: ResearchSha256Ref,
}

pub(super) fn prepare_job_input(
    idempotency_key: String,
    mut request: PinnedNamedPortfolioSpec,
) -> Result<(ResearchRequest, NamedPortfolioJobInput), String> {
    let range = |port: &JointPinnedPort| {
        ClosedRange::strict(port.start_ms, port.end_ms, port.timeframe_ms)
            .map_err(|_| "PORTFOLIO_RANGE_INVALID".to_owned())
    };
    let primary_range = range(&request.primary)?;
    let secondary_range = range(&request.secondary)?;
    if primary_range != secondary_range {
        return Err("PORTFOLIO_EXACT_GRID_REQUIRED".into());
    }
    if !(10..=8192).contains(&primary_range.expected_bars) {
        return Err("PORTFOLIO_BARS_LIMIT:8192".into());
    }
    let primary = compile_named_graph(
        &request.primary_graph,
        &request.snapshot,
        primary_range.expected_bars,
    )
    .map_err(|failure| failure.detail())?;
    let secondary = compile_named_graph(
        &request.secondary_graph,
        &request.snapshot,
        secondary_range.expected_bars,
    )
    .map_err(|failure| failure.detail())?;
    let execution = ResearchRequest::PortfolioBacktest {
        idempotency_key,
        primary: request.primary.clone(),
        secondary: request.secondary.clone(),
        primary_graph: Box::new(primary.expanded),
        secondary_graph: Box::new(secondary.expanded),
        primary_weights: request.primary_weights,
        secondary_weights: request.secondary_weights,
        rules: request.rules.clone(),
        costs: request.costs.clone(),
        data_mode: ResearchDataMode::Counterfactual,
        validation: None,
    };
    // Preserve the existing portfolio's allocation, currency, no-leverage,
    // economic and Boolean projection constraints before entering its job path.
    execution.validate_portfolio_backtest()?;
    request
        .snapshot
        .definitions
        .sort_by(|left, right| left.key.cmp(&right.key));
    Ok((
        execution,
        NamedPortfolioJobInput {
            request,
            primary_fingerprint: primary.fingerprint,
            secondary_fingerprint: secondary.fingerprint,
        },
    ))
}

/// Explicit Hold/Flat/Unknown distinction from the existing typed targets.
/// Errors never enter this sequence: the ordinary job fails without a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortfolioDecisionProof {
    pub(super) hold: usize,
    pub(super) flat: usize,
    pub(super) allocated: usize,
    pub(super) unknown: usize,
    pub(super) target_sha256: ResearchSha256Ref,
}

impl PortfolioDecisionProof {
    pub(super) fn from_targets(targets: &[PortfolioTargetExposure]) -> Result<Self, String> {
        let (mut hold, mut flat, mut allocated, mut unknown) = (0, 0, 0, 0);
        for target in targets {
            match target {
                PortfolioTargetExposure::NoTrade => hold += 1,
                PortfolioTargetExposure::Unknown { .. } => unknown += 1,
                PortfolioTargetExposure::SetWeights {
                    primary_bps: 0,
                    secondary_bps: 0,
                } => flat += 1,
                PortfolioTargetExposure::SetWeights { .. } => allocated += 1,
            }
        }
        let hash = canonical_sha256(&("okx.research.portfolio-targets/v1", targets))
            .map_err(|_| "NAMED_PORTFOLIO_TARGET_HASH_FAILED")?;
        Ok(Self {
            hold,
            flat,
            allocated,
            unknown,
            target_sha256: ResearchSha256Ref::new(hash).map_err(str::to_owned)?,
        })
    }

    fn verify_counts(&self, root: &Value, bars: u64) -> Result<(), String> {
        let known = self.flat.checked_add(self.allocated).ok_or(MISMATCH)?;
        let total = known
            .checked_add(self.hold)
            .and_then(|count| count.checked_add(self.unknown))
            .ok_or(MISMATCH)?;
        if total as u64 != bars
            || root["known_decisions"] != json!(known)
            || root["no_trade_decisions"] != json!(self.hold)
            || root["unknown_decisions"] != json!(self.unknown)
        {
            return Err(MISMATCH.into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PortfolioReceipt {
    recipe_sha256: ResearchSha256Ref,
    definition_snapshot_sha256: ResearchSha256Ref,
    primary_graph_sha256: ResearchSha256Ref,
    secondary_graph_sha256: ResearchSha256Ref,
    primary_dataset_hash: ResearchSha256Ref,
    secondary_dataset_hash: ResearchSha256Ref,
    train_hash: ResearchSha256Ref,
    oos_hash: ResearchSha256Ref,
    result_sha256: ResearchSha256Ref,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NamedPortfolioEvidence {
    schema: String,
    request: PinnedNamedPortfolioSpec,
    receipt: PortfolioReceipt,
    pub(super) decisions: PortfolioDecisionProof,
}

fn sha(value: &Value) -> Result<ResearchSha256Ref, String> {
    ResearchSha256Ref::new(value.as_str().ok_or(MISMATCH)?.to_owned()).map_err(str::to_owned)
}

impl NamedPortfolioJobInput {
    pub(super) fn evidence(
        &self,
        root: &Value,
        decisions: PortfolioDecisionProof,
    ) -> Result<NamedPortfolioEvidence, String> {
        let authored = &self.request;
        let bars =
            (authored.primary.end_ms - authored.primary.start_ms) / authored.primary.timeframe_ms;
        decisions.verify_counts(root, bars)?;
        let recipe_hash = canonical_sha256(&("okx.research.named-portfolio-recipe/v1", authored))
            .map_err(|_| "NAMED_PORTFOLIO_RECIPE_HASH_FAILED")?;
        let primary_dataset_hash = sha(&root["primary"]["dataset_hash"])?;
        let secondary_dataset_hash = sha(&root["secondary"]["dataset_hash"])?;
        let train_hash = sha(&root["train_hash"])?;
        let oos_hash = sha(&root["oos_hash"])?;
        let result_hash = canonical_sha256(&(
            SCHEMA,
            &recipe_hash,
            &self.primary_fingerprint,
            &self.secondary_fingerprint,
            &primary_dataset_hash,
            &secondary_dataset_hash,
            &train_hash,
            &oos_hash,
            &decisions,
        ))
        .map_err(|_| "NAMED_PORTFOLIO_RESULT_HASH_FAILED")?;
        Ok(NamedPortfolioEvidence {
            schema: SCHEMA.into(),
            request: authored.clone(),
            receipt: PortfolioReceipt {
                recipe_sha256: ResearchSha256Ref::new(recipe_hash).map_err(str::to_owned)?,
                definition_snapshot_sha256: authored.snapshot.content_sha256.clone(),
                primary_graph_sha256: self.primary_fingerprint.clone(),
                secondary_graph_sha256: self.secondary_fingerprint.clone(),
                primary_dataset_hash,
                secondary_dataset_hash,
                train_hash,
                oos_hash,
                result_sha256: ResearchSha256Ref::new(result_hash).map_err(str::to_owned)?,
            },
            decisions,
        })
    }
}

/// Recompile the retained authored recipe before any source replay. The
/// legacy root is still authoritative for the existing portfolio contract.
/// Full Export then reproduces BOTH native ledgers and the decision digest.
pub(super) fn verify_root(
    root: &Value,
    execution: &ResearchRequest,
) -> Result<Option<NamedPortfolioEvidence>, String> {
    let Some(value) = root.get("named_portfolio_evidence") else {
        return Ok(None);
    };
    let evidence: NamedPortfolioEvidence =
        serde_json::from_value(value.clone()).map_err(|_| MISMATCH)?;
    let ResearchRequest::PortfolioBacktest {
        idempotency_key, ..
    } = execution
    else {
        return Err(MISMATCH.into());
    };
    let (expanded, prepared) =
        prepare_job_input(idempotency_key.clone(), evidence.request.clone())?;
    if json!(expanded) != json!(execution)
        || json!(prepared.evidence(root, evidence.decisions.clone())?) != *value
    {
        return Err(MISMATCH.into());
    }
    Ok(Some(evidence))
}
