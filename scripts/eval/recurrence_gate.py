#!/usr/bin/env python3
"""Recurrence gate (docs/evidence/precision/graph-history.txt, part 1): `similar`'s
`changed_since` against the source files.

Distractor mode: every precedent case (type e) of a suite is copied under WORK and harvested;
each precedent incident (on the entry, other than the case's incident) gets its best chain
rooted at the label's distractor_app accepted. Demo mode: the demo copy given as --demo gets
INC-4120 -> ledger-db, INC-4388 -> checkout and INC-4501 -> search-api accepted. Then every
`similar` entry with an accepted cause must list exactly the deployments and config changes
that deployments.jsonl and config.jsonl give on its cause applications, from its resolved time
(or its opening plus window_s) up to this incident's opening; an entry without one must have
no changed_since.

Usage: recurrence_gate.py --bin BIN --cases SUITE --out WORK
       recurrence_gate.py --bin BIN --demo DEMO_COPY
"""
import argparse, json, pathlib, shutil, subprocess, sys
from datetime import datetime, timezone

WINDOW_S = 1800

def records(path):
    if not path.exists():
        return []
    text = path.read_text().strip()
    return json.loads(text) if text.startswith("[") else [json.loads(l) for l in text.splitlines() if l.strip()]

def iso(t):
    return datetime.fromtimestamp(t, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")

def runner(binp, root):
    def og(*x, ok=(0,)):
        r = subprocess.run([binp, "--root", str(root), "--json", *x], capture_output=True, text=True)
        if r.returncode not in ok:
            sys.exit(f"ograph {' '.join(x[:2])} in {root} failed (rc {r.returncode}): {r.stderr.strip()[-300:]}")
        return json.loads(r.stdout) if r.stdout.strip() else None
    return og

def accept(og, incident, app):
    rows = og("sparql", f'SELECT ?c WHERE {{ ?c corr:leadsTo ?i ; corr:rank ?r ; corr:candidateApp id:app\\/{app} . ?i inc:id "{incident}" }} ORDER BY ?r LIMIT 1', ok=(0, 1))["rows"]
    if rows:
        og("verdict", rows[0][0], "accept", "--evidence", "label", "--by", "gate")
    return bool(rows)

def check(og, root, incidents, stats):
    """Compares changed_since with the files for every incident. Returns the differences."""
    by_id = {str(i["id"]): i for i in incidents}
    deploys, configs = records(root / "deployments.jsonl"), records(root / "config.jsonl")
    diffs = []
    for inc in incidents:
        opened = inc["opened"]
        for s in og("similar", str(inc["id"]), "--top", "1000", ok=(0, 1)) or []:
            past = by_id[s["incident"].split("/")[-1].upper()]
            if not s["cause_apps"]:
                if "changed_since" in s:
                    diffs.append((inc["id"], s["incident"], "changed_since without an accepted cause"))
                continue
            stats["entries"] += 1
            start = past.get("resolved", past["opened"] + WINDOW_S)
            want = sorted([(d["at"], "DEPLOYMENT", d["service"], d["version"]) for d in deploys if d["service"] in s["cause_apps"] and start <= d["at"] < opened]
                          + [(c["at"], "CONFIG_CHANGE", c["service"], c["key"]) for c in configs if c["service"] in s["cause_apps"] and start <= c["at"] < opened])
            want = [(iso(t), sig, app, v) for t, sig, app, v in want]
            got = [(c["at"], c["signal"], c["app"], c.get("version") or c.get("key")) for c in s.get("changed_since", [])]
            stats["nonempty"] += bool(want)
            stats["changes"] += len(want)
            if "changed_since" not in s or sorted(got) != want:
                diffs.append((inc["id"], s["incident"], {"want": want, "got": got if "changed_since" in s else None}))
    return diffs

def main():
    ap = argparse.ArgumentParser(); ap.add_argument("--bin", required=True); ap.add_argument("--cases"); ap.add_argument("--out"); ap.add_argument("--demo")
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    stats = {"cases": 0, "accepted": 0, "precedents": 0, "entries": 0, "nonempty": 0, "changes": 0}
    diffs = []
    if a.demo:
        root = pathlib.Path(a.demo).resolve()
        og = runner(binp, root)
        for inc, app in [("INC-4120", "ledger-db"), ("INC-4388", "checkout"), ("INC-4501", "search-api")]:
            stats["precedents"] += 1; stats["accepted"] += accept(og, inc, app)
        stats["cases"] = 1
        diffs += check(og, root, records(root / "incidents.json"), stats)
    else:
        cases, out = pathlib.Path(a.cases).resolve(), pathlib.Path(a.out).resolve()
        labels = json.loads((cases / "labels.json").read_text())
        for cid, l in sorted(labels.items()):
            if l["distractor"] != "e":
                continue
            root = out / cid
            shutil.rmtree(root, ignore_errors=True); shutil.copytree(cases / cid, root, symlinks=True)
            (root / ".ograph" / "store.redb").unlink(missing_ok=True)
            subprocess.run([binp, "--root", str(root), "harvest"], capture_output=True, check=True)
            og = runner(binp, root)
            incidents = records(root / "incidents.json")
            entry = next(i["service"] for i in incidents if i["id"] == l["incident"])
            for i in incidents:
                if i["service"] == entry and i["id"] != l["incident"]:
                    stats["precedents"] += 1; stats["accepted"] += accept(og, i["id"], l["distractor_app"])
            stats["cases"] += 1
            diffs += check(og, root, incidents, stats)
    print(json.dumps(stats))
    for d in diffs:
        print("DIFF", json.dumps(d, default=str))
    print(f"{len(diffs)} differences")
    sys.exit(1 if diffs else 0)

if __name__ == "__main__":
    main()
