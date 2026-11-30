#!/usr/bin/env python3
"""Placebo incidents (docs/evidence/placebo.txt): chains at moments when nothing broke.

For each case of each suite (DIR holds labels.json and one directory per case), harvests the case
as it is and runs chains for its own incident (the real moment). Then writes a copy under
OUT_DIR/<suite>/<case>/ with every record at or after the injection removed, and one workspace
per offset (m060, m180, ...) whose only new incident opens OFFSET seconds before the injection, on
the real incident's application, and runs chains for it. The case directory itself is only
harvested, never edited.

Usage: placebo.py --bin target/release/ograph --suite data/rcaeval-cases --suite DISTRACTORS
         [--copies data/placebo] [--jobs 6] [--out FILE] [--reps 1,2,3]
(--reps keeps only the cases whose label has one of those reps.)
"""
import argparse, collections, concurrent.futures as cf, csv, json, pathlib, re, shutil, subprocess

OFFSETS = [60, 180, 300, 420]
MIN_CONF = 0.6


def chains(binp, ws, incident):
    (ws / ".ograph" / "store.redb").unlink(missing_ok=True)
    h = subprocess.run([binp, "harvest", "--json"], cwd=ws, capture_output=True, text=True)
    if h.returncode != 0:
        raise RuntimeError(f"{ws}: harvest failed: {h.stderr.strip()[-300:]}")
    p = subprocess.run([binp, "chains", incident, "--json", "--top", "5"], cwd=ws, capture_output=True, text=True)
    if p.returncode not in (0, 1) or not p.stdout.strip():
        raise RuntimeError(f"{ws}: chains {incident} failed: {p.stderr.strip()[-300:]}")
    return json.loads(p.stdout)


def row_of(answer, lab):
    apps = answer["apps"]
    r = {"ranked": bool(apps), "confident": False, "top": None, "events_ms": [], "fresh": answer.get("fresh_confidence"), "inconclusive": answer.get("inconclusive")}
    if apps:
        top, chain = apps[0], apps[0].get("chain")
        r["top"] = top["app"]
        r["correct"] = top["app"] == lab["root"]
        if chain:
            r["conf"] = chain["confidence"]
            r["confident"] = chain["confidence"] >= MIN_CONF
            r["root_kind"] = chain["root"]["kind"]
            r["chronic"] = "chronic" in chain["root"]
            r["chain"] = " -> ".join(f"{e['app_name']}:{e['kind']}" for e in [chain["root"], *chain["links"]])
        r["events_ms"] = [e["at_ms"] for a in apps if a.get("chain") for e in [a["chain"]["root"], *a["chain"]["links"]]]
    return r


def before(cut):
    return lambda t: t < cut


def truncate(kind, src, dst, keep):
    """Copy one source file keeping only records whose time passes `keep` (Unix seconds)."""
    if kind == "metrics":
        with open(src, newline="") as f, open(dst, "w", newline="") as g:
            g.write(f.readline())
            for line in f:
                if keep(int(float(line.split(",", 1)[0]))):
                    g.write(line)
    elif kind in ("logs", "traces", "deployments", "config_changes"):
        field, scale = {"logs": ("ts", 1), "traces": ("start_ms", 1000), "deployments": ("at", 1), "config_changes": ("at", 1)}[kind]
        with open(src) as f, open(dst, "w") as g:
            for line in f:
                if line.strip() and keep(json.loads(line)[field] / scale):
                    g.write(line)
    elif kind == "alerts":
        doc = json.loads(pathlib.Path(src).read_text())
        doc["alerts"] = [a for a in doc["alerts"] if keep(a["startsAt"])]
        pathlib.Path(dst).write_text(json.dumps(doc))
    else:
        raise ValueError(f"no rule to truncate a {kind} source")


def sources(config):
    kind = None
    for line in config.splitlines():
        if m := re.match(r'kind = "(.*)"', line):
            kind = m[1]
        elif m := re.match(r'path = "(.*)"', line):
            yield kind, m[1]


def placebo_copies(case, lab, copies):
    """The truncated copy and its placebo workspaces: [(offset, workspace, incident id)]."""
    base = copies / case.parent.name / case.name
    shutil.rmtree(base, ignore_errors=True)
    (base / "data").mkdir(parents=True)
    cut = lab["inject"]
    config = (case / ".ograph" / "config.toml").read_text()
    paths, incidents = {}, None
    for kind, rel in sources(config):
        src = (case / rel).resolve()
        if kind == "incidents":
            incidents = json.loads(src.read_text())
        elif kind in ("catalog", "ownership"):
            paths[rel] = src
        else:
            dst = base / "data" / pathlib.Path(rel).name
            truncate(kind, src, dst, before(cut))
            paths[rel] = dst.resolve()
    real = next(i for i in incidents if i["id"] == lab["incident"])
    past = [i for i in incidents if i["id"] != real["id"] and i["opened"] < cut]
    out = []
    for off in OFFSETS:
        ws = base / f"m{off:03d}"
        (ws / ".ograph").mkdir(parents=True)
        inc = {k: real[k] for k in ("title", "service", "severity", "status")} | {"id": f"{real['id']}-P{off:03d}", "opened": cut - off}
        (ws / "incidents.json").write_text(json.dumps(past + [inc], indent=1))
        text = config
        for kind, rel in sources(config):
            target = ws / "incidents.json" if kind == "incidents" else paths[rel]
            text = text.replace(f'path = "{rel}"', f'path = "{target.resolve()}"', 1)
        (ws / ".ograph" / "config.toml").write_text(text)
        out.append((off, ws, inc["id"]))
    return out


