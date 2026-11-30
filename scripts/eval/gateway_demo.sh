#!/usr/bin/env bash
# The demo check of the gateway lane: chains and before --json for every incident, and the
# corr:settings of every stored chain, from a fresh harvest with each binary.
# Usage: gateway_demo.sh BASE_BIN NEW_BIN WORK
set -euo pipefail
cd "$(dirname "$0")/../.."
W=$3; mkdir -p "$W"
for pair in base:$1 new:$2; do
  who=${pair%%:*}; bin=$(cd "$(dirname "${pair#*:}")" && pwd)/$(basename "${pair#*:}")
  D=$W/demo-$who; rm -rf "$D"; cp -R examples/demo "$D"
  (cd "$D" && python3 generate.py >/dev/null && rm -f .ograph/store.redb && "$bin" harvest | tail -1)
  for i in INC-4120 INC-4388 INC-4501 INC-5377; do
    (cd "$D" && "$bin" chains $i --json > chains-$i.json; "$bin" before $i --json > before-$i.json) || true
  done
  (cd "$D" && "$bin" --json sparql 'SELECT ?c ?s WHERE { ?c corr:settings ?s } ORDER BY ?c' > settings.json)
done
python3 - "$W" <<'P'
import json, sys
w = sys.argv[1]
def strip(x):
    if isinstance(x, dict):
        return {k: strip(v) for k, v in x.items() if k not in ("fresh_confidence", "rollback_to")}
    return [strip(v) for v in x] if isinstance(x, list) else x
for i in ["INC-4120", "INC-4388", "INC-4501", "INC-5377"]:
    for q in ["chains", "before"]:
        a, b = (open(f"{w}/demo-{who}/{q}-{i}.json").read() for who in ("base", "new"))
        print(q, i, "identical" if a == b else "identical but for fresh_confidence, rollback_to" if strip(json.loads(a)) == strip(json.loads(b)) else "DIFFERENT")
print("INC-5377 rank 1:", json.load(open(f"{w}/demo-new/chains-INC-5377.json"))["apps"][0]["app"])
a, b = (open(f"{w}/demo-{who}/settings.json").read() for who in ("base", "new"))
print("corr:settings of stored chains", "identical" if a == b else "DIFFERENT", f"({len(json.loads(b)['rows'])} chains)")
P
