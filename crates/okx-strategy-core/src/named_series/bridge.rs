use super::expansion::{Expansion, expand};
use super::model::{FunctionSnapshot, NamedComposition};
use crate::query_plan::{
    CheckedComposition, CompositionAdmissionError, CompositionLocation, SeriesSource,
};
use std::collections::BTreeMap;

/// A checked v1 graph and the mapping from native projection names to its steps.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledNamedComposition {
    checked: CheckedComposition,
    projections: BTreeMap<String, String>,
}

impl CompiledNamedComposition {
    pub fn checked(&self) -> &CheckedComposition {
        &self.checked
    }

    pub fn projections(&self) -> &BTreeMap<String, String> {
        &self.projections
    }

    pub fn into_parts(self) -> (CheckedComposition, BTreeMap<String, String>) {
        (self.checked, self.projections)
    }
}

/// Expand exact function revisions and admit the resulting graph through the
/// ordinary v1 compiler. Check function signatures against the compiler's
/// inferred units even when a binding is unused or a function returns an alias.
pub fn compile_named_composition(
    request: NamedComposition,
    snapshot: &FunctionSnapshot,
    total_bars: u64,
) -> Result<CompiledNamedComposition, String> {
    compile_named_composition_typed(request, snapshot, total_bars).map_err(Into::into)
}

pub fn compile_named_composition_typed(
    request: NamedComposition,
    snapshot: &FunctionSnapshot,
    total_bars: u64,
) -> Result<CompiledNamedComposition, CompositionAdmissionError> {
    let Expansion {
        request,
        checks,
        projections,
        step_paths,
    } = expand(request, snapshot)?;
    let checked = CheckedComposition::compile_typed(request, total_bars).map_err(|error| {
        let path = match error.location {
            CompositionLocation::Step { index, .. } => step_paths.get(index),
            _ => None,
        };
        match path {
            Some(path) => error.with_display_path(path),
            None => error,
        }
    })?;
    let units: BTreeMap<_, _> = checked
        .steps()
        .iter()
        .map(|step| (step.step.id.as_str(), step.unit))
        .collect();
    for check in checks {
        let actual = SeriesSource::parse(&check.reference)
            .map(|source| source.contract().unit)
            .or_else(|| units.get(check.reference.as_str()).copied())
            .ok_or_else(|| format!("named_series:UNKNOWN_UNIT_REFERENCE:{}", check.reference))?;
        if actual != check.expected {
            let binding = check.formal.as_deref().map_or_else(
                || "output".to_owned(),
                |formal| format!("argument.{formal}"),
            );
            return Err(format!(
                "named_series:UNIT_MISMATCH:{}@{}:{binding}:reference={}:expected={:?}:actual={actual:?}:path={}",
                check.function.name,
                check.function.revision,
                check.reference,
                check.expected,
                check.path,
            ).into());
        }
    }
    Ok(CompiledNamedComposition {
        checked,
        projections,
    })
}