def measure(binp, case, lab, copies):
    rows = [{"case": case.name, "suite": case.parent.name, "rep": lab.get("rep"), "root": lab["root"], "moment": "real"} | row_of(chains(binp, case, lab["incident"]), lab)]
    for off, ws, inc in placebo_copies(case, lab, copies):
        r = row_of(chains(binp, ws, inc), lab)
        r["leak"] = any(t >= lab["inject"] * 1000 for t in r["events_ms"])
        rows.append({"case": case.name, "suite": case.parent.name, "rep": lab.get("rep"), "root": lab["root"], "moment": f"-{off}s"} | r)
    return rows


def share(rows, key):
    return f"{sum(r[key] for r in rows)}/{len(rows)} ({sum(r[key] for r in rows) / len(rows):.3f})" if rows else "0/0"


def report(rows):
    for suite in sorted({r["suite"] for r in rows}):
        rs = [r for r in rows if r["suite"] == suite]
        real = [r for r in rs if r["moment"] == "real"]
        plac = [r for r in rs if r["moment"] != "real"]
        print(f"\n## {suite}: {len(real)} cases, {len(plac)} placebo moments\n")
        print("Checks:")
        for rep in sorted({r["rep"] for r in real}):
            sub = [r for r in real if r["rep"] == rep]
            print(f"  real rank-1 AC@1, rep {rep}: {sum(r.get('correct', False) for r in sub)}/{len(sub)}")
        print(f"  real rank-1 AC@1, all: {sum(r.get('correct', False) for r in real)}/{len(real)}")
        print(f"  placebo answers citing an event at or after the injection: {sum(r['leak'] for r in plac)}")
        print("\n| moment | n | ranked | confident (rank-1 conf >= 0.6) | rank-1 conf 1.0 | mean rank-1 conf (confident) |\n|---|---|---|---|---|---|")
        for m in ["real", *[f"-{o}s" for o in OFFSETS], "all placebo"]:
            sub = plac if m == "all placebo" else [r for r in rs if r["moment"] == m]
            conf = [r["conf"] for r in sub if r["confident"]]
            ones = sum(r.get("conf") == 1.0 for r in sub)
            print(f"| {m} | {len(sub)} | {share(sub, 'ranked')} | {share(sub, 'confident')} | {ones} | {sum(conf) / len(conf) if conf else float('nan'):.3f} |")
        by_case = collections.defaultdict(list)
        for r in plac:
            by_case[r["case"]].append(r["confident"])
        print(f"\ncases with at least one confident placebo moment: {sum(any(v) for v in by_case.values())}/{len(by_case)}")
        print(f"cases confident at all {len(OFFSETS)} placebo moments: {sum(all(v) for v in by_case.values())}/{len(by_case)}")
        conf = [r for r in plac if r["confident"]]
        print(f"\nconfident placebo moments whose rank 1 is the case's labelled root (named before it broke): {sum(r['correct'] for r in conf)}/{len(conf)}")
        print(f"confident placebo moments rooted on an event marked chronic: {sum(r['chronic'] for r in conf)}/{len(conf)}")
        print(f"real moments rooted on an event marked chronic: {sum(r.get('chronic', False) for r in real if r['confident'])}/{sum(r['confident'] for r in real)}")
        print("\nrank-1 root signal kind, confident placebo moments: " + ", ".join(f"{k} {v}" for k, v in collections.Counter(r["root_kind"] for r in conf).most_common()))
        print("rank-1 root signal kind, confident real moments:    " + ", ".join(f"{k} {v}" for k, v in collections.Counter(r["root_kind"] for r in real if r["confident"]).most_common()))
        print("rank-1 application, confident placebo moments:      " + ", ".join(f"{k} {v}" for k, v in collections.Counter(r["top"] for r in conf).most_common(12)))
        print("most frequent rank-1 chains, confident placebo moments:")
        for k, v in collections.Counter(r["chain"] for r in conf).most_common(8):
            print(f"  {v:3d}  {k}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", required=True)
    ap.add_argument("--suite", action="append", required=True)
    ap.add_argument("--copies", default="data/placebo")
    ap.add_argument("--jobs", type=int, default=6)
    ap.add_argument("--out")
    ap.add_argument("--reps", help="comma-separated reps to keep (default: every case)")
    a = ap.parse_args()
    reps = {int(r) for r in a.reps.split(",")} if a.reps else None
    binp = str(pathlib.Path(a.bin).resolve())
    copies = pathlib.Path(a.copies).resolve()
    cases = []
    for s in a.suite:
        root = pathlib.Path(s).resolve()
        cases += [(root / cid, lab) for cid, lab in sorted(json.loads((root / "labels.json").read_text()).items()) if reps is None or lab.get("rep") in reps]
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        rows = [r for rs in ex.map(lambda c: measure(binp, *c, copies), cases) for r in rs]
    if a.out:
        pathlib.Path(a.out).write_text(json.dumps(rows, indent=1))
    report(rows)


if __name__ == "__main__":
    main()
