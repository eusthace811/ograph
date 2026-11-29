#!/usr/bin/env python3
"""Measures the alerts-remediation lane (docs/evidence/precision/alerts-remediation.txt).

  variants  mirror an ITBench export twice under WORK: <name>-conv (the converted alerts.json)
            and <name>-raw (the scenario's raw alerts/ directory, every snapshot file as
            ITBench wrote it, as the alerts source)
  agree     per scenario, the ALERT events (application, alert name, time) of the -conv and
            -raw stores, and every raw event the conversion lacks; then the runbook check:
            each raw-store alert's evt:runbook values against the runbook annotations of the
            raw records that name the same alert
  before    `before INC --json` on every -raw store: each listed alert's runbook against the store
  rollback  `chains --json --top 5` on the Change scenarios: rollback_to of each chain whose root
            is the root service's rollout, against the ReplicaSet the deployment ran before it
            (k8s_events_raw.tsv)
  rollback-all  the same for every chain of every scenario whose root is a deployment
  risk      rank-1 chains with a DEPLOYMENT root on the distractor stores, right or wrong

Stores must be harvested first (rcaeval_score.py harvests them).

Usage: alerts_remediation.py variants --cases data/itbench-cases --out WORK/first
       alerts_remediation.py agree --bin BIN --work WORK/first [--data ITBENCH_SNAPSHOT_DIR]
       alerts_remediation.py before --bin BIN --work WORK/end
       alerts_remediation.py rollback --bin BIN --cases DIR [--data ITBENCH_SNAPSHOT_DIR]
       alerts_remediation.py risk --bin BIN --cases target/prec/cand/dist-dev
"""
import argparse, collections, csv, datetime as dt, json, pathlib, re, subprocess

csv.field_size_limit(1 << 30)
DATA = "data/itbench/snapshots/sre/v0.2-B96DF826-4BB2-4B62-97AB-6D84254C53D7"
ALERTS = """SELECT ?e ?app ?name ?at ?rb WHERE { ?e a evt:Alert ; evt:on ?a ; evt:at ?at ; evt:summary ?name .
  ?a ops:name ?app . OPTIONAL { ?e evt:runbook ?rb } }"""


def ograph(bin_, case, *args):
    p = subprocess.run([str(pathlib.Path(bin_).resolve()), *args], cwd=case, capture_output=True, text=True)
    if p.returncode not in (0, 1):
        raise SystemExit(f"{case}: ograph {' '.join(args)}: {p.stderr.strip()}")
    return json.loads(p.stdout) if p.stdout.strip() else None


def scenarios(cases):
    out = {}
    for f in ("labels.json", "unscored.json"):
        p = pathlib.Path(cases) / f
        if p.exists():
            out.update({cid: lab["scenario"] for cid, lab in json.loads(p.read_text()).items()})
    return out


def ms(iso):
    s = iso.rstrip("Z")
    head, _, frac = s.partition(".")
    t = dt.datetime.strptime(head, "%Y-%m-%dT%H:%M:%S").replace(tzinfo=dt.timezone.utc).timestamp()
    return int(round(t * 1000)) + int((frac + "000")[:3] if frac else 0)


def variants(a):
    data = pathlib.Path(a.data).resolve()
    names = scenarios(a.cases)
    for kind in ("conv", "raw"):
        out = pathlib.Path(f"{a.out}-{kind}")
        subprocess.run(["python3", "scripts/eval/mirror_cases.py", "--cases", a.cases, "--out", str(out)], check=True, capture_output=True)
        for f in ("unscored.json",):
            if (pathlib.Path(a.cases) / f).exists():
                (out / f).write_text((pathlib.Path(a.cases) / f).read_text())
        if kind == "conv":
            continue
        for cid, scen in names.items():
            c = out / cid
            if (c / "alerts.json").is_symlink():
                (c / "alerts.json").unlink()
            if not (c / "alerts").exists():
                (c / "alerts").symlink_to(data / scen / "alerts")
            cfg = c / ".ograph" / "config.toml"
            cfg.write_text(cfg.read_text().replace('path = "alerts.json"', 'path = "alerts"'))
        print(f"{out}: {len(names)} cases, alerts source = the raw alerts/ directory")


