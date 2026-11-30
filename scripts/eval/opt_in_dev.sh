#!/usr/bin/env bash
# The dev split (rep 1 of RE2-OB, RE2-SS, RE2-TT; distractors seed 2026) with settings on, for
# the opt-in lane (docs/evidence/precision/opt-in.txt): a fresh harvest per case, then flips.py
# against the baseline. Extra rcaeval_score.py arguments (--reuse, --set k=v) follow SETS.
# REUSE_MIRROR=1 keeps existing mirrors and stores; TAG names the result files.
# Usage: opt_in_dev.sh BIN WORK "section.key=value ..." [rcaeval_score.py args]
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); WORK=$2; SETS=$3; shift 3
[ -d target/distractors-dev ] || python3 examples/distractors/generate.py --seed 2026 --per-type 7 --out target/distractors-dev >/dev/null
args=(); for kv in $SETS; do args+=(--set "$kv"); done
for pair in re2ob:data/rcaeval-cases re2ss:data/rcaeval-ss re2tt:data/rcaeval-tt dist-dev:target/distractors-dev; do
  name=${pair%%:*}; src=${pair#*:}
  [ "${REUSE_MIRROR:-}" = 1 ] && [ -d "$WORK/$name" ] || python3 scripts/eval/opt_in_dev.py --cases "$src" --out "$WORK/$name" ${args[@]+"${args[@]}"} >/dev/null
  python3 scripts/eval/rcaeval_score.py --bin "$BIN" --cases "$WORK/$name" --modes chain --jobs "${JOBS:-4}" "$@" --out "$WORK/$name${TAG:+-$TAG}.json" > "$WORK/$name${TAG:+-$TAG}-score.txt"
  echo "== $name"; python3 scripts/eval/flips.py --cases "$WORK/$name" --base "target/prec-base/$name.json" --new "$WORK/$name${TAG:+-$TAG}.json"
done
