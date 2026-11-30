#!/usr/bin/env python3
"""Export the ITBench-Lite SRE scenarios (OpenTelemetry demo 2.1.3 on Kubernetes) into ograph
workspaces with opaque ids, like rcaeval_export.py does for RCAEval.

Each scenario becomes `OUT/c-<sha256(scenario name)[:10]>/` holding its telemetry in ograph's
input formats and a `.ograph/config.toml`. ground_truth.yaml is read only to write
`OUT/labels.json`, which only the scorer reads. Nothing in a case directory names the scenario.

- metrics.csv: a 30 s grid. Per service, from the span metrics: `requests` (calls per step of
  server and consumer spans, the histogram's +Inf bucket), `latency_p95_ms` (from the same
  histogram's increments) and `errors` (calls per step of the snapshot's calls_total series, which
  hold only STATUS_CODE_ERROR spans of every kind).
  Per deployment, from cAdvisor: `cpu_cores`, `memory_bytes`, `cpu_throttled` (periods per step).
- logs.jsonl, traces.jsonl: the OpenTelemetry rows, flattened.
- alerts.json: the Prometheus alert snapshots, deduplicated, as an Alertmanager webhook with
  `labels.service` set to the demo service (from `service_name`, else kube-state-metrics'
  `deployment`, `statefulset` or `horizontalpodautoscaler`, else `pod`; never Prometheus' own
  `service` label, which names the scrape target). Alerts on no demo workload (KubeSchedulerDown,
  or namespace-wide ones such as KubeQuotaExceeded and PendingPodsDetected) and the severity "none" meta-alerts
  (Watchdog, InfoInhibitor, which fire about the alerting itself) are left out.
- deployments.jsonl: Kubernetes ScalingReplicaSet events that roll a deployment onto a new
  ReplicaSet after its first one (a rollout); the first ReplicaSet of each deployment is the
  install, not a change. --installs writes the installs too (the version before a rollout).
- incidents.json: one incident, "Storefront degraded", on frontend-proxy (the demo's entry, which
  the load generator calls), opened when the first alert of severity warning or above started
  (its activeAt), among the alerts that started once the metrics begin: in four scenarios the
  alert snapshots start two hours before the rest of the telemetry and hold alerts of that earlier
  period. ground_truth.yaml gives no fault time, so this time is also the label's inject.
  With --open snapshot-end the incident opens at the last metric point instead, so the whole
  snapshot lies before it, as it does for an ITBench agent; inject stays the first alert.
  A scenario with no alert at all opens at its last metric point and goes to unscored.json, as
  does one whose ground truth names no demo service.

- k8s-events.tsv (only with --k8s-events): k8s_events_raw.tsv without the rows about chaos-mesh
  objects (the fault injector's experiments, schedules and per-pod records, whose names state the
  fault and its target), read by a `k8s_events` source. Without the flag the export is the
  baseline's, byte for byte.

k8s_objects_raw.tsv has no ograph source and is not exported.

The catalog is scripts/eval/fixtures/otel-demo/catalog-info.yaml, installed as a one-commit git
repository under data/fixtures/otel-demo/, as rcaeval_export.py installs its fixtures (that
module needs pyarrow at import, so its install_fixture is repeated here).

Usage: itbench_export.py --data data/itbench/snapshots/sre/v0.2-B96DF826-4BB2-4B62-97AB-6D84254C53D7
                         --out data/itbench-cases [--jobs 4] [--only Scenario-1,Scenario-2]
                         [--open first-alert|snapshot-end] [--k8s-events]
Reads ground_truth.yaml with PyYAML when it is installed, else with the system ruby.
"""
import argparse, concurrent.futures as cf, csv, datetime as dt, hashlib, json, pathlib, re, shutil, subprocess
from collections import defaultdict

csv.field_size_limit(1 << 30)
FIXTURE = "otel-demo"
ENTRY = "frontend-proxy"
STEP = 30
NAMESPACE = "otel-demo"
SERVICES = sorted(re.findall(r"^  name: (\S+)$", (pathlib.Path(__file__).resolve().parent / "fixtures" / FIXTURE / "catalog-info.yaml").read_text(), re.M))
PAGING = {"warning", "error", "major", "critical", "page"}
K8S_KINDS = {"Pod", "Service", "Deployment", "ReplicaSet", "StatefulSet"}


