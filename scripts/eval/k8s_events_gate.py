"""The k8s events lane's gate (docs/evidence/precision/k8s-events.txt): per opening, chain rank-1
flips between a baseline and a candidate rcaeval_score.py --out file on ITBench-Lite, split into
dev (odd scenario number) and held out (even), with the exact two-sided sign test.

Usage: k8s_events_gate.py --labels data/itbench-cases/labels.json \
           --pair first-alert BASE.json NEW.json --pair snapshot-end BASE.json NEW.json
Pass (held out, each opening): newly right >= 3 and newly wrong == 0.
"""
import argparse, json, math, pathlib

HELD = {f"Scenario-{n}" for n in (2, 4, 6, 8, 12, 14, 16, 18, 20, 22, 24, 34, 80, 102)}


def sign_p(better, worse):
    """flips.py's exact two-sided sign test (that script runs on import)."""
    n, k = better + worse, min(better, worse)
    return 1.0 if n == 0 else min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2**n)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--labels", required=True)
    ap.add_argument("--pair", nargs=3, action="append", required=True, metavar=("OPENING", "BASE", "NEW"))
    a = ap.parse_args()
    labels = json.loads(pathlib.Path(a.labels).read_text())
    ok = True
    for opening, base_f, new_f in a.pair:
        base, new = (json.loads(pathlib.Path(f).read_text())["results"] for f in (base_f, new_f))
        top = lambda r, c: (r.get(c, {}).get("chain") or [None])[0]
        for part in ("dev", "held out"):
            cases = sorted(c for c, l in labels.items() if (l["scenario"] in HELD) == (part == "held out"))
            right = lambda r, c: top(r, c) == labels[c]["root"]
            better = [c for c in cases if right(new, c) and not right(base, c)]
            worse = [c for c in cases if right(base, c) and not right(new, c)]
            moved = sum(top(base, c) != top(new, c) for c in cases)
            top5 = sum((base.get(c, {}).get("chain") or [])[:5] != (new.get(c, {}).get("chain") or [])[:5] for c in cases)
            nb, nn = sum(right(base, c) for c in cases), sum(right(new, c) for c in cases)
            print(f"{opening:12} {part:8} n {len(cases):2}  base {nb}  new {nn}  newly right {len(better)}  newly wrong {len(worse)}  sign p {sign_p(len(better), len(worse)):.4f}  rank 1 moved {moved}  top 5 differ {top5}")
            for tag, cs in (("+", better), ("-", worse)):
                for c in cs:
                    print(f"    {tag} {labels[c]['scenario']:13} {labels[c]['root']:16} base {top(base, c)}  new {top(new, c)}")
            if part == "held out":
                ok &= len(better) >= 3 and not worse
    print("PASS" if ok else "FAIL")


main()
