# Lessons

One line each, dated, with the run that taught it. The procedure in `SKILL.md` and the
references already reflects them; this list explains why.

- 2026-11-03 (staging, v0.5.0-rc.1): a planned sequencer restart took 3 min 16 s, not
  1.5 min, because of handoffs and waiting for the snapshot. Have one person do scale,
  snapshot and sync back to back.
- 2026-11-12 (staging): unset prover caps meant unlimited concurrent tasks, which
  overflowed the 20Gi `/dev/shm`. Always set both caps.
- 2026-11-19 (staging, v0.5.1): `v0.5.1` couldn't be tagged on `main`, because
  `release.py branch` only accepts `vX.Y.0-<suffix>` there. Cut `releases/v0.5.x`.
- 2026-11-20 (staging, v0.5.1): the `prod` (image) and `sp1-artifacts` (S3) approvals
  need someone else. Name the approvers in P0.
- 2026-11-23 (staging, v0.5.1): one deployments PR moved all four EE apps; the
  sequencer and FN-1 auto-sync with self-heal, so `main` held a release that no node
  could safely sync. It was reverted in #1966. Use one PR per phase and check auto-sync
  before merging.
- 2026-11-23 (staging, v0.5.1): the engineer role can't scale a StatefulSet from the
  Argo UI (permission denied on the live manifest). See canary.md for the alternatives.
- 2026-11-23 (staging, v0.5.1): the from-genesis canary failed at MerkleExecute. #272
  moved the BLS12-381 precompiles to zkcrypto, whose G2 map returns the identity for
  input 0, and 8 historical calls diverged. Fixed in alpen-ee #277 and shipped as
  v0.5.2. Every consensus-relevant change needs named replay blocks (change-review.md).
- 2026-11-23 (staging): Loki labels are OTel-style (`k8s_pod_name`), and Grafana's log
  export caps at the query's line limit. Use `scripts/lokidump.py`.
- 2026-11-23 (staging): OL restarts show up on EE nodes as `ol_tracker` connection
  refused. That's noise.
- 2026-11-24 (staging, v0.5.2): the cherry-pick PR to `releases/v0.5.x` needed the open
  `cargo-audit` fix from `main` too.
- 2026-11-24 (staging, v0.5.2): the canary resynced 2.2 M blocks in ~4 min, one pipeline
  run past 16,800. A watcher that took the height from `Block added to canonical chain`
  reported PASS before checking the replay. Judge the canary on the MerkleExecute
  checkpoint, as `canary-check.sh` now does.

## A sync of the wrong EE app (staging-v2, 2026-11-24)

Asked to sync `alpen-client-ee-fullnode` (FN-1), the human synced `alpen-client-ee`
(the sequencer). Argo marked the sync failed, but the pod rolled: the sequencer
re-applied `main` (same image, the reverted config), and blocks paused for 66 s.
Harmless that time because `main` held nothing new for it. Had a sequencer PR been
merged, it would have been an unplanned P5 with no snapshot.

- Name the app, pod and namespace in every Argo STOP block, plus "NOT <neighbour>".
- After each sync, check `Starting Reth` across all EE pods, not only the target.
- Don't merge the sequencer PR until the snapshot step, while its auto-sync is off:
  an accidental sync then only replays what already runs.
- Startup after a restart prints `invalid broadcaster entry in DB; skipping …
  InvalidInputs` once per old L1 broadcaster row; that's noise unless it repeats.

## Grafana session keeps "expiring" (2026-11-25)

The session in the cookie file stopped working three times in a few hours while the
browser stayed logged in. The file had been rewritten by grafana.sh's own token
rotation. Likely cause (not proven): a watch loop and a one-off query both rotated the
same token at once; Grafana revokes a session when a rotated-out token is reused.
grafana.sh now rotates under a `flock` and re-reads the file first, and writes it
atomically. If it still happens, check the file's mtime against the failure: a
rotation just before points at this race; no rotation points at the browser rotating
the same session (copy `GS=` from a private window, then close it).
