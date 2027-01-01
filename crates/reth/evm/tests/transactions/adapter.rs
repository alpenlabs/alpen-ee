//! Runs a case's transactions through [`AlpenEvmConfig`] on revm. This is the only file here
//! that knows the EVM library.

use std::{convert::Infallible, sync::atomic::Ordering};

use alloy_consensus::{Block as ConsensusBlock, BlockBody, Header};
use alloy_primitives::{keccak256, Address, B256, U256};
use alpen_params::{AlpenParams, HeaderExtra, DEV_PARAMS_JSON};
use alpen_reth_evm::{
    config::AlpenEvmConfig,
    da_fee::{DA_COVERAGE_CAPPED, DA_COVERAGE_OK, DA_COVERAGE_UNKNOWN},
};
use reth_ethereum_primitives::TransactionSigned;
use reth_evm::{
    block::{BlockExecutionError, BlockExecutor, BlockExecutorFactory, BlockValidationError},
    ConfigureEvm, Evm,
};
use reth_primitives_traits::{SealedBlock, SignerRecoverable};
use revm::{
    context::result::{ExecutionResult, HaltReason, InvalidTransaction, Output},
    database::{states::bundle_state::BundleRetention, BundleState, State},
    state::{AccountInfo, Bytecode},
    Database,
};

use crate::case::{
    Account, Accounts, Block, Coverage, Executed, Status, BASE_FEE, BENEFICIARY, BLOCK_GAS_LIMIT,
};

/// Runs `txs` in one block on `accounts`. A rejected transaction gives its status only.
pub(crate) fn run(
    block: Block,
    accounts: &Accounts,
    txs: &[TransactionSigned],
) -> Vec<Result<Executed, Status>> {
    let params: AlpenParams = serde_json::from_str(DEV_PARAMS_JSON).expect("dev params parse");
    let config = AlpenEvmConfig::new(&params, block.version);
    let sealed = SealedBlock::seal_slow(ConsensusBlock {
        header: header(block),
        body: BlockBody::<TransactionSigned>::default(),
    });

    let mut db = State::builder()
        .with_database(BeforeBlock(accounts))
        .with_bundle_update()
        .build();
    let evm_env = config
        .evm_env(sealed.header())
        .expect("the header is valid");
    let evm = config.evm_with_env(&mut db, evm_env);
    let coverage = evm.da_report_handle();
    let context = config
        .context_for_block(&sealed)
        .expect("the header carries the version's stamp");
    let mut executor = config
        .block_executor_factory()
        .create_executor(evm, context);

    txs.iter()
        .map(|tx| {
            coverage.store(DA_COVERAGE_UNKNOWN, Ordering::Relaxed);
            let tx = tx
                .clone()
                .try_into_recovered()
                .expect("the signature is valid");
            let output = executor
                .execute_transaction_without_commit(&tx)
                .map_err(|error| Status::Rejected(rejection_name(&error)))?;
            let result = output.result.result.clone();
            executor.commit_transaction(output);

            let db = executor.evm_mut().db_mut();
            db.merge_transitions(BundleRetention::PlainState);
            let accounts = accounts_after(accounts, &db.bundle_state);
            let coverage = match coverage.load(Ordering::Relaxed) {
                DA_COVERAGE_UNKNOWN => Coverage::Unknown,
                DA_COVERAGE_OK => Coverage::Full,
                DA_COVERAGE_CAPPED => Coverage::Capped,
                other => panic!("unknown coverage {other}"),
            };
            Ok(executed(result, coverage, accounts))
        })
        .collect()
}

fn header(block: Block) -> Header {
    Header {
        number: 1,
        timestamp: 1_800_000_000,
        gas_limit: BLOCK_GAS_LIMIT,
        base_fee_per_gas: Some(BASE_FEE),
        beneficiary: BENEFICIARY,
        extra_data: HeaderExtra::new(block.version, block.da_rate)
            .encode()
            .into(),
        blob_gas_used: Some(0),
        excess_blob_gas: Some(0),
        parent_beacon_block_root: Some(B256::ZERO),
        ..Default::default()
    }
}

fn executed(result: ExecutionResult, coverage: Coverage, accounts: Accounts) -> Executed {
    let status = match &result {
        ExecutionResult::Success { .. } => Status::Success,
        ExecutionResult::Revert { .. } => Status::Revert,
        ExecutionResult::Halt { reason, .. } => Status::Halt(halt_name(reason)),
    };
    let created = match &result {
        ExecutionResult::Success {
            output: Output::Create(_, address),
            ..
        } => *address,
        _ => None,
    };
    Executed {
        status,
        gas_used: result.tx_gas_used(),
        coverage,
        output: result.output().cloned().unwrap_or_default(),
        created,
        logs: result.logs().to_vec(),
        accounts,
    }
}

