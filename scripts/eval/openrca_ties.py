#!/usr/bin/env python3
"""How often ograph's top chains tie on an OpenRCA system: per case, the number of ranked
applications whose score equals rank 1's (to 1e-9), and where the labelled component ranks
among all of them (`--top 100`). Also: whether the label is among the applications tied at the top,
and how often it would be rank 1 if those ties went to the latest root onset instead of the
earliest (the chain rank's tie order is breadth, then earlier onset). Reads harvested stores only.

Usage: openrca_ties.py --bin target/base/ograph --cases target/openrca-telecom [--mode chain]
"""
import argparse, concurrent.futures as cf, json, pathlib, statistics, subprocess

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--cases", required=True)
ap.add_argument("--mode", default="chain"); ap.add_argument("--jobs", type=int, default=6)
a = ap.parse_args()
binp, root = str(pathlib.Path(a.bin).resolve()), pathlib.Path(a.cases)
labels = json.loads((root / "labels.json").read_text())


def one(cid):
    p = subprocess.run([binp, "chains", labels[cid]["incident"], "--json", "--top", "100", "--rank", a.mode],
                       cwd=root / cid, capture_output=True, text=True)
    apps = json.loads(p.stdout)["apps"] if p.stdout.strip() else []
    if not apps:
        return 0, None, 0, False, False
    top = [x for x in apps if abs(x["score"] - apps[0]["score"]) < 1e-9]
    names = [x["app"] for x in apps]
    want = labels[cid]["root"]
    latest = max(top, key=lambda x: x["chain"]["root"]["at_ms"])["app"]
    return len(top), (names.index(want) + 1 if want in names else None), len(apps), want in {x["app"] for x in top}, latest == want


with cf.ThreadPoolExecutor(a.jobs) as ex:
    res = list(ex.map(one, sorted(labels)))
n = len(res)
print(f"{a.mode}: {n} cases; rank 1 tied with at least one other application in {sum(r[0] > 1 for r in res)}; "
      f"median tied at the top {statistics.median(r[0] for r in res)}; median applications ranked {statistics.median(r[2] for r in res)}; "
      f"label ranked at all {sum(r[1] is not None for r in res)}, label's median rank {statistics.median([r[1] for r in res if r[1]] or [0])}; "
      f"label among the tied top {sum(r[3] for r in res)}; rank 1 if ties went to the latest onset {sum(r[4] for r in res)} (AC@1 {sum(r[4] for r in res) / n:.2f})")