REPO = pathlib.Path(__file__).resolve().parents[2]


def install_fixture(name):
    dest = REPO / "data" / "fixtures" / name
    src = REPO / "scripts" / "eval" / "fixtures" / name / "catalog-info.yaml"
    git = ["git", "-C", str(dest), "-c", "user.name=f", "-c", "user.email=f@x"]
    installed = dest / "catalog-info.yaml"
    if installed.exists() and installed.read_bytes() == src.read_bytes() and (dest / ".git").exists() \
            and subprocess.run(git + ["rev-parse", "-q", "--verify", "HEAD"], capture_output=True).returncode == 0:
        return dest
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    shutil.copy(src, dest)
    subprocess.run(["git", "init", "-q", str(dest)], check=True)
    subprocess.run(git + ["add", "catalog-info.yaml"], check=True)
    subprocess.run(git + ["commit", "-q", "-m", "catalog"], check=True)
    return dest


def ts(s):
    """'2025-12-15 17:24:30.680' or ISO 8601 with Z, in UTC, as Unix seconds."""
    s = s.strip().replace("T", " ").rstrip("Z")
    head, _, frac = s.partition(".")
    t = dt.datetime.strptime(head, "%Y-%m-%d %H:%M:%S").replace(tzinfo=dt.timezone.utc).timestamp()
    return t + (float("0." + frac[:9]) if frac else 0.0)


def service_of_pod(pod):
    """The deployment a pod belongs to: the longest catalog name the pod name starts with."""
    best = None
    for s in SERVICES:
        if pod == s or pod.startswith(s + "-"):
            if best is None or len(s) > len(best):
                best = s
    return best


def norm(name):
    return name.replace("-", "").replace("_", "").lower().removesuffix("service")


NORMS = {norm(s): s for s in SERVICES}


def service_of_entity(eid, groups):
    """The demo service a ground-truth entity id names, or None (ConfigMap, chaos object, namespace)."""
    g = groups.get(eid)
    if g is not None:
        if g.get("kind") not in K8S_KINDS:
            return None
        for f in g.get("filter") or []:
            base = re.sub(r"(\\b|-\.\*|\.\*|\$|\^)", "", f)
            if base in SERVICES:
                return base
    base = re.sub(r"-\d+$", "", eid)
    base = re.sub(r"-(pod|service|deployment|replicaset|statefulset)$", "", base)
    base = base.removeprefix("otel-demo-")
    return NORMS.get(norm(base))


def load_yaml(path):
    try:
        import yaml
        return yaml.safe_load(path.read_text())
    except ImportError:
        out = subprocess.run(["ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.load_file(ARGV[0]))", str(path)],
                             check=True, capture_output=True, text=True).stdout
        return json.loads(out)


def label(gt_path):
    """root: the demo service the root-cause entity is, or else the first demo service on its
    propagation chain (the service a ConfigMap, chaos object or namespace acts on)."""
    g = load_yaml(gt_path)
    g = g.get("spec", g)
    groups = {x["id"]: x for x in g.get("groups") or []}
    roots = [x for x in g.get("groups") or [] if x.get("root_cause")]
    root_entity = roots[0] if roots else None
    chain = []
    for p in g.get("propagations") or []:
        for e in (p["source"], p["target"]):
            s = service_of_entity(e, groups)
            if s and s not in chain:
                chain.append(s)
    direct = service_of_entity(root_entity["id"], groups) if root_entity else None
    root = direct or (chain[0] if chain else None)
    faults = g.get("fault") or []
    rid = root_entity["id"] if root_entity else None
    f = next((x for x in faults if rid in (x["entity"].get("group_id"), x["entity"].get("name"))), faults[-1] if faults else {})
    return {
        "root": root,
        "root_rule": "entity" if direct else ("first service on the propagation chain" if root else "none"),
        "root_entity": f"{root_entity['kind']}/{root_entity['id']}" if root_entity else None,
        "fault": f.get("category", "unknown"),
        "mechanism": f.get("fault_mechanism"),
        "chain": chain,
    }


def rows(path):
    with open(path, newline="") as fh:
        yield from csv.DictReader(fh, delimiter="\t")


def value(r):
    try:
        v = float(r["value"])
    except ValueError:
        return None
    return v if v == v and abs(v) != float("inf") else None


TAG = lambda k: re.compile(r"'" + k + r"': '([^']*)'")
KIND, CONTAINER = TAG("span_kind"), TAG("container")


