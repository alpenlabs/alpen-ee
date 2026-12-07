#!/usr/bin/env bash
# Index digest of an alpen-ee image on public ECR, ready to pin in values.
# usage: image-digest.sh <short sha>     e.g. image-digest.sh f50d5c9
set -euo pipefail
t=$1; repo=alpenlabs/alpen
tok=$(curl -fsS "https://public.ecr.aws/token/?scope=repository:$repo:pull" | python3 -c 'import json,sys;print(json.load(sys.stdin)["token"])')
d=$(curl -fsS -I -H "Authorization: Bearer $tok" \
     -H 'Accept: application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json' \
     "https://public.ecr.aws/v2/$repo/manifests/$t" | tr -d '\r' | awk -F': ' 'tolower($1)=="docker-content-digest"{print $2}')
[ -n "$d" ] || { echo "no image $repo:$t" >&2; exit 1; }
echo "tag: \"$t@$d\""
