//! Update submitter task implementation.

use std::{collections::HashMap, sync::Arc, time::Duration};

use alpen_common::{BatchId, BatchProver, BatchStatus};
use alpen_ol_api::{OLBlockClient, OLSubmitClient};
use alpen_ol_tracker::OLFinalizedStatus;
use alpen_storage_api::{BatchStorage, ExecBlockStorage};
use eyre::{eyre, Result};
use metrics::{counter, gauge};
use strata_snark_acct_types::SnarkAccountUpdate;
use tokio::{sync::watch, time};
use tracing::{debug, error, info, warn};

use crate::{
    metrics::{BATCH_LATEST_IDX, OL_UPDATES_SUBMITTED, OL_UPDATE_FAILURES, OL_UPDATE_OUTPUTS},
    update_submitter::update_builder::build_update_from_batch,
};

/// Maximum number of entries in the update cache.
const DEFAULT_UPDATE_CACHE_MAX_SIZE: usize = 64;
/// Polling interval to process batches regardless of events.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Cache for built updates, keyed by BatchId.
/// Stores (batch_idx, update) to allow eviction based on sequence number.
struct UpdateCache {
    entries: HashMap<BatchId, (u64, SnarkAccountUpdate)>,
    /// Batches whose update the OL received at least once, by index. Kept
    /// apart from `entries`, which is bounded and may not hold the update.
    submitted: HashMap<BatchId, u64>,
}

impl UpdateCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            submitted: HashMap::new(),
        }
    }

    /// Get a cached update by BatchId.
    fn get(&self, batch_id: &BatchId) -> Option<&SnarkAccountUpdate> {
        self.entries.get(batch_id).map(|(_, update)| update)
    }

    /// Insert an update into the cache if there is room.
    /// If the cache is at max capacity, the entry is not inserted.
    fn insert(&mut self, batch_id: BatchId, batch_idx: u64, update: SnarkAccountUpdate) {
        if self.entries.len() < DEFAULT_UPDATE_CACHE_MAX_SIZE {
            self.entries.insert(batch_id, (batch_idx, update));
        }
    }

    /// Evict entries for batches that have been accepted (batch_idx < current_seq_no).
    fn evict_accepted(&mut self, current_seq_no: u64) {
        self.entries.retain(|_, (idx, _)| *idx >= current_seq_no);
        self.submitted.retain(|_, idx| *idx >= current_seq_no);
    }

    /// Whether an update for `batch_id` was handed to the OL at least once.
    fn was_submitted(&self, batch_id: &BatchId) -> bool {
        self.submitted.contains_key(batch_id)
    }

    /// Records that an update for `batch_id` (at `batch_idx`) reached the OL.
    fn mark_submitted(&mut self, batch_id: BatchId, batch_idx: u64) {
        self.submitted.insert(batch_id, batch_idx);
    }
}

/// Main update submitter task.
///
/// This task monitors for two triggers:
/// 1. New batch ready notifications
/// 2. OL chain status updates
///
/// On either trigger, it queries the OL client for the current account state, finds all batches in
/// `ProofReady` state starting from the next expected sequence number, and submits them in order.
/// Depends on OL to dedupe transactions already in mempool.
pub async fn create_update_submitter_task<C, S, ES, P>(
    ol_client: Arc<C>,
    batch_storage: Arc<S>,
    exec_storage: Arc<ES>,
    prover: Arc<P>,
    mut batch_ready_rx: watch::Receiver<Option<BatchId>>,
    mut ol_status_rx: watch::Receiver<OLFinalizedStatus>,
) where
    C: OLBlockClient + OLSubmitClient,
    S: BatchStorage,
    ES: ExecBlockStorage,
    P: BatchProver,
{
    let mut update_cache = UpdateCache::new();

    // run a first pass on start without waiting for any events
    if let Err(e) = process_ready_batches(
        ol_client.as_ref(),
        batch_storage.as_ref(),
        exec_storage.as_ref(),
        prover.as_ref(),
        &mut update_cache,
    )
    .await
    {
        counter!(OL_UPDATE_FAILURES).increment(1);
        error!(error = %e, "Update submitter error");
    }

    // afterwards, process ready batches at fixed intervals, and after ol or batch changes
    let mut poll_interval = time::interval(DEFAULT_POLL_INTERVAL);
    loop {
        tokio::select! {
            // Branch 1: New batch ready notification
            changed = batch_ready_rx.changed() => {
                if changed.is_err() {
                    warn!("batch_ready_rx closed; exiting");
                    return;
                }
            }
            // Branch 2: OL chain status update
            changed = ol_status_rx.changed() => {
                if changed.is_err() {
                    warn!("ol_status_rx closed; exiting");
                    return;
                }
            }
            // Branch 3: Poll interval tick
            _ = poll_interval.tick() => { }
        };

        if let Err(e) = process_ready_batches(
            ol_client.as_ref(),
            batch_storage.as_ref(),
            exec_storage.as_ref(),
            prover.as_ref(),
            &mut update_cache,
        )
        .await
        {
            counter!(OL_UPDATE_FAILURES).increment(1);
            error!(error = %e, "Update submitter error");
        }
    }
}

