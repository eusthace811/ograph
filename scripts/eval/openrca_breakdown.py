#!/usr/bin/env python3
"""Break an OpenRCA score down by component kind, by OpenRCA level, and by whether another failure
lies in the case's window, from rcaeval_score.py's --out JSON (and openrca_onset.py's, for the
kind of the rank-1 root event).

Usage: openrca_breakdown.py target/openrca-bank.json [target/openrca-bank-onset.json]
"""
import collections, json, re, sys

res = json.load(open(sys.argv[1]))
onset = json.load(open(sys.argv[2])) if len(sys.argv) > 2 else {}
R, L = res["results"], res["labels"]
METHODS = ("chain", "propagation", "sparql_meanshift")


def pos(c, m):
    r = R[c].get(m, [])
    return r.index(L[c]["root"]) + 1 if L[c]["root"] in r else 99


groups = collections.defaultdict(list)
for c, lab in L.items():
    groups["kind " + re.sub(r"(2?-\d+|\d+)$", "", lab["root"]) + ("" if lab["level"] == "service" or not re.search(r"\d$", lab["root"]) else " (" + lab["level"] + ")")].append(c)
    groups["level " + lab["level"]].append(c)
    groups["another failure in [t-1800, t+300]: " + ("yes" if lab["others"] else "no")].append(c)
print("group, cases, then AC@1 AC@3 Avg@5 per method (" + ", ".join(METHODS) + ")")
for g in sorted(groups):
    cs = groups[g]
    line = f"{g:48s} {len(cs):3d}"
    for m in METHODS:
        p = [pos(c, m) for c in cs]
        line += f" | {sum(x <= 1 for x in p) / len(p):.2f} {sum(x <= 3 for x in p) / len(p):.2f} {sum(sum(x <= k for k in range(1, 6)) / 5 for x in p) / len(p):.2f}"
    print(line)
for m in ("chain", "propagation"):
    print(m, "rank-1 applications:", collections.Counter((R[c].get(m) or ["(none)"])[0] for c in L).most_common(8))
    if onset:
        print(m, "rank-1 root event kinds:", collections.Counter(onset[c][m].get("kind") for c in onset).most_common())
mo = [c for c in L if L[c]["others"]]
other = sum(1 for c in mo if (R[c].get("chain") or [None])[0] in {o["component"] for o in L[c]["others"]})
print(f"cases with another failure in [t-1800, t+300]: {len(mo)}; chain rank 1 is one of those other failures' components in {other}")
