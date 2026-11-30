#!/usr/bin/env python3
"""Gate for `against` on `ograph chains` (docs/evidence/precision/against.txt).

check: for every case of every suite in WORK (the stores precision_run.sh harvested), run
`chains INC --json --top 5` with and without `--set against=true`, require the same ranking,
and recompute each ranked application's `against` list in Python from the store's facts read by
SPARQL. Writes WORK/against-<suite>.json (rank 1, its against items, the label) for `worth`.

worth: per group (distractors, RCAEval), how often rank 1 carries an against item when it is
wrong and when it is right; precision and recall of "has against" for "rank 1 is wrong", per
group, suite and item type; one-sided Fisher exact test on the pooled 2x2 table.

Usage: against_gate.py check --bin target/release/ograph --work target/prec/cand [--jobs 4] [--demo DIR]
       against_gate.py worth --work target/prec/cand
"""
import argparse, collections, concurrent.futures as cf, datetime as dt, json, math, pathlib, subprocess

SUITES = "re2ob re2ss re2tt re3ob re1ob re1ss re1tt re3ss re3tt dist-dev dist-held".split()
GROUPS = {"distractors": ["dist-dev", "dist-held"], "RCAEval": [s for s in SUITES if s.startswith("re")]}
WINDOW_MS, AFTER_MS, DEPTH, LOOKBACK_MS = 1800_000, 0, 4, 24 * 3600 * 1000
CHANGES = {"DEPLOYMENT", "CONFIG_CHANGE"}
SEV = {"SEV1": 1.0, "SEV2": 0.75, "SEV3": 0.5}
P = "PREFIX evt: <https://ograph.dev/evt#> PREFIX ops: <https://ograph.dev/ops#> PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> "
EVENTS = P + """SELECT ?e ?app ?at ?until ?signal ?type ?value ?sev ?metric ?template WHERE {
  ?e evt:on ?a ; evt:at ?at . ?a ops:name ?app .
  OPTIONAL { ?e evt:until ?until } OPTIONAL { ?e evt:signal ?signal } OPTIONAL { ?e rdf:type ?type }
  OPTIONAL { ?e evt:value ?value } OPTIONAL { ?e evt:severity ?sev }
  OPTIONAL { ?e evt:metric ?metric } OPTIONAL { ?e evt:template ?template } }"""
DEPS = P + "SELECT ?x ?y WHERE { ?a ops:dependsOn ?b . ?a ops:name ?x . ?b ops:name ?y }"
DATED = P + "SELECT (COUNT(*) AS ?n) WHERE { ?d ops:validFrom ?t }"


def ograph(binp, d, *args):
    p = subprocess.run([binp, "--root", str(d), *args], capture_output=True, text=True)
    if p.returncode not in (0, 1):
        raise RuntimeError(f"{d}: {' '.join(args[:3])}: {p.stderr.strip()[-300:]}")
    return json.loads(p.stdout)


def sparql(binp, d, q):
    return ograph(binp, d, "sparql", "--json", "--limit", "100000000", q)["rows"]


def ms(text):
    return int(dt.datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp() * 1000)


def strength(z):
    return min(max(math.log(max(abs(z), 1.0)) - math.log(5), 0.0) / (math.log(200) - math.log(5)), 1.0)


def store_events(binp, d):
    """Every event on an application, one dict per event; types gathered."""
    ev = {}
    for e, app, at, until, signal, ty, value, sev, metric, template in sparql(binp, d, EVENTS):
        x = ev.setdefault(e, {"iri": e, "app": app, "at": ms(at), "until": None, "signal": None, "types": set(), "value": None, "sev": None, "metric": None, "template": None})
        x["types"].add(ty)
        for k, v in (("until", until), ("signal", signal), ("value", value), ("sev", sev), ("metric", metric), ("template", template)):
            if v is not None:
                x[k] = ms(v) if k == "until" else v
    for x in ev.values():
        x["kind"] = x["signal"] or (lambda t: t.replace(":", "#").rsplit("#", 1)[-1].upper() if t else "")(next(iter(sorted(t for t in x["types"] if t)), None))
        x["until"] = max(x["until"] if x["until"] is not None else x["at"], x["at"])
        try:
            x["severity"] = strength(float(x["value"])) if x["value"] is not None else SEV.get(x["sev"], 0.25)
        except ValueError:
            x["severity"] = SEV.get(x["sev"], 0.25)
    return ev


