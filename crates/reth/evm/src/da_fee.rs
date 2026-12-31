//! Per-transaction data-availability (DA) fee sizing.
//!
//! The DA fee charges a transaction for the Bitcoin data-availability cost of its
//! state diff: `da_fee = da_rate_wei_per_byte * diff_size`. This module owns the
//! single, deterministic routine that computes `diff_size` for one transaction from
//! the EVM state change-set.
//!
//! Determinism is the core requirement: the sequencer, a re-executing full node, and
//! the chunk proof must all compute the identical `diff_size` (and therefore the
//! identical post-charge balances / state root). [`calc_diff_size`] is a pure,
//! order-independent integer sum over the change-set — fixed per-field byte costs plus the
//! length of any deployed bytecode. From V3 on it therefore reproduces exactly across all
//! three. Up to V2 it can differ for accounts with an EIP-7702 delegation (see `writes_code`),
//! which is why blocks of those versions commit a DA rate of 0 ([`next_block_da_rate`]).
//!
//! This routine is intended to be the single source of truth for DA sizing — the
//! in-EVM charge and the fee-estimation RPCs must both call it, so a quote can never
//! disagree with the charge.
//!
//! TODO(STR-4226): Refactor and move it to a separate crate outside of reth so that
//! all the components (rpc, execution, guest) can access it without necessarily
//! depending on heavy reth crates.

use alpen_params::AlpenSpecId;
use alpen_primitives::BPS_DENOMINATOR;
use reth_evm::Database;
use revm::state::{Account, EvmState};
use revm_primitives::{KECCAK_EMPTY, U256};

use crate::apis::AlpenEvmContext;

/// Safety margin used by fee quotes and as the maximum next-block DA-rate increase.
pub const DA_RATE_SAFETY_MARGIN_BPS: u64 = 1_000;

/// Reports a committed DA rate that exceeds the per-block increase bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error(
    "DA fee rate {next_rate} exceeds maximum {maximum_rate} allowed by parent rate {parent_rate}"
)]
pub struct DaRateIncreaseError {
    parent_rate: u64,
    next_rate: u64,
    maximum_rate: u64,
}

// The constants below are deliberate **upper bounds** on the DA-encoded size of each
// field (`statediff` `AccountDiff` / `StorageDiff` and their codecs). The DA charge must
// never *underestimate* the bytes a transaction pushes to L1 — undercharging means the
// protocol silently subsidizes DA — so every field is charged its worst case regardless of
// the actual (often smaller, trimmed) encoding. Overcharging is the accepted trade-off.
//
// KNOWN EXCEPTION — contract creations / code writes are currently *under*-counted, so
// `calc_diff_size` is not a strict upper bound for them. The separate `deployed_bytecodes`
// map-entry framing and the per-account `AccountChange` discriminant are not charged; see
// the code-write branch in [`calc_diff_size`] for the exact missing bytes and rationale.
// This leaves a small, bounded DA subsidy on deployments, deliberately deferred for now.

/// Worst-case byte cost of an account/slot address key in a DA map: the fixed 20-byte
/// address (`CodecAddress`).
const ACCOUNT_KEY_BYTES: u64 = 20;

/// Worst-case byte cost of a touched account's info delta in `AccountDiff`.
///
/// A 1-byte compound header, plus (when changed) a signed balance delta and a signed nonce
/// delta. Upper bounds from the codecs: balance `SignedU256Delta` = 1 tag + 1 length + 32
/// value = 34; nonce `SignedVarInt` over `u64` = 10 (`MAX_VARINT_BYTES`); header = 1. The
/// code-hash register is *not* included here — it is added separately only when the code
/// changes ([`CODE_HASH_BYTES`]) — so a merely-called contract costs exactly an EOA.
const ACCOUNT_INFO_BYTES: u64 = 1 + 34 + 10;

