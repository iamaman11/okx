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
    pub(super) path: String,
}

pub(super) struct Expansion {
    pub(super) request: CompositionRequest,
    pub(super) checks: Vec<UnitCheck>,
    pub(super) projections: BTreeMap<String, String>,
    pub(super) step_paths: Vec<String>,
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
        step_paths: Vec::new(),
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
        step_paths: expansion.step_paths,
    })
}

struct Expander<'a> {
    snapshot: &'a FunctionSnapshot,
    used_names: BTreeSet<String>,
    next_generated_name: usize,
    active: Vec<(FunctionKey, String)>,
    calls: usize,
    steps: Vec<SeriesStep>,
    step_paths: Vec<String>,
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
            SeriesNode::Step(step) => self
                .step(step, scope, preferred_name)
                .map_err(|error| format!("{error}:path={}", self.path(&step.id))),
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
        self.step_paths.push(self.path(&step.id));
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
            return Err(format!(
                "named_series:INVALID_CALL_KEY:path={}",
                self.path(&call.id)
            ));
        }
        let frame = format!("{}@{}@{}", call.id, key.name, key.revision);
        let path = self.path(&frame);
        let diagnostic = |reason| {
            format!(
                "named_series:{reason}:{}@{}:path={path}",
                key.name, key.revision
            )
        };
        if call.arguments.len() > MAX_ARGUMENTS {
            return Err(diagnostic("ARGUMENT_LIMIT"));
        }
        if self.active.iter().any(|(active, _)| active == key) {
            return Err(diagnostic("CYCLE"));
        }
        if self.active.len() == MAX_CALL_DEPTH {
            return Err(diagnostic("CALL_DEPTH_LIMIT"));
        }
        if self.calls == MAX_CALLS {
            return Err(diagnostic("CALL_LIMIT"));
        }
        self.calls += 1;

        let definition = self
            .snapshot
            .get(key)
            .ok_or_else(|| diagnostic("MISSING_EXACT_VERSION"))?;
        if call.arguments.len() != definition.arguments.len() {
            return Err(diagnostic("ARGUMENT_COUNT"));
        }
        // A function starts with its formals only. Neither native source
        // names nor the caller's local names are implicitly visible.
        let mut scope = Scope::new();
        for (reference, formal) in call.arguments.iter().zip(&definition.arguments) {
            let actual =
                resolve(caller, reference).map_err(|error| format!("{error}:path={path}"))?;
            self.checks.push(UnitCheck {
                function: key.clone(),
                formal: Some(formal.name.clone()),
                reference: actual.clone(),
                expected: formal.unit,
                path: path.clone(),
            });
            scope.insert(formal.name.clone(), actual);
        }

        self.active.push((key.clone(), frame));
        for node in &definition.body {
            let preferred_name = preferred_name.filter(|_| node.id() == definition.output);
            let resolved = self.node(node, &scope, preferred_name)?;
            scope.insert(node.id().to_owned(), resolved);
        }
        self.active.pop();
        let output =
            resolve(&scope, &definition.output).map_err(|error| format!("{error}:path={path}"))?;
        self.checks.push(UnitCheck {
            function: key.clone(),
            formal: None,
            reference: output.clone(),
            expected: definition.output_unit,
            path,
        });
        Ok(output)
    }

    fn path(&self, tail: &str) -> String {
        let mut path = String::new();
        for (_, frame) in &self.active {
            path.push_str(frame);
            path.push('/');
        }
        path.push_str(tail);
        path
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
