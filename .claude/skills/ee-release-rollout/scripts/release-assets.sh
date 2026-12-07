#!/usr/bin/env bash
# What an alpen-ee release ships for one network: sha256 of the guests, the
# predicate and the params, the account program ID, and whether the params match
# what the cluster runs.
# usage: release-assets.sh <tag> <network> [previous tag to compare]
# shellcheck source-path=SCRIPTDIR
set -euo pipefail
. "$(dirname "$0")/networks.env"; net_vars "$2"
tag=$1; prev=${3:-}; repo=alpenlabs/alpen-ee
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
gh release download "$tag" -R "$repo" -p "$NET_PARAMS-*" -D "$dir" >/dev/null
echo "release $tag, network $NET_PARAMS"
(cd "$dir" && sha256sum "$NET_PARAMS"-* | sed "s/  $NET_PARAMS-/  /")
pid=$(gh release view "$tag" -R "$repo" --json body --jq .body \
      | awk -v n="### \`$NET_PARAMS\`" '$0==n{f=1;next} f&&/Account program ID/{match($0,/0x[0-9a-f]+/);print substr($0,RSTART,RLENGTH);exit}')
echo "program ID ${pid:-<not found in release body>}"
if [ -n "$prev" ]; then
  old=$(gh release view "$prev" -R "$repo" --json body --jq .body \
        | awk -v n="### \`$NET_PARAMS\`" '$0==n{f=1;next} f&&/Account program ID/{match($0,/0x[0-9a-f]+/);print substr($0,RSTART,RLENGTH);exit}')
  [ "$old" = "$pid" ] && echo "program ID unchanged vs $prev" || echo "program ID CHANGED vs $prev ($old): key rotation (P6) needed"
fi
# Compare with the params deployed on the cluster, from a deployments checkout
# ($DEPLOYMENTS_DIR, default ../deployments next to alpen-ee; alpen-ee = 4 levels up).
root=$(cd "$(dirname "$0")/../../../.." && pwd)
dep="${DEPLOYMENTS_DIR:-$root/../deployments}/clusters/$NET_CLUSTER/values/alpen-params.yaml"
if [ ! -f "$dep" ]; then
  echo "deployed params: $dep not found; set DEPLOYMENTS_DIR to a deployments checkout" >&2
else
  python3 - "$dir/$NET_PARAMS-alpen-params.json" "$dep" <<'PY'
import json, re, sys
rel = json.load(open(sys.argv[1]))
txt = open(sys.argv[2]).read()
m = re.search(r"json: \|-?\n((?:[ \t]+.*\n?)+)", txt)
dep = json.loads("\n".join(l[4:] if l.startswith("    ") else l for l in m.group(1).splitlines())) if m else None
if dep is None:
    print("deployed params: could not parse", sys.argv[2])
elif dep == rel:
    print("params: identical to deployed alpen-params.yaml")
else:
    def walk(a, b, p=""):
        for k in sorted(set(a) | set(b)) if isinstance(a, dict) and isinstance(b, dict) else []:
            x, y = a.get(k, "<absent>"), b.get(k, "<absent>")
            if isinstance(x, dict) and isinstance(y, dict): walk(x, y, f"{p}.{k}")
            elif x != y: print(f"  {p}.{k}: deployed={json.dumps(y)[:80]} release={json.dumps(x)[:80]}")
    print("params: DIFFER from deployed alpen-params.yaml (P1 must explain each):")
    walk(rel, dep)
PY
fi