/// Worst-case byte cost of the code-hash register, written to DA whenever a transaction
/// changes an account's code — contract *creation* or an EIP-7702 delegation: the fixed
/// 32-byte `CodecB256`. Added together with the written bytecode length (see
/// [`calc_diff_size`]); never charged for a plain contract call, which leaves code unchanged.
const CODE_HASH_BYTES: u64 = 32;

/// Worst-case byte cost of a changed storage slot's key: the fixed 32-byte big-endian slot
/// key (stored untrimmed).
const SLOT_KEY_BYTES: u64 = 32;

/// Worst-case byte cost of a changed storage slot's value: `TrimmedStorageValue` = 1
/// length byte + up to 32 value bytes.
const SLOT_VALUE_BYTES: u64 = 1 + 32;

/// Worst-case per-account framing for accounts that change storage. Storage lives in a
/// second, address-keyed map (`StorageDiff`), so the account re-encodes its 20-byte
/// address there, plus that entry's slot-count prefix (`u32`, at most 5 bytes).
const STORAGE_ACCOUNT_OVERHEAD_BYTES: u64 = ACCOUNT_KEY_BYTES + 5;

/// DA-coverage report values written by the charge handler into the shared report cell
/// and read by the sequencer's payload builder for tx admission.
///
/// The default / reset value is [`DA_COVERAGE_UNKNOWN`] (`0`) — deliberately *not* `OK` —
/// so a cell that was never written for the current transaction (e.g. a zero-fee system
/// call that skips the charge, or a stale value from a previous tx) is never mistaken for
/// "covered". The payload builder skips a transaction only on an explicit
/// [`DA_COVERAGE_CAPPED`]; `UNKNOWN` and `OK` both mean "include".
pub const DA_COVERAGE_UNKNOWN: u64 = 0;
/// The transaction's DA fee was fully covered by its unused authorized gas.
pub const DA_COVERAGE_OK: u64 = 1;
/// The transaction's DA fee was capped by its unused authorized gas — under-covered, so
/// the protocol would subsidize it. The payload builder skips such transactions.
pub const DA_COVERAGE_CAPPED: u64 = 2;

/// Computes the DA `diff_size` (in bytes) for a single transaction's state change-set.
///
/// `state` is the post-execution [`EvmState`] for the transaction. Every touched account
/// contributes its key and its trimmed balance/nonce delta; an account whose code is written
/// under the rule of `version` (see `writes_code`) additionally contributes the code-hash
/// register and the length of the written bytecode; and every changed storage slot contributes
/// a fixed key/value cost. The costs are summed directly — no discount, compression, or
/// fixed-overhead adjustment is applied.
///
/// The result is independent of map iteration order. From V3 on it depends only on the
/// transaction and the state before it, not on what a node has cached.
pub fn calc_diff_size(state: &EvmState, version: AlpenSpecId) -> u64 {
    let mut diff_size: u64 = 0;

    for account in state.values() {
        // Only accounts that were actually touched enter the state diff.
        if !account.is_touched() {
            continue;
        }

        // Balance + nonce deltas, encoded the same way for every touched account.
        diff_size = diff_size.saturating_add(ACCOUNT_KEY_BYTES + ACCOUNT_INFO_BYTES);

        if writes_code(account, version) {
            diff_size = diff_size.saturating_add(CODE_HASH_BYTES);
            if let Some(code) = &account.info.code {
                diff_size = diff_size.saturating_add(code.original_byte_slice().len() as u64);
            }

            // KNOWN UNDERCOUNT (deliberate, deferred): this charges the account's code-hash
            // register and the raw bytecode length, but NOT the framing of the separate
            // `deployed_bytecodes` map entry that also carries the bytecode to L1 — a second
            // 32-byte `CodecB256` code-hash key plus its `u32` (4-byte) length prefix. Nor is
            // the 1-byte `AccountChange` discriminant on every account entry counted. So for a
            // creation with a large balance delta — where the `ACCOUNT_INFO_BYTES` worst-case
            // slack can't absorb the omission — the estimate falls a few dozen bytes short of
            // the bytes actually posted, i.e. a small, bounded DA subsidy on deployments.
            // Left uncharged for now to keep the per-tx estimate simple; revisit alongside the
            // sizing refactor (see the module `TODO(STR-4226)`).
        }

        // Changed storage slots live in a second, address-keyed map, so an account with any
        // changed slot pays the storage-map framing once plus each slot's key/value.
        let changed_slots = account
            .storage
            .values()
            .filter(|slot| slot.is_changed())
            .count() as u64;
        if changed_slots > 0 {
            diff_size = diff_size.saturating_add(STORAGE_ACCOUNT_OVERHEAD_BYTES);
            diff_size = diff_size
                .saturating_add(changed_slots.saturating_mul(SLOT_KEY_BYTES + SLOT_VALUE_BYTES));
        }
    }

    diff_size
}

