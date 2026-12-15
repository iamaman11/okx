//! Stable, serializable strategy requests; no operator implementation belongs here.
//! Research owns this schema and its parameter validation.
use crate::named_graph::Unit;
use serde::{Deserialize, Serialize};

pub const BREAKOUT_STRATEGY_ID: &str = "close_breakout_v1";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct EmaParameters {
    pub fast: usize,
    pub slow: usize,
}
impl EmaParameters {
    pub fn validate(self) -> Result<Self, String> {
        if self.fast < 1 || self.fast >= self.slow || self.slow > 1000 {
            Err("EMA requires 1 <= fast < slow <= 1000".into())
        } else {
            Ok(self)
        }
    }
}

/// Legacy typed parameters are retained for wire compatibility. New operators
/// use the open graph envelope, which does not enumerate them in the Agent.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct BreakoutParameters {
    pub lookback: usize,
}
impl BreakoutParameters {
    pub fn validate(self) -> Result<Self, String> {
        if !(2..=1000).contains(&self.lookback) {
            Err("BREAKOUT_LOOKBACK_OUT_OF_RANGE:2..1000".into())
        } else {
            Ok(self)
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
pub enum StrategyParameters {
    Ema(EmaParameters),
    Breakout(BreakoutParameters),
}
impl From<EmaParameters> for StrategyParameters {
    fn from(value: EmaParameters) -> Self {
        Self::Ema(value)
    }
}
impl From<BreakoutParameters> for StrategyParameters {
    fn from(value: BreakoutParameters) -> Self {
        Self::Breakout(value)
    }
}
impl StrategyParameters {
    pub fn warmup_for(self, strategy_id: &str) -> Result<usize, String> {
        match (strategy_id, self) {
            (BREAKOUT_STRATEGY_ID, Self::Breakout(p)) => Ok(p.validate()?.lookback),
            ("ema_cross_v1" | "ema_momentum_confirm_v1", Self::Ema(p)) => Ok(p.validate()?.slow),
            ("close_momentum", Self::Ema(p)) => {
                p.validate()?;
                Ok(1)
            }
            ("two_bar_momentum", Self::Ema(p)) => {
                p.validate()?;
                Ok(2)
            }
            ("no_trade", Self::Ema(p)) => {
                p.validate()?;
                Ok(0)
            }
            (
                BREAKOUT_STRATEGY_ID
                | "ema_cross_v1"
                | "ema_momentum_confirm_v1"
                | "close_momentum"
                | "two_bar_momentum"
                | "no_trade",
                _,
            ) => Err("STRATEGY_PARAMETERS_MISMATCH".into()),
            _ => Err("UNSUPPORTED_STRATEGY".into()),
        }
    }
}

/// The old closed composition wire format is frozen here. Execution and
/// compiler behavior are exclusively implemented by okx-strategy-core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompositionRequest {
    pub version: String,
    pub steps: Vec<SeriesStep>,
    pub result_steps: Vec<String>,
}

impl CompositionRequest {
    /// A bounded causal study shape, not a compiled or type-checked graph.
    /// Study-specific validation and the original QueryPlan compiler still
    /// own their respective admission checks and diagnostic reasons.
    pub(crate) fn valid_causal_study_shape(&self, max_projections: usize) -> bool {
        self.version == "okx.market.composition/v1"
            && (1..=32).contains(&self.steps.len())
            && (1..=max_projections).contains(&self.result_steps.len())
            && self
                .steps
                .iter()
                .all(|step| step.op != SeriesOp::ForwardReturnLabel)
    }
}

pub const EVENT_STUDY_VERSION: &str = "okx.research.event-study/v1";

/// A descriptive condition and an independent future endpoint outcome.
/// The graph must project exactly one causal Boolean/Event. No target,
/// missing-position policy, execution costs or trading authority belong here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventStudySpec {
    pub version: String,
    pub graph: CompositionRequest,
    pub horizon_bars: u16,
}

pub const HYPOTHESIS_OUTCOME_VERSION: &str = "okx.research.hypothesis-outcome/v1";

/// A future label is deliberately not a SeriesOp: it cannot be an input
/// to the causal feature graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FutureOutcome {
    TerminalReturn,
    MaximumUpwardExcursion,
    MaximumDownwardExcursion,
    ClosePathDrawdown,
    FirstLevelCrossing {
        direction: ThresholdDirection,
        threshold_bps: u32,
    },
}

