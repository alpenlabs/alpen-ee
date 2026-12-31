//! Fee estimation for the Alpen fee model (execution gas + Bitcoin DA).
//!
//! Exposes `alpen_estimateFees` (the explicit breakdown) and the shared quote logic used
//! by the `eth_estimateGas` override in the `call` module, which folds the DA fee into the
//! returned gas so standard wallets reserve enough to cover the separate DA charge.

use alloy_consensus::BlockHeader;
use alloy_eips::BlockNumberOrTag;
use alloy_json_rpc::RpcObject;
use alloy_network::TransactionBuilder;
use alloy_primitives::U256;
use alloy_rpc_types_eth::{
    state::{EvmOverrides, StateOverride},
    BlockId,
};
use alpen_params::HeaderExtra;
use alpen_primitives::BPS_DENOMINATOR;
use alpen_reth_evm::da_fee::{calc_diff_size, next_block_da_rate, DA_RATE_SAFETY_MARGIN_BPS};
use async_trait::async_trait;
use jsonrpsee::{core::RpcResult, proc_macros::rpc};
use reth_provider::ProviderError;
use reth_rpc_convert::RpcTxReq;
use reth_rpc_eth_api::{helpers::Call, EthApiTypes, FromEvmError, RpcConvert, RpcNodeCore};
use reth_rpc_eth_types::{error::FromEthApiError, EthApiError};
use reth_storage_api::BlockReaderIdExt;
use serde::{Deserialize, Serialize};

use crate::AlpenEthApi;

/// Quotes the DA fee (wei) for a diff of `diff_size` bytes at `da_rate`, including the
/// safety margin.
pub(crate) fn quote_da_fee(da_rate: u64, diff_size: u64) -> U256 {
    U256::from(da_rate)
        .saturating_mul(U256::from(diff_size))
        .saturating_mul(U256::from(BPS_DENOMINATOR + DA_RATE_SAFETY_MARGIN_BPS))
        / U256::from(BPS_DENOMINATOR)
}

/// Converts a DA fee (wei) into the gas headroom that covers it at `base_fee`.
///
/// Returns `ceil(da_fee / base_fee)`, or `0` when `base_fee` is zero (before the base-fee
/// floor lands the DA fee cannot be folded into gas).
pub(crate) fn da_fee_to_gas(da_fee: U256, base_fee: u64) -> u64 {
    if base_fee == 0 {
        return 0;
    }
    let base = U256::from(base_fee);
    ((da_fee + base - U256::from(1u64)) / base).saturating_to::<u64>()
}

/// Returns the DA rate to quote for the block after the one at `head_number`, from the head's
/// stamp and the configured `candidate_rate`.
///
/// The next block's version is not known here, so the quote uses the head's. On the last block
/// before V3 activates it is therefore still 0. Genesis has no stamp, so it says nothing about
/// the version of block 1. The quote there is the full candidate, the most block 1 can commit.
fn next_block_quote_rate(head_number: u64, head_extra: HeaderExtra, candidate_rate: u64) -> u64 {
    if head_number == 0 {
        return candidate_rate;
    }
    next_block_da_rate(
        head_extra.spec_version(),
        head_extra.da_rate(),
        candidate_rate,
    )
}

/// Components of a transaction's DA fee, measured by simulating it once.
pub(crate) struct DaFeeQuote {
    /// Raw EVM gas consumed by the simulated execution.
    pub gas_used: u64,
    /// EIP-1559 base fee per gas at the chain head (wei).
    pub base_fee: u64,
    /// Estimated per-transaction DA payload size (bytes).
    pub diff_size: u64,
    /// DA rate (wei per DA byte) used for the quote.
    pub da_rate: u64,
    /// DA fee (wei), including the safety margin.
    pub da_fee: U256,
}

/// Full fee breakdown for a transaction, returned by `alpen_estimateFees`.
///
/// Gas and byte-size fields are plain integers; wei amounts are quantities. `effective_gas`
/// is the value a standard wallet should sign as its gas limit so its own
/// `gasLimit * maxFeePerGas` reservation authorizes the separate DA fee.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeEstimate {
    /// Raw EVM gas consumed by execution.
    pub gas_used: u64,
    /// EIP-1559 base fee per gas at the chain head (wei).
    pub base_fee: u64,
    /// Estimated per-transaction DA payload size (bytes).
    pub diff_size: u64,
    /// DA rate (wei per DA byte) used for the estimate.
    pub da_rate: u64,
    /// DA fee charged for this transaction (wei), including the safety margin.
    pub da_fee: U256,
    /// Gas limit a standard wallet should sign: folds the DA fee into gas at `base_fee`.
    pub effective_gas: u64,
    /// Total fee (wei) the sender pays: execution fee (effective gas price * gas, i.e. base
    /// fee plus the priority tip) + DA fee.
    pub total_fee: U256,
}

