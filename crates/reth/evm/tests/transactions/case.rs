//! What a case is: the accounts before, the signed transactions and what each must do.

use std::collections::BTreeMap;

use alloy_consensus::{SignableTransaction, Signed, TxEip1559};
use alloy_eips::eip7702::{Authorization, SignedAuthorization};
use alloy_primitives::{address, Address, Bytes, Log, Signature, TxKind, B256, U256};
use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use alpen_params::AlpenSpecId;
use alpen_primitives::WEI_PER_BTC;
use reth_ethereum_primitives::TransactionSigned;

/// Chain id of the dev network, whose params the cases run on.
pub(crate) const CHAIN_ID: u64 = 2892;
pub(crate) const GWEI: u64 = 1_000_000_000;
pub(crate) const BLOCK_GAS_LIMIT: u64 = 30_000_000;
pub(crate) const BASE_FEE: u64 = GWEI;
/// The price per gas of the transactions [`call`] makes: the base fee and the priority fee.
pub(crate) const GAS_PRICE: u64 = 2 * GWEI;
/// The DA rate of the cases that charge a DA fee, in wei per byte.
pub(crate) const DA_RATE: u64 = 5 * GWEI;
pub(crate) const ONE_BTC: U256 = U256::from_limbs([WEI_PER_BTC as u64, 0, 0, 0]);
pub(crate) const FUNDS: U256 = U256::from_limbs([10 * WEI_PER_BTC as u64, 0, 0, 0]);

/// Receives every fee.
pub(crate) const BENEFICIARY: Address = address!("00000000000000000000000000000000000000fe");
/// The contract or account a transaction calls.
pub(crate) const TARGET: Address = address!("0000000000000000000000000000000000001000");
/// The contract or account the target calls.
pub(crate) const INNER: Address = address!("0000000000000000000000000000000000002000");
/// The code X delegates to.
pub(crate) const DELEGATE: Address = address!("0000000000000000000000000000000000003000");
/// An address with nothing at it.
pub(crate) const MISSING: Address = address!("0000000000000000000000000000000000004000");

/// An account with a key. The byte fills the key.
#[derive(Clone, Copy)]
pub(crate) struct Key(u8);

/// Sends the transactions, unless a case says otherwise.
pub(crate) const SENDER: Key = Key(0x11);
/// The account that delegates.
pub(crate) const X: Key = Key(0x22);

impl Key {
    fn signer(self) -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&B256::repeat_byte(self.0)).expect("the key is valid")
    }

    pub(crate) fn address(self) -> Address {
        self.signer().address()
    }

    pub(crate) fn sign(self, hash: B256) -> Signature {
        self.signer()
            .sign_hash_sync(&hash)
            .expect("signing with a local key cannot fail")
    }

    pub(crate) fn tx<T>(self, tx: T) -> TransactionSigned
    where
        T: SignableTransaction<Signature>,
        TransactionSigned: From<Signed<T>>,
    {
        let signature = self.sign(tx.signature_hash());
        tx.into_signed(signature).into()
    }

    /// Delegates this account to `target`. The zero address clears a delegation.
    pub(crate) fn authorize(self, target: Address, nonce: u64) -> SignedAuthorization {
        self.authorize_on(CHAIN_ID, target, nonce)
    }

    pub(crate) fn authorize_on(
        self,
        chain_id: u64,
        target: Address,
        nonce: u64,
    ) -> SignedAuthorization {
        let authorization = Authorization {
            chain_id: U256::from(chain_id),
            address: target,
            nonce,
        };
        let signature = self.sign(authorization.signature_hash());
        authorization.into_signed(signature)
    }
}

/// A call to `to` without value, input or a nonce, with gas to spare. Cases change its fields.
pub(crate) fn call(to: Address) -> TxEip1559 {
    TxEip1559 {
        chain_id: CHAIN_ID,
        nonce: 0,
        gas_limit: 1_000_000,
        max_fee_per_gas: 50 * u128::from(GWEI),
        max_priority_fee_per_gas: u128::from(GAS_PRICE - BASE_FEE),
        to: TxKind::Call(to),
        value: U256::ZERO,
        access_list: Default::default(),
        input: Bytes::new(),
    }
}

/// A contract creation, otherwise like [`call`].
pub(crate) fn create(init_code: impl Into<Bytes>) -> TxEip1559 {
    TxEip1559 {
        to: TxKind::Create,
        input: init_code.into(),
        ..call(Address::ZERO)
    }
}