/// The split is a fixed closed timestamp, not a random row partition or
/// a percentage recomputed after missing observations are discarded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisOutcomeSpec {
    pub version: String,
    pub horizon_bars: u16,
    pub train_end_closed_ms: u64,
    pub outcome: FutureOutcome,
    /// Optional frozen chronological robustness partition of the holdout.
    #[serde(
        default,
        deserialize_with = "deserialize_hypothesis_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub holdout_periods: Option<u8>,
    /// Absolute contrast of interest, in basis points of ratio or probability.
    #[serde(
        default,
        deserialize_with = "deserialize_hypothesis_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub minimum_effect_bps: Option<u32>,
}

// Absence is allowed; explicit null is not a typed integer.
pub(crate) fn deserialize_hypothesis_optional<'de, D, T>(
    deserializer: D,
) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl HypothesisOutcomeSpec {
    pub fn validate_minimum_effect(&self) -> Result<(), String> {
        if self.minimum_effect_bps.is_some_and(|bps| {
            bps == 0
                || (matches!(self.outcome, FutureOutcome::FirstLevelCrossing { .. })
                    && bps > 10_000)
        }) {
            return Err("hypothesis.outcome.minimum_effect_bps:INVALID_THRESHOLD".into());
        }
        Ok(())
    }

    /// Equal-grid contiguous periods; no boundary depends on outcomes.
    pub fn holdout_windows(
        &self,
        start_ms: u64,
        end_ms: u64,
        timeframe_ms: u64,
    ) -> Result<Vec<(u64, u64)>, String> {
        let Some(count) = self.holdout_periods else {
            return Ok(Vec::new());
        };
        let split = self.train_end_closed_ms;
        if !(2..=4).contains(&count)
            || timeframe_ms == 0
            || split <= start_ms
            || split >= end_ms
            || !split.is_multiple_of(timeframe_ms)
            || !end_ms.is_multiple_of(timeframe_ms)
        {
            return Err("hypothesis.outcome.holdout_periods:INVALID_GRID_OR_COUNT".into());
        }
        let bars = (end_ms - split) / timeframe_ms;
        let count = u64::from(count);
        if bars > 10_000 || bars / count <= u64::from(self.horizon_bars) {
            return Err("hypothesis.outcome.holdout_periods:INSUFFICIENT_COMPLETE_HORIZONS".into());
        }
        let boundary = |index| split + (bars * index / count) * timeframe_ms;
        Ok((0..count)
            .map(|index| (boundary(index), boundary(index + 1)))
            .collect())
    }
}

pub const GRAPH_SIGNAL_VERSION: &str = "okx.graph-signal/v1";
pub const GRAPH_FRAGMENT_VERSION: &str = "okx.graph-fragment/v1";
pub const MAX_GRAPH_GRID_VARIANTS: usize = 100;
pub const MAX_GRAPH_GRID_OVERRIDES: usize = 8;

/// A graph decision is an instruction about a target position, not an order.
/// Keep Hold distinct from an explicit Flat target: replay costs differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphPosition {
    Flat,
    Long,
    Short,
}

impl TryFrom<i8> for GraphPosition {
    type Error = &'static str;

    fn try_from(value: i8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Flat),
            1 => Ok(Self::Long),
            -1 => Ok(Self::Short),
            _ => Err("graph_signal:INVALID_TARGET_POSITION"),
        }
    }
}

impl From<GraphPosition> for i8 {
    fn from(value: GraphPosition) -> Self {
        match value {
            GraphPosition::Flat => 0,
            GraphPosition::Long => 1,
            GraphPosition::Short => -1,
        }
    }
}

/// Research-owned causal action. Missing data can mean Hold, but Flat is an
/// actual target that changes the position at the next eligible bar open.
/// This new optional decision wire does not change GraphSignalSpec v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "position",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GraphAction {
    Hold,
    SetTarget(GraphPosition),
}

/// Research-only, versioned recipe for interpreting a causal graph as a
/// desired position. The graph compiler and executor remain in their existing
/// owners; the protocol contains data and bounded structural checks only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSignalSpec {
    pub version: String,
    pub graph: CompositionRequest,
    pub signal_step: String,
    pub target_if_true: i8,
    pub target_if_false: i8,
    pub missing: MissingSignalPolicy,
}

/// An inline, content-addressed and versioned reusable graph fragment. The
/// caller carries the same immutable snapshot across independently submitted
/// experiments: this does not create an unbounded server-side graph registry.
/// Research verifies the digest of the canonical serialized `steps` before
/// accepting work; structural validation additionally binds every step to the
/// supplied graph template.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphFragment {
    pub version: String,
    pub content_sha256: String,
    pub steps: Vec<SeriesStep>,
}