fn halt_name(reason: &HaltReason) -> &'static str {
    match reason {
        HaltReason::OutOfGas(_) => "out of gas",
        // One rule in the EVM: the opcode is not an instruction.
        HaltReason::InvalidFEOpcode | HaltReason::OpcodeNotFound => "invalid opcode",
        HaltReason::InvalidJump => "invalid jump",
        HaltReason::StackUnderflow => "stack underflow",
        HaltReason::CreateCollision => "create collision",
        HaltReason::CreateContractSizeLimit => "code too large",
        HaltReason::CreateContractStartingWithEF => "code starts with 0xef",
        other => panic!("no name for halt {other:?}"),
    }
}

fn rejection_name(error: &BlockExecutionError) -> &'static str {
    let BlockExecutionError::Validation(BlockValidationError::InvalidTx { error, .. }) = error
    else {
        panic!("the block failed: {error}");
    };
    let error = error
        .as_invalid_tx_err()
        .unwrap_or_else(|| panic!("not a revm error: {error}"));
    match error {
        InvalidTransaction::NonceTooLow { .. } => "nonce too low",
        InvalidTransaction::NonceTooHigh { .. } => "nonce too high",
        InvalidTransaction::NonceOverflowInTransaction => "maximum nonce",
        InvalidTransaction::LackOfFundForMaxFee { .. } => "lack of funds",
        InvalidTransaction::GasPriceLessThanBasefee => "fee below base fee",
        InvalidTransaction::PriorityFeeGreaterThanMaxFee => "priority fee above maximum fee",
        InvalidTransaction::InvalidChainId => "wrong chain id",
        InvalidTransaction::CreateInitCodeSizeLimit => "init code too large",
        InvalidTransaction::CallGasCostMoreThanGasLimit { .. } => "intrinsic gas above gas limit",
        InvalidTransaction::GasFloorMoreThanGasLimit { .. } => "floor gas above gas limit",
        InvalidTransaction::TxGasLimitGreaterThanCap { .. } => "gas limit above cap",
        InvalidTransaction::Eip4844NotSupported => "blob transaction",
        InvalidTransaction::EmptyAuthorizationList => "empty authorization list",
        InvalidTransaction::RejectCallerWithCode => "sender has code",
        other => panic!("no name for rejection {other:?}"),
    }
}

/// The state before the block. Like the node's database, it returns an account without its code.
#[derive(Debug)]
struct BeforeBlock<'a>(&'a Accounts);

impl Database for BeforeBlock<'_> {
    type Error = Infallible;

    fn basic(&mut self, address: Address) -> Result<Option<AccountInfo>, Infallible> {
        Ok(self.0.get(&address).map(|account| AccountInfo {
            balance: account.balance,
            nonce: account.nonce,
            code_hash: keccak256(&account.code),
            code: None,
            ..Default::default()
        }))
    }

    fn code_by_hash(&mut self, code_hash: B256) -> Result<Bytecode, Infallible> {
        let account = self
            .0
            .values()
            .find(|account| keccak256(&account.code) == code_hash)
            .expect("only code of the accounts is read");
        Ok(Bytecode::new_raw(account.code.clone()))
    }

    fn storage(&mut self, address: Address, slot: U256) -> Result<U256, Infallible> {
        let slots = self.0.get(&address).map(|account| &account.storage);
        Ok(slots
            .and_then(|slots| slots.get(&slot))
            .copied()
            .unwrap_or_default())
    }

    fn block_hash(&mut self, _number: u64) -> Result<B256, Infallible> {
        Ok(B256::ZERO)
    }
}

/// Applies the block's changes so far to the accounts before it.
fn accounts_after(before: &Accounts, changes: &BundleState) -> Accounts {
    let mut accounts = before.clone();
    for (address, change) in &changes.state {
        let Some(info) = &change.info else {
            accounts.remove(address);
            continue;
        };
        let mut account = accounts.remove(address).unwrap_or_default();
        if change.was_destroyed() {
            account = Account::default();
        }
        if info.code_hash != keccak256(&account.code) {
            let code = info
                .code
                .as_ref()
                .or_else(|| changes.contracts.get(&info.code_hash));
            account.code = code
                .map(Bytecode::original_bytes)
                .unwrap_or_else(|| panic!("{address} has unknown code {}", info.code_hash));
        }
        account.balance = info.balance;
        account.nonce = info.nonce;
        for (slot, value) in &change.storage {
            if value.present_value.is_zero() {
                account.storage.remove(slot);
            } else {
                account.storage.insert(*slot, value.present_value);
            }
        }
        accounts.insert(*address, account);
    }
    accounts
}
