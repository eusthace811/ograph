#!/usr/bin/env python3
"""Part 2 of the config-abstain lane (docs/evidence/precision/config-abstain.txt): a threshold on
fresh_confidence below which `chains` says `inconclusive`.

choose: reads placebo.py --out files (real moments are fault moments, the others no-fault),
keeps the reps given (all rows without --reps), and picks the threshold with the highest balanced accuracy, (no-fault
flagged + fault not flagged) / 2, among the midpoints of consecutive distinct fresh values
rounded to 4 decimals; a tie goes to the smallest.

held: scores the threshold once. Fault moments: the real rows of the placebo files and
`chains INC --json --top 5` on each case of each --fault TAG=DIR (labels.json; harvested when it
has no store). No-fault: the placebo rows and each case of noop.json in each --noop TAG=DIR.
Flag = the binary's `inconclusive`, checked against fresh < threshold on every moment. Pass:
flagged on at least half of the no-fault moments and on at most 5% of the fault cases whose
rank 1 is the labelled root.

Usage: abstain_gate.py choose --placebo FILE [--placebo FILE] [--reps 1]
       abstain_gate.py held --bin BIN --threshold T --placebo FILE [--reps 2,3]
         --fault orca-bank=DIR ... --noop sregym=DIR [--jobs 4] [--out FILE]
"""
import argparse, concurrent.futures as cf, json, pathlib, subprocess


def placebo_rows(files, reps):
    rows = []
    for f in files:
        for r in json.loads(pathlib.Path(f).read_text()):
            if reps and r.get("rep") not in reps:
                continue
            fault = r["moment"] == "real"
            rows.append({"tag": r["suite"], "fault": fault, "case": r["case"] + ("" if fault else r["moment"]), "fresh": r["fresh"],
                         "right": bool(r.get("correct")) if fault else None, "inconclusive": r.get("inconclusive")})
    return rows


def balanced(rows, t):
    nf = [r for r in rows if not r["fault"]]
    f = [r for r in rows if r["fault"]]
    return (sum(r["fresh"] < t for r in nf) / len(nf) + sum(r["fresh"] >= t for r in f) / len(f)) / 2


def choose(a):
    rows = placebo_rows(a.placebo, {int(x) for x in a.reps.split(",")} if a.reps else None)
    values = sorted({r["fresh"] for r in rows})
    cands = sorted({round((x + y) / 2, 4) for x, y in zip(values, values[1:])})
    best = max(cands, key=lambda t: (balanced(rows, t), -t))
    nf = [r for r in rows if not r["fault"]]
    f = [r for r in rows if r["fault"]]
    right = [r for r in f if r["right"]]
    print(f"dev: {len(f)} fault moments ({len(right)} with rank 1 right), {len(nf)} no-fault moments, {len(cands)} candidate thresholds")
    i = cands.index(best)
    for t in cands[max(0, i - 3):i + 4]:
        print(f"  threshold {t:.4f}: balanced accuracy {balanced(rows, t):.4f}")
    print(f"chosen threshold {best:.4f}: balanced accuracy {balanced(rows, best):.4f}; flagged no-fault {sum(r['fresh'] < best for r in nf)}/{len(nf)}, "
          f"fault {sum(r['fresh'] < best for r in f)}/{len(f)}, fault with rank 1 right {sum(r['fresh'] < best for r in right)}/{len(right)}")
    for tag in sorted({r["tag"] for r in rows}):
        rs = [r for r in rows if r["tag"] == tag]
        print(f"  {tag}: no-fault flagged {sum(r['fresh'] < best for r in rs if not r['fault'])}/{sum(not r['fault'] for r in rs)}, "
              f"right fault flagged {sum(r['fresh'] < best for r in rs if r['fault'] and r['right'])}/{sum(bool(r['fault'] and r['right']) for r in rs)}")


