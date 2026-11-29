"""Keeps only one part of the k8s events lane's ITBench split in a mirrored case directory's
labels.json, so rcaeval_score.py harvests and scores only those cases: dev (odd scenario number)
or held (even). The split is docs/evidence/precision/k8s-events.txt's.

Usage: k8s_events_split.py --cases target/itb-k8s-dev --part dev
"""
import argparse, json, pathlib

ap = argparse.ArgumentParser(); ap.add_argument("--cases", required=True); ap.add_argument("--part", choices=["dev", "held"], required=True)
a = ap.parse_args()
p = pathlib.Path(a.cases) / "labels.json"
labels = json.loads(p.read_text())
keep = {c: l for c, l in labels.items() if (int(l["scenario"].split("-")[1]) % 2 == 1) == (a.part == "dev")}
p.write_text(json.dumps(keep, indent=1))
print(f"{len(keep)} of {len(labels)} cases kept ({a.part})")
