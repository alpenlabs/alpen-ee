# AGENTS.md

This file provides guidance to AI coding assistants when working with code in this repository.

## Overview

**Alpen** is an EVM-compatible Bitcoin layer 2. It provides programmable Bitcoin functionality through a layer 2 solution with a decoupled architecture separating the Anchor State Machine (ASM), Orchestration Layer (OL), and Execution Environment (EE).

## Architecture

Alpen uses a layered architecture with three main State Transition Functions (STFs):

```mermaid
flowchart LR
    subgraph ASM[ASM STF]
        AnchorState[AnchorState]
        L1Block[L1Block]
        AsmOut[AnchorState + AsmManifest]
    end

    subgraph OL[OL STF]
        OLState[OLState]
        OLBlock[OLBlock]
        OLOut[OLState + OLLogs]
    end

    subgraph EE[EE STF]
        EEState[EEState]
        ExecBlock[ExecBlock]
        EEOut[EEState + EEUpdate]
    end

    L1Block --> AnchorState
    AnchorState --> AsmOut

    OLBlock --> OLState
    OLState --> OLOut

    ExecBlock --> EEState
    EEState --> EEOut

    AsmOut -.->|AsmManifest| OLBlock
    EEOut -.->|EEUpdate| OLBlock
```

**State Transition Functions:**

- **ASM STF**: `AnchorState + L1Block → (AnchorState', AsmManifest)`
- **OL STF**: `OLState + OLBlock → (OLState', OLLogs)`
- **EE STF**: `EEState + ExecBlock → (EEState', EEUpdate)`

The OL block contains the `AsmManifest` (from ASM) and `EEUpdate` (from EE), orchestrating the two layers.

### Layer Descriptions

#### L1 Layer (Bitcoin)

Bitcoin serves as the data availability and settlement layer. Protocol transactions are tagged with SPS-50 headers for recognition by the ASM.

- **Bitcoin Blocks**: Source of truth for L1 state and, hence, for everything actually.
- **SPS-50 Tagged Transactions**: Protocol transactions generally use standardized headers (magic, subprotocol ID, tx_type, aux data). Some EE DA transactions use the SPS-51 chunked-envelope path instead, where a compact commit `OP_RETURN` plus taproot reveal scripts carries the payload to reduce fee overhead.

#### ASM Layer (Anchor State Machine)

ASM is the core of the Strata protocol, functioning as a "virtual smart contract" anchored to L1. It processes L1 blocks and maintains state through subprotocols.

- **ASM STF**: State transition function processing L1 blocks
- **Header Verification**: PoW verification state for L1 headers
- **Subprotocols**: Modular components (Bridge V1, Checkpoint, Admin, Debug) with defined IDs
- **Moho Framework**: Upgradeable proof mechanism wrapping ASM transitions
- **Export State**: Accumulator for bridge proofs and operator claims

The ASM implementation is consumed through the `strata-asm-*` workspace dependencies pinned in the root `Cargo.toml`.

**Subprotocol IDs:**

| ID | Subprotocol | Purpose |
|----|-------------|---------|
| 0 | Admin | System upgrades |
| 1 | Checkpoint | OL checkpoint verification |
| 2 | Bridge V1 | Deposit/withdrawal management |
| 3 | Execution DA | EE data availability |
| 254 | Debug | Development/testing |

#### OL Layer (Orchestration Layer)

The OL manages L2 state, accounts, and epoch processing. It produces checkpoints that are proven and posted to L1.

- **OL STF**: Processes OL blocks and transactions
- **Account System**: Ledger accounts (with state) and system accounts (precompile-like)
- **Snark Accounts**: Actor-like accounts with inbox MMRs, proven state updates
- **Epochs & Checkpoints**: Time ranges of blocks with DA diffs posted to L1
- **DA Reconstruction**: State can be reconstructed from L1 DA payloads

#### EE Layer (Execution Environment)

The EE provides EVM execution, decoupled from OL. Currently implemented via Alpen Reth.

- **Alpen Reth**: Custom Reth node with rollup-specific precompiles
- **EE Chain**: Execution chain state management
- **OL Tracker**: Tracks finalized OL state from EE perspective
- **Package Chain**: Off-chain interface between OL and EE

## Workspace Crates

Every package carries the `alpen-` prefix, and its name is its path with `/`
turned into `-` (`crates/da/types` is `alpen-da-types`, `crates/reth/node` is
`alpen-reth-node`). A subfolder under `crates/` groups crates of one role;
everything else sits at the top level. The authoritative list is `members` in
the root `Cargo.toml`.

