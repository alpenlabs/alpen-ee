// Adapted from the `arc-pq-precompile` crate of Circle's Arc node
// (https://github.com/circlefin/arc-node), licensed under Apache-2.0:
//
// Copyright 2026 Circle Internet Group, Inc. All rights reserved.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! SLH-DSA-SHA2-128s (FIPS 205, formerly SPHINCS+) signature verification precompile.
//!
//! It matches Arc's PQ precompile in address, ABI, gas and revert data, so a contract written
//! against Arc's verifier runs unchanged on Alpen. It follows Arc's behavior from its Zero9
//! hardfork on: a key or signature of the wrong length reverts at the early penalty.
//!
//! The byte arguments are never copied out of the input. The ABI decode reads the offset and
//! length words and returns slices of the calldata, so a call does work proportional to its
//! input only after it has paid for it.

use std::borrow::Cow;

use alloy_sol_types::{abi, sol, SolCall, SolType, SolValue};
use reth_evm::precompiles::DynPrecompile;
use revm::precompile::{
    PrecompileFn, PrecompileHalt, PrecompileId, PrecompileOutput, PrecompileResult,
};
use revm_primitives::Bytes;
use slh_dsa::{signature::Verifier, Sha2_128s, Signature, VerifyingKey};

use crate::constants::SLH_DSA_PRECOMPILE_ID;

/// Base gas for one SLH-DSA-SHA2-128s verification, Arc's price.
///
/// TODO(prover-perf): measure the chunk guest's cycles for a worst-case signature with the
/// SP1 `sha2` 0.11 patch and check this price against the other precompiles. Arc priced it
/// for native execution, and a verification is a few thousand SHA-256 compressions.
pub(crate) const VERIFY_BASE_GAS: u64 = 230_000;

/// Gas per 32-byte word of message, the KECCAK256 word rate.
///
/// SLH-DSA hashes the message once, in `H_msg`.
pub(crate) const GAS_PER_MSG_WORD: u64 = 6;

/// Gas charged for a call that fails before the base gas: short input, wrong selector, bad ABI
/// or a wrong argument length. It stops free probing.
pub(crate) const EARLY_REVERT_GAS: u64 = 200;

/// Length of an SLH-DSA-SHA2-128s verifying key.
const VK_LEN: usize = 32;

/// Length of an SLH-DSA-SHA2-128s signature.
const SIG_LEN: usize = 7856;

/// The `Error(string)` selector Solidity uses for revert reasons.
const REVERT_SELECTOR: [u8; 4] = [0x08, 0xc3, 0x79, 0xa0];

sol! {
    /// Post-quantum signature verifier, at the address Arc uses.
    interface ISlhDsaVerifier {
        /// Verifies an SLH-DSA-SHA2-128s signature over `message` in FIPS 205's pure mode, with
        /// an empty context.
        ///
        /// SLH-DSA has seen little use so far. Pair it with a classical signature rather than
        /// relying on it alone.
        function verifySlhDsaSha2128s(bytes calldata vk, bytes calldata message, bytes calldata sig) external returns (bool isValid);
    }
}

type VerifyCall = ISlhDsaVerifier::verifySlhDsaSha2128sCall;

/// Returns the SLH-DSA-SHA2-128s verification precompile.
pub(crate) fn slh_dsa_verification() -> DynPrecompile {
    DynPrecompile::from((
        PrecompileId::Custom(Cow::Borrowed(SLH_DSA_PRECOMPILE_ID)),
        verify_slh_dsa as PrecompileFn,
    ))
}

/// The arguments of a well-formed call, as slices of the calldata.
struct VerifyArgs<'a> {
    vk: &'a [u8],
    message: &'a [u8],
    sig: &'a [u8],
}

fn verify_slh_dsa(input: &[u8], gas_limit: u64, reservoir: u64) -> PrecompileResult {
    let args = match decode_args(input) {
        Ok(args) => args,
        Err(reason) => {
            if gas_limit < EARLY_REVERT_GAS {
                return Ok(PrecompileOutput::halt(PrecompileHalt::OutOfGas, reservoir));
            }
            return Ok(revert(EARLY_REVERT_GAS, reason, reservoir));
        }
    };

    let gas_used = VERIFY_BASE_GAS.saturating_add(message_gas(args.message.len()));
    if gas_used > gas_limit {
        return Ok(PrecompileOutput::halt(PrecompileHalt::OutOfGas, reservoir));
    }

    // Both parses only fail on a wrong length, which `decode_args` has ruled out. Arc keeps the
    // reverts, so they stay to match its behavior if the library ever adds a check.
    let Ok(vk) = VerifyingKey::<Sha2_128s>::try_from(args.vk) else {
        return Ok(revert(gas_used, "Failed to parse verifying key", reservoir));
    };
    let Ok(sig) = Signature::<Sha2_128s>::try_from(args.sig) else {
        return Ok(revert(gas_used, "Failed to parse signature", reservoir));
    };

    let is_valid = vk.verify(args.message, &sig).is_ok();
    Ok(PrecompileOutput::new(
        gas_used,
        is_valid.abi_encode().into(),
        reservoir,
    ))
}

