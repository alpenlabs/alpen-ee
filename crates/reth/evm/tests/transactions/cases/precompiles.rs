//! The precompiles Alpen adds, bridge-out and Schnorr signature verification, and which of
//! Ethereum's it has.

use alloy_consensus::TxEip1559;
use alloy_primitives::{address, hex, keccak256, Address, Bytes, U256};
use alpen_primitives::BRIDGEOUT_PRECOMPILE_ADDRESS;
use alpen_reth_evm::constants::SCHNORR_PRECOMPILE_ADDRESS;
use secp256k1::{Keypair, Message, SECP256K1};

use crate::{
    asm::{Code, CALL, CALLCODE, DELEGATECALL, MLOAD, POP, STATICCALL},
    case::{
        call, Account, Case,
        Status::{self, Halt, Revert, Success},
        ONE_BTC, SENDER, TARGET,
    },
};

/// Lets any operator take the withdrawal.
const ANY_OPERATOR: [u8; 4] = [0xff; 4];

const SHA256: Address = address!("0000000000000000000000000000000000000002");
const KZG: Address = address!("000000000000000000000000000000000000000a");
const P256VERIFY: Address = address!("0000000000000000000000000000000000000100");

/// A valid P256VERIFY input: message hash, r, s, x, y.
const P256_SIGNATURE: [u8; 160] = hex!("4cee90eb86eaa050036147a12d49004b6b9c72bd725d39d4785011fe190f0b4da73bd4903f0ce3b639bbbf6e8e80d16931ff4bcf5993d58468e8fb19086e8cac36dbcd03009df8c59286b162af3bd7fcc0450c9aa81be5d10d312af6c66b1d604aebd3099c618202fcfe16ae7770b0c49ab5eadf74b754204a3bb6060e44eff37618b065f9832de4ca6ca971a7a1adc826d0f7c00181a5fb2ddf79ae00b4e10e");

/// Withdrawal calldata: the operator, then the destination's type and payload.
fn withdrawal(operator: [u8; 4], destination: &[u8]) -> Bytes {
    [&operator[..], destination].concat().into()
}

/// A P2WPKH destination.
fn p2wpkh() -> Vec<u8> {
    [&[0x03][..], &[0x14; 20]].concat()
}

/// The public key, the message and the signature.
fn schnorr_input() -> Vec<u8> {
    let keypair = Keypair::from_seckey_slice(SECP256K1, &[7; 32]).expect("the key is valid");
    let (public_key, _) = keypair.x_only_public_key();
    let message = keccak256("message");
    let signature = SECP256K1.sign_schnorr_no_aux_rand(&Message::from_digest(message.0), &keypair);
    [
        &public_key.serialize()[..],
        message.as_slice(),
        &signature.serialize(),
    ]
    .concat()
}

pub(crate) fn cases() -> Vec<Case> {
    let mut cases = bridge_out();
    cases.extend(schnorr());
    cases.extend(ethereum());
    cases
}

