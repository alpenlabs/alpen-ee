# P5. Sequencer (and P7 observe, P8 cleanup)

## Values PR

The image and the config change in **one** PR: the old image rejects unknown config keys
and the new one rejects removed ones. The ArgoCD diff must show only the image, the
config changes from P1 and the cap values. Nothing else.

Prover programs (format since alpen-ee #257; check the target's config docs):

```toml
[sequencer.prover]
# existing backend / deadline keys stay
max_concurrent_chunk_tasks = <n>   # unset = unlimited: the shm overflow of 2026-11-12
max_concurrent_acct_tasks  = <n>

[[sequencer.prover.programs]]
spec_version = "v2"
chunk_path = "/app/elfs-s3/<dir>/guest-alpen-chunk.elf"
acct_path  = "/app/elfs-s3/<dir>/guest-alpen-acct.elf"
```

with one ELF bundle per `<dir>` (S3 prefix and sha256s from P2) in the values'
bundle list. Caps: `chunk cap × worst chunk shm + acct cap × worst acct shm ≤ shm size`,
with headroom, from a stress run on the target image.

## Restart

Check auto-sync first (rule 3): on staging-v2, `alpen-client-ee` syncs automatically
with self-heal.

```
STOP — human: deployer with Argo edit rights (+ AWS for the snapshot)
Do:     0. confirm auto-sync is off for alpen-client-ee; pre-pull the image on its node
        1. a few minutes before: warm EBS snapshot of alpen-client-ee-data
        2. back to back: scale alpen-client-ee to 0 → pod gone →
           aws ec2 create-snapshot --volume-id <vol> --profile <p> (record the ID) → Sync
Check:  agent: ELFs verified at start, node running, blocks every block time,
        fullnodes import the same hashes, first batch proved and accepted
Reply:  "done, snapshot <id>"
```

A bare restart takes about 1.5 min; staging's planned one took 3 min 16 s with
handoffs. On 2026-11-25 restart 1 cost 6 min 23 s without blocks, mostly waiting on an
expired AWS login between scale-down and snapshot: log in to AWS and Grafana before
scaling down.

## Two restarts when a program is added for a live spec version

A spec version with two programs refuses to start while prover tasks stored before
tasks recorded their program are still unfinished. A version with one program adopts
them. So:

1. **Restart 1:** new image, the live program only. Check the log line
   `gave prover tasks stored before tasks recorded their program`. **Gate:** the
   first batch built only on the new image is proved by the **old** guest and accepted
   by OL. If not, the release changed that version's input layout, and that's a chain
   reset conversation, not a rotation. Stop.
2. **Restart 2:** add the new program (a new bundle dir). Take a fresh snapshot: rolling
   back to restart 1's would drop every block since. No `unfinished prover task(s) …
   stored before tasks recorded their program` error. The next batch is still proved
   with the old key and accepted.

Adoption stamps the program's key on **every** legacy task, finished or not
(`adopt_legacy_tasks`, staging: 7,540 v1 + 6,216 v2 on 2026-11-25). After restart 1
there are no legacy tasks left, so restart 2's precondition holds as soon as restart 1
logs the adoption; in-flight tasks finish under the old program, which stays resident.

### Reading the gate

The batch steps in the sequencer log, in order: `built DA blob for batch` →
`submitted chunked envelope for batch DA` → `batch DA finalized on L1` →
`submitting chunk + acct proof tasks` → `remote proof submitted/completed` →
`persisting batch acct proof` → `submitted snark update to OL` (seq_no = batch_idx − 1).
Batches sealed before the stop come first; the gate needs the first one whose
`built DA blob` is after the restart.

The prover log doesn't say which program proved a batch. With two programs for a
version, OL accepting the batch (OL checks it against its live key) is the only proof
that the sequencer picked the right one.

"Submitted" is not "accepted": the sequencer resends each update every minute until
OL includes it. Acceptance = its seq_no in a confirmed OL epoch:
`scripts/ol-ee-updates.sh <network>`.

Also look at Grafana alerts (`/api/prometheus/grafana/api/v1/alerts`) and Prometheus
(`up`, restarts, the sequencer's memory against its limit). The `proof unfulfilled`
rules run a 3-hour Loki query that takes 60–95 s and sometimes times out (state
`Error`); that's not a rollout fault. Keep your own Loki scans to short windows while
they run.

Noise: OL `failed to validate/generate proofs … MMR index out of range (requested N,
cur N)` means the update cites L1 block N, which OL hasn't processed yet. It clears on
a resend once OL reaches N (also seen on the old image, 2026-11-24 22:48).

A rotation to a key that no resident program has **stops block building**, so restart
2 must be done before P6 is enacted.

## Observe (P7), 24 h

- Blocks at the block time; `extraData` as expected for the spec version.
- OL's latest EE update advancing; sealed batch minus OL latest not growing.
- No `PermanentFailure`, no `Update submitter error`, no retry-rate alert
  (`alpen_ee_ol_updates_submitted_total{kind="retry"}`).
- `/dev/shm` peak under 70%; PVC under 70%; disk slope flat once pruning has drained
  its backlog.

## Cleanup (P8)

Once every batch before the rotation is accepted: a PR that drops the programs and
bundles no longer used, then restart. Update the run record, and the Notion
deployment table if the team keeps one.
