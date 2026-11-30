#!/usr/bin/env bash
# The forbidden-blame numbers of docs/evidence/precision/against.txt, part 1: baseline chains on
# the distractor, blind and SREGym suites, and every agent run on record.
# Usage: blame_record.sh MAIN_TARGET LOCAL_TARGET
# MAIN_TARGET holds prec/base, blind/{ob,ss} and distractors-dev; LOCAL_TARGET holds the baseline's
# sregym_score.py --out (sregym-base.json) and rcaeval_score.py --out of the blind suites
# (blind-ob-base.json, blind-ss-base.json).
set -euo pipefail
cd "$(dirname "$0")/../.."
M=$1; L=$2; D=docs/evidence; B="python3 scripts/eval/blame_metrics.py"
echo "Baseline chains (rank 1)"
$B --chain "$M/prec/base/dist-dev.json" --chain "$M/prec/base/dist-held.json" --chain "$L/sregym-base.json" \
   --blind-chain "$L/blind-ob-base.json" --blind-chain "$L/blind-ss-base.json"
echo; echo "Agent runs on record (the reply's ROOT line; leak and error runs dropped)"
$B --labels "$M/distractors-dev" --labels data/rcaeval-cases --labels data/rcaeval-tt \
   --runs $D/distractor-haiku/runs.jsonl --runs $D/agent-rca/runs.jsonl --runs $D/agent-rca-haiku/runs.jsonl \
   --runs $D/agent-rca-guidance/runs.jsonl --runs $D/agent-rca-guidance-haiku/runs.jsonl \
   --runs $D/precision/coverage/ctl-ob-base-runs.jsonl --runs $D/precision/coverage/ctl-ob-cand-runs.jsonl \
   --runs $D/precision/coverage/ctl-tt-base-runs.jsonl --runs $D/precision/coverage/ctl-tt-cand-runs.jsonl
echo; echo "Agent runs on the blind suites (blind case ids repeat RCAEval's, so they are scored on their own)"
$B --blind "$M/blind/ob" --blind "$M/blind/ss" \
   --runs $D/precision/coverage/blind-ob-base-runs.jsonl --runs $D/precision/coverage/blind-ob-cand-runs.jsonl \
   --runs $D/precision/coverage/blind-ss-base-runs.jsonl --runs $D/precision/coverage/blind-ss-cand-runs.jsonl
