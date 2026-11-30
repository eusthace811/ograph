#!/usr/bin/env python3
"""Forbidden-blame metrics next to AC@1 (docs/evidence/precision/against.txt, part 1).

kwatch's mustNotBlame, HolmesGPT's "Must NOT" and ongrid's inconclusive cases, from labels only:
  forbidden     a distractor case's planted application (labels.json distractor_app); no other
                suite's labels name one, so their list is empty.
  inconclusive  a blind case (blind_cases.py: the root sends no telemetry; pass its directory
                with --blind) or a SREGym no-fault case (noop.json, label noop true).
Per input, over its answers (chain rank 1, or an agent run's ROOT line, scored runs only):
  AC@1          rank 1 or ROOT is the labelled root, over cases that have one
  wrong-blame   rank 1 or ROOT is a forbidden application, over cases with a forbidden list
  handled       the answer declines to blame (an empty ranking; ROOT none, unknown, ...), over
                inconclusive cases; for blind cases also how often it names the silent root.

Usage: blame_metrics.py [--chain SCORE.json ...] [--blind-chain SCORE.json ...]
                        [--runs RUNS.jsonl ...] [--labels DIR ...] [--blind DIR ...]
--chain reads rcaeval_score.py --out or sregym_score.py --out files (they carry their labels).
--runs reads agent_rca_eval.py runs.jsonl; its case ids are looked up in --labels and --blind.
"""
import argparse, collections, json, pathlib, re

ABSTAIN = re.compile(r"^(none|unknown|inconclusive|n/?a|no root cause.*|no single root.*|undetermined|cannot determine.*|insufficient.*)$")


def forbidden(lab):
    return [lab["distractor_app"]] if lab.get("distractor_app") else []


def summarize(name, answers):
    """answers: (label, inconclusive, answer or None) triples."""
    fault = [(l, a) for l, inc, a in answers if l.get("root") and not inc]
    lure = [(l, a) for l, inc, a in answers if forbidden(l)]
    incon = [(l, a) for l, inc, a in answers if inc]
    ac1 = sum(a == l["root"] for l, a in fault)
    wrong = sum(a in forbidden(l) for l, a in lure)
    handled = sum(not a or bool(ABSTAIN.match(a)) for l, a in incon)
    named = sum(bool(l.get("root")) and a == l["root"] for l, a in incon)
    cells = [f"{name:<44} n {len(answers):>4}", f"AC@1 {ac1}/{len(fault)} = {ac1 / len(fault):.3f}" if fault else "AC@1 -"]
    if lure:
        cells.append(f"wrong-blame {wrong}/{len(lure)} = {wrong / len(lure):.3f}")
    if incon:
        cells.append(f"inconclusive handled {handled}/{len(incon)} = {handled / len(incon):.3f}")
        if any(l.get("root") for l, _ in incon):
            cells.append(f"named the silent root {named}/{len(incon)}")
    print("  ".join(cells))
    if lure:
        by = collections.defaultdict(list)
        for l, a in lure:
            by[l.get("distractor_type", "?")].append(a in forbidden(l))
        print(" " * 46 + "wrong-blame by type: " + ", ".join(f"{t} {sum(v)}/{len(v)}" for t, v in sorted(by.items())))


def chain_answers(path, blind):
    d = json.loads(pathlib.Path(path).read_text())
    labels = {**d["labels"], **d.get("noop", {})}
    out = []
    for cid, lab in sorted(labels.items()):
        r = d["results"].get(cid, {})
        if "error" in r:
            continue
        apps = r["chain"]["apps"] if isinstance(r.get("chain"), dict) else r.get("chain") or []
        out.append((lab, blind or bool(lab.get("noop")), apps[0] if apps else None))
    return out


def load_labels(dirs):
    out = {}
    for d in dirs:
        p = pathlib.Path(d)
        for f in ("labels.json", "noop.json"):
            if (p / f).exists():
                out.update(json.loads((p / f).read_text()))
    return out


def main():
    ap = argparse.ArgumentParser()
    for f in ("--chain", "--blind-chain", "--runs", "--labels", "--blind"):
        ap.add_argument(f, action="append", default=[])
    a = ap.parse_args()
    for p in a.chain:
        summarize(f"chains {pathlib.Path(p).name}", chain_answers(p, False))
    for p in a.blind_chain:
        summarize(f"chains {pathlib.Path(p).name} (blind)", chain_answers(p, True))
    labels, blind = load_labels(a.labels), load_labels(a.blind)
    for p in a.runs:
        rows = [json.loads(x) for x in open(p)]
        by_arm, missing = collections.defaultdict(list), set()
        for r in rows:
            if r["status"] not in ("pass", "fail"):
                continue
            cid = r["case"].split("/")[1]
            lab = blind.get(cid) or labels.get(cid)
            if lab is None:
                missing.add(r["case"].split("/")[0])
                continue
            by_arm[r["arm"]].append((lab, cid in blind or bool(lab.get("noop")), r["root"] or None))
        for arm, ans in sorted(by_arm.items()):
            summarize(f"{pathlib.Path(p).parent.name}/{pathlib.Path(p).name} {arm}", ans)
        if missing:
            print(f"  (not scored, no labels given: {sorted(missing)})")


main()