def increments(series):
    """Per series {t: cumulative value} -> {step: summed increase}, a fall counting as a reset."""
    out = defaultdict(float)
    for pts in series.values():
        prev = None
        for t in sorted(pts):
            v = pts[t]
            if prev is not None:
                out[t] += v - prev if v >= prev else v
            prev = v
    return out


def metrics(case):
    cols = defaultdict(dict)
    for f in sorted((case / "metrics").glob("service_*_raw.tsv")):
        svc = f.name[len("service_"):-len("_raw.tsv")]
        if svc not in SERVICES:
            continue
        errs, buckets = defaultdict(dict), defaultdict(lambda: defaultdict(dict))
        for r in rows(f):
            t = int(ts(r["timestamp"]) // STEP * STEP)
            v = value(r)
            if v is None:
                continue
            if r["metric_name"] == "traces_span_metrics_calls_total":
                errs[r["tags"]][t] = v
                continue
            m = KIND.search(r["tags"])
            if r["metric_name"] == "traces_span_metrics_duration_milliseconds_bucket" and r["bucket_le"] \
                    and m and m.group(1) in ("SPAN_KIND_SERVER", "SPAN_KIND_CONSUMER"):
                buckets[float(r["bucket_le"])][r["tags"]][t] = v
        if errs:
            cols[f"{svc}_errors"].update(increments(errs))
        per_le = {le: increments(s) for le, s in buckets.items()}
        les = sorted(per_le)
        for t in sorted({t for d in per_le.values() for t in d}):
            cum = [per_le[le].get(t, 0.0) for le in les]
            total = max(cum) if cum else 0
            cols[f"{svc}_requests"][t] = total
            if total > 0:
                i = next(i for i, c in enumerate(cum) if c >= 0.95 * total)
                cols[f"{svc}_latency_p95_ms"][t] = les[i] if les[i] != float("inf") else les[i - 1] if i else 0.0
    cpu, mem, thr = defaultdict(dict), defaultdict(lambda: defaultdict(dict)), defaultdict(dict)
    for f in sorted((case / "metrics").glob("pod_*_raw.tsv")):
        pod = f.name[len("pod_"):-len("_raw.tsv")]
        svc = service_of_pod(pod)
        if svc is None:
            continue
        for r in rows(f):
            name = r["metric_name"]
            if name not in ("container_cpu_usage_seconds_total", "container_memory_working_set_bytes", "container_cpu_cfs_throttled_periods_total"):
                continue
            m = CONTAINER.search(r["tags"])
            if not m or m.group(1) in ("", "POD"):
                continue
            t = int(ts(r["timestamp"]) // STEP * STEP)
            v = value(r)
            if v is None:
                continue
            key = (svc, pod, r["tags"])
            if name == "container_cpu_usage_seconds_total":
                cpu[key][t] = v
            elif name == "container_cpu_cfs_throttled_periods_total":
                thr[key][t] = v
            else:
                mem[svc][(pod, r["tags"])][t] = v
    for name, src, scale in (("cpu_cores", cpu, 1.0 / STEP), ("cpu_throttled", thr, 1.0)):
        by_svc = defaultdict(dict)
        for key, pts in src.items():
            by_svc[key[0]][key] = pts
        for svc, series in by_svc.items():
            for t, v in increments(series).items():
                cols[f"{svc}_{name}"][t] = v * scale
    for svc, series in mem.items():
        acc = defaultdict(float)
        for pts in series.values():
            for t, v in pts.items():
                acc[t] += v
        cols[f"{svc}_memory_bytes"].update(acc)
    return cols


def write_metrics(cols, path):
    names = sorted(cols)
    times = sorted({t for c in cols.values() for t in c})
    with open(path, "w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(["time"] + names)
        for t in times:
            w.writerow([t] + [("%.6g" % cols[n][t]) if t in cols[n] else "" for n in names])
    return len(names), len(times), times[0], times[-1]


def logs(case, path):
    n = 0
    with open(path, "w") as out:
        for r in rows(case / "otel_logs_raw.tsv"):
            if not r["ServiceName"]:
                continue
            rec = {"ts": int(ts(r["Timestamp"]) * 1000), "service": r["ServiceName"], "message": r["Body"].strip()}
            if r["SeverityText"]:
                rec["level"] = r["SeverityText"]
            out.write(json.dumps(rec) + "\n"); n += 1
    return n


STATUS = {"Error": "STATUS_CODE_ERROR", "Ok": "STATUS_CODE_OK", "Unset": "STATUS_CODE_UNSET"}


def traces(case, path):
    n = 0
    with open(path, "w") as out:
        for r in rows(case / "otel_traces_raw.tsv"):
            rec = {"trace_id": r["TraceId"], "span_id": r["SpanId"], "parent_span_id": r["ParentSpanId"] or None,
                   "service": r["ServiceName"], "start_ms": int(ts(r["Timestamp"]) * 1000),
                   "duration_us": int(r["Duration"]) // 1000, "status": STATUS.get(r["StatusCode"], r["StatusCode"])}
            out.write(json.dumps(rec) + "\n"); n += 1
    return n


def alerts(case):
    """Distinct alerts over all snapshots, keyed by name, service and activeAt."""
    seen, dropped = {}, set()
    for f in sorted((case / "alerts").glob("*.json")):
        doc = json.loads(f.read_text())
        items = doc["data"]["alerts"] if isinstance(doc, dict) else doc
        for a in items:
            if a.get("state") != "firing":
                continue
            lab = a["labels"]
            svc = lab.get("service_name")
            if svc is None and lab.get("namespace") == NAMESPACE:
                svc = next((lab[k] for k in ("deployment", "statefulset", "horizontalpodautoscaler") if lab.get(k) in SERVICES), None)
                if svc is None and lab.get("pod"):
                    svc = service_of_pod(lab["pod"])
            if svc not in SERVICES or lab.get("severity") == "none":
                dropped.add(lab.get("alertname")); continue
            key = (lab.get("alertname"), svc, a["activeAt"])
            if key not in seen:
                seen[key] = {"labels": {"alertname": lab.get("alertname"), "service": svc, "severity": lab.get("severity", ""), "namespace": NAMESPACE},
                             "annotations": a.get("annotations", {}), "startsAt": a["activeAt"]}
    return sorted(seen.values(), key=lambda a: a["startsAt"]), sorted(x for x in dropped if x)


def deployments(case, installs=False):
    """A ReplicaSet scaled up from 0 for a deployment that already had another one; with
    installs, each deployment's first ReplicaSet too."""
    first, out, seen = {}, [], set()
    evs = []
    for r in rows(case / "k8s_events_raw.tsv"):
        o = json.loads(r["Body"]).get("object", {})
        io = o.get("involvedObject", {})
        if io.get("namespace") != NAMESPACE or o.get("reason") != "ScalingReplicaSet" or io.get("kind") != "Deployment":
            continue
        m = re.match(r"Scaled up replica set (\S+) from 0 to", o.get("message", ""))
        uid = o.get("metadata", {}).get("uid")
        if not m or uid in seen:
            continue
        seen.add(uid)
        evs.append((o.get("firstTimestamp") or o.get("eventTime"), io["name"], m.group(1)))
    for at, dep, rs in sorted(evs):
        if dep not in SERVICES:
            continue
        if dep not in first:
            first[dep] = rs
            if installs:
                out.append({"service": dep, "version": rs.removeprefix(dep + "-"), "at": at})
            continue
        if rs != first[dep]:
            out.append({"service": dep, "version": rs.removeprefix(dep + "-"), "at": at})
    return out


def k8s_events(case, path):
    """The event rows, less those that name a chaos-mesh object; returns how many were kept."""
    kept = 0
    with open(case / "k8s_events_raw.tsv", newline="") as src, open(path, "w", newline="") as dst:
        r = csv.reader(src, delimiter="\t")
        w = csv.writer(dst, delimiter="\t", lineterminator="\n")
        head = next(r)
        body = head.index("Body")
        w.writerow(head)
        for row in r:
            if "chaos-mesh.org" in row[body]:
                continue
            w.writerow(row); kept += 1
    return kept


def export(case, out, catalog, open_at, with_k8s=False, installs=False):
    cid = "c-" + hashlib.sha256(case.name.encode()).hexdigest()[:10]
    lab = label(case / "ground_truth.yaml")
    d = out / cid
    (d / ".ograph").mkdir(parents=True, exist_ok=True)
    al, dropped = alerts(case)
    ncol, nrow, first, last = write_metrics(metrics(case), d / "metrics.csv")
    recorded = [a for a in al if ts(a["startsAt"]) >= first - STEP]
    paging = [a for a in recorded if a["labels"]["severity"].lower() in PAGING]
    first_alert = ts((paging or recorded)[0]["startsAt"]) if recorded else last
    opened = first_alert if open_at == "first-alert" else last
    (d / "alerts.json").write_text(json.dumps({"alerts": al}))
    dep = deployments(case, installs)
    with open(d / "deployments.jsonl", "w") as fh:
        for r in dep:
            fh.write(json.dumps(r) + "\n")
    nlog = logs(case, d / "logs.jsonl")
    nspan = traces(case, d / "traces.jsonl")
    inc = {"id": f"INC-{cid[2:8].upper()}", "title": "Storefront degraded", "service": ENTRY,
           "opened": int(opened), "severity": "SEV2", "status": "open"}
    (d / "incidents.json").write_text(json.dumps([inc]))
    sources = [("catalog", str(catalog)), ("incidents", "incidents.json"), ("alerts", "alerts.json"),
               ("deployments", "deployments.jsonl"), ("logs", "logs.jsonl"), ("metrics", "metrics.csv"), ("traces", "traces.jsonl")]
    nk8s = None
    if with_k8s:
        nk8s = k8s_events(case, d / "k8s-events.tsv")
        sources.append(("k8s_events", "k8s-events.tsv"))
    cfg = "".join(f'[[source]]\nkind = "{k}"\npath = "{p}"\n\n' for k, p in sources)
    (d / ".ograph" / "config.toml").write_text(cfg + "[correlation]\nwindow_s = 1800\n")
    if not recorded:
        lab["unscored"] = "no alert fires, so there is no detection time; the incident opens at the last metric point"
    lab.update({"suite": "ITBench-SRE", "rep": 1, "inject": int(first_alert), "incident": inc["id"], "traces": nspan > 0, "scenario": case.name})
    stats = {"alerts": len(al), "alerts_dropped": dropped, "deployments": dep, "metric_columns": ncol, "metric_rows": nrow,
             "log_lines": nlog, "spans": nspan, "opened": inc["opened"]}
    if nk8s is not None:
        stats["k8s_event_rows"] = nk8s
    return cid, lab, stats


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--only", default=None)
    ap.add_argument("--open", choices=["first-alert", "snapshot-end"], default="first-alert",
                    help="when the incident opens: the first alert, or the last metric point (the whole snapshot is before it)")
    ap.add_argument("--k8s-events", action="store_true",
                    help="also write k8s-events.tsv and a k8s_events source (off: the baseline export)")
    ap.add_argument("--installs", action="store_true",
                    help="also write each deployment's first ReplicaSet (the install) as a deployment, so the version before a rollout is known")
    a = ap.parse_args()
    data, out = pathlib.Path(a.data), pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    catalog = install_fixture(FIXTURE)
    cases = sorted((p for p in data.glob("Scenario-*") if (p / "ground_truth.yaml").exists()), key=lambda p: int(p.name.split("-")[1]))
    if a.only:
        cases = [c for c in cases if c.name in a.only.split(",")]
    labels_path, stats_path = out / "labels.json", out / "export-stats.json"
    labels = json.loads(labels_path.read_text()) if labels_path.exists() else {}
    unscored = json.loads((out / "unscored.json").read_text()) if (out / "unscored.json").exists() else {}
    stats = json.loads(stats_path.read_text()) if stats_path.exists() else {}
    with cf.ProcessPoolExecutor(a.jobs) as ex:
        for cid, lab, st in ex.map(export, cases, [out] * len(cases), [catalog] * len(cases), [a.open] * len(cases), [a.k8s_events] * len(cases), [a.installs] * len(cases)):
            labels.pop(cid, None); unscored.pop(cid, None)
            (labels if lab["root"] and "unscored" not in lab else unscored)[cid] = lab
            stats[cid] = st
            print(cid, lab["scenario"], lab["root"], lab["fault"], f"{st['spans']} spans, {st['log_lines']} log lines, {st['alerts']} alerts", flush=True)
    labels_path.write_text(json.dumps(dict(sorted(labels.items())), indent=1))
    (out / "unscored.json").write_text(json.dumps(dict(sorted(unscored.items())), indent=1))
    stats_path.write_text(json.dumps(dict(sorted(stats.items())), indent=1))


if __name__ == "__main__":
    main()