/// An account's state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Account {
    pub(crate) nonce: u64,
    pub(crate) balance: U256,
    pub(crate) code: Bytes,
    /// The slots that are not zero.
    pub(crate) storage: BTreeMap<U256, U256>,
}

impl Account {
    pub(crate) fn funded() -> Self {
        Self {
            balance: FUNDS,
            ..Self::default()
        }
    }

    pub(crate) fn contract(code: impl Into<Bytes>) -> Self {
        Self {
            nonce: 1,
            code: code.into(),
            ..Self::default()
        }
    }

    /// A funded account that delegates to `target`.
    pub(crate) fn delegated(target: Address) -> Self {
        Self {
            nonce: 1,
            balance: FUNDS,
            code: [&[0xef, 0x01, 0x00][..], target.as_slice()].concat().into(),
            ..Self::default()
        }
    }

    pub(crate) fn with_balance(self, balance: U256) -> Self {
        Self { balance, ..self }
    }

    pub(crate) fn with_nonce(self, nonce: u64) -> Self {
        Self { nonce, ..self }
    }

    pub(crate) fn with_slot(mut self, slot: u64, value: u64) -> Self {
        self.storage.insert(U256::from(slot), U256::from(value));
        self
    }
}

pub(crate) type Accounts = BTreeMap<Address, Account>;

/// The block the transactions of a case run in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Block {
    pub(crate) version: AlpenSpecId,
    pub(crate) da_rate: u64,
}

/// How a transaction ended. A halt and a rejection carry a name of our own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Success,
    Revert,
    Halt(&'static str),
    /// The transaction is invalid and leaves no trace in the block.
    Rejected(&'static str),
}

/// Whether the caller's unused gas paid for the whole DA fee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// No DA fee was computed.
    Unknown,
    Full,
    Capped,
}

/// What a transaction that was not rejected did.
#[derive(Debug)]
pub(crate) struct Executed {
    pub(crate) status: Status,
    pub(crate) gas_used: u64,
    pub(crate) coverage: Coverage,
    pub(crate) output: Bytes,
    pub(crate) created: Option<Address>,
    pub(crate) logs: Vec<Log>,
    /// Every account after the transaction.
    pub(crate) accounts: Accounts,
}

/// Accounts and the transactions that run on them, in one block.
pub(crate) struct Case {
    pub(crate) name: &'static str,
    pub(crate) accounts: Accounts,
    pub(crate) txs: Vec<(TransactionSigned, Status)>,
    pub(crate) versions: Vec<AlpenSpecId>,
    da_rate_from_v3_only: bool,
}

impl Case {
    /// A case on every version, with a funded [`SENDER`].
    pub(crate) fn new(name: &'static str) -> Self {
        Self {
            name,
            accounts: [(SENDER.address(), Account::funded())].into(),
            txs: Vec::new(),
            versions: vec![AlpenSpecId::V0, AlpenSpecId::V1, AlpenSpecId::V2],
            da_rate_from_v3_only: false,
        }
    }

    pub(crate) fn account(mut self, address: Address, account: Account) -> Self {
        self.accounts.insert(address, account);
        self
    }

    pub(crate) fn contract(self, address: Address, code: impl Into<Bytes>) -> Self {
        self.account(address, Account::contract(code))
    }

    pub(crate) fn tx(mut self, tx: TransactionSigned, status: Status) -> Self {
        self.txs.push((tx, status));
        self
    }

    pub(crate) fn versions(mut self, versions: &[AlpenSpecId]) -> Self {
        self.versions = versions.to_vec();
        self
    }

    /// Runs V1 and V2 with a DA rate of 0.
    ///
    /// Up to V2, the DA size of an account with a delegation depends on whether its code is
    /// loaded, and that of code that is cleared or destroyed again is not what the state diff
    /// holds. No block of these versions pays for DA, so the cases do not record the size.
    pub(crate) fn da_rate_from_v3_only(mut self) -> Self {
        self.da_rate_from_v3_only = true;
        self
    }

    pub(crate) fn block(&self, version: AlpenSpecId) -> Block {
        let da_rate = match version {
            // A V0 header holds no rate.
            AlpenSpecId::V0 => 0,
            AlpenSpecId::V1 | AlpenSpecId::V2 if self.da_rate_from_v3_only => 0,
            _ => DA_RATE,
        };
        Block { version, da_rate }
    }
}
