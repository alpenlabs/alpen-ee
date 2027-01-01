//! Inner calls, reverts and self-destruction.

use alloy_consensus::TxEip1559;
use alloy_primitives::{Bytes, U256};

use crate::{
    asm::{
        Code, ADD, BALANCE, BLOBBASEFEE, BLOBHASH, CALL, CALLCODE, DELEGATECALL, INVALID, JUMP,
        LOG1, MSTORE, ORIGIN, POP, RETURN, REVERT, SELFDESTRUCT, SLOAD, STATICCALL,
    },
    case::{
        call, Account, Case,
        Status::{Halt, Revert, Success},
        BENEFICIARY, INNER, MISSING, ONE_BTC, SENDER, TARGET,
    },
};

const INNER_GAS: u64 = 100_000;

/// Calls the inner account and stores whether that worked, plus one, in slot 0.
fn call_inner(kind: u8, value: U256) -> Bytes {
    Code::new()
        .call(kind, INNER, value, INNER_GAS, 0)
        .push(1)
        .op(ADD)
        .store_top(0)
        .build()
}

/// [`call_inner`] with a target that has funds and an inner account with `inner` as its code.
fn inner_call(name: &'static str, kind: u8, value: U256, inner: impl Into<Bytes>) -> Case {
    Case::new(name)
        .account(
            TARGET,
            Account::contract(call_inner(kind, value)).with_balance(ONE_BTC),
        )
        .contract(INNER, inner)
        .tx(SENDER.tx(call(TARGET)), Success)
}

pub(crate) fn cases() -> Vec<Case> {
    let one = U256::from(1);
    let write = || Code::new().sstore(7, 7);
    let self_destruct_to = |to| Code::new().push_address(to).op(SELFDESTRUCT).build();
    let self_destruct = |name, to, balance| {
        Case::new(name)
            .account(
                TARGET,
                Account::contract(self_destruct_to(to)).with_balance(balance),
            )
            .tx(SENDER.tx(call(TARGET)), Success)
    };
    vec![
        Case::new("revert")
            .contract(
                TARGET,
                write().mstore(b"reason").push(6).push(0).op(REVERT).build(),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(TARGET)
                }),
                Revert,
            ),
        Case::new("invalid opcode")
            .contract(TARGET, write().op(INVALID).build())
            .tx(SENDER.tx(call(TARGET)), Halt("invalid opcode")),
        Case::new("invalid jump")
            .contract(TARGET, write().push(0).op(JUMP).build())
            .tx(SENDER.tx(call(TARGET)), Halt("invalid jump")),
        Case::new("stack underflow")
            .contract(TARGET, write().op(POP).build())
            .tx(SENDER.tx(call(TARGET)), Halt("stack underflow")),
        // There are no blobs, but the header has the blob fields.
        Case::new("blob opcodes")
            .contract(
                TARGET,
                Code::new()
                    .op(BLOBBASEFEE)
                    .store_top(0)
                    .push(0)
                    .op(BLOBHASH)
                    .push(1)
                    .op(ADD)
                    .store_top(1)
                    .build(),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        inner_call("inner call", CALL, U256::ZERO, write().build()),
        inner_call("inner call with value", CALL, one, write().build()),
        inner_call("inner callcode with value", CALLCODE, one, write().build()),
        inner_call(
            "inner delegatecall",
            DELEGATECALL,
            U256::ZERO,
            write().build(),
        ),
        inner_call(
            "static call",
            STATICCALL,
            U256::ZERO,
            Code::new()
                .push(7)
                .op(SLOAD)
                .push(0)
                .op(MSTORE)
                .push(32)
                .push(0)
                .op(RETURN)
                .build(),
        ),
        inner_call(
            "static call that writes",
            STATICCALL,
            U256::ZERO,
            write().build(),
        ),
        inner_call(
            "reverted inner call",
            CALL,
            U256::ZERO,
            write().revert().build(),
        ),
        inner_call(
            "reverted inner call with a log",
            CALL,
            U256::ZERO,
            Code::new()
                .push(1)
                .push(0)
                .push(0)
                .op(LOG1)
                .revert()
                .build(),
        ),
        inner_call(
            "reverted inner call with value",
            CALL,
            one,
            write().revert().build(),
        ),
        inner_call(
            "inner call out of gas",
            CALL,
            one,
            write().burn_all_gas().build(),
        ),
        inner_call(
            "inner call with more value than the balance",
            CALL,
            ONE_BTC + one,
            write().build(),
        ),
        // The two calls that change nothing about the called account still touch it.
        Case::new("zero value inner call to an account")
            .contract(TARGET, call_inner(CALL, U256::ZERO))
            .account(INNER, Account::funded())
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("zero value inner call to a missing account")
            .contract(TARGET, call_inner(CALL, U256::ZERO))
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("static call to a missing account")
            .contract(TARGET, call_inner(STATICCALL, U256::ZERO))
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("inner call with value to a missing account")
            .account(
                TARGET,
                Account::contract(call_inner(CALL, one)).with_balance(ONE_BTC),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("revert after an inner call with value")
            .account(
                TARGET,
                Account::contract(
                    Code::new()
                        .call(CALL, INNER, one, INNER_GAS, 0)
                        .revert()
                        .build(),
                )
                .with_balance(ONE_BTC),
            )
            .contract(INNER, write().build())
            .tx(SENDER.tx(call(TARGET)), Revert),
        // The fee recipient also gets its gas and DA fees in the same transaction.
        Case::new("zero value inner call to the fee recipient")
            .contract(
                TARGET,
                Code::new()
                    .call(CALL, BENEFICIARY, U256::ZERO, INNER_GAS, 0)
                    .store_top(0)
                    .build(),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        // The sender's balance is read before it pays the DA fee.
        Case::new("balance during the transaction")
            .account(
                TARGET,
                Account::contract(Code::new().op(ORIGIN).op(BALANCE).store_top(0).build()),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(TARGET)
                }),
                Success,
            ),
        self_destruct("self-destruct", INNER, ONE_BTC).account(INNER, Account::funded()),
        self_destruct("self-destruct to a missing account", MISSING, ONE_BTC),
        self_destruct("self-destruct to itself", TARGET, ONE_BTC),
        self_destruct(
            "self-destruct without a balance to a missing account",
            MISSING,
            U256::ZERO,
        ),
    ]
}
