#!/usr/bin/env bash
# EE snark updates OL has accepted, per OL epoch, from the public OL RPC.
# usage: ol-ee-updates.sh <network> [epochs back, default 6]
# An update counts as accepted once its seq_no is in a confirmed epoch's summary.
# The sequencer's own "submitted snark update to OL" lines only say it was sent;
# it resends every minute until OL includes it.
# shellcheck source-path=SCRIPTDIR
set -euo pipefail
. "$(dirname "$0")/networks.env"; net_vars "$1"; need NET_OL_RPC
back=${2:-6}
acct=${NET_EE_ACCOUNT:-0101010101010101010101010101010101010101010101010101010101010101}
rpc() { curl -fsS -m 20 -H 'content-type: application/json' -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":${2:-[]}}" "$NET_OL_RPC"; }
top=$(rpc strata_getChainStatus | python3 -c 'import json,sys;print(json.load(sys.stdin)["result"]["confirmed"]["epoch"])')
echo "OL confirmed epoch $top"
for e in $(seq $((top-back+1)) "$top"); do
  rpc strata_getAccountEpochSummary "[\"$acct\",$e]" | python3 -c '
import json,sys
r=json.load(sys.stdin); x=r.get("result")
if not x: print(sys.argv[1], "error", r.get("error")); raise SystemExit
print(sys.argv[1], "last_slot", x["epoch_commitment"]["last_slot"], "seq_nos", [u["seq_no"] for u in x.get("update_inputs") or []])' "$e"
done