impl GraphFragment {
    pub fn validate_structure(&self, template: &GraphSignalSpec) -> Result<(), String> {
        if self.version != GRAPH_FRAGMENT_VERSION {
            return Err("graph_fragment.version:UNSUPPORTED".into());
        }
        let Some(hex) = self.content_sha256.strip_prefix("sha256:") else {
            return Err("graph_fragment.content_sha256:INVALID".into());
        };
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("graph_fragment.content_sha256:INVALID".into());
        }
        if self.steps.is_empty() || self.steps.len() > template.graph.steps.len() {
            return Err("graph_fragment.steps:INVALID_COUNT".into());
        }
        let mut indices = std::collections::BTreeSet::new();
        for step in &self.steps {
            let Some(index) = template.graph.steps.iter().position(|item| item == step) else {
                return Err("graph_fragment.steps:TEMPLATE_MISMATCH".into());
            };
            if !indices.insert(index) {
                return Err("graph_fragment.steps:DUPLICATE".into());
            }
        }
        Ok(())
    }
}

/// One finite, typed parameter substitution. The compiler retains ownership
/// of all unit/type/work checks after a variant is instantiated.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphParameterValue {
    Period { value: u16 },
    QuantileBps { value: u16 },
    Threshold { value: f64 },
    Factor { value: f64 },
}

