//! Records what single transactions do under each spec version: result, gas, DA size and fee,
//! coverage, logs, output and state changes.
//!
//! The cases in [`cases`] and the recorded results in `expected/` do not depend on the EVM
//! library. Only [`adapter`] does, so a new library has to reproduce the same results with
//! nothing but the adapter changed.
//!
//! The DA fee is read from what the fee recipient gains, so no case has the fee recipient as the
//! sender or the receiver of a transaction.
//!
//! After an intended change, or for a new case, record the results again and review the diff:
//!
//! ```text
//! UPDATE_EXPECTED=1 cargo test -p alpen-reth-evm --test transactions
//! ```
#![allow(
    unused_crate_dependencies,
    reason = "the package's dependencies are used by the library"
)]

mod adapter;
mod asm;
mod case;
mod cases;
mod record;

use record::check;

#[test]
fn plain() {
    check("plain", &cases::plain::cases());
}

#[test]
fn calls() {
    check("calls", &cases::calls::cases());
}

#[test]
fn creation() {
    check("creation", &cases::creation::cases());
}

#[test]
fn delegation() {
    check("delegation", &cases::delegation::cases());
}

#[test]
fn gas() {
    check("gas", &cases::gas::cases());
}

#[test]
fn rejected() {
    check("rejected", &cases::rejected::cases());
}

#[test]
fn precompiles() {
    check("precompiles", &cases::precompiles::cases());
}
