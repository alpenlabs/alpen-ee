#!/usr/bin/env bash
# EE and OL heads from the network's public RPC.
# usage: chain-heads.sh <network>
# shellcheck source-path=SCRIPTDIR
set -euo pipefail
. "$(dirname "$0")/networks.env"; net_vars "$1"; need NET_EE_RPC
rpc() { curl -fsS -m 20 -H 'content-type: application/json' -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$2\",\"params\":${3:-[]}}" "$1"; }
blk=$(rpc "$NET_EE_RPC" eth_getBlockByNumber '["latest",false]')
python3 -c 'import json,sys,datetime
b=json.loads(sys.argv[1])["result"]
print("EE latest", int(b["number"],16), b["hash"], "extraData", b["extraData"], datetime.datetime.fromtimestamp(int(b["timestamp"],16), datetime.timezone.utc).isoformat())' "$blk"
if [ -n "$NET_OL_RPC" ]; then
  echo "OL chain status: $(rpc "$NET_OL_RPC" strata_getChainStatus | python3 -c 'import json,sys;print(json.dumps(json.load(sys.stdin).get("result")))')"
fi
