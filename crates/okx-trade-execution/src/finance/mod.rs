//! Exact, continuous finance. Exchange facts remain the durable sources.
pub mod attribution;
pub mod coverage;
pub mod futures_basis;
pub mod nav;
pub use attribution::*;
pub use coverage::*;
pub use futures_basis::*;
pub use nav::*;

// Strategy attribution is not another movement of account cash. Use an
// exact component identity rather than interpreting arbitrary allocation legs.
pub const FUTURES_STRATEGY_PNL_COMPONENT: &str = "FUTURES_STRATEGY_PNL";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinanceComponentScope {
    Account,
    StrategyOnly,
}

impl FinanceComponentScope {
    pub fn of(component: &str) -> Self {
        match component {
            FUTURES_STRATEGY_PNL_COMPONENT => Self::StrategyOnly,
            _ => Self::Account,
        }
    }
}