def series(x):
    if x["metric"] is not None:
        return (x["kind"], x["metric"])
    if x["template"] is not None:
        return (x["kind"], x["iri"].rsplit("-", 1)[0])
    if x["kind"].startswith("TRACE_"):
        return (x["kind"], "")
    return None


def recompute(ev, deps, analysis):
    """The against lists the definitions in against.txt give, per ranked application."""
    callees, callers = collections.defaultdict(set), collections.defaultdict(set)
    for x, y in deps:
        callees[x].add(y); callers[y].add(x)
    entry, t = analysis["app"], analysis["at_ms"]
    scope, frontier = {entry}, [entry]
    for _ in range(DEPTH):
        frontier = [y for x in frontier for y in callees[x] if y not in scope and not scope.add(y)]
    opens = t - WINDOW_MS
    incident = analysis["incident"].replace("https://ograph.dev/id/", "id:")
    on = collections.defaultdict(list)
    for x in ev.values():
        on[x["app"]].append(x)
    cands = [x for a in scope for x in on[a]
             if opens - LOOKBACK_MS <= x["at"] <= t + AFTER_MS and x["until"] >= opens and x["iri"] != incident
             and not any(ty and ty.replace(":", "#").endswith("#Incident") for ty in x["types"]) and x["kind"] != "OPERATOR_ACTION"]
    cands.sort(key=lambda x: (x["at"], x["iri"]))
    counts = {}
    def chronic(x):
        k = series(x)
        if k is None:
            return False
        if x["app"] not in counts:
            counts[x["app"]] = collections.Counter(series(y) for y in on[x["app"]] if opens <= y["at"] < t and series(y))
        return counts[x["app"]][k] >= 2
    degraded = collections.defaultdict(list)
    for x in cands:
        if x["kind"] not in CHANGES and x["severity"] >= 0.5 and not chronic(x):
            degraded[x["app"]].append(x)
    def upstream(a):
        seen, frontier = set(), [a]
        for _ in range(DEPTH):
            frontier = [y for x in frontier for y in callers[x] if y != a and y not in seen and not seen.add(y)]
        return seen
    out = {}
    for r in analysis["apps"]:
        if not r.get("chain"):
            continue
        root = r["chain"]["root"]; R = root["app_name"]
        early, sib = [], []
        up = upstream(R)
        for c in sorted(callees[R] - {R}):
            first = next((x for x in degraded[c] if x["at"] < root["at_ms"]), None)
            if first:
                early.append((first["at"], c, {"type": "callee_earlier", "app": c, "signal": first["kind"], "at": first["at"], "event": first["iri"]}))
            apps = sorted(s for s in callers[c] if s not in (R, c) and s not in up and degraded[s])
            if apps:
                sib.append({"type": "siblings_degraded", "callee": c, "apps": apps})
        items = [i for _, _, i in sorted(early, key=lambda e: (e[0], e[1]))] + sib
        if root["kind"] in CHANGES and not any(x["at"] >= root["at_ms"] for x in degraded[R]):
            items.append({"type": "change_without_anomaly"})
        out[r["app"]] = items
    return out


def normalize(items):
    return [dict(i, at=ms(i["at"])) if i["type"] == "callee_earlier" else i for i in items]


def check_case(binp, d, incident):
    plain = ograph(binp, d, "chains", incident, "--json", "--top", "5")
    marked = ograph(binp, d, "chains", incident, "--json", "--top", "5", "--set", "against=true")
    problems = []
    if [r["app"] for r in plain["apps"]] != [r["app"] for r in marked["apps"]] or any("against" in r for r in plain["apps"]):
        problems.append("ranking or output differs without the setting")
    if sparql(binp, d, DATED)[0][0] not in ("0", 0):
        problems.append("store has dated dependencies; the recomputation assumes none")
    want = recompute(store_events(binp, d), sparql(binp, d, DEPS), marked)
    for r in marked["apps"]:
        got = normalize(r.get("against", []))
        if r.get("chain") and got != want.get(r["app"], []):
            problems.append(f"{r['app']}: ograph {got} recomputed {want.get(r['app'])}")
    top = marked["apps"][0] if marked["apps"] else None
    return {"rank1": top["app"] if top else None, "against": top.get("against", []) if top else [], "top5": [r["app"] for r in marked["apps"]],
            "items": sum(len(r.get("against", [])) for r in marked["apps"]), "problems": problems}


