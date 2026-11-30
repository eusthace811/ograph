#!/usr/bin/env bash
# Gate (c) of docs/evidence/precision/against.txt: Haiku, mcp arm, 1 run per case, the branch
# with `against` off (BASE) and on (CAND), on the distractor held suite (--sample 60) and RE2-OB
# reps 2-3 (60 cases). Usage: against_agent.sh BASE CAND OUT
set -euo pipefail
cd "$(dirname "$0")/../.."
BASE=$1; CAND=$2; OUT=$3
A="--arms mcp --runner claude --model claude-haiku-5-5 --runs 1 --parallel 4 --run-budget 0.5"
mkdir -p "$OUT"
for b in base:$BASE cand:$CAND; do
  n=${b%%:*}; bin=${b#*:}
  python3 scripts/eval/agent_rca_eval.py --bin "$bin" --cases target/distractors-held --sample 60 $A --out "$OUT/dist-$n" > "$OUT/dist-$n.txt" 2>&1 &
  python3 scripts/eval/agent_rca_eval.py --bin "$bin" --cases data/rcaeval-cases --reps 2,3 $A --out "$OUT/re2ob-$n" > "$OUT/re2ob-$n.txt" 2>&1
  wait
done
for s in dist re2ob; do
  python3 - "$OUT/$s-base/runs.jsonl" "$OUT/$s-cand/runs.jsonl" "$s" <<'EOF'
import json, sys
rows = [[json.loads(l) for l in open(f)] for f in sys.argv[1:3]]
scored = [[r for r in rs if r["status"] in ("pass", "fail")] for rs in rows]
cost = [sum(r.get("cost", 0) for r in rs) for rs in rows]
p = [sum(r["status"] == "pass" for r in rs) for rs in scored]
print(f"{sys.argv[3]}: base {p[0]}/{len(scored[0])} passed, cand {p[1]}/{len(scored[1])}; voided base {len(rows[0]) - len(scored[0])} cand {len(rows[1]) - len(scored[1])}; "
      f"cost ${cost[0]:.2f} + ${cost[1]:.2f}; {'PASS' if p[1] >= p[0] else 'FAIL'}")
EOF
done
