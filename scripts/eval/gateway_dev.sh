#!/usr/bin/env bash
# The gateway lane's dev split, RE2-TT rep 1, for M, G and MG (docs/evidence/precision/gateway.txt).
# It needs the lane build, 835a11b: later builds refuse tie_break=magnitude, which became the
# default on a wide entry (`[correlation] wide_entry`).
# Usage: gateway_dev.sh BIN WORK BASE_JSON
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; D=$2; BASE=$3
[ -d "$D/def/re2tt" ] || python3 scripts/eval/opt_in_dev.py --cases data/rcaeval-tt --out "$D/def/re2tt" >/dev/null
[ -d "$D/g/re2tt" ] || python3 scripts/eval/opt_in_dev.py --cases data/rcaeval-tt --out "$D/g/re2tt" --set detect.call_gap=true >/dev/null
score() { python3 scripts/eval/rcaeval_score.py --bin "$BIN" --modes chain --jobs "${JOBS:-4}" "$@" > /dev/null; }
score --cases "$D/def/re2tt" --out "$D/def.json"
score --cases "$D/def/re2tt" --reuse --set tie_break=magnitude --out "$D/m.json"
score --cases "$D/g/re2tt" --out "$D/g.json"
score --cases "$D/g/re2tt" --reuse --set tie_break=magnitude --out "$D/mg.json"
for x in def m g mg; do
  echo "== $x"
  python3 scripts/eval/flips.py --cases "$D/def/re2tt" --base "$BASE" --new "$D/$x.json"
done