/// Returns whether `account` pays for a code write under the rule of `version`.
///
/// A transaction writes code when it creates a contract or applies an EIP-7702 authorization.
/// Both put the code-hash register into the state diff, and new code its bytes.
///
/// From V3 on, an account pays only if the transaction changed its code: the code hash after the
/// transaction differs from the one before. Clearing a delegation is a change and pays for the
/// register alone. A contract created and destroyed in the same transaction leaves no code
/// behind, so it pays nothing for code.
///
/// Up to V2, a created contract pays, and so does every touched account that has a delegation
/// *loaded*. That covers a new delegation, but also an unchanged one, and whether an unchanged
/// one is loaded is not a property of the transaction. The payload builder can have it from the
/// parent block's cached accounts where a validator reading the database does not, and then the
/// two charge different fees. The rule stays because blocks of these versions are part of the
/// chain. [`next_block_da_rate`] keeps it harmless for new ones.
fn writes_code(account: &Account, version: AlpenSpecId) -> bool {
    if version >= AlpenSpecId::V3 {
        return !account.is_selfdestructed()
            && account.info.code_hash != account.original_info.code_hash;
    }
    match &account.info.code {
        Some(code) if code.is_eip7702() => true,
        Some(_) | None => account.is_created() && account.info.code_hash != KECCAK_EMPTY,
    }
}

/// Returns the DA rate a new block built under `version` commits, from the parent's rate and the
/// sequencer's configured `candidate_rate`.
///
/// The payload builder stamps this rate and the RPC quotes it, so the two cannot differ.
///
/// Below V3 the rate is 0 whatever the config says. The size rule of those versions can charge the
/// builder and a validator differently for one transaction (see `writes_code`), and only a
/// rate of 0 makes that harmless. This is sequencer policy, not a consensus rule: a rate decrease
/// is always valid, so every node accepts these blocks. From V3 on the rate follows the config,
/// within the bound of [`constrain_next_da_rate`].
pub fn next_block_da_rate(
    version: AlpenSpecId,
    parent_rate: Option<u64>,
    candidate_rate: u64,
) -> u64 {
    if version < AlpenSpecId::V3 {
        return 0;
    }
    constrain_next_da_rate(parent_rate, candidate_rate)
}

/// Caps a candidate DA rate to the increase covered by the fee-quote safety margin.
///
/// A parent without a rate (V0, or genesis) imposes no bound, so the first V1 block may start
/// straight at the configured candidate. After activation, decreases are unrestricted while
/// increases are limited to 10% of the parent rate, with a minimum one-wei step so zero and small
/// integer rates can recover instead of becoming absorbing states.
pub fn constrain_next_da_rate(parent_rate: Option<u64>, candidate_rate: u64) -> u64 {
    let Some(parent_rate) = parent_rate else {
        return candidate_rate;
    };

    let maximum_increase = (u128::from(parent_rate) * u128::from(DA_RATE_SAFETY_MARGIN_BPS)
        / u128::from(BPS_DENOMINATOR))
    .max(1);
    let maximum_rate = u128::from(parent_rate) + maximum_increase;
    candidate_rate.min(u64::try_from(maximum_rate).unwrap_or(u64::MAX))
}