impl<N, Rpc> AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
{
    /// Simulates `request` once and returns its DA fee components.
    ///
    /// Measures both the gas consumed and the resulting state-diff (the DA footprint) with
    /// the same `calc_diff_size` estimator the STF charge uses. `da_rate_override` carries the
    /// next-block policy ceiling for mutable sequencer estimates; historical estimates read the
    /// committed rate from the simulated block's header.
    pub(crate) async fn da_fee_quote(
        &self,
        request: RpcTxReq<
            <<AlpenEthApi<N, Rpc> as EthApiTypes>::RpcConvert as RpcConvert>::Network,
        >,
        at: BlockId,
        state_override: Option<StateOverride>,
        da_rate_override: Option<u64>,
    ) -> Result<DaFeeQuote, EthApiError> {
        let res = self
            .transact_call_at(request, at, EvmOverrides::new(state_override, None))
            .await?;
        let gas_used = res.result.tx_gas_used();

        // Read the base fee and any historical DA rate from the header of the block the
        // transaction is simulated against (`at`). Falls back to the latest header when `at`
        // does not resolve to a stored header (e.g. the pending tag).
        let header = match self
            .provider()
            .sealed_header_by_id(at)
            .map_err(EthApiError::from_eth_err::<ProviderError>)?
        {
            Some(header) => header,
            None => self
                .provider()
                .latest_header()
                .map_err(EthApiError::from_eth_err::<ProviderError>)?
                .ok_or_else(|| EthApiError::HeaderNotFound(BlockNumberOrTag::Latest.into()))?,
        };
        let header_extra = HeaderExtra::of_header(header.header())
            .map_err(ProviderError::other)
            .map_err(EthApiError::from_eth_err::<ProviderError>)?;
        // The simulation ran under this header's version, so its size rule is the one to quote.
        let diff_size = calc_diff_size(&res.state, header_extra.spec_version());
        let da_rate = da_rate_override
            .map(|candidate| next_block_quote_rate(header.number(), header_extra, candidate))
            .unwrap_or_else(|| header_extra.da_rate().unwrap_or(0));
        let base_fee = header.base_fee_per_gas().unwrap_or_default();
        let da_fee = quote_da_fee(da_rate, diff_size);

        Ok(DaFeeQuote {
            gas_used,
            base_fee,
            diff_size,
            da_rate,
            da_fee,
        })
    }

    /// Pins `at` to a concrete block id so a whole fee estimate is computed against a single
    /// snapshot.
    ///
    /// `latest`/number tags otherwise re-resolve independently on each downstream call (the
    /// breakdown quote and the effective-gas estimate), and a block arriving between those
    /// awaits would mix state and header-derived fee parameters from different heights.
    /// Concrete hashes pass through unchanged; a tag that does not resolve to a stored header
    /// (e.g. the `pending` tag) is left as-is.
    fn pin_block_id(&self, at: BlockId) -> Result<BlockId, EthApiError> {
        if matches!(at, BlockId::Hash(_)) {
            return Ok(at);
        }
        match self
            .provider()
            .sealed_header_by_id(at)
            .map_err(EthApiError::from_eth_err::<ProviderError>)?
        {
            Some(header) => Ok(header.hash().into()),
            None => Ok(at),
        }
    }
}

/// Alpen fee-estimation RPC namespace.
#[rpc(server, namespace = "alpen")]
pub trait AlpenFeeApi<TxReq: RpcObject> {
    /// Estimates the full fee (execution gas + Bitcoin DA) for a transaction.
    #[method(name = "estimateFees")]
    async fn estimate_fees(
        &self,
        request: TxReq,
        block_number: Option<BlockId>,
        state_override: Option<StateOverride>,
    ) -> RpcResult<FeeEstimate>;
}

