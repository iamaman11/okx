//! Public compact analytics contract. No transport or financial logic.
pub use crate::strategy_contract::{BreakoutParameters, EmaParameters, StrategyParameters};
use crate::strategy_contract::{
    CompositionRequest, EVENT_STUDY_VERSION, EventStudySpec, FutureOutcome, GraphFragment,
    GraphSignalSpec, GraphVariant, HYPOTHESIS_OUTCOME_VERSION, HypothesisOutcomeSpec,
    MAX_GRAPH_GRID_VARIANTS, MissingSignalPolicy, ThresholdDirection,
};
use okx_research_domain::numeric::is_positive_decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScenarioPositionSide {
    Long,
    Short,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioPosition {
    pub instrument: String,
    pub side: ScenarioPositionSide,
    pub notional_usd: String,
    pub margin_usd: String,
    pub price_shock_bps: i32,
    pub volatility_bps: u32,
    pub liquidity_cost_bps: u32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioCorrelation {
    pub left: usize,
    pub right: usize,
    pub rho: f64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioScenarioRequest {
    pub equity_usd: String,
    pub positions: Vec<ScenarioPosition>,
    pub correlations: Vec<ScenarioCorrelation>,
}
impl PortfolioScenarioRequest {
    pub fn valid(&self) -> bool {
        if !is_positive_decimal(&self.equity_usd)
            || self.positions.is_empty()
            || self.positions.len() > 8
            || self.correlations.len() != self.positions.len() * (self.positions.len() - 1) / 2
        {
            return false;
        }
        let mut pairs = std::collections::BTreeSet::new();
        for p in &self.positions {
            if p.instrument.is_empty()
                || p.instrument.len() > 128
                || !p
                    .instrument
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
                || !is_positive_decimal(&p.notional_usd)
                || !is_positive_decimal(&p.margin_usd)
                || !(-10000..=10000).contains(&p.price_shock_bps)
                || p.volatility_bps > 10000
                || p.liquidity_cost_bps > 10000
            {
                return false;
            }
        }
        for c in &self.correlations {
            if c.left >= c.right
                || c.right >= self.positions.len()
                || !c.rho.is_finite()
                || !(-1.0..=1.0).contains(&c.rho)
                || !pairs.insert((c.left, c.right))
            {
                return false;
            }
        }
        true
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeMode {
    #[default]
    Strict,
    Normalize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketRequest {
    pub action: MarketAction,
    #[serde(default)]
    pub instruments: Vec<String>,
    #[serde(default)]
    pub universe: Option<MarketUniverse>,
    pub fields: Vec<String>,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(default = "page_limit")]
    pub limit: u16,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub parameters: std::collections::BTreeMap<String, f64>,
    #[serde(default)]
    pub filters: Vec<MarketFilter>,
    #[serde(default)]
    pub sort: Option<MarketSort>,
    /// Optional v1 typed composition; legacy fields retain their scalar meaning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition: Option<Box<CompositionRequest>>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketUniverse {
    pub instrument_type: String,
    /// Opt-in: sort all eligible venue instruments, never just a name page.
    #[serde(default)]
    pub rank_globally: bool,
    #[serde(default)]
    pub settle_currency: Option<String>,
    #[serde(default)]
    pub after_instrument: Option<String>,
    #[serde(default)]
    pub reference_generation: Option<String>,
    #[serde(default = "universe_page_limit")]
    pub limit: u16,
}
fn universe_page_limit() -> u16 {
    100
}
impl MarketUniverse {
    pub fn valid(&self) -> bool {
        matches!(self.instrument_type.as_str(), "SPOT" | "SWAP" | "FUTURES")
            && (1..=100).contains(&self.limit)
            && self.settle_currency.as_ref().is_none_or(|s| {
                !s.is_empty()
                    && s.len() <= 16
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            && (!self.rank_globally || self.after_instrument.is_none())
            && self.after_instrument.as_ref().is_none_or(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
            })
            && self.reference_generation.as_ref().is_none_or(|s| {
                !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())
            })
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketFilter {
    pub field: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketSort {
    pub field: String,
    #[serde(default)]
    pub descending: bool,
}
fn page_limit() -> u16 {
    50
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketAction {
    Screen,
    Compare,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchCosts {
    pub maker_fee_bps: f64,
    pub taker_fee_bps: f64,
    pub slippage_bps: f64,
    pub funding_mode: FundingMode,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FundingMode {
    Observed,
    ZeroAssumption,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchDataMode {
    HistoricalObserved,
    Counterfactual,
}

/// Immutable OHLCV replay input for a graph experiment. The omitted field is
/// the original public source route; legacy serialized job identities remain
/// unchanged and a pinned dataset never implies a live venue read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphBacktestInput {
    #[default]
    LiveClosedCandles,
    PinnedDataset {
        artifact_id: String,
    },
}

impl GraphBacktestInput {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::LiveClosedCandles)
    }
}

/// Exact immutable result identities for bounded, read-only experiment
/// comparison. Comparing market series is a separate Market operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareResultRef {
    pub job_id: String,
    pub result_id: String,
}

/// Adverse, relative costs for an immutable GraphGrid v2 sensitivity replay.
/// The source's maker fee, zero-funding assumption, graph and baseline train
/// selection are never overridden by this descriptive Research-only request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridCostScenario {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
}

/// Read-only, two-port Research input. Both pages must be immutable SPOT
/// OHLCV datasets with their economic basis verified by the Research owner.
/// Nothing here grants a position, portfolio ledger or trading authority.
pub const JOINT_ANALYSIS_VERSION: &str = "okx.research.joint-series/v1";
pub const JOINT_GRAPH_STUDY_VERSION: &str = "okx.research.joint-graph-study/v1";
pub const PAIR_RESIDUAL_STUDY_VERSION: &str = "okx.research.pair-residual-study/v1";
pub const PORTFOLIO_BACKTEST_VERSION: &str = "okx.research.portfolio-backtest/v1";
pub const JOINT_GATE_PORTFOLIO_BACKTEST_VERSION: &str =
    "okx.research.joint-gate-portfolio-backtest/v1";

/// A Boolean/Event graph maps to a nonnegative share of one shared SPOT
/// capital pool. Basis points make the public v1 intent exact and bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioSignalWeights {
    pub on_true_bps: u16,
    pub on_false_bps: u16,
}

/// An exact, quote-capital allocation between two spot instruments. The
/// remainder (10_000 - primary_bps - secondary_bps) stays in shared cash.
/// Both bounds and non-leverage are checked before a Research job is queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairWeightBps {
    pub primary_bps: u16,
    pub secondary_bps: u16,
}

/// Select a *joint* portfolio allocation once both native graph projections
/// are available. UNKNOWN holds existing holdings and is never on_false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointGatePortfolioTargets {
    pub on_true: PairWeightBps,
    pub on_false: PairWeightBps,
}

/// One bounded train-only alternative to the existing request weights, which
/// remain the implicit `base` candidate. The graph and market assumptions are
/// shared between all candidates; this does not introduce a graph optimizer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioWeightCandidate {
    pub id: String,
    pub primary_weights: PortfolioSignalWeights,
    pub secondary_weights: PortfolioSignalWeights,
}

/// Opt-in P1-C1 validation. The original P1-B1 wire remains byte-stable when
/// this field is omitted. Every fold's allocation winner is chosen exclusively
/// on its preceding train prefix and frozen for the following OOS interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PortfolioValidationSpec {
    ExpandingWalkForward {
        train_fraction_bps: u16,
        folds: u8,
        /// One to seven alternatives plus the existing implicit `base`.
        candidates: Vec<PortfolioWeightCandidate>,
    },
}

/// Explicit counterfactual quote-denominated execution assumptions. These
/// are not claims about historically available exchange trading rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioExecutionRules {
    pub primary_lot_size: String,
    pub secondary_lot_size: String,
    pub min_notional_quote: String,
}

/// A target to be acted upon no earlier than the next candle's open.
/// `NoTrade` preserves positions by intent; `Unknown` preserves them because
/// the signal is unavailable. Neither means the target is zero or cash-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TargetExposureV1 {
    SetWeights {
        primary_bps: u16,
        secondary_bps: u16,
    },
    NoTrade {},
    Unknown {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointPinnedPort {
    pub instrument: String,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub artifact_id: String,
}

/// A separate, immutable two-SPOT observation window for the frozen winner
/// of an already completed portfolio walk-forward experiment. Each target
/// starts with its own quote cash; no execution, graph or weight override is
/// accepted on this wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortfolioTransferTarget {
    pub primary: JointPinnedPort,
    pub secondary: JointPinnedPort,
}

/// Select at the decision close, never at a still-open secondary bar.
/// The bounded as-of mode is explicit and must never be treated as a proof
/// of historical publication time (the current dataset cannot supply it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JointJoinPolicy {
    ExactClosed,
    LastCompleted { max_age_ms: u64 },
}

pub const MULTIVARIATE_STUDY_VERSION: &str = "okx.research.multivariate/v1";
/// Use the same native source and memory envelope as existing graph jobs.
pub const MAX_MULTIVARIATE_PORTS: usize = 8;
pub const MAX_MULTIVARIATE_BARS: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultivariateSourcePort {
    pub name: String,
    pub dataset: JointPinnedPort,
    pub graph: CompositionRequest,
    pub join: JointJoinPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregation: Option<ClosedAggregationSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedAggregationSpec {
    pub version: ClosedAggregationVersion,
    pub timeframe_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClosedAggregationVersion {
    #[serde(rename = "okx.research.closed-ohlcv/v1")]
    V1,
}

impl MultivariateSourcePort {
    pub fn evaluation_timeframe_ms(&self) -> u64 {
        self.aggregation
            .map_or(self.dataset.timeframe_ms, |spec| spec.timeframe_ms)
    }

    pub fn aggregation_output_bars(&self) -> u64 {
        self.aggregation.map_or(0, |spec| {
            (self.dataset.end_ms - self.dataset.start_ms) / spec.timeframe_ms
        })
    }

    fn validate_aggregation(&self) -> Result<(), String> {
        let Some(spec) = self.aggregation else {
            return Ok(());
        };
        let target = spec.timeframe_ms;
        if !matches!(
            target,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) || target <= self.dataset.timeframe_ms
            || !target.is_multiple_of(self.dataset.timeframe_ms)
            || !self.dataset.start_ms.is_multiple_of(target)
            || !self.dataset.end_ms.is_multiple_of(target)
        {
            return Err("AGGREGATION_INVALID_GRID".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultivariateStudySpec {
    pub version: String,
    pub decision_timeframe_ms: u64,
    pub decision_start_ms: u64,
    pub decision_end_ms: u64,
    pub ports: Vec<MultivariateSourcePort>,
    pub graph: CompositionRequest,
}

impl MultivariateStudySpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != MULTIVARIATE_STUDY_VERSION {
            return Err("research.multivariate_study.study.version:UNSUPPORTED".into());
        }
        let timeframe = self.decision_timeframe_ms;
        if !matches!(
            timeframe,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) || self.decision_end_ms <= self.decision_start_ms
            || !self.decision_start_ms.is_multiple_of(timeframe)
            || !self.decision_end_ms.is_multiple_of(timeframe)
            || i64::try_from(self.decision_end_ms).is_err()
            || (self.decision_end_ms - self.decision_start_ms) / timeframe > MAX_MULTIVARIATE_BARS
        {
            return Err("research.multivariate_study.study.decision_range:INVALID".into());
        }
        if !(1..=MAX_MULTIVARIATE_PORTS).contains(&self.ports.len()) {
            return Err("research.multivariate_study.study.ports:COUNT_LIMIT".into());
        }
        let valid_graph = |graph: &CompositionRequest, projections: usize| {
            graph.version == "okx.market.composition/v1"
                && (1..=32).contains(&graph.steps.len())
                && (1..=projections).contains(&graph.result_steps.len())
                && graph
                    .steps
                    .iter()
                    .all(|step| step.op != crate::strategy_contract::SeriesOp::ForwardReturnLabel)
        };
        if !valid_graph(&self.graph, 14) {
            return Err("research.multivariate_study.study.graph:INVALID_SHAPE".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for port in &self.ports {
            if !crate::named_graph::valid_identifier(&port.name) || !names.insert(&port.name) {
                return Err(
                    "research.multivariate_study.study.ports:INVALID_OR_DUPLICATE_NAME".into(),
                );
            }
            let (_, count) = port
                .dataset
                .validate_analytical("multivariate_study", &port.name)?;
            if count > MAX_MULTIVARIATE_BARS || i64::try_from(port.dataset.end_ms).is_err() {
                return Err("research.multivariate_study.study.ports:RESOURCE_LIMIT".into());
            }
            port.validate_aggregation()?;
            if !valid_graph(&port.graph, 1) {
                return Err("research.multivariate_study.study.ports.graph:INVALID_SHAPE".into());
            }
            if let JointJoinPolicy::LastCompleted { max_age_ms } = port.join
                && !(1..=7 * 86_400_000).contains(&max_age_ms)
            {
                return Err("research.multivariate_study.study.ports.join:INVALID_MAX_AGE".into());
            }
        }
        Ok(())
    }
}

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

#[cfg(test)]
mod basket_study_contract_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_capital_roster_grid_cost_and_causal_shape_are_strict() {
        let graph = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"},
                {"id":"event","op":"greater_than","input":"ret","threshold":0.0}],
            "result_steps":["event"]
        });
        let assets = ["BTC-USDT", "ETH-USDT", "SOL-USDT"]
            .iter()
            .enumerate()
            .map(|(index, instrument)| {
                json!({
                    "dataset":{"instrument":instrument,"timeframe_ms":60000,
                        "start_ms":0,"end_ms":600000,
                        "artifact_id":format!("sha256:{}",(index+1).to_string().repeat(64))},
                    "graph":graph,"weights":{"on_true_bps":3000,"on_false_bps":0},
                    "lot_size":"0.001","min_notional_quote":"1"
                })
            })
            .collect::<Vec<_>>();
        let fixture = json!({
            "version":BASKET_STUDY_VERSION,"capital":{"currency":"USDT","amount":"12000"},
            "assets":assets,"train_end_closed_ms":420000,
            "costs":{"maker_fee_bps":0,"taker_fee_bps":5,"slippage_bps":2,
                "funding_mode":"zero_assumption"}
        });
        let decoded: BasketStudySpec = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(decoded.validate(), Ok(10));
        for (pointer, value) in [
            ("/capital/amount", json!("0")),
            ("/capital/amount", json!("1e4")),
            ("/capital/currency", json!("USD")),
            ("/assets/1/dataset/instrument", json!("BTC-USDT")),
            (
                "/assets/1/dataset/artifact_id",
                fixture["assets"][0]["dataset"]["artifact_id"].clone(),
            ),
            ("/assets/1/dataset/end_ms", json!(660000)),
            ("/assets/1/dataset/instrument", json!("ETH-USDT-SWAP")),
            ("/assets/1/weights/on_false_bps", json!(5000)),
            ("/assets/1/lot_size", json!("0")),
            ("/assets/1/graph/result_steps", json!(["ret", "event"])),
            ("/costs/maker_fee_bps", json!(1)),
            ("/costs/funding_mode", json!("observed")),
            ("/train_end_closed_ms", json!(600000)),
            ("/train_end_closed_ms", json!(60000)),
        ] {
            let mut invalid = fixture.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            let parsed = serde_json::from_value::<BasketStudySpec>(invalid);
            assert!(
                parsed.is_err() || parsed.unwrap().validate().is_err(),
                "{pointer}"
            );
        }
        let mut unknown = fixture;
        unknown["assets"][0]["leverage"] = json!(2);
        assert!(serde_json::from_value::<BasketStudySpec>(unknown).is_err());
    }
}

pub const HYPOTHESIS_STUDY_VERSION: &str = "okx.research.hypothesis/v1";
pub const NUMERIC_HYPOTHESIS_VERSION: &str = "okx.research.numeric-hypothesis/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HypothesisConditionSpec {
    Native {
        dataset: JointPinnedPort,
        graph: CompositionRequest,
    },
    Multivariate {
        study: MultivariateStudySpec,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisStudySpec {
    pub version: String,
    pub condition: HypothesisConditionSpec,
    pub outcome_dataset: JointPinnedPort,
    pub outcome: HypothesisOutcomeSpec,
}

impl HypothesisStudySpec {
    pub fn is_numeric(&self) -> bool {
        self.version == NUMERIC_HYPOTHESIS_VERSION
    }

    pub fn validate(&self) -> Result<(), String> {
        if !matches!(
            self.version.as_str(),
            HYPOTHESIS_STUDY_VERSION | NUMERIC_HYPOTHESIS_VERSION
        ) || self.outcome.version != HYPOTHESIS_OUTCOME_VERSION
        {
            return Err("research.hypothesis_study.study.version:UNSUPPORTED".into());
        }
        let dataset = &self.outcome_dataset;
        let (_, count) = dataset.validate_analytical("hypothesis_study", "outcome_dataset")?;
        if count > MAX_MULTIVARIATE_BARS || i64::try_from(dataset.end_ms).is_err() {
            return Err("research.hypothesis_study.outcome_dataset:RESOURCE_LIMIT".into());
        }
        let grid = (dataset.start_ms, dataset.end_ms, dataset.timeframe_ms);
        let valid_graph = |graph: &CompositionRequest| {
            graph.version == "okx.market.composition/v1"
                && (1..=32).contains(&graph.steps.len())
                && graph.result_steps.len() == 1
                && graph
                    .steps
                    .iter()
                    .all(|step| step.op != crate::strategy_contract::SeriesOp::ForwardReturnLabel)
        };
        match &self.condition {
            HypothesisConditionSpec::Native { dataset, graph } => {
                dataset.validate_analytical("hypothesis_study", "condition.dataset")?;
                if (dataset.start_ms, dataset.end_ms, dataset.timeframe_ms) != grid
                    || !valid_graph(graph)
                {
                    return Err("research.hypothesis_study.condition:INVALID_GRID_OR_GRAPH".into());
                }
            }
            HypothesisConditionSpec::Multivariate { study } => {
                study.validate()?;
                if (
                    study.decision_start_ms,
                    study.decision_end_ms,
                    study.decision_timeframe_ms,
                ) != grid
                    || !valid_graph(&study.graph)
                {
                    return Err("research.hypothesis_study.condition:INVALID_GRID_OR_GRAPH".into());
                }
            }
        }
        let split = self.outcome.train_end_closed_ms;
        let horizon = u64::from(self.outcome.horizon_bars);
        if !(1..=1000).contains(&horizon)
            || split <= dataset.start_ms
            || split >= dataset.end_ms
            || !split.is_multiple_of(dataset.timeframe_ms)
            || (split - dataset.start_ms) / dataset.timeframe_ms <= horizon
            || (dataset.end_ms - split) / dataset.timeframe_ms <= horizon
        {
            return Err("research.hypothesis_study.outcome:INVALID_SPLIT_OR_HORIZON".into());
        }
        self.outcome
            .holdout_windows(dataset.start_ms, dataset.end_ms, dataset.timeframe_ms)?;
        self.outcome.validate_minimum_effect()?;
        if self.is_numeric() && self.outcome.minimum_effect_bps.is_some() {
            return Err("hypothesis.numeric:CONTRAST_EFFECT_NOT_APPLICABLE".into());
        }
        if let FutureOutcome::FirstLevelCrossing {
            direction,
            threshold_bps,
        } = self.outcome.outcome
            && (threshold_bps == 0
                || (direction == ThresholdDirection::Down && threshold_bps >= 10_000))
        {
            return Err("research.hypothesis_study.outcome:INVALID_THRESHOLD".into());
        }
        Ok(())
    }
}

pub const HYPOTHESIS_FAMILY_VERSION: &str = "okx.research.hypothesis-family/v1";
/// The same bounded comparison width as existing Research result comparison.
/// The complete ordered roster is frozen, not selected from completed jobs.
pub const MAX_HYPOTHESIS_FAMILY_MEMBERS: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisFamilyMemberSpec {
    pub id: String,
    pub condition: HypothesisConditionSpec,
    /// Override only the common forward horizon, not the split or estimand.
    #[serde(
        default,
        deserialize_with = "crate::strategy_contract::deserialize_hypothesis_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub horizon_bars: Option<u16>,
}

/// One common future outcome, immutable outcome dataset and chronological
/// split. A family is not a list of existing result IDs; each member must
/// be specified before evaluation. No inference is claimed by this contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisFamilySpec {
    pub version: String,
    pub members: Vec<HypothesisFamilyMemberSpec>,
    pub outcome_dataset: JointPinnedPort,
    pub outcome: HypothesisOutcomeSpec,
}

impl HypothesisFamilySpec {
    /// Materialize the existing checked single-hypothesis recipe; no second
    /// condition language, source type, outcome evaluator or split policy.
    pub fn member_study(&self, index: usize) -> Option<HypothesisStudySpec> {
        self.members.get(index).map(|member| {
            let mut outcome = self.outcome.clone();
            outcome.horizon_bars = member.horizon_bars.unwrap_or(outcome.horizon_bars);
            HypothesisStudySpec {
                version: HYPOTHESIS_STUDY_VERSION.into(),
                condition: member.condition.clone(),
                outcome_dataset: self.outcome_dataset.clone(),
                outcome,
            }
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != HYPOTHESIS_FAMILY_VERSION {
            return Err("hypothesis_family.version:UNSUPPORTED".into());
        }
        if !(2..=MAX_HYPOTHESIS_FAMILY_MEMBERS).contains(&self.members.len()) {
            return Err("hypothesis_family.members:INVALID_COUNT".into());
        }
        if !(1..=1000).contains(&self.outcome.horizon_bars) {
            return Err("hypothesis_family.outcome.horizon_bars:INVALID".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for (index, member) in self.members.iter().enumerate() {
            if !(1..=32).contains(&member.id.len())
                || !member
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err(format!("hypothesis_family.members[{index}].id:INVALID"));
            }
            if !ids.insert(member.id.as_str()) {
                return Err(format!("hypothesis_family.members[{index}].id:DUPLICATE"));
            }
            // Exact repeated recipes cannot count as separate hypotheses.
            // This does not claim semantic equivalence detection for different
            // algebraic graphs or differently named intermediate nodes.
            if self.members[..index].iter().any(|previous| {
                previous.condition == member.condition
                    && previous.horizon_bars.unwrap_or(self.outcome.horizon_bars)
                        == member.horizon_bars.unwrap_or(self.outcome.horizon_bars)
            }) {
                return Err(format!(
                    "hypothesis_family.members[{index}].condition:DUPLICATE_RECIPE"
                ));
            }
            self.member_study(index)
                .ok_or("hypothesis_family.members:INVALID_INDEX")?
                .validate()?;
        }
        Ok(())
    }
}

/// A typed, three-valued gate over two independently evaluated *native*
/// signal graphs. An unavailable operand always makes the decision unknown;
/// this cannot synthesize a position, an order or a historical publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointBooleanGate {
    And,
    Or,
}

/// Dimensionless return models, with the training policy part of the typed
/// request. An assumed beta is not a fitted hedge ratio; fitted coefficients
/// cannot use the future holdout suffix, prove cointegration, or authorize
/// subtraction of spot prices or a two-leg trading portfolio.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PairResidualModel {
    FixedReturnBeta {
        beta: f64,
    },
    /// Fit intercept and beta on the closed train prefix only; freeze both
    /// coefficients before scoring the untouched holdout suffix. This is a
    /// return regression, not a price-spread or tradable hedge model.
    TrainPrefixReturnOlsV1 {
        train_fraction_bps: u16,
    },
    /// Opt-in OOS applicability evidence using the same frozen train-only
    /// coefficients. A distinct model request keeps the v1 OLS result and
    /// durable job identity unchanged; diagnostics never authorize trading,
    /// assert stationarity, or test cointegration of price levels.
    TrainPrefixReturnOlsDiagnosticsV1 {
        train_fraction_bps: u16,
    },
    /// Sequential expanding training prefixes with disjoint, native-grid
    /// holdouts. Both asset returns are known only at their close; this is
    /// descriptive contemporaneous fit, never pre-close forecasting.
    ExpandingWalkForwardReturnOlsV1 {
        train_fraction_bps: u16,
        folds: u8,
    },
    /// A bounded Cartesian sensitivity grid over expanding return-OLS folds.
    /// Each combination is a separate descriptive OOS result: no holdout
    /// selection, best-model promotion, or trading authority is implied.
    SensitivityWalkForwardV1 {
        fraction_start_bps: u16,
        fraction_step_bps: u16,
        fraction_count: u8,
        folds_start: u8,
        folds_count: u8,
    },
    /// Predict the primary return at close t using only the secondary return
    /// from the preceding closed bar (t-1). This is a *closed-bar-order*
    /// assumption, not proof of exchange publication latency or live signal
    /// availability. The training prefix is frozen before holdout scoring.
    LaggedReturnOlsV1 {
        train_fraction_bps: u16,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairSensitivityConfig {
    pub train_fraction_bps: u16,
    pub folds: u8,
}

impl PairResidualModel {
    pub const MAX_ABS_BETA: f64 = 1_000.0;
    pub const MIN_TRAIN_PAIRS: u64 = 30;
    pub const MIN_TRAIN_FRACTION_BPS: u16 = 5_000;
    pub const MAX_TRAIN_FRACTION_BPS: u16 = 9_000;
    pub const MIN_WALK_FORWARD_FOLDS: u8 = 2;
    pub const MAX_WALK_FORWARD_FOLDS: u8 = 4;
    pub const MIN_WALK_FORWARD_HOLDOUT_BARS: u64 = 30;
    pub const MAX_SENSITIVITY_CONFIGS: u8 = 8;
    /// Each case traverses the native source grid once for each expanding
    /// fold. This is a pre-I/O upper bound on total source-bar evaluations.
    pub const MAX_TOTAL_FOLD_BAR_EVALUATIONS: u64 = 8_000_000;

    /// Generate the only admissible sensitivity grid in deterministic
    /// fraction-major, fold-minor order. This shared typed generator is used
    /// by preflight and Strategy Core; neither owns a second grid policy.
    pub fn sensitivity_configs(self) -> Result<Vec<PairSensitivityConfig>, &'static str> {
        let Self::SensitivityWalkForwardV1 {
            fraction_start_bps,
            fraction_step_bps,
            fraction_count,
            folds_start,
            folds_count,
        } = self
        else {
            return Err("SENSITIVITY_MODEL_REQUIRED");
        };
        if fraction_count == 0 {
            return Err("INVALID_FRACTION_COUNT");
        }
        if folds_count == 0 {
            return Err("INVALID_FOLDS_COUNT");
        }
        if fraction_count
            .checked_mul(folds_count)
            .is_none_or(|count| count > Self::MAX_SENSITIVITY_CONFIGS)
        {
            return Err("SENSITIVITY_CONFIG_LIMIT");
        }
        if (fraction_count == 1 && fraction_step_bps != 0)
            || (fraction_count > 1 && fraction_step_bps == 0)
        {
            return Err("INVALID_FRACTION_STEP_BPS");
        }
        let mut configs = Vec::with_capacity(usize::from(fraction_count * folds_count));
        for fraction_index in 0..fraction_count {
            let fraction = u32::from(fraction_start_bps)
                .checked_add(u32::from(fraction_step_bps) * u32::from(fraction_index))
                .ok_or("INVALID_TRAIN_FRACTION_BPS")?;
            if !(u32::from(Self::MIN_TRAIN_FRACTION_BPS)..=u32::from(Self::MAX_TRAIN_FRACTION_BPS))
                .contains(&fraction)
            {
                return Err("INVALID_TRAIN_FRACTION_BPS");
            }
            for fold_index in 0..folds_count {
                let folds = folds_start
                    .checked_add(fold_index)
                    .ok_or("INVALID_FOLD_COUNT")?;
                if !(Self::MIN_WALK_FORWARD_FOLDS..=Self::MAX_WALK_FORWARD_FOLDS).contains(&folds) {
                    return Err("INVALID_FOLD_COUNT");
                }
                configs.push(PairSensitivityConfig {
                    train_fraction_bps: fraction as u16,
                    folds,
                });
            }
        }
        Ok(configs)
    }

    pub fn validate(self) -> Result<(), &'static str> {
        match self {
            Self::FixedReturnBeta { beta }
                if beta.is_finite() && beta.abs() <= Self::MAX_ABS_BETA =>
            {
                Ok(())
            }
            Self::FixedReturnBeta { .. } => Err("INVALID_DIMENSIONLESS_BETA"),
            Self::TrainPrefixReturnOlsV1 { train_fraction_bps }
            | Self::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps }
            | Self::LaggedReturnOlsV1 { train_fraction_bps }
                if (Self::MIN_TRAIN_FRACTION_BPS..=Self::MAX_TRAIN_FRACTION_BPS)
                    .contains(&train_fraction_bps) =>
            {
                Ok(())
            }
            Self::TrainPrefixReturnOlsV1 { .. }
            | Self::TrainPrefixReturnOlsDiagnosticsV1 { .. }
            | Self::LaggedReturnOlsV1 { .. } => Err("INVALID_TRAIN_FRACTION_BPS"),
            Self::ExpandingWalkForwardReturnOlsV1 {
                train_fraction_bps,
                folds,
            } => {
                if !(Self::MIN_TRAIN_FRACTION_BPS..=Self::MAX_TRAIN_FRACTION_BPS)
                    .contains(&train_fraction_bps)
                {
                    Err("INVALID_TRAIN_FRACTION_BPS")
                } else if !(Self::MIN_WALK_FORWARD_FOLDS..=Self::MAX_WALK_FORWARD_FOLDS)
                    .contains(&folds)
                {
                    Err("INVALID_FOLD_COUNT")
                } else {
                    Ok(())
                }
            }
            Self::SensitivityWalkForwardV1 { .. } => self.sensitivity_configs().map(|_| ()),
        }
    }
}

/// Source product is resolved by the analytical admission path, independently
/// of the stricter SPOT-only portfolio and pair contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyticalProduct {
    Spot,
    LinearSwap,
    LinearFutures,
}

impl JointPinnedPort {
    pub fn validate_analytical(
        &self,
        action: &str,
        role: &str,
    ) -> Result<(AnalyticalProduct, u64), String> {
        use okx_research_domain::dated_identity::DatedIdentity;
        let (product, pair) = if let Some(pair) = self.instrument.strip_suffix("-SWAP") {
            (AnalyticalProduct::LinearSwap, pair.to_owned())
        } else if let Some(identity) = DatedIdentity::parse(&self.instrument) {
            (
                AnalyticalProduct::LinearFutures,
                format!("{}-{}", identity.base_asset, identity.quote_currency),
            )
        } else {
            (AnalyticalProduct::Spot, self.instrument.clone())
        };
        let checked = Self {
            instrument: pair,
            ..self.clone()
        };
        Ok((product, checked.validate(action, role)?))
    }

    pub(crate) fn validate(&self, action: &str, role: &str) -> Result<u64, String> {
        let fail = |field: &str, reason: &str| format!("research.{action}.{role}.{field}:{reason}");
        let parts = self.instrument.split('-').collect::<Vec<_>>();
        let spot_token = |token: &str| {
            (1..=32).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        if !matches!(parts.as_slice(), [base, quote] if spot_token(base) && spot_token(quote) && base != quote)
        {
            return Err(fail("instrument", "INVALID_SPOT_INSTRUMENT"));
        }
        if !matches!(
            self.timeframe_ms,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) {
            return Err(fail("timeframe_ms", "UNSUPPORTED"));
        }
        if self.end_ms <= self.start_ms
            || !self.start_ms.is_multiple_of(self.timeframe_ms)
            || !self.end_ms.is_multiple_of(self.timeframe_ms)
        {
            return Err(fail("range", "NOT_ALIGNED_OR_EMPTY"));
        }
        let count = (self.end_ms - self.start_ms) / self.timeframe_ms;
        if count == 0 || count > 1_000_000 {
            return Err(fail("range", "RESOURCE_LIMIT"));
        }
        let digest = self
            .artifact_id
            .strip_prefix("sha256:")
            .ok_or_else(|| fail("artifact_id", "INVALID_SHA256"))?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(fail("artifact_id", "INVALID_SHA256"));
        }
        Ok(count)
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchResultView {
    #[default]
    Trades,
    Summary,
    Variants,
    Equity,
    Export,
}
/// A research annotation carries no trading authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchDecisionStatus {
    Accepted,
    Rejected,
    Deferred,
}

/// Explicit counterfactual position units. This request never conveys trading
/// authority or claims historical venue contract rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EconomicProduct {
    Spot,
    LinearSwap,
    InverseSwap,
    Option,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EconomicSide {
    Long,
    Short,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomicAmount {
    pub currency: String,
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EconomicCase {
    pub instrument: String,
    pub product: EconomicProduct,
    pub side: EconomicSide,
    /// Spot: base asset; swaps: number of contracts. Exact decimal string.
    pub quantity: String,
    /// Price in explicit quote currency per base asset.
    pub entry_price: String,
    pub exit_price: String,
    /// A caller-supplied *assumption*, never a verified historical reference.
    #[serde(default)]
    pub contract_type: Option<String>,
    #[serde(default)]
    pub contract_value: Option<String>,
    #[serde(default)]
    pub contract_value_currency: Option<String>,
    #[serde(default)]
    pub settle_currency: Option<String>,
    pub fees: EconomicAmount,
    pub funding: EconomicAmount,
}

#[cfg(test)]
mod economic_case_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn request() -> Value {
        json!({"action":"economics","data_mode":"counterfactual","cases":[{
            "instrument":"BTC-USDT-SWAP","product":"linear_swap","side":"long",
            "quantity":"3","entry_price":"100","exit_price":"110",
            "contract_type":"linear","contract_value":"0.1",
            "contract_value_currency":"BTC","settle_currency":"USDT",
            "fees":{"currency":"USDT","amount":"0"},
            "funding":{"currency":"USDT","amount":"0"}
        }]})
    }

    #[test]
    fn t02_t09_economics_is_strictly_typed_bounded_and_backwards_compatible() {
        let value = request();
        let typed: ResearchRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), value);
        for (pointer, bad) in [
            ("/cases/0/product", json!("token")),
            ("/cases/0/side", json!("buy")),
            ("/cases/0/quantity", json!(3)),
            ("/cases/0/fees/currency", json!(42)),
            ("/data_mode", json!("historical_data_maybe")),
        ] {
            let mut invalid = value.clone();
            *invalid.pointer_mut(pointer).unwrap() = bad;
            assert!(
                serde_json::from_value::<ResearchRequest>(invalid).is_err(),
                "{pointer}"
            );
        }
        let mut invalid = value.clone();
        invalid["cases"][0]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(invalid).is_err());
        let mut too_many = value.clone();
        too_many["cases"] = json!(vec![value["cases"][0].clone(); 9]);
        assert!(
            !serde_json::from_value::<ResearchRequest>(too_many)
                .unwrap()
                .valid()
        );
        let mut empty = value.clone();
        empty["cases"] = json!([]);
        assert!(
            !serde_json::from_value::<ResearchRequest>(empty)
                .unwrap()
                .valid()
        );
        let mut long = value;
        long["cases"][0]["entry_price"] = json!("1".repeat(37));
        assert!(
            !serde_json::from_value::<ResearchRequest>(long)
                .unwrap()
                .valid()
        );
    }
}
/// One bounded capability descriptor at a time. `overview` discovers every
/// available descriptor without returning the entire legacy catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchCapabilitySection {
    Overview,
    NamedHistorical,
    PinDataset,
    DatedSource,
    Retention,
    StrategyIds,
    GraphBacktest,
    GraphGrid,
    GraphGridProof,
    GraphGridCostStress,
    GraphGridOosCostStress,
    GraphGridOosTemporalAttribution,
    GraphGridOosMultiPeriodRobustness,
    GraphGridAnchorTransfer,
    CompareResults,
    EventStudy,
    MultivariateStudy,
    HypothesisStudy,
    HypothesisFamily,
    BasketBacktest,
    LinearBacktest,
    MixedBacktest,
    DatedBacktest,
    JointAnalysis,
    JointGraphStudy,
    JointGatePortfolioBacktest,
    PortfolioBacktest,
    PortfolioAnchorTransfer,
    PairResidualStudy,
    StrategyCompositions,
    StrategyDefinitions,
    SupportedDataModes,
    UnavailableDataModes,
    TimeframesMs,
    Limits,
    ResourceProof,
    IpcIsolation,
    ResultViews,
    Decisions,
    Oos,
    Economics,
    SourceEvidence,
}