### Binary Crates (`bin/`)

| Path | Package | Binary | Description |
|------|---------|--------|-------------|
| `bin/alpen-client` | `alpen-client` | `alpen-client` | The EE node: Alpen Reth with OL tracking, the sequencer, the provers and the DA pipeline |
| `bin/dbconsole` | `alpen-dbconsole` | `dbconsole` | Operator console over the EE store: inspect, scan and stage edits through the production codecs |
| `bin/prover-perf` | `alpen-prover-perf` | `alpen-prover-perf` | Prover performance evaluation |
| `bin/openrpc-spec` | `alpen-openrpc-spec` | `openrpc-spec` | OpenRPC specification assembly for the Alpen RPC surface |

Only `alpen-client` is a default member. Check root `Cargo.toml` before assuming a crate is built by default.

## Library Crates

### Node (`crates/`)

The services that make up the EE node, each a workspace crate at the top level.

| Crate | Description |
|-------|-------------|
| `params` | Consolidated Alpen chain parameters, spec version schedule |
| `common` | Shared EE types and the trait families (DA, OL client, prover) |
| `exec-chain` | In-memory view of the canonical execution chain, orphan tracking |
| `ol-tracker` | Follows the paired OL node: epochs, checkpoints, finalization, inbox messages |
| `genesis` | Deterministic EE genesis state |
| `block-assembly` | EE block and package assembly |
| `sequencer` | Sequencer workers: block, chunk and batch builders, batch lifecycle, update submitter |
| `witness` | Block range witness extraction for EVM proof generation |
| `exex` | Reth execution extensions: per-block state-diff persistence and accessed-state capture |

### Storage (`crates/storage/`)

The MDBX engine is generic infrastructure; the traits, the store and the console core are the EE's.

| Crate | Description |
|-------|-------------|
| `storage/api` | Storage traits the node services read and write through, and `StorageError`; its `test-utils` feature adds the trait mocks, `InMemoryStorage`, the batch and chunk suites every store must pass, and exec block fixtures |
| `storage/mdbx` | Generic MDBX typed table store: environments, codecs, versioned values; knows nothing of the EE |
| `storage/store` | The EE store: node, prover, witness and DA-pipeline tables, the trait impls and store opening; its `schema` and `records` modules publish the on-disk model for tooling |
| `storage/console` | Operator console core: table registry, row reflection through the production codecs, staged writes; `bin/dbconsole` is its shell |

### Protocol Types and Runtimes (`crates/`)

The EE types shared with the specs and the proofs, and the runtimes the proofs wrap.

| Crate | Description |
|-------|-------------|
| `acct-types` | EE account state and update types (SSZ) |
| `acct-runtime` | EE account runtime: applies updates to account state |
| `chain-types` | EE chain types: blocks, chunks, inputs and outputs (SSZ) |
| `chunk-runtime` | Chunk proof runtime for generic execution environments |
| `evm-ee` | The EVM implementation of the `ExecutionEnvironment` trait |
| `primitives` | Unit constants and conversions, subject to EVM address mapping, and the bridge-out withdrawal format |

### Data Availability (`crates/da/`)

| Crate | Description |
|-------|-------------|
| `da/types` | Shared DA types and primitives |
| `da/provider` | Sequencer-side DA providers: blob aggregation, SPS-51 chunked envelopes |
| `da/runtime` | Proof-side DA reconstruction |

### RPC (`crates/rpc/`)

| Crate | Description |
|-------|-------------|
| `rpc/api` | Alpen EE RPC API traits |
| `rpc/types` | Alpen EE RPC wire types |
| `rpc/server` | Alpen EE RPC server implementation |

### Engine (`crates/engine/`)

| Crate | Description |
|-------|-------------|
| `engine/api` | Execution engine traits: block submission, forkchoice, payload building and its inputs |
| `engine/reth` | The reth-backed execution engine: payload building, block submission, forkchoice control and the startup chainstate sync |

### Reth Integration (`crates/reth/`)

Alpen's configuration of reth. These sit below `common` in the dependency graph.

| Crate | Description |
|-------|-------------|
| `reth/evm` | Custom EVM with the Alpen precompiles |
| `reth/bls-crypto` | The EIP-2537 precompiles on zkcrypto `bls12_381`, SP1-patched in the chunk guest; must match revm's default backend on every input |
| `reth/rpc` | Custom reth RPC endpoints |
| `reth/node` | Alpen Reth node implementation, gossip, and the built payload's stored encoding |
| `reth/statediff` | State diff generation |