/// Decodes the call's arguments without copying them, or returns the revert reason.
///
/// Accepts what alloy's validated decode accepts: it tokenizes and type-checks the same way,
/// and only skips copying the `bytes` arguments out.
fn decode_args(input: &[u8]) -> Result<VerifyArgs<'_>, &'static str> {
    let Some((selector, body)) = input.split_first_chunk::<4>() else {
        return Err("Input too short");
    };
    if *selector != VerifyCall::SELECTOR {
        return Err("Invalid selector");
    }

    let tokens = abi::decode_sequence::<<VerifyCall as SolCall>::Token<'_>>(body)
        .map_err(|_| "Execution reverted")?;
    <<VerifyCall as SolCall>::Parameters<'_> as SolType>::type_check(&tokens)
        .map_err(|_| "Execution reverted")?;
    let (vk, message, sig) = tokens;
    let args = VerifyArgs {
        vk: vk.0,
        message: message.0,
        sig: sig.0,
    };

    if args.vk.len() != VK_LEN {
        return Err("Invalid verifying key length");
    }
    if args.sig.len() != SIG_LEN {
        return Err("Invalid signature length");
    }
    Ok(args)
}

/// Gas for hashing `len` message bytes.
fn message_gas(len: usize) -> u64 {
    (len as u64).div_ceil(32).saturating_mul(GAS_PER_MSG_WORD)
}

