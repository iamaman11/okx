//! Counterfactual portfolio study recipes and admission; no replay executor.
use super::{
    EconomicAmount, FundingMode, JointPinnedPort, MAX_MULTIVARIATE_PORTS, PortfolioSignalWeights,
    ResearchCosts, valid_artifact,
};
use crate::strategy_contract::CompositionRequest;
use okx_research_domain::numeric::is_positive_decimal;
use serde::{Deserialize, Serialize};

pub const LINEAR_STUDY_VERSION: &str = "okx.research.linear-study/v1";

/// An immutable experiment's input evidence, not its strategy or result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearStudyLeg {
    pub instrument: String,
    pub experiment_artifact: String,
    pub graph: CompositionRequest,
    pub on_true_contracts: String,
    pub on_false_contracts: String,
    pub contract_lot: String,
    pub initial_margin_bps: u16,
    pub maintenance_margin_bps: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearStudySpec {
    pub version: String,
    pub capital: EconomicAmount,
    pub start_ms: u64,
    pub end_ms: u64,
    pub timeframe_ms: u64,
    pub train_end_closed_ms: u64,
    pub legs: Vec<LinearStudyLeg>,
    pub costs: ResearchCosts,
}

impl LinearStudySpec {
    pub fn validate(&self) -> Result<u64, String> {
        if self.version != LINEAR_STUDY_VERSION
            || !is_positive_decimal(&self.capital.amount)
            || !(1..=MAX_MULTIVARIATE_PORTS).contains(&self.legs.len())
        {
            return Err("LINEAR_STUDY_VERSION_CAPITAL_OR_ROSTER_INVALID".into());
        }
        let signed = |value: &str| {
            value == "0" || is_positive_decimal(value.strip_prefix('-').unwrap_or(value))
        };
        let mut instruments = std::collections::BTreeSet::new();
        let mut artifacts = std::collections::BTreeSet::new();
        let mut count = 0;
        for leg in &self.legs {
            let pair = leg
                .instrument
                .strip_suffix("-SWAP")
                .ok_or("LINEAR_PRODUCT_REQUIRED")?;
            // Share the existing strict pair-token, SHA and native-grid admission.
            let port = JointPinnedPort {
                instrument: pair.into(),
                timeframe_ms: self.timeframe_ms,
                start_ms: self.start_ms,
                end_ms: self.end_ms,
                artifact_id: leg.experiment_artifact.clone(),
            };
            count = port.validate("linear_backtest", "source")?;
            if !pair
                .rsplit_once('-')
                .is_some_and(|(_, quote)| quote == self.capital.currency)
                || !instruments.insert(&leg.instrument)
                || !artifacts.insert(&leg.experiment_artifact)
                || !signed(&leg.on_true_contracts)
                || !signed(&leg.on_false_contracts)
                || !is_positive_decimal(&leg.contract_lot)
                || leg.maintenance_margin_bps == 0
                || leg.maintenance_margin_bps > leg.initial_margin_bps
                || leg.initial_margin_bps > 10_000
                || leg.graph.version != "okx.market.composition/v1"
                || !(1..=32).contains(&leg.graph.steps.len())
                || leg.graph.result_steps.len() != 1
                || leg
                    .graph
                    .steps
                    .iter()
                    .any(|step| step.op == crate::strategy_contract::SeriesOp::ForwardReturnLabel)
            {
                return Err("LINEAR_STUDY_LEG_INVALID".into());
            }
        }
        let split = self.train_end_closed_ms;
        if !(10..=MAX_BASKET_BARS).contains(&count)
            || i64::try_from(self.end_ms).is_err()
            || split <= self.start_ms
            || split >= self.end_ms
            || !split.is_multiple_of(self.timeframe_ms)
            || (split - self.start_ms) / self.timeframe_ms < 2
            || self.costs.funding_mode != FundingMode::Observed
            || self.costs.maker_fee_bps != 0.0
            || !(0.0..=10_000.0).contains(&self.costs.taker_fee_bps)
            || !(0.0..=9_999.0).contains(&self.costs.slippage_bps)
        {
            return Err("LINEAR_STUDY_RANGE_OR_COST_INVALID".into());
        }
        Ok(count)
    }
}

pub const MIXED_STUDY_VERSION: &str = "okx.research.mixed-study/v1";

/// A cash-backed leg with absolute base-asset targets fixed by a causal graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixedSpotLeg {
    pub dataset: JointPinnedPort,
    pub graph: CompositionRequest,
    pub on_true_base: String,
    pub on_false_base: String,
    pub base_lot: String,
    pub min_notional_quote: String,
}

