//! Public authored historical Research recipes. These types contain only
//! immutable source references, versioned functions, and model assumptions.
//! Compilation, execution, admission and durable evidence belong to Research.
use crate::{
    analytics::{JointPinnedPort, PortfolioExecutionRules, PortfolioSignalWeights, ResearchCosts},
    named_graph::{NamedFunctionSnapshot, NamedGraphSignalSpec, SeriesNode},
    research_ipc::ResearchSha256Ref,
    strategy_contract::{GraphVariant, MissingSignalPolicy},
};
use serde::{Deserialize, Serialize};

/// Preserve the existing authored receipt's exact serialized cost fields.
/// No observed funding or historical venue mechanics may enter this route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedGraphCosts {
    pub maker_fee_bps: f64,
    pub taker_fee_bps: f64,
    pub slippage_bps: f64,
    pub observed_funding: bool,
}

impl PinnedNamedGraphCosts {
    pub fn validate(&self) -> Result<(), String> {
        if self.observed_funding {
            return Err("PINNED_NAMED_GRAPH_FUNDING_SOURCE_UNAVAILABLE".into());
        }
        let costs = ResearchCosts {
            maker_fee_bps: self.maker_fee_bps,
            taker_fee_bps: self.taker_fee_bps,
            slippage_bps: self.slippage_bps,
            funding_mode: crate::analytics::FundingMode::ZeroAssumption,
        };
        if !costs.valid() {
            return Err("INVALID_COST".into());
        }
        Ok(())
    }
}

/// Native pinned input. Execution mechanics and historical evidence flags
/// come from the verified dataset contract, never from a caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedGraphBacktestSpec {
    pub dataset_artifact_id: ResearchSha256Ref,
    pub instrument: String,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub graph: NamedGraphSignalSpec,
    pub snapshot: NamedFunctionSnapshot,
    pub costs: PinnedNamedGraphCosts,
    pub seed: u64,
}

/// A named grid varies only explicitly authored top-level scalar parameters.
/// A call's key and body are immutable, including its projected output step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedNamedGraphGridSpec {
    pub template: PinnedNamedGraphBacktestSpec,
    pub variants: Vec<GraphVariant>,
}

/// Both graphs refer to exact function revisions in one immutable snapshot.
/// Portfolio inputs retain the existing typed SPOT, weight and cost contracts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

impl PinnedNamedGraphBacktestSpec {
    pub const MAX_BARS: u64 = 10_000;

    pub fn validate_structure(&self) -> Result<(), String> {
        let port = JointPinnedPort {
            instrument: self.instrument.clone(),
            timeframe_ms: self.timeframe_ms,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            artifact_id: self.dataset_artifact_id.as_str().into(),
        };
        if port.validate("named_graph_backtest", "source")? > Self::MAX_BARS {
            return Err("PINNED_GRAPH_BARS_LIMIT".into());
        }
        self.costs.validate()?;
        self.graph.validate_structure()?;
        self.snapshot.validate_structure()
    }
}

impl PinnedNamedGraphGridSpec {
    pub fn validate_overrides(&self, variant: &GraphVariant) -> Result<(), String> {
        for parameter in &variant.overrides {
            if !self
                .template
                .graph
                .graph
                .nodes
                .iter()
                .any(|node| matches!(node, SeriesNode::Step(step) if step.id == parameter.step_id))
            {
                return Err("NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP".into());
            }
        }
        Ok(())
    }

    pub fn validate_structure(&self) -> Result<(), String> {
        self.template.validate_structure()?;
        if !(1..=100).contains(&self.variants.len()) {
            return Err("NAMED_GRID_VARIANTS_LIMIT".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for variant in &self.variants {
            if !ids.insert(&variant.id)
                || !(1..=8).contains(&variant.overrides.len())
                || !(1..=32).contains(&variant.id.len())
                || !variant
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err("NAMED_GRID_VARIANT_INVALID".into());
            }
            self.validate_overrides(variant)?;
        }
        Ok(())
    }
}

impl PinnedNamedPortfolioSpec {
    pub const MAX_BARS: u64 = 8192;

    pub fn validate_structure(&self) -> Result<(), String> {
        // Use the ordinary portfolio's single shared input validator;
        // it checks the exact same sources, economics and weight limits.
        crate::analytics::validate_portfolio_inputs(
            &self.primary,
            &self.secondary,
            &self.primary_weights,
            &self.secondary_weights,
            &self.rules,
            &self.costs,
        )?;
        for graph in [&self.primary_graph, &self.secondary_graph] {
            graph.validate_structure()?;
            if graph.target_if_true != 1
                || graph.target_if_false != 0
                || graph.missing != MissingSignalPolicy::Hold
            {
                return Err("NAMED_PORTFOLIO_BOOLEAN_PROJECTION_REQUIRED".into());
            }
        }
        self.snapshot.validate_structure()
    }
}

pub(crate) fn validate_key(key: &str) -> Result<(), String> {
    if !(8..=128).contains(&key.len())
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("NAMED_HISTORICAL_IDEMPOTENCY_KEY_INVALID".into());
    }
    Ok(())
}
