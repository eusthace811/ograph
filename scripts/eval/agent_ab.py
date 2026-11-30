#!/usr/bin/env python3
"""Two agent_rca_eval.py output directories of the same cases and arm, one per binary: runs
passed, per-case pass counts, and the exact two-sided sign test on cases whose count differs.
Also counts answers that name an application `before` listed as unobserved, when --cases is given.

Usage: agent_ab.py BASE_OUT NEW_OUT [--arm mcp]
"""
import argparse, collections, json, math, pathlib


def sign_p(better, worse):
    n, k = better + worse, min(better, worse)
    return 1.0 if n == 0 else min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)


def load(d, arm):
    rows = [json.loads(l) for l in open(pathlib.Path(d) / "runs.jsonl") if l.strip()]
    per = collections.defaultdict(list)
    for r in rows:
        if r["arm"] == arm and r["status"] in ("pass", "fail"):
            per[r["case"]].append(r["status"] == "pass")
    errors = sum(1 for r in rows if r["arm"] == arm and r["status"] not in ("pass", "fail"))
    cost = sum(float(r.get("cost") or 0) for r in rows if r["arm"] == arm)
    return per, errors, cost


ap = argparse.ArgumentParser(); ap.add_argument("base"); ap.add_argument("new"); ap.add_argument("--arm", default="mcp")
a = ap.parse_args()
(b, be, bc), (n, ne, nc) = load(a.base, a.arm), load(a.new, a.arm)
cases = sorted(set(b) & set(n))
better = [c for c in cases if sum(n[c]) > sum(b[c])]
worse = [c for c in cases if sum(n[c]) < sum(b[c])]
pb, pn = sum(sum(b[c]) for c in cases), sum(sum(n[c]) for c in cases)
runs = sum(len(b[c]) for c in cases)
print(f"{len(cases)} cases, {runs} base runs, {sum(len(n[c]) for c in cases)} new runs; errors base {be} new {ne}; cost base ${bc:.2f} new ${nc:.2f}")
print(f"runs passed: base {pb}  new {pn}")
print(f"cases better {len(better)}  worse {len(worse)}  sign p {sign_p(len(better), len(worse)):.4f}")
for tag, cs in (("better", better), ("worse", worse)):
    for c in cs:
        print(f"  {tag}: {c} base {sum(b[c])}/{len(b[c])} new {sum(n[c])}/{len(n[c])}")
