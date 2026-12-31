//! Contract creation, by transactions and by contracts.

use alloy_consensus::TxEip1559;
use alloy_primitives::{Bytes, U256};

use crate::{
    asm::{deploy, Code, CALL, CREATE, CREATE2, POP, RETURN, SELFDESTRUCT},
    case::{
        call, create, Account, Case,
        Status::{Halt, Revert, Success},
        INNER, ONE_BTC, SENDER, TARGET,
    },
};

/// The largest code a contract can have.
const MAX_CODE_SIZE: usize = 24_576;

const RUNTIME: [u8; 2] = [0x5f, 0x00];

/// Creates a contract from `init_code` in the target and stores its address in slot 0.
fn create_in_target(init_code: &[u8]) -> Bytes {
    Code::new().create(init_code, 0).store_top(0).build()
}

/// Init code that returns `size` zero bytes as the code.
fn zeros(size: usize) -> Bytes {
    Code::new().push(size as u64).push(0).op(RETURN).build()
}

pub(crate) fn cases() -> Vec<Case> {
    let inner_create = |name, init_code: &[u8]| {
        Case::new(name)
            .contract(TARGET, create_in_target(init_code))
            .tx(SENDER.tx(call(TARGET)), Success)
    };
    let self_destruct = Code::new().push_address(INNER).op(SELFDESTRUCT).build();
    vec![
        Case::new("create").tx(SENDER.tx(create(deploy(&RUNTIME))), Success),
        Case::new("create with value and storage").tx(
            SENDER.tx(TxEip1559 {
                value: ONE_BTC,
                ..create([&Code::new().sstore(0, 1).build()[..], &zeros(1)].concat())
            }),
            Success,
        ),
        Case::new("create one byte of code").tx(SENDER.tx(create(zeros(1))), Success),
        Case::new("create without code").tx(SENDER.tx(create(Bytes::new())), Success),
        Case::new("create on an address with a balance")
            .account(SENDER.address().create(0), Account::funded())
            .tx(SENDER.tx(create(deploy(&RUNTIME))), Success),
        Case::new("create the largest code").tx(
            SENDER.tx(TxEip1559 {
                gas_limit: 6_000_000,
                ..create(zeros(MAX_CODE_SIZE))
            }),
            Success,
        ),
        Case::new("create too large code").tx(
            SENDER.tx(TxEip1559 {
                gas_limit: 6_000_000,
                ..create(zeros(MAX_CODE_SIZE + 1))
            }),
            Halt("code too large"),
        ),
        Case::new("create code that starts with 0xef").tx(
            SENDER.tx(create(deploy(&[0xef, 0x00]))),
            Halt("code starts with 0xef"),
        ),
        Case::new("create that reverts").tx(
            SENDER.tx(TxEip1559 {
                value: ONE_BTC,
                ..create(Code::new().sstore(0, 1).revert().build())
            }),
            Revert,
        ),
        Case::new("create without gas for the code").tx(
            SENDER.tx(TxEip1559 {
                gas_limit: 100_000,
                ..create(zeros(1_000))
            }),
            Halt("out of gas"),
        ),
        Case::new("create on an address with a nonce")
            .account(SENDER.address().create(0), Account::default().with_nonce(1))
            .tx(
                SENDER.tx(create(deploy(&RUNTIME))),
                Halt("create collision"),
            ),
        inner_create("inner create", &deploy(&RUNTIME)),
        inner_create(
            "inner create that reverts",
            &Code::new().sstore(0, 1).revert().build(),
        ),
        inner_create(
            "inner create of code that starts with 0xef",
            &deploy(&[0xef]),
        ),
        Case::new("inner create on an address with code")
            .contract(TARGET, create_in_target(&deploy(&RUNTIME)))
            .contract(TARGET.create(1), RUNTIME)
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("inner create with more value than the balance")
            .contract(
                TARGET,
                Code::new()
                    .create(&deploy(&RUNTIME), 1)
                    .store_top(0)
                    .build(),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("inner create with the creator at the maximum nonce")
            .account(
                TARGET,
                Account::contract(create_in_target(&deploy(&RUNTIME))).with_nonce(u64::MAX),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("inner create2")
            .contract(
                TARGET,
                Code::new()
                    .mstore(&deploy(&RUNTIME))
                    .push(5) // The salt.
                    .push(deploy(&RUNTIME).len() as u64)
                    .push(0)
                    .push(0)
                    .op(CREATE2)
                    .store_top(0)
                    .build(),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("revert after an inner create")
            .contract(
                TARGET,
                Code::new().create(&deploy(&RUNTIME), 0).revert().build(),
            )
            .tx(SENDER.tx(call(TARGET)), Revert),
        // The new contract has no code yet, so nothing is charged for it.
        Case::new("create that self-destructs in its init code").tx(
            SENDER.tx(TxEip1559 {
                value: ONE_BTC,
                ..create(self_destruct.clone())
            }),
            Success,
        ),
        Case::new("inner create that is called and self-destructs")
            .account(
                TARGET,
                Account::contract(create_and_destroy(&self_destruct)).with_balance(U256::from(5)),
            )
            .da_rate_from_v3_only()
            .tx(SENDER.tx(call(TARGET)), Success),
        // The contract stays, because an earlier transaction created it.
        Case::new("self-destruct in a later transaction")
            .tx(SENDER.tx(create(deploy(&self_destruct))), Success)
            .tx(
                SENDER.tx(TxEip1559 {
                    nonce: 1,
                    value: ONE_BTC,
                    ..call(SENDER.address().create(0))
                }),
                Success,
            ),
    ]
}

/// Creates a contract with `runtime` and 5 wei, and calls it.
fn create_and_destroy(runtime: &[u8]) -> Bytes {
    let init_code = deploy(runtime);
    let len = init_code.len() as u64;
    let created = TARGET.create(1);
    Code::new()
        .mstore(&init_code)
        .push(len)
        .push(0)
        .push(5)
        .op(CREATE)
        .op(POP)
        .call(CALL, created, U256::ZERO, 100_000, 0)
        .store_top(0)
        .build()
}
