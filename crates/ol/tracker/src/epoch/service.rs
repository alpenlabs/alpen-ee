//! Service framework integration for the OL tracker.

use std::{
    fmt::{self, Debug, Formatter},
    marker::PhantomData,
    sync::Arc,
};

use alpen_common::ConsensusHeads;
use alpen_ol_api::OLEpochClient;
use alpen_storage_api::Storage;
use metrics::{counter, gauge};
use serde::{Deserialize, Serialize};
use strata_service::{AsyncService, Response, Service, ServiceState};
use tokio::sync::watch;
use tracing::{debug, error};

use crate::{
    epoch::{
        error::OLTrackerError,
        metrics::{OL_EPOCH, OL_TRACKER_ACTIONS, OL_TRACKER_FAILURES},
        reorg::handle_reorg,
        state::OLTrackerState,
        task::{handle_extend_ee_state, handle_refresh_finalized, track_ol_state, TrackOLAction},
    },
    OLFinalizedStatus,
};

/// OL tracker service marker type.
#[derive(Debug)]
pub struct OLTrackerService<TStorage, TOLClient>(PhantomData<(TStorage, TOLClient)>);

/// Minimal status for the service framework.
///
/// The actual useful status is communicated via dedicated watch channels
/// held in [`OLTrackerServiceState`] for backward compatibility with
/// downstream consumers.
#[derive(Clone, Debug, Default, Serialize)]
pub struct OLTrackerStatus;

/// Which OL epoch the tracker advances against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpochTrackingMode {
    /// Tracks the `confirmed` epoch of OL chain.
    /// This represents the last OL checkpoint seen on L1. Default.
    #[default]
    Confirmed,
    /// Tracks the `latest` epoch of OL chain.
    /// This represents the latest OL epoch created by OL sequencer, but not necessarily posted as
    /// an OL checkpoint and seen on L1. This is only meant for use in development and testing.
    Latest,
}

/// Service state for the OL tracker, combining dependencies and mutable tracking state.
pub struct OLTrackerServiceState<TStorage, TOLClient> {
    pub storage: Arc<TStorage>,
    pub ol_client: Arc<TOLClient>,
    pub genesis_epoch: u32,
    pub max_epochs_fetch: u32,
    pub tracking_mode: EpochTrackingMode,
    pub ol_status_tx: watch::Sender<OLFinalizedStatus>,
    pub consensus_tx: watch::Sender<ConsensusHeads>,
    pub tracker_state: OLTrackerState,
}

impl<TStorage, TOLClient> Debug for OLTrackerServiceState<TStorage, TOLClient> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("OLTrackerServiceState")
            .field("genesis_epoch", &self.genesis_epoch)
            .field("max_epochs_fetch", &self.max_epochs_fetch)
            .finish_non_exhaustive()
    }
}

impl<TStorage, TOLClient> OLTrackerServiceState<TStorage, TOLClient> {
    /// Notifies watchers of the latest OL status and consensus heads.
    pub fn notify_watchers(&self) {
        let _ = self.ol_status_tx.send(self.tracker_state.get_ol_status());
        let _ = self
            .consensus_tx
            .send(self.tracker_state.get_consensus_heads());
    }
}

impl<TStorage, TOLClient> ServiceState for OLTrackerServiceState<TStorage, TOLClient>
where
    TStorage: Storage + 'static,
    TOLClient: OLEpochClient + 'static,
{
    fn name(&self) -> &str {
        "ol_tracker"
    }

    fn span_prefix(&self) -> &str {
        "ol_tracker"
    }
}

impl<TStorage, TOLClient> Service for OLTrackerService<TStorage, TOLClient>
where
    TStorage: Storage + 'static,
    TOLClient: OLEpochClient + 'static,
{
    type State = OLTrackerServiceState<TStorage, TOLClient>;
    type Msg = ();
    type Status = OLTrackerStatus;

    fn get_status(_state: &Self::State) -> Self::Status {
        OLTrackerStatus
    }
}

impl<TStorage, TOLClient> AsyncService for OLTrackerService<TStorage, TOLClient>
where
    TStorage: Storage + 'static,
    TOLClient: OLEpochClient + 'static,
{
    async fn process_input(state: &mut Self::State, _input: ()) -> anyhow::Result<Response> {
        let outcome: anyhow::Result<Response> = async {
            match track_ol_state(
                &state.tracker_state,
                state.ol_client.as_ref(),
                state.max_epochs_fetch,
                state.tracking_mode,
            )
            .await
            {
                Ok(TrackOLAction::Extend(epoch_operations, chain_status)) => {
                    debug!(?epoch_operations, ?chain_status, "received track action");
                    counter!(OL_TRACKER_ACTIONS, "action" => "extend").increment(1);
                    if let Err(error) = handle_extend_ee_state(
                        &epoch_operations,
                        &chain_status,
                        &mut state.tracker_state,
                        state.storage.as_ref(),
                    )
                    .await
                    {
                        return handle_tracker_error(error);
                    }
                    state.notify_watchers();
                }
                Ok(TrackOLAction::RefreshFinalized(chain_status)) => {
                    debug!(?chain_status, "received finalized refresh action");
                    counter!(OL_TRACKER_ACTIONS, "action" => "refresh_finalized").increment(1);
                    if let Err(error) = handle_refresh_finalized(
                        &chain_status,
                        &mut state.tracker_state,
                        state.storage.as_ref(),
                    )
                    .await
                    {
                        return handle_tracker_error(error);
                    }
                    state.notify_watchers();
                }
                Ok(TrackOLAction::Reorg) => {
                    debug!("received reorg action");
                    counter!(OL_TRACKER_ACTIONS, "action" => "reorg").increment(1);
                    if let Err(error) = handle_reorg(
                        &mut state.tracker_state,
                        state.storage.as_ref(),
                        state.ol_client.as_ref(),
                        state.genesis_epoch,
                    )
                    .await
                    {
                        return handle_tracker_error(error);
                    }
                    state.notify_watchers();
                }
                Ok(TrackOLAction::Noop) => {
                    debug!("received noop action");
                    counter!(OL_TRACKER_ACTIONS, "action" => "noop").increment(1);
                }
                Err(error) => {
                    return handle_tracker_error(error);
                }
            }
            Ok(Response::Continue)
        }
        .await;

        // `tracker_state` is the epoch the EE account state is persisted at
        // on every path: an extension that fails halfway has already stored
        // and applied the earlier epochs, and a fatal error is about to stop
        // the service with no later tick to publish them. So publish before
        // handing the outcome back. Watchers are only notified on success, so
        // while an extension keeps failing this gauge runs ahead of the heads
        // they were last given.
        gauge!(OL_EPOCH, "status" => "local")
            .set(f64::from(state.tracker_state.best_ol_epoch().epoch()));

        outcome
    }
}

/// Handles OL tracker errors within the service framework.
///
/// Fatal errors return `Err` to stop the service (task executor will panic
/// on critical task failure). Recoverable errors are logged and return
/// `Ok(Continue)` to retry on the next tick.
fn handle_tracker_error(error: impl Into<OLTrackerError>) -> anyhow::Result<Response> {
    let error = error.into();
    counter!(OL_TRACKER_FAILURES, "fatal" => if error.is_fatal() { "true" } else { "false" })
        .increment(1);

    if error.is_fatal() {
        Err(anyhow::anyhow!("{}", error.panic_message()))
    } else {
        error!(%error, "recoverable error in ol tracker");
        Ok(Response::Continue)
    }
}
