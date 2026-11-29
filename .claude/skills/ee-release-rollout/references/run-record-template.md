# EE rollout: alpen-ee `<version>` on `<network>`

A living record, written as the run happens: one commit per step or finding. The
status board is the current state, the log is what happened, and deviations are
where the procedure was wrong. Procedure: alpen-ee `.claude/skills/ee-release-rollout/SKILL.md`.

- **Owner:** <name>. **Started:** <YYYY-MM-DD>.
- **Target:** alpen-ee `<version>` (`<commit>`), image `<sha7>@sha256:<digest>`.
- **From:** <per app: image, spec version, live program ID>.
- **People:** deployer <>, Argo edit/delete <>, CI approvers `prod` <> / `sp1-artifacts` <>,
  signers <> (P6 only).
- **Run PR:** <deployments draft PR link>.

## Status board

> Current state in one line. Put a ⛔ banner here when the run is stopped.

| Phase | What | Status | Refs |
| --- | --- | --- | --- |
| P0 | Preflight | ⏳ | |
| P1 | Change review | ⏳ | |
| P2 | Release | ⏳ | |
| P3 | Canary from genesis | ⏳ | |
| P4 | Fullnodes in place | ⏳ | |
| P5 | Sequencer | ⏳ | |
| P6 | Key rotation | ⏳ / n/a | |
| P7 | Observe (24 h) | ⏳ | |
| P8 | Cleanup, promote | ⏳ | |

Status: ⏳ not started, 🔄 in progress, ✅ done, ⛔ failed or stopped, n/a.

## Inputs and facts

| Item | Value |
| --- | --- |
| Deployed images | |
| Spec boundaries (first block of each version) | |
| OL image / strata deps of target | |
| Auto-sync EE apps on this cluster | |

## P1 change review

| PR | Class | Handling / watch |
| --- | --- | --- |
| | breaks / must set / behaviour / **consensus** | |

Replay blocks the canary must pass: <list, with why>.

## P2 release

```
tag            <version> on <branch> @ <commit>
image          public.ecr.aws/alpenlabs/alpen:<sha7>@sha256:<digest>
S3 prefix      elfs/alpen-ee/<commit8>-<params8>
chunk ELF      <sha256>
acct ELF       <sha256>
predicate      <sha256>
params         <sha256>   (same as deployed? yes/no)
program ID     0x...
```

## Log

UTC, newest last. One line per step or finding, with links.

| Time (UTC) | Phase | What happened | Refs |
| --- | --- | --- | --- |

## Deviations and lessons

Where the run differed from the procedure, why, and whether the skill was changed.
Copy lasting ones into `references/lessons.md`.
