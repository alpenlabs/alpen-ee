use std::{
    cell::Cell,
    io,
    sync::{atomic::Ordering, Arc},
};

use alloy_consensus::{Header, Transaction};
use alloy_eips::eip4895::Withdrawals;
use alpen_params::{FeeSpec, HeaderExtra};
use alpen_primitives::{
    extract_withdrawal_intents, WithdrawalIntent, BRIDGEOUT_PRECOMPILE_ADDRESS,
};
use alpen_reth_evm::{
    base_fee::next_floored_base_fee,
    da_fee::{next_block_da_rate, DA_COVERAGE_CAPPED, DA_COVERAGE_UNKNOWN},
};
use reth_basic_payload_builder::*;
use reth_chainspec::{ChainSpec, ChainSpecProvider, EthChainSpec, EthereumHardforks};
use reth_errors::{BlockExecutionError, BlockValidationError};
use reth_ethereum_payload_builder::EthereumBuilderConfig;
use reth_ethereum_primitives::{EthPrimitives, Receipt, TransactionSigned};
use reth_evm::{
    block::CommitChanges,
    execute::{BlockBuilder, BlockBuilderOutcome},
    Evm, NextBlockEnvAttributes,
};
use reth_node_api::{ConfigureEvm, FullNodeTypes, NodeTypes};
use reth_node_builder::{components::PayloadBuilderBuilder, BuilderContext, PayloadBuilderConfig};
use reth_payload_builder::{BlobSidecars, EthBuiltPayload, PayloadBuilderError};
use reth_primitives_traits::transaction::error::InvalidTransactionError;
use reth_provider::{HeaderProvider, StateProviderFactory};
use reth_revm::database::StateProviderDatabase;
use reth_transaction_pool::{
    error::InvalidPoolTransactionError, BestTransactions, BestTransactionsAttributes,
    PoolTransaction, TransactionPool, ValidPoolTransaction,
};
use revm::{context::Block, database::State};
use revm_primitives::U256;
use tracing::{debug, info, trace, warn};

use crate::{
    block_witness::build_block_witness_from_executed_state,
    da_fee_rate::DaFeeRateHandle,
    engine::AlpenEngineTypes,
    evm_config::MultiSpecEvmConfig,
    payload::{AlpenBuiltPayload, AlpenPayloadAttributes},
};

/// Intrinsic gas floor of the cheapest possible transaction (a plain value transfer).
///
/// Used to stop filling a block once the remaining gas can't fit even a minimal tx.
/// Block space is accounted on actual `gas_used`, so we do not pre-reject on the
/// DA-inflated signed `gas_limit`; the precise per-tx fit is checked post-execution.
const MIN_TX_GAS_LIMIT: u64 = 21_000;

/// A custom payload service builder that supports the custom engine types
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AlpenPayloadBuilderBuilder {
    /// Provides read-only access to the DA rate sampled by each payload attempt.
    pub da_fee_rate_handle: DaFeeRateHandle,
    /// Fee settings of each spec version, from the chain params artifact.
    pub fee_spec: FeeSpec,
}

impl<Node, Pool> PayloadBuilderBuilder<Node, Pool, MultiSpecEvmConfig>
    for AlpenPayloadBuilderBuilder
where
    Node: FullNodeTypes<
        Types: NodeTypes<
            Payload = AlpenEngineTypes,
            ChainSpec = ChainSpec,
            Primitives = EthPrimitives,
        >,
    >,
    Pool: TransactionPool<Transaction: PoolTransaction<Consensus = TransactionSigned>>
        + Unpin
        + 'static,
{
    type PayloadBuilder = AlpenPayloadBuilder<Pool, Node::Provider>;

    async fn build_payload_builder(
        self,
        ctx: &BuilderContext<Node>,
        pool: Pool,
        evm_config: MultiSpecEvmConfig,
    ) -> eyre::Result<Self::PayloadBuilder> {
        let conf = ctx.payload_builder_config();
        let chain = ctx.chain_spec().chain();
        let gas_limit = conf.gas_limit_for(chain);

        Ok(AlpenPayloadBuilder::new(
            ctx.provider().clone(),
            pool,
            evm_config,
            EthereumBuilderConfig::new().with_gas_limit(gas_limit),
            self.da_fee_rate_handle,
            self.fee_spec,
        ))
    }
}

