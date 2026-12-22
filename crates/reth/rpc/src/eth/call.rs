use core::future::Future;

use alloy_consensus::BlockHeader;
use alloy_network::TransactionBuilder;
use alloy_primitives::U256;
use alloy_rpc_types_eth::{state::StateOverride, AccessListResult, BlockId};
use alpen_reth_evm::evm::TX_GAS_LIMIT_BLOCK_MULTIPLE;
use reth_evm::revm::context::Block;
use reth_rpc_convert::{RpcConvert, RpcTxReq};
use reth_rpc_eth_api::{
    helpers::{estimate::EstimateCall, Call, EthCall, LoadPendingBlock, LoadState, SpawnBlocking},
    EthApiTypes, FromEvmError, RpcNodeCore,
};
use reth_rpc_eth_types::EthApiError;
use reth_storage_api::BlockReaderIdExt;

use crate::{eth::fees::da_fee_to_gas, AlpenEthApi};

/// Cap on the DA-gas fixpoint iterations in [`AlpenEthApi::estimate_gas_at`].
///
/// The signed gas limit is `raw_gas + da_gas`, and the DA gas depends (for `gasleft()`- or
/// EIP-150-sensitive contracts) on the limit the diff is measured at, so the two are solved
/// by iteration. The DA gas is a small, weakly-dependent addend that settles in a step or
/// two; this bounds the worst case for a pathological contract that never converges.
const DA_GAS_FIXPOINT_ITERS: usize = 3;

impl<N, Rpc> EthCall for AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
{
    /// Builds the access list as reth does, with the request's `gas` first lowered to
    /// `--rpc.gascap` and to the EVM's per-tx cap at the target block.
    ///
    /// Unlike `eth_call`, reth's `create_access_list_with` never applies `--rpc.gascap`. A
    /// request with `gas` above the EVM's per-tx cap would then fail with "intrinsic gas too
    /// high" instead of running at the limit.
    ///
    /// NOTE(reth-upgrade): reth 2.11 applies `--rpc.gascap` itself, through
    /// `prepare_call_env`. Drop this override once the node is on it.
    async fn create_access_list_at(
        &self,
        mut request: RpcTxReq<<Self::RpcConvert as RpcConvert>::Network>,
        block_number: Option<BlockId>,
        state_override: Option<StateOverride>,
    ) -> Result<AccessListResult, Self::Error> {
        let (evm_env, at) = self.evm_env_at(block_number.unwrap_or_default()).await?;

        let gas_cap = self.inner.eth_api().gas_cap();
        if gas_cap != 0 {
            let gas_cap = evm_bounded_gas_cap(gas_cap, evm_env.block_env.gas_limit());
            if request
                .as_ref()
                .gas_limit()
                .is_some_and(|gas| gas > gas_cap)
            {
                request.as_mut().set_gas_limit(gas_cap);
            }
        }

        self.spawn_blocking_io_fut(async move |this| {
            this.create_access_list_with(evm_env, at, request, state_override)
                .await
        })
        .await
    }
}

impl<N, Rpc> AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
{
    /// Estimates effective gas using one DA rate snapshot for every simulation pass.
    pub(crate) async fn estimate_gas_at_with_da_rate(
        &self,
        request: RpcTxReq<
            <<AlpenEthApi<N, Rpc> as EthApiTypes>::RpcConvert as RpcConvert>::Network,
        >,
        at: BlockId,
        state_override: Option<StateOverride>,
        da_rate: Option<u64>,
    ) -> Result<U256, <AlpenEthApi<N, Rpc> as EthApiTypes>::Error>
    where
        Self: LoadPendingBlock,
    {
        // reth's standard binary-search estimate for the execution-gas component.
        let (evm_env, resolved_at) = self.evm_env_at(at).await?;
        let exec_request = request.clone();
        let exec_override = state_override.clone();
        let raw_gas = self
            .spawn_blocking_io_fut(move |this| async move {
                let state = this.state_at_block_id(resolved_at).await?;
                EstimateCall::estimate_gas_with(&this, evm_env, exec_request, state, exec_override)
            })
            .await?;

        // Fold in the DA-fee headroom so the signed gas limit reserves enough to cover
        // the separate DA charge. Quote against `resolved_at` — the concrete block the
        // raw-gas simulation ran on — not the caller's `at`, so a block landing between
        // the awaits can't pair execution gas from one block with a DA diff, rate, and
        // base fee from another.
        //
        // The DA fee is sized from the transaction's state diff, which for `gasleft()`-
        // or EIP-150-sensitive contracts can depend on the gas limit. So the quote must
        // simulate at the same limit the wallet will ultimately sign (`raw_gas +
        // da_gas`), not a roomy default — otherwise a contract that branches on remaining
        // gas could produce a different diff (and DA fee) at inclusion than was quoted.
        // The signed limit itself depends on the DA gas, so iterate to a (capped)
        // fixpoint.
        // Track the largest DA headroom seen across the probed limits. A well-behaved
        // contract reaches a fixpoint (the quote taken *at* `effective_gas` reproduces
        // it) within a couple of passes; a pathological one whose diff size oscillates
        // with the gas limit may not. If the loop exits without a verified fixpoint we
        // fall back to `raw_gas + max_da_gas` — an upper bound over every limit probed —
        // so the returned envelope is never smaller than any single pass required.
        // Over-reserving only enlarges the signed gas *limit* (unused gas is refunded),
        // whereas under-reserving would get the tx skipped as DA-undercovered at build.
        let mut effective_gas = raw_gas;
        let mut max_da_gas = 0u64;
        let mut converged = false;
        for _ in 0..DA_GAS_FIXPOINT_ITERS {
            let mut quote_request = request.clone();
            quote_request
                .as_mut()
                .set_gas_limit(effective_gas.saturating_to::<u64>());
            let quote = self
                .da_fee_quote(quote_request, resolved_at, state_override.clone(), da_rate)
                .await?;
            let da_gas = da_fee_to_gas(quote.da_fee, quote.base_fee);
            max_da_gas = max_da_gas.max(da_gas);
            let next = raw_gas.saturating_add(U256::from(da_gas));
            // Fixpoint verified: the DA headroom quoted *at* `effective_gas` folds back
            // to exactly `effective_gas`, so the signed limit covers its own diff.
            if next == effective_gas {
                converged = true;
                break;
            }
            effective_gas = next;
        }
        if !converged {
            effective_gas = raw_gas.saturating_add(U256::from(max_da_gas));
        }
        Ok(effective_gas)
    }
}

