//! Turns results into JSON a reviewer can read, and compares them with the recorded ones.

use std::{collections::BTreeMap, env, fs, path::Path};

use alloy_consensus::Transaction;
use alloy_primitives::{keccak256, Address, Bytes, I256, U256};
use alpen_primitives::BRIDGEOUT_PRECOMPILE_ADDRESS;
use reth_primitives_traits::SignerRecoverable;
use serde::{Deserialize, Serialize};

use crate::{
    adapter,
    case::{
        Account, Accounts, Block, Case, Coverage, Executed, Status, BASE_FEE, BENEFICIARY,
        DELEGATE, INNER, MISSING, SENDER, TARGET, X,
    },
};

/// Set to record the results instead of comparing them.
const UPDATE_VAR: &str = "UPDATE_EXPECTED";

/// Longest code or output written out in full.
const MAX_HEX_BYTES: usize = 128;

/// The results of a group: by case, then by the versions that share them.
type Group = BTreeMap<String, BTreeMap<String, Vec<Outcome>>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Outcome {
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution: Option<Execution>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Execution {
    gas_used: u64,
    /// Absent when the block has no DA rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    da: Option<DaFee>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    logs: Vec<LogEntry>,
    /// The accounts the transaction changed.
    changes: BTreeMap<String, Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DaFee {
    /// The size the fee pays for. A capped fee does not show it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    coverage: String,
    fee: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogEntry {
    address: String,
    topics: Vec<String>,
    data: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed: Option<bool>,
    /// What the balance gained or lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    balance: Option<String>,
    /// The new nonce.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nonce: Option<u64>,
    /// The new code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    /// The new values of the changed slots.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    storage: BTreeMap<String, String>,
}

/// Runs every case of a group and compares the results with `expected/<group>.json`.
pub(crate) fn check(group: &str, cases: &[Case]) {
    let mut actual = Group::new();
    for case in cases {
        let previous = actual.insert(case.name.to_owned(), run(case));
        assert!(previous.is_none(), "two cases are called {}", case.name);
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/transactions/expected")
        .join(format!("{group}.json"));
    if env::var_os(UPDATE_VAR).is_some() {
        assert!(
            env::var_os("CI").is_none(),
            "{UPDATE_VAR} would skip the comparison in CI"
        );
        fs::write(&path, to_json(&actual) + "\n").expect("write the results");
        return;
    }

    let recorded = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let expected: Group = serde_json::from_str(&recorded).expect("the recorded results parse");
    for (name, actual) in &actual {
        let expected = expected
            .get(name)
            .unwrap_or_else(|| panic!("{name} is not recorded, set {UPDATE_VAR}=1"));
        assert!(
            expected == actual,
            "{name} changed\nexpected: {}\nactual: {}",
            to_json(expected),
            to_json(actual)
        );
    }
    assert_eq!(
        expected.len(),
        actual.len(),
        "a recorded case is gone, set {UPDATE_VAR}=1"
    );
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string_pretty(value).expect("results serialize")
}

/// Runs `case` on each of its versions and joins the versions with equal results.
fn run(case: &Case) -> BTreeMap<String, Vec<Outcome>> {
    let mut joined: Vec<(String, Vec<Outcome>)> = Vec::new();
    for version in &case.versions {
        let outcomes = run_in(case, case.block(*version));
        match joined.iter_mut().find(|(_, other)| *other == outcomes) {
            Some((versions, _)) => *versions += &format!(", {version}"),
            None => joined.push((version.to_string(), outcomes)),
        }
    }
    joined.into_iter().collect()
}

fn run_in(case: &Case, block: Block) -> Vec<Outcome> {
    let txs: Vec<_> = case.txs.iter().map(|(tx, _)| tx.clone()).collect();
    let results = adapter::run(block, &case.accounts, &txs);
    assert_eq!(results.len(), txs.len());

    let mut before = case.accounts.clone();
    let mut outcomes = Vec::new();
    for ((tx, expected), result) in case.txs.iter().zip(results) {
        let status = match &result {
            Ok(executed) => executed.status,
            Err(rejected) => *rejected,
        };
        assert_eq!(status, *expected, "{} on {}", case.name, block.version);

        let execution = result.ok().map(|executed| {
            let sender = tx.recover_signer().expect("the signature is valid");
            assert!(
                sender != BENEFICIARY && tx.to() != Some(BENEFICIARY),
                "the DA fee is read from what the beneficiary gains"
            );
            let price = tx.effective_gas_price(Some(BASE_FEE));
            let execution = record(&executed, &before, block, price);
            before = executed.accounts;
            execution
        });
        outcomes.push(Outcome {
            status: status_name(status),
            execution,
        });
    }
    outcomes
}

fn record(executed: &Executed, before: &Accounts, block: Block, gas_price: u128) -> Execution {
    let balance = |accounts: &Accounts| {
        accounts
            .get(&BENEFICIARY)
            .map(|account| account.balance)
            .unwrap_or_default()
    };
    let gas_fee = U256::from(gas_price) * U256::from(executed.gas_used);
    let da_fee = balance(&executed.accounts) - balance(before) - gas_fee;

    let da = (block.da_rate != 0).then(|| {
        let (bytes, rest) = da_fee.div_rem(U256::from(block.da_rate));
        let full = executed.coverage == Coverage::Full;
        assert!(
            !full || rest.is_zero(),
            "a full DA fee is a multiple of the rate"
        );
        DaFee {
            bytes: full.then(|| bytes.to()),
            coverage: format!("{:?}", executed.coverage).to_lowercase(),
            fee: da_fee.to_string(),
        }
    });
    assert!(
        da.is_some() || (da_fee.is_zero() && executed.coverage == Coverage::Unknown),
        "a DA fee without a rate"
    );

    Execution {
        gas_used: executed.gas_used,
        da,
        output: hex(&executed.output),
        created: executed.created.map(name_of),
        logs: executed
            .logs
            .iter()
            .map(|log| LogEntry {
                address: name_of(log.address),
                topics: log.topics().iter().map(ToString::to_string).collect(),
                data: hex(&log.data.data),
            })
            .collect(),
        changes: changes(before, &executed.accounts),
    }
}

fn changes(before: &Accounts, after: &Accounts) -> BTreeMap<String, Change> {
    before
        .keys()
        .chain(after.keys())
        .filter(|address| before.get(*address) != after.get(*address))
        .map(|address| {
            let old = before.get(address).cloned().unwrap_or_default();
            let change = match after.get(address) {
                Some(new) => change(&old, new),
                None => Change {
                    removed: Some(true),
                    ..Change::default()
                },
            };
            (name_of(*address), change)
        })
        .collect()
}

fn change(old: &Account, new: &Account) -> Change {
    let delta = I256::from_raw(new.balance) - I256::from_raw(old.balance);
    let slots = old.storage.keys().chain(new.storage.keys());
    Change {
        removed: None,
        balance: (!delta.is_zero()).then(|| format!("{delta:+}")),
        nonce: (old.nonce != new.nonce).then_some(new.nonce),
        code: (old.code != new.code).then(|| hex(&new.code)),
        storage: slots
            .filter(|slot| old.storage.get(*slot) != new.storage.get(*slot))
            .map(|slot| {
                let value = new.storage.get(slot).copied().unwrap_or_default();
                (format!("{slot:#x}"), format!("{value:#x}"))
            })
            .collect(),
    }
}

fn status_name(status: Status) -> String {
    match status {
        Status::Success => "success".to_owned(),
        Status::Revert => "revert".to_owned(),
        Status::Halt(reason) => format!("halt: {reason}"),
        Status::Rejected(reason) => format!("rejected: {reason}"),
    }
}

/// The bytes in hex, or their length and hash if there are many.
fn hex(bytes: &Bytes) -> String {
    match bytes.len() {
        0 => String::new(),
        1..=MAX_HEX_BYTES => bytes.to_string(),
        len => format!("{len} bytes, hash {}", keccak256(bytes)),
    }
}

/// The name the cases use for `address`, or the address itself.
fn name_of(address: Address) -> String {
    let names = [
        (SENDER.address(), "sender"),
        (X.address(), "x"),
        (BENEFICIARY, "beneficiary"),
        (TARGET, "target"),
        (INNER, "inner"),
        (DELEGATE, "delegate"),
        (MISSING, "missing"),
        (BRIDGEOUT_PRECOMPILE_ADDRESS, "bridge-out precompile"),
    ];
    names
        .into_iter()
        .find(|(known, _)| *known == address)
        .map_or_else(|| address.to_string(), |(_, name)| name.to_owned())
}
