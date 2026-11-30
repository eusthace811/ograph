#!/usr/bin/env python3
"""OpenRCA's time and component criteria on harvested OpenRCA cases.

OpenRCA (main/evaluate.py) grades a predicted root-cause time as right when it is within 60 s of
the labelled one, and a component when it equals the labelled name. Here the prediction is the
rank-1 chain of `ograph chains INC --json --top 1 --rank MODE`: its application is the component
and its root event's start (`chain.root.at_ms`) the time. Reports, per mode: component (rank-1
application equals the label), onset (root event within 60 s of the label), and both, which is
OpenRCA's task_5-style answer (time and component) for one failure. Also the median distance
from the label to the rank-1 root event.

Run after rcaeval_score.py has harvested the cases (it reads the stores only).

Usage: openrca_onset.py --bin target/base/ograph --cases target/openrca-bank [--modes chain,propagation] [--jobs 6] [--out FILE]
"""
import argparse, concurrent.futures as cf, json, pathlib, statistics, subprocess

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--cases", required=True)
ap.add_argument("--modes", default="chain,propagation"); ap.add_argument("--jobs", type=int, default=6)
ap.add_argument("--tolerance", type=int, default=60); ap.add_argument("--out", default=None)
a = ap.parse_args()
binp, root = str(pathlib.Path(a.bin).resolve()), pathlib.Path(a.cases)
labels = json.loads((root / "labels.json").read_text())


def one(cid, mode):
    p = subprocess.run([binp, "chains", labels[cid]["incident"], "--json", "--top", "1", "--rank", mode],
                       cwd=root / cid, capture_output=True, text=True)
    apps = json.loads(p.stdout)["apps"] if p.stdout.strip() else []
    if not apps:
        return None
    return {"app": apps[0]["app"], "root_ms": apps[0]["chain"]["root"]["at_ms"], "kind": apps[0]["chain"]["root"]["kind"]}


results = {}
for mode in a.modes.split(","):
    cids = sorted(labels)
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        got = dict(zip(cids, ex.map(lambda c: one(c, mode), cids)))
    rows = []
    for cid in cids:
        lab, g = labels[cid], got[cid]
        comp = bool(g) and g["app"] == lab["root"]
        delta = (g["root_ms"] / 1000 - lab["inject"]) if g else None
        onset = delta is not None and abs(delta) <= a.tolerance
        rows.append((comp, onset, delta))
        results.setdefault(cid, {})[mode] = dict(g or {}, delta_s=delta, component=comp, onset=onset)
    n = len(rows)
    deltas = [d for _, _, d in rows if d is not None]
    print(f"{mode}: {n} cases; component {sum(r[0] for r in rows) / n:.2f}, onset within {a.tolerance} s "
          f"{sum(r[1] for r in rows) / n:.2f}, both {sum(r[0] and r[1] for r in rows) / n:.2f}; "
          f"rank-1 root minus label: median {statistics.median(deltas):.0f} s, "
          f"within 300 s {sum(abs(d) <= 300 for d in deltas) / n:.2f}, after the label {sum(d > 0 for d in deltas) / n:.2f}; "
          f"no chain {n - len(deltas)}")
if a.out:
    pathlib.Path(a.out).write_text(json.dumps(results, indent=1))
