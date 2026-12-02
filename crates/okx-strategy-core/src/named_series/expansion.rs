use std::collections::{BTreeMap, BTreeSet};

use crate::query_plan::{
    COMPOSITION_VERSION, CompositionRequest, MAX_COMPOSITION_RESULTS, MAX_COMPOSITION_STEPS,
    SERIES_SOURCES, SeriesSource, SeriesStep, Unit,
};

use super::model::{
    FunctionKey, FunctionSnapshot, MAX_ARGUMENTS, NamedComposition, SeriesCall, SeriesNode,
    valid_identifier,
};

pub(super) const MAX_CALLS: usize = 64;
pub(super) const MAX_CALL_DEPTH: usize = 8;

pub(super) struct UnitCheck {
    pub(super) function: FunctionKey,
    pub(super) formal: Option<String>,
    pub(super) reference: String,
    pub(super) expected: Unit,
}

pub(super) struct Expansion {
    pub(super) request: CompositionRequest,
    pub(super) checks: Vec<UnitCheck>,
    pub(super) projections: BTreeMap<String, String>,
}

type Scope = BTreeMap<String, String>;

pub(super) fn expand(
    request: NamedComposition,
    snapshot: &FunctionSnapshot,
) -> Result<Expansion, String> {
    if request.nodes.len() > MAX_COMPOSITION_STEPS {
        return Err("named_series:NODE_LIMIT".into());
    }
    if !(1..=MAX_COMPOSITION_RESULTS).contains(&request.result_steps.len()) {
        return Err("named_series:PROJECTION_LIMIT".into());
    }

    let mut used_names = BTreeSet::new();
    for node in &request.nodes {
        let name = node.id();
        if !valid_identifier(name) {
            return Err("named_series:INVALID_IDENTIFIER".into());
        }
        if SeriesSource::parse(name).is_some() || !used_names.insert(name.to_owned()) {
            return Err(format!("named_series:DUPLICATE_NAME:{name}"));
        }
    }

    let mut expansion = Expander {
        snapshot,
        used_names,
        next_generated_name: 0,
        active: Vec::new(),
        calls: 0,
        steps: Vec::new(),
        checks: Vec::new(),
    };
    let mut scope = SERIES_SOURCES
        .iter()
        .map(|source| (source.as_str().to_owned(), source.as_str().to_owned()))
        .collect();
    for node in &request.nodes {
        let resolved = expansion.node(node, &scope, Some(node.id()))?;
        scope.insert(node.id().to_owned(), resolved);
    }

    let mut projections = BTreeMap::new();
    let mut unique_results = BTreeSet::new();
    let mut result_steps = Vec::new();
    for name in request.result_steps {
        if !valid_identifier(&name) {
            return Err("named_series:INVALID_PROJECTION".into());
        }
        let target = scope
            .get(&name)
            .ok_or_else(|| format!("named_series:UNKNOWN_PROJECTION:{name}"))?;
        if SeriesSource::parse(target).is_some() {
            return Err(format!("named_series:SOURCE_PROJECTION:{name}"));
        }
        if projections.insert(name.clone(), target.clone()).is_some() {
            return Err(format!("named_series:DUPLICATE_PROJECTION:{name}"));
        }
        if unique_results.insert(target.clone()) {
            result_steps.push(target.clone());
        }
    }

    Ok(Expansion {
        request: CompositionRequest {
            version: COMPOSITION_VERSION.to_owned(),
            steps: expansion.steps,
            result_steps,
        },
        checks: expansion.checks,
        projections,
    })
}

struct Expander<'a> {
    snapshot: &'a FunctionSnapshot,
    used_names: BTreeSet<String>,
    next_generated_name: usize,
    active: Vec<FunctionKey>,
    calls: usize,
    steps: Vec<SeriesStep>,
    checks: Vec<UnitCheck>,
}