def alert_rows(bin_, case):
    rows = ograph(bin_, case, "sparql", ALERTS, "--json", "--limit", "100000")["rows"]
    events = collections.defaultdict(set)
    for e, app, name, at, rb in rows:
        events[(app, name, ms(at))]
        if rb is not None:
            events[(app, name, ms(at))].add(rb)
    return events


def raw_runbooks(alert_dir):
    """(alert name, time ms) -> per distinct label set, the runbook annotations stated."""
    out = collections.defaultdict(set)
    n_records = n_with = 0
    for f in sorted(alert_dir.glob("*.json")):
        doc = json.loads(f.read_text())
        items = doc["data"]["alerts"] if isinstance(doc, dict) else doc
        for x in items:
            if x.get("state") in ("pending", "inactive"):
                continue
            n_records += 1
            ann = x.get("annotations") or {}
            rb = ann.get("runbook_url", ann.get("runbook"))
            if isinstance(rb, str):
                n_with += 1
            out[(x["labels"].get("alertname"), ms(x["activeAt"]))].add(rb if isinstance(rb, str) else None)
    return out, n_records, n_with


def agree(a):
    names = scenarios(f"{a.work}-raw")
    tot = collections.Counter()
    extra_kinds = collections.Counter()
    rb_bad, rb_events, rb_records, rb_with = [], 0, 0, 0
    for cid, scen in sorted(names.items(), key=lambda x: int(x[1].split("-")[1])):
        conv = alert_rows(a.bin, pathlib.Path(f"{a.work}-conv") / cid)
        raw = alert_rows(a.bin, pathlib.Path(f"{a.work}-raw") / cid)
        missing = set(conv) - set(raw)
        extra = set(raw) - set(conv)
        tot.update(conv=len(conv), raw=len(raw), both=len(set(conv) & set(raw)), missing=len(missing), extra=len(extra))
        for app, name, _ in extra:
            extra_kinds[(name, app)] += 1
        print(f"{scen:13} {cid}  converted {len(conv):3}  raw {len(raw):3}  both {len(set(conv) & set(raw)):3}  missing from raw {len(missing)}  raw only {len(extra)}"
              + ("".join(f"\n    MISSING {m}" for m in sorted(missing))))
        stated, n_rec, n_with = raw_runbooks(pathlib.Path(a.data) / scen / "alerts")
        rb_records += n_rec
        rb_with += n_with
        for (app, name, t), rbs in raw.items():
            expect = {r for r in stated.get((name, t), set()) if r is not None}
            rb_events += bool(rbs)
            # A raw record that names this alert and time on another workload may state another
            # runbook; the event must hold only runbooks some such record states, and one when any does.
            if not rbs <= expect or (expect and not rbs) or (not expect and rbs):
                rb_bad.append((scen, app, name, t, sorted(rbs), sorted(expect)))
    print(f"\ntotal: converted {tot['conv']}  raw {tot['raw']}  both {tot['both']}  missing from raw {tot['missing']}  raw only {tot['extra']}"
          f"  recall of converted events {tot['both'] / max(tot['conv'], 1):.3f}")
    print("raw-only events by (alert name, application), events:")
    for (name, app), n in extra_kinds.most_common():
        print(f"  {n:4}  {name} on {app}")
    print(f"\nrunbooks: {rb_records} firing raw alert records, {rb_with} with runbook_url or runbook; "
          f"{rb_events} stored ALERT events carry evt:runbook; mismatches {len(rb_bad)}")
    for b in rb_bad[:20]:
        print("  MISMATCH", b)