/// The Linear recipe supplies the common clock, capital and costs; every
/// spot leg shares them. Observed funding is applied only to Linear SWAP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MixedStudySpec {
    pub version: String,
    pub linear: LinearStudySpec,
    pub spot_legs: Vec<MixedSpotLeg>,
}

impl MixedStudySpec {
    pub fn validate(&self) -> Result<u64, String> {
        let count = self.linear.validate()?;
        if self.version != MIXED_STUDY_VERSION
            || self.spot_legs.is_empty()
            || self.spot_legs.len().saturating_add(self.linear.legs.len()) > MAX_MULTIVARIATE_PORTS
        {
            return Err("MIXED_STUDY_VERSION_OR_ROSTER_INVALID".into());
        }
        let mut instruments = self
            .linear
            .legs
            .iter()
            .map(|leg| leg.instrument.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let mut artifacts = self
            .linear
            .legs
            .iter()
            .map(|leg| leg.experiment_artifact.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        for leg in &self.spot_legs {
            let port = &leg.dataset;
            if port.validate("mixed_backtest", "spot_source")? != count
                || (port.start_ms, port.end_ms, port.timeframe_ms)
                    != (
                        self.linear.start_ms,
                        self.linear.end_ms,
                        self.linear.timeframe_ms,
                    )
                || !port
                    .instrument
                    .rsplit_once('-')
                    .is_some_and(|(_, quote)| quote == self.linear.capital.currency)
                || !instruments.insert(port.instrument.as_str())
                || !artifacts.insert(port.artifact_id.as_str())
                || ![&leg.on_true_base, &leg.on_false_base]
                    .iter()
                    .all(|value| value.as_str() == "0" || is_positive_decimal(value))
                || !is_positive_decimal(&leg.base_lot)
                || !is_positive_decimal(&leg.min_notional_quote)
                || leg.graph.version != "okx.market.composition/v1"
                || !(1..=32).contains(&leg.graph.steps.len())
                || leg.graph.result_steps.len() != 1
                || leg
                    .graph
                    .steps
                    .iter()
                    .any(|step| step.op == crate::strategy_contract::SeriesOp::ForwardReturnLabel)
            {
                return Err("MIXED_SPOT_LEG_INVALID".into());
            }
        }
        Ok(count)
    }
}

pub const DATED_STUDY_VERSION: &str = "okx.research.dated-study/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatedStudyLeg {
    pub instrument: String,
    pub dataset_artifact: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub graph: CompositionRequest,
    pub on_true_contracts: String,
    pub on_false_contracts: String,
    pub initial_margin_bps: u16,
    pub maintenance_margin_bps: u16,
    pub settlement_fee_bps: u16,
}

/// One common quote cash pool. Continuous legs cover the full clock;
/// dated legs carry their own immutable listed intervals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatedStudySpec {
    pub version: String,
    pub capital: EconomicAmount,
    pub start_ms: u64,
    pub end_ms: u64,
    pub timeframe_ms: u64,
    pub train_end_closed_ms: u64,
    pub dated_legs: Vec<DatedStudyLeg>,
    pub swap_legs: Vec<LinearStudyLeg>,
    pub spot_legs: Vec<MixedSpotLeg>,
    pub costs: ResearchCosts,
}

impl DatedStudySpec {
    pub fn swap_recipe(&self) -> LinearStudySpec {
        LinearStudySpec {
            version: LINEAR_STUDY_VERSION.into(),
            capital: self.capital.clone(),
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            timeframe_ms: self.timeframe_ms,
            train_end_closed_ms: self.train_end_closed_ms,
            legs: self.swap_legs.clone(),
            costs: self.costs.clone(),
        }
    }

