//! Research owns jobs and artifacts; financial execution belongs to the host.
// Bounded but broad typed Research capabilities manifest.
#![recursion_limit = "256"]
pub mod analytics;
pub mod edge_credentials;
pub mod edge_runtime;
pub mod independent_source;
pub(crate) mod invocation;
pub mod ipc;
pub mod process_memory;
pub mod producer;
mod public_catalog;
mod public_microstructure;
mod public_overview;
mod public_ws;
pub mod source_api;
pub(crate) mod source_io;