/// The type responsible for building custom payloads
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AlpenPayloadBuilder<Pool, Client> {
    /// Client providing access to node state.
    client: Client,
    /// Transaction pool.
    pool: Pool,
    /// The node's version-aware EVM config; payload jobs select the inner
    /// per-version config by the version carried on their attributes.
    evm_config: MultiSpecEvmConfig,
    /// Payload builder configuration.
    builder_config: EthereumBuilderConfig,
    /// Provides the DA rate sampled and frozen by each payload attempt.
    da_fee_rate_handle: DaFeeRateHandle,
    /// Fee settings of each spec version, from the chain params artifact.
    fee_spec: FeeSpec,
}

impl<Pool, Client> AlpenPayloadBuilder<Pool, Client> {
    /// `StrataPayloadBuilder` constructor.
    pub fn new(
        client: Client,
        pool: Pool,
        evm_config: MultiSpecEvmConfig,
        builder_config: EthereumBuilderConfig,
        da_fee_rate_handle: DaFeeRateHandle,
        fee_spec: FeeSpec,
    ) -> Self {
        Self {
            client,
            pool,
            evm_config,
            builder_config,
            da_fee_rate_handle,
            fee_spec,
        }
    }
}

impl<Pool, Client> PayloadBuilder for AlpenPayloadBuilder<Pool, Client>
where
    Client: StateProviderFactory
        + ChainSpecProvider<ChainSpec = ChainSpec>
        + HeaderProvider<Header = Header>
        + Clone,
    Pool: TransactionPool<Transaction: PoolTransaction<Consensus = TransactionSigned>>,
{
    type Attributes = AlpenPayloadAttributes;
    type BuiltPayload = AlpenBuiltPayload;

    fn try_build(
        &self,
        args: BuildArguments<Self::Attributes, Self::BuiltPayload>,
    ) -> Result<BuildOutcome<Self::BuiltPayload>, PayloadBuilderError> {
        let da_rate = self.da_fee_rate_handle.current_rate();

        try_build_payload::<Pool, Client, _>(
            &self.evm_config,
            da_rate,
            &self.fee_spec,
            self.client.clone(),
            self.builder_config.clone(),
            args,
            |attributes| self.pool.best_transactions_with_attributes(attributes),
        )
    }

    fn build_empty_payload(
        &self,
        config: PayloadConfig<Self::Attributes>,
    ) -> Result<Self::BuiltPayload, PayloadBuilderError> {
        let args = BuildArguments::new(
            Default::default(),
            None,
            None,
            config,
            Default::default(),
            None,
        );
        self.try_build(args)?
            .into_payload()
            .ok_or_else(|| PayloadBuilderError::MissingPayload)
    }
}

type BestTransactionsIter<Pool> = Box<
    dyn BestTransactions<Item = Arc<ValidPoolTransaction<<Pool as TransactionPool>::Transaction>>>,
>;

