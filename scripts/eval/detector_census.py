#!/usr/bin/env python3
"""What the three detector changes in docs/evidence/detectors.txt would touch, before any code.

Per corpus (RCAEval cases, the demo, the distractor suites):
  4xx       spans whose status is an HTTP 4xx (number or string), which today count as failed
  entry     spans that are entry spans (no parent, or a parent in another service), and spans
            whose parent id resolves to a span of the same service
  counters  CSV columns the counter rule classifies as counters: over the points of the first
            300 s (metric_baseline_s), at least 12 steps, steps >= 0 at >= 95% of them, and more
            than 5 distinct values

Usage: detector_census.py DIR [DIR ...]   (each DIR holds cases, or is one case)
"""
import json, pathlib, sys

def status_code(v):
    if isinstance(v, str):
        try:
            return int(v.strip())
        except ValueError:
            return None
    return v if isinstance(v, int) else None

def traces(path):
    spans = [json.loads(l) for l in open(path) if l.strip()]
    key = lambda s, sid: (s.get("trace_id") or s.get("traceID"), sid)
    by_id = {}
    for s in spans:
        sid = s.get("span_id") or s.get("spanID")
        if sid:
            by_id[key(s, sid)] = s
    out = {"spans": len(spans), "4xx": 0, "with_parent": 0, "parent_found": 0, "same_service_parent": 0}
    for s in spans:
        code = status_code(s.get("status", s.get("statusCode")))
        if code is not None and 400 <= code < 500:
            out["4xx"] += 1
        p = s.get("parent_span_id") or s.get("parentSpanID")
        if p:
            out["with_parent"] += 1
            parent = by_id.get(key(s, p))
            if parent is not None:
                out["parent_found"] += 1
                svc = lambda x: x.get("service") or x.get("serviceName")
                if svc(parent) == svc(s):
                    out["same_service_parent"] += 1
    return out

def counters(path):
    lines = open(path).read().splitlines()
    head = [h.strip() for h in lines[0].split(",")]
    tcol = next(i for i, h in enumerate(head) if h in ("time", "timestamp", "ts"))
    cols = {i: [] for i in range(len(head)) if i != tcol}
    for line in lines[1:]:
        cells = line.split(",")
        try:
            t = float(cells[tcol])
        except (ValueError, IndexError):
            continue
        for i in cols:
            try:
                cols[i].append((t, float(cells[i])))
            except (ValueError, IndexError):
                pass
    found = []
    for i, series in cols.items():
        series.sort()
        if len(series) < 40 or "_" not in head[i]:
            continue
        t0 = series[0][0]
        scale = 1000 if t0 > 1e11 else 1
        base = [v for t, v in series if t - t0 < 300 * scale]
        steps = [b - a for a, b in zip(base, base[1:])]
        if len(steps) >= 12 and sum(s >= 0 for s in steps) >= 0.95 * len(steps) and len(set(base)) > 5:
            found.append(head[i])
    return len(cols), found

def cases(root):
    root = pathlib.Path(root)
    if (root / "metrics.csv").exists():
        return [root]
    return sorted(p for p in root.iterdir() if (p / "metrics.csv").exists())

for root in sys.argv[1:]:
    tot = {"cases": 0, "columns": 0, "counter_columns": 0, "cases_with_counter": 0}
    tr = {}
    names = {}
    for case in cases(root):
        tot["cases"] += 1
        n, found = counters(case / "metrics.csv")
        tot["columns"] += n
        tot["counter_columns"] += len(found)
        tot["cases_with_counter"] += bool(found)
        for f in found:
            names[f] = names.get(f, 0) + 1
        if (case / "traces.jsonl").exists():
            for k, v in traces(case / "traces.jsonl").items():
                tr[k] = tr.get(k, 0) + v
    print(root)
    print("  metrics", tot)
    print("  counter columns by name", dict(sorted(names.items(), key=lambda kv: -kv[1])) or "none")
    print("  traces", tr or "none")
