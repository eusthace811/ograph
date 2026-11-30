#!/usr/bin/env python3
"""Export checks for OpenRCA cases (docs/evidence/precision/openrca.txt, check 1).

Per case: `ograph harvest --json` quarantines nothing and reports no degraded batch; the case's
files are only the exported ones; incidents.json and .ograph/config.toml name neither the
labelled component, nor its reason, nor its time; and the labelled component is a catalog
component, so ograph can rank it at all.

Usage: openrca_check.py --bin target/base/ograph --cases target/openrca-bank [--jobs 6]
"""
import argparse, concurrent.futures as cf, json, pathlib, re, subprocess

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--cases", required=True); ap.add_argument("--jobs", type=int, default=6)
a = ap.parse_args()
binp, root = str(pathlib.Path(a.bin).resolve()), pathlib.Path(a.cases)
labels = json.loads((root / "labels.json").read_text())
FILES = {"incidents.json", "metrics.csv", "logs.jsonl", "traces.jsonl", ".ograph"}


def one(cid):
    d, lab, bad = root / cid, labels[cid], []
    p = subprocess.run([binp, "harvest", "--json"], cwd=d, capture_output=True, text=True)
    batches = json.loads(p.stdout) if p.stdout.strip() else []
    q = sum(len(b["quarantined"]) for b in batches)
    deg = [x for b in batches for x in b["degraded"]]
    if p.returncode or q or deg:
        bad.append(f"harvest rc {p.returncode}, {q} quarantined, degraded {deg[:2]}")
    extra = {f.name for f in d.iterdir()} - FILES
    if extra:
        bad.append(f"unexpected files {sorted(extra)}")
    meta = (d / "incidents.json").read_text() + (d / ".ograph" / "config.toml").read_text()
    for k in ("root", "fault", "datetime_utc8"):
        if re.search(r"(?<![\w-])" + re.escape(str(lab[k])) + r"(?![\w-])", meta):
            bad.append(f"{k} {lab[k]!r} appears in incidents.json or config.toml")
    cat = re.search(r'kind = "catalog"\npath = "([^"]+)"', meta).group(1)
    names = set(re.findall(r"^  name: (\S+)$", (pathlib.Path(cat) / "catalog-info.yaml").read_text(), re.M))
    return cid, bad, lab["root"] in names


with cf.ThreadPoolExecutor(a.jobs) as ex:
    res = list(ex.map(one, sorted(labels)))
fails = [(c, b) for c, b, _ in res if b]
missing = sorted({labels[c]["root"] for c, _, inc in res if not inc})
print(f"{len(res)} cases: {len(res) - len(fails)} pass, {len(fails)} fail; labelled components not in the catalog: {missing or 'none'}")
for c, b in fails[:10]:
    print(" ", c, "; ".join(b))