def check(a):
    binp = str(pathlib.Path(a.bin).resolve()); work = pathlib.Path(a.work)
    bad = 0
    for suite in filter(None, a.suites.split(",")):
        root = work / suite
        labels = json.loads((root / "labels.json").read_text())
        with cf.ThreadPoolExecutor(a.jobs) as ex:
            res = dict(zip(sorted(labels), ex.map(lambda c: check_case(binp, root / c, labels[c]["incident"]), sorted(labels))))
        for cid, r in res.items():
            r["root"] = labels[cid]["root"]
            for p in r["problems"]:
                print(f"  MISMATCH {suite} {cid}: {p}")
        n_bad = sum(bool(r["problems"]) for r in res.values()); bad += n_bad
        print(f"{suite}: {len(res)} cases, {sum(r['items'] for r in res.values())} against items in the top 5, {n_bad} cases with a mismatch")
        (work / f"against-{suite}.json").write_text(json.dumps(res, indent=1))
    if a.demo:
        d = pathlib.Path(a.demo)
        for inc in json.loads((d / "incidents.json").read_text()):
            r = check_case(binp, d, inc["id"])
            bad += bool(r["problems"])
            print(f"demo {inc['id']}: rank 1 {r['rank1']}, {r['items']} items, problems {r['problems']}")
    print(f"check: {'PASS' if bad == 0 else 'FAIL'} ({bad} cases with a mismatch)")


def fisher_greater(a, b, c, d):
    """One-sided p that the has-against rate among wrong (a of a+b) exceeds that among right (c of c+d)."""
    n, row, col = a + b + c + d, a + b, a + c
    pmf = lambda k: math.comb(col, k) * math.comb(n - col, row - k) / math.comb(n, row)
    return sum(pmf(k) for k in range(a, min(row, col) + 1))


def table(rows, title):
    wrong = [r for r in rows if r["rank1"] != r["root"]]; right = [r for r in rows if r["rank1"] == r["root"]]
    a = sum(bool(r["against"]) for r in wrong); c = sum(bool(r["against"]) for r in right)
    prec = a / (a + c) if a + c else float("nan"); rec = a / len(wrong) if wrong else float("nan")
    rw = a / len(wrong) if wrong else float("nan"); rr = c / len(right) if right else float("nan")
    print(f"{title:<26} n {len(rows):>4}  wrong {len(wrong):>3} with against {a:>3} ({rw:.2f})  right {len(right):>4} with against {c:>4} ({rr:.2f})  precision {prec:.2f} recall {rec:.2f}")
    return a, len(wrong) - a, c, len(right) - c, rw, rr


def worth(a):
    work = pathlib.Path(a.work)
    res = {s: json.loads((work / f"against-{s}.json").read_text()) for s in SUITES}
    tot = [0, 0, 0, 0]; ok = True
    for g, suites in GROUPS.items():
        rows = [r for s in suites for r in res[s].values()]
        x = table(rows, g)
        ok &= x[4] > x[5]
        tot = [p + q for p, q in zip(tot, x[:4])]
        for s in suites:
            table(list(res[s].values()), "  " + s)
        for ty in ("callee_earlier", "siblings_degraded", "change_without_anomaly"):
            table([dict(r, against=[i for i in r["against"] if i["type"] == ty]) for r in rows], f"  type {ty}")
    p = fisher_greater(*tot)
    print(f"pooled 2x2 (wrong with, wrong without, right with, right without) {tot}; one-sided Fisher p {p:.2g}")
    print(f"worth: {'PASS' if ok and p < 0.05 else 'FAIL'} (each group: rate among wrong > rate among right; pooled p < 0.05)")


ap = argparse.ArgumentParser()
sub = ap.add_subparsers(dest="cmd", required=True)
c = sub.add_parser("check"); c.add_argument("--bin", required=True); c.add_argument("--work", required=True)
c.add_argument("--jobs", type=int, default=4); c.add_argument("--suites", default=",".join(SUITES)); c.add_argument("--demo")
w = sub.add_parser("worth"); w.add_argument("--work", required=True)
a = ap.parse_args()
check(a) if a.cmd == "check" else worth(a)