fn bridge_out() -> Vec<Case> {
    let direct = |name, value: U256, input: Bytes, status: Status| {
        Case::new(name)
            .account(
                SENDER.address(),
                Account::default().with_balance(ONE_BTC * U256::from(100)),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    value,
                    input,
                    ..call(BRIDGEOUT_PRECOMPILE_ADDRESS)
                }),
                status,
            )
    };
    let good = || withdrawal(ANY_OPERATOR, &p2wpkh());
    // The target calls the precompile with one BTC, then continues with `then`. The transaction
    // sends one BTC too, which is the value a delegatecall sees. A static call has none.
    let through_contract = |name, kind, then: fn(Code) -> Code, status| {
        let code = Code::new().mstore(&good()).call(
            kind,
            BRIDGEOUT_PRECOMPILE_ADDRESS,
            ONE_BTC,
            100_000,
            good().len() as u64,
        );
        Case::new(name)
            .account(
                TARGET,
                Account::contract(then(code).build()).with_balance(ONE_BTC),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(TARGET)
                }),
                status,
            )
    };
    let store: fn(Code) -> Code = |code| code.store_top(0).return_inner_output();
    vec![
        direct("bridge-out", ONE_BTC, good(), Success),
        direct(
            "bridge-out to a chosen operator",
            ONE_BTC,
            withdrawal([0, 0, 0, 5], &p2wpkh()),
            Success,
        ),
        direct(
            "bridge-out of the maximum",
            ONE_BTC * U256::from(10),
            good(),
            Success,
        ),
        // Burns this balance too.
        direct(
            "bridge-out with a balance at the precompile",
            ONE_BTC,
            good(),
            Success,
        )
        .account(
            BRIDGEOUT_PRECOMPILE_ADDRESS,
            Account::default().with_balance(U256::from(3)),
        ),
        direct("bridge-out without calldata", ONE_BTC, Bytes::new(), Revert),
        direct(
            "bridge-out without a destination",
            ONE_BTC,
            withdrawal(ANY_OPERATOR, &[]),
            Revert,
        ),
        direct(
            "bridge-out to a malformed destination",
            ONE_BTC,
            withdrawal(ANY_OPERATOR, &[0x03, 0x14]),
            Revert,
        ),
        direct(
            "bridge-out to a too long destination",
            ONE_BTC,
            withdrawal(ANY_OPERATOR, &[0; 82]),
            Revert,
        ),
        direct("bridge-out of nothing", U256::ZERO, good(), Revert),
        direct(
            "bridge-out of a part of a satoshi",
            ONE_BTC + U256::from(1),
            good(),
            Revert,
        ),
        direct(
            "bridge-out of another amount",
            ONE_BTC / U256::from(2),
            good(),
            Revert,
        ),
        direct(
            "bridge-out above the maximum",
            ONE_BTC * U256::from(11),
            good(),
            Revert,
        ),
        Case::new("bridge-out without enough gas").tx(
            SENDER.tx(TxEip1559 {
                gas_limit: 25_000,
                value: ONE_BTC,
                input: good(),
                ..call(BRIDGEOUT_PRECOMPILE_ADDRESS)
            }),
            Halt("out of gas"),
        ),
        through_contract("bridge-out by a contract", CALL, store, Success),
        through_contract(
            "reverted bridge-out by a contract",
            CALL,
            Code::revert,
            Revert,
        ),
        through_contract("bridge-out by static call", STATICCALL, store, Success),
        through_contract("bridge-out by delegatecall", DELEGATECALL, store, Success),
        through_contract("bridge-out by callcode", CALLCODE, store, Success),
    ]
}

fn schnorr() -> Vec<Case> {
    let direct = |name, input: Vec<u8>, gas_limit, status| {
        Case::new(name).tx(
            SENDER.tx(TxEip1559 {
                input: input.into(),
                gas_limit,
                ..call(SCHNORR_PRECOMPILE_ADDRESS)
            }),
            status,
        )
    };
    let changed = |index: usize| {
        let mut input = schnorr_input();
        input[index] ^= 1;
        input
    };
    let mut extended = schnorr_input();
    extended.push(1);
    vec![
        direct("schnorr", schnorr_input(), 1_000_000, Success),
        direct("schnorr with extra input", extended, 1_000_000, Success),
        direct(
            "schnorr of another message",
            changed(40),
            1_000_000,
            Success,
        ),
        direct("schnorr by another key", changed(0), 1_000_000, Success),
        direct(
            "schnorr with a wrong signature",
            changed(100),
            1_000_000,
            Success,
        ),
        direct("schnorr without input", Vec::new(), 1_000_000, Success),
        // The call passes validation and has less than the 3,000 gas the check costs.
        direct(
            "schnorr without enough gas",
            vec![0; 10],
            23_000,
            Halt("out of gas"),
        ),
        Case::new("schnorr by static call")
            .contract(
                TARGET,
                static_call_and_store(SCHNORR_PRECOMPILE_ADDRESS, &schnorr_input()),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
    ]
}

/// Precompiles every version has, one that Alpen leaves out and one that Osaka adds.
fn ethereum() -> Vec<Case> {
    let direct = |name, to, input: &[u8]| {
        Case::new(name).tx(
            SENDER.tx(TxEip1559 {
                input: input.to_vec().into(),
                ..call(to)
            }),
            Success,
        )
    };
    vec![
        direct("sha256", SHA256, b"message"),
        // Nothing is at this address, so the call only pays for its data.
        direct("kzg point evaluation", KZG, &[1; 192]),
        direct("p256 verification", P256VERIFY, &P256_SIGNATURE),
    ]
}

/// Calls `to` with `input` and stores the output, which is one byte.
fn static_call_and_store(to: Address, input: &[u8]) -> Bytes {
    Code::new()
        .mstore(input)
        .push(1) // Output length.
        .push(0x200) // Output offset.
        .push(input.len() as u64)
        .push(0)
        .push_address(to)
        .push(100_000)
        .op(STATICCALL)
        .op(POP)
        .push(0x200)
        .op(MLOAD)
        .store_top(0)
        .build()
}
