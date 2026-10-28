use strata_identifiers::{EpochCommitment, OLBlockCommitment};

/// Status of the OL chain as reported by the paired OL node.
///
/// Ordered by slot from newest to oldest:
/// `tip >= latest >= confirmed >= finalized`.
#[derive(Debug, Clone, Copy)]
pub struct OLChainStatus {
    /// Head block of the OL chain.
    ///
    /// This is a block, not an epoch, so it can sit in the middle of an epoch
    /// that is not finished yet.
    pub tip: OLBlockCommitment,

    /// Latest epoch whose checkpoint has been seen on L1.
    ///
    /// The checkpoint may still be reorged out of L1. This is the epoch the EE
    /// tracks by default.
    pub confirmed: EpochCommitment,

    /// Latest epoch whose checkpoint is buried deep enough on L1 to be final.
    ///
    /// This epoch will not be reorged out.
    pub finalized: EpochCommitment,

    /// Latest epoch whose terminal block the OL fork-choice manager has processed.
    ///
    /// This is ahead of [`Self::confirmed()`] because it does not wait for the
    /// checkpoint to land on L1. Only the dev/test `Latest` epoch tracking mode
    /// advances against it.
    pub latest: EpochCommitment,
}

impl OLChainStatus {
    /// Returns the head block of the OL chain.
    pub fn tip(&self) -> &OLBlockCommitment {
        &self.tip
    }

    /// Returns the latest epoch whose checkpoint has been seen on L1.
    pub fn confirmed(&self) -> &EpochCommitment {
        &self.confirmed
    }

    /// Returns the latest epoch whose checkpoint is final on L1.
    pub fn finalized(&self) -> &EpochCommitment {
        &self.finalized
    }

    /// Returns the latest epoch processed by the OL, which may not be on L1 yet.
    pub fn latest(&self) -> &EpochCommitment {
        &self.latest
    }
}
