#!/usr/bin/env python3
"""Export RCAEval cases (RE1, RE2 and RE3 of OB, SS and TT) into ograph workspaces with opaque ids.

The case folder name holds the answer (root-cause service and fault), so ograph never sees it:
each case becomes `OUT/c-<hash>/` holding the telemetry in ograph's input formats and a
`.ograph/config.toml`, while the labels go to `OUT/labels.json`, which only the scorer reads.

The incident is opened on the suite's user-facing entry service `--detect-lag` seconds after
the injection, as an alert-driven incident would be. Nothing else about the fault is exported.

The catalog is the suite's fixture under scripts/eval/fixtures/, installed once as its own git
repository with one commit under data/fixtures/ (as data/fixtures/online-boutique always was),
so no dependency carries a date later than the incidents.

Usage: rcaeval_export.py --data data/rcaeval/RE2-TT --out data/rcaeval-tt [--detect-lag 300]
Needs pyarrow on PYTHONPATH.
"""
import argparse, csv, hashlib, json, pathlib, shutil, subprocess
import pyarrow.parquet as pq

REPO = pathlib.Path(__file__).resolve().parents[2]
OB_OWNERSHIP = [
    {"app": "frontend", "alias": "frontendservice"},
    {"app": "frontend", "process": "storefront"},
    {"app": "checkoutservice", "process": "checkout"},
    {"app": "paymentservice", "process": "payments"},
    {"app": "emailservice", "process": "order notifications"},
    {"app": "shippingservice", "process": "fulfilment"},
    {"app": "paymentservice", "vendor": "CardRail"},
    {"app": "emailservice", "vendor": "MailRelay"},
    {"app": "currencyservice", "vendor": "FX Feed"},
]
# Case-name prefix -> (fixture, entry service the incident opens on, ownership rows).
SUITES = {
    "re2ob": ("online-boutique", "frontend", OB_OWNERSHIP),
    "re3ob": ("online-boutique", "frontend", OB_OWNERSHIP),
    "re2tt": ("train-ticket", "ts-ui-dashboard", []),
    "re2ss": ("sock-shop", "front-end", []),
    "re1ob": ("online-boutique", "frontend", OB_OWNERSHIP),
    "re1ss": ("sock-shop", "front-end", []),
    "re1tt": ("train-ticket", "ts-ui-dashboard", []),
    "re3ss": ("sock-shop", "front-end", []),
    "re3tt": ("train-ticket", "ts-ui-dashboard", []),
}

def install_fixture(name):
    dest = REPO / "data" / "fixtures" / name
    src = REPO / "scripts" / "eval" / "fixtures" / name / "catalog-info.yaml"
    git = ["git", "-C", str(dest), "-c", "user.name=f", "-c", "user.email=f@x"]
    installed = dest / "catalog-info.yaml"
    if installed.exists() and installed.read_bytes() == src.read_bytes() and (dest / ".git").exists() \
            and subprocess.run(git + ["rev-parse", "-q", "--verify", "HEAD"], capture_output=True).returncode == 0:
        return dest
    dest.mkdir(parents=True, exist_ok=True)
    shutil.copy(src, dest)
    subprocess.run(["git", "init", "-q", str(dest)], check=True)
    subprocess.run(git + ["add", "catalog-info.yaml"], check=True)
    subprocess.run(git + ["commit", "-q", "--allow-empty", "-m", "catalog"], check=True)
    return dest

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--data", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--detect-lag", type=int, default=300)
    ap.add_argument("--no-traces", action="store_true")
    a = ap.parse_args()
    data = pathlib.Path(a.data)
    prefix = data.name.lower().replace("-", "")
    fixture, entry, ownership = SUITES[prefix]
    catalog = install_fixture(fixture)
    out = pathlib.Path(a.out); out.mkdir(parents=True, exist_ok=True)
    labels = {}
    for case in sorted(data.glob(f"{prefix}_*")):
        _, svc, fault, rep = case.name.split("_")
        cid = "c-" + hashlib.sha256(case.name.encode()).hexdigest()[:10]
        inject = int((case / "inject_time.txt").read_text().strip())
        labels[cid] = {"suite": data.name, "root": svc, "fault": fault, "rep": int(rep), "inject": inject}
        d = out / cid; (d / ".ograph").mkdir(parents=True, exist_ok=True)
        m = pq.read_table(case / "metrics.parquet")
        cols = m.column_names
        with open(d / "metrics.csv", "w", newline="") as f:
            w = csv.writer(f); w.writerow(cols)
            for row in zip(*[m.column(c).to_pylist() for c in cols]):
                w.writerow(["" if v is None else v for v in row])
        sources = [("catalog", str(catalog))]
        if ownership:
            with open(d / "ownership.jsonl", "w") as f:
                for r in ownership: f.write(json.dumps(r) + "\n")
            sources.append(("ownership", "ownership.jsonl"))
        sources.append(("incidents", "incidents.json"))
        if (case / "logs.parquet").exists():
            lg = pq.read_table(case / "logs.parquet")
            with open(d / "logs.jsonl", "w") as f:
                for ts, svcn, msg in zip(lg.column("timestamp").to_pylist(), lg.column("container_name").to_pylist(), lg.column("message").to_pylist()):
                    f.write(json.dumps({"ts": ts, "service": svcn, "message": msg}) + "\n")
            sources.append(("logs", "logs.jsonl"))
        sources.append(("metrics", "metrics.csv"))
        tp = case / "traces.parquet"
        if tp.exists() and not a.no_traces:
            t = pq.read_table(tp, columns=["traceID", "spanID", "parentSpanID", "serviceName", "startTimeMillis", "duration", "statusCode"])
            with open(d / "traces.jsonl", "w") as f:
                for tr, sp, pa, sv, st, du, sc in zip(*[t.column(c).to_pylist() for c in t.column_names]):
                    f.write(json.dumps({"trace_id": tr, "span_id": sp, "parent_span_id": pa, "service": sv, "start_ms": st, "duration_us": du, "status": sc}) + "\n")
            sources.append(("traces", "traces.jsonl"))
        inc = {"id": f"INC-{cid[2:8].upper()}", "title": "Storefront degraded", "service": entry,
               "opened": inject + a.detect_lag, "severity": "SEV2", "status": "open"}
        (d / "incidents.json").write_text(json.dumps([inc]))
        cfg = "".join(f'[[source]]\nkind = "{k}"\npath = "{p}"\n\n' for k, p in sources)
        (d / ".ograph" / "config.toml").write_text(cfg + "[correlation]\nwindow_s = 1800\n")
        labels[cid]["incident"] = inc["id"]; labels[cid]["traces"] = any(k == "traces" for k, _ in sources)
        print(cid, len(sources), "sources")
    (out / "labels.json").write_text(json.dumps(labels, indent=1))

if __name__ == "__main__":
    main()