def before(a):
    names = scenarios(a.work)
    listed = with_rb = bad = 0
    for cid in sorted(names):
        case = pathlib.Path(a.work) / cid
        inc = json.loads((case / "incidents.json").read_text())[0]["id"]
        b = ograph(a.bin, case, "before", inc, "--json", "--window", "1d")
        stored = {}
        for e, app, name, at, rb in ograph(a.bin, case, "sparql", ALERTS, "--json", "--limit", "100000")["rows"]:
            stored.setdefault(e, set())
            if rb is not None:
                stored[e].add(rb)
        for ev in b["events"]:
            if ev["signal"] != "ALERT":
                continue
            listed += 1
            with_rb += "runbook" in ev
            want = stored.get(ev["event"], set())
            if ("runbook" in ev) != bool(want) or ("runbook" in ev and ev["runbook"] not in want):
                bad += 1
                print("  MISMATCH", names[cid], ev["event"], ev.get("runbook"), sorted(want))
    print(f"before --window 1d over {len(names)} scenarios: {listed} alerts listed, {with_rb} with runbook, mismatches {bad}")


def replica_sets(events_tsv, service):
    """The ReplicaSets the deployment scaled up from 0, in time order."""
    out = []
    for r in csv.DictReader(open(events_tsv, newline=""), delimiter="\t"):
        o = json.loads(r["Body"]).get("object", {})
        io = o.get("involvedObject", {})
        if o.get("reason") != "ScalingReplicaSet" or io.get("kind") != "Deployment" or io.get("name") != service:
            continue
        m = re.match(r"Scaled up replica set (\S+) from 0 to", o.get("message", ""))
        if m:
            out.append((o.get("firstTimestamp") or o.get("eventTime"), m.group(1).removeprefix(service + "-")))
    seen, order = set(), []
    for at, rs in sorted(out):
        if rs not in seen:
            seen.add(rs)
            order.append((at, rs))
    return order


def rollback_all(a):
    """Every ranked application of every scenario whose chain root is a deployment: rollback_to
    against the ReplicaSet the deployment ran before that version (k8s_events_raw.tsv)."""
    names = scenarios(a.cases)
    tally = collections.Counter()
    for cid, scen in sorted(names.items(), key=lambda x: int(x[1].split("-")[1])):
        case = pathlib.Path(a.cases) / cid
        inc = json.loads((case / "incidents.json").read_text())[0]["id"]
        ch = ograph(a.bin, case, "chains", inc, "--json", "--top", "50")
        deps = [json.loads(l) for l in (case / "deployments.jsonl").read_text().splitlines() if l.strip()]
        for k, r in enumerate(ch["apps"], 1):
            root = (r.get("chain") or {}).get("root") or {}
            if root.get("kind") != "DEPLOYMENT":
                continue
            app = root["app_name"]
            version = root["iri"].rsplit("/", 1)[-1].removeprefix(f"deploy-{app}-").rsplit("-", 1)[0]
            order = [rs for _, rs in replica_sets(pathlib.Path(a.data) / scen / "k8s_events_raw.tsv", app)]
            truth = order[order.index(version) - 1] if version in order and order.index(version) > 0 else None
            exported = {d["version"] for d in deps if d["service"] == app}
            rb = r.get("rollback_to") or {}
            expect = ("known", truth) if truth in exported else ("none_known", None)
            got = (rb.get("status"), rb.get("version"))
            tally["ok" if got == expect else "wrong"] += 1
            tally[got[0]] += 1
            if got != expect:
                print(f"  WRONG {scen} rank {k} {app} {version}: rollback_to {rb}, truth {truth}")
    print(f"{len(names)} scenarios: deployment-rooted chains {tally['ok'] + tally['wrong']}, known {tally['known']}, none_known {tally['none_known']}, wrong {tally['wrong']}")