impl GraphParameterValue {
    fn field(self) -> &'static str {
        match self {
            Self::Period { .. } => "period",
            Self::QuantileBps { .. } => "quantile_bps",
            Self::Threshold { .. } => "threshold",
            Self::Factor { .. } => "factor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphParameterOverride {
    pub step_id: String,
    pub parameter: GraphParameterValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphVariant {
    pub id: String,
    pub overrides: Vec<GraphParameterOverride>,
}

impl GraphVariant {
    /// Only already-declared scalar parameters can vary. No operations, data
    /// sources, dependencies, or signal semantics may be patched through the
    /// request, and a malformed variant never becomes a partially valid graph.
    pub fn instantiate(&self, template: &GraphSignalSpec) -> Result<GraphSignalSpec, String> {
        if !valid_step_id(&self.id) {
            return Err("graph_grid.variant.id:INVALID_ID".into());
        }
        if !(1..=MAX_GRAPH_GRID_OVERRIDES).contains(&self.overrides.len()) {
            return Err("graph_grid.variant.overrides:INVALID_COUNT".into());
        }
        let mut graph = template.clone();
        let mut changed = std::collections::BTreeSet::new();
        for parameter in &self.overrides {
            if !valid_step_id(&parameter.step_id) {
                return Err("graph_grid.variant.override.step_id:INVALID_ID".into());
            }
            if !changed.insert((parameter.step_id.as_str(), parameter.parameter.field())) {
                return Err("graph_grid.variant.override:DUPLICATE".into());
            }
            let Some(step) = graph
                .graph
                .steps
                .iter_mut()
                .find(|step| step.id == parameter.step_id)
            else {
                return Err("graph_grid.variant.override.step_id:UNKNOWN".into());
            };
            match parameter.parameter {
                GraphParameterValue::Period { value } if step.period.is_some() => {
                    step.period = Some(value);
                }
                GraphParameterValue::QuantileBps { value }
                    if step.op == SeriesOp::RollingQuantile
                        && step.quantile_bps.is_some()
                        && value <= 10_000 =>
                {
                    step.quantile_bps = Some(value);
                }
                GraphParameterValue::Threshold { value }
                    if step.threshold.is_some() && value.is_finite() =>
                {
                    step.threshold = Some(value);
                }
                GraphParameterValue::Factor { value }
                    if step.factor.is_some() && value.is_finite() =>
                {
                    step.factor = Some(value);
                }
                _ => return Err("graph_grid.variant.override:INCOMPATIBLE_PARAMETER".into()),
            }
        }
        graph
            .validate_structure()
            .map_err(|reason| format!("graph_grid.variant:{reason}"))?;
        Ok(graph)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingSignalPolicy {
    /// No implicit position change when the input is unavailable.
    Hold,
    /// Explicitly flatten an unknown signal; the choice is in the artifact.
    Flat,
}

impl GraphSignalSpec {
    /// Reject oversized or obviously unsafe envelopes before allocating a job.
    /// The checked graph compiler performs unit, reference, and cost analysis.
    pub fn valid_structure(&self) -> bool {
        self.validate_structure().is_ok()
    }

    /// Bounded field paths and stable codes; no user-controlled text escapes
    /// into a public error. The same validator owns `valid_structure` and
    /// Research admission, so the two paths cannot drift.
    pub fn validate_structure(&self) -> Result<(), String> {
        if self.version != GRAPH_SIGNAL_VERSION {
            return Err("graph_signal.version:UNSUPPORTED".into());
        }
        if self.graph.version != "okx.market.composition/v1" {
            return Err("graph_signal.graph.version:UNSUPPORTED".into());
        }
        if !(1..=32).contains(&self.graph.steps.len()) {
            return Err("graph_signal.graph.steps:INVALID_COUNT".into());
        }
        if !(1..=14).contains(&self.graph.result_steps.len()) {
            return Err("graph_signal.graph.result_steps:INVALID_COUNT".into());
        }
        if !valid_step_id(&self.signal_step) {
            return Err("graph_signal.signal_step:INVALID_ID".into());
        }
        for (index, id) in self.graph.result_steps.iter().enumerate() {
            if !valid_step_id(id) {
                return Err(format!(
                    "graph_signal.graph.result_steps[{index}]:INVALID_ID"
                ));
            }
        }
        if !self.graph.result_steps.contains(&self.signal_step) {
            return Err("graph_signal.signal_step:UNPROJECTED".into());
        }
        for (index, step) in self.graph.steps.iter().enumerate() {
            if !valid_step_id(&step.id) {
                return Err(format!("graph_signal.graph.steps[{index}].id:INVALID_ID"));
            }
            if !valid_source_ref(&step.input) {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].input:INVALID_REFERENCE"
                ));
            }
            if step
                .other
                .as_deref()
                .is_some_and(|other| !valid_source_ref(other))
            {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].other:INVALID_REFERENCE"
                ));
            }
            if step
                .when
                .as_deref()
                .is_some_and(|when| !valid_step_id(when))
            {
                return Err(format!("graph_signal.graph.steps[{index}].when:INVALID_ID"));
            }
            if step
                .period
                .is_some_and(|period| !(1..=1000).contains(&period))
            {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].period:OUT_OF_RANGE"
                ));
            }
            if step.quantile_bps.is_some_and(|quantile| quantile > 10_000) {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].quantile_bps:OUT_OF_RANGE"
                ));
            }
            if step
                .threshold
                .is_some_and(|threshold| !threshold.is_finite())
            {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].threshold:NONFINITE"
                ));
            }
            if step.op == SeriesOp::ForwardReturnLabel {
                return Err(format!(
                    "graph_signal.graph.steps[{index}].op:FORWARD_LABEL_FORBIDDEN"
                ));
            }
        }
        if !(-1..=1).contains(&self.target_if_true) {
            return Err("graph_signal.target_if_true:INVALID_POSITION".into());
        }
        if !(-1..=1).contains(&self.target_if_false) {
            return Err("graph_signal.target_if_false:INVALID_POSITION".into());
        }
        Ok(())
    }
}

fn valid_step_id(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_')
}

fn valid_source_ref(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'_')
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesStep {
    pub id: String,
    pub op: SeriesOp,
    /// Source name or the ID of a previously compiled step.
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u16>,
    /// Deterministic quantile in basis points (0=min, 10_000=max), only for
    /// `rolling_quantile`; no implicit floating-point percentile parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantile_bps: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Finite, dimensionless multiplier for `scale_series` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesOp {
    ReturnsSeries,
    LogReturnsSeries,
    RollingMean,
    RollingSum,
    RollingMax,
    RollingMin,
    RollingRange,
    RollingQuantile,
    RollingFrequency,
    RollingPearson,
    RollingBeta,
    RollingZscore,
    RollingStddev,
    EmaSeries,
    WilderSeries,
    ScaleSeries,
    AddSeries,
    SubtractSeries,
    DivideSeries,
    MultiplySeries,
    AbsSeries,
    SignSeries,
    LogSeries,
    ExpSeries,
    SqrtSeries,
    And,
    Or,
    Not,
    IfElse,
    Lag,
    GreaterThan,
    GreaterThanSeries,
    LessThan,
    LessThanSeries,
    RisingEdge,
    FallingEdge,
    Cooldown,
    ForwardReturnLabel,
}

