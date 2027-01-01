# Test data

Fixtures shared by tests and tools across the workspace. No crate owns this directory. Readers find files by path from their own `CARGO_MANIFEST_DIR`.

## `evm-ee/rsp_block_witness.json`

A single EVM block in RSP's `EthClientExecutorInput` shape, under the `witness` key. The `params` key holds the results the block should produce (block hashes, state root, deposits and withdrawal intents).

The block is block 5 of a dev chain. It has no transactions, and its header carries the V0 stamp. It was dumped from a dev node's witness RPC and has been converted to newer RSP formats since. It cannot be regenerated from this repository.

Read by:

- `alpen-evm-ee` codec and partial state tests (`src/types/tests.rs`)

## `workloads/<name>/`

EVM workloads made by `alpen-test-utils-evm-workload`: a run of consecutive blocks of one spec version with real signed transactions, built on the `params/dev.json` chain. Each directory holds:

- `workload.bin`: the blocks and their deposits, plus the host-side data the provers build their inputs from. That is the chunk prover's pre-state, the account prover's range witness, and the batch state diff. The crate's `Workload` type defines the encoding.
- `summary.json`: the generator settings, the block range, and how many transactions of each kind the range holds. Nothing reads it; it is there for reviewers.

The generator builds the blocks on a throwaway reth database with the sequencer's EVM config. The witness, state changes and range witness come from the same functions the node uses. It is deterministic, so regenerating without changes reproduces the same bytes.

### `workloads/mixed/`

The workload the prover-perf guests run on. Setup blocks first fund 10,000 EOAs, deploy two ERC-20 tokens and a constant-product pool, and seed 5,000 token holders and 300 pool traders. The stored range is the next 100 blocks, one default batch, with 10 to 30 random transactions per block:

| Kind | Share |
|---|---|
| Native transfer between funded EOAs | 35% |
| Native transfer to a fresh address | 10% |
| Legacy (EIP-155) transfer | 5% |
| ERC-20 transfer between holders | 25% |
| ERC-20 transfer to a new holder | 10% |
| ERC-20 approve, then `transferFrom` of the whole allowance in the next block | 5% |
| Pool swap | 10% |

On top of those, on a fixed schedule: a bridge-out every 10 blocks, a deposit every 10 blocks, a Schnorr precompile call every 5 blocks, and two token deploys. One deploy has new code, which the DA blob publishes. The other deploys code an earlier batch already published, and a token in the range's pre-state still holds it. So the blob leaves it out, and the DA witness names that token as the holder.

Regenerate it with:

```shell
just prover-workload
```

Then regenerate the chunk proof prover-perf reads (see `bin/prover-perf/README.md`).

Read by:

- `alpen-evm-ee` execution tests (`src/execution.rs`), which execute all blocks
- `alpen-proof-chunk`, whose `test-utils` feature builds a chunk proof input from a workload
- `alpen-prover-perf`, for both guests' inputs and native tests

### `workloads/precompiles/`

The workload the chunk guest's precompile cost is measured on. Same setup as `mixed`, then ten blocks. Each block calls every precompile Alpen's EVM exposes once, over one to three random transactions from the `mixed` table, so the chunk's cycles are the precompiles' cycles:

| Precompile | Input |
|---|---|
| `ecrecover` | a secp256k1 signature by a seed-derived key |
| `sha256`, `ripemd160`, `identity` | 256, 128 and 512 seed-derived bytes |
| `modexp` | a 2048-bit base and modulus with exponent 65537, an RSA check |
| BN254 add, mul, pairing | the generator plus itself, times a seed-derived scalar, and `e(G1, G2) · e(-G1, G2)` |
| `blake2f` | one 12-round compression of a full block |
| the seven BLS12-381 precompiles | the EIP-2537 test vectors |
| P-256 verify | a signature by a seed-derived key |
| Schnorr | a signature by a seed-derived key, as in `mixed` |

Every call but Schnorr goes through `PrecompileCheck`, a contract deployed in setup that calls the precompile and reverts unless it returns the expected output. The expected output is fixed in the calldata: the EIP's vector for BLS12-381, otherwise what the node's own precompile code returned when the workload was built. A prover with a wrong precompile then fails the chunk's receipts-root check instead of proving a wrong answer. The summary counts each call under the precompile's name.

The same `just prover-workload` regenerates it. Nothing proves it, so no proof needs regenerating.

Read by:

- `alpen-evm-ee` execution tests (`src/execution.rs`), which execute all blocks
- `alpen-prover-perf`, for the `alpen-chunk-precompiles` program

### `workloads/v0/`, `workloads/v1/`, `workloads/v2/`

Twelve small blocks of each spec version, over 60 EOAs. They show that blocks of every version a network may hold still execute to the state root in their header. Setup and transactions are those of `mixed`, in smaller numbers.

From V1 on there are EIP-7702 delegations on top. Each block delegates one more account to a token. The next block calls that account, the one after has it send a transfer, and a third of the accounts then move their delegation and a third clear it.

The DA rate of these blocks is 0. Up to V2 the DA size of an account with a delegation depends on what the node has cached, so blocks with a rate could not be checked reliably. The transaction cases in `crates/reth/evm/tests/transactions` cover the DA fee.

Regenerate them with:

```shell
just version-workloads
```

Read by:

- `alpen-evm-ee` execution tests (`src/execution.rs`), which execute all blocks
- `alpen-test-utils-evm-workload`, whose test builds them again and expects the same bytes
