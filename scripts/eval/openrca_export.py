#!/usr/bin/env python3
"""Export OpenRCA failures (microsoft/OpenRCA, ICLR 2025) into ograph workspaces with opaque ids,
like rcaeval_export.py and itbench_export.py.

Each row of a system's record.csv (one failure: epoch time, component, reason) becomes
`OUT/c-<sha256(system/row/time)[:10]>/` holding that system's telemetry around the failure in
ograph's input formats, and a `.ograph/config.toml`. record.csv is read only to cut the windows
and to write `OUT/labels.json`, which only the scorer reads. query.csv is not read.

Time. record.csv's `timestamp` is epoch seconds and its `datetime` is the same instant written in
UTC+8 (OpenRCA's README FAQ: "All faults are recorded in the UTC+8 timezone"); the telemetry day
folders `YYYY_MM_DD` are UTC+8 days. Everything here works in epoch seconds; the UTC+8 day only
picks folders.

Windows, per failure at time t:
- metrics.csv: [t - 7200, t + 900]. The container KPIs are sampled every 60 or 120 s, and ograph
  skips a series of fewer than 40 points, so two hours of history are needed.
- logs.jsonl, traces.jsonl: [t - 3600, t + 900]. Traces are sampled by trace id (1 in
  --trace-sample, whole traces kept), since a Bank day holds about 24 million spans.
- incidents.json: one incident, neutral title "Service degraded", SEV2, on the system's entry
  component, opened --detect-lag seconds (default 300) after t, as rcaeval_export.py does.

OpenRCA failures can overlap: two rows of record.csv may lie within one window. A case keeps all
telemetry in its window; labels.json lists the other failures in [t - 1800, t + detect-lag] as
`others` so a score can be read with them in mind.

Systems (--system): bank, telecom, market-cloudbed-1, market-cloudbed-2.
- bank: metric_container.csv -> `<cmdb_id>_<kpi slug>` columns; metric_app.csv is per synthetic
  transaction (ServiceTest1..N), not per component, and is not exported. log_service.csv ->
  {"ts", "service", "message": "<log_name>: <value>"}, no level. trace_span.csv: `duration` in
  milliseconds, no status column, so no span fails; `timestamp` is milliseconds except on
  2021_03_23 to 2021_03_25, where it is seconds; a span whose parent_id is its own span_id is a root.
- telecom: names written with `-` for `_` (db_003 -> db-003), since ograph splits a metrics column
  at its first underscore. metric_container, _middleware, _node, _service -> `<cmdb_id>_<name>`;
  metric_app.csv -> `osb-001_avg-time`, `_num`, `_succee-rate`. No logs. Spans fail when
  `success` is not True; a JDBC span also yields a child span on its dsName database.
- market-*: pods as traces and logs name them (adservice-2); metric_container's `node-x.pod`
  gives the pod; metric_node per node; metric_service `<svc>-grpc` -> `<svc>_grpc-rr` etc.;
  metric_runtime `adservice.ts:8088` -> adservice, `adservice2.ts` -> adservice2-0. log_service
  only (log_proxy, the mesh's access log, 3 to 4 GB a day, is not exported); level from its
  `severity:` prefix. Span `duration` is microseconds; a span fails on a non-zero gRPC code or an
  HTTP status of 500 or more. metric_mesh is not exported.
A source with no rows in a case's window is left out of its config.toml. Spans with no component
are dropped.

The catalog is scripts/eval/fixtures/openrca-<system>/catalog-info.yaml, written and installed (a
one-commit git repository under data/fixtures/, as the other exporters do) by the `catalog`
subcommand from trace parent/child pairs on the given days, which must hold no failure unless
--outside-failures, which then reads only spans outside [t - 300, t + 1800] of every failure.

Usage:
  openrca_export.py catalog --data data/openrca/raw/Bank --system bank --days 2021_03_05
  openrca_export.py catalog --data data/openrca/raw/Telecom --system telecom --days 2020_04_20
  openrca_export.py catalog --data data/openrca/raw/Market/cloudbed-1 --system market-cloudbed-1
                            --days 2022_03_20,2022_03_21 --outside-failures --trace-sample 10
  openrca_export.py export  --data data/openrca/raw/Bank --system bank --out data/openrca-bank-cases
                            [--jobs 4] [--trace-sample 10] [--detect-lag 300] [--only N,M]
"""
import argparse, collections, concurrent.futures as cf, csv, datetime as dt, hashlib, json, pathlib, re, shutil, subprocess, zlib

