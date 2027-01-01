//! Shows a wrong state root that reth 2.2 computes.
//!
//! The scenario is the test of <https://github.com/paradigmxyz/reth/pull/28264>, which fixes it.
#![allow(
    unused_crate_dependencies,
    reason = "the package's dependencies are used by the library"
)]

use alloy_primitives::{B256, U256};
use reth_primitives_traits::Account;
use reth_trie::{
    hashed_cursor::{noop::NoopHashedCursorFactory, HashedPostStateCursorFactory},
    trie_cursor::{noop::NoopTrieCursorFactory, InMemoryTrieCursorFactory},
    HashedPostState, HashedStorage, StateRoot,
};

const ACCOUNT: B256 = B256::repeat_byte(0xaa);

fn slot(prefix: &[u8]) -> B256 {
    let mut bytes = [0; 32];
    bytes[..prefix.len()].copy_from_slice(prefix);
    B256::from(bytes)
}

/// One account with `slots` set.
fn state(slots: impl IntoIterator<Item = B256>) -> HashedPostState {
    let account = Account {
        nonce: 1,
        ..Default::default()
    };
    let slots = slots.into_iter().map(|slot| (slot, U256::from(1)));
    HashedPostState::default()
        .with_accounts([(ACCOUNT, Some(account))])
        .with_storages([(ACCOUNT, HashedStorage::from_iter(false, slots))])
}

/// Inserts a slot that sorts before a stored branch node deeper in the trie.
///
/// The root updated from the stored nodes has to equal the root built from all slots. It does
/// not, because the walk skips the new slot.
///
/// TODO(STR-4840): Remove `should_panic` with the reth version that has the fix.
#[test]
#[should_panic(expected = "the updated state root is wrong")]
fn slot_inserted_before_a_deeper_stored_branch_is_in_the_state_root() {
    let old_slots = [
        slot(&[0x00]),
        slot(&[0x0f, 0x00]),
        slot(&[0x0f, 0x10]),
        slot(&[0x10, 0xa0, 0x00]),
        slot(&[0x10, 0xa0, 0x01]),
        slot(&[0x10, 0xa0, 0x10]),
        slot(&[0x10, 0xa1]),
    ];
    let inserted = slot(&[0x10, 0x00]);

    let old_state = state(old_slots);
    let old_sorted = old_state.clone().into_sorted();
    let (old_root, old_nodes) = StateRoot::new(
        NoopTrieCursorFactory::default(),
        HashedPostStateCursorFactory::new(NoopHashedCursorFactory::default(), &old_sorted),
    )
    .with_prefix_sets(old_state.construct_prefix_sets().freeze())
    .root_with_updates()
    .expect("the old root computes");

    let new_state = state(old_slots.into_iter().chain([inserted]));
    let new_sorted = new_state.clone().into_sorted();
    let rebuilt_root = StateRoot::new(
        NoopTrieCursorFactory::default(),
        HashedPostStateCursorFactory::new(NoopHashedCursorFactory::default(), &new_sorted),
    )
    .with_prefix_sets(new_state.construct_prefix_sets().freeze())
    .root()
    .expect("the rebuilt root computes");
    assert_ne!(old_root, rebuilt_root);

    let stored_nodes = old_nodes.into_sorted();
    let updated_root = StateRoot::new(
        InMemoryTrieCursorFactory::new(NoopTrieCursorFactory::default(), &stored_nodes),
        HashedPostStateCursorFactory::new(NoopHashedCursorFactory::default(), &new_sorted),
    )
    .with_prefix_sets(state([inserted]).construct_prefix_sets().freeze())
    .root()
    .expect("the updated root computes");
    assert_eq!(
        updated_root, rebuilt_root,
        "the updated state root is wrong"
    );
}
