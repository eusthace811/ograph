#!/usr/bin/env python3
"""Which cases the gateway lane's scope rule activates on, from topology alone.

For every case store under each --cases directory: the incident's application and how many
applications it depends on directly (ops:dependsOn), and whether that is at least --min.
Reads harvested stores only; scores nothing. docs/evidence/precision/gateway.txt.

Usage: gateway_scope.py --bin OGRAPH [--min 20] NAME=DIR [NAME=DIR ...]
"""
import argparse, json, subprocess, sys
from pathlib import Path

QUERY = """SELECT ?app (COUNT(DISTINCT ?y) AS ?n) WHERE {
  ?inc a inc:Incident ; evt:on ?app . OPTIONAL { ?app ops:dependsOn ?y . FILTER(?y != ?app) } } GROUP BY ?app"""


def census(bin_: str, case: Path):
    out = subprocess.run([bin_, "--root", str(case), "--json", "sparql", QUERY], capture_output=True, text=True, check=True).stdout
    return [(app.rsplit("/", 1)[-1], int(n)) for app, n in json.loads(out)["rows"]]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--min", type=int, default=20)
    ap.add_argument("suites", nargs="+")
    a = ap.parse_args()
    for spec in a.suites:
        name, d = spec.split("=", 1)
        cases = sorted(p for p in Path(d).iterdir() if (p / ".ograph" / "store.redb").exists())
        active, apps = [], {}
        for c in cases:
            for app, n in census(a.bin, c):
                apps.setdefault((app, n), 0)
                apps[(app, n)] += 1
                if n >= a.min:
                    active.append(c.name)
        per = ", ".join(f"{app} {n} deps x{k}" for (app, n), k in sorted(apps.items(), key=lambda x: -x[0][1]))
        print(f"{name}: {len(cases)} cases, active on {len(set(active))}. incident applications: {per}")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