impl SeriesOp {
    /// The finite protocol catalog. Both Research capabilities and the
    /// compiled operator contracts enumerate this list; there is no worker-
    /// maintained second inventory of spellings or supported operations.
    pub const ALL: [Self; 38] = [
        Self::ReturnsSeries,
        Self::LogReturnsSeries,
        Self::RollingMean,
        Self::RollingSum,
        Self::RollingMax,
        Self::RollingMin,
        Self::RollingRange,
        Self::RollingQuantile,
        Self::RollingFrequency,
        Self::RollingPearson,
        Self::RollingBeta,
        Self::RollingZscore,
        Self::RollingStddev,
        Self::EmaSeries,
        Self::WilderSeries,
        Self::ScaleSeries,
        Self::AddSeries,
        Self::SubtractSeries,
        Self::DivideSeries,
        Self::MultiplySeries,
        Self::AbsSeries,
        Self::SignSeries,
        Self::LogSeries,
        Self::ExpSeries,
        Self::SqrtSeries,
        Self::And,
        Self::Or,
        Self::Not,
        Self::IfElse,
        Self::Lag,
        Self::GreaterThan,
        Self::GreaterThanSeries,
        Self::LessThan,
        Self::LessThanSeries,
        Self::RisingEdge,
        Self::FallingEdge,
        Self::Cooldown,
        Self::ForwardReturnLabel,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn causal_study_shape_preserves_original_limits_and_forward_label_refusal() {
        let graph: CompositionRequest = serde_json::from_value(serde_json::json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"}],
            "result_steps":["ret"]
        }))
        .unwrap();
        assert!(graph.valid_causal_study_shape(1));
        assert!(graph.valid_causal_study_shape(14));
        assert!(!graph.valid_causal_study_shape(0));
        let mut changed = graph.clone();
        changed.result_steps = vec!["ret".into(); 14];
        assert!(changed.valid_causal_study_shape(14));
        assert!(!changed.valid_causal_study_shape(1));
        changed.result_steps.push("ret".into());
        assert!(!changed.valid_causal_study_shape(14));
        changed = graph.clone();
        changed.steps = vec![graph.steps[0].clone(); 32];
        assert!(changed.valid_causal_study_shape(1));
        changed.steps.push(graph.steps[0].clone());
        assert!(!changed.valid_causal_study_shape(1));
        changed = graph.clone();
        changed.steps[0].op = SeriesOp::ForwardReturnLabel;
        assert!(!changed.valid_causal_study_shape(14));
        changed = graph.clone();
        changed.steps.clear();
        assert!(!changed.valid_causal_study_shape(1));
        changed = graph.clone();
        changed.result_steps.clear();
        assert!(!changed.valid_causal_study_shape(1));
        changed = graph;
        changed.version = "unsupported".into();
        assert!(!changed.valid_causal_study_shape(1));
    }

    #[test]
    fn graph_actions_preserve_hold_vs_flat_as_closed_operation_owned_wire() {
        for (action, wire) in [
            (GraphAction::Hold, serde_json::json!({"action":"hold"})),
            (
                GraphAction::SetTarget(GraphPosition::Flat),
                serde_json::json!({"action":"set_target","position":"flat"}),
            ),
            (
                GraphAction::SetTarget(GraphPosition::Long),
                serde_json::json!({"action":"set_target","position":"long"}),
            ),
            (
                GraphAction::SetTarget(GraphPosition::Short),
                serde_json::json!({"action":"set_target","position":"short"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(action).unwrap(), wire);
            assert_eq!(serde_json::from_value::<GraphAction>(wire).unwrap(), action);
        }
        assert_ne!(
            GraphAction::Hold,
            GraphAction::SetTarget(GraphPosition::Flat)
        );
    }

    #[test]
    fn graph_positions_reject_unknown_numeric_targets_and_action_variants() {
        for (value, position) in [
            (-1, GraphPosition::Short),
            (0, GraphPosition::Flat),
            (1, GraphPosition::Long),
        ] {
            assert_eq!(GraphPosition::try_from(value), Ok(position));
            assert_eq!(i8::from(position), value);
        }
        for invalid in [i8::MIN, -2, 2, i8::MAX] {
            assert_eq!(
                GraphPosition::try_from(invalid),
                Err("graph_signal:INVALID_TARGET_POSITION")
            );
        }
        for invalid in [
            serde_json::json!({"action":"unknown"}),
            serde_json::json!({"action":"set_target","position":"unknown"}),
            serde_json::json!({"action":"set_target"}),
            serde_json::json!({"action":"set_target","position":2}),
            serde_json::json!({"action":"hold","unexpected":true}),
        ] {
            assert!(serde_json::from_value::<GraphAction>(invalid).is_err());
        }
    }

    #[test]
    fn legacy_wire_remains_unchanged_without_linking_math() {
        let request: CompositionRequest = serde_json::from_value(serde_json::json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"returns","op":"returns_series","input":"close"}],
            "result_steps":["returns"]
        }))
        .unwrap();
        assert_eq!(request.steps[0].op, SeriesOp::ReturnsSeries);
        assert_eq!(
            serde_json::to_value(request).unwrap()["steps"][0]["op"],
            "returns_series"
        );
        assert_eq!(
            StrategyParameters::Ema(EmaParameters { fast: 2, slow: 5 }).warmup_for("ema_cross_v1"),
            Ok(5)
        );
    }

    #[test]
    fn quantile_parameter_is_typed_and_can_only_override_an_existing_quantile() {
        let graph: GraphSignalSpec = serde_json::from_value(serde_json::json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"upper","op":"rolling_quantile","input":"close",
                    "period":20,"quantile_bps":7500},
                {"id":"entry","op":"greater_than_series","input":"close","other":"upper"}
            ],"result_steps":["entry"]},
            "signal_step":"entry","target_if_true":1,"target_if_false":0,"missing":"hold"
        }))
        .unwrap();
        let variant: GraphVariant = serde_json::from_value(serde_json::json!({
            "id":"p90","overrides":[{"step_id":"upper",
                "parameter":{"kind":"quantile_bps","value":9000}}]
        }))
        .unwrap();
        let updated = variant.instantiate(&graph).unwrap();
        assert_eq!(updated.graph.steps[0].quantile_bps, Some(9000));
        assert_eq!(graph.graph.steps[0].quantile_bps, Some(7500));
        assert_eq!(updated.graph.steps[1].quantile_bps, None);
        assert_eq!(SeriesOp::ALL.len(), 38);

        let mut invalid = graph.clone();
        invalid.graph.steps[0].quantile_bps = Some(10_001);
        assert_eq!(
            invalid.validate_structure().unwrap_err(),
            "graph_signal.graph.steps[0].quantile_bps:OUT_OF_RANGE"
        );
        let wrong_step: GraphVariant = serde_json::from_value(serde_json::json!({
            "id":"invalid","overrides":[{"step_id":"entry",
                "parameter":{"kind":"quantile_bps","value":4000}}]
        }))
        .unwrap();
        assert_eq!(
            wrong_step.instantiate(&graph).unwrap_err(),
            "graph_grid.variant.override:INCOMPATIBLE_PARAMETER"
        );
        let excessive: GraphVariant = serde_json::from_value(serde_json::json!({
            "id":"invalid","overrides":[{"step_id":"upper",
                "parameter":{"kind":"quantile_bps","value":10_001}}]
        }))
        .unwrap();
        assert_eq!(
            excessive.instantiate(&graph).unwrap_err(),
            "graph_grid.variant.override:INCOMPATIBLE_PARAMETER"
        );
    }

    #[test]
    fn graph_signal_wire_is_strict_versioned_and_causal_before_job_admission() {
        let wire = serde_json::json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph":{
                "version":"okx.market.composition/v1",
                "steps":[
                    {"id":"returns","op":"returns_series","input":"close"},
                    {"id":"rise","op":"greater_than","input":"returns","threshold":0.0}
                ],
                "result_steps":["rise"]
            },
            "signal_step":"rise","target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        let graph: GraphSignalSpec = serde_json::from_value(wire.clone()).unwrap();
        assert!(graph.valid_structure());
        assert!(graph.validate_structure().is_ok());
        assert_eq!(serde_json::to_value(&graph).unwrap(), wire);

        for (field, bad, expected) in [
            (
                "version",
                serde_json::json!("unknown"),
                "graph_signal.version:UNSUPPORTED",
            ),
            (
                "signal_step",
                serde_json::json!("missing"),
                "graph_signal.signal_step:UNPROJECTED",
            ),
            (
                "target_if_true",
                serde_json::json!(2),
                "graph_signal.target_if_true:INVALID_POSITION",
            ),
            (
                "target_if_false",
                serde_json::json!(-2),
                "graph_signal.target_if_false:INVALID_POSITION",
            ),
        ] {
            let mut changed = wire.clone();
            changed[field] = bad;
            let spec: GraphSignalSpec = serde_json::from_value(changed).unwrap();
            assert!(!spec.valid_structure(), "{field}");
            assert_eq!(spec.validate_structure().unwrap_err(), expected, "{field}");
        }
        let mut unknown = wire.clone();
        unknown["unexpected"] = serde_json::json!("forbidden");
        assert!(serde_json::from_value::<GraphSignalSpec>(unknown).is_err());

        let mut future = wire.clone();
        future["graph"]["steps"][1]["op"] = serde_json::json!("forward_return_label");
        let future: GraphSignalSpec = serde_json::from_value(future).unwrap();
        assert!(!future.valid_structure());
        assert_eq!(
            future.validate_structure().unwrap_err(),
            "graph_signal.graph.steps[1].op:FORWARD_LABEL_FORBIDDEN"
        );

        let mut oversized = wire;
        oversized["graph"]["steps"] = serde_json::json!(vec![
            serde_json::json!({"id":"a","op":"returns_series","input":"close"});
            33
        ]);
        let oversized: GraphSignalSpec = serde_json::from_value(oversized).unwrap();
        assert!(!oversized.valid_structure());
        assert_eq!(
            oversized.validate_structure().unwrap_err(),
            "graph_signal.graph.steps:INVALID_COUNT"
        );
    }

    #[test]
    fn graph_signal_reports_indexed_fields_without_echoing_user_input() {
        let base = serde_json::json!({
            "version":GRAPH_SIGNAL_VERSION,
            "graph":{"version":"okx.market.composition/v1","steps":[
                {"id":"gain","op":"returns_series","input":"close"},
                {"id":"signal","op":"greater_than","input":"gain","threshold":0.0}
            ],"result_steps":["signal"]},
            "signal_step":"signal","target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        for (pointer, bad, expected) in [
            (
                "/graph/version",
                serde_json::json!("future"),
                "graph_signal.graph.version:UNSUPPORTED",
            ),
            (
                "/graph/steps/0/id",
                serde_json::json!("Invalid/ID"),
                "graph_signal.graph.steps[0].id:INVALID_ID",
            ),
            (
                "/graph/steps/0/input",
                serde_json::json!("close/private/value"),
                "graph_signal.graph.steps[0].input:INVALID_REFERENCE",
            ),
            (
                "/graph/steps/1/threshold",
                serde_json::json!(0),
                "graph_signal.graph.steps[1].threshold:NONFINITE",
            ),
            (
                "/graph/result_steps/0",
                serde_json::json!("Bad ID"),
                "graph_signal.graph.result_steps[0]:INVALID_ID",
            ),
        ] {
            let mut wire = base.clone();
            *wire.pointer_mut(pointer).unwrap() = bad;
            let mut spec: GraphSignalSpec = serde_json::from_value(wire).unwrap();
            if pointer.ends_with("/threshold") {
                // JSON cannot carry NaN/Inf; exercise the Rust-typed caller.
                spec.graph.steps[1].threshold = Some(f64::INFINITY);
            }
            assert_eq!(
                spec.validate_structure().unwrap_err(),
                expected,
                "{pointer}"
            );
        }
        let mut spec: GraphSignalSpec = serde_json::from_value(base).unwrap();
        spec.graph.steps[1].period = Some(0);
        assert_eq!(
            spec.validate_structure().unwrap_err(),
            "graph_signal.graph.steps[1].period:OUT_OF_RANGE"
        );
        spec.graph.steps[1].period = None;
        spec.graph.steps[1].other = Some("bad/ref".into());
        assert_eq!(
            spec.validate_structure().unwrap_err(),
            "graph_signal.graph.steps[1].other:INVALID_REFERENCE"
        );
        spec.graph.steps[1].other = None;
        spec.graph.steps[1].when = Some("bad/when".into());
        assert_eq!(
            spec.validate_structure().unwrap_err(),
            "graph_signal.graph.steps[1].when:INVALID_ID"
        );
    }
}

