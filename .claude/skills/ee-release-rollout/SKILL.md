---
name: ee-release-rollout
description: Release a new alpen-ee version and roll it out to an EE network (staging-v2, then testnet-prod, then mainnet-prod) in fixed, gated phases with a live run record. Use when asked to cut or tag an alpen-ee release, upgrade or roll out the EE (alpen-client sequencer and fullnodes) to a new version, run the from-genesis canary, rotate the EE proof key after a release, or resume an EE rollout already in progress.
---

# EE release and rollout

One procedure for every alpen-ee upgrade, whoever runs it and with whichever agent.
It covers the release in alpen-ee (this repo) and the rollout in
[`alpenlabs/deployments`](https://github.com/alpenlabs/deployments), in phases P0–P8.
Each phase has an entry gate, steps, an exit check and a stop condition.

**Two repos.** The skill lives here; the rollout's PRs, the cluster values and the run
records live in deployments. The agent needs a local deployments checkout:
`$DEPLOYMENTS_DIR`, default `../deployments` next to this repo. Paths starting with
`clusters/` or `runbooks/` are relative to it; `params/`, `docs/` and `crates/` are
relative to alpen-ee. Deployments' own `AGENTS.md` (ArgoCD, PR and image rules) applies
to every change made there.

This file is the procedure. The details are in `references/`; read a reference when
its phase starts, not before. Scripts are in `scripts/` (bash and Python 3, no extra
dependencies).

## Rules

These add to both repos' `AGENTS.md`; where they overlap, the stricter one wins.

1. **`testnet-prod` and `mainnet-prod` are read-only for the agent.** Prepare the PR,
   the commands and the checks; a human syncs, scales, snapshots and runs every write.
2. **Human-only steps, on every cluster:** approving CI environments (`prod`,
   `sp1-artifacts`), merging PRs, scaling StatefulSets, deleting PVCs, EBS snapshots,
   turning Argo auto-sync off or on, Argo syncs of the sequencer, admin-tx signing and
   broadcast. Write them as a `STOP — human:` block (below) and wait.
3. **Auto-sync check before any EE values PR merges.** List which EE apps on the
   target cluster sync automatically (`references/networks.md`, then re-check the app
   files). If the PR touches one, STOP until a human confirms auto-sync is off for it.
   A merge otherwise rolls that node at once. The live Argo setting can differ from
   git (auto-sync paused by hand stays paused), so ask what Argo shows. Record which
   apps were paused, and turn them back on in P8.
4. **One phase per PR.** Don't bump every EE app in one PR. The canary PR touches the
   canary only.
5. **Pin images by index digest** (`tag: "<sha7>@sha256:<digest>"`). Get the digest
   with `scripts/image-digest.sh`.
6. **One network at a time, lowest first:** staging-v2 → testnet-prod → mainnet-prod.
   A network starts only after the previous one finished P7.
7. **Never sync the root app, never edit Argo Applications, never delete a PVC
   yourself.** The canary's PVC deletion is a human step.
8. **Nothing public without asking:** PR comments, Slack, issues on other orgs' repos.
9. **No secrets** in the run record, PRs or scripts. Grafana cookies stay in
   `~/.config/`.

A human gate looks like this, and the agent stops after it:

```
STOP — human: <who>
Do:     <exact click path or command, with --context / --profile>
Check:  <what the agent verifies afterwards, and how>
Reply:  "done" (or what you saw)
```

For any Argo step, name the app exactly, with its pod and namespace, and say "this app
only", e.g. `Sync alpen-client-ee-fullnode (pod alpen-client-ee-fullnode-0, ns rollup),
this app only — NOT alpen-client-ee`. The EE app names differ only by suffix, and a
wrong sync restarts the sequencer. After the human replies, check that the restart
(`Starting Reth`) happened on the intended pod and on no other EE pod.

## The run record

Every run has one living record, written as it happens, in deployments:
`runbooks/core-protocol-asm-ee/ee-upgrades/<YYYY-MM-DD>-<network>-<version>.md`,
created from `references/run-record-template.md`.

- It lives on a deployments branch `runbook/ee-<version>-<network>` with a draft PR for
  the whole run, and merges when the run ends. Nobody pushes to `main`.
- After **every** step or finding, update the status board, add one UTC line to the
  log (with PR, run and commit links), and add a line under deviations if the
  procedure was wrong. Then commit and push.
- **Resuming:** read the record's status board and the last log lines, re-check the
  live state (PRs, runs, `scripts/chain-heads.sh`), then continue from the first
  phase that isn't ✅.

## Inputs (fix these in P0, write them into the record)

| Input | How |
| --- | --- |
| Target version | Ask. If unsure, the next tag per alpen-ee `docs/releasing.md`. |
| Network | Ask. Check the promotion order (rule 6). |
| Deployed image per EE app | `grep -n 'tag:' "$DEPLOYMENTS_DIR"/clusters/<cluster>/values/alpen-client-ee*values.yaml` |
| Spec version boundaries | `params/<network>.json` in alpen-ee: first block of each spec version |
| People | Deployer; someone with Argo edit and delete rights; CI approvers for `prod` and `sp1-artifacts`; 2 of the 3 admin signers if P6 runs |

## Phases

| | Phase | Exit check | Stop when |
| --- | --- | --- | --- |
| P0 | Preflight | Inputs and people recorded; no other open EE rollout PR | Nobody can scale, approve CI or sign in the window |
| P1 | Change review | Diff classified; consensus-relevant list and replay blocks named | A consensus change to an existing spec version has no replay plan |
| P2 | Release | Tag, image digest, S3 prefix, hashes and program ID recorded | Release CI rejects the tag; params hash differs from the network's and that isn't intended |
| P3 | Canary from genesis | Canary at the tip, 0 state-root errors, past every named block | Any `mismatched block state root` |
| P4 | Fullnodes in place | Each at the tip with the sequencer's hash, 0 restarts | A datadir won't open |
| P5 | Sequencer | First batch after the restart proved and accepted by OL | Batch rejected, prover stuck, shm near its limit |
| P6 | Key rotation (if the program ID changed) | Rotation enacted; first batch on the new key accepted | Signers or snapshot missing |
| P7 | Observe | 24 h clean | Any alert listed in the reference |
| P8 | Cleanup and promote | Old programs dropped; record closed; next network's record opened | — |

### P0. Preflight

1. Fix the inputs above. Create the run record and its branch and draft PR.
2. `gh pr list -R alpenlabs/deployments --search "alpen-client-ee in:title,body" --state open`:
   another open EE rollout PR means two people are rolling out at once. Agree who
   owns the rollout before going on.
3. Ask who can do the human steps on this cluster (rule 2). An engineer role on
   staging-v2 can sync and delete in Argo but can't edit live manifests, so "scale to
   0" in the UI fails. See `references/canary.md` for the alternatives.
4. OL pairing: compare the target's `strata-*` dependency version (alpen-ee
   `Cargo.toml`) with the OL image the network runs. If they differ, record who on
   the OL side confirms compatibility and in which order the two roll out.

### P1. Change review — `references/change-review.md`

`git log --oneline <deployed>..<target>` in alpen-ee. Sort each PR into:
*breaks a deployment unless handled*, *must be set*, *changes behaviour*. Mark every
**consensus-relevant** change: precompiles, EVM or reth config, a reth bump, spec
params, block or header format. For each one, name the historical blocks the canary
must replay (for example every block that calls the changed precompile). Diff
`params/<network>.json` against the deployed `alpen-params.yaml`.

### P2. Release — `references/release.md`

Tag according to alpen-ee `docs/releasing.md`. Before tagging, check what
`release.py branch` will accept. Fixes go to the release branch as cherry-pick PRs;
pick open security bumps with them, or `cargo-audit` fails there. Start the image
build on the tag. STOP for the `prod` and `sp1-artifacts` approvals. Then
`scripts/release-assets.sh <tag> <network>` and `scripts/image-digest.sh <sha7>`.
Record the image digest, the S3 prefix (from the copy job's log), the ELF, predicate
and params hashes, and the program ID.

### P3. Canary from genesis — `references/canary.md`

A PR that changes only the canary fullnode's image (by digest). Pick a fullnode that
doesn't sync automatically and isn't in the public read path (staging-v2:
fullnode-3). STOP — human: scale it to 0, delete its PVC, sync once. Then watch with
`scripts/canary-check.sh`. It passes when the canary is at the tip with no
`mismatched block state root` and has passed every spec boundary and every P1 replay
block. Any mismatch: **stop the rollout** and go to `references/canary-triage.md`.
Don't move another node.

### P4. Fullnodes in place

One per PR (or one PR, one sync at a time), auto-sync off first (rule 3). After each:
0 restarts, the same block hash as the sequencer at a common height, peers above 0,
no WARN/ERROR beyond the known noise in `references/canary.md`.

### P5. Sequencer — `references/sequencer.md`

Put the image and the config in one PR, because an old image can't parse a new
config. Set the prover caps and the program list. STOP — human: auto-sync off, scale
to 0, EBS snapshot (record the ID), sync. Adding a second program for a spec version
that's already live takes two restarts. Gate: the first batch sealed after the
restart is proved and accepted by OL: its seq_no shows up in a confirmed OL epoch
(`scripts/ol-ee-updates.sh <network>`), not just "submitted" in the sequencer log.

### P6. Key rotation — `references/key-rotation.md`

Only if the release changed the program ID for the live spec version. The agent
prepares the payload, the checks and the signing message. Humans sign (2 of 3, plus
a backup cancel) and broadcast.

### P7. Observe, P8. Cleanup — `references/rollback.md`, `references/sequencer.md`

Watch the list in `references/sequencer.md` § Observe for 24 h. The public endpoints
are enough to pass it: block cadence, base fee and `extraData` from the EE RPC, and
`scripts/ol-ee-updates.sh` showing EE updates in nearly every confirmed OL epoch. Then drop the old
programs and bundles, close the record (status, summary, lessons into
`references/lessons.md`), merge it, and open the next network's record with the
same tag.

## When something goes wrong

- Rollback per phase: `references/rollback.md`. The rule that bites: once the new
  image has written new-format rows, the rollback is a snapshot restore, not an image
  revert.
- New lesson: one dated line in `references/lessons.md` in the same PR as the run
  record, and fix the procedure here if it was wrong.
