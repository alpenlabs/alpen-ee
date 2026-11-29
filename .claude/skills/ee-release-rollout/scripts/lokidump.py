#!/usr/bin/env python3
"""Every Loki line matching a LogQL query in a time window, paged, as JSONL.

usage: lokidump.py <network> '<logql>' <start RFC3339> <end RFC3339|now> <out.jsonl>
env:   WIN=<seconds> window per request (default 120); smaller if requests fail.

Lines keep their ANSI colour codes; strip them before grepping
(re.sub(r'\\x1b\\[[0-9;]*m', '', line)).
Staging labels are OTel-style: {k8s_namespace_name="...", k8s_pod_name="..."}.
"""
import datetime, json, os, subprocess, sys, time, urllib.parse

net, query, start, end, out = sys.argv[1:6]
here = os.path.dirname(os.path.abspath(__file__))
uid = subprocess.run(["bash", "-c", f'. "{here}/networks.env"; net_vars "$1" && echo "$NET_LOKI_UID"', "_", net],
                     capture_output=True, text=True).stdout.strip()
if not uid:
    sys.exit(f"no Loki datasource uid for {net}; fill scripts/networks.env")
LIMIT = 2000
WIN = int(os.environ.get("WIN", "120")) * 10**9

def ns(t):
    if t == "now":
        return int(time.time() * 1e9)
    return int(datetime.datetime.fromisoformat(t.replace("Z", "+00:00")).timestamp() * 1e9)

def get(s, e):
    qs = urllib.parse.urlencode({"query": query, "start": s, "end": e, "limit": LIMIT, "direction": "forward"})
    path = f"/api/datasources/proxy/uid/{uid}/loki/api/v1/query_range?{qs}"
    for _ in range(4):
        r = subprocess.run([f"{here}/grafana.sh", net, path], capture_output=True, text=True)
        if r.returncode in (2, 3, 4):  # no cookie file / expired login: retrying won't help
            sys.exit(r.stderr.strip())
        try:
            body = json.loads(r.stdout)
            if body.get("status") == "success":
                return body
        except ValueError:
            pass
        print("retry:", (r.stdout or r.stderr)[:160].replace("\n", " "), file=sys.stderr)
        time.sleep(3)
    sys.exit("giving up; try a smaller WIN")

begin, stop, total = ns(start), ns(end), 0
with open(out, "w") as f:
    w = begin
    while w < stop:
        we, s, seen = min(w + WIN, stop), w, set()
        while True:
            body = get(s, we)
            rows = sorted(((int(ts), line, st["stream"]) for st in body["data"]["result"]
                           for ts, line in st["values"]), key=lambda x: x[0])
            new = 0
            for ts, line, labels in rows:
                if (ts, line) in seen:
                    continue
                seen.add((ts, line)); new += 1
                f.write(json.dumps({"ts": ts, "line": line, "level": labels.get("detected_level")}) + "\n")
            total += new
            if len(rows) < LIMIT or not new:
                break
            s = rows[-1][0]
        w = we
        print(f"{datetime.datetime.fromtimestamp(we / 1e9, datetime.timezone.utc):%H:%M} total {total}", file=sys.stderr)
print(f"wrote {total} lines to {out}")
