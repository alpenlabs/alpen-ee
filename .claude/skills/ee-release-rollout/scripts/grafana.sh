#!/usr/bin/env bash
# Grafana HTTP API through Cloudflare Access, with a browser session.
# usage: grafana.sh <network> <api path> [extra curl args...]
# The cookie file (see networks.env) holds CF= and GS= lines. When Grafana asks
# for a session rotation, this rotates it and writes the new GS back.
# Never prints the cookies. Prefer the Grafana MCP when your agent has one.
# shellcheck source-path=SCRIPTDIR
set -euo pipefail
. "$(dirname "$0")/networks.env"; net_vars "$1"; need NET_GRAFANA
path=$2; shift 2
[ -r "$NET_COOKIES" ] || { echo "no cookie file at $NET_COOKIES (CF=..., GS=...)" >&2; exit 2; }
load_session() {
  set -a
  # The session file is local and is never part of the checkout.
  # shellcheck source=/dev/null
  . "$NET_COOKIES"
  set +a
}
load_session
req() { curl -s -m 120 -H "Cookie: CF_Authorization=$CF; grafana_session=$GS" "$@"; }
out=$(req "$NET_GRAFANA$path" "$@")
if printf '%s' "$out" | head -c 300 | grep -q 'session.token.rotate'; then
  # One rotation at a time: Grafana revokes the whole session when a token that
  # was already rotated out comes back, so two callers rotating at once (a watch
  # loop plus a one-off query) kill the session. Under the lock, re-read the
  # file first; if another caller already rotated, use its token.
  exec 9>"$NET_COOKIES.lock"; flock -w 30 9
  old=$GS; load_session
  if [ "$GS" = "$old" ]; then
    new=$(curl -s -m 30 -X POST -D - -o /dev/null \
          -H "Cookie: CF_Authorization=$CF; grafana_session=$GS" \
          "$NET_GRAFANA/api/user/auth-tokens/rotate" \
          | grep -i '^set-cookie: grafana_session=' | sed -E 's/^[^=]*=([^;]*).*/\1/' | tr -d '\r' | head -1)
    if [ -n "$new" ] && [ "$new" != "$GS" ]; then
      GS=$new; umask 077; printf 'CF=%s\nGS=%s\n' "$CF" "$GS" > "$NET_COOKIES.tmp" && mv "$NET_COOKIES.tmp" "$NET_COOKIES"
      echo "[grafana.sh: session rotated]" >&2
    fi
  fi
  flock -u 9
  out=$(req "$NET_GRAFANA$path" "$@")
fi
if printf '%s' "$out" | head -c 200 | grep -qi '<html'; then
  echo "got HTML, not JSON: the Cloudflare cookie has probably expired; copy CF= again from the browser" >&2
  exit 3
fi
if printf '%s' "$out" | head -c 200 | grep -q '"message":"Unauthorized"'; then
  echo "Grafana says Unauthorized: the grafana_session has expired; log in to Grafana in the browser and copy GS= again" >&2
  exit 4
fi
printf '%s' "$out"
