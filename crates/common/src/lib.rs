//! Common traits and types for Alpen execution environment components.

#[cfg(test)]
use mockall as _;

pub mod metrics;
mod traits;
mod types;
mod utils;

pub use traits::{
    block_production::BlockProductionControl,
    da::{BatchDaProvider, DaStatus, EvmCodeProvider, HeaderSummaryProvider},
    prover::{BatchProver, ProofGenerationStatus},
};
#[cfg(feature = "test-utils")]
pub use traits::{da::MockBatchDaProvider, prover::MockBatchProver};
pub use types::{
    accessed_state::{AccessedAccount, AccessedStateRecord},
    batch::{Batch, BatchId, BatchStatus, L1DaBlockInfo, L1DaBlockRef},
    blocknumhash::BlockNumHash,
    chunk::{Chunk, ChunkId, ChunkStatus},
    consensus_heads::ConsensusHeads,
    ee_account_state::EeAccountStateAtEpoch,
    exec_record::{ExecBlockPayload, ExecBlockRecord},
    ol_chain_status::OLFinalizedStatus,
    prover::{Proof, ProofId},
    prover_task_key::{
        decode_batch_task_key, decode_chunk_task_key, encode_batch_task_key, encode_chunk_task_key,
        ProverTaskKeyDecodeError, ProverTaskKeyKind, RANGE_TASK_KEY_BYTES,
    },
};
pub use utils::{
    clock::{Clock, SystemClock},
    ledger_refs::build_ledger_refs_from_da,
};
