"""Offline check of a MicroRank-style trace spectrum (DStar2 = ef^2 / (ep + nf)) as the tie-break
among applications that tie with chain rank 1 (docs/evidence/precision.txt, arm C).
A trace fails when it has an error span or lasts longer than the 95th percentile of traces in
[t-30 min, t-10 min); counts come from traces that start in [t-10 min, t]. Applications that
another ranked application explains stay out of the tie, as own_degradation keeps them below.
Usage: [REPS=2,3] [CHOICES=out.json] precision_spectrum.py CASES_WITH_STORES [WINDOW_S]
CHOICES writes each case's rank 1 under the rule, to compare with tie_break = "spectrum".
"""
import json, sys, pathlib, subprocess, collections, statistics
import os; FORM = os.environ.get("FORM", "dstar")
BIN = str(pathlib.Path(os.environ.get("OGRAPH_BIN", "target/release/ograph")).resolve())
def spectrum(case, t_ms, win_s):
    traces = collections.defaultdict(list)
    for line in open(case / "traces.jsonl"):
        r = json.loads(line); traces[r["trace_id"]].append(r)
    normal, anom = [], []
    for tid, sp in traces.items():
        st = min(s["start_ms"] for s in sp)
        dur = max(s["start_ms"] + s["duration_us"] / 1000 for s in sp) - st
        err = any(str(s["status"]) in ("2", "error", "STATUS_CODE_ERROR") or (str(s["status"]).isdigit() and int(s["status"]) >= 500) for s in sp)
        svcs = {s["service"] for s in sp}
        if t_ms - 1800e3 <= st < t_ms - win_s * 1e3: normal.append(dur)
        elif t_ms - win_s * 1e3 <= st <= t_ms: anom.append((dur, err, svcs))
    if len(normal) < 20 or not anom: return {}
    thr = sorted(normal)[int(0.95 * (len(normal) - 1))]
    fail = [(d > thr or e, sv) for d, e, sv in anom]
    nfail = sum(f for f, _ in fail)
    out = {}
    for s in {x for _, sv in fail for x in sv}:
        ef = sum(1 for f, sv in fail if f and s in sv); ep = sum(1 for f, sv in fail if not f and s in sv)
        out[s] = ef * ef / max(ep + nfail - ef, 1) if FORM == "dstar" else ef / max((nfail * (ef + ep)) ** 0.5, 1e-9)
    return out
def main(suite, win_s=600):
    root = pathlib.Path(suite); labels = json.loads((root / "labels.json").read_text())
    b = n = 0
    choices = {}
    reps = {int(r) for r in os.environ.get("REPS", "1,2,3,4,5").split(",")}
    for cid, lab in sorted(labels.items()):
        if lab["rep"] not in reps: continue
        d = root / cid
        if not (d / "traces.jsonl").exists(): continue
        j = json.loads(subprocess.run([BIN, "chains", lab["incident"], "--json", "--top", "40"], cwd=d, capture_output=True, text=True).stdout)
        apps = [(a["app"], round(a["score"], 9)) for a in j["apps"]]
        if not apps: continue
        t = j["at_ms"]; sp = spectrum(d, t, win_s)
        top = apps[0][1]; explained = {e for a in j["apps"] for e in a.get("explains", [])}
        tie = [a for a, s in apps if s == top and (a == apps[0][0] or a not in explained)]
        new = max(tie, key=lambda a: (sp.get(a, 0), -tie.index(a))) if len(tie) > 1 else apps[0][0]
        b += apps[0][0] == lab["root"]; n += new == lab["root"]; choices[cid] = new
        if (apps[0][0] == lab["root"]) != (new == lab["root"]):
            print(cid, lab["root"], "base", apps[0][0], "new", new, "tie", len(tie), "sp", {a: round(sp.get(a, 0), 1) for a in tie[:6]})
    print(suite, "base", b, "new", n)
    if os.environ.get("CHOICES"): pathlib.Path(os.environ["CHOICES"]).write_text(json.dumps(choices, indent=1))
main(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 600)
