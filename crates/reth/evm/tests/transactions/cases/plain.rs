//! Transfers, transaction types, storage writes and logs.

use alloy_consensus::{TxEip1559, TxEip2930, TxLegacy};
use alloy_eips::eip2930::{AccessList, AccessListItem};
use alloy_primitives::{Bytes, TxKind, B256, U256};

use crate::{
    asm::{Code, LOG1, TSTORE},
    case::{
        call, Account, Case, Status::Success, CHAIN_ID, GAS_PRICE, INNER, MISSING, ONE_BTC, SENDER,
        TARGET,
    },
};

pub(crate) fn cases() -> Vec<Case> {
    let transfer = |to| TxEip1559 {
        value: ONE_BTC,
        ..call(to)
    };
    vec![
        Case::new("transfer")
            .account(TARGET, Account::funded())
            .tx(SENDER.tx(transfer(TARGET)), Success),
        Case::new("transfer to a missing account").tx(SENDER.tx(transfer(MISSING)), Success),
        Case::new("transfer to the sender").tx(SENDER.tx(transfer(SENDER.address())), Success),
        Case::new("zero value to an account")
            .account(TARGET, Account::funded())
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("zero value to a missing account").tx(SENDER.tx(call(MISSING)), Success),
        Case::new("legacy transaction").tx(
            SENDER.tx(TxLegacy {
                chain_id: Some(CHAIN_ID),
                nonce: 0,
                gas_price: GAS_PRICE.into(),
                gas_limit: 1_000_000,
                to: TxKind::Call(MISSING),
                value: ONE_BTC,
                input: Bytes::new(),
            }),
            Success,
        ),
        Case::new("legacy transaction without a chain id").tx(
            SENDER.tx(TxLegacy {
                chain_id: None,
                nonce: 0,
                gas_price: GAS_PRICE.into(),
                gas_limit: 1_000_000,
                to: TxKind::Call(MISSING),
                value: ONE_BTC,
                input: Bytes::new(),
            }),
            Success,
        ),
        Case::new("access list")
            .contract(TARGET, Code::new().sstore(1, 7).build())
            .tx(
                SENDER.tx(TxEip2930 {
                    chain_id: CHAIN_ID,
                    nonce: 0,
                    gas_price: GAS_PRICE.into(),
                    gas_limit: 1_000_000,
                    to: TxKind::Call(TARGET),
                    value: U256::ZERO,
                    access_list: AccessList(vec![
                        AccessListItem {
                            address: TARGET,
                            storage_keys: vec![B256::with_last_byte(1)],
                        },
                        // Nothing touches this one.
                        AccessListItem {
                            address: INNER,
                            storage_keys: vec![B256::with_last_byte(2)],
                        },
                    ]),
                    input: Bytes::new(),
                }),
                Success,
            ),
        Case::new("set storage")
            .account(
                TARGET,
                Account::contract(Code::new().sstore(0, 1).sstore(1, 2).sstore(2, 3).build())
                    .with_slot(1, 9)
                    .with_slot(2, 3),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("set storage and set it back")
            .account(
                TARGET,
                Account::contract(Code::new().sstore(0, 1).sstore(0, 5).build()).with_slot(0, 5),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("transient storage")
            .contract(TARGET, Code::new().push(7).push(0).op(TSTORE).build())
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("log")
            .contract(
                TARGET,
                Code::new()
                    .mstore(b"data")
                    .push(0xabc)
                    .push(4)
                    .push(0)
                    .op(LOG1)
                    .build(),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("two transactions of one sender")
            .contract(TARGET, Code::new().sstore(0, 1).build())
            .tx(SENDER.tx(call(TARGET)), Success)
            .tx(
                SENDER.tx(TxEip1559 {
                    nonce: 1,
                    ..call(TARGET)
                }),
                Success,
            ),
    ]
}
