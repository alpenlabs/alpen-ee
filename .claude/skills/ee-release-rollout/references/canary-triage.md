# Canary failed: state root mismatch

The release executes some historical block differently from the binary that built it.
That's a full-node rule change inside a spec version, which `releasing.md` forbids.
The release can't go out as is.

## 1. Narrow the range

- From the canary's logs: the last range the pipeline finished (`to_block` of the last
  successful run), and the range it fails on. The divergent block is between the two.
- Compare with the previous release's canary, if Loki still has it: did it replay the
  same range? If it did, the difference is in the new release, not in the pipeline.
- Map the range to spec versions (`params/<network>.json`) and to the P1
  consensus-relevant list.

## 2. Find the block

Pick the cheapest approach that works:

1. **Changed precompile:** collect every call to it in the range (Blockscout
   internal-transactions per precompile address), trace each on a node running the
   **old** binary (`debug_traceTransaction` with `callTracer`: input, output, error,
   gas), run every input through the old and the new backend, and diff. The v0.5.1
   harness did exactly this for 1,036 BLS12-381 calls in minutes. It's in
   alpen-ee `crates/reth/bls-crypto` (`examples/compare.rs` when present) and in the
   v0.5.1 run record.
2. **No candidate:** bisect by replaying ranges with the new binary on a copy of a
   datadir taken below the range (snapshot of a fullnode), or `debug_traceBlock` on
   the old node versus re-execution on the new one.

## 3. Fix and redo

- Fix on alpen-ee `main` with a regression test that pins the old behaviour (compare
  against the old backend for the exact inputs found).
- Cherry-pick PR to the release branch (`release.md`), new patch tag, redo P2 and P3.
- Upstream bug in a dependency: draft the report but **ask before posting it**. A
  cheap consensus trigger in a widely used crate is a security issue for others, so
  agree on the disclosure path (private contact first) with the team.
- Before promoting to the next network, run the same check against that network's
  history.
