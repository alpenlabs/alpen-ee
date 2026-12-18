//! Tracks and manages the OL chain state for Alpen execution environment.

mod error;
pub mod metrics;
mod reorg;
pub mod service;
mod state;
mod task;
#[cfg(test)]
pub(crate) mod test_utils;

pub use error::OLTrackerError;
pub use service::{EpochTrackingMode, OLTrackerService, OLTrackerServiceState, OLTrackerStatus};
pub use state::{init_ol_tracker_state, OLTrackerState};
