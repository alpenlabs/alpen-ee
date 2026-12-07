#!/usr/bin/env bash
# Canary resync progress from Loki: restarts of reth, pipeline progress, and every
# state-root mismatch, plus the public tip to compare against.
# usage: canary-check.sh <network> [since RFC3339, default 6h ago] [pod]
# shellcheck source-path=SCRIPTDIR
set -euo pipefail
here=$(dirname "$0")
# shellcheck source=networks.env
. "$here/networks.env"; net_vars "$1"; need NET_CANARY_POD
since=${2:-$(date -u -d '-6 hours' +%Y-%m-%dT%H:%M:%SZ)}; pod=${3:-$NET_CANARY_POD}
tmp=$(mktemp); trap 'rm -f "$tmp"' EXIT
q="{k8s_namespace_name=\"$NET_CANARY_NS\", k8s_pod_name=\"$pod\"} |~ \"mismatched block state root|Starting Reth|[Pp]ipeline|Finished stage|Block added to canonical chain|Unwind|ERROR|WARN\" != \"signet_libmdbx\""
if [ -n "${CANARY_JSONL:-}" ]; then cp "$CANARY_JSONL" "$tmp"   # offline: analyse a saved lokidump
else WIN=${WIN:-600} "$here/lokidump.py" "$1" "$q" "$since" now "$tmp" >&2; fi
python3 - "$tmp" <<'PY'
import json, re, sys
ansi = re.compile(r"\x1b\[[0-9;]*m")
rows = [json.loads(l) for l in open(sys.argv[1])]
lines = [ansi.sub("", r["line"]) for r in rows]
mism = [l for l in lines if "mismatched block state root" in l]
starts = [l for l in lines if "Starting Reth" in l]
prog = [l for l in lines if re.search(r"[Pp]ipeline|Finished stage", l)]
errs = [l for l in lines if re.search(r"\b(ERROR|WARN)\b", l) and "mismatched block state root" not in l]
print(f"lines: {len(lines)}  reth starts: {len(starts)}  state-root mismatches: {len(mism)}  other WARN/ERROR: {len(errs)}")
for l in mism[:3]: print("  MISMATCH", l[:300])
print("last progress lines:")
for l in prog[-5:]: print("  ", l[:300])
if errs:
    print("other WARN/ERROR (first 5, check against the expected-noise list):")
    for l in errs[:5]: print("  ", l[:300])
# The pipeline's verified height: MerkleExecute checks the state root at its
# checkpoint. "Block added to canonical chain" lines only say a live block was
# imported, which can happen before the history is executed, so they don't count.
ver = [int(m.group(1)) for l in lines for m in [re.search(r"Finished stage .*stage=MerkleExecute checkpoint=(\d+)", l)] if m]
live = [int(m.group(1)) for l in lines for m in [re.search(r"Block added to canonical chain number=(\d+)", l)] if m]
print(f"verified by MerkleExecute up to: {max(ver) if ver else '-'}   latest live import: {max(live) if live else '-'}")
print("VERDICT:", "FAIL — stop the rollout, see canary-triage.md" if mism else
      "no mismatch so far; PASS needs the MerkleExecute height above every replay block and live imports at the tip with matching hashes")
PY
echo "public tip:"; "$here/chain-heads.sh" "$1" | head -1