### Proofs (`crates/proof/`, `provers/sp1/`)

| Crate | Description |
|-------|-------------|
| `proof/chunk` | Chunk proof implementation wrapping `chunk-runtime` with zkaleido proof IO |
| `proof/acct` | Account proof implementation wrapping `acct-runtime` with zkaleido proof IO |
| `provers/sp1` | SP1 guest builder: compiles the guests and exports their ELF paths |
| `provers/sp1/guest-alpen-chunk` | SP1 chunk proof guest |
| `provers/sp1/guest-alpen-acct` | SP1 account proof guest |

The SP1 guest packages are local manifests with their own lockfiles, used by the guest builder; they are not workspace members.

### Test Utilities (`crates/test-utils/`)

| Path | Description |
|-------|-------------|
| `test-utils/simple-ee` | A minimal `ExecutionEnvironment` for the runtime tests and Miri |
| `test-utils/evm-workload` | Realistic multi-block EVM workloads: the stored format, and a generator (`generator` feature) that builds them on a throwaway reth database |
| `test-utils/data/` | Fixtures (no crate): the RSP block witness the `evm-ee` codec and partial state tests read, and the workloads the `evm-ee` execution tests, the `proof/chunk` tests and `prover-perf` run on |

### Network Params

`params/<network>.json` holds the full `AlpenParams` of each network (`dev`, `staging`, `testnet`, `mainnet`). `alpen-client` builds every file in, so `--alpen-params` takes a network name as well as a path. It is also the file the SP1 guests bake in through `SP1_ALPEN_PARAMS_PATH`, so changing it changes that network's guest ELFs. Tests and CI use `dev.json`. The `genesis_inner_state_roots_are_stable` test in `alpen-genesis` parses every file and pins its genesis root.

### Key Dependencies

| Dependency | Purpose |
|------------|---------|
| Reth | Base Ethereum execution client |
| Alloy | Ethereum types and RPC |
| SP1 | Zero-knowledge proof system |
| Bitcoin | Bitcoin protocol implementation |
| SSZ | Serialization |

### Prerequisites

- **bitcoind**: Required for L1 integration and testing
- **uv**: For Python functional tests

## Development Commands

### Building

```bash
# Build workspace with release profile
just build

# Build specific binary
cargo build --bin alpen-client --release

# Build with specific features
FEATURES="feature1,feature2" just build
```

### Testing

```bash
# Run all unit tests
just test-unit

# Run integration tests
just test-int

# Run functional tests
just test-functional

# Or directly
cd functional-tests && ./run_tests.sh
```

### Code Quality

```bash
# Format code
just fmt-ws

# Run linting (use this after changes)
just lint-check-ws

# Or directly with clippy (If Nix is available)
nix develop -c cargo clippy --workspace --lib --bins --examples --tests --benches --all-features --all-targets --locked

# Fix linting issues
just lint-fix-ws

# Run all quality checks (format, lint, spell check)
just lint

# Pre-PR checks (includes tests, docs, linting)
just pr
```

## Engineering Best Practices

### Rust Guidelines

**"Parse, don't validate"**: Encode data invariants into types using Rust's type system. This reduces runtime errors and makes illegal states unrepresentable.

```rust
// Good: Type encodes invariant
struct SortedVec<T: Ord>(Vec<T>);

impl<T: Ord> SortedVec<T> {
    pub fn new(mut v: Vec<T>) -> Self {
        v.sort();
        Self(v)
    }
}

// Bad: Runtime checks everywhere
fn process(v: &[u32]) {
    assert!(v.is_sorted()); // Must remember to check
}
```

**Avoid heap allocation** in pure library crates. Prefer stack allocation and avoid unnecessary `Arc`ing.

**Avoid absolute paths**. There's even a clippy lint for that that will error in CI `clippy::absolute_paths`.

**Naming conventions**:
- Directories: `kebab-case`
- Files: `snake_case`
- Serde fields: `snake_case`
- Variables: verbose, descriptive names

**Documentation**:
- Use active voice, third-person indicative mood
- Brief first paragraph (single sentence summary)
- Additional paragraphs for details
- Use doclinks: `[`SomeType`]` instead of `` `SomeType` ``

**Import symbols** with `use` statements at the top of the file instead of inline qualified paths.

### Error Handling

| Context | Approach |
|---------|----------|
| Internal sanity checks | `unwrap()` / `expect("reason")` |
| Library errors | `enum Error` / `struct Error` with `thiserror` |
| Application errors | `anyhow` for context propagation |

