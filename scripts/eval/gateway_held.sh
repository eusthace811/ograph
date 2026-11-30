#!/usr/bin/env bash
# The gateway lane's held-out look for MG (docs/evidence/precision/gateway.txt): RE2-TT reps 2-3,
# RE3-TT and RE1-TT, fresh harvest with [detect] call_gap = true, chains with the magnitude
# tie-break (the default on a wide entry since the lane merged; the lane ran
# --set tie_break=magnitude on 835a11b), flips against the baseline build's fresh run.
# Usage: gateway_held.sh BIN WORK BASE_DIR   (BASE_DIR holds re2tt.json, re3tt.json, re1tt.json)
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$1; D=$2; BASE=$3
for spec in re2tt:data/rcaeval-tt:2,3 re3tt:data/rcaeval-re3tt:1,2,3,4,5,6 re1tt:data/rcaeval-re1tt:1,2,3,4,5; do
  IFS=: read -r name src reps <<< "$spec"
  [ -d "$D/$name" ] || python3 scripts/eval/opt_in_dev.py --cases "$src" --out "$D/$name" --reps "$reps" --set detect.call_gap=true >/dev/null
  python3 scripts/eval/rcaeval_score.py --bin "$BIN" --cases "$D/$name" --modes chain --jobs "${JOBS:-4}" --out "$D/$name.json" > "$D/$name-score.txt"
  echo "== $name"
  python3 scripts/eval/flips.py --cases "$D/$name" --base "$BASE/$name.json" --new "$D/$name.json"
done
