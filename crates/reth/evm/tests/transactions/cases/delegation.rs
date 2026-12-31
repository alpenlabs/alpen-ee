//! EIP-7702 delegations: authorizations, and accounts that have a delegation.
//!
//! X is the account that delegates.

use alloy_consensus::{TxEip1559, TxEip7702};
use alloy_eips::eip7702::{Authorization, SignedAuthorization};
use alloy_primitives::{address, uint, Address, Bytes, U256};
use alpen_primitives::BRIDGEOUT_PRECOMPILE_ADDRESS;

use crate::{
    asm::{Code, CALL, SELFDESTRUCT, STATICCALL},
    case::{
        call, Account, Case,
        Status::{Halt, Revert, Success},
        BASE_FEE, CHAIN_ID, DELEGATE, FUNDS, GAS_PRICE, GWEI, INNER, MISSING, ONE_BTC, SENDER,
        TARGET, X,
    },
};

/// Another target for X.
const OTHER: Address = address!("0000000000000000000000000000000000005000");

/// Half the order of secp256k1. A valid signature has an `s` up to this.
const HALF_ORDER: U256 =
    uint!(0x7fffffffffffffffffffffffffffffff5d576e7357a4501ddfe92f46681b20a0_U256);

/// A transaction to `to` that carries `authorizations`.
fn authorizing(to: Address, authorizations: Vec<SignedAuthorization>) -> TxEip7702 {
    TxEip7702 {
        chain_id: CHAIN_ID,
        nonce: 0,
        gas_limit: 1_000_000,
        max_fee_per_gas: 50 * u128::from(GWEI),
        max_priority_fee_per_gas: u128::from(GAS_PRICE - BASE_FEE),
        to,
        value: U256::ZERO,
        access_list: Default::default(),
        authorization_list: authorizations,
        input: Bytes::new(),
    }
}

/// The sender authorizes with `authorizations` and calls the empty target.
fn authorization(name: &'static str, x: Account, authorizations: Vec<SignedAuthorization>) -> Case {
    Case::new(name)
        .account(X.address(), x)
        .account(TARGET, Account::funded())
        .tx(SENDER.tx(authorizing(TARGET, authorizations)), Success)
}

/// X's valid authorization with its signature replaced.
fn with_signature(y_parity: u8, r: U256, s: U256) -> SignedAuthorization {
    let authorization = Authorization {
        chain_id: U256::from(CHAIN_ID),
        address: DELEGATE,
        nonce: 0,
    };
    SignedAuthorization::new_unchecked(authorization, y_parity, r, s)
}

pub(crate) fn cases() -> Vec<Case> {
    let mut cases = new_delegations();
    cases.extend(invalid_authorizations());
    cases.extend(delegated_accounts());
    cases
}

fn new_delegations() -> Vec<Case> {
    vec![
        authorization(
            "delegate",
            Account::funded(),
            vec![X.authorize(DELEGATE, 0)],
        ),
        authorization(
            "delegate on every chain",
            Account::funded(),
            vec![X.authorize_on(0, DELEGATE, 0)],
        ),
        Case::new("delegate a missing account")
            .account(TARGET, Account::funded())
            .tx(
                SENDER.tx(authorizing(TARGET, vec![X.authorize(DELEGATE, 0)])),
                Success,
            ),
        Case::new("delegate and call")
            .account(X.address(), Account::funded())
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .tx(
                SENDER.tx(authorizing(X.address(), vec![X.authorize(DELEGATE, 0)])),
                Success,
            ),
        // The sender's nonce goes up before its own authorization is checked.
        Case::new("delegate the sender")
            .account(TARGET, Account::funded())
            .tx(
                SENDER.tx(authorizing(TARGET, vec![SENDER.authorize(DELEGATE, 1)])),
                Success,
            ),
        Case::new("delegate and revert")
            .account(X.address(), Account::funded())
            .contract(TARGET, Code::new().sstore(0, 1).revert().build())
            .tx(
                SENDER.tx(authorizing(TARGET, vec![X.authorize(DELEGATE, 0)])),
                Revert,
            ),
        Case::new("delegate and run out of gas")
            .account(X.address(), Account::funded())
            .contract(TARGET, Code::new().burn_all_gas().build())
            .tx(
                SENDER.tx(authorizing(TARGET, vec![X.authorize(DELEGATE, 0)])),
                Halt("out of gas"),
            ),
        authorization(
            "delegate twice",
            Account::funded(),
            vec![X.authorize(DELEGATE, 0), X.authorize(OTHER, 1)],
        ),
        authorization(
            "delegate and clear",
            Account::funded(),
            vec![X.authorize(DELEGATE, 0), X.authorize(Address::ZERO, 1)],
        ),
        authorization(
            "clear without a delegation",
            Account::funded(),
            vec![X.authorize(Address::ZERO, 0)],
        ),
    ]
}