/// Constructs an Ethereum transaction payload using the best transactions from the pool.
///
/// Given build arguments including an Ethereum client, transaction pool,
/// and configuration, this function creates a transaction payload. Returns
/// a res ult indicating success with the payload or an error in case of failure.
///
/// Adapted from
/// [default_ethereum_payload](reth_ethereum_payload_builder::default_ethereum_payload)
#[inline]
fn try_build_payload<Pool, Client, F>(
    evm_config: &MultiSpecEvmConfig,
    candidate_da_rate: u64,
    fee_spec: &FeeSpec,
    client: Client,
    builder_config: EthereumBuilderConfig,
    args: BuildArguments<AlpenPayloadAttributes, AlpenBuiltPayload>,
    best_txs: F,
) -> Result<BuildOutcome<AlpenBuiltPayload>, PayloadBuilderError>
where
    Client: StateProviderFactory
        + ChainSpecProvider<ChainSpec: EthereumHardforks>
        + HeaderProvider<Header = Header>,
    Pool: TransactionPool<Transaction: PoolTransaction<Consensus = TransactionSigned>>,
    F: FnOnce(BestTransactionsAttributes) -> BestTransactionsIter<Pool>,
{
    let BuildArguments {
        mut cached_reads,
        config,
        cancel,
        best_payload,
        ..
    } = args;
    let PayloadConfig {
        parent_header,
        attributes,
        payload_id,
    } = config;
    // Refuse a spec version this binary has no variant for: it was resolved by newer code,
    // and failing beats building under rules older than the ones asked for.
    let spec_version = attributes
        .alpen_spec_version()
        .map_err(PayloadBuilderError::other)?;
    let attributes = attributes.inner;

    // The stamp this block commits to: the version it builds under and the DA rate it
    // charges. Execution charges the stamp's rate and the assembler writes the same stamp
    // into the header, so the charge and the commitment cannot drift and the block
    // re-executes to the same state root. V0 headers have no rate field, so V0 blocks charge
    // no DA fee, just like the blocks the deployed V0 binary builds. V1 and V2 blocks commit a
    // rate of 0 whatever the config says.
    let parent_rate = HeaderExtra::of_header(parent_header.header())
        .map_err(PayloadBuilderError::other)?
        .da_rate();
    let header_extra = HeaderExtra::new(
        spec_version,
        next_block_da_rate(spec_version, parent_rate, candidate_da_rate),
    );
    let da_rate = header_extra.da_rate().unwrap_or(0);
    let versioned_config = evm_config.config_for(spec_version);

    let state_provider = client.state_by_block_hash(parent_header.hash())?;
    let state = StateProviderDatabase::new(&state_provider);
    let mut db = State::builder()
        .with_database(cached_reads.as_db_mut(state))
        .with_bundle_update()
        .build();

    let next_block_attrs = NextBlockEnvAttributes {
        timestamp: attributes.timestamp,
        suggested_fee_recipient: attributes.suggested_fee_recipient,
        prev_randao: attributes.prev_randao,
        gas_limit: builder_config.gas_limit(parent_header.gas_limit),
        parent_beacon_block_root: attributes.parent_beacon_block_root,
        withdrawals: Some(Withdrawals::new(
            attributes.withdrawals.clone().unwrap_or_default(),
        )),
        // The assembler writes the context's stamp into `extra_data`, so this value never
        // reaches a built header.
        extra_data: builder_config.extra_data.clone(),
        slot_number: attributes.slot_number,
    };

    // Use the same next-block fee rule as host validation, with the floor of the version
    // being built. Reth's `next_evm_env` defaults a missing parent base fee to zero, so
    // clamping its result would build an invalid London-activation block when the configured
    // floor is below the EIP-1559 initial base fee.
    //
    // The env comes from the version's config. The builder is driven through the multi-spec
    // config, which picks the executor and assembler by the context's stamp, so the rules the
    // block builds under are the rules its header claims.
    let chain_spec = versioned_config.chain_spec().clone();
    let next_number = parent_header
        .number
        .checked_add(1)
        .ok_or_else(|| PayloadBuilderError::other(io::Error::other("block number overflow")))?;
    let mut evm_env = versioned_config
        .next_evm_env(&parent_header, &next_block_attrs)
        .map_err(PayloadBuilderError::other)?;
    if let Some(base_fee) = next_floored_base_fee(
        parent_header.header(),
        chain_spec.as_ref(),
        next_number,
        attributes.timestamp,
        fee_spec.base_fee_floor(spec_version),
    ) {
        evm_env.block_env.basefee = base_fee;
    }

    let evm = evm_config.evm_with_env(&mut db, evm_env);
    let block_ctx = evm_config
        .context_for_next_block_with(&parent_header, next_block_attrs, header_extra)
        .map_err(PayloadBuilderError::other)?;
    let mut builder = evm_config.create_block_builder(evm, &parent_header, block_ctx);

    // Shared handle to *this build EVM's* DA-coverage cell: the in-EVM charge writes it per
    // transaction (`CAPPED` means the DA fee was capped by the tx's unused authorized gas —
    // under-covered / would be subsidized), and the tx loop reads it to skip such txs (see
    // the sequencer-admission skip below). Owned by the EVM, not shared factory state.
    let da_report = builder.evm().da_report_handle();

    // Fork queries must agree with the EVM env, so use the per-version spec
    // the block builds under, not the node's boot chain spec.
    debug!(target: "payload_builder", id=%payload_id, parent_header = ?parent_header.hash(), parent_number = parent_header.number, "building new payload");
    let mut cumulative_gas_used = 0;
    let block_gas_limit: u64 = builder.evm_mut().block().gas_limit;

    let base_fee = builder.evm_mut().block().basefee;

    let mut best_txs = best_txs(BestTransactionsAttributes::new(
        base_fee,
        builder
            .evm_mut()
            .block()
            .blob_gasprice()
            .map(|gasprice| gasprice as u64),
    ));
    let mut total_fees = U256::ZERO;

    builder.apply_pre_execution_changes().map_err(|err| {
        warn!(target: "payload_builder", %err, "failed to apply pre-execution changes");
        PayloadBuilderError::Internal(err.into())
    })?;

    // Bound on the speculative execution the DA-inflated-limit design permits per build.
    //
    // A transaction's signed `gas_limit` is its execution gas plus the DA-fee headroom the
    // wallet reserves (`eth_estimateGas` folds it in). That headroom is a spend-authorization
    // envelope — the DA fee is a separate in-EVM balance debit drawn from the caller's unused
    // gas value, not metered execution — and for a storage-heavy transaction it can be large.
    // So a tx whose signed limit exceeds the remaining budget may still *execute* within it
    // and belongs in the block; its real execution gas is only known by running it, so it is
    // run *speculatively* rather than pre-rejected on the signed limit.
    //
    // That gamble is the attack surface: a tx executed at its full signed limit that then
    // doesn't fit on actual gas, or whose DA fee is under-covered, does full EVM work without
    // committing or paying. `speculative_gas_used` sums the gas burned by *every* such
    // uncommitted execution (both buckets — see the no-commit arms below); once it reaches a
    // block's worth, further *oversized* txs are rejected before execution, so a flood of them
    // can't force unbounded work. The loop keeps going — txs that fit their signed limit are
    // still committed — so this can't be used to truncate the block. (A fitting tx that is
    // merely DA-undercovered is a separate, pool-validation concern; it can't be pre-detected
    // here without executing.)
    let speculative_gas_budget = block_gas_limit;
    let mut speculative_gas_used: u64 = 0;

    while let Some(pool_tx) = best_txs.next() {
        // Stop once even a minimal transaction can no longer fit the remaining budget.
        if cumulative_gas_used + MIN_TX_GAS_LIMIT > block_gas_limit {
            break;
        }

        // Once this build has burned a block's worth of gas on uncommitted executions, stop
        // gambling on oversized txs: reject a tx whose signed limit exceeds the remaining
        // budget before executing it. Txs that fit their signed limit are unaffected and the
        // build continues, so this bounds speculative work without truncating the block.
        let remaining_gas = block_gas_limit.saturating_sub(cumulative_gas_used);
        if pool_tx.gas_limit() > remaining_gas && speculative_gas_used >= speculative_gas_budget {
            trace!(target: "payload_builder", gas_limit = pool_tx.gas_limit(), remaining_gas, "rejecting oversized transaction: speculative execution budget exhausted");
            best_txs.mark_invalid(
                &pool_tx,
                &InvalidPoolTransactionError::ExceedsGasLimit(pool_tx.gas_limit(), block_gas_limit),
            );
            continue;
        }

        // check if the job was cancelled, if so we can exit early
        if cancel.is_cancelled() {
            return Ok(BuildOutcome::Cancelled);
        }

        // convert tx to a signed transaction
        let tx = pool_tx.to_consensus();

        // Execute at the tx's full signed gas limit — never a reduced cap — so `gasleft()`-
        // and EIP-150-sensitive contracts run identically to a full-node/guest re-execution
        // (a lower cap would change `gasleft` and diverge the state root) and the in-EVM DA
        // charge sees the full authorized-but-unused gas it draws the DA fee from.
        //
        // Commit only if (a) the tx's *actual* execution gas fits the remaining block budget
        // — checked here, not on the DA-inflated signed limit, so a tx that fits despite an
        // oversized limit is kept — and (b) its DA fee is fully covered by its unused
        // authorized gas.
        //
        // Reset the shared coverage cell to `UNKNOWN` first so a stale value from a prior tx
        // (or a tx that skips the charge, e.g. zero-fee) can never be read as covered; the
        // in-EVM charge overwrites it with `OK`/`CAPPED` during execution (before this closure
        // runs). A `CAPPED` charge means the tx under-provisioned and the protocol would
        // subsidize its DA cost, so we skip it (coverage only matters when `da_rate != 0`).
        da_report.store(DA_COVERAGE_UNKNOWN, Ordering::Relaxed);
        // Captures the execution gas and reason of a tx the commit condition rejects, so the
        // skip arms can charge the burned gas against the speculative budget and pick the
        // right invalidation reason (the no-commit path returns neither).
        let does_not_fit = Cell::new(false);
        let rejected_gas = Cell::new(0u64);
        let exec_outcome = builder.execute_transaction_with_commit_condition(tx.clone(), |res| {
            let gas_used = res.result.result.tx_gas_used();
            // (a) Fit on actual executed gas, not the DA-inflated signed limit.
            if cumulative_gas_used + gas_used > block_gas_limit {
                does_not_fit.set(true);
                rejected_gas.set(gas_used);
                return CommitChanges::No;
            }
            // (b) DA coverage: skip under-covered txs the protocol would subsidize.
            if da_rate != 0 && da_report.load(Ordering::Relaxed) == DA_COVERAGE_CAPPED {
                rejected_gas.set(gas_used);
                return CommitChanges::No;
            }
            CommitChanges::Yes
        });

        let gas_used = match exec_outcome {
            Ok(Some(gas_output)) => gas_output.tx_gas_used(),
            Ok(None) => {
                // Executed but not committed — it either didn't fit on actual gas or its DA
                // fee was under-covered. Either way it did full EVM work without paying, so
                // charge that work to the speculative budget (bounding how much uncommitted
                // execution a flood can force per build; see the loop-top break), then skip it
                // and its descendants. The sender's nonce is untouched, so it can resubmit.
                speculative_gas_used = speculative_gas_used.saturating_add(rejected_gas.get());
                if does_not_fit.get() {
                    trace!(target: "payload_builder", ?tx, "skipping transaction that exceeds remaining block gas");
                    best_txs.mark_invalid(
                        &pool_tx,
                        &InvalidPoolTransactionError::ExceedsGasLimit(
                            pool_tx.gas_limit(),
                            block_gas_limit,
                        ),
                    );
                } else {
                    trace!(target: "payload_builder", ?tx, "skipping DA-undercovered transaction");
                    best_txs.mark_invalid(&pool_tx, &InvalidPoolTransactionError::Underpriced);
                }
                continue;
            }
            Err(BlockExecutionError::Validation(BlockValidationError::InvalidTx {
                error, ..
            })) => {
                if error.is_nonce_too_low() {
                    // if the nonce is too low, we can skip this transaction
                    trace!(target: "payload_builder", %error, ?tx, "skipping nonce too low transaction");
                } else {
                    // if the transaction is invalid, we can skip it and all of its
                    // descendants
                    trace!(target: "payload_builder", %error, ?tx, "skipping invalid transaction and its descendants");
                    best_txs.mark_invalid(
                        &pool_tx,
                        &InvalidPoolTransactionError::Consensus(
                            InvalidTransactionError::TxTypeNotSupported,
                        ),
                    );
                }
                continue;
            }
            // this is an error that we should treat as fatal for this attempt
            Err(err) => return Err(PayloadBuilderError::evm(err)),
        };

        // update and add to total fees
        let miner_fee = tx
            .effective_tip_per_gas(base_fee)
            .expect("fee is always valid; execution succeeded");
        total_fees += U256::from(miner_fee) * U256::from(gas_used);
        cumulative_gas_used += gas_used;
    }

    // check if we have a better block
    if !is_better_payload(best_payload.as_ref(), total_fees) {
        // Release db
        drop(builder);
        // can skip building the block
        return Ok(BuildOutcome::Aborted {
            fees: total_fees,
            cached_reads,
        });
    }

    let BlockBuilderOutcome {
        execution_result,
        block,
        ..
    } = builder.finish(&state_provider, None)?;

    // Inline depth-0 proof-witness capture. The block was just executed into
    // `db`; reuse that post-execution state (no re-execution) to read the
    // access set, gather depth-0 trie nodes from the parent `state_provider`,
    // and build the per-block partial-state witness. Encoded here and carried
    // on the payload back to the sequencer, which persists it. A failure fails
    // the payload build, so a block is never produced without its witness.
    let block_num = block.header().number;
    let block_rlp = alloy_rlp::encode(block.sealed_block().clone_block());
    let record = build_block_witness_from_executed_state(
        &db,
        &state_provider,
        &client,
        block_num,
        block_rlp,
        parent_header.header(),
    )
    .map_err(|e| PayloadBuilderError::other(io::Error::other(format!("witness capture: {e}"))))?;
    let block_witness = record.encode().map_err(|e| {
        PayloadBuilderError::other(io::Error::other(format!("witness encode: {e}")))
    })?;

    let requests = chain_spec
        .is_prague_active_at_timestamp(attributes.timestamp)
        .then_some(execution_result.requests);

    let sealed_block = Arc::new(block.sealed_block().clone());
    debug!(target: "payload_builder", id=%payload_id, sealed_block_header = ?sealed_block.sealed_header(), "sealed built block");

    let eth_payload = EthBuiltPayload::new(sealed_block, total_fees, requests, None)
        // Blob transactions are not supported in the Alpen environment.
        // Using empty blob sidecars to maintain compatibility with the Engine API.
        .with_sidecars(BlobSidecars::Empty);

    // collect receipts from the executed transactions
    let receipts: Vec<Receipt> = execution_result.receipts;
    let txns: Vec<TransactionSigned> = block.body().transactions().cloned().collect();
    let bridgeout_log_count = receipts
        .iter()
        .flat_map(|receipt| receipt.logs.iter())
        .filter(|log| log.address == BRIDGEOUT_PRECOMPILE_ADDRESS)
        .count();
    let withdrawal_intents: Vec<WithdrawalIntent> =
        extract_withdrawal_intents(&txns, &receipts, versioned_config.bridge_params())
            .map_err(PayloadBuilderError::other)?;
    if bridgeout_log_count > 0 || !withdrawal_intents.is_empty() {
        info!(
            target: "payload_builder",
            id = %payload_id,
            tx_count = txns.len(),
            receipt_count = receipts.len(),
            bridgeout_log_count,
            withdrawal_intent_count = withdrawal_intents.len(),
            "extracted withdrawal intents from built payload receipts",
        );
    }

    let strata_payload = AlpenBuiltPayload::new(eth_payload, withdrawal_intents)
        .with_payload_id(payload_id)
        .with_block_witness(block_witness);

    Ok(BuildOutcome::Better {
        payload: strata_payload,
        cached_reads,
    })
}

