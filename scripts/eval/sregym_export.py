#!/usr/bin/env python3
"""Run SREGym problems on a live cluster and export each into an ograph workspace with an
opaque id, like itbench_export.py does for ITBench-Lite.

Two steps, because the first needs SREGym's Python environment and a cluster:

  run     Drive SREGym's own Conductor for one problem: undeploy leftovers, deploy the
          observability stack and the application, run the default workload for the baseline,
          inject the fault, wait the propagation window, then pull the telemetry SREGym's agent
          tools read (Prometheus, Jaeger, Loki) and the namespace's Kubernetes events into
          RAW/<key>/, and clean up through the Conductor. With --noop the same run calls neither
          inject_fault() nor recover_fault(): the healthy application SREGym's former "noop"
          stage showed the agent (removed from the conductor in SREGym 38c5c4a2).
          Run it with SREGym's interpreter, from SREGym's checkout:
            uv run --directory SREGYM python /abs/scripts/eval/sregym_export.py run \
                --problem misconfig_app_hotel_res --raw /abs/data/sregym-raw [--noop]

  export  Turn every RAW/<key>/ into OUT/c-<sha256(key)[:10]>/ (plain python3, no cluster).

A case directory holds metrics.csv, logs.jsonl, traces.jsonl, alerts.json, deployments.jsonl,
incidents.json and .ograph/config.toml. Nothing in it names the problem, its fault or its root.
  metrics.csv: a 15 s grid, Prometheus' own query step (ograph's metric detector skips a column
    with fewer than 40 points, and a 30 s grid over the baseline and propagation holds about 28).
    Per service, from the collector's span metrics (as in ITBench):
    requests and latency_p95_ms (server spans), errors (calls with STATUS_CODE_ERROR, 0 where the
    service has requests and no error series yet). Counters are differenced over the trailing
    minute and scaled to one step, since the collector and cAdvisor update them about once a minute. Per
    deployment, from cAdvisor: cpu_cores, memory_bytes, cpu_throttled; from kube-state-metrics:
    restarts (container restarts per step) and available (available replicas); from the
    blackbox TCP probe Prometheus runs against each service: probe_ok.
  traces.jsonl: Jaeger spans, sampled per service and minute (the API returns at most --spans
    traces per query), flattened; a span is an error when its error tag is true.
  logs.jsonl: Loki lines of the application's pods, service from the pod's deployment.
  alerts.json: SREGym's svelte profile runs no Alertmanager and configures no alert rule, so the
    Kubernetes Warning events (BackOff, Unhealthy, FailedScheduling, ...) of the application
    stand in, one alert per event reason and object, severity warning, at its first time.
  deployments.jsonl: ScalingReplicaSet events that move a deployment onto a new ReplicaSet.
  incidents.json: "Reservation site degraded", SEV2, on frontend (the entry the workload calls),
    opened when the propagation window ends: the moment SREGym hands the problem to an agent.

labels.json (fault cases) and noop.json (no-fault cases) are read only by the scorer. root is
the catalog service the problem's structured root cause names (component=...).
The catalog is scripts/eval/fixtures/hotel-reservation/catalog-info.yaml, installed as a
one-commit git repository under data/fixtures/hotel-reservation/.
"""
import argparse, csv, datetime as dt, hashlib, json, pathlib, re, shutil, subprocess, sys, time, urllib.parse, urllib.request
from collections import defaultdict

FIXTURE = "hotel-reservation"
NAMESPACE = "hotel-reservation"
ENTRY = "frontend"
STEP = 15
COUNTER_WINDOW = 60
REPO = pathlib.Path(__file__).resolve().parents[2]
CATALOG = REPO / "scripts" / "eval" / "fixtures" / FIXTURE / "catalog-info.yaml"
SERVICES = sorted(re.findall(r"^  name: (\S+)$", CATALOG.read_text(), re.M))
PORTS = {"prometheus": ("prometheus-server", 80, 19090), "jaeger": ("jaeger-out", 16686, 19686), "loki": ("loki", 3100, 19100)}
PROM_QUERIES = {
    "calls": 'traces_span_metrics_calls_total{namespace="%s"}',
    "duration": '{__name__=~"traces_span_metrics_duration_milliseconds_bucket",namespace="%s",span_kind="SPAN_KIND_SERVER"}',
    "cpu": 'container_cpu_usage_seconds_total{namespace="%s",container!="",container!="POD"}',
    "memory": 'container_memory_working_set_bytes{namespace="%s",container!="",container!="POD"}',
    "throttled": 'container_cpu_cfs_throttled_periods_total{namespace="%s",container!="",container!="POD"}',
    "restarts": 'kube_pod_container_status_restarts_total{namespace="%s"}',
    "available": 'kube_deployment_status_replicas_available{namespace="%s"}',
    "probe": 'probe_success{namespace="%s"}',
}


