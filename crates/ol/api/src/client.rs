use async_trait::async_trait;
use strata_acct_types::MessageEntry;
use strata_identifiers::{Epoch, EpochCommitment, OLBlockCommitment, OLBlockId, OLTxId};
use strata_predicate::PredicateKey;
use strata_snark_acct_types::{ProofState, Seqno, SnarkAccountUpdate};
use thiserror::Error;

use crate::{AccountEpochSummary, OLChainStatus};

/// Reads the OL chain at epoch granularity.
///
/// Every node needs this view. `account_*` methods are scoped to the EE account the
/// client was built for.
#[cfg_attr(feature = "test-utils", mockall::automock)]
#[async_trait]
pub trait OLEpochClient: Sized + Send + Sync {
    /// Returns the current status of the OL chain.
    ///
    /// Includes the tip block commitment and confirmed/finalized epoch commitments.
    async fn chain_status(&self) -> Result<OLChainStatus, OLClientError>;

    /// Retrieves the account's epoch commitment and updates for the specified epoch.
    async fn account_epoch_summary(
        &self,
        epoch: Epoch,
    ) -> Result<AccountEpochSummary, OLClientError>;

    /// Returns the epoch commitment for the epoch in which this client's account
    /// was first created.
    async fn account_genesis_epoch(&self) -> Result<EpochCommitment, OLClientError>;
}

/// Returns the current status of the OL chain.
///
/// This is a checked version of [`OLEpochClient::chain_status`] that validates
/// the slot numbers of tip >= latest terminal >= confirmed >= finalized.
pub async fn chain_status_checked(
    client: &impl OLEpochClient,
) -> Result<OLChainStatus, OLClientError> {
    let status = client.chain_status().await?;
    if status.finalized.last_slot() > status.confirmed.last_slot()
        || status.confirmed.last_slot() > status.latest.last_slot()
        || status.latest.last_slot() > status.tip.slot()
    {
        return Err(OLClientError::InvalidChainStatusSlotOrder {
            tip: status.tip.slot(),
            latest: status.latest.last_slot(),
            confirmed: status.confirmed.last_slot(),
            finalized: status.finalized.last_slot(),
        });
    }
    Ok(status)
}

/// The EE account's view of one OL block: the block and the inbox messages it added.
#[derive(Debug, Clone)]
pub struct AccountBlockSummary {
    pub commitment: OLBlockCommitment,
    pub inbox_messages: Vec<MessageEntry>,
    pub next_inbox_msg_idx: u64,
}

/// The fields of an OL block header that the EE reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OLBlockHeader {
    pub commitment: OLBlockCommitment,
    pub parent_blkid: OLBlockId,
}

/// The EE account's state on the OL chain.
#[derive(Debug, Clone)]
pub struct AccountState {
    /// Next expected update sequence number.
    pub seq_no: Seqno,
    /// State stored in Account in OL.
    pub proof_state: ProofState,
    /// The predicate key the OL checks the next update against. Read with
    /// `seq_no`, so the two describe the same account state.
    pub update_vk: PredicateKey,
}

/// Reads the OL chain at block granularity.
///
/// Only the sequencer needs this view: it reads per-block inbox messages and the
/// account's state at the OL tip.
#[async_trait]
pub trait OLBlockClient: OLEpochClient {
    /// Retrieves the account's block summaries for the specified slot range (inclusive).
    ///
    /// Returns one summary, with the block's commitment and new inbox messages, for each
    /// slot from `min_slot` to `max_slot`.
    async fn account_block_summaries(
        &self,
        min_slot: u64,
        max_slot: u64,
    ) -> Result<Vec<AccountBlockSummary>, OLClientError>;

    /// Retrieves the header of the canonical OL block at `slot`.
    ///
    /// Reads only that block's header, so it works on an OL node that holds no
    /// block bodies at or below the parent's slot.
    async fn block_header(&self, slot: u64) -> Result<OLBlockHeader, OLClientError>;

    /// Retrieves this account's state at the OL chain's `Latest` block.
    async fn latest_account_state(&self) -> Result<AccountState, OLClientError>;
}

