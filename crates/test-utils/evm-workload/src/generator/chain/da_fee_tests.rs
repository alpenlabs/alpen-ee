//! Checks that the payload builder and a validator charge the same DA fee when a transaction
//! touches a delegated account.
//!
//! The two read block N+1's parent state differently. The builder reads through a cache that
//! reth's `BasicPayloadJobGenerator::on_new_state` fills with the accounts block N changed, code
//! included. The validator reads the database, which returns an account without its code. A rule
//! that looks at whether the code is loaded can then charge the two sides different fees.
//!
//! Every block N+1 also runs through the execution environment of the chunk proof, on the partial
//! state from the block's witness.

use alloy_consensus::{BlockHeader, Header};
use alloy_primitives::{map::U256Map, U256};
use alloy_rlp::decode_exact;
use alpen_acct_types::{ExecBlock, ExecHeader, ExecPartialState, ExecutionEnvironment};
use alpen_chain_types::ExecInputs;
use alpen_evm_ee::{EvmBlock, EvmExecutionEnvironment, EvmHeader, EvmPartialState};
use alpen_params::DEV_PARAMS_JSON;
use alpen_primitives::WEI_PER_BTC;
use reth_ethereum_primitives::Block;
use reth_evm::execute::Executor;
use reth_primitives_traits::RecoveredBlock;
use reth_provider::{AccountReader, HashedPostStateProvider, StateRootProvider};
use reth_revm::{cached::CachedReads, db::BundleState};

use super::*;
use crate::generator::accounts::{Account, MAX_PRIORITY_FEE_PER_GAS};

const GAS_LIMIT: u64 = 3_000_000;

/// What X, the delegated account, delegates to before block N.
const DELEGATE: Address = Address::repeat_byte(0x42);

/// Another target for X.
const OTHER_DELEGATE: Address = Address::repeat_byte(0x43);

/// DA bytes of an account whose balance or nonce changes.
const ACCOUNT: u64 = 65;
/// DA bytes of the code-hash register.
const CODE_HASH: u64 = 32;
/// DA bytes of a delegation designator.
const DESIGNATOR: u64 = 23;

/// What a transaction of block N+1 does. The funder sends it.
#[derive(Clone, Copy, Debug)]
enum Action {
    /// Calls a contract that self-destructs to X, which touches X and does not load its code.
    SelfDestructToX,
    /// Calls X, which touches X and loads its code.
    CallX,
    /// Applies an authorization that moves X to another target.
    Redelegate,
    /// Applies an authorization for the target X already has.
    SameDelegation,
    /// Applies an authorization for another target, and one that moves X back.
    MoveAndMoveBack,
    /// Applies an authorization that clears X's delegation.
    ClearDelegation,
    /// Deploys a contract with one byte of code.
    Create,
    /// Deploys a contract whose init code creates a child and has it self-destruct.
    CreateAndDestroy,
}

/// How block N+1 came out on both sides.
#[derive(Debug, PartialEq, Eq)]
struct Comparison {
    builder_da_bytes: u64,
    validator_da_bytes: u64,
    same_state_root: bool,
}

impl Comparison {
    /// Both sides charged `da_bytes` and computed the same state root.
    fn agree(da_bytes: u64) -> Self {
        Self {
            builder_da_bytes: da_bytes,
            validator_da_bytes: da_bytes,
            same_state_root: true,
        }
    }
}

/// Fills the cache the way reth's payload job generator does for a new canonical block.
fn cached_reads(parent_changes: &BundleState) -> CachedReads {
    let mut cached = CachedReads::default();
    for (address, account) in &parent_changes.state {
        if let Some(info) = account.info.clone() {
            let storage: U256Map<U256> = account
                .storage
                .iter()
                .map(|(key, slot)| (*key, slot.present_value))
                .collect();
            cached.insert_account(*address, info, storage);
        }
    }
    cached
}

