use crate::query_plan::{MAX_COMPOSITION_STEPS, SeriesSource, SeriesStep, Unit};
use std::collections::{BTreeMap, BTreeSet};

const MAX_DEFINITIONS: usize = 32;
pub(super) const MAX_NODES: usize = MAX_COMPOSITION_STEPS;
pub(super) const MAX_ARGUMENTS: usize = 16;

/// An exact name and revision within a supplied snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct FunctionKey {
    pub name: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormalArgument {
    pub name: String,
    pub unit: Unit,
}

/// A lexically scoped declaration with ordered arguments and one series output.
#[derive(Debug, Clone)]
pub struct FunctionDefinition {
    pub key: FunctionKey,
    pub arguments: Vec<FormalArgument>,
    pub body: Vec<SeriesNode>,
    pub output: String,
    pub output_unit: Unit,
}

#[derive(Debug, Clone)]
pub enum SeriesNode {
    Step(SeriesStep),
    Call(SeriesCall),
}

impl SeriesNode {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Step(step) => &step.id,
            Self::Call(call) => &call.id,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SeriesCall {
    pub id: String,
    pub function: FunctionKey,
    /// Positional references in the caller's scope.
    pub arguments: Vec<String>,
}

/// Native input to expansion into a v1 composition.
#[derive(Debug, Clone)]
pub struct NamedComposition {
    pub nodes: Vec<SeriesNode>,
    pub result_steps: Vec<String>,
}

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
            validate_definition(&definition)?;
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

pub(super) fn valid_identifier(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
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
    for node in &definition.body {
        match node {
            SeriesNode::Step(step) => {
                validate_reference(&scope, &step.input)?;
                for reference in [&step.other, &step.when].into_iter().flatten() {
                    validate_reference(&scope, reference)?;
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
                    validate_reference(&scope, reference)?;
                }
            }
        }
        insert_binding(&mut scope, node.id())?;
    }
    validate_reference(&scope, &definition.output)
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