/// Explicit, bounded lifecycle control over the Research-owned catalog only.
/// There is no artifact/path selector, no caller-defined deadline, and no
/// authority to mutate Engine, account state, or financial SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResearchRetentionOperation {
    /// Read a single durable job's retention state and source dependencies.
    Inspect { job_id: String },
    /// Preserve a terminal result and its transitive SHA-pinned witnesses.
    Pin { job_id: String },
    /// Revert to the standard seven-day deadline; never delete immediately.
    Unpin { job_id: String },
    /// Bounded preview by default; execution may collect only expired,
    /// unreachable Research evidence after the catalog reference fence.
    Collect {
        #[serde(default = "default_retention_dry_run")]
        dry_run: bool,
        limit: u16,
    },
}

fn default_retention_dry_run() -> bool {
    true
}

/// Public source-only jobs; no caller-supplied response bodies or candles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DatedSourceOperation {
    Reference {
        instrument: String,
    },
    Delivery {
        reference_capture_artifact: String,
    },
    Dataset {
        reference_capture_artifact: String,
        delivery_capture_artifact: Option<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResearchRequest {
    NamedGraphBacktest {
        idempotency_key: String,
        recipe: Box<crate::named_historical::PinnedNamedGraphBacktestSpec>,
    },
    NamedGraphGrid {
        idempotency_key: String,
        recipe: Box<crate::named_historical::PinnedNamedGraphGridSpec>,
    },
    NamedPortfolioBacktest {
        idempotency_key: String,
        recipe: Box<crate::named_historical::PinnedNamedPortfolioSpec>,
    },
    RecordDecision {
        job_id: String,
        result_id: String,
        #[serde(default)]
        expected_decision_id: Option<String>,
        /// Explicit opt-in to an immutable train-only Grid selection proof.
        /// Without this, selecting a Grid leaf remains a manual annotation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection_artifact: Option<String>,
        name: String,
        hypothesis: String,
        status: ResearchDecisionStatus,
        reason: String,
    },
    Decision {
        job_id: String,
        #[serde(default)]
        decision_id: Option<String>,
    },
    Capabilities {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<ResearchCapabilitySection>,
    },
    Retention {
        operation: ResearchRetentionOperation,
    },
    /// Bounded Research-owned public SPOT or Linear SWAP closed-candle capture.
    /// Never accepts caller bars or a caller-supplied contract reference.
    PinDataset {
        idempotency_key: String,
        instrument: String,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
    },
    DatedSource {
        idempotency_key: String,
        operation: DatedSourceOperation,
    },
    /// Pure, bounded economic oracle. No market read, job, account or order.
    Economics {
        cases: Vec<EconomicCase>,
        data_mode: ResearchDataMode,
    },
    /// Read-only, opt-in K9 acceptance performed by this same running Agent.
    Benchmark {
        idempotency_key: String,
    },
    Validate {
        instruments: Vec<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
        #[serde(default)]
        range_mode: RangeMode,
        strategy_id: String,
        parameters: StrategyParameters,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
    },
    Backtest {
        idempotency_key: String,
        instruments: Vec<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
        strategy_id: String,
        parameters: StrategyParameters,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
        #[serde(default)]
        seed: u64,
    },
    /// Research-only graph experiment. An existing checked signal graph is
    /// interpreted by the same causal next-open replay, never by live Engine.
    GraphBacktest {
        idempotency_key: String,
        instruments: Vec<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
        /// Optional typed alternative to the historical live candle source.
        #[serde(default, skip_serializing_if = "GraphBacktestInput::is_live")]
        input: GraphBacktestInput,
        graph_signal: GraphSignalSpec,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
        #[serde(default)]
        seed: u64,
    },
    /// A finite batch of user-authored causal graph parameter variants over
    /// exactly one SHA-pinned source. No live data or Engine/trading authority.
    GraphGrid {
        idempotency_key: String,
        instruments: Vec<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
        input: GraphBacktestInput,
        graph_signal: GraphSignalSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fragment: Option<GraphFragment>,
        variants: Vec<GraphVariant>,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
        #[serde(default)]
        seed: u64,
    },
    /// A new independent Research job over an immutable GraphGrid v2 result.
    /// Costs are additive adverse deltas, not extra graph variants; the source
    /// baseline train ranking and every original OOS artifact remain unchanged.
    GraphGridCostStress {
        idempotency_key: String,
        source: CompareResultRef,
        scenarios: Vec<GraphGridCostScenario>,
    },
    /// Independently reproduce a complete immutable Grid, without changing its roster.
    GraphGridProof {
        idempotency_key: String,
        source: CompareResultRef,
    },
    /// Descriptive OOS replay of the *frozen train winner* from a completed
    /// GraphGrid cost-stress v1 job. The source already pins every adverse
    /// scenario: this action has no OOS tuning, variant choice or cost override.
    GraphGridOosCostStress {
        idempotency_key: String,
        source: CompareResultRef,
    },
    /// Chronological, additive attribution of the *unchanged* OOS cost-stress
    /// ledgers for the original train-selected GraphGrid winner. Exactly three
    /// deterministic holdout windows; no user-controlled segmentation, graph,
    /// scenarios, re-ranking, inference or Engine/trading instruction.
    GraphGridOosTemporalAttribution {
        idempotency_key: String,
        source: CompareResultRef,
    },
    /// Descriptive, source-only robustness across 2–8 completed temporal OOS
    /// artifacts. Research validates common economics and non-overlap; the
    /// caller cannot choose a winner, costs, weights, windows or trade action.
    GraphGridOosMultiPeriodRobustness {
        idempotency_key: String,
        sources: Vec<CompareResultRef>,
    },
    /// Transfer one immutable train-only GraphGrid winner to 1–8 separate
    /// pinned target datasets. No target-side re-ranking, graph parameters,
    /// execution costs or trading authority can enter through this request.
    GraphGridAnchorTransfer {
        idempotency_key: String,
        anchor: CompareResultRef,
        targets: Vec<CompareResultRef>,
    },
    /// Compare only immutable completed Research results whose provenance,
    /// time boundaries, OOS policy and economic assumptions are compatible.
    CompareResults {
        results: Vec<CompareResultRef>,
    },
    /// A descriptive causal condition and future return distribution on
    /// one verified analytical dataset; no position or execution model.
    EventStudy {
        idempotency_key: String,
        dataset: JointPinnedPort,
        study: Box<EventStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// Independently compiled native feature ports, causally aligned and
    /// composed on a common decision grid. Descriptive only.
    MultivariateStudy {
        idempotency_key: String,
        study: Box<MultivariateStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// A frozen causal condition and independent future outcome dataset.
    HypothesisStudy {
        idempotency_key: String,
        study: Box<HypothesisStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// A complete frozen descriptive family, never post-hoc result selection.
    HypothesisFamily {
        idempotency_key: String,
        study: Box<HypothesisFamilySpec>,
        data_mode: ResearchDataMode,
    },
    /// Same-quote Linear replay with captured reference and funding inputs.
    LinearBacktest {
        idempotency_key: String,
        study: Box<LinearStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// One common cash ledger for cash-backed SPOT and Linear SWAP.
    MixedBacktest {
        idempotency_key: String,
        study: Box<MixedStudySpec>,
        data_mode: ResearchDataMode,
    },
    DatedBacktest {
        idempotency_key: String,
        study: Box<DatedStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// One shared, cash-backed SPOT ledger over a checked source roster.
    BasketBacktest {
        idempotency_key: String,
        study: Box<BasketStudySpec>,
        data_mode: ResearchDataMode,
    },
    /// P1-A1: two immutable SPOT source ports, joined by closed decision time
    /// for descriptive, counterfactual analysis only. This is NOT a multi-leg
    /// replay, live signal, or proof of historical venue publication timing.
    JointAnalysis {
        idempotency_key: String,
        primary: JointPinnedPort,
        secondary: JointPinnedPort,
        join: JointJoinPolicy,
        data_mode: ResearchDataMode,
    },
    /// P1-A2: exactly two independently compiled graph fragments on their
    /// own native SPOT time grids. Their Boolean/Event projections are joined
    /// only after a secondary candle closes, then gated without trades/PnL.
    JointGraphStudy {
        idempotency_key: String,
        primary: JointPinnedPort,
        secondary: JointPinnedPort,
        join: JointJoinPolicy,
        primary_graph: GraphSignalSpec,
        secondary_graph: GraphSignalSpec,
        gate: JointBooleanGate,
        data_mode: ResearchDataMode,
    },
    /// P1-B1: one counterfactual ledger shared by two SHA-pinned SPOT inputs
    /// and a residual quote cash balance. There are no order permissions,
    /// borrow, funding, margin, short positions or implicit FX conversions.
    PortfolioBacktest {
        idempotency_key: String,
        primary: JointPinnedPort,
        secondary: JointPinnedPort,
        // Heap-boxed to keep the overall ResearchRequest enum bounded;
        // JSON wire shape and strict graph semantics remain unchanged.
        primary_graph: Box<GraphSignalSpec>,
        secondary_graph: Box<GraphSignalSpec>,
        primary_weights: PortfolioSignalWeights,
        secondary_weights: PortfolioSignalWeights,
        rules: PortfolioExecutionRules,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        validation: Option<PortfolioValidationSpec>,
    },
    /// P1-D1: gate two independently compiled native Boolean/Event graphs
    /// and select one pair of bounded SPOT weights on the common decision
    /// close, executing at the next open in a single quote-cash ledger.
    /// Unavailable graph signals preserve positions (UNKNOWN), never false.
    JointGatePortfolioBacktest {
        idempotency_key: String,
        primary: JointPinnedPort,
        secondary: JointPinnedPort,
        primary_graph: Box<GraphSignalSpec>,
        secondary_graph: Box<GraphSignalSpec>,
        gate: JointBooleanGate,
        targets: JointGatePortfolioTargets,
        rules: PortfolioExecutionRules,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
    },
    /// P1-C2: freeze the last train-selected portfolio candidate from one
    /// immutable P1-C1 result and replay it on later, nonoverlapping SPOT
    /// pairs. The caller cannot reselect, retune graphs/weights or alter costs.
    PortfolioAnchorTransfer {
        idempotency_key: String,
        anchor: CompareResultRef,
        targets: Vec<PortfolioTransferTarget>,
    },
    /// P1-A3: two explicitly bound SPOT sources of identical bar duration.
    /// Only adjacent, exact-closed simple returns are composable across the
    /// assets: residual = primary_return - beta * secondary_return. This is a
    /// descriptive ratio-domain study, not a price spread or two-leg PnL.
    PairResidualStudy {
        idempotency_key: String,
        primary: JointPinnedPort,
        secondary: JointPinnedPort,
        model: PairResidualModel,
        data_mode: ResearchDataMode,
    },
    Grid {
        idempotency_key: String,
        instruments: Vec<String>,
        timeframe_ms: u64,
        start_ms: u64,
        end_ms: u64,
        strategy_id: String,
        variants: Vec<StrategyParameters>,
        costs: ResearchCosts,
        data_mode: ResearchDataMode,
        #[serde(default)]
        seed: u64,
    },
    Status {
        job_id: String,
    },
    /// Bounded read-only catalog page. Cursor is the last seen job ID from
    /// the previous page; it is never a directory path or SQL expression.
    List {
        limit: u16,
        #[serde(default)]
        cursor: Option<String>,
    },
    Cancel {
        job_id: String,
        idempotency_key: String,
    },
    Result {
        job_id: String,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default = "page_limit")]
        limit: u16,
        #[serde(default)]
        view: ResearchResultView,
    },
}

impl MarketRequest {
    pub fn valid(&self) -> bool {
        ((self.universe.is_none() && !self.instruments.is_empty())
            || (matches!(self.action, MarketAction::Screen)
                && self.instruments.is_empty()
                && self.universe.as_ref().is_some_and(MarketUniverse::valid)))
            && self.instruments.len() <= 100
            && self.universe.as_ref().is_none_or(|u| {
                !u.rank_globally
                    || (self.sort.is_some()
                        && !self.fields.iter().any(|f| f == "pearson_correlation"))
            })
            && self
                .instruments
                .iter()
                .all(|s| !s.is_empty() && s.len() <= 64)
            && self.limit > 0
            && self.limit <= 50
            && market_options(self)
            && valid_range(self.timeframe_ms, self.start_ms, self.end_ms)
            && !self.fields.is_empty()
            && self.fields.len() <= 14
            && self.composition.as_ref().is_none_or(|composition| {
                matches!(self.action, MarketAction::Screen)
                    && self
                        .fields
                        .len()
                        .saturating_add(composition.result_steps.len())
                        <= 14
            })
            && self.fields.iter().all(|f| {
                !f.is_empty()
                    && f.len() <= 64
                    && f.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            })
    }
}
fn market_options(r: &MarketRequest) -> bool {
    r.parameters.len() <= 9
        && r.parameters.iter().all(|(key, v)| {
            v.is_finite()
                && match key.as_str() {
                    "ema_period" | "atr_period" | "rsi_period" => {
                        *v >= 1.0 && *v <= 1000.0 && v.fract() == 0.0
                    }
                    "budget" | "price" => *v > 0.0,
                    "stop_distance" => *v > 0.0 && *v < 1.0,
                    "notional" => *v >= 0.0,
                    "fee_bps" | "slippage_bps" => *v >= 0.0 && *v <= 10000.0,
                    _ => false,
                }
        })
        && r.filters.len() <= 14
        && r.filters.iter().all(|f| {
            r.fields.contains(&f.field)
                && f.min.is_none_or(|v| v.is_finite())
                && f.max.is_none_or(|v| v.is_finite())
                && f.min.zip(f.max).is_none_or(|(min, max)| min <= max)
        })
        && r.sort.as_ref().is_none_or(|s| r.fields.contains(&s.field))
}
fn valid_range(ms: u64, start: u64, end: u64) -> bool {
    matches!(
        ms,
        60000 | 180000 | 300000 | 900000 | 1800000 | 3600000 | 14400000 | 86400000
    ) && end > start
        && (end - start) / ms <= 1_000_000
}
impl ResearchCosts {
    pub(crate) fn valid(&self) -> bool {
        [self.maker_fee_bps, self.taker_fee_bps, self.slippage_bps]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.0 && *n <= 10000.0)
    }
}
/// All pinned two-port studies share *one* admission rule for identity,
/// immutable source ranges and historical data honesty. Each study then adds
/// only its own graph, timeframe or model-specific validation below.
fn validate_joint_ports(
    action: &str,
    idempotency_key: &str,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    join: &JointJoinPolicy,
    data_mode: ResearchDataMode,
) -> Result<(), String> {
    if !(1..=128).contains(&idempotency_key.len())
        || !idempotency_key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(format!("research.{action}.idempotency_key:INVALID"));
    }
    if data_mode != ResearchDataMode::Counterfactual {
        return Err(format!(
            "research.{action}.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED"
        ));
    }
    let count = primary.validate(action, "primary")?;
    let secondary_count = secondary.validate(action, "secondary")?;
    if count + secondary_count > 1_000_000 {
        return Err(format!("research.{action}.range:RESOURCE_LIMIT"));
    }
    if let JointJoinPolicy::LastCompleted { max_age_ms } = join
        && !(*max_age_ms > 0 && *max_age_ms <= 7 * 86_400_000)
    {
        return Err(format!("research.{action}.join.max_age_ms:OUT_OF_RANGE"));
    }
    Ok(())
}

/// Common independent portfolio source/economic admission for both flat and
/// authored named historical plans. The caller separately checks graph shape.
pub(crate) fn validate_portfolio_inputs(
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    primary_weights: &PortfolioSignalWeights,
    secondary_weights: &PortfolioSignalWeights,
    rules: &PortfolioExecutionRules,
    costs: &ResearchCosts,
) -> Result<u64, String> {
    const SCOPE: &str = "research.portfolio_backtest";
    primary.validate("portfolio_backtest", "primary")?;
    secondary.validate("portfolio_backtest", "secondary")?;
    if primary.instrument == secondary.instrument || primary.artifact_id == secondary.artifact_id {
        return Err(format!("{SCOPE}.sources:DUPLICATE"));
    }
    let primary_quote = primary.instrument.rsplit_once('-').map(|(_, quote)| quote);
    let secondary_quote = secondary
        .instrument
        .rsplit_once('-')
        .map(|(_, quote)| quote);
    if primary_quote != secondary_quote {
        return Err(format!("{SCOPE}.sources:QUOTE_CURRENCY_MISMATCH"));
    }
    if primary.start_ms != secondary.start_ms
        || primary.end_ms != secondary.end_ms
        || primary.timeframe_ms != secondary.timeframe_ms
    {
        return Err(format!("{SCOPE}.sources:EXACT_GRID_REQUIRED"));
    }
    if primary.end_ms > i64::MAX as u64 {
        return Err(format!("{SCOPE}.sources:TIMESTAMP_OVERFLOW"));
    }
    let count = (primary.end_ms - primary.start_ms) / primary.timeframe_ms;
    // All admitted v1 jobs must fit a bounded full semantic Export replay.
    // This is intentionally narrower than the existing generic 1M-bar
    // Research budget; it changes no legacy action's admission.
    if !(10..=8_192).contains(&count) {
        return Err(format!("{SCOPE}.sources:RESOURCE_LIMIT"));
    }
    for (field, weights) in [
        ("primary_weights", primary_weights),
        ("secondary_weights", secondary_weights),
    ] {
        if weights.on_true_bps > 10_000 || weights.on_false_bps > 10_000 {
            return Err(format!("{SCOPE}.{field}:OUT_OF_RANGE"));
        }
    }
    let max_first = primary_weights
        .on_true_bps
        .max(primary_weights.on_false_bps);
    let max_second = secondary_weights
        .on_true_bps
        .max(secondary_weights.on_false_bps);
    if u32::from(max_first) + u32::from(max_second) > 10_000 {
        return Err(format!("{SCOPE}.weights:LEVERAGE_FORBIDDEN"));
    }
    for (field, value) in [
        ("primary_lot_size", rules.primary_lot_size.as_str()),
        ("secondary_lot_size", rules.secondary_lot_size.as_str()),
        ("min_notional_quote", rules.min_notional_quote.as_str()),
    ] {
        if !is_positive_decimal(value) {
            return Err(format!("{SCOPE}.rules.{field}:INVALID_DECIMAL"));
        }
    }
    if costs.funding_mode != FundingMode::ZeroAssumption {
        return Err(format!("{SCOPE}.costs.funding_mode:UNSUPPORTED"));
    }
    for (field, value) in [
        ("maker_fee_bps", costs.maker_fee_bps),
        ("taker_fee_bps", costs.taker_fee_bps),
        ("slippage_bps", costs.slippage_bps),
    ] {
        let max = if field == "slippage_bps" {
            9_999.0
        } else {
            10_000.0
        };
        if !value.is_finite() || !(0.0..=max).contains(&value) {
            return Err(format!("{SCOPE}.costs.{field}:OUT_OF_RANGE"));
        }
    }
    // The v1 model fills only market/taker orders at the next open.
    // Reject a priced-but-ignored maker input before SQL admission.
    if costs.maker_fee_bps != 0.0 {
        return Err(format!("{SCOPE}.costs.maker_fee_bps:MAKER_FEE_UNSUPPORTED"));
    }
    Ok(count)
}

impl ResearchRequest {
    pub fn validate_named_historical(&self) -> Result<(), String> {
        use crate::named_historical::validate_key;
        match self {
            Self::NamedGraphBacktest {
                idempotency_key,
                recipe,
            } => {
                validate_key(idempotency_key)?;
                recipe.validate_structure()
            }
            Self::NamedGraphGrid {
                idempotency_key,
                recipe,
            } => {
                validate_key(idempotency_key)?;
                recipe.validate_structure()
            }
            Self::NamedPortfolioBacktest {
                idempotency_key,
                recipe,
            } => {
                validate_key(idempotency_key)?;
                recipe.validate_structure()
            }
            _ => Err("INVALID_RESEARCH_REQUEST".into()),
        }
    }

    pub fn validate_dated_source(&self) -> Result<(), String> {
        let Self::DatedSource {
            idempotency_key,
            operation,
        } = self
        else {
            return Err("INVALID_DATED_SOURCE_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.dated_source.idempotency_key:INVALID".into());
        }
        let valid = match operation {
            DatedSourceOperation::Reference { instrument } => {
                crate::research_ipc::dated_instrument_family(instrument).is_some()
            }
            DatedSourceOperation::Delivery {
                reference_capture_artifact,
            } => valid_artifact(reference_capture_artifact),
            DatedSourceOperation::Dataset {
                reference_capture_artifact,
                delivery_capture_artifact,
                timeframe_ms,
                start_ms,
                end_ms,
            } => {
                valid_artifact(reference_capture_artifact)
                    && delivery_capture_artifact
                        .as_ref()
                        .is_none_or(|id| valid_artifact(id))
                    && matches!(
                        *timeframe_ms,
                        60_000
                            | 180_000
                            | 300_000
                            | 900_000
                            | 1_800_000
                            | 3_600_000
                            | 14_400_000
                            | 86_400_000
                    )
                    && *start_ms > 0
                    && *end_ms <= i64::MAX as u64
                    && start_ms < end_ms
                    && start_ms.is_multiple_of(*timeframe_ms)
                    && end_ms.is_multiple_of(*timeframe_ms)
                    && (1..=8_192).contains(&((end_ms - start_ms) / timeframe_ms))
            }
        };
        if !valid {
            return Err("research.dated_source.operation:INVALID".into());
        }
        Ok(())
    }

    pub fn validate_pin_dataset(&self) -> Result<(), String> {
        let Self::PinDataset {
            idempotency_key,
            instrument,
            timeframe_ms,
            start_ms,
            end_ms,
        } = self
        else {
            return Err("INVALID_PIN_DATASET_REQUEST".into());
        };
        const SCOPE: &str = "research.pin_dataset";
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(format!("{SCOPE}.idempotency_key:INVALID"));
        }
        let pair = instrument.strip_suffix("-SWAP").unwrap_or(instrument);
        let parts = pair.split('-').collect::<Vec<_>>();
        let token = |value: &str| {
            (1..=32).contains(&value.len())
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        };
        if !matches!(parts.as_slice(), [base, quote] if token(base) && token(quote) && base != quote)
        {
            return Err(format!("{SCOPE}.instrument:SPOT_OR_SWAP_REQUIRED"));
        }
        if !matches!(
            *timeframe_ms,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) {
            return Err(format!("{SCOPE}.timeframe_ms:UNSUPPORTED"));
        }
        if *start_ms == 0
            || *start_ms > i64::MAX as u64
            || *end_ms > i64::MAX as u64
            || *start_ms >= *end_ms
            || !start_ms.is_multiple_of(*timeframe_ms)
            || !end_ms.is_multiple_of(*timeframe_ms)
        {
            return Err(format!("{SCOPE}.range:INVALID_GRID"));
        }
        let count = (end_ms - start_ms) / timeframe_ms;
        if !(30..=8_192).contains(&count) {
            return Err(format!("{SCOPE}.range:RESOURCE_LIMIT"));
        }
        Ok(())
    }

    /// Only structural admission is possible without dereferencing `anchor`:
    /// Research proves its completed P1-C1 job/result identity, frozen last
    /// train winner, graph warmup and source economics before SQL enqueue.
    /// No target-period result may choose or alter the frozen candidate.
    pub fn validate_portfolio_anchor_transfer(&self) -> Result<(), String> {
        let Self::PortfolioAnchorTransfer {
            idempotency_key,
            anchor,
            targets,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        const SCOPE: &str = "research.portfolio_anchor_transfer";
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(format!("{SCOPE}.idempotency_key:INVALID"));
        }
        if !valid_job(&anchor.job_id)
            || !anchor
                .job_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_artifact(&anchor.result_id)
            || !anchor.result_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!("{SCOPE}.anchor:INVALID_REFERENCE"));
        }
        if !(2..=4).contains(&targets.len()) {
            return Err(format!("{SCOPE}.targets:INVALID_COUNT"));
        }
        let mut seen_artifacts = std::collections::BTreeSet::new();
        let mut previous: Option<&PortfolioTransferTarget> = None;
        for (index, target) in targets.iter().enumerate() {
            let name = format!("targets[{index}]");
            let primary = &target.primary;
            let secondary = &target.secondary;
            let primary_count =
                primary.validate("portfolio_anchor_transfer", &format!("{name}.primary"))?;
            let secondary_count =
                secondary.validate("portfolio_anchor_transfer", &format!("{name}.secondary"))?;
            if primary.instrument == secondary.instrument
                || primary.artifact_id == secondary.artifact_id
            {
                return Err(format!("{SCOPE}.{name}.sources:DUPLICATE"));
            }
            if primary.instrument.rsplit_once('-').map(|(_, quote)| quote)
                != secondary
                    .instrument
                    .rsplit_once('-')
                    .map(|(_, quote)| quote)
            {
                return Err(format!("{SCOPE}.{name}.sources:QUOTE_CURRENCY_MISMATCH"));
            }
            if primary.timeframe_ms != secondary.timeframe_ms
                || primary.start_ms != secondary.start_ms
                || primary.end_ms != secondary.end_ms
                || primary_count != secondary_count
            {
                return Err(format!("{SCOPE}.{name}.sources:EXACT_GRID_REQUIRED"));
            }
            if primary.end_ms > i64::MAX as u64 {
                return Err(format!("{SCOPE}.{name}.sources:TIMESTAMP_OVERFLOW"));
            }
            // Native graph warmup is checked with the *actual frozen graphs*
            // by Research. The wire can only insist on at least 30 raw bars.
            if !(30..=8_192).contains(&primary_count) {
                return Err(format!("{SCOPE}.{name}.sources:RESOURCE_LIMIT"));
            }
            if !seen_artifacts.insert(primary.artifact_id.as_str())
                || !seen_artifacts.insert(secondary.artifact_id.as_str())
            {
                return Err(format!("{SCOPE}.{name}.sources:DUPLICATE_ARTIFACT"));
            }
            if let Some(previous) = previous {
                if primary.instrument != previous.primary.instrument
                    || secondary.instrument != previous.secondary.instrument
                {
                    return Err(format!("{SCOPE}.{name}.sources:INSTRUMENTS_MISMATCH"));
                }
                if primary.timeframe_ms != previous.primary.timeframe_ms {
                    return Err(format!("{SCOPE}.{name}.sources:TIMEFRAME_MISMATCH"));
                }
                if primary.start_ms < previous.primary.end_ms {
                    return Err(format!("{SCOPE}.{name}.range:OUT_OF_ORDER_OR_OVERLAP"));
                }
            }
            previous = Some(target);
        }
        Ok(())
    }

    pub fn validate_graph_grid_anchor_transfer(&self) -> Result<(), String> {
        let Self::GraphGridAnchorTransfer {
            idempotency_key,
            anchor,
            targets,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        const SCOPE: &str = "research.graph_grid_anchor_transfer";
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(format!("{SCOPE}.idempotency_key:INVALID"));
        }
        if !(1..=8).contains(&targets.len()) {
            return Err(format!("{SCOPE}.targets:INVALID_COUNT"));
        }
        let mut jobs = std::collections::BTreeSet::new();
        let mut artifacts = std::collections::BTreeSet::new();
        for (name, source) in std::iter::once(("anchor".to_owned(), anchor)).chain(
            targets
                .iter()
                .enumerate()
                .map(|(index, target)| (format!("targets[{index}]"), target)),
        ) {
            if !valid_job(&source.job_id)
                || !source
                    .job_id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || !valid_artifact(&source.result_id)
                || !source.result_id[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(format!("{SCOPE}.{name}:INVALID_REFERENCE"));
            }
            if !jobs.insert(&source.job_id) || !artifacts.insert(&source.result_id) {
                return Err(format!("{SCOPE}.{name}:DUPLICATE"));
            }
        }
        Ok(())
    }

    pub fn validate_graph_grid_oos_multi_period_robustness(&self) -> Result<(), String> {
        let Self::GraphGridOosMultiPeriodRobustness {
            idempotency_key,
            sources,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(
                "research.graph_grid_oos_multi_period_robustness.idempotency_key:INVALID".into(),
            );
        }
        if !(2..=8).contains(&sources.len()) {
            return Err(
                "research.graph_grid_oos_multi_period_robustness.sources:INVALID_COUNT".into(),
            );
        }
        let mut jobs = std::collections::BTreeSet::new();
        let mut artifacts = std::collections::BTreeSet::new();
        for (index, source) in sources.iter().enumerate() {
            if !valid_job(&source.job_id)
                || !source
                    .job_id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || !valid_artifact(&source.result_id)
                || !source.result_id[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(format!(
                    "research.graph_grid_oos_multi_period_robustness.sources[{index}]:INVALID_REFERENCE"
                ));
            }
            if !jobs.insert(&source.job_id) || !artifacts.insert(&source.result_id) {
                return Err(
                    "research.graph_grid_oos_multi_period_robustness.sources:DUPLICATE".into(),
                );
            }
        }
        Ok(())
    }

    pub fn validate_graph_grid_oos_temporal_attribution(&self) -> Result<(), String> {
        let Self::GraphGridOosTemporalAttribution {
            idempotency_key,
            source,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(
                "research.graph_grid_oos_temporal_attribution.idempotency_key:INVALID".into(),
            );
        }
        if !valid_job(&source.job_id)
            || !source
                .job_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_artifact(&source.result_id)
            || !source.result_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(
                "research.graph_grid_oos_temporal_attribution.source:INVALID_REFERENCE".into(),
            );
        }
        Ok(())
    }

    pub fn validate_graph_grid_oos_cost_stress(&self) -> Result<(), String> {
        let Self::GraphGridOosCostStress {
            idempotency_key,
            source,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.graph_grid_oos_cost_stress.idempotency_key:INVALID".into());
        }
        if !valid_job(&source.job_id)
            || !source
                .job_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_artifact(&source.result_id)
            || !source.result_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("research.graph_grid_oos_cost_stress.source:INVALID_REFERENCE".into());
        }
        Ok(())
    }

    pub fn validate_graph_grid_proof(&self) -> Result<(), String> {
        let Self::GraphGridProof {
            idempotency_key,
            source,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err("research.graph_grid_proof.idempotency_key:INVALID".into());
        }
        if !valid_job(&source.job_id)
            || !source
                .job_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !source
                .result_id
                .strip_prefix("sha256:")
                .is_some_and(|digest| {
                    digest.len() == 64
                        && digest
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
        {
            return Err("research.graph_grid_proof.source:INVALID_REFERENCE".into());
        }
        Ok(())
    }

    pub fn validate_graph_grid_cost_stress(&self) -> Result<(), String> {
        let Self::GraphGridCostStress {
            idempotency_key,
            source,
            scenarios,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.graph_grid_cost_stress.idempotency_key:INVALID".into());
        }
        if !valid_job(&source.job_id)
            || !source
                .job_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || !valid_artifact(&source.result_id)
            || !source.result_id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("research.graph_grid_cost_stress.source:INVALID_REFERENCE".into());
        }
        if !(1..=4).contains(&scenarios.len()) {
            return Err("research.graph_grid_cost_stress.scenarios:INVALID_COUNT".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut deltas = std::collections::BTreeSet::new();
        for (index, scenario) in scenarios.iter().enumerate() {
            if !(1..=32).contains(&scenario.id.len())
                || !scenario
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            {
                return Err(format!(
                    "research.graph_grid_cost_stress.scenarios[{index}].id:INVALID"
                ));
            }
            if scenario.taker_fee_delta_bps > 1000
                || scenario.slippage_delta_bps > 1000
                || (scenario.taker_fee_delta_bps == 0 && scenario.slippage_delta_bps == 0)
            {
                return Err(format!(
                    "research.graph_grid_cost_stress.scenarios[{index}]:INVALID_DELTAS"
                ));
            }
            if !ids.insert(&scenario.id) {
                return Err("research.graph_grid_cost_stress.scenarios:DUPLICATE_ID".into());
            }
            if !deltas.insert((scenario.taker_fee_delta_bps, scenario.slippage_delta_bps)) {
                return Err("research.graph_grid_cost_stress.scenarios:DUPLICATE_DELTAS".into());
            }
        }
        Ok(())
    }

    pub fn validate_graph_grid(&self) -> Result<(), String> {
        let Self::GraphGrid {
            idempotency_key,
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            input,
            graph_signal,
            fragment,
            variants,
            costs,
            data_mode,
            seed,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !matches!(input, GraphBacktestInput::PinnedDataset { .. }) {
            return Err("research.graph_grid.input:PINNED_REQUIRED".into());
        }
        // Single admission owner for the shared graph, economic assumptions,
        // instrument and SHA-pinned grid. No duplicated preflight vocabulary.
        Self::GraphBacktest {
            idempotency_key: idempotency_key.clone(),
            instruments: instruments.clone(),
            timeframe_ms: *timeframe_ms,
            start_ms: *start_ms,
            end_ms: *end_ms,
            input: input.clone(),
            graph_signal: graph_signal.clone(),
            costs: costs.clone(),
            data_mode: *data_mode,
            seed: *seed,
        }
        .validate_graph_backtest()
        .map_err(|reason| reason.replacen("research.graph_backtest", "research.graph_grid", 1))?;
        if !(1..=MAX_GRAPH_GRID_VARIANTS).contains(&variants.len()) {
            return Err("research.graph_grid.variants:INVALID_COUNT".into());
        }
        if let Some(fragment) = fragment {
            fragment
                .validate_structure(graph_signal)
                .map_err(|reason| format!("research.graph_grid.fragment:{reason}"))?;
        }
        // Cheap total budget is checked before any source/artifact I/O. The
        // core compiler still validates each instantiated graph independently.
        let bars = (end_ms - start_ms) / timeframe_ms;
        let cells = bars
            .checked_mul(graph_signal.graph.steps.len() as u64)
            .and_then(|cells| cells.checked_mul(variants.len() as u64))
            .ok_or("research.graph_grid.variants:RESOURCE_LIMIT")?;
        if cells > 8_000_000 {
            return Err("research.graph_grid.variants:RESOURCE_LIMIT".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut canonical_graphs = std::collections::BTreeSet::new();
        for (index, variant) in variants.iter().enumerate() {
            if !ids.insert(variant.id.as_str()) {
                return Err("research.graph_grid.variants:DUPLICATE_ID".into());
            }
            let graph = variant
                .instantiate(graph_signal)
                .map_err(|reason| format!("research.graph_grid.variants[{index}]:{reason}"))?;
            let canonical = serde_json::to_vec(&graph)
                .map_err(|_| "research.graph_grid.variants:SERIALIZATION_FAILED")?;
            if !canonical_graphs.insert(canonical) {
                return Err("research.graph_grid.variants:DUPLICATE_GRAPH".into());
            }
        }
        Ok(())
    }

    pub fn validate_compare_results(&self) -> Result<(), String> {
        let Self::CompareResults { results } = self else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(2..=8).contains(&results.len()) {
            return Err("research.compare_results.results:INVALID_COUNT".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for (index, reference) in results.iter().enumerate() {
            if !valid_job(&reference.job_id) || !valid_artifact(&reference.result_id) {
                return Err(format!(
                    "research.compare_results.results[{index}]:INVALID_REFERENCE"
                ));
            }
            if !seen.insert((&reference.job_id, &reference.result_id)) {
                return Err("research.compare_results.results:DUPLICATE".into());
            }
        }
        Ok(())
    }

    pub fn validate_event_study(&self) -> Result<(), String> {
        let Self::EventStudy {
            idempotency_key,
            dataset,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.event_study.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err("research.event_study.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let (_, count) = dataset.validate_analytical("event_study", "dataset")?;
        if count > 10_000 || i64::try_from(dataset.end_ms).is_err() {
            return Err("research.event_study.dataset.range:RESOURCE_LIMIT".into());
        }
        if study.version != EVENT_STUDY_VERSION {
            return Err("research.event_study.study.version:UNSUPPORTED".into());
        }
        if !(1..=1000).contains(&study.horizon_bars) {
            return Err("research.event_study.study.horizon_bars:INVALID".into());
        }
        if study.graph.steps.is_empty()
            || study.graph.steps.len() > 32
            || study.graph.result_steps.len() != 1
        {
            return Err("research.event_study.study.graph:INVALID_SHAPE".into());
        }
        Ok(())
    }

    pub fn validate_multivariate_study(&self) -> Result<(), String> {
        let Self::MultivariateStudy {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.multivariate_study.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.multivariate_study.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate()
    }

    pub fn validate_linear_backtest(&self) -> Result<(), String> {
        let Self::LinearBacktest {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.linear_backtest.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.linear_backtest.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate().map(|_| ())
    }

    pub fn validate_dated_backtest(&self) -> Result<(), String> {
        let Self::DatedBacktest {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_DATED_BACKTEST_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.dated_backtest.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.dated_backtest.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate().map(|_| ())
    }

    pub fn validate_mixed_backtest(&self) -> Result<(), String> {
        let Self::MixedBacktest {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.mixed_backtest.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.mixed_backtest.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate().map(|_| ())
    }

    pub fn validate_basket_backtest(&self) -> Result<(), String> {
        let Self::BasketBacktest {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.basket_backtest.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.basket_backtest.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate().map(|_| ())
    }

    pub fn validate_hypothesis_study(&self) -> Result<(), String> {
        let Self::HypothesisStudy {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.hypothesis_study.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.hypothesis_study.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate()
    }

    pub fn validate_hypothesis_family(&self) -> Result<(), String> {
        let Self::HypothesisFamily {
            idempotency_key,
            study,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(8..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("research.hypothesis_family.idempotency_key:INVALID".into());
        }
        if *data_mode != ResearchDataMode::Counterfactual {
            return Err(
                "research.hypothesis_family.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED".into(),
            );
        }
        study.validate()
    }

    pub fn validate_joint_analysis(&self) -> Result<(), String> {
        let Self::JointAnalysis {
            idempotency_key,
            primary,
            secondary,
            join,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        validate_joint_ports(
            "joint_analysis",
            idempotency_key,
            primary,
            secondary,
            join,
            *data_mode,
        )
    }

    /// A native graph is compiled independently per pinned grid; the only
    /// cross-source operation permitted here is a typed Boolean/Event gate.
    /// Changing a missing target into `flat` or a price into a graph signal
    /// would silently manufacture a result and is rejected before the job.
    pub fn validate_joint_graph_study(&self) -> Result<(), String> {
        let Self::JointGraphStudy {
            idempotency_key,
            primary,
            secondary,
            join,
            primary_graph,
            secondary_graph,
            data_mode,
            ..
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        validate_joint_ports(
            "joint_graph_study",
            idempotency_key,
            primary,
            secondary,
            join,
            *data_mode,
        )?;
        // The existing native causal stream timestamps are i64 milliseconds.
        // Reject an unrepresentable grid before SHA I/O or a durable SQL job.
        for (role, port) in [("primary", primary), ("secondary", secondary)] {
            if port.end_ms > i64::MAX as u64 {
                return Err(format!(
                    "research.joint_graph_study.{role}.range:TIMESTAMP_OVERFLOW"
                ));
            }
        }
        let mut total_cells = 0_u64;
        for (role, graph, bars) in [
            (
                "primary_graph",
                primary_graph,
                (primary.end_ms - primary.start_ms) / primary.timeframe_ms,
            ),
            (
                "secondary_graph",
                secondary_graph,
                (secondary.end_ms - secondary.start_ms) / secondary.timeframe_ms,
            ),
        ] {
            graph
                .validate_structure()
                .map_err(|error| format!("research.joint_graph_study.{role}:{error}"))?;
            if graph.target_if_true != 1
                || graph.target_if_false != 0
                || graph.missing != MissingSignalPolicy::Hold
            {
                return Err(format!(
                    "research.joint_graph_study.{role}:BOOLEAN_PROJECTION_REQUIRED"
                ));
            }
            let cells = bars
                .checked_mul(graph.graph.steps.len() as u64)
                .ok_or("research.joint_graph_study:CELLS_OVERFLOW")?;
            total_cells = total_cells
                .checked_add(cells)
                .ok_or("research.joint_graph_study:CELLS_OVERFLOW")?;
            if total_cells > 8_000_000 {
                return Err("research.joint_graph_study:CELLS_LIMIT".into());
            }
        }
        Ok(())
    }

    /// P1-D1 joint-gated allocation is a single cash-backed SPOT ledger, not
    /// independent asset exposures. In particular, 100% primary on TRUE and
    /// 100% secondary on FALSE is allowed: non-leverage applies separately to
    /// each state, not across mutually exclusive outcomes.
    pub fn validate_joint_gate_portfolio_backtest(&self) -> Result<(), String> {
        let Self::JointGatePortfolioBacktest {
            idempotency_key,
            primary,
            secondary,
            primary_graph,
            secondary_graph,
            targets,
            rules,
            costs,
            data_mode,
            ..
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        const SCOPE: &str = "research.joint_gate_portfolio_backtest";
        validate_joint_ports(
            "joint_gate_portfolio_backtest",
            idempotency_key,
            primary,
            secondary,
            &JointJoinPolicy::ExactClosed,
            *data_mode,
        )?;
        if idempotency_key.len() < 8 {
            return Err(format!("{SCOPE}.idempotency_key:INVALID"));
        }
        if primary.instrument == secondary.instrument
            || primary.artifact_id == secondary.artifact_id
        {
            return Err(format!("{SCOPE}.sources:DUPLICATE"));
        }
        if primary.instrument.rsplit_once('-').map(|(_, quote)| quote)
            != secondary
                .instrument
                .rsplit_once('-')
                .map(|(_, quote)| quote)
        {
            return Err(format!("{SCOPE}.sources:QUOTE_CURRENCY_MISMATCH"));
        }
        if primary.start_ms != secondary.start_ms
            || primary.end_ms != secondary.end_ms
            || primary.timeframe_ms != secondary.timeframe_ms
        {
            return Err(format!("{SCOPE}.sources:EXACT_GRID_REQUIRED"));
        }
        if primary.end_ms > i64::MAX as u64 {
            return Err(format!("{SCOPE}.sources:TIMESTAMP_OVERFLOW"));
        }
        let count = (primary.end_ms - primary.start_ms) / primary.timeframe_ms;
        if !(30..=8_192).contains(&count) {
            return Err(format!("{SCOPE}.sources:RESOURCE_LIMIT"));
        }
        for (field, weights) in [("on_true", targets.on_true), ("on_false", targets.on_false)] {
            if weights.primary_bps > 10_000 || weights.secondary_bps > 10_000 {
                return Err(format!("{SCOPE}.targets.{field}:OUT_OF_RANGE"));
            }
            if u32::from(weights.primary_bps) + u32::from(weights.secondary_bps) > 10_000 {
                return Err(format!("{SCOPE}.targets.{field}:LEVERAGE_FORBIDDEN"));
            }
        }
        for (field, value) in [
            ("primary_lot_size", rules.primary_lot_size.as_str()),
            ("secondary_lot_size", rules.secondary_lot_size.as_str()),
            ("min_notional_quote", rules.min_notional_quote.as_str()),
        ] {
            if !is_positive_decimal(value) {
                return Err(format!("{SCOPE}.rules.{field}:INVALID_DECIMAL"));
            }
        }
        if costs.funding_mode != FundingMode::ZeroAssumption {
            return Err(format!("{SCOPE}.costs.funding_mode:UNSUPPORTED"));
        }
        for (field, value) in [
            ("maker_fee_bps", costs.maker_fee_bps),
            ("taker_fee_bps", costs.taker_fee_bps),
            ("slippage_bps", costs.slippage_bps),
        ] {
            let max = if field == "slippage_bps" {
                9_999.0
            } else {
                10_000.0
            };
            if !value.is_finite() || !(0.0..=max).contains(&value) {
                return Err(format!("{SCOPE}.costs.{field}:OUT_OF_RANGE"));
            }
        }
        if costs.maker_fee_bps != 0.0 {
            return Err(format!("{SCOPE}.costs.maker_fee_bps:MAKER_FEE_UNSUPPORTED"));
        }
        let mut total_cells = 0_u64;
        for (field, graph) in [
            ("primary_graph", primary_graph),
            ("secondary_graph", secondary_graph),
        ] {
            graph
                .validate_structure()
                .map_err(|reason| format!("{SCOPE}.{field}:{reason}"))?;
            if graph.target_if_true != 1
                || graph.target_if_false != 0
                || graph.missing != MissingSignalPolicy::Hold
            {
                return Err(format!("{SCOPE}.{field}:BOOLEAN_PROJECTION_REQUIRED"));
            }
            total_cells = total_cells
                .checked_add(
                    count
                        .checked_mul(graph.graph.steps.len() as u64)
                        .ok_or_else(|| format!("{SCOPE}:CELLS_OVERFLOW"))?,
                )
                .ok_or_else(|| format!("{SCOPE}:CELLS_OVERFLOW"))?;
        }
        if total_cells > 8_000_000 {
            return Err(format!("{SCOPE}:CELLS_LIMIT"));
        }
        Ok(())
    }

    /// Exact pre-admission constraints for the first two-asset ledger. The
    /// native compiler remains the sole owner of graph unit/causality checks;
    /// Research validates SHA-bound source bytes before computation.
    pub fn validate_portfolio_backtest(&self) -> Result<(), String> {
        let Self::PortfolioBacktest {
            idempotency_key,
            primary,
            secondary,
            primary_graph,
            secondary_graph,
            primary_weights,
            secondary_weights,
            rules,
            costs,
            data_mode,
            validation,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        const SCOPE: &str = "research.portfolio_backtest";
        validate_joint_ports(
            "portfolio_backtest",
            idempotency_key,
            primary,
            secondary,
            &JointJoinPolicy::ExactClosed,
            *data_mode,
        )?;
        if idempotency_key.len() < 8 {
            return Err(format!("{SCOPE}.idempotency_key:INVALID"));
        }
        let count = validate_portfolio_inputs(
            primary,
            secondary,
            primary_weights,
            secondary_weights,
            rules,
            costs,
        )?;
        let mut total_cells = 0u64;
        for (field, graph) in [
            ("primary_graph", primary_graph),
            ("secondary_graph", secondary_graph),
        ] {
            graph
                .validate_structure()
                .map_err(|reason| format!("{SCOPE}.{field}:{reason}"))?;
            if graph.target_if_true != 1
                || graph.target_if_false != 0
                || graph.missing != MissingSignalPolicy::Hold
            {
                return Err(format!("{SCOPE}.{field}:BOOLEAN_PROJECTION_REQUIRED"));
            }
            total_cells = total_cells
                .checked_add(
                    count
                        .checked_mul(graph.graph.steps.len() as u64)
                        .ok_or_else(|| format!("{SCOPE}:CELLS_OVERFLOW"))?,
                )
                .ok_or_else(|| format!("{SCOPE}:CELLS_OVERFLOW"))?;
        }
        if total_cells > 8_000_000 {
            return Err(format!("{SCOPE}:CELLS_LIMIT"));
        }

        if let Some(PortfolioValidationSpec::ExpandingWalkForward {
            train_fraction_bps,
            folds,
            candidates,
        }) = validation
        {
            // The opt-in validation always replays the same frozen winner
            // under fee +5, slippage +5 and both +10 bps. Refuse an impossible
            // stress assumption at admission, never mid-Export.
            if costs.taker_fee_bps + 10.0 > 10_000.0 || costs.slippage_bps + 10.0 >= 10_000.0 {
                return Err(format!("{SCOPE}.validation:STRESS_COST_LIMIT"));
            }
            if !(5_000..=9_000).contains(train_fraction_bps) {
                return Err(format!("{SCOPE}.validation:TRAIN_FRACTION_INVALID"));
            }
            if !(2..=4).contains(folds) {
                return Err(format!("{SCOPE}.validation:FOLDS_INVALID"));
            }
            if !(1..=7).contains(&candidates.len()) {
                return Err(format!("{SCOPE}.validation:CANDIDATES_LIMIT"));
            }
            let initial_train = count * u64::from(*train_fraction_bps) / 10_000;
            let remaining = count - initial_train;
            if initial_train < 60 || remaining < 30 * u64::from(*folds) {
                return Err(format!("{SCOPE}.validation:INSUFFICIENT_FOLD_GRID"));
            }
            // Conservative upper bound for candidate train replay, selected
            // OOS, baseline/stress windows and a mandatory full Export replay.
            // Admit only jobs that can be reproduced under one bounded lease.
            let work = count
                .checked_mul(u64::from(*folds))
                .and_then(|v| v.checked_mul((candidates.len() + 1) as u64))
                .and_then(|v| v.checked_mul(4))
                .ok_or_else(|| format!("{SCOPE}.validation:WORK_LIMIT"))?;
            if work > 1_000_000 {
                return Err(format!("{SCOPE}.validation:WORK_LIMIT"));
            }
            let mut names = std::collections::BTreeSet::new();
            let mut seen_weights = vec![(*primary_weights, *secondary_weights)];
            for candidate in candidates {
                if !(1..=32).contains(&candidate.id.len())
                    || candidate.id == "base"
                    || !candidate.id.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || byte == b'_'
                            || byte == b'-'
                    })
                    || !names.insert(candidate.id.as_str())
                {
                    return Err(format!("{SCOPE}.validation:CANDIDATE_ID_INVALID"));
                }
                let first = candidate
                    .primary_weights
                    .on_true_bps
                    .max(candidate.primary_weights.on_false_bps);
                let second = candidate
                    .secondary_weights
                    .on_true_bps
                    .max(candidate.secondary_weights.on_false_bps);
                if first > 10_000
                    || second > 10_000
                    || u32::from(first) + u32::from(second) > 10_000
                {
                    return Err(format!("{SCOPE}.validation:CANDIDATE_LEVERAGE_FORBIDDEN"));
                }
                let weights = (candidate.primary_weights, candidate.secondary_weights);
                if seen_weights.contains(&weights) {
                    return Err(format!("{SCOPE}.validation:CANDIDATE_DUPLICATE_WEIGHTS"));
                }
                seen_weights.push(weights);
            }
        }
        Ok(())
    }

    /// Two explicitly pinned native SPOT histories are compared only at
    /// identical bar closes. Comparing 5m and 1h returns, silently filling a
    /// missing candle or inferring a currency conversion is not permitted.
    pub fn validate_pair_residual_study(&self) -> Result<(), String> {
        let Self::PairResidualStudy {
            idempotency_key,
            primary,
            secondary,
            model,
            data_mode,
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        validate_joint_ports(
            "pair_residual_study",
            idempotency_key,
            primary,
            secondary,
            &JointJoinPolicy::ExactClosed,
            *data_mode,
        )?;
        if primary.timeframe_ms != secondary.timeframe_ms {
            return Err("research.pair_residual_study.timeframe_ms:MISMATCH".into());
        }
        for (role, port) in [("primary", primary), ("secondary", secondary)] {
            if port.end_ms > i64::MAX as u64 {
                return Err(format!(
                    "research.pair_residual_study.{role}.range:TIMESTAMP_OVERFLOW"
                ));
            }
        }
        // Port validation above establishes exactly two BASE-QUOTE symbols.
        // Matching the quote currency is necessary but never authorizes a
        // multi-leg ledger, cash conversion or subtraction of raw prices.
        if primary.instrument.split_once('-').map(|(_, quote)| quote)
            != secondary.instrument.split_once('-').map(|(_, quote)| quote)
        {
            return Err("research.pair_residual_study.quote_currency:MISMATCH".into());
        }
        model.validate().map_err(|reason| {
            let model_field = match model {
                PairResidualModel::FixedReturnBeta { .. } => "beta",
                PairResidualModel::TrainPrefixReturnOlsV1 { .. }
                | PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { .. }
                | PairResidualModel::LaggedReturnOlsV1 { .. } => "train_fraction_bps",
                PairResidualModel::ExpandingWalkForwardReturnOlsV1 { .. }
                    if reason == "INVALID_TRAIN_FRACTION_BPS" =>
                {
                    "train_fraction_bps"
                }
                PairResidualModel::ExpandingWalkForwardReturnOlsV1 { .. } => "folds",
                PairResidualModel::SensitivityWalkForwardV1 { .. } => match reason {
                    "INVALID_FRACTION_COUNT" => "fraction_count",
                    "INVALID_FOLDS_COUNT" => "folds_count",
                    "INVALID_FRACTION_STEP_BPS" => "fraction_step_bps",
                    "INVALID_TRAIN_FRACTION_BPS" => "fraction_start_bps",
                    "INVALID_FOLD_COUNT" => "folds_start",
                    _ => "grid",
                },
            };
            format!("research.pair_residual_study.model.{model_field}:{reason}")
        })?;
        let (configs, is_sensitivity, is_lagged) = match model {
            PairResidualModel::FixedReturnBeta { .. } => (Vec::new(), false, false),
            PairResidualModel::TrainPrefixReturnOlsV1 { train_fraction_bps }
            | PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps } => {
                (vec![(u64::from(*train_fraction_bps), None)], false, false)
            }
            PairResidualModel::LaggedReturnOlsV1 { train_fraction_bps } => {
                (vec![(u64::from(*train_fraction_bps), None)], false, true)
            }
            PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
                train_fraction_bps,
                folds,
            } => (
                vec![(u64::from(*train_fraction_bps), Some(*folds))],
                false,
                false,
            ),
            PairResidualModel::SensitivityWalkForwardV1 { .. } => (
                model
                    .sensitivity_configs()
                    .map_err(str::to_owned)?
                    .into_iter()
                    .map(|config| (u64::from(config.train_fraction_bps), Some(config.folds)))
                    .collect(),
                true,
                false,
            ),
        };
        if !configs.is_empty() {
            let mut sensitivity_fold_bar_work = 0u64;
            // A train prefix with <= 30 native bars can yield at most 29
            // adjacent return pairs, even with completely available sources.
            // Actual complete pairs are verified by Strategy Core after the
            // SHA-pinned sources pass admission; this cheap impossible-case
            // refusal runs before a durable SQL job is created.
            let native_bars = (primary.end_ms - primary.start_ms) / primary.timeframe_ms;
            for (fraction_bps, folds) in configs {
                let train_bars = native_bars
                    .checked_mul(fraction_bps)
                    .ok_or("research.pair_residual_study.model:RESOURCE_LIMIT")?
                    / 10_000;
                // The first eligible lagged target needs two earlier closes;
                // native training must contain at least 33 bars before a fit
                // is even possible, regardless of missing observations.
                let required_train_bars =
                    PairResidualModel::MIN_TRAIN_PAIRS + if is_lagged { 2 } else { 0 };
                if train_bars <= required_train_bars {
                    let field = if is_sensitivity {
                        "grid"
                    } else {
                        "train_fraction_bps"
                    };
                    return Err(format!(
                        "research.pair_residual_study.model.{field}:INSUFFICIENT_TRAIN_GRID"
                    ));
                }
                let holdout_bars = native_bars - train_bars;
                if is_lagged && holdout_bars < 30 {
                    return Err(
                        "research.pair_residual_study.model.train_fraction_bps:INSUFFICIENT_HOLDOUT_GRID"
                            .into(),
                    );
                }
                if let Some(folds) = folds {
                    // Partition on the original native source grid, before
                    // source availability can be observed. This rejection
                    // precedes creation of any SQL job or venue contact.
                    if holdout_bars
                        < PairResidualModel::MIN_WALK_FORWARD_HOLDOUT_BARS * u64::from(folds)
                    {
                        let field = if is_sensitivity { "grid" } else { "folds" };
                        return Err(format!(
                            "research.pair_residual_study.model.{field}:INSUFFICIENT_HOLDOUT_FOLD_GRID"
                        ));
                    }
                    if is_sensitivity {
                        let fold_work = native_bars
                            .checked_mul(u64::from(folds))
                            .ok_or("research.pair_residual_study.model.grid:RESOURCE_LIMIT")?;
                        sensitivity_fold_bar_work = sensitivity_fold_bar_work
                            .checked_add(fold_work)
                            .ok_or("research.pair_residual_study.model.grid:RESOURCE_LIMIT")?;
                        if sensitivity_fold_bar_work
                            > PairResidualModel::MAX_TOTAL_FOLD_BAR_EVALUATIONS
                        {
                            return Err(
                                "research.pair_residual_study.model.grid:SENSITIVITY_WORK_LIMIT"
                                    .into(),
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Field-specific admission for a graph experiment. This is the single
    /// structural source of truth for both `valid()` and the Research owner;
    /// the causal Rust compiler separately checks units, references and work.
    pub fn validate_graph_backtest(&self) -> Result<(), String> {
        let Self::GraphBacktest {
            idempotency_key,
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            input,
            graph_signal,
            costs,
            data_mode,
            ..
        } = self
        else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        if !(1..=128).contains(&idempotency_key.len()) {
            return Err("research.graph_backtest.idempotency_key:INVALID_LENGTH".into());
        }
        if !(1..=8).contains(&instruments.len()) {
            return Err("research.graph_backtest.instruments:INVALID_COUNT".into());
        }
        for (index, instrument) in instruments.iter().enumerate() {
            if !(1..=64).contains(&instrument.len()) {
                return Err(format!(
                    "research.graph_backtest.instruments[{index}]:INVALID_LENGTH"
                ));
            }
        }
        if instruments
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != instruments.len()
        {
            return Err("research.graph_backtest.instruments:DUPLICATE".into());
        }
        if !matches!(
            *timeframe_ms,
            60000 | 180000 | 300000 | 900000 | 1800000 | 3600000 | 14400000 | 86400000
        ) {
            return Err("research.graph_backtest.timeframe_ms:UNSUPPORTED".into());
        }
        if end_ms <= start_ms {
            return Err("research.graph_backtest.range:INVALID".into());
        }
        let bars = (end_ms - start_ms) / timeframe_ms;
        if bars > 1_000_000 || bars.saturating_mul(instruments.len() as u64) > 1_000_000 {
            return Err("research.graph_backtest.range:RESOURCE_LIMIT".into());
        }
        if let GraphBacktestInput::PinnedDataset { artifact_id } = input {
            let hex = artifact_id
                .strip_prefix("sha256:")
                .ok_or("research.graph_backtest.input.artifact_id:INVALID_SHA256")?;
            if hex.len() != 64
                || !hex
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                return Err("research.graph_backtest.input.artifact_id:INVALID_SHA256".into());
            }
            if instruments.len() != 1 {
                return Err("research.graph_backtest.input:MULTI_INSTRUMENT_UNSUPPORTED".into());
            }
            if *data_mode != ResearchDataMode::Counterfactual {
                return Err(
                    "research.graph_backtest.input:HISTORICAL_DATA_MODE_UNSUPPORTED".into(),
                );
            }
            if costs.funding_mode != FundingMode::ZeroAssumption {
                return Err("research.graph_backtest.input:OBSERVED_FUNDING_UNSUPPORTED".into());
            }
        }
        for (field, value) in [
            ("maker_fee_bps", costs.maker_fee_bps),
            ("taker_fee_bps", costs.taker_fee_bps),
            ("slippage_bps", costs.slippage_bps),
        ] {
            if !value.is_finite() || !(0.0..=10000.0).contains(&value) {
                return Err(format!(
                    "research.graph_backtest.costs.{field}:OUT_OF_RANGE"
                ));
            }
        }
        graph_signal.validate_structure()
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Capabilities { .. } => true,
            Self::Retention { operation } => match operation {
                ResearchRetentionOperation::Inspect { job_id }
                | ResearchRetentionOperation::Pin { job_id }
                | ResearchRetentionOperation::Unpin { job_id } => valid_retention_job(job_id),
                ResearchRetentionOperation::Collect { limit, .. } => (1..=128).contains(limit),
            },
            Self::PinDataset { .. } => self.validate_pin_dataset().is_ok(),
            Self::DatedSource { .. } => self.validate_dated_source().is_ok(),
            Self::Economics { cases, .. } => {
                !cases.is_empty()
                    && cases.len() <= 8
                    && cases.iter().all(|case| {
                        !case.instrument.is_empty()
                            && case.instrument.len() <= 64
                            && [
                                case.quantity.as_str(),
                                case.entry_price.as_str(),
                                case.exit_price.as_str(),
                                case.fees.amount.as_str(),
                                case.funding.amount.as_str(),
                            ]
                            .iter()
                            .all(|s| !s.is_empty() && s.len() <= 36)
                            && [case.fees.currency.as_str(), case.funding.currency.as_str()]
                                .iter()
                                .all(|s| !s.is_empty() && s.len() <= 16)
                            && [
                                case.contract_type.as_deref(),
                                case.contract_value.as_deref(),
                                case.contract_value_currency.as_deref(),
                                case.settle_currency.as_deref(),
                            ]
                            .iter()
                            .all(|v| v.is_none_or(|s| !s.is_empty() && s.len() <= 36))
                    })
            }
            Self::Benchmark { idempotency_key } => {
                (8..=128).contains(&idempotency_key.len())
                    && idempotency_key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            }
            Self::Validate {
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                strategy_id,
                parameters,
                costs,
                data_mode,
                ..
            } => Self::Backtest {
                idempotency_key: "validation_only".into(),
                instruments: instruments.clone(),
                timeframe_ms: *timeframe_ms,
                start_ms: *start_ms,
                end_ms: *end_ms,
                strategy_id: strategy_id.clone(),
                parameters: *parameters,
                costs: costs.clone(),
                data_mode: *data_mode,
                seed: 0,
            }
            .valid(),
            Self::Backtest {
                idempotency_key,
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                strategy_id,
                parameters,
                costs,
                ..
            } => {
                !idempotency_key.is_empty()
                    && idempotency_key.len() <= 128
                    && !instruments.is_empty()
                    && instruments.len() <= 8
                    && instruments.iter().all(|s| !s.is_empty() && s.len() <= 64)
                    && instruments
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == instruments.len()
                    && valid_range(*timeframe_ms, *start_ms, *end_ms)
                    && ((end_ms - start_ms) / timeframe_ms).saturating_mul(instruments.len() as u64)
                        <= 1_000_000
                    && matches!(
                        strategy_id.as_str(),
                        "ema_cross_v1"
                            | "ema_momentum_confirm_v1"
                            | crate::strategy_contract::BREAKOUT_STRATEGY_ID
                            | "no_trade"
                            | "close_momentum"
                            | "two_bar_momentum"
                    )
                    && parameters.warmup_for(strategy_id).is_ok()
                    && costs.valid()
            }
            Self::NamedGraphBacktest { .. }
            | Self::NamedGraphGrid { .. }
            | Self::NamedPortfolioBacktest { .. } => self.validate_named_historical().is_ok(),
            Self::GraphBacktest { .. } => self.validate_graph_backtest().is_ok(),
            Self::GraphGrid { .. } => self.validate_graph_grid().is_ok(),
            Self::GraphGridProof { .. } => self.validate_graph_grid_proof().is_ok(),
            Self::GraphGridCostStress { .. } => self.validate_graph_grid_cost_stress().is_ok(),
            Self::GraphGridOosCostStress { .. } => {
                self.validate_graph_grid_oos_cost_stress().is_ok()
            }
            Self::GraphGridOosTemporalAttribution { .. } => {
                self.validate_graph_grid_oos_temporal_attribution().is_ok()
            }
            Self::GraphGridOosMultiPeriodRobustness { .. } => self
                .validate_graph_grid_oos_multi_period_robustness()
                .is_ok(),
            Self::GraphGridAnchorTransfer { .. } => {
                self.validate_graph_grid_anchor_transfer().is_ok()
            }
            Self::CompareResults { .. } => self.validate_compare_results().is_ok(),
            Self::EventStudy { .. } => self.validate_event_study().is_ok(),
            Self::MultivariateStudy { .. } => self.validate_multivariate_study().is_ok(),
            Self::HypothesisStudy { .. } => self.validate_hypothesis_study().is_ok(),
            Self::HypothesisFamily { .. } => self.validate_hypothesis_family().is_ok(),
            Self::LinearBacktest { .. } => self.validate_linear_backtest().is_ok(),
            Self::MixedBacktest { .. } => self.validate_mixed_backtest().is_ok(),
            Self::DatedBacktest { .. } => self.validate_dated_backtest().is_ok(),
            Self::BasketBacktest { .. } => self.validate_basket_backtest().is_ok(),
            Self::JointAnalysis { .. } => self.validate_joint_analysis().is_ok(),
            Self::JointGraphStudy { .. } => self.validate_joint_graph_study().is_ok(),
            Self::JointGatePortfolioBacktest { .. } => {
                self.validate_joint_gate_portfolio_backtest().is_ok()
            }
            Self::PortfolioBacktest { .. } => self.validate_portfolio_backtest().is_ok(),
            Self::PortfolioAnchorTransfer { .. } => {
                self.validate_portfolio_anchor_transfer().is_ok()
            }
            Self::PairResidualStudy { .. } => self.validate_pair_residual_study().is_ok(),
            Self::Grid {
                idempotency_key,
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                strategy_id,
                variants,
                costs,
                ..
            } => {
                !idempotency_key.is_empty()
                    && idempotency_key.len() <= 128
                    && !instruments.is_empty()
                    && instruments.len() <= 8
                    && instruments.iter().all(|s| !s.is_empty() && s.len() <= 64)
                    && instruments
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == instruments.len()
                    && valid_range(*timeframe_ms, *start_ms, *end_ms)
                    && ((end_ms - start_ms) / timeframe_ms).saturating_mul(instruments.len() as u64)
                        <= 1_000_000
                    && matches!(
                        strategy_id.as_str(),
                        "ema_cross_v1"
                            | "ema_momentum_confirm_v1"
                            | crate::strategy_contract::BREAKOUT_STRATEGY_ID
                            | "no_trade"
                            | "close_momentum"
                            | "two_bar_momentum"
                    )
                    && !variants.is_empty()
                    && variants.len() <= 64
                    && variants.iter().all(|p| p.warmup_for(strategy_id).is_ok())
                    && costs.valid()
            }
            Self::RecordDecision {
                job_id,
                result_id,
                expected_decision_id,
                selection_artifact,
                name,
                hypothesis,
                reason,
                ..
            } => {
                valid_job(job_id)
                    && valid_artifact(result_id)
                    && expected_decision_id.as_deref().is_none_or(valid_artifact)
                    && selection_artifact.as_deref().is_none_or(valid_artifact)
                    && valid_annotation(name, 128)
                    && valid_annotation(hypothesis, 4096)
                    && valid_annotation(reason, 2048)
                    && serde_json::to_vec(&(name, hypothesis, reason))
                        .is_ok_and(|bytes| bytes.len() <= 6144)
            }
            Self::Decision {
                job_id,
                decision_id,
            } => valid_job(job_id) && decision_id.as_deref().is_none_or(valid_artifact),
            Self::Status { job_id } => valid_job(job_id),
            Self::List { limit, cursor } => {
                (1..=50).contains(limit)
                    && cursor.as_deref().is_none_or(|id| {
                        id.len() == 64
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    })
            }
            Self::Cancel {
                job_id,
                idempotency_key,
            } => valid_job(job_id) && !idempotency_key.is_empty() && idempotency_key.len() <= 128,
            Self::Result { job_id, limit, .. } => valid_job(job_id) && *limit > 0 && *limit <= 50,
        }
    }
}
fn valid_artifact(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(valid_job)
}
fn valid_retention_job(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn valid_annotation(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}
fn valid_job(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod retention_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn operation(kind: &str) -> Value {
        json!({"action":"retention","operation":{
            "type":kind,"job_id":"a".repeat(64)
        }})
    }

    #[test]
    fn p1e1_retention_wire_is_typed_strict_and_readable() {
        for kind in ["inspect", "pin", "unpin"] {
            let json = operation(kind);
            let parsed: ResearchRequest = serde_json::from_value(json.clone()).unwrap();
            assert!(parsed.valid(), "{kind}");
            assert_eq!(serde_json::to_value(parsed).unwrap(), json);
        }
        let no_extra = operation("inspect");
        for (pointer, invalid) in [
            ("/operation/type", json!("delete")),
            ("/operation/job_id", json!(42)),
            ("/action", json!("cleanup")),
        ] {
            let mut wire = no_extra.clone();
            *wire.pointer_mut(pointer).unwrap() = invalid;
            assert!(
                serde_json::from_value::<ResearchRequest>(wire).is_err(),
                "{pointer}"
            );
        }
        let mut unknown_root = operation("pin");
        unknown_root["source_path"] = json!("../engine.sqlite");
        assert!(serde_json::from_value::<ResearchRequest>(unknown_root).is_err());
        let mut unknown_nested = operation("pin");
        unknown_nested["operation"]["artifact_id"] = json!("sha256:deadbeef");
        assert!(serde_json::from_value::<ResearchRequest>(unknown_nested).is_err());
        for bad_id in [
            "".to_string(),
            "a".repeat(63),
            "A".repeat(64),
            "g".repeat(64),
            format!("sha256:{}", "a".repeat(64)),
        ] {
            let mut wire = operation("unpin");
            wire["operation"]["job_id"] = json!(bad_id);
            assert!(
                !serde_json::from_value::<ResearchRequest>(wire)
                    .unwrap()
                    .valid()
            );
        }
    }

    #[test]
    fn p1e1_collect_defaults_to_dry_run_and_rejects_unbounded_or_unknown_controls() {
        let request = json!({"action":"retention","operation":{"type":"collect","limit":128}});
        let parsed: ResearchRequest = serde_json::from_value(request).unwrap();
        assert_eq!(
            parsed,
            ResearchRequest::Retention {
                operation: ResearchRetentionOperation::Collect {
                    dry_run: true,
                    limit: 128,
                },
            }
        );
        assert!(parsed.valid());
        for limit in [0, 129, 65535] {
            let wire = json!({"action":"retention","operation":{
                "type":"collect","dry_run":false,"limit":limit
            }});
            assert!(
                !serde_json::from_value::<ResearchRequest>(wire)
                    .unwrap()
                    .valid()
            );
        }
        for extra in [
            "path",
            "before_ms",
            "artifact_id",
            "force",
            "include_engine",
        ] {
            let mut wire = json!({"action":"retention","operation":{
                "type":"collect","dry_run":true,"limit":1
            }});
            wire["operation"][extra] = json!("forbidden");
            assert!(
                serde_json::from_value::<ResearchRequest>(wire).is_err(),
                "{extra}"
            );
        }
        let mut wrong_type = json!({"action":"retention","operation":{
            "type":"collect","dry_run":true,"limit":1
        }});
        wrong_type["operation"]["dry_run"] = json!("false");
        assert!(serde_json::from_value::<ResearchRequest>(wrong_type).is_err());
        let capabilities = serde_json::from_value::<ResearchRequest>(
            json!({"action":"capabilities","section":"retention"}),
        )
        .unwrap();
        assert!(capabilities.valid());
    }
}

#[cfg(test)]
mod joint_analysis_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn valid_request() -> Value {
        json!({
            "action": "joint_analysis",
            "idempotency_key": "btc-eth-spot-correlation-v1",
            "primary": {
                "instrument": "ETH-USDT",
                "timeframe_ms": 300_000,
                "start_ms": 0,
                "end_ms": 21_600_000,
                "artifact_id": format!("sha256:{}", "a".repeat(64))
            },
            "secondary": {
                "instrument": "BTC-USDT",
                "timeframe_ms": 3_600_000,
                "start_ms": 0,
                "end_ms": 21_600_000,
                "artifact_id": format!("sha256:{}", "b".repeat(64))
            },
            "join": {"kind": "last_completed", "max_age_ms": 3_600_000},
            "data_mode": "counterfactual"
        })
    }

    fn invalid_reason(request: Value) -> String {
        let parsed: ResearchRequest = serde_json::from_value(request).unwrap();
        assert!(!parsed.valid());
        parsed.validate_joint_analysis().unwrap_err()
    }

    #[test]
    fn joint_analysis_is_a_strict_round_trippable_read_only_contract() {
        let request = valid_request();
        let parsed: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(parsed).unwrap(), request);
        assert_eq!(JOINT_ANALYSIS_VERSION, "okx.research.joint-series/v1");

        let mut exact = request;
        exact["join"] = json!({"kind":"exact_closed"});
        let parsed: ResearchRequest = serde_json::from_value(exact.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(parsed).unwrap(), exact);
    }

    #[test]
    fn joint_analysis_rejects_unrecognized_or_privileged_fields() {
        for (pointer, value) in [
            ("/account_id", json!("private")),
            ("/primary/fee", json!("0")),
            ("/secondary/contract_multiplier", json!("1")),
            ("/join/forward_fill", json!(true)),
        ] {
            let mut request = valid_request();
            if pointer == "/account_id" {
                request["account_id"] = value;
            } else {
                let parent = pointer.rsplit_once('/').unwrap().0;
                let key = pointer.rsplit_once('/').unwrap().1;
                request.pointer_mut(parent).unwrap()[key] = value;
            }
            assert!(
                serde_json::from_value::<ResearchRequest>(request).is_err(),
                "{pointer}"
            );
        }
        for (pointer, value) in [
            ("/join/kind", json!("unsafe_asof")),
            ("/data_mode", json!("live")),
        ] {
            let mut request = valid_request();
            *request.pointer_mut(pointer).unwrap() = value;
            assert!(serde_json::from_value::<ResearchRequest>(request).is_err());
        }
    }

    #[test]
    fn joint_analysis_rejects_unverified_time_units_and_artifact_id() {
        let mut invalid = valid_request();
        invalid["data_mode"] = json!("historical_observed");
        assert_eq!(
            invalid_reason(invalid),
            "research.joint_analysis.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED"
        );
        for (pointer, value, expected) in [
            (
                "/primary/instrument",
                json!("ETH-USDT-SWAP"),
                "research.joint_analysis.primary.instrument:INVALID_SPOT_INSTRUMENT",
            ),
            (
                "/primary/instrument",
                json!("eth-usdt"),
                "research.joint_analysis.primary.instrument:INVALID_SPOT_INSTRUMENT",
            ),
            (
                "/secondary/artifact_id",
                json!(format!("sha256:{}", "A".repeat(64))),
                "research.joint_analysis.secondary.artifact_id:INVALID_SHA256",
            ),
            (
                "/primary/timeframe_ms",
                json!(1),
                "research.joint_analysis.primary.timeframe_ms:UNSUPPORTED",
            ),
            (
                "/primary/end_ms",
                json!(21_600_001),
                "research.joint_analysis.primary.range:NOT_ALIGNED_OR_EMPTY",
            ),
            (
                "/join/max_age_ms",
                json!(0),
                "research.joint_analysis.join.max_age_ms:OUT_OF_RANGE",
            ),
            (
                "/join/max_age_ms",
                json!(604_800_001),
                "research.joint_analysis.join.max_age_ms:OUT_OF_RANGE",
            ),
        ] {
            let mut request = valid_request();
            *request.pointer_mut(pointer).unwrap() = value;
            assert_eq!(invalid_reason(request), expected, "{pointer}");
        }
        let mut giant = valid_request();
        giant["primary"]["end_ms"] = json!(500_001_u64 * 60_000);
        giant["primary"]["timeframe_ms"] = json!(60_000);
        giant["secondary"]["end_ms"] = json!(500_000_u64 * 60_000);
        giant["secondary"]["timeframe_ms"] = json!(60_000);
        assert_eq!(
            invalid_reason(giant),
            "research.joint_analysis.range:RESOURCE_LIMIT"
        );
    }
}

#[cfg(test)]
mod joint_graph_study_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn native_graph() -> Value {
        json!({
            "version": "okx.graph-signal/v1",
            "graph": {
                "version": "okx.market.composition/v1",
                "steps": [{"id":"positive","op":"greater_than","input":"close","threshold":0.0}],
                "result_steps": ["positive"]
            },
            "signal_step": "positive",
            "target_if_true": 1,
            "target_if_false": 0,
            "missing": "hold"
        })
    }

    fn request() -> Value {
        json!({
            "action":"joint_graph_study",
            "idempotency_key":"btc-regime-eth-trigger-v1",
            "primary":{
                "instrument":"ETH-USDT", "timeframe_ms":300_000,
                "start_ms":0, "end_ms":21_600_000,
                "artifact_id":format!("sha256:{}", "a".repeat(64))
            },
            "secondary":{
                "instrument":"BTC-USDT", "timeframe_ms":3_600_000,
                "start_ms":0, "end_ms":21_600_000,
                "artifact_id":format!("sha256:{}", "b".repeat(64))
            },
            "join":{"kind":"last_completed", "max_age_ms":3_600_000},
            "primary_graph":native_graph(),
            "secondary_graph":native_graph(),
            "gate":"and",
            "data_mode":"counterfactual"
        })
    }

    fn invalid_reason(request: Value) -> String {
        let parsed: ResearchRequest = serde_json::from_value(request).unwrap();
        assert!(!parsed.valid());
        parsed.validate_joint_graph_study().unwrap_err()
    }

    #[test]
    fn native_graphs_are_strict_causal_and_round_trip_with_explicit_gate() {
        assert_eq!(
            JOINT_GRAPH_STUDY_VERSION,
            "okx.research.joint-graph-study/v1"
        );
        let basic = request();
        let parsed: ResearchRequest = serde_json::from_value(basic.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(parsed).unwrap(), basic);

        let mut alternative = request();
        alternative["gate"] = json!("or");
        alternative["join"] = json!({"kind":"exact_closed"});
        let parsed: ResearchRequest = serde_json::from_value(alternative.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(parsed).unwrap(), alternative);
    }

    #[test]
    fn native_graph_study_never_accepts_unknown_trade_or_cross_asset_fields() {
        for pointer in [
            "/account_id",
            "/primary/costs",
            "/secondary/fx_quote",
            "/primary_graph/graph/steps/0/instrument",
            "/secondary_graph/graph/steps/0/timeframe_ms",
            "/join/forward_fill",
        ] {
            let mut malformed = request();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            let target = if parent.is_empty() {
                &mut malformed
            } else {
                malformed.pointer_mut(parent).unwrap()
            };
            target[key] = json!(true);
            assert!(
                serde_json::from_value::<ResearchRequest>(malformed).is_err(),
                "{pointer}"
            );
        }
        for (pointer, value) in [
            ("/gate", json!("add_prices")),
            ("/data_mode", json!("live")),
        ] {
            let mut malformed = request();
            *malformed.pointer_mut(pointer).unwrap() = value;
            assert!(
                serde_json::from_value::<ResearchRequest>(malformed).is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn unknown_graph_signal_is_not_converted_into_a_false_or_a_position() {
        for (pointer, value, expected) in [
            (
                "/primary_graph/missing",
                json!("flat"),
                "research.joint_graph_study.primary_graph:BOOLEAN_PROJECTION_REQUIRED",
            ),
            (
                "/secondary_graph/target_if_true",
                json!(-1),
                "research.joint_graph_study.secondary_graph:BOOLEAN_PROJECTION_REQUIRED",
            ),
            (
                "/secondary_graph/target_if_false",
                json!(-1),
                "research.joint_graph_study.secondary_graph:BOOLEAN_PROJECTION_REQUIRED",
            ),
            (
                "/secondary/instrument",
                json!("BTC-USDT-SWAP"),
                "research.joint_graph_study.secondary.instrument:INVALID_SPOT_INSTRUMENT",
            ),
            (
                "/join/max_age_ms",
                json!(0),
                "research.joint_graph_study.join.max_age_ms:OUT_OF_RANGE",
            ),
            (
                "/primary_graph/graph/steps/0/op",
                json!("forward_return_label"),
                "research.joint_graph_study.primary_graph:graph_signal.graph.steps[0].op:FORWARD_LABEL_FORBIDDEN",
            ),
        ] {
            let mut malformed = request();
            *malformed.pointer_mut(pointer).unwrap() = value;
            assert_eq!(invalid_reason(malformed), expected, "{pointer}");
        }
        let mut historical = request();
        historical["data_mode"] = json!("historical_observed");
        assert_eq!(
            invalid_reason(historical),
            "research.joint_graph_study.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED"
        );
        for role in ["primary", "secondary"] {
            let mut overflow = request();
            let timeframe = overflow[role]["timeframe_ms"].as_u64().unwrap();
            let first_unrepresentable = (i64::MAX as u64 / timeframe + 1) * timeframe;
            overflow[role]["start_ms"] = json!(first_unrepresentable - timeframe);
            overflow[role]["end_ms"] = json!(first_unrepresentable);
            assert_eq!(
                invalid_reason(overflow),
                format!("research.joint_graph_study.{role}.range:TIMESTAMP_OVERFLOW")
            );
        }
    }

    #[test]
    fn both_native_graphs_share_one_bounded_work_budget() {
        let mut oversized = request();
        for port in ["primary", "secondary"] {
            oversized[port]["timeframe_ms"] = json!(60_000);
            oversized[port]["end_ms"] = json!(250_000_u64 * 60_000);
        }
        for role in ["primary_graph", "secondary_graph"] {
            oversized[role]["graph"]["steps"] = json!(
                (0..32)
                    .map(|index| json!({
                        "id": format!("step{index}"),
                        "op":"greater_than", "input":"close", "threshold":0.0,
                    }))
                    .collect::<Vec<_>>()
            );
            oversized[role]["graph"]["result_steps"] = json!(["step0"]);
            oversized[role]["signal_step"] = json!("step0");
        }
        assert_eq!(
            invalid_reason(oversized),
            "research.joint_graph_study:CELLS_LIMIT"
        );
    }
}

#[cfg(test)]
mod pair_residual_study_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn request() -> Value {
        json!({
            "action":"pair_residual_study",
            "idempotency_key":"pair-return-residual-v1",
            "primary":{
                "instrument":"ETH-USDT", "timeframe_ms":300_000,
                "start_ms":0, "end_ms":21_600_000,
                "artifact_id":format!("sha256:{}", "a".repeat(64))
            },
            "secondary":{
                "instrument":"BTC-USDT", "timeframe_ms":300_000,
                "start_ms":300_000, "end_ms":21_900_000,
                "artifact_id":format!("sha256:{}", "b".repeat(64))
            },
            "model":{"kind":"fixed_return_beta", "beta":1.5},
            "data_mode":"counterfactual"
        })
    }

    fn invalid_reason(value: Value) -> String {
        let request: ResearchRequest = serde_json::from_value(value).unwrap();
        assert!(!request.valid());
        request.validate_pair_residual_study().unwrap_err()
    }

    #[test]
    fn pair_returns_have_an_explicit_dimensionless_hypothesis_and_strict_roundtrip() {
        assert_eq!(
            PAIR_RESIDUAL_STUDY_VERSION,
            "okx.research.pair-residual-study/v1"
        );
        let payload = request();
        let typed: ResearchRequest = serde_json::from_value(payload.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), payload);
        for beta in [0.0, 1.0, -999.0, 1_000.0] {
            let mut payload = request();
            payload["model"]["beta"] = json!(beta);
            assert!(
                serde_json::from_value::<ResearchRequest>(payload)
                    .unwrap()
                    .valid()
            );
        }
    }

    #[test]
    fn train_prefix_ols_v1_is_versioned_bounded_and_roundtrips_without_changing_fixed_beta() {
        for fraction in [5_000_u16, 7_000, 9_000] {
            let mut payload = request();
            payload["model"] = json!({
                "kind":"train_prefix_return_ols_v1",
                "train_fraction_bps":fraction,
            });
            let typed: ResearchRequest = serde_json::from_value(payload.clone()).unwrap();
            assert!(typed.valid(), "fraction={fraction}");
            assert_eq!(serde_json::to_value(typed).unwrap(), payload);
        }
        for bad_fraction in [0_u16, 4_999, 9_001, u16::MAX] {
            let mut payload = request();
            payload["model"] = json!({
                "kind":"train_prefix_return_ols_v1",
                "train_fraction_bps":bad_fraction,
            });
            assert_eq!(
                invalid_reason(payload),
                "research.pair_residual_study.model.train_fraction_bps:INVALID_TRAIN_FRACTION_BPS"
            );
        }
        for invalid in [
            json!({"kind":"train_prefix_return_ols_v1"}),
            json!({"kind":"train_prefix_return_ols_v1","train_fraction_bps":"7000"}),
            json!({"kind":"train_prefix_return_ols_v1","train_fraction_bps":7000.5}),
            json!({"kind":"train_prefix_return_ols_v1","train_fraction_bps":7000,"beta":1}),
        ] {
            let mut payload = request();
            payload["model"] = invalid;
            assert!(serde_json::from_value::<ResearchRequest>(payload).is_err());
        }
    }

    #[test]
    fn opt_in_ols_diagnostics_is_strict_and_preserves_original_train_model() {
        let original = json!({"kind":"train_prefix_return_ols_v1", "train_fraction_bps":7000});
        let mut payload = request();
        payload["model"] = original.clone();
        let typed: ResearchRequest = serde_json::from_value(payload.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), payload);
        for fraction in [5_000_u16, 7_000, 9_000] {
            let mut diagnostic = request();
            diagnostic["model"] = json!({
                "kind":"train_prefix_return_ols_diagnostics_v1",
                "train_fraction_bps":fraction,
            });
            let decoded: ResearchRequest = serde_json::from_value(diagnostic.clone()).unwrap();
            assert!(decoded.valid());
            assert_eq!(serde_json::to_value(decoded).unwrap(), diagnostic);
        }
        for invalid in [
            json!({"kind":"train_prefix_return_ols_diagnostics_v1"}),
            json!({"kind":"train_prefix_return_ols_diagnostics_v1","train_fraction_bps":"7000"}),
            json!({"kind":"train_prefix_return_ols_diagnostics_v1","train_fraction_bps":7000.5}),
            json!({"kind":"train_prefix_return_ols_diagnostics_v1","train_fraction_bps":7000,"sizing":1}),
        ] {
            let mut diagnostic = request();
            diagnostic["model"] = invalid;
            assert!(serde_json::from_value::<ResearchRequest>(diagnostic).is_err());
        }
        for fraction in [0_u16, 4_999, 9_001, u16::MAX] {
            let mut diagnostic = request();
            diagnostic["model"] = json!({
                "kind":"train_prefix_return_ols_diagnostics_v1",
                "train_fraction_bps":fraction,
            });
            assert_eq!(
                invalid_reason(diagnostic),
                "research.pair_residual_study.model.train_fraction_bps:INVALID_TRAIN_FRACTION_BPS"
            );
        }
    }

    #[test]
    fn expanding_walk_forward_is_strict_causal_and_refuses_impossible_fold_grids() {
        let mut valid = request();
        // 1,200 native bars keep four 30-bar holdouts possible even at 90%
        // training. Missing paired returns are intentionally not prefiltered.
        valid["primary"]["end_ms"] = json!(1_200 * 300_000);
        valid["secondary"]["end_ms"] = json!(1_200 * 300_000);
        for fraction in [5_000_u16, 7_000, 9_000] {
            for folds in [2_u8, 3, 4] {
                let mut payload = valid.clone();
                payload["model"] = json!({
                    "kind":"expanding_walk_forward_return_ols_v1",
                    "train_fraction_bps":fraction,"folds":folds,
                });
                let decoded: ResearchRequest = serde_json::from_value(payload.clone()).unwrap();
                assert!(decoded.valid(), "bps={fraction}, folds={folds}");
                assert_eq!(serde_json::to_value(decoded).unwrap(), payload);
            }
        }
        for (fraction, folds, field, issue) in [
            (
                4_999_u16,
                2_u8,
                "train_fraction_bps",
                "INVALID_TRAIN_FRACTION_BPS",
            ),
            (9_001, 2, "train_fraction_bps", "INVALID_TRAIN_FRACTION_BPS"),
            (4_999, 1, "train_fraction_bps", "INVALID_TRAIN_FRACTION_BPS"),
            (7_000, 1, "folds", "INVALID_FOLD_COUNT"),
            (7_000, 5, "folds", "INVALID_FOLD_COUNT"),
        ] {
            let mut payload = valid.clone();
            payload["model"] = json!({
                "kind":"expanding_walk_forward_return_ols_v1",
                "train_fraction_bps":fraction,"folds":folds,
            });
            assert_eq!(
                invalid_reason(payload),
                format!("research.pair_residual_study.model.{field}:{issue}")
            );
        }
        for invalid in [
            json!({"kind":"expanding_walk_forward_return_ols_v1","train_fraction_bps":7000}),
            json!({"kind":"expanding_walk_forward_return_ols_v1","train_fraction_bps":7000.5,"folds":2}),
            json!({"kind":"expanding_walk_forward_return_ols_v1","train_fraction_bps":7000,"folds":2.5}),
            json!({"kind":"expanding_walk_forward_return_ols_v1","train_fraction_bps":7000,"folds":"2"}),
            json!({"kind":"expanding_walk_forward_return_ols_v1","train_fraction_bps":7000,"folds":2,"future_price":true}),
        ] {
            let mut payload = valid.clone();
            payload["model"] = invalid;
            assert!(serde_json::from_value::<ResearchRequest>(payload).is_err());
        }
        let mut insufficient = valid.clone();
        insufficient["model"] = json!({
            "kind":"expanding_walk_forward_return_ols_v1",
            "train_fraction_bps":7000,"folds":2,
        });
        for (bars, field, issue) in [
            (40_u64, "train_fraction_bps", "INSUFFICIENT_TRAIN_GRID"),
            (80_u64, "folds", "INSUFFICIENT_HOLDOUT_FOLD_GRID"),
        ] {
            insufficient["primary"]["end_ms"] = json!(bars * 300_000);
            insufficient["secondary"]["end_ms"] = json!(bars * 300_000);
            assert_eq!(
                invalid_reason(insufficient.clone()),
                format!("research.pair_residual_study.model.{field}:{issue}")
            );
        }
    }

    fn pair_native_bars(mut payload: Value, bars: u64) -> Value {
        payload["primary"]["start_ms"] = json!(0);
        payload["secondary"]["start_ms"] = json!(0);
        payload["primary"]["end_ms"] = json!(bars * 300_000);
        payload["secondary"]["end_ms"] = json!(bars * 300_000);
        payload
    }

    #[test]
    fn sensitivity_matrix_is_a_strict_bounded_deterministic_cartesian_contract() {
        let mut valid = pair_native_bars(request(), 1_200);
        valid["model"] = json!({
            "kind":"sensitivity_walk_forward_v1",
            "fraction_start_bps":6000,
            "fraction_step_bps":1000,
            "fraction_count":3,
            "folds_start":2,
            "folds_count":2,
        });
        let decoded: ResearchRequest = serde_json::from_value(valid.clone()).unwrap();
        assert!(decoded.valid());
        assert_eq!(serde_json::to_value(&decoded).unwrap(), valid);
        let ResearchRequest::PairResidualStudy { model, .. } = decoded else {
            panic!("expected typed pair study")
        };
        let expected = [
            (6000, 2),
            (6000, 3),
            (7000, 2),
            (7000, 3),
            (8000, 2),
            (8000, 3),
        ];
        assert_eq!(
            model.sensitivity_configs().unwrap(),
            expected
                .into_iter()
                .map(|(train_fraction_bps, folds)| PairSensitivityConfig {
                    train_fraction_bps,
                    folds,
                })
                .collect::<Vec<_>>()
        );

        for (change, field, reason) in [
            (
                json!({"fraction_count":0}),
                "fraction_count",
                "INVALID_FRACTION_COUNT",
            ),
            (
                json!({"folds_count":0}),
                "folds_count",
                "INVALID_FOLDS_COUNT",
            ),
            (
                json!({"fraction_count":5,"folds_count":2}),
                "grid",
                "SENSITIVITY_CONFIG_LIMIT",
            ),
            (
                json!({"fraction_count":2,"fraction_step_bps":0}),
                "fraction_step_bps",
                "INVALID_FRACTION_STEP_BPS",
            ),
            (
                json!({"fraction_count":1,"fraction_step_bps":10}),
                "fraction_step_bps",
                "INVALID_FRACTION_STEP_BPS",
            ),
            (
                json!({"fraction_start_bps":9000,"fraction_step_bps":100,"fraction_count":2}),
                "fraction_start_bps",
                "INVALID_TRAIN_FRACTION_BPS",
            ),
            (
                json!({"folds_start":4,"folds_count":2}),
                "folds_start",
                "INVALID_FOLD_COUNT",
            ),
        ] {
            let mut payload = valid.clone();
            for (key, value) in change.as_object().unwrap() {
                payload["model"][key.as_str()] = value.clone();
            }
            assert_eq!(
                invalid_reason(payload),
                format!("research.pair_residual_study.model.{field}:{reason}")
            );
        }
        for invalid in [
            json!({"kind":"sensitivity_walk_forward_v1","fraction_start_bps":6000}),
            json!({"kind":"sensitivity_walk_forward_v1","fraction_start_bps":6000,"fraction_step_bps":1000,"fraction_count":2,"folds_start":2,"folds_count":"2"}),
            json!({"kind":"sensitivity_walk_forward_v1","fraction_start_bps":6000,"fraction_step_bps":1000,"fraction_count":2,"folds_start":2,"folds_count":2,"future_price":true}),
        ] {
            let mut payload = valid.clone();
            payload["model"] = invalid;
            assert!(serde_json::from_value::<ResearchRequest>(payload).is_err());
        }
    }

    #[test]
    fn sensitivity_preflight_rejects_every_impossible_grid_and_total_work_before_sql() {
        let mut payload = pair_native_bars(request(), 120);
        payload["model"] = json!({
            "kind":"sensitivity_walk_forward_v1",
            "fraction_start_bps":5000,"fraction_step_bps":0,"fraction_count":1,
            "folds_start":2,"folds_count":2,
        });
        assert_eq!(
            invalid_reason(payload.clone()),
            "research.pair_residual_study.model.grid:INSUFFICIENT_HOLDOUT_FOLD_GRID"
        );
        payload["model"]["folds_count"] = json!(1);
        payload = pair_native_bars(payload, 40);
        assert_eq!(
            invalid_reason(payload.clone()),
            "research.pair_residual_study.model.grid:INSUFFICIENT_TRAIN_GRID"
        );
        payload = pair_native_bars(payload, 450_000);
        payload["model"]["fraction_step_bps"] = json!(100);
        payload["model"]["fraction_count"] = json!(2);
        payload["model"]["folds_count"] = json!(3);
        assert_eq!(
            invalid_reason(payload),
            "research.pair_residual_study.model.grid:SENSITIVITY_WORK_LIMIT"
        );
    }

    #[test]
    fn lagged_return_ols_has_strict_train_and_holdout_admission() {
        let mut payload = pair_native_bars(request(), 300);
        payload["model"] = json!({
            "kind":"lagged_return_ols_v1","train_fraction_bps":7000,
        });
        let decoded: ResearchRequest = serde_json::from_value(payload.clone()).unwrap();
        assert!(decoded.valid());
        assert_eq!(serde_json::to_value(decoded).unwrap(), payload);
        for (bars, reason) in [
            (64_u64, "INSUFFICIENT_TRAIN_GRID"),
            (90_u64, "INSUFFICIENT_HOLDOUT_GRID"),
        ] {
            let mut invalid = pair_native_bars(payload.clone(), bars);
            if bars == 90 {
                invalid["model"]["train_fraction_bps"] = json!(9000);
            } else {
                invalid["model"]["train_fraction_bps"] = json!(5000);
            }
            assert_eq!(
                invalid_reason(invalid),
                format!("research.pair_residual_study.model.train_fraction_bps:{reason}")
            );
        }
        for invalid in [
            json!({"kind":"lagged_return_ols_v1"}),
            json!({"kind":"lagged_return_ols_v1","train_fraction_bps":"7000"}),
            json!({"kind":"lagged_return_ols_v1","train_fraction_bps":7000,"lag_bars":0}),
        ] {
            let mut bad = payload.clone();
            bad["model"] = invalid;
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
        payload["model"]["train_fraction_bps"] = json!(9001);
        assert_eq!(
            invalid_reason(payload),
            "research.pair_residual_study.model.train_fraction_bps:INVALID_TRAIN_FRACTION_BPS"
        );
    }

    #[test]
    fn train_prefix_with_impossible_thirty_adjacent_pairs_refuses_before_sql() {
        for kind in [
            "train_prefix_return_ols_v1",
            "train_prefix_return_ols_diagnostics_v1",
        ] {
            let mut payload = request();
            payload["model"] = json!({
                "kind":kind, "train_fraction_bps":5000,
            });
            // At 50% only 20 of the 40 source bars lie in the train prefix,
            // so it is impossible to form 30 adjacent train return pairs.
            payload["primary"]["end_ms"] = json!(40 * 300_000);
            payload["secondary"]["start_ms"] = json!(0);
            payload["secondary"]["end_ms"] = json!(40 * 300_000);
            assert_eq!(
                invalid_reason(payload),
                "research.pair_residual_study.model.train_fraction_bps:INSUFFICIENT_TRAIN_GRID"
            );
        }
    }

    #[test]
    fn rust_and_mcp_share_independent_event_study_wire_fixture() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        let fixture = fixtures
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tool"] == "research" && entry["action"] == "event_study")
            .expect("MCP event study fixture");
        let positive: ResearchRequest =
            serde_json::from_value(fixture["positive"].clone()).unwrap();
        assert!(positive.valid());
        for negative in fixture["negative"].as_array().unwrap() {
            if let Ok(decoded) = serde_json::from_value::<ResearchRequest>(negative.clone()) {
                assert!(
                    !decoded.valid(),
                    "Rust accepted negative MCP event study fixture"
                );
            }
        }
        let mut wrong = fixture["positive"].clone();
        wrong["study"]["horizon_bars"] = json!(0);
        let decoded: ResearchRequest = serde_json::from_value(wrong).unwrap();
        assert!(!decoded.valid());
    }

    #[test]
    fn rust_and_mcp_share_multivariate_wire_fixture() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        let fixture = fixtures
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tool"] == "research" && entry["action"] == "multivariate_study")
            .expect("MCP multivariate fixture");
        let positive: ResearchRequest =
            serde_json::from_value(fixture["positive"].clone()).unwrap();
        assert!(positive.valid());
        for negative in fixture["negative"].as_array().unwrap() {
            if let Ok(decoded) = serde_json::from_value::<ResearchRequest>(negative.clone()) {
                assert!(
                    !decoded.valid(),
                    "Rust accepted negative MCP multivariate fixture"
                );
            }
        }
    }

    #[test]
    fn hypothesis_family_freezes_exact_members_and_shared_outcome() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        let original = fixtures
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tool"] == "research" && entry["action"] == "hypothesis_study")
            .unwrap()["positive"]["study"]
            .clone();
        let mut alternate = original["condition"].clone();
        alternate["graph"]["steps"][1]["threshold"] = json!(0.01);
        let wire = json!({
            "version": HYPOTHESIS_FAMILY_VERSION,
            "members": [
                {"id":"up","condition":original["condition"]},
                {"id":"large_up","condition":alternate}
            ],
            "outcome_dataset":original["outcome_dataset"],
            "outcome":original["outcome"]
        });
        let family: HypothesisFamilySpec = serde_json::from_value(wire.clone()).unwrap();
        family.validate().unwrap();
        let first = family.member_study(0).unwrap();
        let second = family.member_study(1).unwrap();
        assert_eq!(first.outcome, second.outcome);
        assert_eq!(first.outcome_dataset, second.outcome_dataset);
        assert_ne!(first.condition, second.condition);
        assert!(family.member_study(2).is_none());
        let mut invalid = family.clone();
        invalid.members[1].id = invalid.members[0].id.clone();
        assert_eq!(
            invalid.validate().unwrap_err(),
            "hypothesis_family.members[1].id:DUPLICATE"
        );
        let mut invalid = family.clone();
        invalid.members[1].condition = invalid.members[0].condition.clone();
        assert_eq!(
            invalid.validate().unwrap_err(),
            "hypothesis_family.members[1].condition:DUPLICATE_RECIPE"
        );
        invalid.members[1].horizon_bars = Some(4);
        invalid.validate().unwrap();
        assert_eq!(invalid.member_study(1).unwrap().outcome.horizon_bars, 4);
        invalid.members[1].horizon_bars = Some(family.outcome.horizon_bars);
        assert!(invalid.validate().is_err());
        invalid.members[1].horizon_bars = Some(30);
        assert!(invalid.validate().is_err());
        let mut invalid = family.clone();
        invalid.members.pop();
        assert_eq!(
            invalid.validate().unwrap_err(),
            "hypothesis_family.members:INVALID_COUNT"
        );
        let mut invalid = family.clone();
        invalid.members[1].id = "invalid id".into();
        assert_eq!(
            invalid.validate().unwrap_err(),
            "hypothesis_family.members[1].id:INVALID"
        );
        let mut invalid = wire.clone();
        invalid["members"][1]["condition"]["dataset"]["end_ms"] = json!(3660000);
        assert!(
            serde_json::from_value::<HypothesisFamilySpec>(invalid)
                .unwrap()
                .validate()
                .is_err()
        );
        let mut invalid = wire;
        invalid["members"][0]["result_id"] = json!("not_a_recipe");
        assert!(serde_json::from_value::<HypothesisFamilySpec>(invalid).is_err());
    }

    #[test]
    fn rust_and_mcp_share_hypothesis_wire_fixtures() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        for action in [
            "hypothesis_study",
            "hypothesis_study_multivariate",
            "hypothesis_family",
            "basket_backtest",
            "linear_backtest",
            "mixed_backtest",
            "dated_source",
            "dated_backtest",
        ] {
            let fixture = fixtures
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["tool"] == "research" && entry["action"] == action)
                .expect("MCP hypothesis fixture");
            let positive: ResearchRequest =
                serde_json::from_value(fixture["positive"].clone()).unwrap();
            assert!(positive.valid());
            for negative in fixture["negative"].as_array().unwrap() {
                if let Ok(decoded) = serde_json::from_value::<ResearchRequest>(negative.clone()) {
                    assert!(
                        !decoded.valid(),
                        "Rust accepted negative MCP hypothesis fixture"
                    );
                }
            }
        }
    }

    #[test]
    fn hypothesis_period_and_effect_options_are_strict_and_frozen() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        for action in ["hypothesis_study", "hypothesis_family"] {
            let fixture = fixtures
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["tool"] == "research" && entry["action"] == action)
                .unwrap()["positive"]
                .clone();
            let valid = |wire: Value| {
                serde_json::from_value::<ResearchRequest>(wire).is_ok_and(|r| r.valid())
            };
            for count in [2, 3, 4] {
                let mut wire = fixture.clone();
                wire["study"]["outcome"]["holdout_periods"] = json!(count);
                wire["study"]["outcome"]["minimum_effect_bps"] = json!(25);
                assert!(valid(wire.clone()));
                wire["study"]["outcome"]["horizon_bars"] = json!(15);
                assert!(!valid(wire));
            }
            for bad in [
                json!(0),
                json!(1),
                json!(5),
                json!(2.5),
                json!(null),
                json!("3"),
            ] {
                let mut wire = fixture.clone();
                wire["study"]["outcome"]["holdout_periods"] = bad;
                assert!(!valid(wire));
            }
            for bad in [json!(0), json!(-1), json!(1.5), json!(null), json!("25")] {
                let mut wire = fixture.clone();
                wire["study"]["outcome"]["minimum_effect_bps"] = bad;
                assert!(!valid(wire));
            }
            let mut wire = fixture.clone();
            wire["study"]["outcome"]["outcome"] =
                json!({"kind":"first_level_crossing","direction":"up","threshold_bps":25});
            wire["study"]["outcome"]["minimum_effect_bps"] = json!(10000);
            assert!(valid(wire.clone()));
            wire["study"]["outcome"]["minimum_effect_bps"] = json!(10001);
            assert!(!valid(wire));
        }
    }

    #[test]
    fn rust_and_mcp_share_all_versioned_pair_model_golden_inputs() {
        // MCP is deliberately a strict transport; Rust still performs the
        // authoritative semantic admission. Check the exact golden JSON
        // consumed by Worker tests without introducing a third schema DSL.
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        for action in [
            "pair_residual_study",
            "pair_residual_study_train_prefix_ols_v1",
            "pair_residual_study_train_prefix_ols_diagnostics_v1",
            "pair_residual_study_expanding_walk_forward_v1",
        ] {
            let fixture = fixtures
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["tool"] == "research" && entry["action"] == action)
                .unwrap_or_else(|| panic!("MCP pair fixture missing: {action}"));
            let positive: ResearchRequest =
                serde_json::from_value(fixture["positive"].clone()).unwrap();
            assert!(positive.valid(), "MCP pair positive {action}");
            for (index, negative) in fixture["negative"].as_array().unwrap().iter().enumerate() {
                if let Ok(decoded) = serde_json::from_value::<ResearchRequest>(negative.clone()) {
                    assert!(
                        !decoded.valid(),
                        "Rust accepted negative MCP pair fixture {action}[{index}]"
                    );
                }
            }
        }
    }

    #[test]
    fn typed_model_refuses_synthetic_trades_price_spreads_and_implicit_resampling() {
        for pointer in [
            "/join",
            "/account_id",
            "/position_ledger",
            "/primary/contract_value",
            "/secondary/fx_quote",
            "/model/hedge_notional",
        ] {
            let mut payload = request();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            let value = if parent.is_empty() {
                &mut payload
            } else {
                payload.pointer_mut(parent).unwrap()
            };
            value[key] = json!(true);
            assert!(
                serde_json::from_value::<ResearchRequest>(payload).is_err(),
                "{pointer}"
            );
        }
        for (pointer, value) in [
            ("/model/kind", json!("price_spread")),
            ("/model/beta", json!("1.5")),
            ("/model/beta", json!(null)),
            ("/data_mode", json!("live")),
        ] {
            let mut payload = request();
            *payload.pointer_mut(pointer).unwrap() = value;
            assert!(
                serde_json::from_value::<ResearchRequest>(payload).is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn source_time_quote_beta_and_publication_guards_fail_before_job() {
        for (pointer, value, reason) in [
            (
                "/secondary/timeframe_ms",
                json!(60_000),
                "research.pair_residual_study.timeframe_ms:MISMATCH",
            ),
            (
                "/secondary/instrument",
                json!("BTC-USDC"),
                "research.pair_residual_study.quote_currency:MISMATCH",
            ),
            (
                "/secondary/instrument",
                json!("BTC-USDT-SWAP"),
                "research.pair_residual_study.secondary.instrument:INVALID_SPOT_INSTRUMENT",
            ),
            (
                "/secondary/artifact_id",
                json!("unverified"),
                "research.pair_residual_study.secondary.artifact_id:INVALID_SHA256",
            ),
            (
                "/model/beta",
                json!(1_000.01),
                "research.pair_residual_study.model.beta:INVALID_DIMENSIONLESS_BETA",
            ),
            (
                "/model/beta",
                json!(-1_000.01),
                "research.pair_residual_study.model.beta:INVALID_DIMENSIONLESS_BETA",
            ),
            (
                "/data_mode",
                json!("historical_observed"),
                "research.pair_residual_study.data_mode:HISTORICAL_PUBLICATION_UNVERIFIED",
            ),
        ] {
            let mut payload = request();
            *payload.pointer_mut(pointer).unwrap() = value;
            assert_eq!(invalid_reason(payload), reason, "{pointer}");
        }
        for role in ["primary", "secondary"] {
            let mut overflow = request();
            let ms = overflow[role]["timeframe_ms"].as_u64().unwrap();
            let too_late = (i64::MAX as u64 / ms + 1) * ms;
            overflow[role]["start_ms"] = json!(too_late - ms);
            overflow[role]["end_ms"] = json!(too_late);
            assert_eq!(
                invalid_reason(overflow),
                format!("research.pair_residual_study.{role}.range:TIMESTAMP_OVERFLOW")
            );
        }
        let mut oversized = request();
        for port in ["primary", "secondary"] {
            oversized[port]["timeframe_ms"] = json!(60_000);
            oversized[port]["start_ms"] = json!(0);
            oversized[port]["end_ms"] = json!(500_001_u64 * 60_000);
        }
        assert_eq!(
            invalid_reason(oversized),
            "research.pair_residual_study.range:RESOURCE_LIMIT"
        );

        for beta in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let mut request = serde_json::from_value::<ResearchRequest>(request()).unwrap();
            if let ResearchRequest::PairResidualStudy { model, .. } = &mut request {
                *model = PairResidualModel::FixedReturnBeta { beta };
            }
            assert_eq!(
                request.validate_pair_residual_study().unwrap_err(),
                "research.pair_residual_study.model.beta:INVALID_DIMENSIONLESS_BETA"
            );
        }
    }
}

#[cfg(test)]
mod list_contract_tests {
    use super::ResearchRequest;

    #[test]
    fn list_is_strict_bounded_and_cursor_is_lowercase_job_id() {
        let request = serde_json::json!({"action":"list","limit":50,"cursor":"a".repeat(64)});
        let parsed: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(parsed).unwrap(), request);
        assert!(
            serde_json::from_value::<ResearchRequest>(serde_json::json!({
                "action":"list","limit":1
            }))
            .unwrap()
            .valid()
        );

        for (limit, cursor) in [
            (0, "a".repeat(64)),
            (51, "a".repeat(64)),
            (1, "A".repeat(64)),
            (1, "a".repeat(63)),
            (1, "z".repeat(64)),
            (1, "".into()),
        ] {
            let input = serde_json::json!({"action":"list","limit":limit,"cursor":cursor});
            assert!(
                !serde_json::from_value::<ResearchRequest>(input)
                    .unwrap()
                    .valid()
            );
        }
        for extra in [
            serde_json::json!({"action":"list","limit":1,"account":"demo"}),
            serde_json::json!({"action":"list","limit":1,"sort":"created_ms"}),
        ] {
            assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
        }
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn c13_research_validate_range_mode_is_typed_and_backward_compatible() {
        let mut request = serde_json::json!({
            "action":"validate","instruments":["BTC-USDT-SWAP"],
            "timeframe_ms":3600000,"start_ms":3600001,"end_ms":14400001,
            "strategy_id":"ema_cross_v1","parameters":{"fast":2,"slow":4},
            "costs":{"maker_fee_bps":1,"taker_fee_bps":2,"slippage_bps":2,
                "funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        });
        let legacy: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(legacy.valid());
        assert!(matches!(
            legacy,
            ResearchRequest::Validate {
                range_mode: RangeMode::Strict,
                ..
            }
        ));
        request["range_mode"] = serde_json::json!("normalize");
        let normalized: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(normalized.valid());
        assert!(matches!(
            normalized,
            ResearchRequest::Validate {
                range_mode: RangeMode::Normalize,
                ..
            }
        ));
        request["range_mode"] = serde_json::json!("silent_truncation");
        assert!(serde_json::from_value::<ResearchRequest>(request).is_err());
    }

    #[test]
    fn market_universe_only_wire_decodes_and_rejects_ambiguous_modes() {
        let request = serde_json::json!({
            "action":"screen", "universe":{"instrument_type":"SWAP","limit":50},
            "fields":["return_pct"],"timeframe_ms":60000,
            "start_ms":60000,"end_ms":180000,"limit":50
        });
        let parsed: MarketRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(parsed.instruments.is_empty());
        assert!(parsed.valid());
        let mut both = request.clone();
        both["instruments"] = serde_json::json!(["BTC-USDT-SWAP"]);
        assert!(
            !serde_json::from_value::<MarketRequest>(both)
                .unwrap()
                .valid()
        );
        let mut neither = request.clone();
        neither.as_object_mut().unwrap().remove("universe");
        assert!(
            !serde_json::from_value::<MarketRequest>(neither)
                .unwrap()
                .valid()
        );
        let mut compare = request.clone();
        compare["action"] = serde_json::json!("compare");
        assert!(
            !serde_json::from_value::<MarketRequest>(compare)
                .unwrap()
                .valid()
        );
        let mut wrong_generation = request;
        wrong_generation["universe"]["reference_generation"] = serde_json::json!(" ");
        assert!(
            !serde_json::from_value::<MarketRequest>(wrong_generation)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn global_rank_is_opt_in_and_rejects_name_cursor_without_score_sort() {
        let mut value = serde_json::json!({
            "action":"screen","fields":["returns"],"timeframe_ms":900000,
            "start_ms":900000,"end_ms":1800000,"limit":10,
            "universe":{"instrument_type":"SWAP","rank_globally":true}
        });
        let r: MarketRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(!r.valid());
        value["sort"] = serde_json::json!({"field":"returns","descending":true});
        assert!(
            serde_json::from_value::<MarketRequest>(value.clone())
                .unwrap()
                .valid()
        );
        value["universe"]["after_instrument"] = serde_json::json!("BTC-USDT-SWAP");
        assert!(
            !serde_json::from_value::<MarketRequest>(value.clone())
                .unwrap()
                .valid()
        );
        value["universe"]
            .as_object_mut()
            .unwrap()
            .remove("after_instrument");
        value["fields"] = serde_json::json!(["pearson_correlation"]);
        value["sort"]["field"] = serde_json::json!("pearson_correlation");
        assert!(
            !serde_json::from_value::<MarketRequest>(value)
                .unwrap()
                .valid()
        );
    }
    #[test]
    fn market_sort_defaults_and_optional_filter_bounds_match_public_mcp() {
        let wire = serde_json::json!({
            "action":"screen","instruments":["BTC-USDT-SWAP"],
            "fields":["returns"],"timeframe_ms":60000,
            "start_ms":60000,"end_ms":180000,"limit":10,
            "filters":[{"field":"returns"}],
            "sort":{"field":"returns"}
        });
        let request: MarketRequest = serde_json::from_value(wire).unwrap();
        assert!(request.valid());
        assert_eq!(request.filters[0].min, None);
        assert_eq!(request.filters[0].max, None);
        assert!(!request.sort.unwrap().descending);
    }
    #[test]
    fn research_capabilities_strict_read_only_wire() {
        let r: ResearchRequest = serde_json::from_str(r#"{"action":"capabilities"}"#).unwrap();
        assert!(matches!(r, ResearchRequest::Capabilities { section: None }));
        assert!(r.valid());
        let overview: ResearchRequest =
            serde_json::from_str(r#"{"action":"capabilities","section":"overview"}"#).unwrap();
        assert!(matches!(
            overview,
            ResearchRequest::Capabilities {
                section: Some(ResearchCapabilitySection::Overview)
            }
        ));
        let detailed: ResearchRequest = serde_json::from_str(
            r#"{"action":"capabilities","section":"portfolio_anchor_transfer"}"#,
        )
        .unwrap();
        assert!(matches!(
            detailed,
            ResearchRequest::Capabilities {
                section: Some(ResearchCapabilitySection::PortfolioAnchorTransfer)
            }
        ));
        for malformed in [
            r#"{"action":"capabilities","section":"unknown"}"#,
            r#"{"action":"capabilities","section":42}"#,
            r#"{"action":"capabilities","section":"Overview"}"#,
        ] {
            assert!(serde_json::from_str::<ResearchRequest>(malformed).is_err());
        }
        assert!(
            serde_json::from_str::<ResearchRequest>(
                r#"{"action":"capabilities","raw_rpc":"forbidden"}"#
            )
            .is_err()
        );
    }
    #[test]
    fn k9_grid_variants_match_canonical_sixty_four_limit() {
        let parameters = EmaParameters { fast: 2, slow: 4 };
        let variants = (0..64).map(|_| parameters.into()).collect();
        let mut request = ResearchRequest::Grid {
            idempotency_key: "k9-grid".into(),
            instruments: vec!["BTC-USDT".into()],
            timeframe_ms: 60000,
            start_ms: 0,
            end_ms: 60000 * 100,
            strategy_id: "ema_cross_v1".into(),
            variants,
            costs: ResearchCosts {
                maker_fee_bps: 0.0,
                taker_fee_bps: 0.0,
                slippage_bps: 0.0,
                funding_mode: FundingMode::ZeroAssumption,
            },
            data_mode: ResearchDataMode::Counterfactual,
            seed: 448,
        };
        assert!(request.valid());
        if let ResearchRequest::Grid { variants, .. } = &mut request {
            variants.push(parameters.into());
        }
        assert!(!request.valid());
    }

    #[test]
    fn research_batch_wire_roundtrip_and_total_bar_budget() {
        let request = ResearchRequest::Backtest {
            idempotency_key: "batch".into(),
            instruments: vec!["BTC-USDT".into(), "ETH-USDT".into()],
            timeframe_ms: 60000,
            start_ms: 0,
            end_ms: 30000000000,
            strategy_id: "ema_cross_v1".into(),
            parameters: EmaParameters { fast: 20, slow: 50 }.into(),
            costs: ResearchCosts {
                maker_fee_bps: 0.0,
                taker_fee_bps: 0.0,
                slippage_bps: 0.0,
                funding_mode: FundingMode::ZeroAssumption,
            },
            data_mode: ResearchDataMode::Counterfactual,
            seed: 1,
        };
        assert!(request.valid());
        assert_eq!(
            serde_json::from_value::<ResearchRequest>(serde_json::to_value(&request).unwrap())
                .unwrap(),
            request
        );
        let mut invalid = request.clone();
        if let ResearchRequest::Backtest { instruments, .. } = &mut invalid {
            instruments.push("SOL-USDT".into())
        }
        assert!(!invalid.valid());
        let mut invalid = request.clone();
        if let ResearchRequest::Backtest { instruments, .. } = &mut invalid {
            instruments[1] = instruments[0].clone()
        }
        assert!(!invalid.valid());
        let mut invalid = request;
        if let ResearchRequest::Backtest { instruments, .. } = &mut invalid {
            *instruments = (0..9).map(|i| format!("ASSET{i}-USDT")).collect()
        }
        assert!(!invalid.valid());
    }
}

#[cfg(test)]
mod research_decision_contract_tests {
    use super::*;
    fn request() -> ResearchRequest {
        ResearchRequest::RecordDecision {
            job_id: "a".repeat(64),
            result_id: format!("sha256:{}", "b".repeat(64)),
            expected_decision_id: None,
            selection_artifact: None,
            name: "Experiment".into(),
            hypothesis: "A testable hypothesis".into(),
            status: ResearchDecisionStatus::Deferred,
            reason: "Await evidence".into(),
        }
    }
    #[test]
    fn decision_payload_is_typed_bounded_and_json_escape_budgeted() {
        let request = request();
        assert!(request.valid());
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            serde_json::from_value::<ResearchRequest>(value.clone()).unwrap(),
            request
        );
        for (key, bad) in [
            ("name", serde_json::json!(" ")),
            ("hypothesis", serde_json::json!("x".repeat(4097))),
            ("reason", serde_json::json!("я".repeat(1025))),
            ("status", serde_json::json!("approved_to_trade")),
            ("result_id", serde_json::json!("b".repeat(64))),
            ("expected_decision_id", serde_json::json!("foreign")),
            ("selection_artifact", serde_json::json!("not-an-artifact")),
        ] {
            let mut bad_value = value.clone();
            bad_value[key] = bad;
            assert!(
                !serde_json::from_value::<ResearchRequest>(bad_value).is_ok_and(|r| r.valid()),
                "{key}"
            );
        }
        for text in ["\0".repeat(2000), "\"".repeat(4096), "\\".repeat(4096)] {
            let mut escaped = value.clone();
            escaped["hypothesis"] = serde_json::json!(text);
            assert!(
                !serde_json::from_value::<ResearchRequest>(escaped)
                    .unwrap()
                    .valid()
            );
        }
        let mut maximum = value.clone();
        maximum["hypothesis"] = serde_json::json!("я".repeat(2048));
        maximum["reason"] = serde_json::json!("r".repeat(1900));
        assert!(
            serde_json::from_value::<ResearchRequest>(maximum)
                .unwrap()
                .valid()
        );
        let mut foreign = value;
        foreign["account"] = serde_json::json!("a");
        assert!(serde_json::from_value::<ResearchRequest>(foreign).is_err());
    }
}

#[cfg(test)]
mod composition_contract_tests {
    use super::*;
    #[test]
    fn registered_composition_uses_existing_typed_parameters_without_arbitrary_code() {
        let wire = serde_json::json!({"action":"backtest","idempotency_key":"composition-contract",
            "instruments":["BTC-USDT"],"timeframe_ms":60000,"start_ms":0,"end_ms":1200000,
            "strategy_id":"ema_momentum_confirm_v1","parameters":{"fast":1,"slow":2},
            "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,"funding_mode":"zero_assumption"},"data_mode":"counterfactual","seed":7});
        assert!(
            serde_json::from_value::<ResearchRequest>(wire.clone())
                .unwrap()
                .valid()
        );
        let mut maximum = wire.clone();
        maximum["parameters"] = serde_json::json!({"fast":999,"slow":1000});
        assert!(
            serde_json::from_value::<ResearchRequest>(maximum.clone())
                .unwrap()
                .valid()
        );
        maximum["parameters"]["slow"] = serde_json::json!(1001);
        assert!(
            !serde_json::from_value::<ResearchRequest>(maximum)
                .unwrap()
                .valid()
        );
        let mut unknown = wire.clone();
        unknown["strategy_id"] = serde_json::json!("unregistered_source_code");
        assert!(
            !serde_json::from_value::<ResearchRequest>(unknown)
                .unwrap()
                .valid()
        );
        let mut invalid = wire;
        invalid["parameters"] = serde_json::json!({"fast":2,"slow":2});
        assert!(
            !serde_json::from_value::<ResearchRequest>(invalid)
                .unwrap()
                .valid()
        );
    }
}

#[cfg(test)]
mod t08_breakout_public_wire_tests {
    use super::*;

    fn request(action: &str) -> serde_json::Value {
        let mut value = serde_json::json!({
            "action":action,"instruments":["BTC-USDT"],"timeframe_ms":60000,
            "start_ms":0,"end_ms":12000000,"strategy_id":"close_breakout_v1",
            "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,"funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        });
        if action != "validate" {
            value["idempotency_key"] = serde_json::json!("t08-breakout-wire");
        }
        if action == "grid" {
            value["variants"] = serde_json::json!(
                (2..66)
                    .map(|lookback| serde_json::json!({"lookback":lookback}))
                    .collect::<Vec<_>>()
            );
        } else {
            value["parameters"] = serde_json::json!({"lookback":20});
        }
        value
    }

    #[test]
    fn validate_backtest_grid_accept_breakout_and_reject_mismatched_parameters() {
        for action in ["validate", "backtest", "grid"] {
            let wire = request(action);
            let typed = serde_json::from_value::<ResearchRequest>(wire.clone()).unwrap();
            assert!(typed.valid(), "{action}");
            let roundtrip =
                serde_json::from_value::<ResearchRequest>(serde_json::to_value(&typed).unwrap())
                    .unwrap();
            assert_eq!(typed, roundtrip);
            let mut invalid = wire.clone();
            invalid["strategy_id"] = serde_json::json!("ema_cross_v1");
            assert!(
                !serde_json::from_value::<ResearchRequest>(invalid)
                    .unwrap()
                    .valid()
            );
            let mut invalid = wire;
            if action == "grid" {
                invalid["variants"][0] = serde_json::json!({"fast":2,"slow":4});
            } else {
                invalid["parameters"] = serde_json::json!({"fast":2,"slow":4});
            }
            assert!(
                !serde_json::from_value::<ResearchRequest>(invalid)
                    .unwrap()
                    .valid()
            );
        }
    }

    #[test]
    fn breakout_public_grid_allows_64_rejects_65_before_sources() {
        let mut wire = request("grid");
        assert!(
            serde_json::from_value::<ResearchRequest>(wire.clone())
                .unwrap()
                .valid()
        );
        wire["variants"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"lookback":66}));
        assert!(
            !serde_json::from_value::<ResearchRequest>(wire)
                .unwrap()
                .valid()
        );
        for lookback in [1, 1001] {
            let mut invalid = request("validate");
            invalid["parameters"] = serde_json::json!({"lookback":lookback});
            assert!(
                !serde_json::from_value::<ResearchRequest>(invalid)
                    .unwrap()
                    .valid()
            );
        }
    }
}

#[cfg(test)]
mod graph_backtest_contract_tests {
    use super::*;

    fn wire() -> serde_json::Value {
        serde_json::json!({
            "action":"graph_backtest",
            "idempotency_key":"graph-btc-usdt-001",
            "instruments":["BTC-USDT","ETH-USDT"],
            "timeframe_ms":900000,"start_ms":0,"end_ms":90000000,
            "graph_signal":{
                "version":"okx.graph-signal/v1",
                "graph":{
                    "version":"okx.market.composition/v1",
                    "steps":[
                        {"id":"ret","op":"returns_series","input":"close"},
                        {"id":"rise","op":"greater_than","input":"ret","threshold":0.0}
                    ],
                    "result_steps":["rise"]
                },
                "signal_step":"rise","target_if_true":1,"target_if_false":0,"missing":"hold"
            },
            "costs":{"maker_fee_bps":5.0,"taker_fee_bps":10.0,
                     "slippage_bps":2.0,"funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        })
    }

    #[test]
    fn graph_backtest_is_one_strict_typed_public_request_not_executable_code() {
        let parsed: ResearchRequest = serde_json::from_value(wire()).unwrap();
        assert!(parsed.valid());
        if let ResearchRequest::GraphBacktest {
            graph_signal,
            seed,
            instruments,
            input,
            ..
        } = parsed
        {
            assert_eq!(seed, 0);
            assert_eq!(instruments.len(), 2);
            assert_eq!(input, GraphBacktestInput::LiveClosedCandles);
            assert!(graph_signal.valid_structure());
        } else {
            panic!("unexpected Research variant");
        }
        // The default must not silently change stored canonical job hashes.
        let parsed: ResearchRequest = serde_json::from_value(wire()).unwrap();
        assert!(serde_json::to_value(parsed).unwrap().get("input").is_none());
        let mut unknown = wire();
        unknown["script"] = serde_json::json!("buy whenever I want");
        assert!(serde_json::from_value::<ResearchRequest>(unknown).is_err());
    }

    #[test]
    fn pinned_graph_backtest_has_a_single_strict_versioned_input() {
        let id = format!("sha256:{}", "a".repeat(64));
        let mut pinned = wire();
        pinned["instruments"] = serde_json::json!(["BTC-USDT"]);
        pinned["input"] = serde_json::json!({"kind":"pinned_dataset","artifact_id":id});
        let parsed: ResearchRequest = serde_json::from_value(pinned.clone()).unwrap();
        assert!(parsed.valid());
        assert_eq!(
            serde_json::to_value(&parsed).unwrap()["input"],
            pinned["input"]
        );
        assert!(matches!(
            parsed,
            ResearchRequest::GraphBacktest {
                input: GraphBacktestInput::PinnedDataset { .. },
                ..
            }
        ));

        let mut unknown_kind = pinned.clone();
        unknown_kind["input"]["kind"] = serde_json::json!("code_execution");
        assert!(serde_json::from_value::<ResearchRequest>(unknown_kind).is_err());
        let mut unknown_field = pinned.clone();
        unknown_field["input"]["extra"] = serde_json::json!("ignored?");
        assert!(serde_json::from_value::<ResearchRequest>(unknown_field).is_err());
        for invalid_id in [
            "a".repeat(64),
            format!("sha256:{}", "A".repeat(64)),
            format!("sha256:{}", "g".repeat(64)),
            format!("sha256:{}", "b".repeat(63)),
        ] {
            let mut invalid = pinned.clone();
            invalid["input"]["artifact_id"] = serde_json::json!(invalid_id);
            assert!(
                !serde_json::from_value::<ResearchRequest>(invalid)
                    .unwrap()
                    .valid()
            );
        }
    }

    #[test]
    fn pinned_graph_backtest_rejects_unmodeled_sources_and_economics() {
        let mut pinned = wire();
        pinned["input"] = serde_json::json!({
            "kind":"pinned_dataset","artifact_id":format!("sha256:{}", "f".repeat(64))
        });
        // Pinned v1 is one physical OHLCV port, not a portfolio join.
        assert!(
            !serde_json::from_value::<ResearchRequest>(pinned.clone())
                .unwrap()
                .valid()
        );
        pinned["instruments"] = serde_json::json!(["BTC-USDT"]);
        let mut observed = pinned.clone();
        observed["data_mode"] = serde_json::json!("historical_observed");
        assert!(
            !serde_json::from_value::<ResearchRequest>(observed)
                .unwrap()
                .valid()
        );
        let mut funding = pinned.clone();
        funding["costs"]["funding_mode"] = serde_json::json!("observed");
        assert!(
            !serde_json::from_value::<ResearchRequest>(funding)
                .unwrap()
                .valid()
        );
        assert!(
            serde_json::from_value::<ResearchRequest>(pinned)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn graph_backtest_rejects_noncausal_oversized_or_ambiguous_envelopes() {
        for (field, bad) in [
            ("instruments", serde_json::json!([])),
            ("instruments", serde_json::json!(["BTC-USDT", "BTC-USDT"])),
            ("timeframe_ms", serde_json::json!(12345)),
            ("end_ms", serde_json::json!(0)),
            ("start_ms", serde_json::json!(90000001)),
        ] {
            let mut invalid = wire();
            invalid[field] = bad;
            assert!(
                !serde_json::from_value::<ResearchRequest>(invalid)
                    .is_ok_and(|request| request.valid()),
                "{field}"
            );
        }
        let mut oversized = wire();
        oversized["instruments"] = serde_json::json!(vec!["BTC-USDT"; 9]);
        assert!(
            !serde_json::from_value::<ResearchRequest>(oversized)
                .unwrap()
                .valid()
        );
        let mut future = wire();
        future["graph_signal"]["graph"]["steps"][0]["op"] =
            serde_json::json!("forward_return_label");
        assert!(
            !serde_json::from_value::<ResearchRequest>(future)
                .unwrap()
                .valid()
        );
        let mut expensive = wire();
        expensive["end_ms"] = serde_json::json!(900000 * 600000u64);
        assert!(
            !serde_json::from_value::<ResearchRequest>(expensive)
                .unwrap()
                .valid()
        );
    }
}

#[cfg(test)]
mod graph_grid_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn graph_grid() -> Value {
        json!({
            "action":"graph_grid","idempotency_key":"graph-grid-001",
            "instruments":["BTC-USDT"],"timeframe_ms":900_000,
            "start_ms":0,"end_ms":90_000_000,
            "input":{"kind":"pinned_dataset","artifact_id":format!("sha256:{}", "a".repeat(64))},
            "graph_signal":{
                "version":"okx.graph-signal/v1",
                "graph":{"version":"okx.market.composition/v1",
                    "steps":[{"id":"ret","op":"returns_series","input":"close"},
                             {"id":"rise","op":"greater_than","input":"ret","threshold":0.0}],
                    "result_steps":["rise"]},
                "signal_step":"rise","target_if_true":1,"target_if_false":0,"missing":"hold"
            },
            "variants":(0..100).map(|index| json!({
                "id":format!("variant_{index:03}"),
                "overrides":[{"step_id":"rise","parameter":{"kind":"threshold","value":index as f64 / 1000.0}}]
            })).collect::<Vec<_>>(),
            "costs":{"maker_fee_bps":0.0,"taker_fee_bps":1.0,
                     "slippage_bps":1.0,"funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        })
    }

    #[test]
    fn one_hundred_pinned_typed_variants_are_admitted_and_roundtrip() {
        let wire = graph_grid();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        typed.validate_graph_grid().unwrap();
        assert!(typed.valid());
        let roundtrip: ResearchRequest =
            serde_json::from_value(serde_json::to_value(&typed).unwrap()).unwrap();
        assert_eq!(typed, roundtrip);
        assert_eq!(
            serde_json::to_value(typed).unwrap()["variants"],
            wire["variants"]
        );
    }

    #[test]
    fn graph_grid_rejects_unsafe_or_ambiguous_variations() {
        type Mutation = Box<dyn Fn(&mut Value)>;
        let cases: [(&str, Mutation); 9] = [
            (
                "not pinned",
                Box::new(|v| v["input"] = json!({"kind":"live_closed_candles"})),
            ),
            ("no variants", Box::new(|v| v["variants"] = json!([]))),
            (
                "too many",
                Box::new(|v| {
                    v["variants"].as_array_mut().unwrap().push(json!({
                        "id":"variant_100","overrides":[{"step_id":"rise","parameter":{"kind":"threshold","value":0.3}}]
                    }))
                }),
            ),
            (
                "duplicate id",
                Box::new(|v| v["variants"][1]["id"] = json!("variant_000")),
            ),
            (
                "duplicate graph",
                Box::new(|v| {
                    let overrides = v["variants"][0]["overrides"].clone();
                    v["variants"][1]["overrides"] = overrides;
                }),
            ),
            (
                "nonexistent step",
                Box::new(|v| v["variants"][0]["overrides"][0]["step_id"] = json!("missing")),
            ),
            (
                "different field",
                Box::new(|v| {
                    v["variants"][0]["overrides"][0]["parameter"] =
                        json!({"kind":"period","value":3})
                }),
            ),
            (
                "future label",
                Box::new(|v| {
                    v["graph_signal"]["graph"]["steps"][0]["op"] = json!("forward_return_label")
                }),
            ),
            (
                "work budget",
                Box::new(|v| v["end_ms"] = json!(900_000 * 50_000u64)),
            ),
        ];
        for (name, change) in cases {
            let mut wire = graph_grid();
            change(&mut wire);
            assert!(
                !serde_json::from_value::<ResearchRequest>(wire)
                    .is_ok_and(|request| request.valid()),
                "{name}"
            );
        }
        let mut unknown = graph_grid();
        unknown["variants"][0]["overrides"][0]["parameter"]["arbitrary_code"] = json!("x");
        assert!(serde_json::from_value::<ResearchRequest>(unknown).is_err());
    }

    #[test]
    fn graph_grid_fragment_is_immutable_shape_bound_not_a_second_catalog() {
        let mut wire = graph_grid();
        let first_step = wire["graph_signal"]["graph"]["steps"][0].clone();
        wire["fragment"] = json!({
            "version":"okx.graph-fragment/v1",
            "content_sha256":format!("sha256:{}", "b".repeat(64)),
            "steps":[first_step]
        });
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        typed.validate_graph_grid().unwrap();
        wire["fragment"]["steps"][0]["input"] = json!("future_close");
        assert!(
            !serde_json::from_value::<ResearchRequest>(wire)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn immutable_result_comparison_is_bounded_and_exact() {
        let one = json!({"job_id":"a".repeat(64),"result_id":format!("sha256:{}", "b".repeat(64))});
        let two = json!({"job_id":"c".repeat(64),"result_id":format!("sha256:{}", "d".repeat(64))});
        let valid = json!({"action":"compare_results","results":[one.clone(),two.clone()]});
        assert!(
            serde_json::from_value::<ResearchRequest>(valid.clone())
                .unwrap()
                .valid()
        );
        let duplicate = json!({"action":"compare_results","results":[one.clone(),one.clone()]});
        assert!(
            !serde_json::from_value::<ResearchRequest>(duplicate)
                .unwrap()
                .valid()
        );
        let bad_id = json!({"action":"compare_results","results":[one.clone(),{"job_id":"bad","result_id":format!("sha256:{}", "d".repeat(64))}]});
        assert!(
            !serde_json::from_value::<ResearchRequest>(bad_id)
                .unwrap()
                .valid()
        );
        let mut unknown = valid;
        unknown["results"][0]["script"] = json!("ignore");
        assert!(serde_json::from_value::<ResearchRequest>(unknown).is_err());
    }
}

#[cfg(test)]
mod graph_grid_cost_stress_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn request() -> Value {
        json!({
            "action":"graph_grid_cost_stress",
            "idempotency_key":"cost_stress_01",
            "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}", "b".repeat(64))},
            "scenarios":[
                {"id":"fee_up","taker_fee_delta_bps":10,"slippage_delta_bps":0},
                {"id":"slip_up","taker_fee_delta_bps":0,"slippage_delta_bps":15},
            ]
        })
    }

    fn error(wire: Value) -> String {
        let request: ResearchRequest = serde_json::from_value(wire).unwrap();
        assert!(!request.valid());
        request.validate_graph_grid_cost_stress().unwrap_err()
    }

    #[test]
    fn typed_source_and_adverse_integer_deltas_round_trip_without_financial_authority() {
        let wire = request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(typed.valid());
        assert!(typed.validate_graph_grid_cost_stress().is_ok());
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
        let mut max = request();
        max["scenarios"][0]["taker_fee_delta_bps"] = json!(1000);
        max["scenarios"][0]["slippage_delta_bps"] = json!(1000);
        assert!(
            serde_json::from_value::<ResearchRequest>(max)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn invalid_identities_and_scenario_budgets_fail_before_job_creation() {
        for (field, value, code) in [
            (
                "idempotency_key",
                json!("bad key"),
                "idempotency_key:INVALID",
            ),
            ("idempotency_key", json!(""), "idempotency_key:INVALID"),
            ("idempotency_key", json!("short"), "idempotency_key:INVALID"),
            (
                "source",
                json!({"job_id":"bad","result_id":"sha256:bad"}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"A".repeat(64),"result_id":format!("sha256:{}", "b".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"a".repeat(64),"result_id":format!("sha256:{}", "B".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
            ("scenarios", json!([]), "scenarios:INVALID_COUNT"),
        ] {
            let mut bad = request();
            bad[field] = value;
            assert!(error(bad).ends_with(code));
        }
        let mut five = request();
        five["scenarios"] = json!(
            (1..=5)
                .map(|i| json!({
                    "id":format!("s{i}"),"taker_fee_delta_bps":i,"slippage_delta_bps":0
                }))
                .collect::<Vec<_>>()
        );
        assert!(error(five).ends_with("scenarios:INVALID_COUNT"));
    }

    #[test]
    fn scenario_schema_rejects_zero_floats_overflow_duplicate_and_unknown_fields() {
        for (field, value) in [
            ("id", json!("INVALID-ID")),
            ("id", json!("")),
            ("taker_fee_delta_bps", json!(1001)),
            ("slippage_delta_bps", json!(1001)),
        ] {
            let mut bad = request();
            bad["scenarios"][0][field] = value;
            assert!(error(bad).contains("scenarios[0]"));
        }
        let mut zero = request();
        zero["scenarios"][0]["taker_fee_delta_bps"] = json!(0);
        assert!(error(zero).ends_with("scenarios[0]:INVALID_DELTAS"));
        let mut duplicate_id = request();
        duplicate_id["scenarios"][1]["id"] = json!("fee_up");
        assert!(error(duplicate_id).ends_with("scenarios:DUPLICATE_ID"));
        let mut duplicate_delta = request();
        duplicate_delta["scenarios"][1]["taker_fee_delta_bps"] = json!(10);
        duplicate_delta["scenarios"][1]["slippage_delta_bps"] = json!(0);
        assert!(error(duplicate_delta).ends_with("scenarios:DUPLICATE_DELTAS"));
        for value in [json!(-1), json!(2.5), json!("10"), Value::Null] {
            let mut bad = request();
            bad["scenarios"][0]["taker_fee_delta_bps"] = value;
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
        let mut extra = request();
        extra["scenarios"][0]["maker_fee_delta_bps"] = json!(1);
        assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
        let mut extra = request();
        extra["source"]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
        let mut extra = request();
        extra["graph_signal"] = json!({});
        assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
    }
}

#[cfg(test)]
mod graph_grid_oos_cost_stress_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn source_only_request() -> Value {
        json!({
            "action":"graph_grid_oos_cost_stress",
            "idempotency_key":"oos_cost_stress_01",
            "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}
        })
    }

    #[test]
    fn derived_oos_cost_stress_accepts_exact_result_identity_without_costs_or_winner() {
        let wire = source_only_request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(typed.validate_graph_grid_oos_cost_stress(), Ok(()));
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    }

    #[test]
    fn invalid_source_or_key_is_rejected_before_any_job_admission() {
        for (field, value, suffix) in [
            ("idempotency_key", json!("short"), "idempotency_key:INVALID"),
            (
                "idempotency_key",
                json!("bad key"),
                "idempotency_key:INVALID",
            ),
            (
                "source",
                json!({"job_id":"bad","result_id":"sha256:bad"}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"A".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"a".repeat(64),"result_id":format!("sha256:{}","B".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
        ] {
            let mut bad = source_only_request();
            bad[field] = value;
            let typed: ResearchRequest = serde_json::from_value(bad).unwrap();
            assert!(!typed.valid());
            assert!(
                typed
                    .validate_graph_grid_oos_cost_stress()
                    .unwrap_err()
                    .ends_with(suffix)
            );
        }
    }

    #[test]
    fn oos_selection_and_cost_overrides_are_not_even_deserializable() {
        for (field, value) in [
            (
                "scenarios",
                json!([{"id":"oos_tuned","taker_fee_delta_bps":1}]),
            ),
            ("variants", json!([])),
            ("costs", json!({"taker_fee_bps":0})),
            ("selected_variant_id", json!("new_winner")),
            ("graph_signal", json!({})),
            ("holdout_rank_policy", json!("sharpe_desc")),
        ] {
            let mut bad = source_only_request();
            bad[field] = value;
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
        let mut extra = source_only_request();
        extra["source"]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
    }
}

#[cfg(test)]
mod graph_grid_oos_temporal_attribution_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn source_only_request() -> Value {
        json!({
            "action":"graph_grid_oos_temporal_attribution",
            "idempotency_key":"oos_temporal_01",
            "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}
        })
    }

    #[test]
    fn strict_completed_oos_source_reference_is_the_entire_request() {
        let wire = source_only_request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(typed.validate_graph_grid_oos_temporal_attribution(), Ok(()));
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    }

    #[test]
    fn invalid_keys_and_sha_references_are_rejected_before_queueing() {
        for (field, value, suffix) in [
            ("idempotency_key", json!("short"), "idempotency_key:INVALID"),
            (
                "idempotency_key",
                json!("bad key"),
                "idempotency_key:INVALID",
            ),
            (
                "source",
                json!({"job_id":"bad","result_id":"sha256:bad"}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"A".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
            (
                "source",
                json!({"job_id":"a".repeat(64),"result_id":format!("sha256:{}","B".repeat(64))}),
                "source:INVALID_REFERENCE",
            ),
        ] {
            let mut bad = source_only_request();
            bad[field] = value;
            let typed: ResearchRequest = serde_json::from_value(bad).unwrap();
            assert!(!typed.valid());
            assert!(
                typed
                    .validate_graph_grid_oos_temporal_attribution()
                    .unwrap_err()
                    .ends_with(suffix)
            );
        }
    }

    #[test]
    fn post_hoc_holdout_segmentation_and_winner_tuning_are_not_decodable() {
        for (field, value) in [
            ("segment_count", json!(2)),
            ("segments", json!([0, 10])),
            ("scenarios", json!([{"id":"reselected_fee"}])),
            ("variants", json!([])),
            ("costs", json!({"taker_fee_bps":0})),
            ("graph_signal", json!({})),
            ("selected_variant_id", json!("chosen_from_oos")),
            ("holdout_rank_policy", json!("sharpe_desc")),
        ] {
            let mut bad = source_only_request();
            bad[field] = value;
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
        let mut extra = source_only_request();
        extra["source"]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(extra).is_err());
    }
}

#[cfg(test)]
mod graph_grid_oos_multi_period_robustness_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn source(job: char, artifact: char) -> Value {
        json!({
            "job_id":job.to_string().repeat(64),
            "result_id":format!("sha256:{}",artifact.to_string().repeat(64))
        })
    }

    fn request() -> Value {
        json!({
            "action":"graph_grid_oos_multi_period_robustness",
            "idempotency_key":"oos_multi_01",
            "sources":[source('a','b'),source('c','d')]
        })
    }

    #[test]
    fn exact_two_to_eight_sha_bound_temporal_source_refs() {
        let wire = request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            typed.validate_graph_grid_oos_multi_period_robustness(),
            Ok(())
        );
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
        let mut eight = request();
        eight["sources"] = json!(
            (0..8)
                .map(|i| source(char::from(b'0' + i), char::from(b"89abcdef"[i as usize])))
                .collect::<Vec<_>>()
        );
        assert!(
            serde_json::from_value::<ResearchRequest>(eight)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn malformed_references_duplicates_and_count_fail_prequeue() {
        let mut cases = Vec::new();
        let mut no_sources = request();
        no_sources["sources"] = json!([]);
        cases.push((no_sources, "sources:INVALID_COUNT"));
        let mut one = request();
        one["sources"] = json!([source('a', 'b')]);
        cases.push((one, "sources:INVALID_COUNT"));
        let mut nine = request();
        nine["sources"] = json!(
            (0..9)
                .map(|i| source(char::from(b'a' + i), char::from(b'1' + i)))
                .collect::<Vec<_>>()
        );
        cases.push((nine, "sources:INVALID_COUNT"));
        let mut duplicate = request();
        duplicate["sources"][1] = source('a', 'b');
        cases.push((duplicate, "sources:DUPLICATE"));
        let mut same_job = request();
        same_job["sources"][1] = source('a', 'd');
        cases.push((same_job, "sources:DUPLICATE"));
        let mut same_artifact = request();
        same_artifact["sources"][1] = source('c', 'b');
        cases.push((same_artifact, "sources:DUPLICATE"));
        let mut invalid_job = request();
        invalid_job["sources"][0]["job_id"] = json!("A".repeat(64));
        cases.push((invalid_job, "sources[0]:INVALID_REFERENCE"));
        let mut invalid_artifact = request();
        invalid_artifact["sources"][0]["result_id"] = json!(format!("sha256:{}", "B".repeat(64)));
        cases.push((invalid_artifact, "sources[0]:INVALID_REFERENCE"));
        let mut key = request();
        key["idempotency_key"] = json!("short");
        cases.push((key, "idempotency_key:INVALID"));
        for (value, reason) in cases {
            let typed: ResearchRequest = serde_json::from_value(value).unwrap();
            assert!(!typed.valid());
            assert!(
                typed
                    .validate_graph_grid_oos_multi_period_robustness()
                    .unwrap_err()
                    .ends_with(reason)
            );
        }
    }

    #[test]
    fn no_post_hoc_period_weights_selection_costs_or_account_controls() {
        for (field, value) in [
            ("weights", json!([0.9, 0.1])),
            ("range", json!({"start_ms":0,"end_ms":1})),
            ("scenarios", json!([])),
            ("selected_variant_id", json!("best_holdout")),
            ("rank_policy", json!("highest_return")),
            ("costs", json!({"taker_fee_bps":0})),
            ("data_mode", json!("historical_observed")),
            ("account", json!("private")),
        ] {
            let mut bad = request();
            bad[field] = value;
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
        let mut nested = request();
        nested["sources"][0]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(nested).is_err());
    }
}

#[cfg(test)]
mod graph_grid_anchor_transfer_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn reference(job: char, artifact: char) -> Value {
        json!({
            "job_id": job.to_string().repeat(64),
            "result_id": format!("sha256:{}", artifact.to_string().repeat(64))
        })
    }

    fn request() -> Value {
        json!({
            "action": "graph_grid_anchor_transfer",
            "idempotency_key": "anchor_transfer_01",
            "anchor": reference('a', 'b'),
            "targets": [reference('c', 'd')]
        })
    }

    #[test]
    fn exact_anchor_and_one_to_eight_sha_bound_targets() {
        let wire = request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(typed.validate_graph_grid_anchor_transfer(), Ok(()));
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
        let mut eight = request();
        eight["targets"] = json!(
            (0..8)
                .map(|i| reference(char::from(b'1' + i), char::from(b'1' + i)))
                .collect::<Vec<_>>()
        );
        assert!(
            serde_json::from_value::<ResearchRequest>(eight)
                .unwrap()
                .valid()
        );
    }

    #[test]
    fn reject_bad_counts_references_and_all_duplicate_identities() {
        let mut cases = Vec::new();
        let mut empty = request();
        empty["targets"] = json!([]);
        cases.push((empty, "targets:INVALID_COUNT"));
        let mut nine = request();
        nine["targets"] = json!(
            (0..9)
                .map(|i| reference(char::from(b'0' + i), char::from(b'0' + i)))
                .collect::<Vec<_>>()
        );
        cases.push((nine, "targets:INVALID_COUNT"));
        let mut same_anchor = request();
        same_anchor["targets"][0] = reference('a', 'b');
        cases.push((same_anchor, "targets[0]:DUPLICATE"));
        let mut same_anchor_job = request();
        same_anchor_job["targets"][0]["job_id"] = json!("a".repeat(64));
        cases.push((same_anchor_job, "targets[0]:DUPLICATE"));
        let mut same_anchor_artifact = request();
        same_anchor_artifact["targets"][0]["result_id"] =
            json!(format!("sha256:{}", "b".repeat(64)));
        cases.push((same_anchor_artifact, "targets[0]:DUPLICATE"));
        let mut repeated_target_job = request();
        repeated_target_job["targets"] = json!([reference('c', 'd'), reference('c', 'e')]);
        cases.push((repeated_target_job, "targets[1]:DUPLICATE"));
        let mut repeated_target_artifact = request();
        repeated_target_artifact["targets"] = json!([reference('c', 'd'), reference('e', 'd')]);
        cases.push((repeated_target_artifact, "targets[1]:DUPLICATE"));
        let mut bad_anchor = request();
        bad_anchor["anchor"]["job_id"] = json!("A".repeat(64));
        cases.push((bad_anchor, "anchor:INVALID_REFERENCE"));
        let mut bad_target = request();
        bad_target["targets"][0]["result_id"] = json!(format!("sha256:{}", "D".repeat(64)));
        cases.push((bad_target, "targets[0]:INVALID_REFERENCE"));
        let mut bad_key = request();
        bad_key["idempotency_key"] = json!("short");
        cases.push((bad_key, "idempotency_key:INVALID"));
        for (wire, expected) in cases {
            let typed: ResearchRequest = serde_json::from_value(wire).unwrap();
            assert!(!typed.valid());
            assert!(
                typed
                    .validate_graph_grid_anchor_transfer()
                    .unwrap_err()
                    .ends_with(expected)
            );
        }
    }

    #[test]
    fn forbid_graph_winner_cost_target_selection_or_trading_fields() {
        for (field, value) in [
            ("graph_signal", json!({})),
            ("selected_variant_id", json!("chosen_on_target")),
            ("variants", json!([])),
            ("scenarios", json!([])),
            ("costs", json!({"taker_fee_bps":0})),
            ("weights", json!([1.0])),
            ("data_mode", json!("historical_observed")),
            ("account", json!("private")),
            ("trade", json!({"operation":"open"})),
        ] {
            let mut wire = request();
            wire[field] = value;
            assert!(serde_json::from_value::<ResearchRequest>(wire).is_err());
        }
        let mut nested = request();
        nested["targets"][0]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(nested).is_err());
    }
}

#[cfg(test)]
mod portfolio_anchor_transfer_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    const TF: u64 = 3_600_000;

    fn target(start_bar: u64, end_bar: u64, primary: char, secondary: char) -> Value {
        json!({
            "primary":{
                "instrument":"BTC-USDT","timeframe_ms":TF,
                "start_ms":start_bar * TF,"end_ms":end_bar * TF,
                "artifact_id":format!("sha256:{}",primary.to_string().repeat(64))
            },
            "secondary":{
                "instrument":"ETH-USDT","timeframe_ms":TF,
                "start_ms":start_bar * TF,"end_ms":end_bar * TF,
                "artifact_id":format!("sha256:{}",secondary.to_string().repeat(64))
            }
        })
    }

    fn request() -> Value {
        json!({
            "action":"portfolio_anchor_transfer",
            "idempotency_key":"portfolio_anchor_01",
            "anchor":{
                "job_id":"a".repeat(64),
                "result_id":format!("sha256:{}","b".repeat(64))
            },
            "targets":[target(200,300,'c','d'),target(300,355,'e','f')]
        })
    }

    #[test]
    fn strict_frozen_anchor_and_two_to_four_variable_length_spot_pairs_roundtrip() {
        let wire = request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(typed.validate_portfolio_anchor_transfer(), Ok(()));
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
        let mut four = request();
        four["targets"] = json!([
            target(200, 300, 'c', 'd'),
            target(300, 355, 'e', 'f'),
            target(400, 470, '1', '2'),
            target(500, 540, '3', '4')
        ]);
        let typed: ResearchRequest = serde_json::from_value(four.clone()).unwrap();
        assert_eq!(typed.validate_portfolio_anchor_transfer(), Ok(()));
        assert_eq!(serde_json::to_value(typed).unwrap(), four);
    }

    #[test]
    fn structural_rejections_are_typed_before_source_or_sql_work() {
        let mut cases: Vec<(Value, &str)> = Vec::new();
        let mut empty = request();
        empty["targets"] = json!([]);
        cases.push((empty, "targets:INVALID_COUNT"));
        let mut one = request();
        one["targets"] = json!([target(200, 300, 'c', 'd')]);
        cases.push((one, "targets:INVALID_COUNT"));
        let mut five = request();
        five["targets"] = json!([
            target(200, 300, 'c', 'd'),
            target(300, 355, 'e', 'f'),
            target(400, 470, '1', '2'),
            target(500, 540, '3', '4'),
            target(600, 640, '5', '6')
        ]);
        cases.push((five, "targets:INVALID_COUNT"));
        let mut key = request();
        key["idempotency_key"] = json!("short");
        cases.push((key, "idempotency_key:INVALID"));
        let mut unsafe_key = request();
        unsafe_key["idempotency_key"] = json!("unsafe.key.01");
        cases.push((unsafe_key, "idempotency_key:INVALID"));
        let mut bad_job = request();
        bad_job["anchor"]["job_id"] = json!("A".repeat(64));
        cases.push((bad_job, "anchor:INVALID_REFERENCE"));
        let mut bad_sha = request();
        bad_sha["anchor"]["result_id"] = json!(format!("sha256:{}", "G".repeat(64)));
        cases.push((bad_sha, "anchor:INVALID_REFERENCE"));
        let mut bad_target_sha = request();
        bad_target_sha["targets"][0]["primary"]["artifact_id"] =
            json!(format!("sha256:{}", "C".repeat(64)));
        cases.push((
            bad_target_sha,
            "targets[0].primary.artifact_id:INVALID_SHA256",
        ));
        let mut invalid_spot = request();
        invalid_spot["targets"][0]["primary"]["instrument"] = json!("BTC-USDT-SWAP");
        cases.push((
            invalid_spot,
            "targets[0].primary.instrument:INVALID_SPOT_INSTRUMENT",
        ));
        let mut off_grid = request();
        off_grid["targets"][0]["primary"]["start_ms"] = json!(200 * TF + 1);
        cases.push((off_grid, "targets[0].primary.range:NOT_ALIGNED_OR_EMPTY"));
        let mut short = request();
        short["targets"][0] = target(200, 229, 'c', 'd');
        cases.push((short, "targets[0].sources:RESOURCE_LIMIT"));
        let mut huge = request();
        huge["targets"][0] = target(200, 8393, 'c', 'd');
        cases.push((huge, "targets[0].sources:RESOURCE_LIMIT"));
        let mut duplicate = request();
        duplicate["targets"][0]["secondary"]["instrument"] = json!("BTC-USDT");
        cases.push((duplicate, "targets[0].sources:DUPLICATE"));
        let mut wrong_quote = request();
        wrong_quote["targets"][0]["secondary"]["instrument"] = json!("ETH-USDC");
        cases.push((wrong_quote, "targets[0].sources:QUOTE_CURRENCY_MISMATCH"));
        let mut bad_grid = request();
        bad_grid["targets"][0]["secondary"]["end_ms"] = json!(301 * TF);
        cases.push((bad_grid, "targets[0].sources:EXACT_GRID_REQUIRED"));
        let mut repeated_sha = request();
        repeated_sha["targets"][1]["primary"]["artifact_id"] =
            repeated_sha["targets"][0]["primary"]["artifact_id"].clone();
        cases.push((repeated_sha, "targets[1].sources:DUPLICATE_ARTIFACT"));
        let mut changed_pair = request();
        changed_pair["targets"][1]["primary"]["instrument"] = json!("SOL-USDT");
        cases.push((changed_pair, "targets[1].sources:INSTRUMENTS_MISMATCH"));
        let mut changed_tf = request();
        for role in ["primary", "secondary"] {
            changed_tf["targets"][1][role]["timeframe_ms"] = json!(300_000);
        }
        cases.push((changed_tf, "targets[1].sources:TIMEFRAME_MISMATCH"));
        let mut overlap = request();
        overlap["targets"][1] = target(299, 355, 'e', 'f');
        cases.push((overlap, "targets[1].range:OUT_OF_ORDER_OR_OVERLAP"));
        let mut reversed = request();
        reversed["targets"][1] = target(100, 155, 'e', 'f');
        cases.push((reversed, "targets[1].range:OUT_OF_ORDER_OR_OVERLAP"));
        for (wire, reason) in cases {
            let typed: ResearchRequest = serde_json::from_value(wire).unwrap();
            assert!(!typed.valid(), "{reason}");
            assert!(
                typed
                    .validate_portfolio_anchor_transfer()
                    .unwrap_err()
                    .ends_with(reason),
                "{reason}"
            );
        }
    }

    #[test]
    fn reject_unknown_nested_fields_and_any_target_retuning_or_trading_authority() {
        for (field, value) in [
            ("selected_id", json!("best_future")),
            ("fold_index", json!(1)),
            ("primary_graph", json!({})),
            ("weights", json!([7_000, 3_000])),
            ("costs", json!({"taker_fee_bps":0.0})),
            ("rules", json!({"min_notional_quote":"1"})),
            ("data_mode", json!("historical_observed")),
            ("account", json!("private")),
            ("trading_authority", json!(true)),
        ] {
            let mut wire = request();
            wire[field] = value;
            assert!(
                serde_json::from_value::<ResearchRequest>(wire).is_err(),
                "{field}"
            );
        }
        let mut anchor = request();
        anchor["anchor"]["raw_rpc"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(anchor).is_err());
        let mut target = request();
        target["targets"][0]["raw_url"] = json!("forbidden");
        assert!(serde_json::from_value::<ResearchRequest>(target).is_err());
        let mut port = request();
        port["targets"][1]["primary"]["side"] = json!("short");
        assert!(serde_json::from_value::<ResearchRequest>(port).is_err());
    }
}

#[cfg(test)]
mod portfolio_backtest_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn candidate(id: &str) -> Value {
        json!({
            "id":id,
            "primary_weights":{"on_true_bps":5_000,"on_false_bps":0},
            "secondary_weights":{"on_true_bps":4_000,"on_false_bps":0}
        })
    }

    fn walk_forward_request() -> Value {
        let mut source = request();
        // 400 native hourly bars = 280 train, three 40-bar holdout folds.
        source["primary"]["end_ms"] = json!(400_u64 * 3_600_000);
        source["secondary"]["end_ms"] = json!(400_u64 * 3_600_000);
        source["validation"] = json!({
            "kind":"expanding_walk_forward",
            "train_fraction_bps":7_000,
            "folds":3,
            "candidates":[candidate("balanced"),candidate("rotation")]
        });
        source["validation"]["candidates"][1]["primary_weights"]["on_true_bps"] = json!(6_000);
        source["validation"]["candidates"][1]["secondary_weights"]["on_true_bps"] = json!(3_000);
        source
    }

    pub(super) fn request() -> Value {
        let first = json!({
            "instrument":"BTC-USDT","timeframe_ms":3_600_000,
            "start_ms":0,"end_ms":3_600_000 * 20,
            "artifact_id":format!("sha256:{}", "a".repeat(64))
        });
        let mut second = first.clone();
        second["instrument"] = json!("ETH-USDT");
        second["artifact_id"] = json!(format!("sha256:{}", "b".repeat(64)));
        let graph = json!({
            "version":"okx.graph-signal/v1",
            "graph":{
                "version":"okx.market.composition/v1",
                "steps":[{"id":"positive","op":"greater_than","input":"close","threshold":0.0}],
                "result_steps":["positive"]
            },
            "signal_step":"positive","target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        json!({
            "action":"portfolio_backtest",
            "idempotency_key":"portfolio-001",
            "primary":first,
            "secondary":second,
            "primary_graph":graph,
            "secondary_graph":graph,
            "primary_weights":{"on_true_bps":4_000,"on_false_bps":0},
            "secondary_weights":{"on_true_bps":3_000,"on_false_bps":0},
            "rules":{"primary_lot_size":"0.00001","secondary_lot_size":"0.0001",
                     "min_notional_quote":"1"},
            "costs":{"maker_fee_bps":0.0,"taker_fee_bps":10.0,
                     "slippage_bps":2.0,"funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        })
    }

    #[test]
    fn typed_portfolio_request_roundtrips_and_exposure_states_are_distinct() {
        let source = request();
        let typed: ResearchRequest = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(typed.validate_portfolio_backtest(), Ok(()));
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(&typed).unwrap(), source);
        for (exposure, kind) in [
            (
                TargetExposureV1::SetWeights {
                    primary_bps: 4000,
                    secondary_bps: 3000,
                },
                "set_weights",
            ),
            (TargetExposureV1::NoTrade {}, "no_trade"),
            (
                TargetExposureV1::Unknown {
                    reason: "MISSING_BAR".into(),
                },
                "unknown",
            ),
        ] {
            let value = serde_json::to_value(&exposure).unwrap();
            assert_eq!(value["kind"], kind);
            assert_eq!(
                serde_json::from_value::<TargetExposureV1>(value).unwrap(),
                exposure
            );
        }
        let unknown_extra = json!({"kind":"no_trade","primary_bps":0});
        assert!(serde_json::from_value::<TargetExposureV1>(unknown_extra).is_err());
    }

    #[test]
    fn walk_forward_is_opt_in_and_preserves_legacy_request_serialization() {
        let legacy = request();
        let legacy_typed: ResearchRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert!(legacy_typed.valid());
        assert_eq!(serde_json::to_value(&legacy_typed).unwrap(), legacy);
        assert!(matches!(
            legacy_typed,
            ResearchRequest::PortfolioBacktest {
                validation: None,
                ..
            }
        ));

        let wire = walk_forward_request();
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(typed.validate_portfolio_backtest(), Ok(()));
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(&typed).unwrap(), wire);
        assert!(matches!(
            typed,
            ResearchRequest::PortfolioBacktest {
                validation: Some(PortfolioValidationSpec::ExpandingWalkForward { .. }),
                ..
            }
        ));
    }

    #[test]
    fn walk_forward_rejects_impossible_folds_candidate_overrides_and_budget() {
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut invalid_fraction = walk_forward_request();
        invalid_fraction["validation"]["train_fraction_bps"] = json!(4_999);
        cases.push(("TRAIN_FRACTION_INVALID", invalid_fraction));
        let mut invalid_folds = walk_forward_request();
        invalid_folds["validation"]["folds"] = json!(5);
        cases.push(("FOLDS_INVALID", invalid_folds));
        let mut empty = walk_forward_request();
        empty["validation"]["candidates"] = json!([]);
        cases.push(("CANDIDATES_LIMIT", empty));
        let mut duplicate = walk_forward_request();
        duplicate["validation"]["candidates"][1]["id"] = json!("balanced");
        cases.push(("CANDIDATE_ID_INVALID", duplicate));
        let mut reserved = walk_forward_request();
        reserved["validation"]["candidates"][0]["id"] = json!("base");
        cases.push(("CANDIDATE_ID_INVALID", reserved));
        let mut invalid_id = walk_forward_request();
        invalid_id["validation"]["candidates"][0]["id"] = json!("Unsafe.Name");
        cases.push(("CANDIDATE_ID_INVALID", invalid_id));
        let mut over_weight = walk_forward_request();
        over_weight["validation"]["candidates"][0]["primary_weights"]["on_true_bps"] = json!(9_000);
        over_weight["validation"]["candidates"][0]["secondary_weights"]["on_true_bps"] =
            json!(2_000);
        cases.push(("CANDIDATE_LEVERAGE_FORBIDDEN", over_weight));
        let mut duplicate_weights = walk_forward_request();
        duplicate_weights["validation"]["candidates"][1]["primary_weights"]["on_true_bps"] =
            json!(5_000);
        duplicate_weights["validation"]["candidates"][1]["secondary_weights"]["on_true_bps"] =
            json!(4_000);
        cases.push(("CANDIDATE_DUPLICATE_WEIGHTS", duplicate_weights));
        let mut same_as_base = walk_forward_request();
        same_as_base["validation"]["candidates"][0]["primary_weights"]["on_true_bps"] =
            json!(4_000);
        same_as_base["validation"]["candidates"][0]["secondary_weights"]["on_true_bps"] =
            json!(3_000);
        cases.push(("CANDIDATE_DUPLICATE_WEIGHTS", same_as_base));
        let mut small = walk_forward_request();
        small["primary"]["end_ms"] = json!(120_u64 * 3_600_000);
        small["secondary"]["end_ms"] = json!(120_u64 * 3_600_000);
        cases.push(("INSUFFICIENT_FOLD_GRID", small));
        let mut too_many = walk_forward_request();
        too_many["validation"]["candidates"] = json!(
            (0..8)
                .map(|i| candidate(&format!("alt{i}")))
                .collect::<Vec<_>>()
        );
        cases.push(("CANDIDATES_LIMIT", too_many));
        let mut excessive_work = walk_forward_request();
        excessive_work["primary"]["end_ms"] = json!(8_192_u64 * 3_600_000);
        excessive_work["secondary"]["end_ms"] = json!(8_192_u64 * 3_600_000);
        excessive_work["validation"]["folds"] = json!(4);
        excessive_work["validation"]["candidates"] = json!(
            (0..7)
                .map(|i| {
                    let mut value = candidate(&format!("alt{i}"));
                    value["primary_weights"]["on_true_bps"] = json!(5_000 + i);
                    value
                })
                .collect::<Vec<_>>()
        );
        cases.push(("WORK_LIMIT", excessive_work));
        let mut fee_overflow = walk_forward_request();
        fee_overflow["costs"]["taker_fee_bps"] = json!(9_995.0);
        cases.push(("STRESS_COST_LIMIT", fee_overflow));
        let mut slippage_overflow = walk_forward_request();
        slippage_overflow["costs"]["slippage_bps"] = json!(9_990.0);
        cases.push(("STRESS_COST_LIMIT", slippage_overflow));

        for (expected, wire) in cases {
            let typed: ResearchRequest = serde_json::from_value(wire).unwrap();
            let err = typed.validate_portfolio_backtest().unwrap_err();
            assert!(err.ends_with(expected), "expected {expected}, got {err}");
            assert!(!typed.valid());
        }
    }

    #[test]
    fn walk_forward_schema_rejects_injected_metadata_at_every_level() {
        let mut root = walk_forward_request();
        root["validation"]["selection_on_oos"] = json!(true);
        assert!(serde_json::from_value::<ResearchRequest>(root).is_err());

        let mut candidate = walk_forward_request();
        candidate["validation"]["candidates"][0]["target_orders"] = json!(["buy"]);
        assert!(serde_json::from_value::<ResearchRequest>(candidate).is_err());

        let mut invalid_kind = walk_forward_request();
        invalid_kind["validation"]["kind"] = json!("trade_live");
        assert!(serde_json::from_value::<ResearchRequest>(invalid_kind).is_err());
    }

    #[test]
    fn portfolio_rejects_malformed_budgets_grid_currencies_or_future_data() {
        type InvalidPortfolioCase = (&'static str, Box<dyn Fn(&mut Value)>);
        let cases: Vec<InvalidPortfolioCase> = vec![
            (
                "sources:EXACT_GRID_REQUIRED",
                Box::new(|v| v["secondary"]["start_ms"] = json!(3_600_000)),
            ),
            (
                "sources:QUOTE_CURRENCY_MISMATCH",
                Box::new(|v| v["secondary"]["instrument"] = json!("ETH-USDC")),
            ),
            (
                "sources:DUPLICATE",
                Box::new(|v| v["secondary"]["instrument"] = json!("BTC-USDT")),
            ),
            (
                "weights:LEVERAGE_FORBIDDEN",
                Box::new(|v| v["secondary_weights"]["on_true_bps"] = json!(7000)),
            ),
            (
                "primary_weights:OUT_OF_RANGE",
                Box::new(|v| v["primary_weights"]["on_true_bps"] = json!(10001)),
            ),
            (
                "rules.primary_lot_size:INVALID_DECIMAL",
                Box::new(|v| v["rules"]["primary_lot_size"] = json!("1e-8")),
            ),
            (
                "rules.secondary_lot_size:INVALID_DECIMAL",
                Box::new(|v| v["rules"]["secondary_lot_size"] = json!("0")),
            ),
            (
                "costs.taker_fee_bps:OUT_OF_RANGE",
                Box::new(|v| v["costs"]["taker_fee_bps"] = json!(-0.01)),
            ),
            (
                "costs.maker_fee_bps:MAKER_FEE_UNSUPPORTED",
                Box::new(|v| v["costs"]["maker_fee_bps"] = json!(1.0)),
            ),
            (
                "costs.slippage_bps:OUT_OF_RANGE",
                Box::new(|v| v["costs"]["slippage_bps"] = json!(10_000)),
            ),
            (
                "costs.slippage_bps:OUT_OF_RANGE",
                Box::new(|v| v["costs"]["slippage_bps"] = json!(9_999.1)),
            ),
            (
                "costs.funding_mode:UNSUPPORTED",
                Box::new(|v| v["costs"]["funding_mode"] = json!("observed")),
            ),
            (
                "data_mode:HISTORICAL_PUBLICATION_UNVERIFIED",
                Box::new(|v| v["data_mode"] = json!("historical_observed")),
            ),
            (
                "primary_graph:BOOLEAN_PROJECTION_REQUIRED",
                Box::new(|v| v["primary_graph"]["target_if_false"] = json!(-1)),
            ),
            (
                "secondary_graph:BOOLEAN_PROJECTION_REQUIRED",
                Box::new(|v| v["secondary_graph"]["missing"] = json!("flat")),
            ),
            (
                "sources:RESOURCE_LIMIT",
                Box::new(|v| {
                    let beyond = 8_193_u64 * 3_600_000;
                    v["primary"]["end_ms"] = json!(beyond);
                    v["secondary"]["end_ms"] = json!(beyond);
                }),
            ),
        ];
        for (expected, apply) in cases {
            let mut source = request();
            apply(&mut source);
            let typed: ResearchRequest = serde_json::from_value(source).unwrap();
            let reason = typed.validate_portfolio_backtest().unwrap_err();
            assert!(reason.ends_with(expected), "{expected}: got {reason}");
            assert!(!typed.valid());
        }
    }

    #[test]
    fn portfolio_schema_rejects_injected_authority_and_invalid_time_early() {
        for (field, value) in [
            ("account", json!("any")),
            ("trade", json!({"action":"execute"})),
            ("borrow", json!(true)),
            ("funding", json!(true)),
            ("margin", json!(1000)),
            ("size_heuristic", json!("unsafe")),
        ] {
            let mut source = request();
            source[field] = value;
            assert!(serde_json::from_value::<ResearchRequest>(source).is_err());
        }
        let mut source = request();
        source["secondary"]["artifact_id"] = json!("external_url");
        assert!(
            serde_json::from_value::<ResearchRequest>(source)
                .unwrap()
                .validate_portfolio_backtest()
                .is_err()
        );
    }
}

#[cfg(test)]
mod joint_gate_portfolio_backtest_contract_tests {
    use super::*;
    use serde_json::{Value, json};

    fn request() -> Value {
        let mut source = super::portfolio_backtest_contract_tests::request();
        source["action"] = json!("joint_gate_portfolio_backtest");
        // Public pin_dataset permits 30..=8192 bars; this fixture stays
        // physically reachable through the existing capture boundary.
        source["primary"]["end_ms"] = json!(40_u64 * 3_600_000);
        source["secondary"]["end_ms"] = json!(40_u64 * 3_600_000);
        source.as_object_mut().unwrap().remove("primary_weights");
        source.as_object_mut().unwrap().remove("secondary_weights");
        source["gate"] = json!("and");
        source["targets"] = json!({
            "on_true": { "primary_bps": 10_000, "secondary_bps": 0 },
            "on_false": { "primary_bps": 0, "secondary_bps": 10_000 }
        });
        source
    }

    #[test]
    fn joint_gate_portfolio_roundtrips_exact_typed_wire_and_allows_rotation() {
        let source = request();
        let parsed: ResearchRequest = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(parsed.validate_joint_gate_portfolio_backtest(), Ok(()));
        assert!(parsed.valid());
        assert_eq!(serde_json::to_value(&parsed).unwrap(), source);
        let ResearchRequest::JointGatePortfolioBacktest {
            gate,
            targets,
            primary_graph,
            secondary_graph,
            ..
        } = parsed
        else {
            panic!("wrong action");
        };
        assert_eq!(gate, JointBooleanGate::And);
        assert_eq!(targets.on_true.primary_bps, 10_000);
        assert_eq!(targets.on_false.secondary_bps, 10_000);
        assert_eq!(primary_graph.target_if_true, 1);
        assert_eq!(secondary_graph.target_if_false, 0);

        let mut or = source;
        or["gate"] = json!("or");
        let or: ResearchRequest = serde_json::from_value(or).unwrap();
        assert!(or.valid());

        let mut cash_residual = request();
        cash_residual["targets"]["on_true"] = json!({"primary_bps": 4_000, "secondary_bps": 3_000});
        cash_residual["targets"]["on_false"] = json!({"primary_bps": 0, "secondary_bps": 0});
        let cash_residual: ResearchRequest = serde_json::from_value(cash_residual).unwrap();
        assert!(cash_residual.valid());

        let mut maximum_grid = request();
        maximum_grid["primary"]["end_ms"] = json!(8_192_u64 * 3_600_000);
        maximum_grid["secondary"]["end_ms"] = json!(8_192_u64 * 3_600_000);
        let maximum_grid: ResearchRequest = serde_json::from_value(maximum_grid).unwrap();
        assert!(maximum_grid.valid());
    }

    #[test]
    fn joint_gate_portfolio_prequeue_rejects_invalid_economics_and_sources() {
        type CaseMutation = Box<dyn Fn(&mut Value)>;
        let cases: Vec<(&str, CaseMutation)> = vec![
            (
                "targets.on_true:OUT_OF_RANGE",
                Box::new(|v| v["targets"]["on_true"]["primary_bps"] = json!(10_001)),
            ),
            (
                "targets.on_false:OUT_OF_RANGE",
                Box::new(|v| v["targets"]["on_false"]["secondary_bps"] = json!(10_001)),
            ),
            (
                "targets.on_true:LEVERAGE_FORBIDDEN",
                Box::new(|v| v["targets"]["on_true"]["secondary_bps"] = json!(1)),
            ),
            (
                "targets.on_false:LEVERAGE_FORBIDDEN",
                Box::new(|v| v["targets"]["on_false"]["primary_bps"] = json!(1)),
            ),
            (
                "idempotency_key:INVALID",
                Box::new(|v| v["idempotency_key"] = json!("short")),
            ),
            (
                "sources:DUPLICATE",
                Box::new(|v| v["secondary"]["instrument"] = json!("BTC-USDT")),
            ),
            (
                "sources:DUPLICATE",
                Box::new(|v| {
                    v["secondary"]["artifact_id"] = v["primary"]["artifact_id"].clone();
                }),
            ),
            (
                "sources:QUOTE_CURRENCY_MISMATCH",
                Box::new(|v| v["secondary"]["instrument"] = json!("ETH-USDC")),
            ),
            (
                "sources:EXACT_GRID_REQUIRED",
                Box::new(|v| {
                    v["secondary"]["start_ms"] = json!(3_600_000);
                }),
            ),
            (
                "sources:EXACT_GRID_REQUIRED",
                Box::new(|v| v["secondary"]["timeframe_ms"] = json!(1_800_000)),
            ),
            (
                "sources:RESOURCE_LIMIT",
                Box::new(|v| {
                    let end = json!(29_u64 * 3_600_000);
                    v["primary"]["end_ms"] = end.clone();
                    v["secondary"]["end_ms"] = end;
                }),
            ),
            (
                "sources:RESOURCE_LIMIT",
                Box::new(|v| {
                    let end = json!(8_193_u64 * 3_600_000);
                    v["primary"]["end_ms"] = end.clone();
                    v["secondary"]["end_ms"] = end;
                }),
            ),
            (
                "rules.primary_lot_size:INVALID_DECIMAL",
                Box::new(|v| v["rules"]["primary_lot_size"] = json!("0")),
            ),
            (
                "costs.maker_fee_bps:MAKER_FEE_UNSUPPORTED",
                Box::new(|v| v["costs"]["maker_fee_bps"] = json!(1.0)),
            ),
            (
                "costs.slippage_bps:OUT_OF_RANGE",
                Box::new(|v| v["costs"]["slippage_bps"] = json!(10_000.0)),
            ),
            (
                "costs.funding_mode:UNSUPPORTED",
                Box::new(|v| v["costs"]["funding_mode"] = json!("observed")),
            ),
            (
                "data_mode:HISTORICAL_PUBLICATION_UNVERIFIED",
                Box::new(|v| v["data_mode"] = json!("historical_observed")),
            ),
            (
                "primary_graph:BOOLEAN_PROJECTION_REQUIRED",
                Box::new(|v| v["primary_graph"]["target_if_true"] = json!(0)),
            ),
            (
                "secondary_graph:BOOLEAN_PROJECTION_REQUIRED",
                Box::new(|v| v["secondary_graph"]["missing"] = json!("flat")),
            ),
        ];
        for (expected, change) in cases {
            let mut source = request();
            change(&mut source);
            let typed: ResearchRequest = serde_json::from_value(source).unwrap();
            let reason = typed.validate_joint_gate_portfolio_backtest().unwrap_err();
            assert!(reason.ends_with(expected), "{expected}: {reason}");
            assert!(!typed.valid(), "invalid request admitted: {expected}");
        }
    }

    #[test]
    fn joint_gate_portfolio_rejects_untyped_and_authority_overrides_on_deserialization() {
        for field in [
            "account",
            "live",
            "order",
            "borrow",
            "margin",
            "validation",
            "join",
        ] {
            let mut source = request();
            source[field] = json!(true);
            assert!(
                serde_json::from_value::<ResearchRequest>(source).is_err(),
                "{field}"
            );
        }
        for nested in ["on_true", "on_false"] {
            let mut source = request();
            source["targets"][nested]["short_bps"] = json!(1);
            assert!(
                serde_json::from_value::<ResearchRequest>(source).is_err(),
                "{nested}"
            );
        }
        for value in [json!("xor"), json!({"kind":"and"})] {
            let mut source = request();
            source["gate"] = value;
            assert!(serde_json::from_value::<ResearchRequest>(source).is_err());
        }
        for value in [json!(-1), json!(65_536), json!(1.5), json!("5000")] {
            let mut source = request();
            source["targets"]["on_true"]["primary_bps"] = value;
            assert!(serde_json::from_value::<ResearchRequest>(source).is_err());
        }
        let mut source = request();
        source["targets"]["on_true"]
            .as_object_mut()
            .unwrap()
            .remove("primary_bps");
        assert!(serde_json::from_value::<ResearchRequest>(source).is_err());
    }
}

#[cfg(test)]
mod graph_grid_proof_contract_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_source_only_no_reselection_or_financial_authority() {
        let wire = json!({
            "action":"graph_grid_proof",
            "idempotency_key":"grid_proof_test",
            "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}", "b".repeat(64))}
        });
        let typed: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(typed.valid());
        assert_eq!(serde_json::to_value(typed).unwrap(), wire);
        let mut bad = wire.clone();
        bad["source"]["result_id"] = json!("sha256:wrong");
        assert!(
            !serde_json::from_value::<ResearchRequest>(bad)
                .unwrap()
                .valid()
        );
        for forbidden in [
            "variants",
            "costs",
            "trading_authority",
            "budget",
            "selection",
        ] {
            let mut bad = wire.clone();
            bad[forbidden] = json!(true);
            assert!(serde_json::from_value::<ResearchRequest>(bad).is_err());
        }
    }
}
