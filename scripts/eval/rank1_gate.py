#!/usr/bin/env python3
"""The rank1-guidance gate (docs/evidence/rank1-guidance.txt): mcp@candidate against mcp@parent.

Reads agent_rca_eval.py's OUT/runs.jsonl of each --out, pools the cases of all of them, and per
case compares the two arms' pass rates over scored runs (pass or fail; leak and error rows are
dropped, and a case is dropped when either arm has no scored run). Prints, per suite and pooled:
AC@1 per arm and for chains, better / worse / equal with the exact two-sided sign test, the
departures from chains rank 1 and how many of them were right, and the says-hypothesis rate.
With --labels SUITE (a distractor suite), also the pass count per distractor type.

The gate passes when, pooled, the candidate is better on more cases than worse with p < 0.05,
and on no distractor type does the candidate's sum of per-case pass rates fall more than 2 below
the parent's (2 cases).

Usage: rank1_gate.py --out DIR [--out DIR ...] [--labels SUITE] [--parent mcp@parent --candidate mcp@candidate]"""
import argparse, collections, json, math, pathlib

TYPES = {"a": "chronic", "b": "deploy", "c": "alert", "d": "sparse", "e": "precedent"}


def sign_test(wins, losses):
    n, k = wins + losses, min(wins, losses)
    return 1.0 if n == 0 else min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)


def rows_of(out):
    return [json.loads(l) for l in (pathlib.Path(out) / "runs.jsonl").read_text().splitlines()]


def compare(rows, parent, candidate, labels=None):
    by = collections.defaultdict(list)
    for r in rows:
        if r["status"] in ("pass", "fail"): by[(r["arm"], r["case"])].append(r)
    cases = sorted({r["case"] for r in rows})
    rate = lambda arm, c: (sum(r["status"] == "pass" for r in by[(arm, c)]) / len(by[(arm, c)])) if by[(arm, c)] else None
    paired = [c for c in cases if rate(parent, c) is not None and rate(candidate, c) is not None]
    better = [c for c in paired if rate(candidate, c) > rate(parent, c)]
    worse = [c for c in paired if rate(candidate, c) < rate(parent, c)]
    floor = {c: by[("chains", c)][0]["root"] if by[("chains", c)] else None for c in cases}
    lines = []
    for arm in (parent, candidate, "chains"):
        rs = [r for c in paired for r in by[(arm, c)]]
        p = sum(r["status"] == "pass" for r in rs)
        line = f"  {arm:<16} {p}/{len(rs)} ({p / max(len(rs), 1):.3f})"
        if arm != "chains":
            moved = [r for r in rs if floor[r["case"]] is not None and r["root"] != floor[r["case"]]]
            line += (f"  departs from chains rank 1 on {len(moved)} runs, right on {sum(r['status'] == 'pass' for r in moved)}"
                     f"; says hypothesis {sum(r['hypothesis'] for r in rs)}/{len(rs)}; cost ${sum(r['cost'] for r in rs):.2f}")
        lines.append(line)
    lines.append(f"  {candidate} against {parent}: better on {len(better)} cases, worse on {len(worse)}, "
                 f"equal on {len(paired) - len(better) - len(worse)} (sign test p = {sign_test(len(better), len(worse)):.4f})")
    lines.append(f"  better: {' '.join(c.split('/')[1] for c in better) or '-'}")
    lines.append(f"  worse:  {' '.join(c.split('/')[1] for c in worse) or '-'}")
    worst = 0
    if labels:
        for k, name in TYPES.items():
            cs = [c for c in paired if labels[c.split("/")[1]]["distractor"] == k]
            n = {arm: sum(rate(arm, c) or 0 for c in cs) for arm in (parent, candidate, "chains")}
            fooled = {arm: sum(r["root"] == labels[c.split("/")[1]]["distractor_app"] for c in cs for r in by[(arm, c)]) for arm in (parent, candidate)}
            worst = max(worst, n[parent] - n[candidate])
            lines.append(f"  {name:<10} {parent} {n[parent]:g}, {candidate} {n[candidate]:g}, chains {n['chains']:g} of {len(cs)} cases; "
                         f"runs that named the distractor {fooled[parent]} against {fooled[candidate]}")
    return len(better), len(worse), worst, lines


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", action="append", required=True)
    ap.add_argument("--labels", action="append", default=[], help="a distractor suite whose labels.json types the cases")
    ap.add_argument("--parent", default="mcp@parent"); ap.add_argument("--candidate", default="mcp@candidate")
    a = ap.parse_args(argv)
    labels = {}
    for s in a.labels: labels.update(json.loads((pathlib.Path(s) / "labels.json").read_text()))
    pooled, worst = [], 0
    for out in a.out:
        rows = rows_of(out)
        known = [r["case"].split("/")[1] in labels for r in rows]
        if labels and any(known) and not all(known):
            raise SystemExit(f"{out}: {known.count(False)} of {len(rows)} cases are in no --labels suite, so the per-type check cannot run")
        typed = labels if labels and all(known) else None
        b, w, worst_here, lines = compare(rows, a.parent, a.candidate, typed)
        worst = max(worst, worst_here)
        print(f"{out}\n" + "\n".join(lines) + "\n")
        pooled += rows
    b, w, _, lines = compare(pooled, a.parent, a.candidate)
    print("pooled\n" + "\n".join(lines))
    p = sign_test(b, w)
    ok = b > w and p < 0.05 and worst <= 2
    print(f"\nGATE {'PASS' if ok else 'FAIL'}: better {b}, worse {w}, p = {p:.4f}; largest drop on one distractor type {worst:g} cases (limit 2)")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