/// Builds a revert whose data is Solidity's `Error(string)` encoding of `reason`.
fn revert(gas_used: u64, reason: &str, reservoir: u64) -> PrecompileOutput {
    let mut data = REVERT_SELECTOR.to_vec();
    data.extend_from_slice(&reason.abi_encode());
    PrecompileOutput::revert(gas_used, Bytes::from(data), reservoir)
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use revm_primitives::{b256, hex, keccak256, U256};
    use slh_dsa::{
        signature::{Keypair, Signer},
        SigningKey,
    };

    use super::*;

    const MESSAGE: &[u8] = b"hello pq world";

    /// A key from fixed seeds, so its signatures are fixed too.
    static SIGNING_KEY: LazyLock<SigningKey<Sha2_128s>> = LazyLock::new(|| {
        SigningKey::<Sha2_128s>::slh_keygen_internal(&[1u8; 16], &[2u8; 16], &[3u8; 16])
    });

    /// A signature over [`MESSAGE`], made once because SLH-DSA signing is slow.
    static SIGNATURE: LazyLock<Vec<u8>> =
        LazyLock::new(|| SIGNING_KEY.sign(MESSAGE).to_bytes().to_vec());

    fn vk() -> Vec<u8> {
        SIGNING_KEY.verifying_key().to_bytes().to_vec()
    }

    fn encode_call(vk: &[u8], message: &[u8], sig: &[u8]) -> Vec<u8> {
        VerifyCall {
            vk: vk.to_vec().into(),
            message: message.to_vec().into(),
            sig: sig.to_vec().into(),
        }
        .abi_encode()
    }

    fn call(gas_limit: u64, input: &[u8]) -> PrecompileOutput {
        verify_slh_dsa(input, gas_limit, 0).expect("the precompile has no fatal errors")
    }

    fn decode_bool(output: &PrecompileOutput) -> bool {
        bool::abi_decode(&output.bytes).expect("the output is an ABI-encoded bool")
    }

    fn assert_early_revert(output: &PrecompileOutput, reason: &str) {
        assert!(output.is_revert());
        assert_eq!(output.gas_used, EARLY_REVERT_GAS);
        assert_eq!(output.bytes, revert(0, reason, 0).bytes);
    }

    /// Pins the call to the signature Arc's interface declares.
    #[test]
    fn selector_matches_the_signature() {
        let signature = "verifySlhDsaSha2128s(bytes,bytes,bytes)";
        assert_eq!(VerifyCall::SIGNATURE, signature);
        assert_eq!(VerifyCall::SELECTOR, keccak256(signature)[..4]);
    }

    #[test]
    fn revert_data_is_solidity_error_string() {
        assert_eq!(REVERT_SELECTOR, keccak256("Error(string)")[..4]);
    }

    /// Pins the library's signing and encoding, so a `slh-dsa` upgrade that changes either
    /// fails here instead of silently changing which signatures verify.
    #[test]
    fn signature_encoding_is_stable() {
        assert_eq!(
            vk(),
            hex!("03030303030303030303030303030303d627c8bad26269965d3ad40ca4457a26")
        );
        assert_eq!(
            keccak256(&*SIGNATURE),
            b256!("2b9adcfe8696f38a386331e6177b3710936d7a663008e52f61367c265b98fca3")
        );
    }

    #[test]
    fn valid_signature_returns_true() {
        let output = call(u64::MAX, &encode_call(&vk(), MESSAGE, &SIGNATURE));
        assert!(output.is_success());
        assert!(decode_bool(&output));
    }

    #[test]
    fn signature_over_another_message_returns_false() {
        let output = call(
            u64::MAX,
            &encode_call(&vk(), b"another message", &SIGNATURE),
        );
        assert!(output.is_success());
        assert!(!decode_bool(&output));
    }

    #[test]
    fn corrupted_signature_returns_false() {
        let mut sig = SIGNATURE.clone();
        sig[SIG_LEN / 2] ^= 1;
        let output = call(u64::MAX, &encode_call(&vk(), MESSAGE, &sig));
        assert!(output.is_success());
        assert!(!decode_bool(&output));
    }

    #[test]
    fn gas_is_base_plus_message_words() {
        let message = [7u8; 65]; // three words
        let output = call(u64::MAX, &encode_call(&vk(), &message, &SIGNATURE));
        assert_eq!(output.gas_used, VERIFY_BASE_GAS + 3 * GAS_PER_MSG_WORD);
    }

    #[test]
    fn exact_gas_succeeds_and_one_less_halts() {
        let input = encode_call(&vk(), MESSAGE, &SIGNATURE);
        let gas = VERIFY_BASE_GAS + GAS_PER_MSG_WORD;
        assert!(call(gas, &input).is_success());
        assert_eq!(
            call(gas - 1, &input).halt_reason(),
            Some(&PrecompileHalt::OutOfGas)
        );
    }

    #[test]
    fn malformed_inputs_revert_at_the_early_penalty() {
        let mut selector_only_garbage = VerifyCall::SELECTOR.to_vec();
        selector_only_garbage.extend_from_slice(&[0, 1]);

        for (input, reason) in [
            (vec![0x01, 0x02], "Input too short"),
            (vec![0; 4], "Invalid selector"),
            (VerifyCall::SELECTOR.to_vec(), "Execution reverted"),
            (selector_only_garbage, "Execution reverted"),
            (
                encode_call(&[0; 16], MESSAGE, &SIGNATURE),
                "Invalid verifying key length",
            ),
            (
                encode_call(&vk(), MESSAGE, &[0; 100]),
                "Invalid signature length",
            ),
        ] {
            assert_early_revert(&call(u64::MAX, &input), reason);
            assert_eq!(
                call(EARLY_REVERT_GAS - 1, &input).halt_reason(),
                Some(&PrecompileHalt::OutOfGas),
                "{reason}"
            );
        }
    }

    /// A wrong length is caught before the message is priced, so a large message does not
    /// raise what the failed call pays.
    #[test]
    fn wrong_length_with_large_message_pays_only_the_penalty() {
        let message = vec![0u8; 64 << 10];
        let output = call(u64::MAX, &encode_call(&[0; 16], &message, &SIGNATURE));
        assert_early_revert(&output, "Invalid verifying key length");
    }

    /// The decoded arguments are slices of the calldata, not copies.
    #[test]
    fn decoded_arguments_borrow_from_the_input() {
        let input = encode_call(&vk(), &[9u8; 4096], &SIGNATURE);
        let args = decode_args(&input).expect("the call is well formed");
        for arg in [args.vk, args.message, args.sig] {
            assert!(input.as_ptr_range().contains(&arg.as_ptr()));
        }
    }

    /// Three offsets that all point at one 1 MiB array decode to three aliased slices, which
    /// fail the key length check at the early penalty.
    #[test]
    fn aliased_arguments_revert_at_the_early_penalty() {
        let shared_len = 1usize << 20;
        let mut input = VerifyCall::SELECTOR.to_vec();
        for _ in 0..3 {
            input.extend_from_slice(&U256::from(0x60).to_be_bytes::<32>());
        }
        input.extend_from_slice(&U256::from(shared_len).to_be_bytes::<32>());
        input.resize(input.len() + shared_len, 0);

        assert_early_revert(&call(u64::MAX, &input), "Invalid verifying key length");
    }
}