/// Validates a committed DA rate against the per-block increase bound.
///
/// A parent without a rate is the V0 to V1 boundary and imposes no bound. Rate decreases are
/// always valid.
pub fn validate_da_rate_against_parent(
    parent_rate: Option<u64>,
    next_rate: u64,
) -> Result<(), DaRateIncreaseError> {
    let Some(parent_rate) = parent_rate else {
        return Ok(());
    };
    let maximum_rate = constrain_next_da_rate(Some(parent_rate), u64::MAX);
    if next_rate > maximum_rate {
        return Err(DaRateIncreaseError {
            parent_rate,
            next_rate,
            maximum_rate,
        });
    }
    Ok(())
}

/// Computes the DA fee to charge, bounded by the caller's unused authorized gas value.
///
/// The raw fee is `da_rate * diff_size`, capped at `remaining_value` — the value of the
/// gas the caller authorized (prepaid) but did not consume.
///
/// # Policy: cap, never fail
///
/// When the raw fee exceeds `remaining_value` (the committed DA rate rose, or the diff
/// came out larger than the estimate the wallet quoted its `effective_gas` against), this
/// **caps at `remaining_value` and the transaction still succeeds** — it never fails and
/// never charges beyond what the signature authorized. The bound also guarantees the debit
/// is always covered: the caller was just refunded `remaining_value`, so a charge `<=` it
/// cannot fail. The cost of this choice is that the **protocol undercharges (subsidizes)**
/// the shortfall in that case, rather than reverting the transaction.
///
/// This is acceptable for v1 because the quote-to-inclusion window is short (seconds) and
/// the committed rate moves per block, so the shortfall is rare and small. It is *not*
/// turned into an out-of-gas failure: DA is a byte-priced charge, not gas-metered, so a
/// clean OOG would require reverting a fully-executed transaction post-execution (and the
/// forfeited value would go to the coinbase regardless).
///
/// NOTE(fee-model): reduce the subsidy without failing — quote `effective_gas` at
/// `da_rate * (1 + margin)` in the fee RPC (safety margin), and/or add a per-block
/// rate-change bound so the committed rate cannot rise faster than the quoted headroom.
pub fn bounded_da_fee(da_rate: U256, diff_size: u64, remaining_value: U256) -> U256 {
    da_rate
        .saturating_mul(U256::from(diff_size))
        .min(remaining_value)
}

/// Read access to the raw EVM state change-set and the spec version on the concrete EVM context.
///
/// The generic revm `Handler` cannot reach the whole `EvmState` through `JournalTr`, but
/// the concrete [`AlpenEvmContext`] exposes it via its journal. The DA charge binds to this
/// trait so it can size the diff in the handler. The fee itself is applied through the
/// journal (`load_account_mut`), not by mutating this map, so accounts stay loaded.
pub trait DaStateAccess {
    /// Returns the transaction's state change-set.
    fn evm_state(&self) -> &EvmState;

    /// Returns the Alpen spec version the transaction runs under.
    fn spec_version(&self) -> AlpenSpecId;
}

impl<DB: Database> DaStateAccess for AlpenEvmContext<DB> {
    fn evm_state(&self) -> &EvmState {
        &self.journaled_state.state
    }

    fn spec_version(&self) -> AlpenSpecId {
        self.cfg.spec.version()
    }
}

#[cfg(test)]
mod tests {
    use revm::state::{AccountInfo, Bytecode, EvmStorageSlot};
    use revm_primitives::{Address, Bytes, B256, U256};

    use super::*;

    fn touched_eoa() -> Account {
        let mut account = Account::from(AccountInfo::default());
        account.mark_touch();
        account
    }

    fn touched_contract() -> Account {
        let info = AccountInfo {
            code_hash: B256::repeat_byte(0x11),
            ..AccountInfo::default()
        };
        let mut account = Account::from(info);
        account.mark_touch();
        account
    }