/// Builds the next block with parent state read through `cached`, and does not persist it.
fn build(
    chain: &DevChain,
    mut cached: CachedReads,
    txs: Vec<SignedTx>,
) -> (RecoveredBlock<Block>, BundleState) {
    let state_provider = chain.factory.latest().unwrap();
    let mut db = State::builder()
        .with_database(cached.as_db_mut(StateProviderDatabase::new(&state_provider)))
        .with_bundle_update()
        .build();
    let (outcome, outcomes) = chain
        .execute_block(&mut db, &state_provider, txs, &[])
        .unwrap();
    assert!(outcomes.iter().all(|outcome| outcome.success));
    (outcome.block, db.take_bundle())
}

/// Executes `block` again from the database, as a node that imports it does. Returns the state
/// root it computes and the state changes.
fn validate(chain: &DevChain, block: &RecoveredBlock<Block>) -> (B256, BundleState) {
    let state_provider = chain.factory.latest().unwrap();
    let output = chain
        .evm_config
        .batch_executor(StateProviderDatabase::new(&state_provider))
        .execute(block)
        .unwrap();
    let state_root = state_provider
        .state_root(state_provider.hashed_post_state(&output.state))
        .unwrap();
    (state_root, output.state)
}

/// Executes the persisted `built` block the way the chunk proof does, and checks that it comes to
/// the state root in the header.
fn prove(params: &AlpenParams, version: AlpenSpecId, built: BuiltBlock) {
    let witness = built.witness;
    let parent: Header = decode_exact(&witness.raw_parent_header_rlp[..]).unwrap();
    let mut state = EvmPartialState::from_witness_parts(
        witness.witness_state,
        parent.state_root,
        witness.codes,
        witness
            .ancestor_headers
            .iter()
            .map(|header| decode_exact(&header[..]).unwrap())
            .collect(),
    );
    let block = EvmBlock::new(decode_exact(&witness.raw_block_rlp[..]).unwrap());
    let header = block.get_header().clone();
    let env = EvmExecutionEnvironment::new(params, version);

    env.verify_header(&EvmHeader::new(parent), &header).unwrap();
    env.verify_block_pre_execution(&block, &ExecInputs::new_empty())
        .unwrap();
    let output = env.execute_block(&state, block).unwrap();
    env.verify_block_post_execution(&header, &output, output.outputs())
        .unwrap();
    env.merge_write_into_state(&mut state, output.write_batch())
        .unwrap();
    assert_eq!(state.compute_state_root(), header.get_state_root());
}

/// The DA bytes the transactions of `block` paid for, from what left the balance of `sender`, who
/// sent them all. They must not send value.
fn charged_da_bytes(
    chain: &DevChain,
    block: &RecoveredBlock<Block>,
    changes: &BundleState,
    sender: Address,
) -> u64 {
    let state_provider = chain.factory.latest().unwrap();
    let before = state_provider
        .basic_account(&sender)
        .unwrap()
        .unwrap()
        .balance;
    let after = changes.state[&sender].info.as_ref().unwrap().balance;
    let gas_price = u128::from(block.base_fee_per_gas().unwrap()) + MAX_PRIORITY_FEE_PER_GAS;
    let gas_fee = U256::from(gas_price) * U256::from(block.gas_used());
    let (da_bytes, rest) = (before - after - gas_fee).div_rem(U256::from(DA_RATE));
    assert_eq!(rest, U256::ZERO, "the DA fee was capped");
    da_bytes.to()
}

