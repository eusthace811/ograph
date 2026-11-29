"""Oracle-window check of a per-callee call gap (parent span duration minus the callee span) on
loss faults (docs/evidence/precision.txt, arm D): robust z of the median gap in the 5 minutes
after the injection against the 10 minutes before it. Usage: precision_gap.py CASES
"""
import json, sys, pathlib, collections, statistics
def gaps(case, inject):
    spans = {}; rows = []
    for line in open(case / "traces.jsonl"):
        r = json.loads(line); spans[(r["trace_id"], r["span_id"])] = r; rows.append(r)
    per = collections.defaultdict(lambda: ([], []))
    for r in rows:
        p = spans.get((r["trace_id"], r["parent_span_id"]))
        if not p or p["service"] == r["service"]: continue
        g = p["duration_us"] - r["duration_us"]
        w = 0 if inject - 600 <= r["start_ms"] / 1000 < inject else (1 if inject <= r["start_ms"] / 1000 < inject + 300 else None)
        if w is not None: per[r["service"]][w].append(g)
    score = {}
    for s, (b, a) in per.items():
        if len(b) < 20 or len(a) < 5: continue
        m = statistics.median(b); mad = statistics.median([abs(x - m) for x in b]) or 1
        score[s] = (statistics.median(a) - m) / (1.4826 * mad)
    return sorted(score, key=lambda s: -score[s])
root = pathlib.Path(sys.argv[1]); labels = json.loads((root / "labels.json").read_text())
hit = n = 0
for cid, lab in sorted(labels.items()):
    if lab["fault"] != "loss" or not (root / cid / "traces.jsonl").exists(): continue
    r = gaps(root / cid, lab["inject"]); n += 1; hit += r[:1] == [lab["root"]]
    print(cid, lab["root"], r[:3])
print("oracle-window gap AC@1", hit, "/", n)
