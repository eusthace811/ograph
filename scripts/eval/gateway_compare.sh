#!/usr/bin/env bash
# flips.py on every suite of the gateway lane, plus how many cases' rank 1 and top 5 differ.
# Usage: gateway_compare.sh BASE_11 NEW_11 BASE_EXTRA NEW_EXTRA
set -euo pipefail
cd "$(dirname "$0")/../.."
diffs() {
  python3 - "$1" "$2" <<'P'
import json, sys
b, n = (json.load(open(f))["results"] for f in sys.argv[1:3])
cs = sorted(set(b) | set(n))
top = lambda r, c: (r.get(c, {}).get("chain") or [])[:5]
print(f"  rank 1 differ {sum(top(b, c)[:1] != top(n, c)[:1] for c in cs)}, top 5 differ {sum(top(b, c) != top(n, c) for c in cs)} of {len(cs)}")
P
}
for s in re2ob re2ss re2tt re3ob re1ob re1ss re1tt re3ss re3tt dist-dev dist-held; do
  echo "== $s"; python3 scripts/eval/flips.py --cases "$2/$s" --base "$1/$s.json" --new "$2/$s.json"; diffs "$1/$s.json" "$2/$s.json"
done
for s in or-bank or-telecom or-cb1 or-cb2 itbench sregym; do
  echo "== $s"; python3 scripts/eval/flips.py --cases "$4/$s" --base "$3/$s.json" --new "$4/$s.json"; diffs "$3/$s.json" "$4/$s.json"
done
