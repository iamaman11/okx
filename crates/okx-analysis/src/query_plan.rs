//! Stable Research-facing path; pure execution lives in okx-strategy-core.
pub use okx_strategy_core::joint_series::{
    ClosedJoinCoverage, ClosedJoinGap, ClosedJoinPolicy, ClosedSeries, PairResidualGap,
    PairResidualRow, PairResidualStats, PairedReturnResidual, join_closed_series,
    paired_return_residual,
};
pub use okx_strategy_core::query_plan::*;
pub use okx_strategy_core::stream::{CausalGraphStream, ClosedBar, boolean_gate};
