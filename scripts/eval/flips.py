"""Per-case flips of chain rank 1 between two rcaeval_score.py --out files, with the exact
two-sided sign test on (newly right, newly wrong).

Usage: flips.py --cases data/rcaeval-tt --base BASE.json --new NEW.json [--reps 2,3]
"""
import argparse, json, math, pathlib


def sign_p(better, worse):
    n = better + worse
    if n == 0:
        return 1.0
    k = min(better, worse)
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2**n)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cases", required=True); ap.add_argument("--base", required=True); ap.add_argument("--new", required=True)
    ap.add_argument("--reps", default=None)
    a = ap.parse_args()
    labels = json.loads((pathlib.Path(a.cases) / "labels.json").read_text())
    reps = {int(r) for r in a.reps.split(",")} if a.reps else None
    base, new = (json.loads(pathlib.Path(f).read_text())["results"] for f in (a.base, a.new))
    # A case missing from a run counts as wrong there, so a case that errored shows as a flip.
    chain = lambda r, cid: r.get(cid, {}).get("chain") or []
    right = lambda r, cid: chain(r, cid)[:1] == [labels[cid]["root"]]
    cases = sorted(c for c in labels if (c in base or c in new) and (reps is None or labels[c]["rep"] in reps))
    if not cases:
        raise SystemExit("no case of --cases is in either run" + (f" with rep in {sorted(reps)}" if reps else ""))
    better = [c for c in cases if right(new, c) and not right(base, c)]
    worse = [c for c in cases if right(base, c) and not right(new, c)]
    for tag, cs in (("newly right", better), ("newly wrong", worse)):
        for c in cs:
            print(f"  {tag}: {c} {labels[c]['root']} {labels[c]['fault']} rep {labels[c]['rep']} (base rank 1 {chain(base, c)[:1]}, new {chain(new, c)[:1]})")
    nb, nn = sum(right(base, c) for c in cases), sum(right(new, c) for c in cases)
    print(f"n {len(cases)}  base {nb}/{len(cases)} = {nb/len(cases):.3f}  new {nn}/{len(cases)} = {nn/len(cases):.3f}  newly right {len(better)}  newly wrong {len(worse)}  sign p {sign_p(len(better), len(worse)):.4f}")


main()
