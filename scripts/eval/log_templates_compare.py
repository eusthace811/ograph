#!/usr/bin/env python3
"""Compares two runs of the log-templates gate (docs/evidence/log-templates.txt): RCAEval chain
rank 1 per case, distractor and RCAEval rank 1 from chain_calibration, similar top-1, and the
demo's chains (apps and scores, not ids).

Usage: log_templates_compare.py BASE_DIR NEW_DIR
Each DIR holds rcaeval.json, calib.json, similar.log and demo/chains-INC-*.json from one run.
"""
import json, math, pathlib, re, sys


def sign_p(better, worse):
    n, k = better + worse, min(better, worse)
    if n == 0:
        return 1.0
    return min(1.0, 2 * sum(math.comb(n, i) for i in range(k + 1)) / 2 ** n)


def rcaeval(d):
    data = json.loads((d / "rcaeval.json").read_text())
    labels = data["labels"]
    return {c: (r["chain"][0] if r.get("chain") else None) == labels[c]["root"] for c, r in data["results"].items()}, labels


def calib(d):
    data = json.loads((d / "calib.json").read_text())
    return {(split, r["suite"], r["case"]): r["correct"] for split in ("dev", "held") for r in data[split]}


def similar(d):
    text = (d / "similar.log").read_text()
    return re.search(r"top-1 similar past incident shares the root cause: (\d+/\d+)", text).group(1), re.search(r"held out \(reps 2-3\): top-1 (\d+/\d+)", text).group(1)


def demo(d):
    out = {}
    for f in sorted((d / "demo").glob("chains-INC-*.json")):
        a = json.loads(f.read_text())
        out[f.stem[len("chains-"):]] = [(x["app"], round(x["score"], 6)) for x in a["apps"]]
    return out


def main():
    base, new = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
    (b, labels), (n, _) = rcaeval(base), rcaeval(new)
    for name, keep in [("overall", lambda c: True), ("held-out", lambda c: labels[c]["rep"] in (2, 3))]:
        cs = [c for c in b if keep(c)]
        print(f"RCAEval chain AC@1 {name}: {sum(b[c] for c in cs)}/{len(cs)} -> {sum(n[c] for c in cs)}/{len(cs)}")
    better = [c for c in b if n[c] and not b[c]]
    worse = [c for c in b if b[c] and not n[c]]
    print(f"RCAEval flips: better {better}, worse {worse}, sign p {sign_p(len(better), len(worse)):.3f}")
    cb, cn = calib(base), calib(new)
    for split in ("dev", "held"):
        for suite in sorted({k[1] for k in cb if k[0] == split}):
            ks = [k for k in cb if k[0] == split and k[1] == suite]
            flips = [(k[2], cb[k], cn.get(k)) for k in ks if cb[k] != cn.get(k)]
            print(f"calibration {split} {suite}: {sum(cb[k] for k in ks)}/{len(ks)} -> {sum(bool(cn.get(k)) for k in ks)}/{len(ks)}; flips {flips}")
    print(f"similar top-1 overall, held-out: {similar(base)} -> {similar(new)}")
    db, dn = demo(base), demo(new)
    for inc in db:
        same = db[inc] == dn.get(inc)
        print(f"demo {inc}: rank 1 {db[inc][0][0] if db[inc] else None} -> {dn[inc][0][0] if dn.get(inc) else None}; apps and scores {'identical' if same else 'DIFFER'}")
        if not same:
            print(f"  base {db[inc]}\n  new  {dn.get(inc)}")


main()
