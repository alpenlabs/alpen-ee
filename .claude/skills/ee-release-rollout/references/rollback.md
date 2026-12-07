# Rollback per phase

| Point | Action |
| --- | --- |
| P2 (tag pushed, nothing deployed) | Nothing to roll back. Don't delete a published tag; release a new patch. |
| P3 canary | Revert the canary PR; resync the canary from genesis on the old image (same fresh-disk order). |
| P4 fullnode | Revert its PR; the node reopens its datadir on the old image, unless P1 said the new image migrates storage, in which case restore that node's snapshot. |
| P5 sequencer | Scale to 0, restore the P5 snapshot into `alpen-client-ee-data`, revert the PRs, sync. **An image revert alone fails** once the new image has written rows in a newer value version (`UnknownVersion`). |
| P6 before enactment | Broadcast the signed backup cancel. |
| P6 after enactment | No rollback of the key without another rotation; fix forward. |

Whenever a rollout stops halfway: make deployments `main` match what runs (revert the
values of nodes that never moved), so turning auto-sync back on can't deploy a release
nobody validated. See the v0.5.1 lesson.
