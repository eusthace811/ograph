#!/usr/bin/env python3
"""Compare a candidate's RCAEval run with base, as docs/evidence/detectors.txt asks.

Prints chain AC@1 overall and held-out for both, every case that flips at rank 1, the exact
two-sided sign test on the flips, whether the results and event dumps are identical, and the
events that differ by signal. With --wrong, also the same-second TRACE_SLOW ties in the cases
base gets wrong.

Usage: detector_compare.py BASE.json CAND.json [--events BASE_EVENTS CAND_EVENTS]
"""
import argparse, collections, json, math

def ties(rows):
    at = collections.defaultdict(set)
    for app, t, sig, *_ in rows:
        if sig == "TRACE_SLOW":
            at[t[:19]].add(app)
    return sum(len(a) >= 2 for a in at.values())

ap = argparse.ArgumentParser()
ap.add_argument("base"); ap.add_argument("cand"); ap.add_argument("--events", nargs=2)
a = ap.parse_args()
B, C = json.load(open(a.base)), json.load(open(a.cand))
labels = B["labels"]
top = lambda R, c: (R["results"][c].get("chain") or [None])[0]
for name, R in (("base", B), ("cand", C)):
    ok = [c for c in labels if top(R, c) == labels[c]["root"]]
    held = [c for c in ok if labels[c]["rep"] != 1]
    print(f"{name}: chain AC@1 {len(ok)}/{len(labels)} overall, {len(held)}/{sum(l['rep'] != 1 for l in labels.values())} held-out")
right = [c for c in labels if top(B, c) != labels[c]["root"] and top(C, c) == labels[c]["root"]]
wrong = [c for c in labels if top(B, c) == labels[c]["root"] and top(C, c) != labels[c]["root"]]
for kind, cs in (("newly right", right), ("newly wrong", wrong)):
    for c in cs:
        print(f"  {kind}: {c} rep {labels[c]['rep']} root {labels[c]['root']}: {top(B, c)} -> {top(C, c)}")
n, k = len(right) + len(wrong), min(len(right), len(wrong))
p = min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n) if n else 1.0
print(f"flips: {len(right)} newly right, {len(wrong)} newly wrong, sign test p = {p:.3f}")
moved = [c for c in labels if B["results"][c].get("chain") != C["results"][c].get("chain")]
print(f"cases whose top-5 chain ranking changed: {len(moved)}")
if a.events:
    EB, EC = (json.load(open(f)) for f in a.events)
    print("event dumps identical" if EB == EC else "event dumps differ")
    diff = collections.Counter()
    for c in EB:
        sb, sc = collections.Counter(map(tuple, EB[c])), collections.Counter(map(tuple, EC[c]))
        for r in (sb - sc).elements():
            diff[(r[2], "only base")] += 1
        for r in (sc - sb).elements():
            diff[(r[2], "only cand")] += 1
    for (sig, side), m in sorted(diff.items()):
        print(f"  {sig} {side}: {m}")
    missed = [c for c in labels if top(B, c) != labels[c]["root"]]
    print(f"same-second TRACE_SLOW ties: base {sum(map(ties, EB.values()))}, cand {sum(map(ties, EC.values()))};"
          f" in the {len(missed)} cases base gets wrong: base {sum(ties(EB[c]) for c in missed)}, cand {sum(ties(EC[c]) for c in missed)}")
