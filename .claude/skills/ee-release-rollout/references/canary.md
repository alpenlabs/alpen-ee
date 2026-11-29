# P3. Canary: one fullnode resyncs from genesis

It catches a release that executes some historical block differently. v0.5.1 did this
(its BLS12-381 backend mapped `MAP_FP2_TO_G2(0)` differently), and a node that only
followed the tip would never have noticed.

## Pick the node

A fullnode that isn't automatically synced and isn't behind the public RPC. Staging-v2:
`alpen-client-ee-fullnode-3` in `rollup-edge`. See `networks.md` for other clusters.

## The PR

Only the canary's values file: the image (by digest) and its comment. Say in the PR
body that it has no auto-sync, so merging deploys nothing.

## Before: record what's there

Someone may have synced the canary since the last look (on 2026-11-24 the revert
#1966 put FN-3 back on rc.1 on the same disk, unannounced). Record the canary's
current EBS volume ID and creation time, and its last `Starting Reth` from Loki, in
the run record. After the human steps, both must be new, or the canary proves nothing.

## Fresh disk, in this order

The new image must never start on the old datadir:

```
STOP — human: someone with Argo edit + delete rights on <cluster>
Do:     1. scale StatefulSet <app> to 0 (or one of the alternatives below)
        2. wait until the pod is gone
        3. delete PVC <app>-data in Argo; wait until the PVC and its PV are gone
        4. Sync the app once (not the root app)
Check:  agent confirms a new EBS volume was created after the sync and the logs
        show the OL tracker starting from epoch 0
Reply:  "done"
```

Never scale back up by hand; the sync does it.

After deleting, Argo may keep showing the StatefulSet and PVC in a "ghost" state
(greyed or missing). That's fine: Sync anyway, then check the facts outside Argo. The
old volume returns `InvalidVolume.NotFound`, a new volume exists, and Loki shows a new
`Starting Reth`.

**If the UI says "permission denied" on scaling** (the engineer role can't edit live
manifests):

1. Delete the **StatefulSet** resource in Argo (its pod goes too; the PVC stays), delete
   the PVC, then Sync. That recreates the StatefulSet on the new image with a fresh PVC.
   It needs delete rights, which the PVC deletion needs anyway.
2. PR `replicas: 0` → sync → delete PVC → PR `replicas: 1` → sync.
3. Someone with Argo edit rights, or kubectl from an allowed IP.

Volume check from AWS (works without kubectl):
`aws ec2 describe-volumes --profile <profile> --filters Name=tag:kubernetes.io/created-for/pvc/name,Values=<pvc> --query 'Volumes[].[VolumeId,State,CreateTime]'`.

## Watch

```bash
scripts/canary-check.sh <network> <pod> <since RFC3339>
```

It prints the canary's latest pipeline and stage progress, its EE height against the
public tip, and every `mismatched block state root`. To read everything,
`scripts/lokidump.py` pulls every line in a time window. Grafana's own export stops at
the query's line limit.

What a healthy resync looks like (staging, ~2 M blocks, a few hours):

- restart count 0; `Starting Reth`; OL tracker builds from **epoch 0**;
- reth pipeline runs (Headers, Bodies, Execution, MerkleExecute, …) in growing ranges,
  each ending without an unwind;
- after the pipeline, it follows the tip with live blocks.

**Pass:** at the tip, with 0 `mismatched block state root`, past every spec boundary
and every replay block from P1.

**Fail:** any `mismatched block state root` (the pipeline unwinds and retries the same
range forever). Stop the rollout and don't move any other node. Go to
`canary-triage.md`. If deployments `main` already points other nodes at the release,
get that reverted, so that turning auto-sync back on doesn't deploy it.

## Expected noise (not failures)

- `ensure_genesis … ee state not found; create using genesis config` WARN at start: that's
  the empty disk, as intended.
- `ol_tracker` `ol_client_chain_status … Connection refused (os error 111)`, 4 retries,
  then `recoverable error in ol tracker`: the OL pod it reads was restarting. It clears
  on its own.
- `signet_libmdbx … commit: close` span events at INFO, about 30% of lines. Filter them
  out before exporting.
- During the pipeline, the node reports itself as syncing and RPC heights lag; that's
  expected until the pipeline finishes.
