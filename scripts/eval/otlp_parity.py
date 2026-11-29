#!/usr/bin/env python3
"""Check that OTLP/JSON traces and logs give the events their flat JSON lines give.

mirror:  writes a copy of each exported RCAEval case in which traces.jsonl and logs.jsonl are
         re-encoded as OTLP/JSON (traces.otlp.jsonl, logs.otlp.jsonl). Other files are symlinks.
compare: harvests each flat case and its mirror, reads every event (signal, application, time,
         value) and every dependsOn edge with `ograph sparql`, and prints the cases that differ.

Usage: otlp_parity.py mirror --cases data/rcaeval-cases --out DIR
       otlp_parity.py compare --bin target/release/ograph --flat data/rcaeval-cases --otlp DIR [--jobs 6]
"""
import argparse, collections, concurrent.futures as cf, json, pathlib, shutil, subprocess

BATCH = 1000

def failed(status):
    if isinstance(status, str):
        if status.lower() in ("error", "status_code_error"):
            return True
        try:
            status = int(status.strip())
        except ValueError:
            return False
    return isinstance(status, int) and (status == 2 or status >= 400)

def attrs(service):
    return {"attributes": [{"key": "service.name", "value": {"stringValue": service}}]}

def batches(path):
    batch = []
    for line in open(path):
        if line.strip():
            batch.append(json.loads(line))
            if len(batch) == BATCH:
                yield batch
                batch = []
    if batch:
        yield batch

def grouped(batch):
    """Records by service, keeping file order within each service."""
    by = collections.OrderedDict()
    for r in batch:
        by.setdefault(r["service"], []).append(r)
    return by.items()

def span(r):
    assert 1e11 < r["start_ms"] < 1e13, r
    start = int(r["start_ms"]) * 10**6
    s = {"traceId": r["trace_id"] or "", "spanId": r["span_id"] or "", "parentSpanId": r["parent_span_id"] or "",
         "name": "op", "kind": 2, "startTimeUnixNano": str(start), "endTimeUnixNano": str(start + int(r["duration_us"]) * 1000)}
    s["status"] = {"code": 2} if failed(r.get("status")) else {}
    return s

def log(r):
    assert isinstance(r["ts"], int) and r["ts"] < 1e10 and "level" not in r, r
    ns = str(r["ts"] * 10**9)
    return {"timeUnixNano": ns, "observedTimeUnixNano": ns, "body": {"stringValue": r["message"]}}

def convert(src, dst, kind):
    with open(dst, "w") as out:
        for batch in batches(src):
            if kind == "traces":
                req = {"resourceSpans": [{"resource": attrs(svc), "scopeSpans": [{"scope": {"name": "rcaeval"}, "spans": [span(r) for r in rs]}]} for svc, rs in grouped(batch)]}
            else:
                req = {"resourceLogs": [{"resource": attrs(svc), "scopeLogs": [{"scope": {"name": "rcaeval"}, "logRecords": [log(r) for r in rs]}]} for svc, rs in grouped(batch)]}
            out.write(json.dumps(req, separators=(",", ":")) + "\n")

def mirror_case(case, dst):
    d = dst / case.name
    (d / ".ograph").mkdir(parents=True, exist_ok=True)
    config = (case / ".ograph" / "config.toml").read_text()
    for f in case.iterdir():
        if f.name == ".ograph":
            continue
        if f.name in ("traces.jsonl", "logs.jsonl"):
            kind = f.name.split(".")[0]
            convert(f, d / f"{kind}.otlp.jsonl", kind)
            config = config.replace(f'path = "{f.name}"', f'path = "{kind}.otlp.jsonl"')
        elif not (d / f.name).exists():
            (d / f.name).symlink_to(f)
    (d / ".ograph" / "config.toml").write_text(config)
    return case.name

def mirror(a):
    src, dst = pathlib.Path(a.cases).resolve(), pathlib.Path(a.out).resolve()
    dst.mkdir(parents=True, exist_ok=True)
    shutil.copy(src / "labels.json", dst / "labels.json")
    cases = sorted(p for p in src.iterdir() if p.is_dir())
    with cf.ProcessPoolExecutor(a.jobs) as ex:
        for name in ex.map(mirror_case, cases, [dst] * len(cases)):
            print(name, flush=True)

QUERY = """SELECT ?sig ?app ?at ?v WHERE { ?e evt:signal ?sig ; evt:on ?a ; evt:at ?at . ?a ops:name ?app .
OPTIONAL { ?e evt:value ?v } }"""
EDGES = "SELECT ?from ?to WHERE { ?x ops:dependsOn ?y . ?x ops:name ?from . ?y ops:name ?to }"

def run(cmd, cwd):
    p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"{cwd}: {' '.join(cmd[1:2])} exit {p.returncode}: {p.stderr[-400:]}")
    return p.stdout

def rows(binp, d, q):
    out = json.loads(run([binp, "sparql", q, "--json", "--limit", "10000000"], d))
    assert not out.get("truncated"), d
    return [tuple(r) for r in out["rows"]]

def facts(binp, d):
    (d / ".ograph" / "store.redb").unlink(missing_ok=True)
    harvest = json.loads(run([binp, "harvest", "--json"], d))
    return collections.Counter(rows(binp, d, QUERY)), set(rows(binp, d, EDGES)), harvest

def compare(a):
    binp = str(pathlib.Path(a.bin).resolve())
    flat, otlp = pathlib.Path(a.flat), pathlib.Path(a.otlp)
    labels = json.loads((flat / "labels.json").read_text())
    def one(cid):
        (ef, gf, hf), (eo, go, ho) = facts(binp, flat / cid), facts(binp, otlp / cid)
        return cid, ef, gf, eo, go, ho
    differ = 0
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for cid, ef, gf, eo, go, ho in ex.map(one, sorted(labels)):
            same = ef == eo and gf == go
            differ += not same
            signals = collections.Counter(s for (s, *_), n in ef.items() for _ in range(n))
            left_out = [x for g in ho for x in g.get("degraded", []) if "left out" in x]
            print(f"{cid} traces={labels[cid]['traces']} events={sum(ef.values())} edges={len(gf)} {'same' if same else 'DIFFERENT'} {dict(sorted(signals.items()))} {left_out}", flush=True)
            if not same:
                print("  only flat:", sorted((ef - eo).elements())[:10], sorted(gf - go)[:10])
                print("  only otlp:", sorted((eo - ef).elements())[:10], sorted(go - gf)[:10])
    print(f"{len(labels)} cases, {differ} differ")

if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    m = sub.add_parser("mirror"); m.add_argument("--cases", required=True); m.add_argument("--out", required=True); m.add_argument("--jobs", type=int, default=6)
    c = sub.add_parser("compare"); c.add_argument("--bin", required=True); c.add_argument("--flat", required=True); c.add_argument("--otlp", required=True); c.add_argument("--jobs", type=int, default=6)
    a = ap.parse_args()
    mirror(a) if a.cmd == "mirror" else compare(a)
