//! Stable Research-facing path; pure execution lives in okx-strategy-core.
pub use okx_strategy_core::joint_series::{
    ClosedJoinCoverage, ClosedJoinGap, ClosedJoinPolicy, ClosedSeries, join_closed_series,
};
pub use okx_strategy_core::query_plan::*;
pub use okx_strategy_core::stream::{CausalGraphStream, ClosedBar, boolean_gate};
