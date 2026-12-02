use std::collections::{BTreeMap, BTreeSet};

pub use okx_research_protocol::named_graph::{
    FormalArgument, FunctionDefinition, FunctionKey, NamedComposition, SeriesCall, SeriesNode,
};
pub(super) use okx_research_protocol::named_graph::{MAX_ARGUMENTS, valid_identifier};
use okx_research_protocol::named_graph::{MAX_DEFINITIONS, MAX_NODES};
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};

use crate::query_plan::SeriesSource;

/// Owns the exact definition content behind every key for its lifetime.
///
/// The same key can identify different content in independently constructed
/// snapshots. Retain the supplied snapshot to pin a set of definitions.
#[derive(Debug, Clone)]
pub struct FunctionSnapshot {
    definitions: BTreeMap<FunctionKey, FunctionDefinition>,
}

impl FunctionSnapshot {
    pub fn new(definitions: Vec<FunctionDefinition>) -> Result<Self, String> {
        if definitions.len() > MAX_DEFINITIONS {
            return Err("named_series.snapshot:DEFINITION_LIMIT".into());
        }
        let mut by_key = BTreeMap::new();
        for definition in definitions {
            validate_definition(&definition).map_err(|error| {
                if valid_identifier(&definition.key.name) {
                    format!(
                        "{error}:function={}@{}",
                        definition.key.name, definition.key.revision
                    )
                } else {
                    error
                }
            })?;
            let key = definition.key.clone();
            if by_key.insert(key, definition).is_some() {
                return Err("named_series.snapshot:DUPLICATE_KEY".into());
            }
        }
        Ok(Self {
            definitions: by_key,
        })
    }

    /// Read the exact definition content pinned by this snapshot.
    pub fn get(&self, key: &FunctionKey) -> Option<&FunctionDefinition> {
        self.definitions.get(key)
    }
}

impl Serialize for FunctionSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.definitions.len()))?;
        for definition in self.definitions.values() {
            sequence.serialize_element(definition)?;
        }
        sequence.end()
    }
}

impl<'de> Deserialize<'de> for FunctionSnapshot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Vec::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

fn validate_definition(definition: &FunctionDefinition) -> Result<(), String> {
    if !valid_identifier(&definition.key.name) {
        return Err("named_series.definition:INVALID_KEY".into());
    }
    if definition.arguments.len() > MAX_ARGUMENTS {
        return Err("named_series.definition:ARGUMENT_LIMIT".into());
    }
    if definition.body.len() > MAX_NODES {
        return Err("named_series.definition:BODY_LIMIT".into());
    }
    let mut scope = BTreeSet::new();
    for argument in &definition.arguments {
        insert_binding(&mut scope, &argument.name)?;
    }
    for (index, node) in definition.body.iter().enumerate() {
        validate_node(&mut scope, node).map_err(|error| format!("{error}:body[{index}]"))?;
    }
    validate_reference(&scope, &definition.output).map_err(|error| format!("{error}:output"))
}

fn validate_node<'a>(scope: &mut BTreeSet<&'a str>, node: &'a SeriesNode) -> Result<(), String> {
    match node {
        SeriesNode::Step(step) => {
            validate_reference(scope, &step.input)?;
            for reference in [&step.other, &step.when].into_iter().flatten() {
                validate_reference(scope, reference)?;
            }
            if [step.threshold, step.factor]
                .into_iter()
                .flatten()
                .any(|value| !value.is_finite())
            {
                return Err("named_series.definition:NONFINITE_PARAMETER".into());
            }
        }
        SeriesNode::Call(call) => {
            if !valid_identifier(&call.function.name) {
                return Err("named_series.definition:INVALID_CALL_KEY".into());
            }
            if call.arguments.len() > MAX_ARGUMENTS {
                return Err("named_series.definition:ARGUMENT_LIMIT".into());
            }
            for reference in &call.arguments {
                validate_reference(scope, reference)?;
            }
        }
    }
    insert_binding(scope, node.id())
}

fn insert_binding<'a>(scope: &mut BTreeSet<&'a str>, name: &'a str) -> Result<(), String> {
    if !valid_identifier(name) || SeriesSource::parse(name).is_some() {
        return Err("named_series.definition:INVALID_NAME".into());
    }
    if !scope.insert(name) {
        return Err("named_series.definition:DUPLICATE_NAME".into());
    }
    Ok(())
}

fn validate_reference(scope: &BTreeSet<&str>, reference: &str) -> Result<(), String> {
    if !valid_identifier(reference) || !scope.contains(reference) {
        return Err("named_series.definition:INVALID_REFERENCE".into());
    }
    Ok(())
}