csv.field_size_limit(1 << 30)
REPO = pathlib.Path(__file__).resolve().parents[2]
UTC8 = dt.timezone(dt.timedelta(hours=8))
METRIC_BEFORE, OTHER_BEFORE, AFTER = 7200, 3600, 900


def slug(s):
    return re.sub(r"[^A-Za-z0-9]+", "-", s).strip("-").lower()


def bank_metrics(day):
    for r in csv.DictReader(open(day / "metric" / "metric_container.csv", newline="")):
        yield int(r["timestamp"]), f"{r['cmdb_id']}_{slug(r['kpi_name'])}", r["value"]


def bank_logs(day):
    for r in csv.DictReader(open(day / "log" / "log_service.csv", newline="")):
        msg = " ".join(r["value"].split())
        yield int(r["timestamp"]), {"ts": int(r["timestamp"]) * 1000, "service": r["cmdb_id"], "message": f"{r['log_name']}: {msg}"}


def bank_spans(day):
    """(ms, trace_id, span_id, parent_span_id or None, cmdb_id, duration_ms, status or None)."""
    for r in csv.DictReader(open(day / "trace" / "trace_span.csv", newline="")):
        p, ms = r["parent_id"], int(r["timestamp"])
        yield ms * 1000 if ms < 10**11 else ms, r["trace_id"], r["span_id"], (None if p == r["span_id"] or not p else p), r["cmdb_id"], float(r["duration"]), None


def tname(x):
    """Telecom names hold underscores (db_003); ograph splits a metrics column at its first one."""
    return x.replace("_", "-")


def telecom_metrics(day):
    for f in ("metric_container", "metric_middleware", "metric_node", "metric_service"):
        for r in csv.DictReader(open(day / "metric" / f"{f}.csv", newline="")):
            yield int(r["timestamp"]) // 1000, f"{tname(r['cmdb_id'])}_{slug(r['name'])}", r["value"]
    for r in csv.DictReader(open(day / "metric" / "metric_app.csv", newline="")):
        for k in ("avg_time", "num", "succee_rate"):
            yield int(r["startTime"]) // 1000, f"{tname(r['serviceName'])}_{slug(k)}", r[k]


def telecom_spans(day):
    """A JDBC span also yields a child span on the database it names (dsName), with the same
    duration and status: the database's latency as its caller saw it."""
    for r in csv.DictReader(open(day / "trace" / "trace_span.csv", newline="")):
        p, st = r["pid"], (None if r["success"] == "True" else "error")
        ms, dur = int(r["startTime"]), float(r["elapsedTime"])
        yield ms, r["traceId"], r["id"], (None if p in ("", "None") else p), tname(r["cmdb_id"]), dur, st
        if r["callType"] == "JDBC" and r["dsName"]:
            yield ms, r["traceId"], r["id"] + "-db", r["id"], tname(r["dsName"]), dur, st


# Telecom hosts from AppTelecomDeploymentList.xlsx (OpenRCA's Google Drive folder, linked from the
# README FAQ), columns Host and Name: a component depends on the node it runs on.
TELECOM_HOSTS = {**{f"redis-{i:03d}": f"os-{3 + (i - 1) // 4:03d}" for i in range(1, 13)},
                 **{f"docker-{i:03d}": f"os-{17 + (i - 1) % 4:03d}" for i in range(1, 9)}}

def market_pod(cmdb):
    """`node-5.adservice-2` -> (node-5, adservice-2); a pod name as traces and logs write it."""
    node, _, pod = cmdb.partition(".")
    return node, pod


def market_service(name):
    """The service a pod belongs to: adservice-2, adservice2-0 -> adservice; redis-cart2-0 -> redis-cart."""
    return re.sub(r"2?-\d+$", "", name) if re.search(r"service2?-\d+$|frontend2?-\d+$|redis-cart2?-\d+$", name) else name