#[async_trait]
impl<N, Rpc> AlpenFeeApiServer<RpcTxReq<Rpc::Network>> for AlpenEthApi<N, Rpc>
where
    N: RpcNodeCore,
    EthApiError: FromEvmError<N::Evm>,
    Rpc: RpcConvert<Primitives = N::Primitives, Error = EthApiError, Evm = N::Evm>,
    RpcTxReq<Rpc::Network>: RpcObject,
{
    async fn estimate_fees(
        &self,
        request: RpcTxReq<Rpc::Network>,
        block_number: Option<BlockId>,
        state_override: Option<StateOverride>,
    ) -> RpcResult<FeeEstimate> {
        // Snapshot the live rate before pinning `latest` to a concrete block. Both the
        // effective-gas estimate and breakdown quote must use this same value.
        let requested_block = block_number.unwrap_or_default();
        let da_rate = self.live_da_fee_rate(requested_block);

        // Pin the requested block so the simulations use the same state and base fee;
        // `latest` would otherwise be re-resolved by each call below.
        let block = self.pin_block_id(requested_block)?;

        // Resolve the signed gas limit first. `effective_gas` is the value a wallet signs as
        // its gas limit, so it must be a safe gas *limit*, not the gas *used* by one roomy
        // simulation: the two differ for txs whose minimum viable limit exceeds their
        // consumption (EIP-150 63/64 forwarding, branching on `gasleft()`). Delegate to the
        // same path as `eth_estimateGas`, which binary-searches the execution gas and folds in
        // the DA-fee headroom.
        let effective_gas = self
            .estimate_gas_at_with_da_rate(request.clone(), block, state_override.clone(), da_rate)
            .await?
            .saturating_to::<u64>();

        // Quote the breakdown *at that signed limit* so `gas_used`, `diff_size`, `da_fee`, and
        // `base_fee` describe the transaction as it will execute at inclusion — a roomy quote
        // could report a different gas/diff (and thus DA fee) for a `gasleft()`- or EIP-150-
        // sensitive contract than the one the wallet ultimately signs.
        let mut quote_request = request.clone();
        quote_request.as_mut().set_gas_limit(effective_gas);
        let quote = self
            .da_fee_quote(quote_request, block, state_override, da_rate)
            .await?;

        // The execution fee is paid at the transaction's *effective* gas price, which the
        // beneficiary receives in full (base fee + priority tip) — so the total must use it,
        // not the base fee alone.
        let effective_gas_price = {
            let tx = request.as_ref();
            if let Some(gas_price) = tx.gas_price() {
                // Legacy / EIP-2930: the gas price already includes any tip.
                gas_price
            } else {
                // EIP-1559: base fee plus the tip, capped by the fee ceiling.
                let tip = tx.max_priority_fee_per_gas().unwrap_or(0);
                let max_fee = tx.max_fee_per_gas().unwrap_or(u128::MAX);
                (quote.base_fee as u128).saturating_add(tip).min(max_fee)
            }
        };

        let total_fee = U256::from(quote.gas_used).saturating_mul(U256::from(effective_gas_price))
            + quote.da_fee;

        Ok(FeeEstimate {
            gas_used: quote.gas_used,
            base_fee: quote.base_fee,
            diff_size: quote.diff_size,
            da_rate: quote.da_rate,
            da_fee: quote.da_fee,
            effective_gas,
            total_fee,
        })
    }
}

#[cfg(test)]
mod tests {
    use alpen_params::AlpenSpecId;

    use super::*;

    #[test]
    fn quote_is_zero_on_a_head_below_v3() {
        for version in [AlpenSpecId::V0, AlpenSpecId::V1, AlpenSpecId::V2] {
            let head = HeaderExtra::new(version, 100);
            assert_eq!(next_block_quote_rate(1, head, 500), 0, "{version:?}");
        }
    }

    #[test]
    fn quote_follows_the_bounded_config_from_v3() {
        let head = HeaderExtra::new(AlpenSpecId::V3, 100);
        assert_eq!(next_block_quote_rate(1, head, 105), 105);
        assert_eq!(next_block_quote_rate(1, head, 500), 110);
    }

    /// Block 1 may be a V3 block, and nothing bounds its rate.
    #[test]
    fn quote_on_genesis_is_the_config() {
        let genesis = HeaderExtra::new(AlpenSpecId::V0, 0);
        assert_eq!(next_block_quote_rate(0, genesis, 500), 500);
    }
}