    /// A contract created in this transaction, carrying `code` as its deployed bytecode.
    fn created_contract(code: &[u8]) -> Account {
        let bytecode = Bytecode::new_raw(Bytes::copy_from_slice(code));
        let info = AccountInfo {
            code_hash: bytecode.hash_slow(),
            code: Some(bytecode),
            ..AccountInfo::default()
        };
        let mut account = Account::from(info);
        account.mark_touch();
        account.mark_created();
        account
    }

    /// An existing account that received an EIP-7702 delegation designator this
    /// transaction: touched (nonce/balance changed) but NOT created, carrying `Eip7702`
    /// code — the shape revm produces for a type-4 authorization on a live account.
    fn delegated_eoa() -> Account {
        let code = Bytecode::new_eip7702(Address::repeat_byte(0x42));
        let info = AccountInfo {
            code_hash: code.hash_slow(),
            code: Some(code),
            ..AccountInfo::default()
        };
        let mut account = Account::from(info);
        account.mark_touch();
        account
    }

    fn state_of(accounts: impl IntoIterator<Item = (Address, Account)>) -> EvmState {
        let mut state = EvmState::default();
        for (addr, account) in accounts {
            state.insert(addr, account);
        }
        state
    }

    /// The worst-case bytes charged for a single touched account with no storage,
    /// creation, or code: address key + account-info delta.
    const ACCOUNT_BASE: u64 = ACCOUNT_KEY_BYTES + ACCOUNT_INFO_BYTES;

    #[test]
    fn empty_state_is_zero() {
        assert_eq!(calc_diff_size(&EvmState::default(), AlpenSpecId::V2), 0);
    }

    #[test]
    fn untouched_accounts_are_ignored() {
        // An account present but not touched must not contribute.
        let state = state_of([(
            Address::repeat_byte(1),
            Account::from(AccountInfo::default()),
        )]);
        assert_eq!(calc_diff_size(&state, AlpenSpecId::V2), 0);
    }

    #[test]
    fn single_eoa() {
        let state = state_of([(Address::repeat_byte(1), touched_eoa())]);
        assert_eq!(calc_diff_size(&state, AlpenSpecId::V2), ACCOUNT_BASE);
    }

    #[test]
    fn touched_contract_costs_same_as_eoa() {
        // A contract merely called (touched, not created) re-encodes only its balance and
        // nonce deltas — the code-hash register is unset — so it costs exactly an EOA.
        let eoa = state_of([(Address::repeat_byte(1), touched_eoa())]);
        let contract = state_of([(Address::repeat_byte(1), touched_contract())]);
        assert_eq!(
            calc_diff_size(&contract, AlpenSpecId::V2),
            calc_diff_size(&eoa, AlpenSpecId::V2)
        );
        assert_eq!(calc_diff_size(&contract, AlpenSpecId::V2), ACCOUNT_BASE);
    }

    #[test]
    fn created_contract_charges_code_hash_and_bytecode() {
        let code = [0xabu8; 100];
        let state = state_of([(Address::repeat_byte(1), created_contract(&code))]);
        // Account entry + the code-hash register + every byte of the deployed bytecode.
        assert_eq!(
            calc_diff_size(&state, AlpenSpecId::V2),
            ACCOUNT_BASE + CODE_HASH_BYTES + code.len() as u64
        );
    }

    #[test]
    fn eip7702_delegation_charges_code_hash_and_designator() {
        // A type-4 authorization installs a delegation designator on an existing account
        // without marking it created; it must still be charged the code-hash register plus
        // the designator bytes (regression against the old `is_created`-only gate, which
        // charged this account nothing and so under-sized the DA).
        let state = state_of([(Address::repeat_byte(1), delegated_eoa())]);
        let designator_len = Bytecode::new_eip7702(Address::repeat_byte(0x42))
            .original_byte_slice()
            .len() as u64;
        assert_eq!(
            calc_diff_size(&state, AlpenSpecId::V2),
            ACCOUNT_BASE + CODE_HASH_BYTES + designator_len
        );
        assert!(calc_diff_size(&state, AlpenSpecId::V2) > ACCOUNT_BASE);
    }