/// Unit constraints are finite Rust variants, not caller-supplied strings.
/// The compiler resolves each constraint against the actual `Unit` of every
/// parent. Serialized names are discovery data, never admission authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesUnitRule {
    Price,
    Ratio,
    Boolean,
    BooleanOrEvent,
    CausalNumeric,
    PriceOrContractsOrNativeVolume,
    PriceOrRatioOrContractsOrNativeVolumeOrCoefficient,
    NumericOrBoolean,
    PriceOrRatioOrNativeVolumeOrCoefficient,
    CausalSeries,
    SameAsInput,
    Coefficient,
    Event,
    OutcomeRatio,
}

/// Admission locations are constructed by the compiler, never parsed from
/// diagnostic strings or populated with arbitrary caller field names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionField {
    Id,
    Input,
    Other,
    When,
    Period,
    Threshold,
    Factor,
    QuantileBps,
}

impl CompositionField {
    fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Input => "input",
            Self::Other => "other",
            Self::When => "when",
            Self::Period => "period",
            Self::Threshold => "threshold",
            Self::Factor => "factor",
            Self::QuantileBps => "quantile_bps",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompositionLocation {
    Graph,
    Version,
    Steps,
    Results,
    Step {
        index: usize,
        field: Option<CompositionField>,
    },
    Result {
        index: usize,
    },
}

impl std::fmt::Display for CompositionLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Graph => f.write_str("composition"),
            Self::Version => f.write_str("composition.version"),
            Self::Steps => f.write_str("composition.steps"),
            Self::Results => f.write_str("composition.result_steps"),
            Self::Step { index, field } => {
                write!(f, "composition.steps[{index}]")?;
                if let Some(field) = field {
                    write!(f, ".{}", field.name())?;
                }
                Ok(())
            }
            Self::Result { index } => write!(f, "composition.result_steps[{index}]"),
        }
    }
}

