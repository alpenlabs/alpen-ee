//! This crate holds commong evm changes shared between native and prover runtimes
//! and should not include any dependencies that cannot be run in the prover.

// Only the integration tests use these.
#[cfg(test)]
use {alloy_primitives as _, alloy_signer as _, alloy_signer_local as _, serde as _};

pub mod base_fee;
pub mod config;
pub mod consensus;
pub mod constants;
pub mod da_fee;
mod utils;

pub use utils::accumulate_logs_bloom;

pub mod apis;
pub mod evm;
pub mod precompiles;
