#!/usr/bin/env python3
"""Blast gate (docs/evidence/precision/graph-history.txt, part 2), on harvested stores.

Per case: `blast ROOT --at INC` for the labelled root. 2a: the applications in `affected` equal
the dependents of the root that `before INC --window 30m --depth 8` lists with an event other
than OPERATOR_ACTION; dependents outside before's scope are counted, not compared. 2b: with
labels that list `callers` (the distractor suites), each of them is in `affected`. Also checks
that `affected` and `topology_only` partition `dependents`.

Usage: blast_gate.py --bin BIN --cases WORK/SUITE [--jobs 6]
"""
import argparse, json, pathlib, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

def og(binp, root, *x):
    r = subprocess.run([binp, "--root", str(root), "--json", *x], capture_output=True, text=True)
    if r.returncode not in (0, 1):
        raise RuntimeError(f"{' '.join(x[:2])} in {root}: rc {r.returncode}: {r.stderr.strip()[-300:]}")
    return json.loads(r.stdout) if r.stdout.strip() else None

def one(binp, root, l):
    b = og(binp, root, "blast", l["root"], "--at", l["incident"])
    deps = {a for a, _ in b["dependents"]}
    affected = {x["app"] for x in b["affected"]}
    topo = {a for a, _ in b["topology_only"]}
    out = {"dependents": len(deps), "affected": len(affected)}
    problems = []
    if affected | topo != deps or affected & topo:
        problems.append("affected and topology_only do not partition dependents")
    bf = og(binp, root, "before", l["incident"], "--window", "30m", "--depth", "8")
    scope = {a for a, _ in bf["scope"]}
    seen = {e["app"] for e in bf["events"] if e["signal"] != "OPERATOR_ACTION"}
    out["outside_scope"] = len(deps - scope)
    want = deps & scope & seen
    if affected & scope != want:
        problems.append({"2a": {"want": sorted(want), "got": sorted(affected & scope)}})
    if "callers" in l:
        missing = set(l["callers"]) - affected
        out["callers"] = len(l["callers"])
        if missing:
            problems.append({"2b": sorted(missing)})
    return out, problems

def main():
    ap = argparse.ArgumentParser(); ap.add_argument("--bin", required=True); ap.add_argument("--cases", required=True); ap.add_argument("--jobs", type=int, default=6)
    a = ap.parse_args()
    binp, cases = str(pathlib.Path(a.bin).resolve()), pathlib.Path(a.cases).resolve()
    labels = json.loads((cases / "labels.json").read_text())
    with ThreadPoolExecutor(a.jobs) as ex:
        results = dict(zip(sorted(labels), ex.map(lambda cid: one(binp, cases / cid, labels[cid]), sorted(labels))))
    tot = {"cases": len(results)}
    for out, _ in results.values():
        for k, v in out.items():
            tot[k] = tot.get(k, 0) + v
    bad = {cid: p for cid, (_, p) in results.items() if p}
    tot["cases_with_problems"] = len(bad)
    tot["2a_diffs"] = sum(any(isinstance(x, dict) and "2a" in x for x in p) for p in bad.values())
    tot["2b_cases_missing_callers"] = sum(any(isinstance(x, dict) and "2b" in x for x in p) for p in bad.values())
    print(json.dumps(tot))
    for cid, p in sorted(bad.items()):
        print("PROBLEM", cid, json.dumps(p))
    sys.exit(1 if bad else 0)

if __name__ == "__main__":
    main()
