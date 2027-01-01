# Alpen EE Client

This document provides a high-level overview of the Alpen Execution Environment (EE) client, a Reth-based node that serves as either a sequencer or fullnode for an EVM-based execution layer on the Strata Orchestration Layer (OL).

It describes the structure of the node, the flow of blocks from production through settlement on Bitcoin, and the key concepts involved. It intentionally stays high-level; consult the linked source for implementation detail.

## Table of Contents

- [Overview](#overview)
- [System Context](#system-context)
- [Key Concepts](#key-concepts)
- [Node Architecture](#node-architecture)
- [Components](#components)
  - [OL Tracker](#ol-tracker)
  - [OL Chain Tracker (Sequencer)](#ol-chain-tracker-sequencer)
  - [Engine Control](#engine-control)
  - [Block Builder (Sequencer)](#block-builder-sequencer)
  - [Exec Chain (Sequencer)](#exec-chain-sequencer)
  - [Batch Builder (Sequencer)](#batch-builder-sequencer)
  - [Chunk Builder (Sequencer)](#chunk-builder-sequencer)
  - [Batch Lifecycle (Sequencer)](#batch-lifecycle-sequencer)
  - [Prover (Sequencer)](#prover-sequencer)
  - [DA Pipeline (Sequencer)](#da-pipeline-sequencer)
  - [Update Submitter (Sequencer)](#update-submitter-sequencer)
  - [Witness Pruner (Sequencer)](#witness-pruner-sequencer)
  - [Gossip Protocol](#gossip-protocol)
- [Data Flows](#data-flows)
  - [Block Sync (Fullnode)](#block-sync-fullnode)
  - [Block Production (Sequencer)](#block-production-sequencer)
  - [Batch Settlement (Sequencer)](#batch-settlement-sequencer)
  - [Deposit Processing](#deposit-processing)
  - [Withdrawal Processing](#withdrawal-processing)
- [Key Abstractions](#key-abstractions)
- [Persistence](#persistence)
- [Configuration](#configuration)
- [RPC & Observability](#rpc--observability)
- [Glossary](#glossary)
- [What's Not Yet Implemented](#whats-not-yet-implemented)

---

## Overview

The Alpen EE client wraps [Reth](https://github.com/paradigmxyz/reth) (a Rust Ethereum execution client) and extends it to operate as part of a larger system anchored to Bitcoin via the Strata OL.

The client operates in two modes:

| Mode | Purpose |
|------|---------|
| **Sequencer** | Produces EE blocks, processes deposits, gossips blocks to peers, groups blocks into batches, posts data availability (DA) to Bitcoin, generates SNARK proofs, and submits proven updates to OL |
| **Fullnode** | Follows the OL and sequencer, validates blocks, serves RPC queries |

Key characteristics:
- EVM-compatible execution environment
- Consensus derived from OL (which itself derives finality from Bitcoin)
- Deposits flow from L1 (Bitcoin) through OL into the EE
- Withdrawals flow from EE through OL back to L1
- The sequencer runs a full settlement pipeline: block → batch → DA on Bitcoin → SNARK proof → OL update

The `sequencer` and `sp1` cargo features are enabled by default. `sequencer` compiles in the block production and settlement pipeline; `sp1` compiles in remote SP1 proving. A fullnode can be built without either.

---

## System Context

EEs exists within a layered architecture anchored to Bitcoin:

```
┌─────────────────────────────────────────────────────────────────────┐
│                         Bitcoin (L1)                                │
│   - Source of truth for finality                                    │
│   - Data Availability (DA) for OL and EE state                      │
│   - Deposit/withdrawal settlement                                   │
└───────────────────────────────┬─────────────────────────────────────┘
                                │
                    ┌───────────▼───────────┐
                    │  Orchestration Layer  │
                    │        (OL)           │
                    │                       │
                    │  - Thin Bitcoin L2    │
                    │  - Accepts EE updates │
                    │  - Validates SNARKs   │
                    │  - Routes messages    │
                    └───────────┬───────────┘
                                │
              ┌─────────────────┼─────────────────┐
              │                 │                 │
              ▼                 ▼                 ▼
        ┌──────────┐      ┌──────────┐      ┌──────────┐
        │   EE 1   │      │   EE 2   │      │   EE N   │
        │ (Alpen)  │      │          │      │          │
        └──────────┘      └──────────┘      └──────────┘
```

Each EE corresponds to a **snark account** on OL. Updates from an EE to OL must include SNARK proofs validated against the account's verification key (VK) stored in OL state.

### Trust Model

The EE and OL each have their own chains and client binaries:

| Layer | Chain | Client Binary |
|-------|-------|---------------|
| **OL** | OL blocks grouped into epochs | [`bin/strata`](../strata) |
| **EE** | EVM blocks | `bin/alpen-client` |

An entity running an EE node must also run a paired OL node.

```
┌──────────────────┐    trusts    ┌──────────────────┐    derives from    ┌─────────┐
│    EE Client     │ ──────────►  │    OL Client     │  ───────────────►  │ Bitcoin │
│  (alpen-client)  │              │    (strata)      │                    └─────────┘
└──────────────────┘              └──────────────────┘
         │                                 │
         └─────── run by same entity ──────┘
```

The EE client trusts its paired OL client for:
- Chain status (latest, confirmed, finalized blocks)
- Inbox messages (deposits from L1, etc)
- Finality determinations

A sequencer additionally connects to a **Bitcoin node** (for posting DA) and, in production, to the **SP1 prover network** (for generating proofs).

---

## Key Concepts

### Block / Chunk / Batch hierarchy

The sequencer aggregates its output at three granularities:

```
exec blocks    ⊂   chunk     ⊂     batch
 (one per         (proving        (DA + OL
 block time)      sub-unit)       submission unit)
```

- **Exec block** — the base unit, one EVM block produced every block time.
- **Chunk** — a contiguous run of exec blocks proven together. Chunks are purely a proving optimization and never cross a batch boundary.
- **Batch** — a contiguous run of exec blocks that is the unit of DA posting, proving, and OL submission. Each sealed batch becomes exactly one `SnarkAccountUpdate` on OL. Batch index `0` is the genesis batch and is never submitted.

Blocks are grouped into chunks and batches by configurable **sealing policies** (by block count, by cumulative gas, or either-or).

### Batch lifecycle

Once sealed, a batch advances through a state machine on its way to OL:

```
Sealed ──► DaPending ──► DaComplete ──► ProofPending ──► ProofReady ──► (submitted to OL)
           post DA to    DA confirmed    request proof    proof ready
           Bitcoin       on L1                            + DA refs
```

DA and proof stages are retried on failure and are not fatal.

### Finality tiers

An EE block moves through three tiers, mirroring OL:

- **Preconf** — produced (or gossiped) but not yet on OL. Reth's `head`.
- **Confirmed** — included in an OL block but not yet buried on L1. Reth's `safe`.
- **Finalized** — buried to sufficient L1 depth (as determined by OL). Reth's `finalized`.

---

## Node Architecture

### High-Level Component Diagram

```mermaid
graph TB
    subgraph External
        OL[OL Node]
        Peers[P2P Peers]
        BTC[Bitcoin Node]
        SP1[SP1 Prover Network]
    end

    subgraph "Alpen EE Client"
        subgraph "Consensus & Sync"
            OLT[OL Tracker]
            EC[Engine Control]
            Gossip[Gossip Protocol]
        end

        subgraph "Sequencing Pipeline (Sequencer Only)"
            OCT[OL Chain Tracker]
            BB[Block Builder]
            ExC[Exec Chain]
            BatB[Batch Builder]
            ChB[Chunk Builder]
            BL[Batch Lifecycle]
            PV[Prover]
            US[Update Submitter]
            DA[DA Pipeline]
        end

        subgraph Reth
            Engine[Engine API]
            EVM[EVM Execution]
            RethP2P[Block Sync]
        end

        Storage[(MDBX)]
    end

    OL -->|chain status, epochs| OLT
    OL -->|inbox messages| OCT
    OLT -->|consensus heads| EC
    OLT -->|ol status| OCT

    OCT -->|inbox messages| BB
    BB -->|new blocks| ExC
    ExC -->|preconf head| EC
    EC -->|fork choice| Engine
    Engine --> EVM

    ExC -->|preconf head| BatB
    BatB -->|batch events| ChB
    BatB -->|sealed batch| BL
    ChB --> PV
    BL -->|request proof/DA| PV
    BL --> DA
    DA -->|blob| BTC
    PV -->|proof requests| SP1
    BL -->|proof ready| US
    US -->|snark account update| OL

    Gossip <-->|block headers| Peers
    Gossip -->|preconf head| EC
    RethP2P <-->|blocks| Peers
```

### Services

Long-running components run as tasks on Reth's task executor. Some are structured with the [`strata_service`](../../crates) `AsyncService` framework via a thin [`ServiceExecutor`](src/service_executor.rs) adapter (currently the OL tracker, exec chain, and chunk builder); the rest are plain critical tasks. All of them are wired together in [main.rs](src/main.rs).

Every component the chain depends on runs as a Reth *critical* task. This is deliberate: those components are required for correct operation, so if any one hits a fatal error the whole node shuts down rather than continue in a degraded state with a critical component missing. Housekeeping that the chain does not depend on, such as the witness pruner, runs as a plain task.

### Communication Pattern

Components broadcast state to one another primarily via `tokio` channels:

```
OL Tracker ──┬── consensus (heads) ──► Engine Control, Exec Chain, RPC
             └── ol status ──────────► OL Chain Tracker, Update Submitter

Exec Chain ───── preconf head ────────► Engine Control, Batch Builder
Gossip ───────── preconf head ────────► Engine Control

Batch Builder ── batch events (mpsc) ─► Chunk Builder
Batch Builder ── latest sealed batch ─► Batch Lifecycle
Batch Lifecycle ─ latest proof-ready ─► Update Submitter
```

---

## Components

Components marked **(Sequencer)** run only when the node's `--alpen-config` sets `mode = "sequencer"`.

### OL Tracker

**Purpose**: Polls the OL chain and maintains the EE's view of consensus state.

**Location**: [crates/ol/tracker/src/epoch/](../../crates/ol/tracker/src/epoch/), started from [src/node.rs](src/node.rs)

**Responsibilities**:
- Poll the OL node for chain status at a regular interval
- Track confirmed and finalized EE account state per epoch
- Detect and handle chain reorganizations
- Broadcast consensus updates to downstream components

**Outputs**:
- `ConsensusHeads` — confirmed and finalized EE block hashes
- `OLFinalizedStatus` — finalized OL block and its corresponding EE block

```mermaid
sequenceDiagram
    participant OL as OL Node
    participant OLT as OL Tracker
    participant EC as Engine Control

    loop Every poll interval
        OLT->>OL: chain_status()
        OL-->>OLT: OLChainStatus

        alt New epochs available
            OLT->>OL: account_epoch_summary(epoch)
            OL-->>OLT: summary
            OLT->>OLT: Update state
            OLT->>EC: broadcast ConsensusHeads
        else Chain reorg detected
            OLT->>OLT: Resolve fork
            OLT->>EC: broadcast ConsensusHeads
        end
    end
```

---

### OL Chain Tracker (Sequencer)

**Purpose**: Tracks finalized OL blocks and caches their inbox messages so the block builder can include them during block assembly.

**Location**: [crates/ol/tracker/src/inbox/](../../crates/ol/tracker/src/inbox/)

**Responsibilities**:
- React to finalized-OL updates from the OL Tracker
- Fetch and cache inbox messages (deposits from L1) for finalized OL blocks
- Serve inbox message queries to the block builder
- Prune messages already reflected in the finalized EE tip

Only messages from **finalized** OL blocks are exposed, avoiding reorg hazards.

> [!WARNING]
> A deep OL reorg that removes a locally-finalized OL block cannot be resolved automatically. It is treated as fatal and requires manual intervention.

---

### Engine Control

**Purpose**: Bridges OL consensus state to Reth's Engine API, managing fork choice updates.

**Location**: [crates/engine/reth/src/control.rs](../../crates/engine/reth/src/control.rs)

**Inputs**:
- consensus heads — from OL Tracker (confirmed/finalized)
- preconf head — from Exec Chain or Gossip (latest)

**Fork Choice Mapping**:
```
EE Finality Tier      →    EVM ForkchoiceState
─────────────────────────────────────────────
preconf head          →    head_block_hash
confirmed block       →    safe_block_hash
finalized block       →    finalized_block_hash
```

---

### Block Builder (Sequencer)

**Purpose**: Assembles new EE blocks by combining pending transactions with OL inbox messages.

**Location**: [crates/sequencer/src/block_builder/](../../crates/sequencer/src/block_builder/)

**Responsibilities**:
- Produce a block every block time (default 5,000ms; override via `sequencer.blocktime_ms` in `--alpen-config`)
- Fetch finalized inbox messages (deposits) from the OL Chain Tracker
- Build execution payloads via Reth's payload builder
- Extract withdrawal intents from execution results
- Persist the resulting `ExecBlockRecord` and notify the Exec Chain

Fork choice / canonicalization is owned by Engine Control, not the block builder.

**Configuration** (`BlockBuilderConfig`):
- `blocktime_ms` — target block interval (default 5,000)
- `max_deposits_per_block` — deposit throughput limit (default 16)

---

### Exec Chain (Sequencer)

**Purpose**: Maintains an in-memory view of the canonical execution chain, tracking both finalized and unfinalized blocks.

**Location**: [crates/exec-chain/src/](../../crates/exec-chain/src/), started via [src/services/exec_chain.rs](src/services/exec_chain.rs)

**Block Lifecycle**: A new sequencer block is initially **unfinalized**. The Exec Chain tracks unfinalized blocks and determines which chain is canonical. Blocks become **finalized** only when confirmed by the OL (via OL Tracker updates), so the sequencer's latest blocks are always unfinalized until OL confirmation.

**Responsibilities**:
- Track unfinalized chains extending from the finalized tip
- Determine the canonical chain tip among unfinalized blocks
- Manage orphan blocks awaiting parents
- Broadcast the preconf head to Engine Control and the Batch Builder

---

### Batch Builder (Sequencer)

**Purpose**: Groups canonical exec blocks into sealed **batches**, the unit of DA and OL submission.

**Location**: [crates/sequencer/src/batch_builder/](../../crates/sequencer/src/batch_builder/)

**Responsibilities**:
- Watch the canonical preconf head and walk newly-canonical blocks
- Accumulate blocks into the current batch per the sealing policy (e.g. fixed block count)
- Seal and persist batches, and publish the latest sealed `BatchId`
- Emit batch events (block processed / reorg) to the Chunk Builder
- Handle reorgs by reverting unfinalized batches back to the last canonical batch

> [!WARNING]
> Only batches above the finalized height can be reverted. A reorg below the finalized height cannot be undone automatically; it is treated as fatal and requires manual intervention.

---

### Chunk Builder (Sequencer)

**Purpose**: Subdivides each batch into **chunks**, smaller provable sub-units.

**Location**: [crates/sequencer/src/chunk_builder/](../../crates/sequencer/src/chunk_builder/)

**Responsibilities**:
- Consume batch events from the Batch Builder (so it can never run ahead of it)
- Accumulate blocks into chunks per the chunk sealing policy (block count and/or gas)
- Force-seal the open chunk at each batch boundary and link chunks to their batch
- Run crash-recovery on startup (clean up orphaned chunks, repair batch linkage)

---

### Batch Lifecycle (Sequencer)

**Purpose**: Drives each sealed batch through DA and proving until it is ready for OL submission.

**Location**: [crates/sequencer/src/batch_lifecycle/](../../crates/sequencer/src/batch_lifecycle/)

**Responsibilities**:
- Advance batches through `Sealed → DaPending → DaComplete → ProofPending → ProofReady`
- Call the DA provider to post the batch blob and check its L1 status
- Call the prover to request a proof and check its status
- Persist each status transition and publish the latest `ProofReady` batch

DA and proof failures are non-fatal; the task retries on each poll.

---

### Prover (Sequencer)

**Purpose**: Generates the SNARK proofs that accompany EE updates to OL.

**Location**: [src/prover/](src/prover/), built on the `paas` (Prover-as-a-Service) framework.

**Structure**: Two proof kinds, chained:
- **Chunk proof** — proves a chunk's block execution; receipts are written to a shared store.
- **Account (batch) proof** — consumes the batch's chunk receipts plus the prior batch's end state and a DA witness, producing the outer proof submitted to OL.

**Backends**, selected by `sequencer.prover.backend`:
- **`sp1`** — production (`sp1` feature); each program's paths are compiled guest ELFs; deadline via `deadline_secs`
- **`native`** — skips real Groth16 proving, signing proofs with a Schnorr key instead. Each program's paths are hex-encoded key files. The acct key must match whatever the OL genesis `update_vk` expects, or the account prover predicate validation at startup fails — see `crates/proof/acct`'s `test_signing_key`

**Programs**: each `[[sequencer.prover.programs]]` entry is one resident program: the `spec_version` it proves, and its `chunk_path` / `acct_path` pair. Several entries may name the same version, since a guest fix that keeps the rules gets a new key, not a new version. Every entry is built and validated at startup, and each batch's proof request goes to the entry whose acct key the OL will check that batch's update against: the OL's current `update_vk`, changed by each rotation consumed in a batch the OL has not accepted yet. Configuring both sides of an `update_vk` rotation ahead of time therefore lets the sequencer keep proving across it without a restart. Startup fails unless at least one entry matches the OL's live `update_vk`, or when two entries derive the same key.

Each prover task row records the key of the program that proves it. Rows written before that are legacy rows. At startup, a version's only program adopts them by writing its key on them. A version with two programs can't tell whose they are, so startup also fails while a legacy row is unfinished and its version has two programs. Run with one program for that version until those tasks finish.

**Rotations**: a consumed rotation activates the spec version of the entry whose acct key it names. A rotation to a key that no entry has stops block building before the consuming block is built, until that program is configured and the sequencer restarts.

**Input layouts**: a guest reads its private inputs in the layout of the release it was built from, so the prover builds each version's inputs in the layout of the guest released for that version. `v1` inputs take the `v0.4.0` layout, so under `sp1` the `v1` entry must be the `v0.4.0` release guests. `v2` and `v3` inputs take the layout of this source, which the `v0.5.2` release `v2` guests read too. The `native` backend runs this source's checks for every version, but reads each version's layout, so both backends get the same inputs.

Proofs and prover tasks live in a dedicated MDBX instance, separate from OL storage.

---

### DA Pipeline (Sequencer)

**Purpose**: Posts each batch's state diff to Bitcoin so EE state is reconstructible from L1.

**Location**: [crates/da/](../../crates/da/) (types, provider, runtime), wired in [main.rs](src/main.rs).

**Flow**:
1. A Reth exex captures per-block state diffs as blocks commit.
2. `StateDiffBlobProvider` aggregates a batch's diffs into a `DaBlob` (with cross-batch bytecode dedup and a header summary for reconstruction).
3. The blob is encoded and split into chunks (each ≤ ~395 KB).
4. `ChunkedEnvelopeDaProvider` posts the chunks as a Bitcoin commit + reveal **chunked envelope** (SPS-51), tagged with the EE DA magic bytes (SPS-50 style).
5. The btcio broadcaster publishes and confirms the transactions; only reorg-safe finality yields a `Ready` DA status with L1 references.

---

### Update Submitter (Sequencer)

**Purpose**: Submits proven batches to OL as snark account updates.

**Location**: [crates/sequencer/src/update_submitter/](../../crates/sequencer/src/update_submitter/)

**Responsibilities**:
- Watch for `ProofReady` batches
- Submit them in strict `seq_no` order (starting at the OL account's current `seq_no + 1`)
- Build each `SnarkAccountUpdate` (proof bytes, DA references, inbox messages, output messages/transfers, new tip commitment) to be byte-identical to what the prover committed
- Rely on OL to dedupe transactions already in its mempool

---

### Witness Pruner (Sequencer)

**Purpose**: Deletes the per-block proof witnesses and accessed-state records of finalized blocks, which are proving inputs nothing reads once the block's update is accepted by OL.

**Location**: [src/sequencer/witness_pruner.rs](src/sequencer/witness_pruner.rs)

**Responsibilities**:
- Every `interval_secs`, read the finalized height and delete the rows of every height below `finalized - keep_blocks`, in transactions of `heights_per_txn` heights, at most `max_txns_per_tick` per pass
- Find where pruning left off by binary search over the finalized chain on start, so no marker is persisted
- Leave block records, payloads, state diffs and bytecodes alone: only `BlockWitnessSchema` and `BlockAccessedStateSchema` rows go

MDBX reuses freed pages but never shrinks the file, so the store stops growing from this source rather than getting smaller. Full nodes build no witnesses and run no pruner. The pruner runs iff `[sequencer.pruning.witness]` is configured, which it is by default; see [Configuration](#configuration) for how to turn it off.

---

### Gossip Protocol

**Purpose**: Custom RLPx subprotocol for propagating block headers from sequencer to fullnodes.

**Location**: [crates/reth/node/src/gossip/](../../crates/reth/node/src/gossip/), driven by [src/gossip.rs](src/gossip.rs)

**Details**:
- Protocol name `alpen_gossip` (version 1)
- Messages signed with a Schnorr signature over the EIP-191 hash of the header package
- All nodes verify signatures against the known sequencer pubkey
- On receiving a valid header, a fullnode updates its preconf head and triggers a Reth P2P block request

```mermaid
sequenceDiagram
    participant Seq as Sequencer
    participant FN as Fullnode

    Note over Seq: New block produced
    Note over Seq: sign(header, seq_no)
    Seq->>FN: AlpenGossipPackage
    Note over FN: Verify signature
    Note over FN: Update preconf head
    Note over FN: Trigger block sync
    FN->>Seq: Reth P2P block request
```

---

## Data Flows

### Block Sync (Fullnode)

Fullnodes do not learn about every block individually. They only receive **specific block hashes for the latest tip** at each finality tier, and delegate the actual block-data download to Reth's P2P network.

Two sources provide these tip hashes:

1. **Preconf (latest)** — the sequencer gossips the hash of each newly produced block, i.e. the current chain tip.
2. **Confirmed / Finalized** — the OL Tracker supplies the EE block hash at each OL epoch boundary; these are the block hash of the last Alpen EE block included in each OL epoch.

The fullnode feeds these tip hashes to Reth as the fork-choice head/safe/finalized (see [Engine Control](#engine-control)), and Reth downloads all the intervening block data from its P2P peers. The client never requests individual blocks itself.

```mermaid
sequenceDiagram
    participant Seq as Sequencer
    participant FN as Fullnode
    participant OL as OL Node

    Note over Seq: Produces block N
    Seq->>FN: Gossip: block N header (signed)
    FN->>FN: Verify signature
    FN->>FN: Update preconf head
    FN->>Seq: Reth P2P: request block N
    Seq-->>FN: Block N data
    FN->>FN: Execute & validate

    Note over OL: Block N confirmed on OL
    OL->>FN: OL Tracker: consensus update
    FN->>FN: Mark block N as safe
```

**Important**: The EE client does not discover or download blocks on its own. Reth's P2P fetches all block data (triggered by the tip hashes above), while OL provides consensus and finality.

---

### Block Production (Sequencer)

```mermaid
sequenceDiagram
    participant BB as Block Builder
    participant OCT as OL Chain Tracker
    participant PB as Payload Builder
    participant EC as Exec Chain
    participant G as Gossip

    BB->>OCT: Get finalized inbox messages
    OCT-->>BB: deposits
    BB->>PB: build execution payload
    PB->>PB: Execute transactions
    PB->>PB: Apply deposits (as mints)
    PB->>PB: Extract withdrawal intents
    PB-->>BB: Payload + withdrawals
    BB->>BB: Store ExecBlockRecord
    BB->>EC: new_block(hash)
    EC->>EC: Update chain state
    EC->>G: Broadcast header
```

---

### Batch Settlement (Sequencer)

Once blocks are produced, the settlement pipeline carries them to OL:

```mermaid
sequenceDiagram
    participant ExC as Exec Chain
    participant BatB as Batch Builder
    participant BL as Batch Lifecycle
    participant DA as DA Pipeline
    participant PV as Prover
    participant US as Update Submitter
    participant OL as OL Node
    participant BTC as Bitcoin

    ExC->>BatB: preconf head advances
    BatB->>BatB: Accumulate & seal batch
    BatB->>BL: sealed batch
    BL->>DA: post batch blob
    DA->>BTC: commit + reveal (chunked envelope)
    BTC-->>DA: finalized
    BL->>PV: request proof (chunks → account)
    PV-->>BL: proof ready
    BL->>US: batch ProofReady
    US->>OL: SnarkAccountUpdate
```

---

### Deposit Processing

Deposits flow from Bitcoin L1 through OL into the EE:

```mermaid
sequenceDiagram
    participant L1 as L1 (Bitcoin)
    participant OL as OL
    participant EE as EE Client
    participant EVM as EVM State

    L1->>OL: deposit tx
    Note over OL: finalized
    OL->>EE: inbox message (deposit)
    EE->>EVM: mint to address
```

**Key Points**:
- Only messages from finalized OL blocks are processed (to avoid reorg issues)
- Deposits are rate-limited per block (`max_deposits_per_block`)
- Deposits are applied by reusing the EVM's withdrawal (EIP-4895) mechanism to mint into EVM state
- The deposit's destination subject ID (32 bytes) maps to a 20-byte EVM address by taking its last 20 bytes ([`subject_to_address_unchecked`](../../crates/primitives/src/subject.rs))
- Bitcoin amounts (sats) are converted to gwei for the EVM ([`sats_to_gwei`](../../crates/primitives/src/units.rs))

---

### Withdrawal Processing

Withdrawals flow from EE through OL back to Bitcoin:

```mermaid
sequenceDiagram
    participant EVM as EVM State
    participant EE as EE Client
    participant OL as OL
    participant L1 as L1 (Bitcoin)

    EVM->>EE: withdrawal intent
    Note over EE: aggregate into batch update outputs
    EE->>OL: SnarkAccountUpdate (outputs)
    OL->>L1: bridge settlement
```

- A user initiates a withdrawal by calling the special [bridge-out precompile](../../crates/reth/evm/src/precompiles/bridge.rs) address with the amount to withdraw
- The precompile converts the amount from wei to satoshis ([`wei_to_sats`](../../crates/primitives/src/units.rs)) and validates it — the amount must be a positive exact multiple of the bridge denomination and within the withdrawal cap — then emits a **withdrawal intent**
- Withdrawal intents are extracted during block execution and aggregated into the batch's `SnarkAccountUpdate` outputs
- The Update Submitter submits the update to OL, which routes the withdrawal to the bridge for L1 settlement

---

## Key Abstractions

Unless noted otherwise, the traits and types below are re-exported flat from the `alpen_common` crate.

### OL Client Traits

| Trait | Purpose |
|-------|---------|
| `OLEpochClient` | Read OL chain state at epoch granularity, which every node needs |
| `OLBlockClient` | Read OL chain state at block granularity: inbox messages and the account's tip state, for the sequencer |
| `OLSubmitClient` | Submit account updates through the authenticated OL endpoint |

These traits, `OLChainStatus` and the data types they return live in `alpen_ol_api`. Location: [crates/ol/api/src/](../../crates/ol/api/src/)

### Core Traits

| Trait | Purpose |
|-------|---------|
| `Storage` | EE account state persistence |
| `ExecBlockStorage` | Execution block persistence |
| `BatchStorage` | Batch persistence and lifecycle status |
| `ChunkStorage` | Chunk persistence and batch–chunk association |
| `ExecutionEngine` / `PayloadBuilderEngine` | Abstract EVM interaction and payload construction |
| `BatchProver` | Proof request/status interface for batch assembly |
| `BatchDaProvider` | DA posting/status interface, decoupled from the DA implementation |
| `HeaderSummaryProvider` | Supplies header metadata for DA blob construction |

Location: [crates/common/src/traits/](../../crates/common/src/traits/)

### Core Types

| Type | Purpose |
|------|---------|
| `ConsensusHeads` | Confirmed + finalized EE block hashes and epochs |
| `OLFinalizedStatus` | Finalized OL block + its EE block, published by the OL Tracker (in `alpen_ol_tracker`) |
| `EeAccountStateAtEpoch` | EE account state at a specific OL epoch |
| `ExecBlockRecord` / `ExecBlockPayload` | Full block with metadata; raw payload bytes |
| `Batch` / `BatchId` / `BatchStatus` | A batch, its deterministic id, and lifecycle state |
| `Chunk` / `ChunkId` / `ChunkStatus` | A chunk, its deterministic id, and lifecycle state |
| `BlockNumHash` | Block identifier combining hash + height |
| `Proof` / `ProofId` | Proof bytes and its hash identifier |
| `L1DaBlockRef` | Per-batch reference to its L1 DA transactions |

Location: [crates/common/src/types/](../../crates/common/src/types/)

---

## Persistence

State is persisted in MDBX. EE node state and the prover use separate database instances. Storage traits define the semantics and constraints.

### EE Account State (`Storage`)

Tracks the EE's account state on OL across epochs. States are stored per epoch (indexed by epoch number and terminal block id), must be written sequentially without skipping epochs, and support rollback to a prior epoch. Used by the OL Tracker to recover state across restarts.

### Execution Blocks (`ExecBlockStorage`)

Tracks EE blocks, distinguishing finalized from unfinalized:

1. **Canonical finalized chain** — a single linear chain, initialized at genesis, extended one block at a time, and reversible to a prior height.
2. **Unfinalized blocks** — everything above the finalized tip; may include forks; can be deleted individually.

```
                    ┌─────────────────────────────────────────┐
                    │              Block Storage              │
                    ├─────────────────────────────────────────┤
                    │  finalized chain    │  unfinalized      │
                    │  (single canonical) │  (may have forks) │
                    │◄───────────────────►│◄─────────────────►│
                    │   genesis ... tip   │   tip+1 ...       │
                    └─────────────────────────────────────────┘
```

### Batches, Chunks & Proving

- **Batch / Chunk storage** (`BatchStorage`, `ChunkStorage`) — sealed batches and chunks with their lifecycle status and associations.
- **Proof store** (separate MDBX instance) — prover task state, chunk receipts, and outer batch proofs.
- **Witness / state-diff data** — per-block witnesses and state diffs captured during execution, consumed by proving and DA, plus a cross-batch dedup filter for already-published bytecodes.

---

## Configuration

The client extends the standard Reth CLI with three Alpen-specific flags (see [main.rs](src/main.rs)):

| Flag | Purpose |
|------|---------|
| `--alpen-params <network\|path>` | A network name (`mainnet`, `testnet`, `staging`, `dev`) or a path to a JSON Alpen params artifact (required); a name loads the copy of `params/<network>.json` built into the binary, so editing the file needs a rebuild. Carries the EE account id, bridge params, DA stream identity, and the embedded EVM chain spec |
| `--alpen-config <path>` | Path to this node's TOML config (required); everything else — mode, OL connection, DA, sealing, observability |
| `-v..-vvvvv` / `--quiet` / `--otlp-url` | Log verbosity and OTLP tracing endpoint (unchanged Reth-style display flags) |

Reth's own `--config <path>` flag is unrelated — it points at `reth.toml` and is untouched by Alpen.

The pinned `strata-datatool` doesn't have `gen-alpen-params` yet, so until it ships, compose the params JSON by hand: see the `AlpenParams` schema in [crates/params/src/params.rs](../../crates/params/src/params.rs), or [functional-tests/common/alpen_params.py](../../functional-tests/common/alpen_params.py) for a working example that stitches it together from `gen-ee-params` output and an in-repo chain spec.

For deployment — Docker, P2P peering and discovery, and troubleshooting a running node — see [docker/operations.md](../../docker/operations.md).

### `--alpen-config` schema

Every field except `mode`, `[ol]`, and the mode-specific table has a default. Two canonical, round-trip-tested examples are checked in at [testdata/config.full_node.toml](testdata/config.full_node.toml) and [testdata/config.sequencer.toml](testdata/config.sequencer.toml); see [src/config.rs](src/config.rs) for the exact schema and validation rules.

**Full node:**

```toml
health_check_host = "0.0.0.0"
health_check_port = 8080
l1_reorg_safe_depth = 6
genesis_l1_height = 0
mode = "full_node"

[ol]
source = "rpc"          # or "dummy" for isolated EE testing
client_url = "ws://strata:8432"
epoch_tracking_mode = "confirmed"

[full_node]
sequencer_pubkey = "1b84c5567b126440995d3ed5aaba0565d71e1834604819ff9c17f5e9d5dd078f"
```

**Sequencer:**

```toml
mode = "sequencer"

[ol]
source = "rpc"
client_url = "ws://strata:8432"

[sequencer]
ol_submit_url = "ws://strata:8435"
batch_sealing_block_count = 100
batch_sealing_da_size_bytes = 204800   # 200 KiB
beneficiary_address = "0x5400000000000000000000000000000000000010"
blocktime_ms = 5000

# Required. With backend = "native" each program's paths are hex-encoded
# signing key files instead of guest ELFs.
[sequencer.prover]
backend = "sp1"

# One entry per resident program, naming the spec version it proves; at least
# one is required. Each batch's proof request goes to the entry whose acct key
# the OL will check that batch against, so the chain stalls if no entry has
# that key. The guests built from this tree are v3.
[[sequencer.prover.programs]]
spec_version = "v3"
chunk_path = "/app/elfs/sp1/guest-alpen-chunk.elf"
acct_path = "/app/elfs/sp1/guest-alpen-acct.elf"

[sequencer.bitcoind]
rpc_url = "http://bitcoind:18443"
rpc_user = "user"
rpc_password = "pass"
network = "regtest"     # cross-checked against the connected bitcoind at startup

[sequencer.l1_fee_policy]
fee_policy = "fixed"
fixed_fee_rate = 1.0

[sequencer.broadcaster]
poll_interval_ms = 5000
max_fee_rate_sat_vb = 1000  # per-transaction Bitcoin Core guardrail

# Optional. RBF policy for the DA transactions the sequencer publishes, with the
# keys of the OL node's [btcio.writer.fee_bumping]. Omitted keys keep the btcio
# defaults; max_fee_rate_sat_vb follows sequencer.broadcaster and may not exceed it.
[sequencer.fee_bumping]
min_age_blocks = 2      # L1 blocks a DA transaction may stay unconfirmed before it is replaced
max_attempts = 5        # broadcasts per replacement chain, at most 64

# Optional. What the sequencer deletes below finality, one subsection per
# kind of row; a kind is pruned iff its subsection is present. Leaving the
# whole [sequencer.pruning] table out runs every kind with its defaults; a
# [sequencer.pruning] table without the subsection turns the kind off.
# witness: each finalized block's proof witness and accessed-state record,
# the store's largest rows; all keys below are the defaults.
[sequencer.pruning.witness]
keep_blocks = 1000          # margin below the finalized height that keeps its rows
interval_secs = 60
heights_per_txn = 1000      # heights per write transaction
max_txns_per_tick = 20      # transactions per pass while a backlog drains

[sequencer.da_fee_rate]
policy = "writer_backed"
refresh_interval_seconds = 60
stale_after_seconds = 300
explorer_timeout_seconds = 10
bitcoind_timeout_seconds = 10
min_rate_wei_per_byte = 2500000000       # 1 sat/vB with the default adjustment
max_rate_wei_per_byte = 2500000000000    # 1,000 sat/vB with the default adjustment
```

Two secrets are read from the environment instead of the config file, both sequencer only:

- `SEQUENCER_PRIVATE_KEY` — the Schnorr key used for both gossip signing and DA reveal signing; the gossip pubkey is derived from it, not configured separately.
- `STRATA_SUBMIT_RPC_TOKEN` — the bearer token for the authenticated OL submission RPC, required whenever `sequencer.ol_submit_url` is set.

---

## RPC & Observability

- **Standard Reth RPC** — the full Ethereum JSON-RPC surface.
- **Alpen EE RPC** — a custom `alpen` namespace ([crates/rpc/](../../crates/rpc/)):
  - `alpen_getBlockStatus` — L1 finalization status for an EE block
- **Alpen EE admin RPC** — the `alpenadmin` namespace on the JWT-authenticated `[admin_rpc]` endpoint, loopback by default. Besides block production control it serves `alpenadmin_getChunkProofCoverage`, whether proof-ready chunks cover a block interval; that method exists for the functional tests and internal scripts such as the EEST pipeline check, walks the node's chunk history, and is not meant for public use.
- **Health check** — an HTTP endpoint that reports readiness once startup completes.
- **Tracing & metrics** — structured `tracing` logs, optional OTLP export, and Reth's native Prometheus metrics (via Reth's `--metrics`).

### Metrics

Every Alpen series is recorded through the `metrics` facade onto Reth's Prometheus recorder, so it is served on Reth's `--metrics` endpoint with the `reth_` prefix: `alpen_ee_blocks_built_total` is scraped as `reth_alpen_ee_blocks_built_total`. Histograms render as summaries (`quantile="0.5"` and so on, plus `_sum` and `_count`). Names follow `alpen_ee_<subsystem>_<noun>[_unit][_total]`: one metric per concept with a label for the variant, counters end in `_total`, failed attempts are `failures_total`, histograms carry `_seconds` or `_bytes`. Each crate keeps its constants and descriptions in its `metrics.rs`. Type: C counter, G gauge, H histogram.

**Block production** (`alpen-sequencer`, `alpen-engine-reth`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_blocks_built_total` | C | | Is the sequencer producing blocks? |
| `alpen_ee_block_build_failures_total` | C | `reason`: `blocktime_violation`, `error` | Why are blocks not being produced? |
| `alpen_ee_block_build_seconds` | H | `stage`: `assemble` (payload built), `total` (built, submitted, stored, announced) | Is block production keeping up with the block time? |
| `alpen_ee_block_interval_seconds` | H | | Is the chain's cadence regular? |
| `alpen_ee_block_payload_bytes` | H | | How big are blocks? |
| `alpen_ee_block_inbox_messages_total` | C | | Are deposits flowing into blocks? |
| `alpen_ee_block_latest_height` | G | `status`: `head` (built), `preconf` (sent to reth), `safe`, `finalized` (the heads sent to reth: the OL's confirmed and finalized, or the latest epoch under `Latest` tracking) | How far behind the head are the safe and finalized heads? |
| `alpen_ee_payload_build_seconds` | H | `stage`: `accept`, `resolve`, `persist` (witness stored), `total` | Where does a payload build spend its time? |
| `alpen_ee_payload_build_retries_total` | C | | Is reth lagging behind the sequencer's parent? |
| `alpen_ee_payload_build_failures_total` | C | `reason`: `missing` (parent not in reth after the retries), `rejected`, `communication`, `resolve_failed`, `no_payload`, `witness_missing`, `persist` | Why do payload builds fail? |
| `alpen_ee_forkchoice_updates_total` | C | `kind`: `preconf`, `consensus`, `catchup`, `sync` | Is reth being driven? |
| `alpen_ee_forkchoice_failures_total` | C | | Is reth rejecting heads? |

**Batches and chunks** (`alpen-sequencer`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_batches_sealed_total` | C | `reason`: the policy that fired | Which limit closes batches? |
| `alpen_ee_batch_blocks` | H | | How close to the block-count limit do batches get? |
| `alpen_ee_chunks_sealed_total` | C | `reason` | Which limit closes chunks? |
| `alpen_ee_batch_latest_idx` | G | `status`: `sealed`, `da_pending`, `da_complete`, `proof_pending`, `proof_ready`, `ol_latest` (included at the OL tip) | Is the [lifecycle](#batch-lifecycle) moving, and on which stage is it waiting? The gap between two statuses is that stage's backlog in batches. |
| `alpen_ee_batch_transitions_total` | C | `status` entered | How many batches pass each stage? |
| `alpen_ee_batch_transition_failures_total` | C | `status` attempted | Which stage is failing and retrying? |
| `alpen_ee_batch_status_seconds` | H | `status` entered: time to reach it from the previous one | How long does each stage take? |
| `alpen_ee_batch_settlement_seconds` | H | | How long from sealed to proof ready? |
| `alpen_ee_batch_reorgs_total` | C | `kind`: `shallow` (pending blocks reset), `batch` (latest sealed batch reverted) | Is the tip flapping under the batch builder, and are sealed batches being reverted? |

**Data availability** (`alpen-da-provider`, `alpen-client`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_da_blob_bytes` | H | | How much DA is posted per blob? |
| `alpen_ee_da_bytecodes_deduped_total` | C | | Is bytecode dedup saving DA? Per blob build. |
| `alpen_ee_da_envelope_chunks` | H | | How many L1 transactions per envelope? |
| `alpen_ee_da_envelopes_submitted_total` | C | `empty` | Is DA being handed to the L1 writer, and are batches empty? |
| `alpen_ee_da_status_checks_total` | C | `status` | What does the lifecycle see when it polls DA? Finality is `alpen_ee_batch_transitions_total{status="da_complete"}`, once per batch. |
| `alpen_ee_da_txs_pending` | G | | Is Bitcoin DA publication backing up? Non-zero normally; sustained growth is the signal. |
| `alpen_ee_da_fee_rate_wei_per_byte` | G | | What DA fee is charged? |
| `alpen_ee_da_fee_rate_stale` | G | | Is the DA fee rate stale (`1`)? |
| `alpen_ee_da_fee_rate_refreshes_total` | C | `outcome`: `success`, `timeout`, `failure` | Is the fee-rate source healthy? |

**Proving** (`alpen-client`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_proof_tasks_submitted_total` | C | `kind`: `chunk`, `acct` | Is proving being requested? |
| `alpen_ee_proof_receipts_total` | C | `kind` | Are proofs coming back? |
| `alpen_ee_proof_status_checks_total` | C | `status` | What does the lifecycle see when it polls the prover? |

**OL link** (`alpen-sequencer`, `alpen-ol-tracker`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_ol_updates_submitted_total` | C | `kind`: `first`, `retry` | Are updates going out, and how often are they resent? Submission memory is per process: after a restart an unaccepted batch counts as `first` again. |
| `alpen_ee_ol_update_failures_total` | C | | Can the sequencer read OL state and submit? Counted per failed submitter pass. |
| `alpen_ee_ol_update_outputs_total` | C | `kind`: `transfer`, `message` | Are withdrawals and messages leaving the EE? Counted on first submissions, so a restart can count an unaccepted batch's outputs again. |
| `alpen_ee_ol_epoch` | G | `status`: `local`, `confirmed`, `finalized`, `latest` | Is the node keeping up with the OL? `local` is the epoch the EE account state is persisted at; while an extension keeps failing partway it runs ahead of the heads the tracker has broadcast. |
| `alpen_ee_ol_epochs_applied_total` | C | | Is the tracker applying epochs? |
| `alpen_ee_ol_tracker_actions_total` | C | `action`: `extend`, `refresh_finalized`, `reorg`, `noop` | What does the tracker do on each poll? |
| `alpen_ee_ol_tracker_failures_total` | C | `fatal` | Is the OL link failing? |

**Gossip and store** (`alpen-client`)

| Metric | T | Labels | Question it answers |
|---|---|---|---|
| `alpen_ee_gossip_broadcasts_total` | C | | Is the sequencer announcing blocks? |
| `alpen_ee_gossip_received_total` | C | | Are full nodes hearing them? |
| `alpen_ee_gossip_peers` | G | | Who is connected? |
| `alpen_ee_store_rows` | G | `env`, `table` | How is the store growing, per table? Sampled every 30 s from MDBX table stats. |
| `alpen_ee_store_env_bytes` | G | `env` | How much disk does each environment use? |

---

## Glossary

| Term | Definition |
|------|------------|
| **EE** | Execution Environment — the EVM-based execution layer (this system) |
| **OL** | Orchestration Layer — thin Bitcoin L2 that coordinates EEs |
| **Epoch** | A batch of OL blocks; the terminal block contains L1-specific data |
| **ExecBlock** | An EE block with associated metadata (inputs, outputs) |
| **Chunk** | A contiguous run of exec blocks proven together; a proving sub-unit within a batch |
| **Batch** | A contiguous run of exec blocks; the unit of DA, proving, and OL submission |
| **Preconf** | Pre-confirmed; latest sequencer block not yet on OL |
| **Confirmed** | Block included in OL but not yet finalized on L1 |
| **Finalized** | Block buried to sufficient depth on L1 (as determined by OL) |
| **Inbox** | Messages from OL to EE (currently: deposits from L1) |
| **DA** | Data Availability — EE state diffs posted to Bitcoin so state is reconstructible from L1 |
| **DaBlob** | The per-batch DA payload (aggregated state diff + header summary) posted to L1 |
| **Chunked Envelope** | The SPS-51 Bitcoin commit/reveal inscription carrying a chunked DA blob |
| **SNARK** | Succinct proof accompanying an EE update to OL |
| **Snark Account Update** | The transaction an EE submits to OL: proof + DA refs + outputs for a batch |
| **paas** | Prover-as-a-Service framework used to generate chunk and account proofs |
| **VK** | Verification Key — stored on OL per EE account for proof validation |
| **SPS-50 / SPS-51** | Strata specs for L1 transaction tagging and the envelope inscription format |