def answer(binp, d, inc, root):
    if not (d / ".ograph" / "store.redb").exists():
        subprocess.run([binp, "harvest", "--json"], cwd=d, capture_output=True, check=True)
    p = subprocess.run([binp, "chains", inc, "--json", "--top", "5"], cwd=d, capture_output=True, text=True)
    if p.returncode not in (0, 1) or not p.stdout.strip():
        raise RuntimeError(f"{d}: chains {inc} failed: {p.stderr.strip()[-300:]}")
    j = json.loads(p.stdout)
    return {"fresh": j["fresh_confidence"], "inconclusive": j.get("inconclusive"), "right": bool(j["apps"]) and root is not None and j["apps"][0]["app"] == root}


def held(a):
    t = a.threshold
    rows = placebo_rows(a.placebo, {int(x) for x in a.reps.split(",")} if a.reps else None)
    jobs = []
    for spec, fault, file in [(s, True, "labels.json") for s in a.fault] + [(s, False, "noop.json") for s in a.noop]:
        tag, path = spec.split("=", 1)
        root = pathlib.Path(path)
        for cid, lab in sorted(json.loads((root / file).read_text()).items()):
            jobs.append((tag, fault, root / cid, lab["incident"], lab.get("root")))
    binp = str(pathlib.Path(a.bin).resolve())
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for (tag, fault, d, inc, root), r in zip(jobs, ex.map(lambda j: answer(binp, j[2], j[3], j[4]), jobs)):
            rows.append({"tag": tag, "fault": fault, "case": d.name, "fresh": r["fresh"], "right": r["right"] if fault else None, "inconclusive": r["inconclusive"]})
    bad = [r for r in rows if r["inconclusive"] != (r["fresh"] < t)]
    print(f"held, threshold {t:.4f}: {sum(r['fault'] for r in rows)} fault moments, {sum(not r['fault'] for r in rows)} no-fault moments")
    print(f"binary's inconclusive differs from fresh < threshold on {len(bad)} moments" + (f", first {bad[0]}" if bad else ""))
    print("\n| part | no-fault flagged | fault flagged | fault with rank 1 right flagged |\n|---|---|---|---|")
    for tag in sorted({r["tag"] for r in rows}):
        rs = [r for r in rows if r["tag"] == tag]
        nf, f = [r for r in rs if not r["fault"]], [r for r in rs if r["fault"]]
        right = [r for r in f if r["right"]]
        cell = lambda xs: f"{sum(r['inconclusive'] for r in xs)}/{len(xs)}" if xs else "-"
        print(f"| {tag} | {cell(nf)} | {cell(f)} | {cell(right)} |")
    nf = [r for r in rows if not r["fault"]]
    right = [r for r in rows if r["fault"] and r["right"]]
    r1, r2 = sum(r["inconclusive"] for r in nf) / len(nf), sum(r["inconclusive"] for r in right) / len(right)
    print(f"\nRule 1: no-fault flagged {sum(r['inconclusive'] for r in nf)}/{len(nf)} = {r1:.3f} (need >= 0.5): {'PASS' if r1 >= 0.5 else 'FAIL'}")
    print(f"Rule 2: right fault flagged {sum(r['inconclusive'] for r in right)}/{len(right)} = {r2:.3f} (need <= 0.05): {'PASS' if r2 <= 0.05 else 'FAIL'}")
    print(f"balanced accuracy (all fault moments): {balanced(rows, t):.4f}")
    print("GATE " + ("PASS" if r1 >= 0.5 and r2 <= 0.05 and not bad else "FAIL"))
    if a.out:
        pathlib.Path(a.out).write_text(json.dumps(rows, indent=1))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("choose")
    c.add_argument("--placebo", action="append", required=True); c.add_argument("--reps")
    h = sub.add_parser("held")
    h.add_argument("--bin", required=True); h.add_argument("--threshold", type=float, required=True)
    h.add_argument("--placebo", action="append", default=[]); h.add_argument("--reps")
    h.add_argument("--fault", action="append", default=[]); h.add_argument("--noop", action="append", default=[])
    h.add_argument("--jobs", type=int, default=4); h.add_argument("--out")
    a = ap.parse_args()
    choose(a) if a.cmd == "choose" else held(a)


main()
