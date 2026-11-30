#!/usr/bin/env python3
"""Part B of the ties lane (docs/evidence/precision/ties.txt): does fresh_confidence separate
moments with a fault from moments without one better than rank 1's confidence?

Fault moments: `chains INC --json --top 5` on each case (harvested first if it has no store) of each --fault DIR (labels.json).
No-fault moments: the placebo rows of each --placebo FILE (placebo.py --out; moments other than
"real") and each case of noop.json in each --noop DIR. Each DIR or FILE is TAG=PATH; a tag that
starts with "fresh:" is in the fresh part.

Usage: ties_auroc.py --bin target/release/ograph --fault fresh:orca=target/ties/orca-bank-dev ...
         --placebo old:p-re2ob=FILE --noop fresh:sregym=target/ties/sregym [--jobs 4]
"""
import argparse, concurrent.futures as cf, json, pathlib, random, subprocess


def answer(binp, d, inc):
    if not (d / ".ograph" / "store.redb").exists():
        subprocess.run([binp, "harvest", "--json"], cwd=d, capture_output=True, check=True)
    p = subprocess.run([binp, "chains", inc, "--json", "--top", "5"], cwd=d, capture_output=True, text=True)
    if p.returncode not in (0, 1) or not p.stdout.strip():
        raise RuntimeError(f"{d}: chains {inc} failed: {p.stderr.strip()[-300:]}")
    j = json.loads(p.stdout)
    chain = j["apps"][0].get("chain") if j["apps"] else None
    return {"conf": chain["confidence"] if chain else 0.0, "fresh": j["fresh_confidence"]}


def auroc(pos, neg):
    """P(score of a fault moment > score of a no-fault one), ties one half."""
    neg = sorted(neg)
    import bisect
    s = 0.0
    for x in pos:
        lo, hi = bisect.bisect_left(neg, x), bisect.bisect_right(neg, x)
        s += lo + 0.5 * (hi - lo)
    return s / (len(pos) * len(neg))


def report(rows, title, boot):
    pos = [r for r in rows if r["fault"]]
    neg = [r for r in rows if not r["fault"]]
    a = {k: auroc([r[k] for r in pos], [r[k] for r in neg]) for k in ("conf", "fresh")}
    print(f"\n{title}: {len(pos)} fault moments, {len(neg)} no-fault moments")
    print(f"  AUROC conf {a['conf']:.4f}  fresh {a['fresh']:.4f}  difference {a['fresh'] - a['conf']:+.4f}")
    for k in ("conf", "fresh"):
        print(f"  {k}: fault mean {sum(r[k] for r in pos) / len(pos):.3f}, no-fault mean {sum(r[k] for r in neg) / len(neg):.3f}; "
              f"no-fault at 0: {sum(r[k] == 0 for r in neg)}, fault at 0: {sum(r[k] == 0 for r in pos)}")
    if boot:
        rng = random.Random(1)
        d = []
        for _ in range(2000):
            p = [rng.choice(pos) for _ in pos]
            n = [rng.choice(neg) for _ in neg]
            d.append(auroc([r["fresh"] for r in p], [r["fresh"] for r in n]) - auroc([r["conf"] for r in p], [r["conf"] for r in n]))
        d.sort()
        print(f"  paired bootstrap of the difference (2000, seed 1): 2.5th {d[49]:+.4f}, 97.5th {d[1949]:+.4f}")
    return a


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", required=True)
    ap.add_argument("--fault", action="append", default=[]); ap.add_argument("--placebo", action="append", default=[])
    ap.add_argument("--noop", action="append", default=[])
    ap.add_argument("--jobs", type=int, default=4); ap.add_argument("--out")
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    jobs = []
    for spec, fault, file in [(s, True, "labels.json") for s in a.fault] + [(s, False, "noop.json") for s in a.noop]:
        tag, path = spec.split("=", 1)
        root = pathlib.Path(path)
        for cid, lab in sorted(json.loads((root / file).read_text()).items()):
            jobs.append((tag, fault, root / cid, lab["incident"]))
    rows = []
    with cf.ThreadPoolExecutor(a.jobs) as ex:
        for (tag, fault, d, inc), r in zip(jobs, ex.map(lambda j: answer(binp, j[2], j[3]), jobs)):
            rows.append({"tag": tag, "fault": fault, "case": d.name} | r)
    for spec in a.placebo:
        tag, path = spec.split("=", 1)
        for r in json.loads(pathlib.Path(path).read_text()):
            if r["moment"] != "real":
                rows.append({"tag": tag, "fault": False, "case": f"{r['case']}{r['moment']}", "conf": r.get("conf", 0.0) if r["ranked"] else 0.0, "fresh": r["fresh"]})
    for tag in sorted({r["tag"] for r in rows}):
        rs = [r for r in rows if r["tag"] == tag]
        k = "fault" if rs[0]["fault"] else "no-fault"
        print(f"{tag} ({k}, {len(rs)}): conf mean {sum(r['conf'] for r in rs) / len(rs):.3f}, fresh mean {sum(r['fresh'] for r in rs) / len(rs):.3f}, fresh < conf in {sum(r['fresh'] < r['conf'] for r in rs)}")
    report(rows, "Pooled", True)
    report([r for r in rows if r["tag"].startswith("fresh:")], "Fresh part", True)
    if a.out:
        pathlib.Path(a.out).write_text(json.dumps(rows, indent=1))


main()
