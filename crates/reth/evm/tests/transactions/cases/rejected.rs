//! Transactions that are invalid.

use alloy_consensus::{TxEip1559, TxEip4844, TxEip7702, TxLegacy};
use alloy_primitives::{Bytes, TxKind, B256, U256};

use crate::{
    asm::Code,
    case::{
        call, create, Account, Case,
        Status::{Rejected, Success},
        BASE_FEE, CHAIN_ID, FUNDS, GWEI, MISSING, SENDER,
    },
};

/// The largest init code, twice the largest code.
const MAX_INIT_CODE_SIZE: usize = 2 * 24_576;

pub(crate) fn cases() -> Vec<Case> {
    let rejected =
        |name, tx: TxEip1559, reason| Case::new(name).tx(SENDER.tx(tx), Rejected(reason));
    let at_nonce = |name, account_nonce, nonce, reason| {
        rejected(
            name,
            TxEip1559 {
                nonce,
                ..call(MISSING)
            },
            reason,
        )
        .account(
            SENDER.address(),
            Account::funded().with_nonce(account_nonce),
        )
    };
    let max_cost = U256::from(1_000_000_u64) * U256::from(50 * GWEI);
    vec![
        at_nonce("nonce too low", 5, 4, "nonce too low"),
        at_nonce("nonce too high", 5, 6, "nonce too high"),
        at_nonce("maximum nonce", u64::MAX, u64::MAX, "maximum nonce"),
        Case::new("nonce before the maximum")
            .account(SENDER.address(), Account::funded().with_nonce(u64::MAX - 1))
            .tx(
                SENDER.tx(TxEip1559 {
                    nonce: u64::MAX - 1,
                    ..call(MISSING)
                }),
                Success,
            ),
        rejected("lack of funds for the gas", call(MISSING), "lack of funds").account(
            SENDER.address(),
            Account::default().with_balance(max_cost - U256::from(1)),
        ),
        rejected(
            "lack of funds for the value",
            TxEip1559 {
                value: FUNDS,
                ..call(MISSING)
            },
            "lack of funds",
        ),
        Case::new("just enough funds")
            .account(SENDER.address(), Account::default().with_balance(max_cost))
            .tx(SENDER.tx(call(MISSING)), Success),
        rejected(
            "fee below the base fee",
            TxEip1559 {
                max_fee_per_gas: u128::from(BASE_FEE) - 1,
                max_priority_fee_per_gas: 0,
                ..call(MISSING)
            },
            "fee below base fee",
        ),
        rejected(
            "priority fee above the maximum fee",
            TxEip1559 {
                max_priority_fee_per_gas: 51 * u128::from(GWEI),
                ..call(MISSING)
            },
            "priority fee above maximum fee",
        ),
        Case::new("legacy gas price below the base fee").tx(
            SENDER.tx(TxLegacy {
                chain_id: Some(CHAIN_ID),
                nonce: 0,
                gas_price: u128::from(BASE_FEE) - 1,
                gas_limit: 1_000_000,
                to: TxKind::Call(MISSING),
                value: U256::ZERO,
                input: Bytes::new(),
            }),
            Rejected("fee below base fee"),
        ),
        rejected(
            "wrong chain id",
            TxEip1559 {
                chain_id: CHAIN_ID + 1,
                ..call(MISSING)
            },
            "wrong chain id",
        ),
        rejected(
            "intrinsic gas",
            TxEip1559 {
                gas_limit: 20_999,
                ..call(MISSING)
            },
            "intrinsic gas above gas limit",
        ),
        // 1,000 bytes cost 16,000 gas by themselves and 40,000 by the floor of EIP-7623.
        rejected(
            "calldata floor above the gas limit",
            TxEip1559 {
                gas_limit: 60_999,
                input: vec![1; 1_000].into(),
                ..call(MISSING)
            },
            "floor gas above gas limit",
        ),
        rejected(
            "init code too large",
            TxEip1559 {
                gas_limit: 6_000_000,
                ..create(vec![0; MAX_INIT_CODE_SIZE + 1])
            },
            "init code too large",
        ),
        rejected("sender with code", call(MISSING), "sender has code").account(
            SENDER.address(),
            Account::contract(Code::new().sstore(0, 1).build())
                .with_nonce(0)
                .with_balance(FUNDS),
        ),
        Case::new("blob transaction").tx(
            SENDER.tx(TxEip4844 {
                chain_id: CHAIN_ID,
                nonce: 0,
                gas_limit: 1_000_000,
                max_fee_per_gas: 50 * u128::from(GWEI),
                max_priority_fee_per_gas: u128::from(GWEI),
                to: MISSING,
                value: U256::ZERO,
                access_list: Default::default(),
                blob_versioned_hashes: vec![B256::with_last_byte(1)],
                max_fee_per_blob_gas: u128::from(GWEI),
                input: Bytes::new(),
            }),
            Rejected("blob transaction"),
        ),
        Case::new("empty authorization list").tx(
            SENDER.tx(TxEip7702 {
                chain_id: CHAIN_ID,
                nonce: 0,
                gas_limit: 1_000_000,
                max_fee_per_gas: 50 * u128::from(GWEI),
                max_priority_fee_per_gas: u128::from(GWEI),
                to: MISSING,
                value: U256::ZERO,
                access_list: Default::default(),
                authorization_list: Vec::new(),
                input: Bytes::new(),
            }),
            Rejected("empty authorization list"),
        ),
        // The rest of the block goes on as if the invalid one was not there.
        rejected(
            "valid transaction after an invalid one",
            TxEip1559 {
                nonce: 1,
                ..call(MISSING)
            },
            "nonce too high",
        )
        .tx(SENDER.tx(call(MISSING)), Success),
    ]
}
