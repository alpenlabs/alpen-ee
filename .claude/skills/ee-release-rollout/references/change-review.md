# P1. Change review

Input: the image each EE app on the network runs (short SHA) and the target tag.

```bash
cd <alpen-ee checkout> && git fetch --tags
git log --oneline <deployed>..<target>
git diff --stat <deployed>..<target>
git diff <deployed>..<target> -- params/<network>.json
```

Read each PR (`gh pr view <n> -R alpenlabs/alpen-ee`), not just its title, and sort it
into one table in the run record.

## Classes

| Class | Examples | Handling |
| --- | --- | --- |
| **Breaks a deployment unless handled** | config keys renamed or rejected (unknown fields fail at load); storage value versions the old image can't decode; RPC methods moved; P2P protocol changes | A values change in the same PR as the image, a rollback note (snapshot vs image revert), consumers told |
| **Must be set** | new limits whose default is "unlimited" (prover caps); new required params | Value chosen and justified in the record |
| **Changes behaviour** | pruning, metrics, pool rules, gossip limits | What to watch in P4/P5/P7 |
| **Consensus-relevant** | precompiles or their backend, EVM spec, reth bump, block/header format, fee rules, spec params of an existing version | Replay plan (below) |

## Consensus-relevant: the replay plan

A release must execute every historical block exactly as the binary that produced it
did, within a spec version. Only a from-genesis replay proves it, and the canary (P3)
is that replay. P1's job is to name the blocks that exercise the change, so the canary's
pass criterion is concrete:

- **Precompile changed:** list the blocks with calls to it. Blockscout API:
  `<explorer>/api/v2/addresses/<precompile address>/internal-transactions` (paged).
  For a cheaper check before tagging, trace those calls on a node that runs the old
  binary (`debug_traceTransaction`, `callTracer`) and run the inputs through both
  backends; see `canary-triage.md`.
- **Spec boundaries:** first block of each spec version, from `params/<network>.json`.
  The canary must cross all of them.
- **reth bump:** no specific blocks; rely on the full replay and say so.

Stop if a consensus change touches an existing spec version and there's no way to show
that it replays (for example no node can run the old binary to compare against).

## Params

`params/<network>.json` is baked into the guests at tag time (`SP1_ALPEN_PARAMS_PATH`)
and must match the deployed deployments `clusters/<cluster>/values/alpen-params.yaml` for every
scheduled spec version. A changed consensus value (for example a base fee floor) in a
live version is a hard fork; in a future version it's fine but must land in deployments
before that version activates.