def market_metrics(day):
    for r in csv.DictReader(open(day / "metric" / "metric_container.csv", newline="")):
        yield int(r["timestamp"]), f"{market_pod(r['cmdb_id'])[1]}_{slug(r['kpi_name'])}", r["value"]
    for r in csv.DictReader(open(day / "metric" / "metric_node.csv", newline="")):
        yield int(r["timestamp"]), f"{r['cmdb_id']}_{slug(r['kpi_name'])}", r["value"]
    for r in csv.DictReader(open(day / "metric" / "metric_service.csv", newline="")):
        svc, _, proto = r["service"].rpartition("-")
        if not svc:
            continue
        for k in ("rr", "sr", "mrt", "count"):
            yield int(r["timestamp"]), f"{svc}_{proto}-{k}", r[k]
    for r in csv.DictReader(open(day / "metric" / "metric_runtime.csv", newline="")):
        app = r["cmdb_id"].split(".ts:")[0]
        yield int(r["timestamp"]), f"{app + '-0' if app.endswith('2') else app}_{slug(r['kpi_name'])}", r["value"]


def market_logs(day):
    for r in csv.DictReader(open(day / "log" / "log_service.csv", newline="")):
        msg = " ".join(r["value"].split())
        m = re.match(r"severity: (\w+), message: (.*)", msg)
        rec = {"ts": int(r["timestamp"]) * 1000, "service": r["cmdb_id"], "message": m.group(2) if m else msg}
        if m:
            rec["level"] = m.group(1)
        yield int(r["timestamp"]), rec


def market_status(kind, code):
    if code in ("", "0", "OK", "Ok"):
        return None
    if code.isdigit():
        n = int(code)
        return "error" if (n >= 500 if kind == "http" else n != 0) else None
    return "error"


def market_spans(day):
    """`duration` is microseconds; `status_code` is a gRPC code on rpc spans and an HTTP status on http spans."""
    for r in csv.DictReader(open(day / "trace" / "trace_span.csv", newline="")):
        p = r["parent_span"]
        yield int(r["timestamp"]), r["trace_id"], r["span_id"], (p or None), r["cmdb_id"], float(r["duration"]) / 1000, market_status(r["type"], r["status_code"])


def market_hosts(data, days):
    """Pod -> node from metric_container.csv's `node-x.pod` names (OpenRCA's README FAQ points there)."""
    hosts = {}
    for d in days:
        for r in csv.DictReader(open(data / "telemetry" / d / "metric" / "metric_container.csv", newline="")):
            node, pod = market_pod(r["cmdb_id"])
            hosts[pod] = node
    return hosts


# system -> (fixture, entry component, readers). The entry is a component with no telemetry that
# stands for the system's clients: OpenRCA's queries say only that "a failure was detected in the
# system", so the incident is on the whole system, not on one service.
SYSTEMS = {
    "bank": {"fixture": "openrca-bank", "entry": "client", "metrics": bank_metrics, "logs": bank_logs, "spans": bank_spans, "name": str},
    "telecom": {"fixture": "openrca-telecom", "entry": "client", "metrics": telecom_metrics, "logs": None, "spans": telecom_spans, "name": tname, "hosts": TELECOM_HOSTS},
    **{f"market-{c}": {"fixture": f"openrca-market-{c}", "entry": "client", "metrics": market_metrics, "logs": market_logs, "spans": market_spans,
                       "name": str, "hosts": market_hosts, "group": market_service} for c in ("cloudbed-1", "cloudbed-2")},
}


def day_dir(data, t):
    return data / "telemetry" / dt.datetime.fromtimestamp(t, UTC8).strftime("%Y_%m_%d")


def failures(data):
    """record.csv rows in time order, each with its row number in the file."""
    rows = list(csv.DictReader(open(data / "record.csv", newline="")))
    out = []
    for i, r in enumerate(rows):
        if not r["timestamp"].strip():
            continue
        t = int(float(r["timestamp"]))
        if dt.datetime.fromtimestamp(t, UTC8).strftime("%Y-%m-%d %H:%M:%S") != r["datetime"].strip():
            raise SystemExit(f"record.csv row {i + 2}: timestamp {t} is not datetime {r['datetime']} in UTC+8")
        out.append({"row": i + 2, "t": t, "component": r["component"], "reason": r["reason"].strip(), "level": r["level"], "datetime": r["datetime"].strip()})
    return sorted(out, key=lambda f: f["t"])


