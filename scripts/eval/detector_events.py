#!/usr/bin/env python3
"""Dump every signal event of each harvested RCAEval case, and count same-second TRACE_SLOW ties.

A tie is one (case, second) at which TRACE_SLOW fires on two or more applications. The dump is
what docs/evidence/detectors.txt compares to call two binaries' events byte-identical.

Usage: detector_events.py --bin target/release/ograph --cases data/rcaeval-cases --out FILE
"""
import argparse, collections, concurrent.futures as cf, json, pathlib, subprocess

Q = ('SELECT ?app ?at ?sig ?v ?m WHERE { ?e evt:on ?a . ?a ops:name ?app . ?e evt:at ?at . '
     '?e evt:signal ?sig . OPTIONAL { ?e evt:value ?v } OPTIONAL { ?e evt:metric ?m } }')

def events(binp, case):
    out = subprocess.run([binp, "sparql", "--json", Q], cwd=case, capture_output=True, text=True, check=True).stdout
    return sorted(tuple(r) for r in json.loads(out)["rows"])

ap = argparse.ArgumentParser()
ap.add_argument("--bin", required=True); ap.add_argument("--cases", required=True); ap.add_argument("--out", required=True)
a = ap.parse_args()
binp = str(pathlib.Path(a.bin).resolve())
cases = sorted(p for p in pathlib.Path(a.cases).iterdir() if (p / ".ograph" / "store.redb").exists())
with cf.ThreadPoolExecutor(6) as ex:
    dump = dict(zip((c.name for c in cases), ex.map(lambda c: events(binp, c), cases)))
ties, slow = 0, 0
for rows in dump.values():
    at = collections.defaultdict(set)
    for app, t, sig, *_ in rows:
        if sig == "TRACE_SLOW":
            slow += 1
            at[t[:19]].add(app)
    ties += sum(len(apps) >= 2 for apps in at.values())
pathlib.Path(a.out).write_text(json.dumps(dump, indent=0, sort_keys=True))
print(f"{len(dump)} cases, {sum(map(len, dump.values()))} events, {slow} TRACE_SLOW, {ties} same-second TRACE_SLOW ties")