/// Process all ready batches starting from the next expected sequence number.
///
/// Queries the OL client for the current account state, then iterates through
/// batches in storage starting from the next expected sequence number. For each
/// batch in `ProofReady` state, it builds and submits an update.
async fn process_ready_batches(
    ol_client: &(impl OLBlockClient + OLSubmitClient),
    batch_storage: &impl BatchStorage,
    exec_storage: &impl ExecBlockStorage,
    prover: &impl BatchProver,
    update_cache: &mut UpdateCache,
) -> Result<()> {
    // Get latest account state from OL to determine next expected seq_no
    let account_state = ol_client.latest_account_state().await?;
    debug!(?account_state, "Latest account state");
    let next_sequence_no = *account_state.seq_no.inner();
    // Batch `n` carries update seq_no `n - 1`, so the OL tip includes batches up to
    // `next_sequence_no`.
    gauge!(BATCH_LATEST_IDX, "status" => "ol_latest").set(next_sequence_no as f64);
    // NOTE: ensure batch 0 (genesis batch) is never sent in an update.
    let next_batch_idx = next_sequence_no
        .checked_add(1)
        .ok_or_else(|| eyre!("max sequence number exceeded"))?; // shouldn't happen

    // Evict cache entries for batches that have been accepted
    update_cache.evict_accepted(next_sequence_no);

    let mut batch_idx = next_batch_idx;

    loop {
        let Some((batch, status)) = batch_storage.get_batch_by_idx(batch_idx).await? else {
            // No more batches
            debug!(%batch_idx, "Got no batch. breaking");
            break;
        };
        debug!(?batch, ?status, "Got batch");

        // Only process ProofReady batches
        let BatchStatus::ProofReady { da, proof } = status else {
            // Batch not ready yet, stop processing (must be sent in order)
            debug!(%batch_idx, "Batch not ready");
            break;
        };

        // Get update from cache or build it
        let batch_id = batch.id();
        let resubmission = update_cache.was_submitted(&batch_id);
        let update = if let Some(cached) = update_cache.get(&batch_id) {
            cached.clone()
        } else {
            let update = build_update_from_batch(&batch, &da, &proof, exec_storage, prover).await?;
            update_cache.insert(batch_id, batch_idx, update.clone());
            update
        };

        let seq_no = update.operation().seq_no();
        let outputs = update.operation().outputs();
        let l1_ref_count = update.operation().ledger_refs().l1_block_refs().len();
        let output_transfer_count = outputs.transfers().len();
        let output_message_count = outputs.messages().len();
        let output_message_value_sats: u64 = outputs
            .messages()
            .iter()
            .map(|message| message.payload().value().to_sat())
            .sum();
        let txid = ol_client.submit_update(update).await?;
        update_cache.mark_submitted(batch_id, batch_idx);
        counter!(OL_UPDATES_SUBMITTED, "kind" => if resubmission { "retry" } else { "first" })
            .increment(1);
        if !resubmission {
            counter!(OL_UPDATE_OUTPUTS, "kind" => "transfer")
                .increment(output_transfer_count as u64);
            counter!(OL_UPDATE_OUTPUTS, "kind" => "message").increment(output_message_count as u64);
        }

        info!(
            component = "alpen_ee_update_submitter",
            %batch_idx,
            ?batch_id,
            %txid,
            seq_no,
            proof_id = %proof,
            prev_block = %batch.prev_block(),
            last_block = %batch.last_block(),
            l1_ref_count,
            output_transfer_count,
            output_message_count,
            output_message_value_sats,
            "submitted snark update to OL"
        );

        batch_idx += 1;
    }

    Ok(())
}
