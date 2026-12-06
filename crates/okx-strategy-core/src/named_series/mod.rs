//! Native named series functions over the existing composition v1 compiler.

mod bridge;
mod expansion;
mod model;

pub use bridge::{
    CompiledNamedComposition, compile_named_composition, compile_named_composition_typed,
};
pub use model::{
    FormalArgument, FunctionDefinition, FunctionKey, FunctionSnapshot, NamedComposition,
    SeriesCall, SeriesNode,
};

#[cfg(test)]
mod tests;