impl Expander<'_> {
    fn node(
        &mut self,
        node: &SeriesNode,
        scope: &Scope,
        preferred_name: Option<&str>,
    ) -> Result<String, String> {
        match node {
            SeriesNode::Step(step) => self.step(step, scope, preferred_name),
            SeriesNode::Call(call) => self.call(call, scope, preferred_name),
        }
    }

    fn step(
        &mut self,
        step: &SeriesStep,
        scope: &Scope,
        preferred_name: Option<&str>,
    ) -> Result<String, String> {
        if self.steps.len() == MAX_COMPOSITION_STEPS {
            return Err("named_series:EXPANDED_STEP_LIMIT".into());
        }
        let input = resolve(scope, &step.input)?;
        let other = resolve_optional(scope, step.other.as_deref())?;
        let when = resolve_optional(scope, step.when.as_deref())?;
        let id = preferred_name.map_or_else(|| self.fresh_name(), str::to_owned);
        self.steps.push(SeriesStep {
            id: id.clone(),
            input,
            other,
            when,
            ..step.clone()
        });
        Ok(id)
    }

    fn call(
        &mut self,
        call: &SeriesCall,
        caller: &Scope,
        preferred_name: Option<&str>,
    ) -> Result<String, String> {
        let key = &call.function;
        if !valid_identifier(&key.name) {
            return Err("named_series:INVALID_CALL_KEY".into());
        }
        if call.arguments.len() > MAX_ARGUMENTS {
            return Err("named_series:ARGUMENT_LIMIT".into());
        }
        if self.active.contains(key) {
            return Err(format!("named_series:CYCLE:{}@{}", key.name, key.revision));
        }
        if self.active.len() == MAX_CALL_DEPTH {
            return Err("named_series:CALL_DEPTH_LIMIT".into());
        }
        if self.calls == MAX_CALLS {
            return Err("named_series:CALL_LIMIT".into());
        }
        self.calls += 1;

        let definition = self.snapshot.get(key).ok_or_else(|| {
            format!(
                "named_series:MISSING_EXACT_VERSION:{}@{}",
                key.name, key.revision
            )
        })?;
        if call.arguments.len() != definition.arguments.len() {
            return Err(format!(
                "named_series:ARGUMENT_COUNT:{}@{}",
                key.name, key.revision
            ));
        }
        // A function starts with its formals only. Neither native source
        // names nor the caller's local names are implicitly visible.
        let mut scope = Scope::new();
        for (reference, formal) in call.arguments.iter().zip(&definition.arguments) {
            let actual = resolve(caller, reference)?;
            self.checks.push(UnitCheck {
                function: key.clone(),
                formal: Some(formal.name.clone()),
                reference: actual.clone(),
                expected: formal.unit,
            });
            scope.insert(formal.name.clone(), actual);
        }

        self.active.push(key.clone());
        for node in &definition.body {
            let preferred_name = preferred_name.filter(|_| node.id() == definition.output);
            let resolved = self.node(node, &scope, preferred_name)?;
            scope.insert(node.id().to_owned(), resolved);
        }
        self.active.pop();
        let output = resolve(&scope, &definition.output)?;
        self.checks.push(UnitCheck {
            function: key.clone(),
            formal: None,
            reference: output.clone(),
            expected: definition.output_unit,
        });
        Ok(output)
    }

    fn fresh_name(&mut self) -> String {
        loop {
            let candidate = format!("named_series_{}", self.next_generated_name);
            self.next_generated_name += 1;
            if self.used_names.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

fn resolve(scope: &Scope, reference: &str) -> Result<String, String> {
    if !valid_identifier(reference) {
        return Err("named_series:INVALID_REFERENCE".into());
    }
    scope
        .get(reference)
        .cloned()
        .ok_or_else(|| format!("named_series:UNKNOWN_OR_FORWARD_REFERENCE:{reference}"))
}

fn resolve_optional(scope: &Scope, reference: Option<&str>) -> Result<Option<String>, String> {
    reference
        .map(|reference| resolve(scope, reference))
        .transpose()
}