    pub fn validate(&self) -> Result<u64, String> {
        let tf = self.timeframe_ms;
        if self.version != DATED_STUDY_VERSION
            || !is_positive_decimal(&self.capital.amount)
            || self.dated_legs.is_empty()
            || self.dated_legs.len() + self.swap_legs.len() + self.spot_legs.len()
                > MAX_MULTIVARIATE_PORTS
            || !matches!(
                tf,
                60_000
                    | 180_000
                    | 300_000
                    | 900_000
                    | 1_800_000
                    | 3_600_000
                    | 14_400_000
                    | 86_400_000
            )
            || self.start_ms >= self.end_ms
            || self.end_ms > i64::MAX as u64
            || !self.start_ms.is_multiple_of(tf)
            || !self.end_ms.is_multiple_of(tf)
            || !self.train_end_closed_ms.is_multiple_of(tf)
            || self.train_end_closed_ms <= self.start_ms
            || self.train_end_closed_ms >= self.end_ms
            || (self.train_end_closed_ms - self.start_ms) / tf < 2
            || self.costs.maker_fee_bps != 0.0
            || !(0.0..=10_000.0).contains(&self.costs.taker_fee_bps)
            || !(0.0..=9_999.0).contains(&self.costs.slippage_bps)
            || self.costs.funding_mode
                != if self.swap_legs.is_empty() {
                    FundingMode::ZeroAssumption
                } else {
                    FundingMode::Observed
                }
        {
            return Err("DATED_STUDY_INVALID".into());
        }
        let count = (self.end_ms - self.start_ms) / tf;
        if !(10..=MAX_BASKET_BARS).contains(&count) {
            return Err("DATED_STUDY_RANGE_INVALID".into());
        }
        let graph_valid = |graph: &CompositionRequest| {
            graph.version == "okx.market.composition/v1"
                && (1..=32).contains(&graph.steps.len())
                && graph.result_steps.len() == 1
                && graph
                    .steps
                    .iter()
                    .all(|step| step.op != crate::strategy_contract::SeriesOp::ForwardReturnLabel)
        };
        let signed = |value: &str| {
            value == "0" || is_positive_decimal(value.strip_prefix('-').unwrap_or(value))
        };
        let mut instruments = std::collections::BTreeSet::new();
        let mut artifacts = std::collections::BTreeSet::new();
        if !self.swap_legs.is_empty() {
            self.swap_recipe().validate()?;
            for leg in &self.swap_legs {
                instruments.insert(leg.instrument.as_str());
                artifacts.insert(leg.experiment_artifact.as_str());
            }
        }
        for leg in &self.spot_legs {
            let port = &leg.dataset;
            if port.validate("dated_backtest", "spot_source")? != count
                || (port.start_ms, port.end_ms, port.timeframe_ms)
                    != (self.start_ms, self.end_ms, tf)
                || !port
                    .instrument
                    .rsplit_once('-')
                    .is_some_and(|(_, quote)| quote == self.capital.currency)
                || !instruments.insert(port.instrument.as_str())
                || !artifacts.insert(port.artifact_id.as_str())
                || ![&leg.on_true_base, &leg.on_false_base]
                    .iter()
                    .all(|value| value.as_str() == "0" || is_positive_decimal(value))
                || !is_positive_decimal(&leg.base_lot)
                || !is_positive_decimal(&leg.min_notional_quote)
                || !graph_valid(&leg.graph)
            {
                return Err("DATED_SPOT_LEG_INVALID".into());
            }
        }
        let mut first = if self.swap_legs.is_empty() && self.spot_legs.is_empty() {
            self.end_ms
        } else {
            self.start_ms
        };
        let mut last = if self.swap_legs.is_empty() && self.spot_legs.is_empty() {
            self.start_ms
        } else {
            self.end_ms
        };
        for leg in &self.dated_legs {
            let identity =
                okx_research_domain::dated_identity::DatedIdentity::parse(&leg.instrument)
                    .ok_or("DATED_PRODUCT_REQUIRED")?;
            if leg.start_ms < self.start_ms
                || leg.end_ms > self.end_ms
                || leg.start_ms >= leg.end_ms
                || !leg.start_ms.is_multiple_of(tf)
                || !leg.end_ms.is_multiple_of(tf)
                || !valid_artifact(&leg.dataset_artifact)
                || identity.quote_currency != self.capital.currency
                || !instruments.insert(leg.instrument.as_str())
                || !artifacts.insert(leg.dataset_artifact.as_str())
                || !signed(&leg.on_true_contracts)
                || !signed(&leg.on_false_contracts)
                || leg.maintenance_margin_bps == 0
                || leg.maintenance_margin_bps > leg.initial_margin_bps
                || leg.initial_margin_bps > 10_000
                || leg.settlement_fee_bps > 10_000
                || !graph_valid(&leg.graph)
            {
                return Err("DATED_STUDY_LEG_INVALID".into());
            }
            first = first.min(leg.start_ms);
            last = last.max(leg.end_ms);
        }
        if first != self.start_ms || last != self.end_ms {
            return Err("DATED_STUDY_CLOCK_MISMATCH".into());
        }
        Ok(count)
    }
}

pub const BASKET_STUDY_VERSION: &str = "okx.research.basket/v1";
pub const MAX_BASKET_BARS: u64 = 8_192;

/// One native causal condition and one explicitly quoted SPOT allocation.
/// The source owner independently verifies instrument identity and data SHA.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketAssetSpec {
    pub dataset: JointPinnedPort,
    pub graph: CompositionRequest,
    pub weights: PortfolioSignalWeights,
    pub lot_size: String,
    pub min_notional_quote: String,
}

