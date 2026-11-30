#!/usr/bin/env python3
"""Per case, whether chain rank 1 and the top 5 of two rcaeval_score.py --out files agree, over
the cases both hold: the check that a build reproduces an earlier run case by case, not only in
its totals. Lists each case that differs.

Usage: rank_diff.py A.json B.json
"""
import json, sys

a, b = (json.load(open(f))["results"] for f in sys.argv[1:3])
both = sorted(set(a) & set(b))
chain = lambda r, c: r[c].get("chain") or []
rank1 = [c for c in both if chain(a, c)[:1] != chain(b, c)[:1]]
top5 = [c for c in both if chain(a, c)[:5] != chain(b, c)[:5]]
for c in top5:
    print(f"  {c}: {chain(a, c)[:5]} vs {chain(b, c)[:5]}{'  (rank 1)' if c in rank1 else ''}")
print(f"{len(both)} cases in both ({len(set(a) ^ set(b))} in one only): rank 1 differs {len(rank1)}, top 5 differs {len(top5)}")
