//! Native named series functions over the existing composition v1 compiler.

mod bridge;
mod expansion;
mod model;

pub use bridge::{CompiledNamedComposition, compile_named_composition};
pub use model::{
    FormalArgument, FunctionDefinition, FunctionKey, FunctionSnapshot, NamedComposition,
    SeriesCall, SeriesNode,
};

#[cfg(test)]
mod tests;