#[cfg(test)]
mod tests {
    use alloy_rpc_types::engine::{PayloadAttributes as EthPayloadAttributes, PayloadId};
    use alpen_params::{AlpenSpecId, EvmSpec, HeaderExtra, SpecVersioned};
    use reth_node_api::BuiltPayload;
    use reth_primitives_traits::SealedHeader;
    use reth_storage_api::noop::NoopProvider;
    use reth_transaction_pool::noop::NoopTransactionPool;

    use super::*;
    use crate::{da_fee_rate_channel, evm_config::test_params, payload::AlpenPayloadAttributes};

    #[test]
    fn payload_attempts_sample_rates_independently_and_bound_increases() {
        const PARENT_RATE: u64 = 100;
        const INITIAL_RATE: u64 = 101;
        const FIRST_ATTEMPT_RATE: u64 = 105;
        const SECOND_ATTEMPT_RATE: u64 = 120;

        let evm_spec: EvmSpec =
            serde_json::from_str(r#"{"config":{"chainId":2892,"shanghaiTime":0}}"#)
                .expect("genesis document parses");
        let evm_config = MultiSpecEvmConfig::new(&test_params(evm_spec));
        let (updater, handle) = da_fee_rate_channel(INITIAL_RATE, u64::MAX);
        let builder = AlpenPayloadBuilder::new(
            NoopProvider::default(),
            NoopTransactionPool::default(),
            evm_config,
            EthereumBuilderConfig::default(),
            handle,
            FeeSpec::new(SpecVersioned::new(0)),
        );
        // Past genesis, so the parent's stamp is decoded rather than exempted.
        let parent = Arc::new(SealedHeader::seal_slow(Header {
            number: 1,
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(7),
            extra_data: HeaderExtra::new(AlpenSpecId::V3, PARENT_RATE)
                .encode()
                .into(),
            ..Default::default()
        }));
        let attributes = |timestamp| {
            AlpenPayloadAttributes::new_from_eth(
                EthPayloadAttributes {
                    timestamp,
                    withdrawals: Some(Vec::new()),
                    ..Default::default()
                },
                AlpenSpecId::V3,
            )
        };

        updater.publish(FIRST_ATTEMPT_RATE);
        let first_payload = builder
            .build_empty_payload(PayloadConfig::new(
                parent.clone(),
                attributes(1),
                PayloadId::default(),
            ))
            .expect("empty payload builds");
        updater.publish(SECOND_ATTEMPT_RATE);
        let second_payload = builder
            .build_empty_payload(PayloadConfig::new(
                parent.clone(),
                attributes(2),
                PayloadId::default(),
            ))
            .expect("empty payload builds");

        for (payload, expected_rate) in [(first_payload, FIRST_ATTEMPT_RATE), (second_payload, 110)]
        {
            let header_extra = HeaderExtra::decode(&payload.block().header().extra_data)
                .expect("built payload carries valid header extra data");
            assert_eq!(header_extra.da_rate(), Some(expected_rate));
        }
    }

    /// A V0 block commits no rate and charges no DA fee, whatever the live
    /// rate is, so it matches what the deployed V0 binary builds.
    #[test]
    fn v0_payloads_carry_no_da_rate() {
        let evm_spec: EvmSpec =
            serde_json::from_str(r#"{"config":{"chainId":2892,"shanghaiTime":0}}"#)
                .expect("genesis document parses");
        let (_updater, handle) = da_fee_rate_channel(1_000, u64::MAX);
        let builder = AlpenPayloadBuilder::new(
            NoopProvider::default(),
            NoopTransactionPool::default(),
            MultiSpecEvmConfig::new(&test_params(evm_spec)),
            EthereumBuilderConfig::default(),
            handle,
            FeeSpec::new(SpecVersioned::new(0)),
        );
        let parent = Arc::new(SealedHeader::seal_slow(Header {
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(7),
            ..Default::default()
        }));
        let attributes = AlpenPayloadAttributes::new_from_eth(
            EthPayloadAttributes {
                timestamp: 1,
                withdrawals: Some(Vec::new()),
                ..Default::default()
            },
            AlpenSpecId::V0,
        );

        let payload = builder
            .build_empty_payload(PayloadConfig::new(parent, attributes, PayloadId::default()))
            .expect("empty payload builds");

        assert!(payload.block().header().extra_data.is_empty());
    }

    /// V1 and V2 blocks commit a rate of 0 even when both the config and the parent have a rate
    /// above zero, so a wrong config cannot turn the DA fee on before V3.
    #[test]
    fn payloads_below_v3_commit_a_zero_da_rate() {
        let evm_spec: EvmSpec =
            serde_json::from_str(r#"{"config":{"chainId":2892,"shanghaiTime":0}}"#)
                .expect("genesis document parses");
        let builder = AlpenPayloadBuilder::new(
            NoopProvider::default(),
            NoopTransactionPool::default(),
            MultiSpecEvmConfig::new(&test_params(evm_spec)),
            EthereumBuilderConfig::default(),
            DaFeeRateHandle::fixed(1_000),
            FeeSpec::new(SpecVersioned::new(0)),
        );

        for spec_version in [AlpenSpecId::V1, AlpenSpecId::V2] {
            let parent = Arc::new(SealedHeader::seal_slow(Header {
                number: 1,
                gas_limit: 30_000_000,
                base_fee_per_gas: Some(7),
                extra_data: HeaderExtra::new(spec_version, 100).encode().into(),
                ..Default::default()
            }));
            let attributes = AlpenPayloadAttributes::new_from_eth(
                EthPayloadAttributes {
                    timestamp: 1,
                    withdrawals: Some(Vec::new()),
                    ..Default::default()
                },
                spec_version,
            );

            let payload = builder
                .build_empty_payload(PayloadConfig::new(parent, attributes, PayloadId::default()))
                .expect("empty payload builds");

            assert_eq!(
                HeaderExtra::decode(&payload.block().header().extra_data),
                Ok(HeaderExtra::new(spec_version, 0))
            );
        }
    }

    /// The builder holds a block to its own version's floor, so it builds what
    /// consensus accepts: plain EIP-1559 under a deployed chain's V0, the
    /// floor under V1.
    #[test]
    fn built_base_fee_follows_the_version_floor() {
        // An idle chain's base fee under plain EIP-1559, where the 1/8 decay
        // rounds to zero.
        const DECAYED_BASE_FEE: u64 = 7;
        const BASE_FEE_FLOOR: u64 = 1_000_000_000;

        let evm_spec: EvmSpec = serde_json::from_str(
            r#"{"config":{"chainId":2892,"londonBlock":0,"shanghaiTime":0,"cancunTime":0,"pragueTime":0}}"#,
        )
        .expect("genesis document parses");
        let (_updater, handle) = da_fee_rate_channel(0, u64::MAX);
        let builder = AlpenPayloadBuilder::new(
            NoopProvider::default(),
            NoopTransactionPool::default(),
            MultiSpecEvmConfig::new(&test_params(evm_spec)),
            EthereumBuilderConfig::default(),
            handle,
            FeeSpec::new(SpecVersioned::new(0).with(AlpenSpecId::V1, BASE_FEE_FLOOR)),
        );
        let parent = Arc::new(SealedHeader::seal_slow(Header {
            gas_limit: 30_000_000,
            base_fee_per_gas: Some(DECAYED_BASE_FEE),
            withdrawals_root: Some(Default::default()),
            blob_gas_used: Some(0),
            excess_blob_gas: Some(0),
            parent_beacon_block_root: Some(Default::default()),
            requests_hash: Some(Default::default()),
            extra_data: HeaderExtra::new(AlpenSpecId::V0, 0).encode().into(),
            ..Default::default()
        }));

        for (spec_version, expected_base_fee) in [
            (AlpenSpecId::V0, DECAYED_BASE_FEE),
            (AlpenSpecId::V1, BASE_FEE_FLOOR),
        ] {
            let attributes = AlpenPayloadAttributes::new_from_eth(
                EthPayloadAttributes {
                    timestamp: 1,
                    withdrawals: Some(Vec::new()),
                    parent_beacon_block_root: Some(Default::default()),
                    ..Default::default()
                },
                spec_version,
            );
            let payload = builder
                .build_empty_payload(PayloadConfig::new(
                    parent.clone(),
                    attributes,
                    PayloadId::default(),
                ))
                .expect("empty payload builds");

            assert_eq!(
                payload.block().header().base_fee_per_gas,
                Some(expected_base_fee),
                "{spec_version:?}"
            );
        }
    }
}