def get_json(url, timeout=120):
    with urllib.request.urlopen(url, timeout=timeout) as r:
        return json.loads(r.read())


class Forwards:
    def __init__(self):
        self.procs = []

    def __enter__(self):
        for svc, port, local in PORTS.values():
            self.procs.append(subprocess.Popen(["kubectl", "-n", "observe", "port-forward", f"svc/{svc}", f"{local}:{port}"],
                                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
        time.sleep(4)
        return self

    def __exit__(self, *a):
        for p in self.procs:
            p.terminate()


def collect(raw, start, end, spans_per_query):
    raw.mkdir(parents=True, exist_ok=True)
    with Forwards():
        prom = f"http://127.0.0.1:{PORTS['prometheus'][2]}/api/v1/query_range"
        for name, q in PROM_QUERIES.items():
            qs = urllib.parse.urlencode({"query": q % NAMESPACE, "start": int(start), "end": int(end), "step": 15})
            (raw / f"prom-{name}.json").write_text(json.dumps(get_json(f"{prom}?{qs}")["data"]["result"]))
        jaeger = f"http://127.0.0.1:{PORTS['jaeger'][2]}/api"
        services = get_json(f"{jaeger}/services")["data"] or []
        traces = {}
        for svc in services:
            for t0 in range(int(start), int(end), 60):
                qs = urllib.parse.urlencode({"service": svc, "start": t0 * 1_000_000, "end": (t0 + 60) * 1_000_000, "limit": spans_per_query})
                for tr in get_json(f"{jaeger}/traces?{qs}").get("data") or []:
                    traces[tr["traceID"]] = tr
        with open(raw / "jaeger.jsonl", "w") as fh:
            for tr in traces.values():
                fh.write(json.dumps(tr) + "\n")
        loki = f"http://127.0.0.1:{PORTS['loki'][2]}/loki/api/v1/query_range"
        cursor, n = int(start * 1e9), 0
        with open(raw / "loki.jsonl", "w") as fh:
            while True:
                qs = urllib.parse.urlencode({"query": '{namespace="%s"}' % NAMESPACE, "start": cursor, "end": int(end * 1e9),
                                             "limit": 5000, "direction": "forward"})
                res = get_json(f"{loki}?{qs}")["data"]["result"]
                last, got = cursor, 0
                for stream in res:
                    for t, line in stream["values"]:
                        fh.write(json.dumps({"ns": int(t), "labels": stream["stream"], "line": line}) + "\n")
                        last, got = max(last, int(t)), got + 1
                n += got
                if got < 5000:
                    break
                cursor = last + 1
    ev = subprocess.run(["kubectl", "-n", NAMESPACE, "get", "events", "-o", "json"], capture_output=True, text=True, check=True).stdout
    (raw / "events.json").write_text(ev)
    return {"traces": len(traces), "log_lines": n}


def run(a):
    sys.path.insert(0, ".")
    from sregym.conductor.conductor import Conductor, ConductorConfig
    import asyncio, logging
    logging.basicConfig(level=logging.INFO)
    times = {}

    class Hooks:
        def before_fault_injection(self, ctx):
            times["inject"] = time.time()

    conductor = Conductor(ConductorConfig(stages=("mitigation",), baseline_override_s=a.baseline, propagation_override_s=a.propagation),
                          hooks=Hooks())
    if a.noop:
        make = conductor.problems.get_problem_instance

        def healthy(pid):
            p = make(pid)
            p.inject_fault = lambda: None
            p.recover_fault = lambda: None
            return p
        conductor.problems.get_problem_instance = healthy
    conductor.problem_id = a.problem
    t_start = time.time()
    asyncio.run(conductor.start_problem())
    t_open = time.time()
    problem = conductor.problem
    key = f"{a.problem}{'@noop' if a.noop else ''}@{int(t_start)}"
    raw = pathlib.Path(a.raw) / key
    stats = collect(raw, times["inject"] - a.baseline - 120, t_open, a.spans)
    meta = {"problem": a.problem, "noop": a.noop, "root_cause": None if a.noop else problem.root_cause,
            "faulty_service": None if a.noop else getattr(problem, "faulty_service", None),
            "class": type(problem).__name__, "start": t_start, "inject": times["inject"], "open": t_open,
            "baseline_s": a.baseline, "propagation_s": a.propagation, **stats}
    (raw / "meta.json").write_text(json.dumps(meta, indent=1))
    print(json.dumps(meta), flush=True)
    conductor._finish_problem()


def install_fixture(name):
    dest = REPO / "data" / "fixtures" / name
    git = ["git", "-C", str(dest), "-c", "user.name=f", "-c", "user.email=f@x"]
    installed = dest / "catalog-info.yaml"
    if installed.exists() and installed.read_bytes() == CATALOG.read_bytes() and (dest / ".git").exists() \
            and subprocess.run(git + ["rev-parse", "-q", "--verify", "HEAD"], capture_output=True).returncode == 0:
        return dest
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    shutil.copy(CATALOG, dest)
    subprocess.run(["git", "init", "-q", str(dest)], check=True)
    subprocess.run(git + ["add", "catalog-info.yaml"], check=True)
    subprocess.run(git + ["commit", "-q", "-m", "catalog"], check=True)
    return dest


def service_of(name):
    """The catalog service a pod, ReplicaSet or deployment name belongs to: the longest prefix."""
    best = None
    for s in SERVICES:
        if name == s or name.startswith(s + "-"):
            if best is None or len(s) > len(best):
                best = s
    return best


def root_of(meta):
    m = re.search(r"component=([^;|]+)", meta["root_cause"] or "")
    comp = m.group(1).strip().split("/")[-1] if m else None
    for cand in (comp, re.sub(r"-db$", "", comp or ""), meta.get("faulty_service")):
        if isinstance(cand, list):
            cand = cand[0]
        if cand in SERVICES:
            return cand
    return None


def increments(series):
    out = defaultdict(float)
    for pts in series.values():
        prev = None
        for t in sorted(pts):
            v = pts[t]
            if prev is not None:
                out[t] += v - prev if v >= prev else v
            prev = v
    return out


def smoothed(series):
    """Per series {t: cumulative value} -> {step: increase over the trailing minute, per step}.
    The collector's span metrics and cAdvisor's counters move about once a minute, so a 30 s
    difference alternates between zero and twice the rate."""
    out = defaultdict(float)
    for pts in series.values():
        for t, v in pts.items():
            prev = pts.get(t - COUNTER_WINDOW)
            if prev is not None:
                out[t] += (v - prev if v >= prev else v) * STEP / COUNTER_WINDOW
    return out


def grid(series_list, key):
    """{key(labels): {t: last value in the STEP}} from Prometheus matrix results."""
    out = defaultdict(dict)
    for s in series_list:
        k = key(s["metric"])
        if k is None:
            continue
        for t, v in s["values"]:
            v = float(v)
            if v == v and abs(v) != float("inf"):
                out[k][int(float(t)) // STEP * STEP] = v
    return out


def metrics(raw):
    P = lambda n: json.loads((raw / f"prom-{n}.json").read_text())
    cols = defaultdict(dict)
    svc_label = lambda m: m.get("service_name") if m.get("service_name") in SERVICES else None
    calls = P("calls")
    err = grid([s for s in calls if s["metric"].get("status_code") == "STATUS_CODE_ERROR"],
               lambda m: (svc_label(m), tuple(sorted(m.items()))) if svc_label(m) else None)
    by = defaultdict(dict)
    for (svc, k), pts in err.items():
        by[svc][k] = pts
    for svc, series in by.items():
        cols[f"{svc}_errors"].update(smoothed(series))
    buckets = defaultdict(lambda: defaultdict(dict))
    for s in P("duration"):
        svc = svc_label(s["metric"])
        if svc is None or "le" not in s["metric"]:
            continue
        le = float(s["metric"]["le"])
        for k, pts in grid([s], lambda m: tuple(sorted(m.items()))).items():
            buckets[svc][le][k] = pts
    for svc, per in buckets.items():
        inc = {le: smoothed(series) for le, series in per.items()}
        les = sorted(inc)
        for t in sorted({t for d in inc.values() for t in d}):
            cum = [inc[le].get(t, 0.0) for le in les]
            total = max(cum) if cum else 0
            cols[f"{svc}_requests"][t] = total
            if total > 0:
                i = next(i for i, c in enumerate(cum) if c >= 0.95 * total)
                cols[f"{svc}_latency_p95_ms"][t] = les[i] if les[i] != float("inf") else (les[i - 1] if i else 0.0)
    for c in [c for c in cols if c.endswith("_requests")]:
        errs = cols[c.removesuffix("_requests") + "_errors"]
        for t in cols[c]:
            errs.setdefault(t, 0.0)
    pod_key = lambda m: (service_of(m.get("pod", "")), tuple(sorted(m.items()))) if service_of(m.get("pod", "")) else None
    for name, src, scale, diff in (("cpu_cores", "cpu", 1.0 / STEP, smoothed), ("cpu_throttled", "throttled", 1.0, smoothed),
                                   ("restarts", "restarts", 1.0, increments)):
        by = defaultdict(dict)
        for (svc, k), pts in grid(P(src), pod_key).items():
            by[svc][k] = pts
        for svc, series in by.items():
            cols[f"{svc}_{name}"].update({t: v * scale for t, v in diff(series).items()})
    for name, src, key in (("memory_bytes", "memory", pod_key),
                           ("available", "available", lambda m: (m.get("deployment"), 0) if m.get("deployment") in SERVICES else None),
                           ("probe_ok", "probe", lambda m: (service_of(m.get("instance", "").split(".")[0]), 0) if service_of(m.get("instance", "").split(".")[0]) else None)):
        acc = defaultdict(lambda: defaultdict(float))
        for (svc, _), pts in grid(P(src), key).items():
            for t, v in pts.items():
                acc[svc][t] += v
        for svc, pts in acc.items():
            cols[f"{svc}_{name}"].update(pts)
    return cols


def write_metrics(cols, path):
    names = sorted(cols)
    times = sorted({t for c in cols.values() for t in c})
    with open(path, "w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(["time"] + names)
        for t in times:
            w.writerow([t] + [("%.6g" % cols[n][t]) if t in cols[n] else "" for n in names])
    return len(names), len(times)


def traces(raw, path):
    n = 0
    with open(raw / "jaeger.jsonl") as fh, open(path, "w") as out:
        for line in fh:
            tr = json.loads(line)
            procs = {k: v["serviceName"] for k, v in tr["processes"].items()}
            for sp in tr["spans"]:
                svc = procs.get(sp["processID"])
                if svc not in SERVICES:
                    continue
                parent = next((r["spanID"] for r in sp.get("references") or [] if r.get("refType") == "CHILD_OF"), None)
                error = any(t["key"] == "error" and t["value"] in (True, "true") for t in sp.get("tags") or [])
                out.write(json.dumps({"trace_id": sp["traceID"], "span_id": sp["spanID"], "parent_span_id": parent, "service": svc,
                                      "start_ms": sp["startTime"] // 1000, "duration_us": sp["duration"],
                                      "status": "STATUS_CODE_ERROR" if error else "STATUS_CODE_UNSET"}) + "\n")
                n += 1
    return n


LEVEL = re.compile(r'"?(?:level|severity)"?\s*[:=]\s*"?(\w+)', re.I)
ZLEVEL = re.compile(r"^\S+\s+(TRC|DBG|INF|WRN|ERR|FTL|PNC)\b")
ZMAP = {"TRC": "trace", "DBG": "debug", "INF": "info", "WRN": "warning", "ERR": "error", "FTL": "fatal", "PNC": "panic"}


def logs(raw, path):
    n = 0
    with open(raw / "loki.jsonl") as fh, open(path, "w") as out:
        for line in fh:
            r = json.loads(line)
            lab = r["labels"]
            svc = service_of(lab.get("pod", "") or lab.get("app", ""))
            if svc is None:
                continue
            msg = r["line"].strip()
            rec = {"ts": r["ns"] // 1_000_000, "service": svc, "message": msg}
            m = ZLEVEL.match(msg) or LEVEL.search(msg)
            if m:
                rec["level"] = ZMAP.get(m.group(1), m.group(1).lower())
            elif lab.get("detected_level", "unknown") != "unknown":
                rec["level"] = lab["detected_level"]
            out.write(json.dumps(rec) + "\n")
            n += 1
    return n


def events(raw):
    items = json.loads((raw / "events.json").read_text())["items"]
    alerts, deps, first = {}, [], {}
    for e in sorted(items, key=lambda e: e.get("firstTimestamp") or e.get("eventTime") or ""):
        io = e.get("involvedObject", {})
        at = e.get("firstTimestamp") or e.get("eventTime")
        svc = service_of(io.get("name", ""))
        if svc is None or at is None:
            continue
        if e.get("type") == "Warning":
            key = (e.get("reason"), svc, io.get("name"))
            if key not in alerts:
                alerts[key] = {"labels": {"alertname": e.get("reason"), "service": svc, "severity": "warning", "namespace": NAMESPACE},
                               "annotations": {"description": e.get("message", "")}, "startsAt": at}
        elif e.get("reason") == "ScalingReplicaSet" and io.get("kind") == "Deployment":
            m = re.match(r"Scaled up replica set (\S+) from 0 to", e.get("message", ""))
            if not m:
                continue
            if svc not in first:
                first[svc] = m.group(1)
            elif m.group(1) != first[svc]:
                deps.append({"service": svc, "version": m.group(1).removeprefix(svc + "-"), "at": at})
    return sorted(alerts.values(), key=lambda a: a["startsAt"]), deps


def export_one(raw, out, catalog):
    meta = json.loads((raw / "meta.json").read_text())
    cid = "c-" + hashlib.sha256(raw.name.encode()).hexdigest()[:10]
    d = out / cid
    if d.exists():
        shutil.rmtree(d)
    (d / ".ograph").mkdir(parents=True)
    ncol, nrow = write_metrics(metrics(raw), d / "metrics.csv")
    nspan = traces(raw, d / "traces.jsonl")
    nlog = logs(raw, d / "logs.jsonl")
    al, dep = events(raw)
    (d / "alerts.json").write_text(json.dumps({"alerts": al}))
    with open(d / "deployments.jsonl", "w") as fh:
        for r in dep:
            fh.write(json.dumps(r) + "\n")
    inc = {"id": f"INC-{cid[2:8].upper()}", "title": "Reservation site degraded", "service": ENTRY,
           "opened": int(meta["open"]), "severity": "SEV2", "status": "open"}
    (d / "incidents.json").write_text(json.dumps([inc]))
    sources = [("catalog", str(catalog)), ("incidents", "incidents.json"), ("alerts", "alerts.json"),
               ("deployments", "deployments.jsonl"), ("logs", "logs.jsonl"), ("metrics", "metrics.csv"), ("traces", "traces.jsonl")]
    sources = [(k, p) for k, p in sources if k != "deployments" or dep]
    cfg = "".join(f'[[source]]\nkind = "{k}"\npath = "{p}"\n\n' for k, p in sources)
    (d / ".ograph" / "config.toml").write_text(cfg + "[correlation]\nwindow_s = 1800\n")
    lab = {"suite": "SREGym", "rep": 1, "problem": meta["problem"], "noop": meta["noop"], "root": None if meta["noop"] else root_of(meta),
           "fault": meta["class"] if not meta["noop"] else "none", "root_cause": meta["root_cause"], "inject": int(meta["inject"]),
           "incident": inc["id"], "traces": nspan > 0}
    stats = {"metric_columns": ncol, "metric_rows": nrow, "spans": nspan, "log_lines": nlog, "alerts": len(al),
             "alert_reasons": sorted({a["labels"]["alertname"] for a in al}), "deployments": dep}
    return cid, lab, stats


def export(a):
    rawroot, out = pathlib.Path(a.raw), pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    catalog = install_fixture(FIXTURE)
    labels, noop, stats = {}, {}, {}
    for raw in sorted(p for p in rawroot.iterdir() if (p / "meta.json").exists()):
        cid, lab, st = export_one(raw, out, catalog)
        (noop if lab["noop"] else labels)[cid] = lab
        stats[cid] = st
        print(cid, lab["problem"], "noop" if lab["noop"] else lab["root"], f"{st['spans']} spans, {st['log_lines']} log lines, {st['alerts']} alerts", flush=True)
    (out / "labels.json").write_text(json.dumps(labels, indent=1))
    (out / "noop.json").write_text(json.dumps(noop, indent=1))
    (out / "export-stats.json").write_text(json.dumps(stats, indent=1))


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--problem", required=True)
    r.add_argument("--raw", required=True)
    r.add_argument("--noop", action="store_true")
    r.add_argument("--baseline", type=int, default=480)
    r.add_argument("--propagation", type=int, default=240)
    r.add_argument("--spans", type=int, default=20, help="traces per Jaeger query (one query per service and minute)")
    e = sub.add_parser("export")
    e.add_argument("--raw", required=True)
    e.add_argument("--out", required=True)
    a = ap.parse_args()
    run(a) if a.cmd == "run" else export(a)


if __name__ == "__main__":
    main()
