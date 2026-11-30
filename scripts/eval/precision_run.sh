#!/usr/bin/env bash
# Scores one ograph build on every labelled suite, for the precision lanes (docs/evidence/precision.txt).
# Usage: [SET=key=value] precision_run.sh BIN WORK [--reuse]
# WORK gets a mirror of each suite (stores are written there, never under data/) and one
# rcaeval_score.py --out file per suite. --reuse scores the stores already in WORK, so only
# ranking differs from the run that harvested them.
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); WORK=$2; REUSE=${3:-}
mkdir -p "$WORK"
[ -d target/distractors-dev ] || python3 examples/distractors/generate.py --seed 2026 --per-type 7 --out target/distractors-dev >/dev/null
[ -d target/distractors-held ] || python3 examples/distractors/generate.py --seed 31415 --per-type 30 --out target/distractors-held >/dev/null
for pair in re2ob:data/rcaeval-cases re2ss:data/rcaeval-ss re2tt:data/rcaeval-tt re3ob:data/rcaeval-re3ob \
            re1ob:data/rcaeval-re1ob re1ss:data/rcaeval-re1ss re1tt:data/rcaeval-re1tt re3ss:data/rcaeval-re3ss re3tt:data/rcaeval-re3tt \
            dist-dev:target/distractors-dev dist-held:target/distractors-held; do
  name=${pair%%:*}; src=${pair#*:}
  [ -d "$WORK/$name" ] || python3 scripts/eval/mirror_cases.py --cases "$src" --out "$WORK/$name" >/dev/null
  python3 scripts/eval/rcaeval_score.py --bin "$BIN" --cases "$WORK/$name" --modes chain --jobs "${JOBS:-8}" $REUSE ${SET:+--set "$SET"} --out "$WORK/$name.json" > "$WORK/$name-score.txt"
  echo "$name $(grep -m1 '| chain |' "$WORK/$name-score.txt")"
done
