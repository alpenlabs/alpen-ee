use core::error;
use std::sync::{atomic::AtomicU64, Arc};

use alpen_params::AlpenSpecId;
use reth_evm::{eth::EthEvmContext, precompiles::PrecompilesMap, Database, EvmEnv, EvmFactory};
use revm::{
    context::{
        result::{EVMError, HaltReason},
        BlockEnv, TxEnv,
    },
    inspector::NoOpInspector,
    interpreter::interpreter::EthInterpreter,
    Context, Inspector, MainBuilder, MainContext,
};
use revm_primitives::{hardfork::SpecId, U256};
use strata_bridge_params::BridgeParams;

use crate::{
    apis::AlpenAlloyEvm, da_fee::DA_COVERAGE_UNKNOWN, precompiles::create_precompiles_map,
};

/// Per-transaction gas-limit cap, as a multiple of the block gas limit.
///
/// A transaction's signed `gas_limit` may exceed the block gas limit — it is the
/// DA-inflated *authorized* envelope (execution gas + DA-fee headroom), not execution work —
/// and execution is not otherwise capped. This bound (enforced by the EIP-7825 check in
/// [`crate::apis::validation`], before execution) limits how much a single transaction, or a
/// crafted invalid block's transaction, can force a re-executor to run: at most this multiple
/// of the block's real gas budget. It is generous enough for legitimate DA-heavy transactions
/// (whose real execution must still fit the block) while turning the otherwise balance-bounded
/// per-tx work into a small constant factor of block work.
///
/// RPC calls run under this bound too, and it is the only per-tx bound they have. The node's
/// RPC lowers `--rpc.gascap` to it, so a call that omits `gas` is not rejected.
///
/// NOTE(fee-model, calibration): tune against the maximum realistic DA headroom
/// (`da_rate * diff_size / base_fee`) for a block-filling storage-heavy transaction.
pub const TX_GAS_LIMIT_BLOCK_MULTIPLE: u64 = 4;

/// Custom EVM configuration.
///
/// Carries only the bridge withdrawal policy used for precompile validation — it is a pure,
/// shareable config object with no interior-mutable per-execution state.
///
/// Neither the per-block DA rate (an input) nor the per-transaction DA-coverage report (an
/// output) is held here. reth's `EvmEnv` plumbing cannot thread a per-block value into
/// [`EvmFactory::create_evm`], so [`crate::config::AlpenEvmConfig`] stamps the rate onto each
/// freshly created EVM (via [`crate::apis::AlpenAlloyEvm::set_da_rate`]), and each EVM owns
/// its own coverage cell (minted below, read via
/// [`AlpenAlloyEvm::da_report_handle`](crate::apis::AlpenAlloyEvm::da_report_handle)). Both
/// therefore ride the per-execution EVM rather than shared factory state, which keeps
/// concurrent executions race-free.
///
/// The factory must not depend on the Alpen spec version. reth creates the EVM before it has
/// the block's execution context, and the node's multi-version config hands every version the
/// same factory. A per-version EVM setting has to travel on the execution context and be
/// applied in [`create_executor`](reth_evm::block::BlockExecutorFactory::create_executor),
/// the way the DA rate is.
///
/// Only [`crate::config::AlpenEvmConfig`] builds one, from the chain params, so the node and
/// the provers cannot end up with different withdrawal policies.
#[derive(Debug, Clone)]
pub struct AlpenEvmFactory {
    bridge_params: BridgeParams,
}

impl AlpenEvmFactory {
    /// Creates a factory whose precompiles validate against `bridge_params`.
    pub(crate) fn new(bridge_params: BridgeParams) -> Self {
        Self { bridge_params }
    }

    /// Returns the bridge withdrawal policy the precompiles validate against.
    pub fn bridge_params(&self) -> &BridgeParams {
        &self.bridge_params
    }
}

/// Mints a fresh per-EVM DA-coverage report cell, initialised to
/// [`DA_COVERAGE_UNKNOWN`] so an unwritten cell is never read as covered.
fn new_da_report_cell() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(DA_COVERAGE_UNKNOWN))
}

impl EvmFactory for AlpenEvmFactory {
    type Evm<DB: Database, I: Inspector<EthEvmContext<DB>, EthInterpreter>> = AlpenAlloyEvm<DB, I>;
    type Tx = TxEnv;
    type Error<DBError: error::Error + Send + Sync + 'static> = EVMError<DBError>;
    type HaltReason = HaltReason;
    type Context<DB: Database> = EthEvmContext<DB>;
    type Spec = SpecId;
    type BlockEnv = BlockEnv;
    type Precompiles = PrecompilesMap;

    fn create_evm<DB: Database>(&self, db: DB, mut input: EvmEnv) -> Self::Evm<DB, NoOpInspector> {
        // Cap the per-tx gas limit at a multiple of the block gas limit (never loosening any
        // existing cap). Enforced before execution by the EIP-7825
        // check in `validation::validate_env`. Set on the cfg so host and guest agree — both
        // build the EVM here, and the bound is derived from the committed block gas limit.
        let tx_gas_cap = input
            .block_env
            .gas_limit
            .saturating_mul(TX_GAS_LIMIT_BLOCK_MULTIPLE);
        input.cfg_env.tx_gas_limit_cap = Some(
            input
                .cfg_env
                .tx_gas_limit_cap
                .map_or(tx_gas_cap, |c| c.min(tx_gas_cap)),
        );

        // The env carries only the fork, so this is the newest version's set. Block execution
        // replaces it with the block's own version's set in `create_executor`.
        let precompiles = create_precompiles_map(
            AlpenSpecId::latest(),
            input.cfg_env.spec,
            self.bridge_params,
        );

        let evm = Context::mainnet()
            .with_db(db)
            .with_cfg(input.cfg_env)
            .with_block(input.block_env)
            .build_mainnet_with_inspector(NoOpInspector {})
            .with_precompiles(precompiles);

        // The DA rate is stamped per block by `AlpenEvmConfig`; a freshly built EVM starts
        // dormant (rate 0) until then. Each EVM owns its own DA-coverage report cell.
        AlpenAlloyEvm::new(evm, false, U256::ZERO, new_da_report_cell())
    }

    fn create_evm_with_inspector<DB: Database, I: Inspector<Self::Context<DB>, EthInterpreter>>(
        &self,
        db: DB,
        input: EvmEnv,
        inspector: I,
    ) -> Self::Evm<DB, I> {
        AlpenAlloyEvm::new(
            self.create_evm(db, input)
                .into_inner()
                .with_inspector(inspector),
            true,
            U256::ZERO,
            new_da_report_cell(),
        )
    }
}