# ---- catalog -------------------------------------------------------------------------------

def derive_catalog(a):
    sysd = SYSTEMS[a.system]
    data = pathlib.Path(a.data)
    held = {dt.datetime.fromtimestamp(f["t"], UTC8).strftime("%Y_%m_%d") for f in failures(data)}
    days = a.days.split(",")
    bad = [d for d in days if d in held]
    if bad and not a.outside_failures:
        raise SystemExit(f"days {bad} hold scored failures; --outside-failures uses only the spans outside every failure's window")
    near = {m for f in failures(data) for m in range((f["t"] - 300) // 60, (f["t"] + 1800) // 60 + 1)}
    group = sysd.get("group", lambda c: c)
    pairs, comps, kept, dropped = collections.Counter(), set(), 0, 0
    for d in days:
        owner = {}
        spans = []
        for ms, tr, sp, par, cmdb, _, _ in sysd["spans"](data / "telemetry" / d):
            if not cmdb or zlib.crc32(tr.encode()) % a.trace_sample:
                continue
            if a.outside_failures and ms // 60000 in near:
                dropped += 1
                continue
            kept += 1
            owner[(tr, sp)] = cmdb
            spans.append((tr, par, cmdb))
        for tr, par, cmdb in spans:
            comps.add(cmdb)
            pc = owner.get((tr, par)) if par else None
            if pc is not None and group(pc) != group(cmdb):
                pairs[(group(pc), group(cmdb))] += 1
        for _, col, _ in sysd["metrics"](data / "telemetry" / d):
            comps.add(col.split("_", 1)[0])
    labelled = {sysd["name"](f["component"]) for f in failures(data)}
    comps |= labelled
    deps = collections.defaultdict(set)
    for (p, c), n in pairs.items():
        if n >= a.min_spans:
            deps[p].add(c)
    hosts = sysd.get("hosts", {})
    hosts = hosts(data, days) if callable(hosts) else hosts
    for c, h in hosts.items():
        deps[c].add(h)
    members = {c for c in comps | set(hosts) if group(c) != c}
    for c in members:
        deps[group(c)].add(c)
        comps.add(group(c))
    called = {x for v in deps.values() for x in v}
    entry = sysd["entry"]
    # Components nothing calls: the trace roots, and those no edge reaches, in scope only through it.
    deps[entry] = {c for c in comps if c not in called}
    out = [f"# Derived by scripts/eval/openrca_export.py catalog from {a.data} days {a.days}:",
           f"# component A depends on B when at least {a.min_spans} spans of A have a child span of B"
           + (" (spans grouped by service)" if members else "")
           + (f", and on the node it runs on ({len(hosts)} pairs from {'AppTelecomDeploymentList.xlsx' if a.system == 'telecom' else 'metric_container.csv names'})" if hosts else "")
           + (f"; a service depends on each of its {len(members)} pods" if members else "")
           + (f". Spans within [t - 300 s, t + 1800 s] of any failure are left out ({dropped} of {dropped + kept})" if a.outside_failures else "")
           + (f"; 1 trace in {a.trace_sample} read" if a.trace_sample > 1 else "") + ".",
           f"# '{entry}' has no telemetry; it stands for the system's clients and depends on every",
           f"# component nothing else calls, so that every component is in the incident's scope:",
           f"# {', '.join(sorted(deps[entry]))}."]
    for c in [entry] + sorted(comps - {entry}):
        out += ["---", "apiVersion: backstage.io/v1alpha1", "kind: Component", "metadata:", f"  name: {c}",
                "spec:", "  type: service", f"  owner: openrca-{a.system}", f"  system: openrca-{a.system}"]
        if deps.get(c):
            out.append("  dependsOn:")
            out += [f"    - component:{x}" for x in sorted(deps[c])]
    dest = REPO / "scripts" / "eval" / "fixtures" / sysd["fixture"] / "catalog-info.yaml"
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text("\n".join(out[:5]) + "\n" + "\n".join(out[6:]) + "\n")
    print(f"{dest}: {len(comps) + 1} components, {sum(len(v) for v in deps.values())} edges; installed at {install_fixture(sysd['fixture'])}")
    for (p, c), n in sorted(pairs.items()):
        print(f"  {p} -> {c}: {n} spans")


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


# ---- export --------------------------------------------------------------------------------

def case_id(system, f):
    return "c-" + hashlib.sha256(f"openrca/{system}/{f['row']}/{f['t']}".encode()).hexdigest()[:10]


def cut_day(system, day, cases, out, trace_sample):
    """Stream one telemetry day once and write each case's share of it to OUT/<cid>/.parts/."""
    sysd = SYSTEMS[system]
    by_min = collections.defaultdict(list)
    for cid, t in cases:
        lo = (t - METRIC_BEFORE) // 60
        for m in range(lo, (t + AFTER) // 60 + 1):
            by_min[m].append((cid, t))
    counts = collections.Counter()

    def open_parts(kind):
        hs = {}
        for cid, _ in cases:
            p = out / cid / ".parts"
            p.mkdir(parents=True, exist_ok=True)
            hs[cid] = open(p / f"{day.name}.{kind}", "w")
        return hs

    hs = open_parts("metrics")
    for t, col, v in sysd["metrics"](day):
        for cid, ft in by_min.get(t // 60, ()):
            if ft - METRIC_BEFORE <= t <= ft + AFTER:
                hs[cid].write(f"{t},{col},{v}\n"); counts[(cid, "metrics")] += 1
    for h in hs.values():
        h.close()
    hs = open_parts("logs")
    for t, rec in sysd["logs"](day) if sysd["logs"] else ():
        line = None
        for cid, ft in by_min.get(t // 60, ()):
            if ft - OTHER_BEFORE <= t <= ft + AFTER:
                line = line or json.dumps(rec) + "\n"
                hs[cid].write(line); counts[(cid, "logs")] += 1
    for h in hs.values():
        h.close()
    hs = open_parts("traces")
    for ms, tr, sp, par, cmdb, dur, st in sysd["spans"](day):
        t = ms // 1000
        hit = by_min.get(t // 60)
        if not hit or not cmdb or zlib.crc32(tr.encode()) % trace_sample:
            continue
        line = None
        for cid, ft in hit:
            if ft - OTHER_BEFORE <= t <= ft + AFTER:
                line = line or json.dumps({"trace_id": tr, "span_id": sp, "parent_span_id": par, "service": cmdb,
                                           "start_ms": ms, "duration_us": int(dur * 1000), "status": st}) + "\n"
                hs[cid].write(line); counts[(cid, "traces")] += 1
    for h in hs.values():
        h.close()
    return day.name, {f"{c}/{k}": n for (c, k), n in counts.items()}


def assemble(d):
    """Join a case's day parts in day order: metrics pivoted to one CSV, logs and traces concatenated."""
    parts = sorted((d / ".parts").iterdir())
    cols = collections.defaultdict(dict)
    for p in parts:
        if p.suffix == ".metrics":
            for line in open(p):
                t, col, v = line.rstrip("\n").split(",")
                cols[col][int(t)] = v
    names = sorted(cols)
    times = sorted({t for c in cols.values() for t in c})
    with open(d / "metrics.csv", "w") as fh:
        fh.write(",".join(["time"] + names) + "\n")
        for t in times:
            fh.write(",".join([str(t)] + [cols[n].get(t, "") for n in names]) + "\n")
    for kind in ("logs", "traces"):
        ps = [p for p in parts if p.suffix == "." + kind and p.stat().st_size]
        if not ps:
            continue
        with open(d / f"{kind}.jsonl", "w") as fh:
            for p in ps:
                with open(p) as src:
                    shutil.copyfileobj(src, fh)
    shutil.rmtree(d / ".parts")
    return len(names), len(times)


def export(a):
    sysd = SYSTEMS[a.system]
    data, out = pathlib.Path(a.data), pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    catalog = install_fixture(sysd["fixture"])
    fs = failures(data)
    if a.only:
        keep = {int(x) for x in a.only.split(",")}
        chosen = [f for f in fs if f["row"] in keep]
    else:
        chosen = fs
    days = collections.defaultdict(list)
    labels = {}
    for f in chosen:
        cid = case_id(a.system, f)
        d = out / cid
        if d.exists():
            shutil.rmtree(d)
        (d / ".ograph").mkdir(parents=True)
        for t in (f["t"] - METRIC_BEFORE, f["t"] + AFTER):
            dd = day_dir(data, t)
            if dd.exists() and (cid, f["t"]) not in days[dd]:
                days[dd].append((cid, f["t"]))
        inc = {"id": f"INC-{cid[2:8].upper()}", "title": "Service degraded", "service": sysd["entry"],
               "opened": f["t"] + a.detect_lag, "severity": "SEV2", "status": "open"}
        (d / "incidents.json").write_text(json.dumps([inc]))
        others = [{"component": sysd["name"](g["component"]), "reason": g["reason"], "offset_s": g["t"] - f["t"]}
                  for g in fs if g is not f and f["t"] - 1800 <= g["t"] <= f["t"] + a.detect_lag]
        labels[cid] = {"suite": f"OpenRCA-{a.system}", "root": sysd["name"](f["component"]), "component": f["component"], "fault": f["reason"], "level": f["level"],
                       "rep": 1, "inject": f["t"], "datetime_utc8": f["datetime"], "record_row": f["row"],
                       "incident": inc["id"], "traces": True, "others": others}
    stats = collections.defaultdict(dict)
    with cf.ProcessPoolExecutor(a.jobs) as ex:
        futs = [ex.submit(cut_day, a.system, dd, cs, out, a.trace_sample) for dd, cs in sorted(days.items())]
        for fu in cf.as_completed(futs):
            name, counts = fu.result()
            print("day", name, sum(counts.values()), "rows", flush=True)
            for k, n in counts.items():
                cid, kind = k.split("/")
                stats[cid][kind] = stats[cid].get(kind, 0) + n
        for cid, (ncol, nrow) in zip(labels, ex.map(assemble, [out / c for c in labels])):
            stats[cid].update({"metric_columns": ncol, "metric_rows": nrow})
    for cid in labels:
        d = out / cid
        sources = [("catalog", str(catalog)), ("incidents", "incidents.json")] \
            + [(k, f) for k, f in (("logs", "logs.jsonl"), ("metrics", "metrics.csv"), ("traces", "traces.jsonl")) if (d / f).exists()]
        cfg = "".join(f'[[source]]\nkind = "{k}"\npath = "{p}"\n\n' for k, p in sources)
        (d / ".ograph" / "config.toml").write_text(cfg + "[correlation]\nwindow_s = 1800\n")
        labels[cid]["traces"] = (d / "traces.jsonl").exists()
    lp, sp = out / "labels.json", out / "export-stats.json"
    old = json.loads(lp.read_text()) if lp.exists() and a.only else {}
    olds = json.loads(sp.read_text()) if sp.exists() and a.only else {}
    old.update(labels); olds.update(stats)
    lp.write_text(json.dumps(dict(sorted(old.items())), indent=1))
    sp.write_text(json.dumps(dict(sorted(olds.items())), indent=1))
    for cid in labels:
        print(cid, labels[cid]["root"], labels[cid]["fault"], stats[cid])


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("catalog")
    c.add_argument("--data", required=True); c.add_argument("--system", required=True, choices=SYSTEMS)
    c.add_argument("--days", required=True); c.add_argument("--min-spans", type=int, default=10)
    c.add_argument("--trace-sample", type=int, default=1); c.add_argument("--outside-failures", action="store_true")
    e = sub.add_parser("export")
    e.add_argument("--data", required=True); e.add_argument("--system", required=True, choices=SYSTEMS)
    e.add_argument("--out", required=True); e.add_argument("--jobs", type=int, default=4)
    e.add_argument("--trace-sample", type=int, default=10); e.add_argument("--detect-lag", type=int, default=300)
    e.add_argument("--only", default=None, help="record.csv row numbers (2 is the first data row)")
    a = ap.parse_args()
    derive_catalog(a) if a.cmd == "catalog" else export(a)


if __name__ == "__main__":
    main()