def rollback(a):
    labels = json.loads((pathlib.Path(a.cases) / "labels.json").read_text())
    checked = wrong = 0
    for cid, lab in sorted(labels.items(), key=lambda x: int(x[1]["scenario"].split("-")[1])):
        if lab["fault"] != "Change":
            continue
        case = pathlib.Path(a.cases) / cid
        deps = [json.loads(l) for l in (case / "deployments.jsonl").read_text().splitlines() if l.strip()]
        faulty = [d for d in deps if d["service"] == lab["root"]]
        rs = replica_sets(pathlib.Path(a.data) / lab["scenario"] / "k8s_events_raw.tsv", lab["root"])
        if not faulty:
            print(f"{lab['scenario']:12} root {lab['root']}: no rollout of it exported (ReplicaSets {[r for _, r in rs]}); nothing to check")
            continue
        bad_version = faulty[-1]["version"]
        order = [r for _, r in rs]
        if order.index(bad_version) == 0:
            print(f"{lab['scenario']:12} root {lab['root']}: only its install was exported (ReplicaSets {order}); nothing to check")
            continue
        truth = order[order.index(bad_version) - 1]
        store_has = {d["version"] for d in deps if d["service"] == lab["root"] and d["version"] != bad_version}
        inc = json.loads((case / "incidents.json").read_text())[0]["id"]
        ch = ograph(a.bin, case, "chains", inc, "--json", "--top", "5")
        rows = []
        for k, r in enumerate(ch["apps"], 1):
            c = r.get("chain") or {}
            root = c.get("root") or {}
            if root.get("app_name") == lab["root"] and root.get("kind") == "DEPLOYMENT":
                rb = r.get("rollback_to")
                checked += 1
                expect = {"status": "known", "version": truth} if truth in store_has else {"status": "none_known", "version": None}
                ok = rb is not None and {"status": rb["status"], "version": rb.get("version")} == expect
                wrong += not ok
                rows.append(f"rank {k} rollback_to {rb} {'OK' if ok else 'WRONG'}")
        print(f"{lab['scenario']:12} root {lab['root']} faulty rollout {bad_version}, before it {truth}, store holds earlier {sorted(store_has) or 'none'}: "
              + ("; ".join(rows) if rows else "no top-5 chain has the rollout as root"))
    print(f"chains checked {checked}, wrong rollback_to {wrong}")


def risk(a):
    labels = json.loads((pathlib.Path(a.cases) / "labels.json").read_text())
    tally = collections.Counter()
    for cid, lab in sorted(labels.items()):
        case = pathlib.Path(a.cases) / cid
        inc = lab["incident"]
        ch = ograph(a.bin, case, "chains", inc, "--json", "--top", "1")
        if not ch or not ch["apps"]:
            continue
        r = ch["apps"][0]
        root = (r.get("chain") or {}).get("root") or {}
        right = r["app"] == lab["root"]
        dtype = lab.get("distractor", {}).get("type") if isinstance(lab.get("distractor"), dict) else lab.get("distractor_type")
        if root.get("kind") == "DEPLOYMENT":
            st = (r.get("rollback_to") or {}).get("status")
            tally[("deploy root", "right" if right else "wrong", st, dtype)] += 1
        tally[("rank 1", "right" if right else "wrong")] += 1
    for k, n in sorted(tally.items(), key=str):
        print(f"  {n:4}  {k}")


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    v = sub.add_parser("variants"); v.add_argument("--cases", required=True); v.add_argument("--out", required=True); v.add_argument("--data", default=DATA)
    g = sub.add_parser("agree"); g.add_argument("--bin", required=True); g.add_argument("--work", required=True); g.add_argument("--data", default=DATA)
    b = sub.add_parser("before"); b.add_argument("--bin", required=True); b.add_argument("--work", required=True)
    r = sub.add_parser("rollback"); r.add_argument("--bin", required=True); r.add_argument("--cases", required=True); r.add_argument("--data", default=DATA)
    ra = sub.add_parser("rollback-all"); ra.add_argument("--bin", required=True); ra.add_argument("--cases", required=True); ra.add_argument("--data", default=DATA)
    k = sub.add_parser("risk"); k.add_argument("--bin", required=True); k.add_argument("--cases", required=True)
    a = ap.parse_args()
    {"variants": variants, "agree": agree, "before": before, "rollback": rollback, "rollback-all": rollback_all, "risk": risk}[a.cmd](a)


main()