/// Each authorization is skipped, and the transaction goes on.
fn invalid_authorizations() -> Vec<Case> {
    let valid = X.authorize(DELEGATE, 0);
    vec![
        authorization(
            "authorization for another chain",
            Account::funded(),
            vec![X.authorize_on(1, DELEGATE, 0)],
        ),
        authorization(
            "authorization with a wrong nonce",
            Account::funded(),
            vec![X.authorize(DELEGATE, 1)],
        ),
        authorization(
            "authorization with the maximum nonce",
            Account::funded().with_nonce(u64::MAX),
            vec![X.authorize(DELEGATE, u64::MAX)],
        ),
        authorization(
            "authorization without a valid signature",
            Account::funded(),
            vec![with_signature(0, U256::ZERO, U256::ZERO)],
        ),
        authorization(
            "authorization with a high signature",
            Account::funded(),
            vec![with_signature(
                valid.y_parity() ^ 1,
                valid.r(),
                // The order minus `s`, which signs the same message.
                HALF_ORDER - valid.s() + HALF_ORDER + U256::from(1),
            )],
        ),
        authorization(
            "authorization of a contract",
            Account::contract(Code::new().sstore(0, 1).build()),
            vec![X.authorize(DELEGATE, 1)],
        ),
        authorization(
            "invalid and valid authorizations",
            Account::funded(),
            vec![X.authorize(OTHER, 7), valid, X.authorize(OTHER, 0)],
        ),
    ]
}

/// The DA size of these is recorded from V3 on.
fn delegated_accounts() -> Vec<Case> {
    let delegated = || Account::delegated(DELEGATE);
    let calls_x = |kind, value| {
        Code::new()
            .call(kind, X.address(), value, 100_000, 0)
            .store_top(0)
            .build()
    };
    let cases = vec![
        authorization("redelegate", delegated(), vec![X.authorize(OTHER, 1)]),
        authorization(
            "delegate to the same target",
            delegated(),
            vec![X.authorize(DELEGATE, 1)],
        ),
        authorization(
            "clear a delegation",
            delegated(),
            vec![X.authorize(Address::ZERO, 1)],
        ),
        authorization(
            "clear a delegation and set it again",
            delegated(),
            vec![X.authorize(Address::ZERO, 1), X.authorize(DELEGATE, 2)],
        ),
        authorization(
            "invalid authorization of a delegated account",
            delegated(),
            vec![X.authorize(OTHER, 7)],
        ),
        Case::new("transfer to a delegated account")
            .account(X.address(), delegated())
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(X.address())
                }),
                Success,
            ),
        Case::new("call a delegated account")
            .account(X.address(), delegated())
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .tx(SENDER.tx(call(X.address())), Success),
        Case::new("call a delegated account that reverts")
            .account(X.address(), delegated())
            .contract(DELEGATE, Code::new().sstore(0, 1).revert().build())
            .tx(SENDER.tx(call(X.address())), Revert),
        Case::new("inner call to a delegated account")
            .account(X.address(), delegated())
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .contract(TARGET, calls_x(CALL, U256::ZERO))
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("static call to a delegated account")
            .account(X.address(), delegated())
            .contract(TARGET, calls_x(STATICCALL, U256::ZERO))
            .tx(SENDER.tx(call(TARGET)), Success),
        // Touches X without loading its code, which is where the size rule up to V2 can give the
        // builder and a validator different fees.
        Case::new("self-destruct to a delegated account")
            .account(X.address(), delegated())
            .account(
                TARGET,
                Account::contract(
                    Code::new()
                        .push_address(X.address())
                        .op(SELFDESTRUCT)
                        .build(),
                )
                .with_balance(ONE_BTC),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        Case::new("a delegated account sends")
            .account(X.address(), delegated())
            .tx(
                X.tx(TxEip1559 {
                    nonce: 1,
                    value: ONE_BTC,
                    ..call(MISSING)
                }),
                Success,
            ),
        Case::new("a delegated account calls itself")
            .account(X.address(), delegated())
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .tx(
                X.tx(TxEip1559 {
                    nonce: 1,
                    ..call(X.address())
                }),
                Success,
            ),
        Case::new("call an account that delegates to a delegated account")
            .account(X.address(), Account::delegated(INNER))
            .account(INNER, Account::delegated(DELEGATE).with_balance(FUNDS))
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .tx(SENDER.tx(call(X.address())), Halt("invalid opcode")),
        Case::new("call an account that delegates to a precompile")
            .account(
                X.address(),
                Account::delegated(BRIDGEOUT_PRECOMPILE_ADDRESS),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(X.address())
                }),
                Success,
            ),
        Case::new("delegate in one transaction and call in the next")
            .account(X.address(), Account::funded())
            .account(TARGET, Account::funded())
            .contract(DELEGATE, Code::new().sstore(0, 1).build())
            .tx(
                SENDER.tx(authorizing(TARGET, vec![X.authorize(DELEGATE, 0)])),
                Success,
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    nonce: 1,
                    ..call(X.address())
                }),
                Success,
            ),
    ];
    cases.into_iter().map(Case::da_rate_from_v3_only).collect()
}