/// Exact admission facts. The expected rule is the actual registry predicate,
/// not an approximate human-readable unit label. Raw input references are
/// intentionally excluded from serialized diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "reason_code",
    rename_all = "SCREAMING_SNAKE_CASE",
    deny_unknown_fields
)]
pub enum CompositionFailureReason {
    Unsupported,
    CountLimit,
    CellsOverflow,
    CellsLimit,
    Invalid,
    Duplicate,
    UnknownOrForwardStep,
    Unexpected,
    FiniteRequired,
    QuantileRequired,
    Required,
    UnitMismatch {
        expected_rule: SeriesUnitRule,
        #[serde(skip_serializing_if = "Option::is_none")]
        same_as: Option<Unit>,
        actual_unit: Unit,
    },
    DepthLimit,
    InvalidPeriod {
        minimum: u16,
        maximum: u16,
        actual: Option<u16>,
    },
    RequiredBoolean,
    RequiredEvent,
    WorkOverflow,
    WorkLimit,
    InvalidReference,
    SourceCellsLimit,
    SourceUnavailable,
    UnusedPort,
    UnboundDimensionalPort {
        actual_unit: Unit,
    },
}

impl CompositionFailureReason {
    pub fn reason_code(self) -> &'static str {
        match self {
            Self::Unsupported => "UNSUPPORTED",
            Self::CountLimit => "COUNT_LIMIT",
            Self::CellsOverflow => "CELLS_OVERFLOW",
            Self::CellsLimit => "CELLS_LIMIT",
            Self::Invalid => "INVALID",
            Self::Duplicate => "DUPLICATE",
            Self::UnknownOrForwardStep => "UNKNOWN_OR_FORWARD_STEP",
            Self::Unexpected => "UNEXPECTED",
            Self::FiniteRequired => "FINITE_REQUIRED",
            Self::QuantileRequired => "QUANTILE_REQUIRED",
            Self::Required => "REQUIRED",
            Self::UnitMismatch { .. } => "UNIT_MISMATCH",
            Self::DepthLimit => "DEPTH_LIMIT",
            Self::InvalidPeriod { .. } => "INVALID_PERIOD",
            Self::RequiredBoolean => "REQUIRED_BOOLEAN",
            Self::RequiredEvent => "REQUIRED_EVENT",
            Self::WorkOverflow => "WORK_OVERFLOW",
            Self::WorkLimit => "WORK_LIMIT",
            Self::InvalidReference => "INVALID_REFERENCE",
            Self::SourceCellsLimit => "SOURCE_CELLS_LIMIT",
            Self::SourceUnavailable => "SOURCE_UNAVAILABLE",
            Self::UnusedPort => "UNUSED_PORT",
            Self::UnboundDimensionalPort { .. } => "UNBOUND_DIMENSIONAL_PORT",
        }
    }
}

/// Safe compiler facts carried by the existing Research failure envelope.
/// Native port indices are independent of untrusted port names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompositionDiagnostic {
    pub location: CompositionLocation,
    pub reason: CompositionFailureReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_index: Option<usize>,
}