```rust
// Library error
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("invalid header: {0}")]
    InvalidHeader(String),
    #[error("missing field: {field}")]
    MissingField { field: &'static str },
}

// Application error
fn main() -> anyhow::Result<()> {
    let config = load_config()
        .context("failed to load configuration")?;
    Ok(())
}
```

### Logging (Observability)

Use structured logging with `tracing`. Always include relevant context as fields.

**Log Levels**:
| Level | Usage |
|-------|-------|
| `error!` | Unrecoverable errors, requires immediate attention |
| `warn!` | Recoverable issues, potential problems |
| `info!` | Significant events (startup, connections, milestones) |
| `debug!` | Detailed information for debugging |
| `trace!` | Very verbose, step-by-step execution |

**Structured Fields**:
```rust
// Good: Structured fields for querying
info!(%block_id, height, "processing block");

// Bad: String interpolation
info!("processing block {block_id} at height {height}");
```

Prefer shorthand field syntax when the field name already matches the variable:

```rust
// Good: shorthand keeps tracing calls compact
info!(?batch_id, %foo, "processing batch");

// Avoid: repeated field names add noise
info!(batch_id = ?batch_id, foo = %foo, "processing batch");
```

Avoid adding ad hoc `component` fields to logs when the module path or surrounding spans already provide enough context.

**Spans**: Any function with significant work should create a span when it improves correlation. Prefer the span name and module path for context, and only add a `component` field when it adds signal beyond the existing metadata:
```rust
#[tracing::instrument(fields(component = "asm_stf"))]
fn process_block(block: &Block) -> Result<()> {
    // ...
}
```

**Metrics Instruments**:
- `Counter`: Monotonically increasing (requests, errors)
- `UpDownCounter`: Can increase or decrease (active connections)
- `Gauge`: Point-in-time value (temperature, queue size)
- `Histogram`: Distribution of values (latency, sizes)

### Serialization Guidelines

| Context | Format | Crate |
|---------|--------|-------|
| Protocol data structures | SSZ | `ssz_rs`, custom `.ssz` files |
| On-chain envelope payloads | `strata-codec` | `strata-codec` |
| Private proof interfaces | `rkyv` | `rkyv` (zero-copy) |
| Human-readable/config | JSON/TOML | `serde` |

**SSZ** is used for consensus data structures due to:
- Deterministic encoding
- Tree hashing support
- Forward compatibility with `StableContainer`

**`strata-codec`** is a lightweight, compact format for on-chain data where space is critical.

**`rkyv`** provides zero-copy deserialization for proof guest programs where performance matters.

## Git Best Practices

### Commit Message Standards