/// A counterfactual, fully cash-backed portfolio, with a fixed chronological
/// train/holdout boundary. Capital and each assumption are explicit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasketStudySpec {
    pub version: String,
    pub capital: EconomicAmount,
    pub assets: Vec<BasketAssetSpec>,
    pub costs: ResearchCosts,
    pub train_end_closed_ms: u64,
}

impl BasketStudySpec {
    pub fn validate(&self) -> Result<u64, String> {
        const SCOPE: &str = "research.basket_backtest";
        if self.version != BASKET_STUDY_VERSION {
            return Err(format!("{SCOPE}.study.version:UNSUPPORTED"));
        }
        if !(1..=MAX_MULTIVARIATE_PORTS).contains(&self.assets.len()) {
            return Err(format!("{SCOPE}.study.assets:COUNT_LIMIT"));
        }
        if !is_positive_decimal(&self.capital.amount) {
            return Err(format!("{SCOPE}.study.capital.amount:INVALID_DECIMAL"));
        }
        let first = &self.assets[0].dataset;
        let grid = (first.start_ms, first.end_ms, first.timeframe_ms);
        let mut instruments = std::collections::BTreeSet::new();
        let mut digests = std::collections::BTreeSet::new();
        let mut max_weight = 0_u32;
        for (index, asset) in self.assets.iter().enumerate() {
            let path = format!("study.assets[{index}]");
            let dataset = &asset.dataset;
            let count = dataset.validate("basket_backtest", &path)?;
            if !(10..=MAX_BASKET_BARS).contains(&count) || i64::try_from(dataset.end_ms).is_err() {
                return Err(format!("{SCOPE}.{path}:RESOURCE_LIMIT"));
            }
            if (dataset.start_ms, dataset.end_ms, dataset.timeframe_ms) != grid {
                return Err(format!("{SCOPE}.{path}:EXACT_GRID_REQUIRED"));
            }
            if !dataset
                .instrument
                .rsplit_once('-')
                .is_some_and(|(_, quote)| quote == self.capital.currency)
            {
                return Err(format!("{SCOPE}.{path}:QUOTE_CURRENCY_MISMATCH"));
            }
            if !instruments.insert(&dataset.instrument) || !digests.insert(&dataset.artifact_id) {
                return Err(format!("{SCOPE}.{path}:DUPLICATE_SOURCE"));
            }
            if !is_positive_decimal(&asset.lot_size)
                || !is_positive_decimal(&asset.min_notional_quote)
            {
                return Err(format!("{SCOPE}.{path}:INVALID_EXECUTION_RULE"));
            }
            max_weight += u32::from(asset.weights.on_true_bps.max(asset.weights.on_false_bps));
            if asset.graph.version != "okx.market.composition/v1"
                || !(1..=32).contains(&asset.graph.steps.len())
                || asset.graph.result_steps.len() != 1
                || asset
                    .graph
                    .steps
                    .iter()
                    .any(|step| step.op == crate::strategy_contract::SeriesOp::ForwardReturnLabel)
            {
                return Err(format!("{SCOPE}.{path}.graph:INVALID_CAUSAL_SHAPE"));
            }
        }
        if max_weight > 10_000 {
            return Err(format!("{SCOPE}.study.assets:LEVERAGE_FORBIDDEN"));
        }
        if self.costs.funding_mode != FundingMode::ZeroAssumption
            || self.costs.maker_fee_bps != 0.0
            || !self.costs.taker_fee_bps.is_finite()
            || !(0.0..=10_000.0).contains(&self.costs.taker_fee_bps)
            || !self.costs.slippage_bps.is_finite()
            || !(0.0..=9_999.0).contains(&self.costs.slippage_bps)
        {
            return Err(format!("{SCOPE}.study.costs:UNSUPPORTED_OR_INVALID"));
        }
        let split = self.train_end_closed_ms;
        if split <= first.start_ms
            || split >= first.end_ms
            || !split.is_multiple_of(first.timeframe_ms)
            || (split - first.start_ms) / first.timeframe_ms < 2
        {
            return Err(format!("{SCOPE}.study.train_end_closed_ms:INVALID_SPLIT"));
        }
        Ok((first.end_ms - first.start_ms) / first.timeframe_ms)
    }
}

/// Checked closed-bar allocation; a missing signal must not create a sell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BasketTargetExposureV1 {
    SetWeights { weights_bps: Vec<u16> },
    Unknown { reason: String },
}