/// Builds block N, then builds, validates and proves block N+1 with one transaction per action.
/// With `x_sends_in_parent`, block N holds a transaction from X, which puts X and its code into the
/// builder's cache.
fn run(version: AlpenSpecId, x_sends_in_parent: bool, actions: &[Action]) -> Comparison {
    let params: AlpenParams = serde_json::from_str(DEV_PARAMS_JSON).unwrap();
    let mut chain = DevChain::new(&params, version).unwrap();
    let id = chain.chain_id();
    let mut funder = Account::dev_funder();
    let mut x = Account::derive(1, 1);

    // Setup: fund X, delegate it, and deploy a contract that self-destructs to it.
    let fund = funder.eip1559(
        id,
        Some(x.address()),
        U256::from(WEI_PER_BTC),
        Bytes::new(),
        GAS_LIMIT,
    );
    let bomb = funder.next_create_address();
    // The init code stores the 22-byte runtime `PUSH20 x SELFDESTRUCT` and returns it.
    let bomb_init_code = [
        &[0x75, 0x73][..],
        x.address().as_slice(),
        &[0xff, 0x5f, 0x52, 0x60, 0x16, 0x60, 0x0a, 0xf3],
    ]
    .concat();
    let deploy_bomb = funder.eip1559(id, None, U256::from(1), bomb_init_code.into(), GAS_LIMIT);
    let authorization = x.authorize(id, DELEGATE);
    let delegate = funder.eip7702(id, BENEFICIARY, vec![authorization], GAS_LIMIT);
    let setup = chain
        .build_block(vec![fund, deploy_bomb, delegate], &[])
        .unwrap();
    assert!(setup.outcomes.iter().all(|outcome| outcome.success));

    // Block N, built once for its state changes and once to persist it.
    let sender = if x_sends_in_parent {
        &mut x
    } else {
        &mut funder
    };
    let parent_tx = sender.eip1559(
        id,
        Some(BENEFICIARY),
        U256::from(1),
        Bytes::new(),
        GAS_LIMIT,
    );
    let (parent, parent_changes) = build(&chain, CachedReads::default(), vec![parent_tx.clone()]);
    let persisted = chain.build_block(vec![parent_tx], &[]).unwrap();
    assert_eq!(parent.hash(), persisted.hash);

    // Block N+1.
    let txs: Vec<SignedTx> = actions
        .iter()
        .map(|action| {
            let mut call = |to, input: &[u8]| {
                funder.eip1559(id, to, U256::ZERO, Bytes::copy_from_slice(input), GAS_LIMIT)
            };
            let targets: &[Address] = match action {
                Action::SelfDestructToX => return call(Some(bomb), &[]),
                Action::CallX => return call(Some(x.address()), &[]),
                // Returns one zero byte as the code.
                Action::Create => return call(None, &[0x60, 0x01, 0x5f, 0xf3]),
                // Creates a child with the code `ADDRESS SELFDESTRUCT`, calls it, and deploys
                // nothing.
                Action::CreateAndDestroy => {
                    return call(
                        None,
                        &[
                            0x69, 0x61, 0x30, 0xff, 0x5f, 0x52, 0x60, 0x02, 0x60, 0x1e, 0xf3, 0x5f,
                            0x52, 0x60, 0x0a, 0x60, 0x16, 0x5f, 0xf0, 0x5f, 0x5f, 0x5f, 0x5f, 0x5f,
                            0x85, 0x5a, 0xf1, 0x00,
                        ],
                    )
                }
                Action::Redelegate => &[OTHER_DELEGATE],
                Action::SameDelegation => &[DELEGATE],
                Action::MoveAndMoveBack => &[OTHER_DELEGATE, DELEGATE],
                Action::ClearDelegation => &[Address::ZERO],
            };
            let authorizations = targets
                .iter()
                .map(|target| x.authorize(id, *target))
                .collect();
            funder.eip7702(id, BENEFICIARY, authorizations, GAS_LIMIT)
        })
        .collect();
    let (block, built) = build(&chain, cached_reads(&parent_changes), txs.clone());
    let (state_root, validated) = validate(&chain, &block);
    let comparison = Comparison {
        builder_da_bytes: charged_da_bytes(&chain, &block, &built, funder.address()),
        validator_da_bytes: charged_da_bytes(&chain, &block, &validated, funder.address()),
        same_state_root: state_root == block.header().state_root(),
    };

    // The proof reads the persisted block. It is built from the database, so where the two sides
    // disagree it is the validator's version.
    let persisted = chain.build_block(txs, &[]).unwrap();
    assert_eq!(
        persisted.hash == block.hash(),
        comparison.same_state_root,
        "the persisted block differs from the builder's only if the validator does"
    );
    prove(&params, version, persisted);
    comparison
}

