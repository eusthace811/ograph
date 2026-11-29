#!/usr/bin/env python3
"""Cases whose root-cause application sends no telemetry (docs/evidence/precision.txt, coverage
lane): a copy of each case without the root's metric columns, log lines and spans, as when its
instrumentation is broken. Labels, catalog and incident are unchanged, so the root is still in
the incident's scope and the answer is still the root.

Usage: blind_cases.py --cases data/rcaeval-cases --out target/blind-ob [--reps 1]
"""
import argparse, csv, json, pathlib, shutil

ap = argparse.ArgumentParser()
ap.add_argument("--cases", required=True); ap.add_argument("--out", required=True); ap.add_argument("--reps", default="1")
a = ap.parse_args()
src, out = pathlib.Path(a.cases), pathlib.Path(a.out)
reps = {int(r) for r in a.reps.split(",")}
labels = {k: v for k, v in json.loads((src / "labels.json").read_text()).items() if v["rep"] in reps}
out.mkdir(parents=True, exist_ok=True)
for cid, lab in sorted(labels.items()):
    d, o = src / cid, out / cid
    (o / ".ograph").mkdir(parents=True, exist_ok=True)
    shutil.copy(d / ".ograph" / "config.toml", o / ".ograph" / "config.toml")
    root = lab["root"]
    names = {root}
    if (d / "ownership.jsonl").exists():
        for line in open(d / "ownership.jsonl"):
            r = json.loads(line)
            if r.get("app") == root and r.get("alias"):
                names.add(r["alias"])
    for f in d.iterdir():
        if not f.is_file():
            continue
        if f.name == "metrics.csv":
            rows = list(csv.reader(open(f)))
            keep = [i for i, h in enumerate(rows[0]) if h.split("_", 1)[0] not in names]
            with open(o / f.name, "w", newline="") as w:
                csv.writer(w).writerows([[r[i] for i in keep] for r in rows])
        elif f.name in ("logs.jsonl", "traces.jsonl"):
            with open(o / f.name, "w") as w:
                for line in open(f):
                    if json.loads(line).get("service") not in names:
                        w.write(line)
        else:
            shutil.copy(f, o / f.name)
(out / "labels.json").write_text(json.dumps(labels, indent=1))
print(f"{len(labels)} cases in {out}")