impl<N, Rpc> EstimateCall for AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
{
    /// Returns the **effective gas** for the transaction: reth's standard execution-gas
    /// estimate plus the gas headroom needed to cover the separate Bitcoin-DA fee.
    ///
    /// This keeps unmodified EVM wallets compatible: they call `eth_estimateGas`, sign the
    /// returned value as `gasLimit`, and their own `gasLimit * maxFeePerGas` reservation
    /// then authorizes the DA charge deducted in-EVM at inclusion. Execution is still
    /// billed on actual `gas_used` (unused gas refunded); the inflation is a reservation
    /// envelope, not extra gas spent.
    fn estimate_gas_at(
        &self,
        request: RpcTxReq<<Self::RpcConvert as RpcConvert>::Network>,
        at: BlockId,
        state_override: Option<StateOverride>,
    ) -> impl Future<Output = Result<U256, Self::Error>> + Send
    where
        Self: LoadPendingBlock,
    {
        let da_rate = self.live_da_fee_rate(at);
        self.estimate_gas_at_with_da_rate(request, at, state_override, da_rate)
    }
}

impl<N, Rpc> Call for AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
{
    /// Returns `--rpc.gascap`, lowered to the per-tx gas cap the EVM enforces at the latest
    /// block.
    ///
    /// reth runs a call that omits `gas` at this limit. The EVM rejects any tx above
    /// [`TX_GAS_LIMIT_BLOCK_MULTIPLE`] times the block gas limit before it runs, so a larger
    /// limit would make every such call fail with "intrinsic gas too high".
    fn call_gas_limit(&self) -> u64 {
        let gas_cap = self.inner.eth_api().gas_cap();
        match self.provider().latest_header() {
            Ok(Some(header)) => evm_bounded_gas_cap(gas_cap, header.gas_limit()),
            _ => gas_cap,
        }
    }

    #[inline]
    fn max_simulate_blocks(&self) -> u64 {
        self.inner.eth_api().max_simulate_blocks()
    }

    #[inline]
    fn evm_memory_limit(&self) -> u64 {
        self.inner.eth_api().evm_memory_limit()
    }
}

/// Lowers `gas_cap` to the per-tx gas cap the EVM enforces for a block with
/// `block_gas_limit`.
fn evm_bounded_gas_cap(gas_cap: u64, block_gas_limit: u64) -> u64 {
    gas_cap.min(block_gas_limit.saturating_mul(TX_GAS_LIMIT_BLOCK_MULTIPLE))
}

#[cfg(test)]
mod tests {
    use super::evm_bounded_gas_cap;

    const BLOCK_GAS_LIMIT: u64 = 36_000_000;

    #[test]
    fn gas_cap_above_evm_cap_is_lowered() {
        assert_eq!(
            evm_bounded_gas_cap(600_000_000, BLOCK_GAS_LIMIT),
            144_000_000
        );
    }

    #[test]
    fn gas_cap_below_evm_cap_is_kept() {
        assert_eq!(evm_bounded_gas_cap(50_000_000, BLOCK_GAS_LIMIT), 50_000_000);
    }
}