/// From V3 on the fee depends only on the transaction, so what the builder has cached makes no
/// difference.
#[test]
fn v3_builder_and_validator_agree() {
    for x_sends_in_parent in [false, true] {
        for (action, da_bytes) in [
            // The funder, the bomb, X and the fee recipient.
            (Action::SelfDestructToX, 4 * ACCOUNT),
            // The funder, X and the fee recipient.
            (Action::CallX, 3 * ACCOUNT),
            (Action::Redelegate, 3 * ACCOUNT + CODE_HASH + DESIGNATOR),
            (Action::SameDelegation, 3 * ACCOUNT),
            (Action::MoveAndMoveBack, 3 * ACCOUNT),
            (Action::ClearDelegation, 3 * ACCOUNT + CODE_HASH),
            // The funder, the contract and the fee recipient, plus one byte of code.
            (Action::Create, 3 * ACCOUNT + CODE_HASH + 1),
            // The funder, the contract, its child and the fee recipient.
            (Action::CreateAndDestroy, 4 * ACCOUNT),
        ] {
            assert_eq!(
                run(AlpenSpecId::V3, x_sends_in_parent, &[action]),
                Comparison::agree(da_bytes),
                "{action:?}, x_sends_in_parent: {x_sends_in_parent}"
            );
        }
    }
}

/// Each transaction is compared with the state the one before it left, not with the parent block.
#[test]
fn v3_compares_with_the_previous_transaction() {
    let delegation = CODE_HASH + DESIGNATOR;
    for (actions, da_bytes) in [
        // Only the first one changes X's code.
        (
            [Action::Redelegate, Action::CallX],
            6 * ACCOUNT + delegation,
        ),
        // The second one restores the delegation X had in the parent block, and pays for it.
        (
            [Action::Redelegate, Action::SameDelegation],
            6 * ACCOUNT + 2 * delegation,
        ),
    ] {
        assert_eq!(
            run(AlpenSpecId::V3, true, &actions),
            Comparison::agree(da_bytes),
            "{actions:?}"
        );
    }
}

/// The bug in the V2 rule: after X sent a transaction in the parent block, the builder charges
/// for a delegation the validator does not see. The payload builder commits a DA rate of 0 below
/// V3 for this reason. This chain sets a rate on V2 blocks anyway, to show the fee.
#[test]
fn v2_builder_and_validator_disagree_on_a_cached_delegation() {
    assert_eq!(
        run(AlpenSpecId::V2, true, &[Action::SelfDestructToX]),
        Comparison {
            builder_da_bytes: 4 * ACCOUNT + CODE_HASH + DESIGNATOR,
            validator_da_bytes: 4 * ACCOUNT,
            same_state_root: false,
        }
    );
}

/// The V2 rule stays as it was, because V2 blocks are part of the chain.
#[test]
fn v2_charges_are_unchanged() {
    let delegation = CODE_HASH + DESIGNATOR;
    for (action, da_bytes) in [
        (Action::SelfDestructToX, 4 * ACCOUNT),
        (Action::CallX, 3 * ACCOUNT + delegation),
        (Action::Redelegate, 3 * ACCOUNT + delegation),
        (Action::SameDelegation, 3 * ACCOUNT + delegation),
        (Action::ClearDelegation, 3 * ACCOUNT),
        (Action::Create, 3 * ACCOUNT + CODE_HASH + 1),
        // The two bytes of the child's code, although the child is gone.
        (Action::CreateAndDestroy, 4 * ACCOUNT + CODE_HASH + 2),
    ] {
        assert_eq!(
            run(AlpenSpecId::V2, false, &[action]),
            Comparison::agree(da_bytes),
            "{action:?}"
        );
    }
}
