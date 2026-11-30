#!/usr/bin/env python3
"""Is `before`'s `unobserved` what the raw files say (docs/evidence/precision.txt, coverage lane)?

For each case with a store: `ograph before INC --json`, then, from the case's own metrics.csv,
logs.jsonl and traces.jsonl, the services each file has records for, as the first and last
record time of each, under the application an `alias` row of the case's ownership.jsonl
names. A scope application is expected under `unobserved[kind]` when a file of
that kind exists in the case and the application's span in it does not overlap
[incident - 10 min, incident], and under `silent` when no file's span of it does. Reports
every case where they differ.

Usage: coverage_gate.py --bin target/release/ograph --cases DIR [--cases DIR ...]
"""
import argparse, csv, json, pathlib, subprocess, sys
from datetime import datetime


def spans_metrics(f):
    rows = csv.reader(open(f))
    head = next(rows)
    tcol = head.index("time")
    out = {}
    for r in rows:
        t = float(r[tcol]) * 1000
        for c, v in enumerate(r):
            if c == tcol or v in ("", "nan") or "_" not in head[c]:
                continue
            try:
                float(v)
            except ValueError:
                continue
            svc = head[c].split("_", 1)[0]
            a, b = out.get(svc, (t, t))
            out[svc] = (min(a, t), max(b, t))
    return out


def spans_lines(f, svc_keys, time_of):
    out = {}
    for line in open(f):
        if not line.strip():
            continue
        r = json.loads(line)
        svc = next((r[k] for k in svc_keys if r.get(k)), None)
        t = time_of(r)
        if svc is None or t is None:
            continue
        a, b = out.get(svc, (t, t))
        out[svc] = (min(a, t), max(b, t))
    return out


def log_time(r):
    v = r.get("ts") or r.get("timestamp") or r.get("time")
    if isinstance(v, (int, float)):
        return v * 1000 if v < 1e11 else v
    try:
        return datetime.fromisoformat(str(v).replace("Z", "+00:00")).timestamp() * 1000
    except ValueError:
        return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--cases", action="append", required=True)
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    checked = bad = listed = silent = 0
    for root in map(pathlib.Path, a.cases):
        labels = json.loads((root / "labels.json").read_text())
        for cid, lab in sorted(labels.items()):
            d = root / cid
            if not (d / ".ograph" / "store.redb").exists():
                continue
            out = subprocess.run([binp, "before", lab["incident"], "--json"], cwd=d, capture_output=True, text=True).stdout
            b = json.loads(out)
            t = datetime.fromisoformat(b["at"].replace("Z", "+00:00")).timestamp() * 1000
            lo = t - 600_000
            files = {"metrics": d / "metrics.csv", "logs": d / "logs.jsonl", "traces": d / "traces.jsonl"}
            spans = {}
            if files["metrics"].exists():
                spans["metrics"] = spans_metrics(files["metrics"])
            if files["logs"].exists():
                spans["logs"] = spans_lines(files["logs"], ["service", "container_name", "app"], log_time)
            if files["traces"].exists():
                spans["traces"] = spans_lines(files["traces"], ["service", "serviceName"], lambda r: r.get("start_ms") or r.get("startTimeMillis"))
            alias = {}
            if (d / "ownership.jsonl").exists():
                for line in open(d / "ownership.jsonl"):
                    r = json.loads(line)
                    if r.get("alias"):
                        alias[r["alias"]] = r["app"]
            for kind, sp in list(spans.items()):
                merged = {}
                for svc, (x, y) in sp.items():
                    n = alias.get(svc, svc)
                    a0, b0 = merged.get(n, (x, y))
                    merged[n] = (min(a0, x), max(b0, y))
                spans[kind] = merged
            scope = [x[0] for x in b["scope"]]
            want = {}
            for kind, sp in spans.items():
                miss = sorted(x for x in scope if not (x in sp and sp[x][0] <= t and sp[x][1] >= lo))
                if miss:
                    want[kind] = miss
            got = b.get("unobserved", {})
            want_silent = sorted(x for x in scope if spans and all(not (x in sp and sp[x][0] <= t and sp[x][1] >= lo) for sp in spans.values()))
            checked += 1
            listed += sum(len(v) for v in got.values())
            silent += len(want_silent)
            if got != want or b.get("silent", []) != want_silent:
                bad += 1
                print(f"DIFF {root.name}/{cid}: got {got} silent {b.get('silent', [])} want {want} silent {want_silent}")
    print(f"{checked} cases, {listed} unobserved (application, kind) pairs listed, {silent} silent applications, {bad} differ")
    sys.exit(1 if bad or not checked else 0)


main()
