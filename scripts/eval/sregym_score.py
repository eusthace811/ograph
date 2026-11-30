#!/usr/bin/env python3
"""Score ograph on the SREGym cases sregym_export.py wrote.

Fault cases (labels.json): rank 1 of `chains INC --json --top 5` for --rank chain and
propagation against the label's root, the label's position in the top 5, and rank 1's chain
confidence. No-fault cases (noop.json): whether rank 1 still claims a cause, and with what chain
confidence (ograph's own min_confidence is 0.6). The uniform guess is 1 / catalog size.

Usage: sregym_score.py --bin target/base/ograph --cases data/sregym-cases [--jobs 4] [--window 10m] [--out FILE]
"""
import argparse, concurrent.futures as cf, json, pathlib, re, subprocess

MIN_CONF = 0.6
MODES = ("chain", "propagation")


def one(binp, d, lab, window):
    (d / ".ograph" / "store.redb").unlink(missing_ok=True)
    h = subprocess.run([binp, "harvest", "--json"], cwd=d, capture_output=True, text=True)
    if h.returncode != 0:
        return {"error": h.stderr.strip()[-300:]}
    res = {"harvest": h.stdout.strip()}
    for m in MODES:
        p = subprocess.run([binp, "chains", lab["incident"], "--json", "--top", "5", "--rank", m] + (["--window", window] if window else []), cwd=d, capture_output=True, text=True)
        apps = json.loads(p.stdout)["apps"] if p.returncode in (0, 1) and p.stdout.strip() else []
        top = apps[0] if apps else None
        chain = (top or {}).get("chain") or {}
        res[m] = {"apps": [a["app"] for a in apps], "top": top["app"] if top else None, "conf": chain.get("confidence"),
                  "chain": " -> ".join(f"{e['app_name']}:{e['kind']}" for e in [chain["root"], *chain["links"]]) if chain else None}
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--cases", required=True)
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out")
    ap.add_argument("--window", help="passed to `ograph chains --window`, e.g. 10m")
    a = ap.parse_args()
    binp, root = str(pathlib.Path(a.bin).resolve()), pathlib.Path(a.cases)
    labels = json.loads((root / "labels.json").read_text())
    noop = json.loads((root / "noop.json").read_text())
    every = {**labels, **noop}
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        results = dict(zip(sorted(every), ex.map(lambda c: one(binp, root / c, every[c], a.window), sorted(every))))
    errors = [c for c, r in results.items() if "error" in r]
    print(f"{len(every)} cases ({len(labels)} with a fault, {len(noop)} without); {len(errors)} errors {errors}")
    for c in sorted(every):
        graphs = json.loads(results[c].get("harvest") or "[]")
        print(f"  {c} harvest: {sum(g['accepted'] for g in graphs)} facts accepted, "
              f"{sum(len(g['quarantined']) for g in graphs)} quarantined, degraded {[d for g in graphs for d in g['degraded']]}")
    n_services = len(re.findall(r"^  name: ", (pathlib.Path(__file__).resolve().parent / "fixtures" / "hotel-reservation" / "catalog-info.yaml").read_text(), re.M))
    print(f"\nFault cases. Uniform guess over the {n_services} catalog components: AC@1 {1 / n_services:.2f}, AC@3 {min(3 / n_services, 1):.2f}.")
    print("| case | problem | label | chain rank 1 (conf) | pos | propagation rank 1 (conf) | pos |\n|---|---|---|---|---|---|---|")
    hits = {m: [] for m in MODES}
    for c in sorted(labels):
        lab, r = labels[c], results[c]
        cells = []
        for m in MODES:
            x = r.get(m, {"apps": [], "top": None, "conf": None})
            pos = x["apps"].index(lab["root"]) + 1 if lab["root"] in x["apps"] else None
            hits[m].append(pos)
            conf = f"{x['conf']:.2f}" if x["conf"] is not None else "-"
            cells += [f"{x['top'] or '(none)'} ({conf})", str(pos or "-")]
        print(f"| {c} | {lab['problem']} | {lab['root']} | " + " | ".join(cells) + " |")
    for m in MODES:
        p = hits[m]; n = max(len(p), 1)
        print(f"{m}: AC@1 {sum(1 for x in p if x == 1) / n:.2f}, AC@3 {sum(1 for x in p if x and x <= 3) / n:.2f}, "
              f"Avg@5 {sum(sum(1 for k in range(1, 6) if x and x <= k) / 5 for x in p) / n:.2f} ({len(p)} cases)")
    print("\nNo-fault cases: does rank 1 still claim a cause?")
    print("| case | rank | rank 1 | confidence | >= 0.6 | chain |\n|---|---|---|---|---|---|")
    for c in sorted(noop):
        for m in MODES:
            x = results[c].get(m, {"top": None, "conf": None, "chain": None})
            conf = f"{x['conf']:.2f}" if x["conf"] is not None else "-"
            claims = "yes" if x["conf"] is not None and x["conf"] >= MIN_CONF else "no"
            print(f"| {c} | {m} | {x['top'] or '(none)'} | {conf} | {claims} | {x['chain'] or '-'} |")
    if a.out:
        pathlib.Path(a.out).write_text(json.dumps({"results": results, "labels": labels, "noop": noop}, indent=1))


if __name__ == "__main__":
    main()
