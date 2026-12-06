//! Research-only wire contract for named functions in captured graph signals.

use serde::{Deserialize, Serialize};

use crate::research_ipc::{
    CapturedGraphSignalRequest, GraphSignalProposal, GraphSignalReason, ResearchSha256Ref,
    SignalDefinitionId, SignalDefinitionVersion, SignalInstrumentId, valid_public_source_symbol,
};
use crate::strategy_contract::{CompositionDiagnostic, MissingSignalPolicy, SeriesOp, SeriesStep};

pub const MAX_DEFINITIONS: usize = 32;
pub const MAX_NODES: usize = 32;
pub const MAX_ARGUMENTS: usize = 16;
pub const MAX_PROJECTIONS: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Price,
    Contracts,
    /// Provider-native candle volume, whose basis depends on the instrument.
    NativeVolume,
    Ratio,
    Boolean,
    Event,
    OutcomeRatio,
    AnnualizedRatio,
    Coefficient,
    Index,
    Bps,
    Quantity,
    QuoteCurrency,
}

/// Exact name and revision within the supplied content-addressed snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionKey {
    pub name: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormalArgument {
    pub name: String,
    pub unit: Unit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FunctionDefinition {
    pub key: FunctionKey,
    pub arguments: Vec<FormalArgument>,
    pub body: Vec<SeriesNode>,
    pub output: String,
    pub output_unit: Unit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SeriesNode {
    Step(SeriesStep),
    Call(SeriesCall),
}

impl SeriesNode {
    pub fn id(&self) -> &str {
        match self {
            Self::Step(step) => &step.id,
            Self::Call(call) => &call.id,
        }
    }

    fn validate_structure(&self) -> Result<(), &'static str> {
        if !valid_identifier(self.id()) {
            return Err("INVALID_ID");
        }
        match self {
            Self::Step(step) => {
                if step.op == SeriesOp::ForwardReturnLabel {
                    return Err("FORWARD_LABEL_FORBIDDEN");
                }
                if !valid_identifier(&step.input)
                    || [&step.other, &step.when]
                        .into_iter()
                        .flatten()
                        .any(|reference| !valid_identifier(reference))
                {
                    return Err("INVALID_REFERENCE");
                }
                if [step.threshold, step.factor]
                    .into_iter()
                    .flatten()
                    .any(|value| !value.is_finite())
                {
                    return Err("NONFINITE_PARAMETER");
                }
            }
            Self::Call(call) => {
                if !valid_identifier(&call.function.name) {
                    return Err("INVALID_CALL_KEY");
                }
                if call.arguments.len() > MAX_ARGUMENTS {
                    return Err("ARGUMENT_LIMIT");
                }
                if call.arguments.iter().any(|name| !valid_identifier(name)) {
                    return Err("INVALID_REFERENCE");
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesCall {
    pub id: String,
    pub function: FunctionKey,
    /// Positional references in the caller's scope.
    pub arguments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedComposition {
    pub nodes: Vec<SeriesNode>,
    pub result_steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedFunctionSnapshot {
    pub definitions: Vec<FunctionDefinition>,
    /// Canonical Research SHA-256 of the definitions array, sorted by key.
    pub content_sha256: ResearchSha256Ref,
}

impl NamedFunctionSnapshot {
    /// The order of declarations in the envelope carries no semantic meaning.
    pub fn sorted_definitions(&self) -> Vec<&FunctionDefinition> {
        let mut definitions: Vec<_> = self.definitions.iter().collect();
        definitions.sort_by(|left, right| left.key.cmp(&right.key));
        definitions
    }

    pub fn validate_structure(&self) -> Result<(), String> {
        if self.definitions.len() > MAX_DEFINITIONS {
            return Err("snapshot.definitions:DEFINITION_LIMIT".into());
        }
        let mut keys = std::collections::BTreeSet::new();
        for (index, definition) in self.definitions.iter().enumerate() {
            let path = format!("snapshot.definitions[{index}]");
            if !valid_identifier(&definition.key.name) {
                return Err(format!("{path}.key:INVALID_KEY"));
            }
            if !keys.insert(&definition.key) {
                return Err(format!("{path}.key:DUPLICATE_KEY"));
            }
            if definition.arguments.len() > MAX_ARGUMENTS {
                return Err(format!("{path}.arguments:ARGUMENT_LIMIT"));
            }
            if definition
                .arguments
                .iter()
                .any(|argument| !valid_identifier(&argument.name))
            {
                return Err(format!("{path}.arguments:INVALID_ID"));
            }
            if !valid_identifier(&definition.output) {
                return Err(format!("{path}.output:INVALID_ID"));
            }
            validate_nodes(&definition.body, &format!("{path}.body"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedGraphSignalSpec {
    pub graph: NamedComposition,
    pub signal_step: String,
    pub target_if_true: i8,
    pub target_if_false: i8,
    pub missing: MissingSignalPolicy,
}

impl NamedGraphSignalSpec {
    pub fn validate_structure(&self) -> Result<(), String> {
        if self.graph.nodes.is_empty() {
            return Err("spec.graph.nodes:INVALID_COUNT".into());
        }
        validate_nodes(&self.graph.nodes, "spec.graph.nodes")?;
        if !(1..=MAX_PROJECTIONS).contains(&self.graph.result_steps.len()) {
            return Err("spec.graph.result_steps:PROJECTION_LIMIT".into());
        }
        for (index, name) in self.graph.result_steps.iter().enumerate() {
            if !valid_identifier(name) {
                return Err(format!("spec.graph.result_steps[{index}]:INVALID_ID"));
            }
        }
        if !self.graph.result_steps.contains(&self.signal_step) {
            return Err("spec.signal_step:UNPROJECTED".into());
        }
        if !(-1..=1).contains(&self.target_if_true) || !(-1..=1).contains(&self.target_if_false) {
            return Err("spec.target:INVALID_TARGET".into());
        }
        Ok(())
    }
}

fn validate_nodes(nodes: &[SeriesNode], path: &str) -> Result<(), String> {
    if nodes.len() > MAX_NODES {
        return Err(format!("{path}:NODE_LIMIT"));
    }
    for (index, node) in nodes.iter().enumerate() {
        node.validate_structure()
            .map_err(|code| format!("{path}[{index}]:{code}"))?;
    }
    Ok(())
}

pub fn valid_identifier(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedCapturedGraphSignalRequest {
    pub schema: String,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub limit: u16,
    pub spec: NamedGraphSignalSpec,
    pub snapshot: NamedFunctionSnapshot,
}

impl NamedCapturedGraphSignalRequest {
    pub const SCHEMA: &'static str = "okx.research.captured-named-graph-signal-request/v1";

    pub fn validate_structure(&self) -> Result<(), String> {
        if self.schema != Self::SCHEMA
            || !(1..=CapturedGraphSignalRequest::MAX_CLOSED_BARS).contains(&self.limit)
            || !CapturedGraphSignalRequest::TIMEFRAMES_MS.contains(&self.timeframe_ms)
            || !valid_public_source_symbol(self.instrument.as_str())
        {
            return Err("INVALID_CAPTURED_NAMED_GRAPH_SIGNAL_INPUT".into());
        }
        self.spec.validate_structure()?;
        self.snapshot.validate_structure()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedCapturedGraphSignalReplayRequest {
    pub schema: String,
    pub artifact_id: ResearchSha256Ref,
}

impl NamedCapturedGraphSignalReplayRequest {
    pub const SCHEMA: &'static str = "okx.research.captured-named-graph-signal-replay-request/v1";

    pub fn validate_structure(&self) -> Result<(), String> {
        if self.schema != Self::SCHEMA {
            return Err("INVALID_CAPTURED_NAMED_GRAPH_SIGNAL_REPLAY_INPUT".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedCapturedGraphSignalEvidence {
    pub schema: String,
    pub artifact_id: ResearchSha256Ref,
    pub definition_snapshot_sha256: ResearchSha256Ref,
    pub proposal: GraphSignalProposal,
}

impl NamedCapturedGraphSignalEvidence {
    pub const SCHEMA: &'static str = "okx.research.captured-named-graph-signal-evidence/v1";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedCapturedGraphSignalDiagnostic {
    pub reason: GraphSignalReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_diagnostic: Option<CompositionDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum NamedCapturedGraphSignalOutcome {
    Proposal(Box<NamedCapturedGraphSignalEvidence>),
    Unknown(NamedCapturedGraphSignalDiagnostic),
    Error(NamedCapturedGraphSignalDiagnostic),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn named_nodes_decode_strictly_without_altering_the_legacy_step() {
        let legacy = json!({"id":"scaled","op":"scale_series","input":"close","factor":2.0});
        let step: SeriesStep = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&step).unwrap(), legacy);
        let node = serde_json::to_value(SeriesNode::Step(step)).unwrap();
        assert_eq!(node["type"], "step");
        assert!(serde_json::from_value::<SeriesStep>(node.clone()).is_err());
        assert!(serde_json::from_value::<SeriesNode>(legacy).is_err());
        let mut malformed = node;
        malformed["arguments"] = json!(["close"]);
        assert!(serde_json::from_value::<SeriesNode>(malformed).is_err());
    }

    #[test]
    fn replay_dto_requires_its_version_and_rejects_replacement_content() {
        let mut request = json!({
            "schema": NamedCapturedGraphSignalReplayRequest::SCHEMA,
            "artifact_id": format!("sha256:{}", "a".repeat(64)),
        });
        let decoded: NamedCapturedGraphSignalReplayRequest =
            serde_json::from_value(request.clone()).unwrap();
        assert_eq!(decoded.validate_structure(), Ok(()));
        request["definition_override"] = json!([]);
        assert!(serde_json::from_value::<NamedCapturedGraphSignalReplayRequest>(request).is_err());
    }
}