    #[test]
    fn changed_storage_counts_unchanged_does_not() {
        let mut account = touched_eoa();
        // changed slot: original != present
        account.storage.insert(
            U256::from(1),
            EvmStorageSlot::new_changed(U256::ZERO, U256::from(9), 0),
        );
        // unchanged slot: original == present
        account
            .storage
            .insert(U256::from(2), EvmStorageSlot::new(U256::from(7), 0));

        let state = state_of([(Address::repeat_byte(1), account)]);
        // Account base + the storage-map framing + one changed slot's key/value.
        assert_eq!(
            calc_diff_size(&state, AlpenSpecId::V2),
            ACCOUNT_BASE + STORAGE_ACCOUNT_OVERHEAD_BYTES + (SLOT_KEY_BYTES + SLOT_VALUE_BYTES)
        );
    }

    #[test]
    fn storage_value_is_charged_at_full_word_worst_case() {
        // A full 32-byte storage value must not be charged less than the constant: the
        // charge is value-independent, so it never underestimates a large slot value.
        let mut small = touched_eoa();
        small.storage.insert(
            U256::from(1),
            EvmStorageSlot::new_changed(U256::ZERO, U256::from(1), 0),
        );
        let mut full = touched_eoa();
        full.storage.insert(
            U256::from(1),
            EvmStorageSlot::new_changed(U256::ZERO, U256::MAX, 0),
        );
        let small_state = state_of([(Address::repeat_byte(1), small)]);
        let full_state = state_of([(Address::repeat_byte(1), full)]);
        assert_eq!(
            calc_diff_size(&small_state, AlpenSpecId::V2),
            calc_diff_size(&full_state, AlpenSpecId::V2)
        );
        assert_eq!(
            calc_diff_size(&full_state, AlpenSpecId::V2),
            ACCOUNT_BASE + STORAGE_ACCOUNT_OVERHEAD_BYTES + (SLOT_KEY_BYTES + SLOT_VALUE_BYTES)
        );
    }

    #[test]
    fn deterministic_regardless_of_insertion_order() {
        let a = (Address::repeat_byte(1), touched_eoa());
        let b = (Address::repeat_byte(2), touched_contract());
        let forward = state_of([a.clone(), b.clone()]);
        let backward = state_of([b, a]);
        assert_eq!(
            calc_diff_size(&forward, AlpenSpecId::V2),
            calc_diff_size(&backward, AlpenSpecId::V2)
        );
    }

    #[test]
    fn next_da_rate_is_bounded_by_the_quote_margin() {
        assert_eq!(constrain_next_da_rate(None, u64::MAX), u64::MAX);
        assert_eq!(constrain_next_da_rate(Some(0), 0), 0);
        assert_eq!(constrain_next_da_rate(Some(0), u64::MAX), 1);
        assert_eq!(constrain_next_da_rate(Some(1), u64::MAX), 2);
        assert_eq!(constrain_next_da_rate(Some(1_000), 900), 900);
        assert_eq!(constrain_next_da_rate(Some(1_000), 1_100), 1_100);
        assert_eq!(constrain_next_da_rate(Some(1_000), 1_101), 1_100);
        assert_eq!(constrain_next_da_rate(Some(u64::MAX), u64::MAX), u64::MAX);
    }

    #[test]
    fn bounded_da_fee_caps_at_remaining_value() {
        let da_rate = U256::from(1_000u64);
        // raw = 1000 * 50 = 50_000; budget 60_000 => full fee charged.
        assert_eq!(
            bounded_da_fee(da_rate, 50, U256::from(60_000u64)),
            U256::from(50_000u64)
        );
        // raw = 50_000 but budget only 20_000 => capped (undercharge, never overcharge).
        assert_eq!(
            bounded_da_fee(da_rate, 50, U256::from(20_000u64)),
            U256::from(20_000u64)
        );
        // zero rate or zero budget => zero fee.
        assert_eq!(
            bounded_da_fee(U256::ZERO, 50, U256::from(60_000u64)),
            U256::ZERO
        );
        assert_eq!(bounded_da_fee(da_rate, 50, U256::ZERO), U256::ZERO);
    }

