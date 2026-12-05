//! Deterministic strategy operators and compiled causal query plans.
//! Research owns this crate. Native Engine depends only on stable contracts.
#![forbid(unsafe_code)]

pub mod event_study;
pub mod hypothesis;
pub mod joint_series;
pub mod multivariate;
pub mod named_series;
pub mod operation_contract;
pub mod operators;
pub mod pair_lagged;
pub mod pair_models;
pub mod pair_sensitivity;
pub mod pair_walk_forward;
pub mod portfolio_validation;
pub mod query_plan;
mod statistics;
pub mod stream;
pub mod target_exposure;
pub mod time_series;