#[cfg(feature = "test-utils")]
mockall::mock! {
    /// Mock of an [`OLBlockClient`], together with its [`OLEpochClient`] supertrait.
    pub OLBlockClient {}

    #[async_trait]
    impl OLEpochClient for OLBlockClient {
        async fn chain_status(&self) -> Result<OLChainStatus, OLClientError>;
        async fn account_epoch_summary(
            &self,
            epoch: Epoch,
        ) -> Result<AccountEpochSummary, OLClientError>;
        async fn account_genesis_epoch(&self) -> Result<EpochCommitment, OLClientError>;
    }

    #[async_trait]
    impl OLBlockClient for OLBlockClient {
        async fn account_block_summaries(
            &self,
            min_slot: u64,
            max_slot: u64,
        ) -> Result<Vec<AccountBlockSummary>, OLClientError>;
        async fn block_header(&self, slot: u64) -> Result<OLBlockHeader, OLClientError>;
        async fn latest_account_state(&self) -> Result<AccountState, OLClientError>;
    }
}

/// Retrieves the account's block summaries with validation checks.
///
/// This is a checked version of [`OLBlockClient::account_block_summaries`] that validates:
/// - The slot range is valid (`min_slot <= max_slot`)
/// - The returned summary count matches the expected number of slots
pub async fn account_block_summaries_checked(
    client: &impl OLBlockClient,
    min_slot: u64,
    max_slot: u64,
) -> Result<Vec<AccountBlockSummary>, OLClientError> {
    if max_slot < min_slot {
        return Err(OLClientError::InvalidSlotRange { min_slot, max_slot });
    }

    let expected_len = (max_slot - min_slot + 1) as usize;
    let res = client.account_block_summaries(min_slot, max_slot).await?;
    if res.len() != expected_len {
        return Err(OLClientError::UnexpectedInboxMessageCount {
            expected: expected_len,
            actual: res.len(),
        });
    }

    Ok(res)
}

/// Submits the EE account's updates to the OL chain.
///
/// Submission goes through its own authenticated endpoint, so it is separate from
/// the read traits.
#[cfg_attr(feature = "test-utils", mockall::automock)]
#[async_trait]
pub trait OLSubmitClient {
    /// Submits an account update with proof to the OL chain sequencer.
    ///
    /// Returns the OL transaction ID assigned to the submitted update.
    async fn submit_update(&self, update: SnarkAccountUpdate) -> Result<OLTxId, OLClientError>;
}

/// Errors that can occur when interacting with the OL client.
#[derive(Debug, Error)]
pub enum OLClientError {
    /// End slot is less than or equal to start slot.
    #[error("invalid slot range (end_slot {max_slot} must be greater than start_slot {min_slot})")]
    InvalidSlotRange { min_slot: u64, max_slot: u64 },

    /// Received a different number of blocks than expected.
    #[error("unexpected block count (expected {expected} blocks, got {actual})")]
    UnexpectedBlockCount { expected: usize, actual: usize },

    /// Received a different number of operation lists than expected.
    #[error("unexpected operation count (expected {expected} operation lists, got {actual})")]
    UnexpectedOperationCount { expected: usize, actual: usize },

    /// Received a different number of operation lists than expected.
    #[error("unexpected inbox message count (expected {expected} message lists, got {actual})")]
    UnexpectedInboxMessageCount { expected: usize, actual: usize },

    /// Chain status slots are not in the correct order
    /// (tip >= latest terminal >= confirmed >= finalized).
    #[error(
        "unexpected chain status slot order (tip {tip}, latest {latest}, confirmed {confirmed}, finalized {finalized})"
    )]
    InvalidChainStatusSlotOrder {
        tip: u64,
        latest: u64,
        confirmed: u64,
        finalized: u64,
    },

    /// Network-related error occurred.
    #[error("network failure ({0})")]
    Network(String),

    /// RPC call failed.
    #[error("rpc failure ({0})")]
    Rpc(String),

    /// Other unspecified error.
    #[error(transparent)]
    Other(#[from] eyre::Error),
}

impl OLClientError {
    /// Creates a network error.
    pub fn network(msg: impl Into<String>) -> Self {
        Self::Network(msg.into())
    }

    /// Creates an RPC error.
    pub fn rpc(msg: impl Into<String>) -> Self {
        Self::Rpc(msg.into())
    }

    /// Returns true if the error is retryable (transient network/RPC errors).
    ///
    /// Validation errors and other non-transient errors are not retryable.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Network(_) | Self::Rpc(_))
    }
}