Follow [Conventional Commits](https://www.conventionalcommits.org/):

```
<type>(<scope>): <subject>

<body>

<footer>
```

**Type Prefixes**:
| Type | Description |
|------|-------------|
| `feat` | New feature (MINOR version) |
| `fix` | Bug fix (PATCH version) |
| `docs` | Documentation only |
| `style` | Formatting, no code change |
| `refactor` | Code restructuring |
| `perf` | Performance improvement |
| `test` | Adding/fixing tests |
| `chore` | Maintenance tasks |

**Breaking Changes**: Use `!` after type/scope.

```
feat(api)!: change response format
```

### Atomic Commits

Each commit should be:
- **Single purpose**: One logical change
- **Self-contained**: Compiles and passes tests
- **Complete**: Doesn't leave work half-done
- **Minimal**: No unrelated changes

### Linear History

Maintain a clean, linear git history:
- Use `git rebase` instead of `git merge`
- Use interactive rebase (`git rebase -i`) to clean up before sharing
- Safe force push: `git push --force-with-lease`

### Workflow

```bash
# Feature development
git checkout -b feat/my-feature
# ... make changes ...
git add -p                          # Stage selectively
git commit -m "feat(scope): description"
git rebase -i main                  # Clean up commits
git push --force-with-lease

# Amending recent commit
git add .
git commit --amend --no-edit

# Recovery
git reflog                          # Find lost commits
git reset --hard HEAD@{n}           # Restore state
```

## Testing Strategy

### Unit Tests

```bash
just test-unit
# Or directly
cargo nextest run
```

Best practices:
- Test public API behavior, not implementation details
- Use descriptive test names: `test_deposit_with_invalid_amount_fails`
- Prefer `assert_eq!` over `assert!` for better error messages

### Functional Tests

Located in `functional-tests/`. Uses `uv` for dependency management.

```bash
cd functional-tests
./run_tests.sh

# Or with uv
uv run python entry.py
```

**Structure**:
- `common/` - Base test classes, services, utilities
- `envconfigs/` - Environment configurations
- `factories/` - Service factories (Bitcoin, Strata)
- `tests/` - Test files

If the functional tests fail, you can find the logs in the `_dd` directory inside the functional tests directory.
The datadir will be the outputted by the test framework and will be named after the test run.

## Configuration

### Key Dependencies

| Dependency | Purpose |
|------------|---------|
| Reth | Base Ethereum execution client |
| Alloy | Ethereum types and RPC |
| SP1 | Zero-knowledge proof system |
| Bitcoin | Bitcoin protocol implementation |
| SSZ | Serialization |

### Prerequisites

- **bitcoind**: Required for L1 integration and testing
- **uv**: For Python functional tests

## Specifications Reference

Key SPS (Strata Protocol Specification) documents:

| Spec | Name | Description |
|------|------|-------------|
| SPS-50 | L1 Transaction Header | OP_RETURN format for protocol transactions |
| SPS-51 | Generic Envelope format | Bitcoin envelope format for protocol transactions |
| SPS-60 | Moho Proof Mechanism | Upgradeable proof wrapper for ASM |
| SPS-61 | ASM Core Types | ASM state structure and lifecycle |
| SPS-62 | OL Checkpoint Structure | Checkpoint format and verification |
| SPS-63 | OL Checkpointing Subprotocol | Checkpoint processing in ASM |
| SPS-64 | Bridge Subprotocol | Deposit, withdrawal, operator management |
| SPS-ol-stf | Orchestration Layer STF | OL state transition function |
| SPS-acct-sys | Account System | Ledger and system accounts |
| SPS-snark-acct | Snark Accounts | Actor-like accounts with proven updates |
| SPS-ol-chain-structures | Chain Structures | OL block and transaction types |
| SPS-ol-da-primitives | Data Availability Primitives | OL data availability primitives |
| SPS-ol-da-structure | Data Availability Structure | OL data availability structure |

Full specification index available in the team Notion workspace.
If you have the Notion MCP/connector enabled, access it by searching the team workspace for the SPS number or the "Strata Protocol Specification" index.

## Security Review Guidance

Before reporting a security finding, read `docs/security/trust-model.md` and apply its
classification rules. Do not report issues where the attacker sits inside a trust boundary.
Summary (the document is authoritative):

- Trusted: the node's own databases, config, key files, bitcoind RPC, and the paired OL client
  (`ol.client_url`, `ol_submit_url`). Malformed data from these sources is a correctness bug,
  usually protocol drift, and belongs in a bug report, not a security finding.
- Untrusted: L1 block contents and DA payloads, public JSON-RPC callers, P2P peers, user
  transactions, and any sequencer RPC method reachable from outside the operator.
- Sequencer-signed gossip is trusted for ordering and liveness only; full nodes re-execute
  every block, so a signed block that fails execution has to be rejected.
- Fund safety and proof soundness override the above. Any path that mints native coin without
  an OL deposit, credits a deposit twice or drops one, emits a withdrawal intent without an
  equal burn, or lets the proof runtime accept an invalid transition has Severe impact regardless
  of input source, and is Critical when an ordinary user or an L1 payload can trigger it.
- Secrets (private keys, RPC tokens, bitcoind credentials) are in scope everywhere.
- Do not re-report items listed under "Known accepted risks" in the trust model.

## Skills

Procedures for recurring jobs live in `.claude/skills/<name>/SKILL.md` (Agent Skills
format; `.agents/skills/` links to the same folders for agents that look there). When a
request matches one, read its `SKILL.md` first and follow it; it loads its own
`references/` and `scripts/` as needed.

| Skill | Use for |
|-------|---------|
| `ee-release-rollout` | Cutting an alpen-ee release and rolling the EE out to a network: change review, release, from-genesis canary, fullnodes, sequencer, key rotation. Also for resuming a rollout. The rollout itself happens in `alpenlabs/deployments`; the skill says what it needs from there. |

## Important Notes

- **Security**: Never commit secrets or keys to the repository
- **Performance**: Proof generation is computationally intensive
- **Dependencies**: Keep Alloy/Revm versions aligned with Reth
- **Just**: Prefer `just` recipes over direct `cargo` commands
- **Linting and Formatting**: Use `just lint-check-ws` and `just fmt-ws` to lint and format code after making changes