    fn v3_size(account: Account) -> u64 {
        let state = state_of([(Address::repeat_byte(1), account)]);
        calc_diff_size(&state, AlpenSpecId::V3)
    }

    /// `account` with `original` as what it held before the transaction.
    fn changed_from(mut account: Account, original: AccountInfo) -> Account {
        account.original_info = Box::new(original);
        account
    }

    #[test]
    fn v3_charges_for_created_code() {
        let code = [0x60u8, 0x00];
        let account = changed_from(created_contract(&code), AccountInfo::default());
        assert_eq!(
            v3_size(account),
            ACCOUNT_BASE + CODE_HASH_BYTES + code.len() as u64
        );
    }

    #[test]
    fn v3_charges_for_a_new_or_moved_delegation() {
        let designator_len = Bytecode::new_eip7702(Address::ZERO)
            .original_byte_slice()
            .len() as u64;
        let previous = Bytecode::new_eip7702(Address::repeat_byte(0x43));
        for original in [
            AccountInfo::default(),
            AccountInfo {
                code_hash: previous.hash_slow(),
                code: Some(previous),
                ..AccountInfo::default()
            },
        ] {
            assert_eq!(
                v3_size(changed_from(delegated_eoa(), original)),
                ACCOUNT_BASE + CODE_HASH_BYTES + designator_len
            );
        }
    }

    #[test]
    fn v3_charges_a_cleared_delegation_for_the_code_hash_alone() {
        let account = changed_from(touched_eoa(), delegated_eoa().info);
        assert_eq!(v3_size(account), ACCOUNT_BASE + CODE_HASH_BYTES);
    }

    /// The bug the V3 rule fixes: up to V2 the size of the same change depends on whether the
    /// delegation is loaded.
    #[test]
    fn v3_ignores_whether_an_unchanged_delegation_is_loaded() {
        let loaded = delegated_eoa();
        let mut not_loaded = loaded.clone();
        not_loaded.info.code = None;
        not_loaded.original_info.code = None;

        assert_eq!(v3_size(loaded.clone()), ACCOUNT_BASE);
        assert_eq!(v3_size(not_loaded.clone()), ACCOUNT_BASE);

        let v2_size = |account| {
            let state = state_of([(Address::repeat_byte(1), account)]);
            calc_diff_size(&state, AlpenSpecId::V2)
        };
        assert_ne!(v2_size(loaded), v2_size(not_loaded));
    }

    #[test]
    fn v3_does_not_charge_for_code_created_and_destroyed() {
        let mut account = changed_from(created_contract(&[0x60, 0x00]), AccountInfo::default());
        account.mark_selfdestruct();
        assert_eq!(v3_size(account), ACCOUNT_BASE);
    }

    /// Below V3 no config and no parent rate can turn the DA fee on.
    #[test]
    fn next_block_rate_is_zero_below_v3() {
        for version in [AlpenSpecId::V0, AlpenSpecId::V1, AlpenSpecId::V2] {
            for parent_rate in [None, Some(0), Some(100)] {
                assert_eq!(next_block_da_rate(version, parent_rate, u64::MAX), 0);
            }
        }
    }

    #[test]
    fn next_block_rate_follows_the_bounded_config_from_v3() {
        assert_eq!(next_block_da_rate(AlpenSpecId::V3, None, 500), 500);
        assert_eq!(next_block_da_rate(AlpenSpecId::V3, Some(100), 105), 105);
        assert_eq!(next_block_da_rate(AlpenSpecId::V3, Some(100), 500), 110);
        // The first V3 block after a V2 block, whose rate the guard held at 0.
        assert_eq!(next_block_da_rate(AlpenSpecId::V3, Some(0), 500), 1);
    }
}
