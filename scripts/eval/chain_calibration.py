#!/usr/bin/env python3
"""Chain confidence calibration and rank-1 margin (docs/evidence/chain-calibration.txt).

Harvests each case afresh, runs `ograph chains INC --json --top 5`, and scores rank 1 against the
case's labelled root. A suite is DIR or DIR@REPS: DIR holds labels.json and one directory per
case; REPS (such as 1 or 2,3) keeps only cases whose label has that rep.

Usage: chain_calibration.py --bin target/release/ograph \\
         --dev data/rcaeval-cases@1 --dev DEV_DISTRACTORS \\
         --held data/rcaeval-cases@2,3 --held HELD_DISTRACTORS [--jobs 6] [--out FILE]
"""
import argparse, concurrent.futures as cf, json, pathlib, subprocess

BINS = [(0, .6), (.6, .7), (.7, .8), (.8, .9), (.9, .95), (.95, 1.0000001)]
TAUS = [0, .01, .02, .05, .10, .15, .20, .30]


def cases_of(spec):
    path, _, reps = spec.partition("@")
    root = pathlib.Path(path)
    labels = json.loads((root / "labels.json").read_text())
    keep = {int(r) for r in reps.split(",")} if reps else None
    return [(root / cid, lab) for cid, lab in sorted(labels.items()) if keep is None or lab.get("rep") in keep]


def measure(binp, case):
    d, lab = case
    (d / ".ograph" / "store.redb").unlink(missing_ok=True)
    h = subprocess.run([binp, "harvest", "--json"], cwd=d, capture_output=True, text=True)
    if h.returncode != 0:
        raise RuntimeError(f"{d}: harvest failed: {h.stderr.strip()[-300:]}")
    p = subprocess.run([binp, "chains", lab["incident"], "--json", "--top", "5"], cwd=d, capture_output=True, text=True)
    apps = json.loads(p.stdout)["apps"] if p.returncode in (0, 1) and p.stdout.strip() else []
    row = {"case": d.name, "suite": d.parent.name, "root": lab["root"], "top": apps[0]["app"] if apps else None}
    row["correct"] = row["top"] == lab["root"]
    if apps:
        row["conf"] = (apps[0].get("chain") or {}).get("confidence", apps[0]["score"])
        row["margin"] = apps[0]["score"] - (apps[1]["score"] if len(apps) > 1 else 0.0)
    return row


def ac1(rows):
    return sum(r["correct"] for r in rows) / len(rows) if rows else float("nan")


def report(dev, held):
    print(f"dev {len(dev)} cases, AC@1 {ac1(dev):.3f}; held {len(held)} cases, AC@1 {ac1(held):.3f}")
    print("\nC. reliability of rank-1 confidence\n\n| split | bin | n | mean conf | hit rate |\n|---|---|---|---|---|")
    for name, rows in (("dev", dev), ("held", held)):
        for lo, hi in BINS:
            b = [r for r in rows if "conf" in r and lo <= r["conf"] < hi]
            if b:
                print(f"| {name} | [{lo:.2f}, {min(hi, 1):.2f}{']' if hi > 1 else ')'} | {len(b)} | {sum(r['conf'] for r in b) / len(b):.3f} | {ac1(b):.3f} |")
    scored = [r for r in held if "conf" in r]
    base = ac1(dev)
    brier = sum((r["conf"] - r["correct"]) ** 2 for r in scored) / len(scored) if scored else float("nan")
    const = sum((base - r["correct"]) ** 2 for r in scored) / len(scored) if scored else float("nan")
    print(f"\nheld Brier: confidence {brier:.4f}, constant {base:.3f} (dev AC@1) {const:.4f}; {len(held) - len(scored)} held cases ranked nothing")
    print("\nM. rank-1 margin\n\n| split | tau | at or above: n | AC@1 | below: n | AC@1 |\n|---|---|---|---|---|---|")
    for name, rows in (("dev", dev), ("held", held)):
        for t in TAUS:
            above = [r for r in rows if r.get("margin", -1) >= t]
            below = [r for r in rows if r.get("margin", -1) < t]
            print(f"| {name} | {t:.2f} | {len(above)} | {ac1(above):.3f} | {len(below)} | {ac1(below):.3f} |")
    tau = next((t for t in TAUS if len(a := [r for r in dev if r.get("margin", -1) >= t]) >= 10 and ac1(a) >= 0.98), None)
    if tau is None:
        print("\nno tau on the grid reaches AC@1 0.98 on dev with at least 10 cases")
        return
    above = [r for r in held if r.get("margin", -1) >= tau]
    below = [r for r in held if r.get("margin", -1) < tau]
    cov = len(above) / len(held) if held else 0.0
    seps = ac1(above) >= 0.97 and (not below or ac1(below) <= ac1(above) - 0.15) and cov >= 0.5
    print(f"\ntau {tau:.2f} from dev; held: coverage {cov:.3f}, AC@1 at or above {ac1(above):.3f} ({len(above)}), below {ac1(below):.3f} ({len(below)}): {'SEPARATES' if seps else 'does not separate'}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", required=True)
    ap.add_argument("--dev", action="append", required=True)
    ap.add_argument("--held", action="append", required=True)
    ap.add_argument("--jobs", type=int, default=6)
    ap.add_argument("--out")
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    split = {"dev": [c for s in a.dev for c in cases_of(s)], "held": [c for s in a.held for c in cases_of(s)]}
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        rows = {k: list(ex.map(lambda c: measure(binp, c), v)) for k, v in split.items()}
    if a.out:
        pathlib.Path(a.out).write_text(json.dumps(rows, indent=1))
    report(rows["dev"], rows["held"])


if __name__ == "__main__":
    main()
