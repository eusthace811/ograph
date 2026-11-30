#!/usr/bin/env bash
# precision_run.sh for the suites it does not cover: OpenRCA's four systems, ITBench-Lite and
# SREGym's fault cases (docs/evidence/precision/gateway.txt).
# Usage: [SET=key=value] gateway_extra.sh BIN WORK [--reuse]
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); WORK=$2; REUSE=${3:-}
mkdir -p "$WORK"
for pair in or-bank:data/openrca-bank-cases or-telecom:data/openrca-telecom-cases \
            or-cb1:data/openrca-market-cloudbed-1-cases or-cb2:data/openrca-market-cloudbed-2-cases \
            itbench:data/itbench-cases sregym:data/sregym-cases; do
  name=${pair%%:*}; src=${pair#*:}
  if [ ! -d "$WORK/$name" ]; then
    python3 scripts/eval/mirror_cases.py --cases "$src" --out "$WORK/$name" >/dev/null
    # Some exports name the catalog in a worktree that is gone; the same fixture is in data/.
    sed -i '' -E "s#path = \".*/data/fixtures/#path = \"$(pwd)/data/fixtures/#" "$WORK/$name"/*/.ograph/config.toml
  fi
  python3 scripts/eval/rcaeval_score.py --bin "$BIN" --cases "$WORK/$name" --modes chain --jobs "${JOBS:-4}" $REUSE ${SET:+--set "$SET"} --out "$WORK/$name.json" > "$WORK/$name-score.txt"
  echo "$name $(grep -m1 '| chain |' "$WORK/$name-score.txt")"
done
