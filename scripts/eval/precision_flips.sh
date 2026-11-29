#!/usr/bin/env bash
# flips.py on every precision suite of WORK against a baseline WORK, and how many top-5 lists differ.
# Usage: precision_flips.sh BASE_WORK WORK
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE=$1; WORK=$2
for s in re2ob re2ss re2tt re3ob re1ob re1ss re1tt re3ss re3tt dist-dev dist-held; do
  r=$(python3 scripts/eval/flips.py --cases "$WORK/$s" --base "$BASE/$s.json" --new "$WORK/$s.json" | tail -1)
  d=$(python3 -c '
import json, sys
a, b = (json.load(open(f))["results"] for f in sys.argv[1:])
print(sum((a.get(k, {}).get("chain") or [])[:5] != (b.get(k, {}).get("chain") or [])[:5] for k in set(a) | set(b)))' "$BASE/$s.json" "$WORK/$s.json")
  echo "$s  $r  top-5 lists differ $d"
done
