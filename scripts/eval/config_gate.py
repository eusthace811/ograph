#!/usr/bin/env python3
"""Part 1 of the config-abstain lane (docs/evidence/precision/config-abstain.txt): recompute every
config `value`, `previous` and in-effect answer from the raw files and compare with ograph's.

Per workspace (each case of a suite with labels.json, or one workspace such as the demo, whose
incidents are all checked): reads the config_changes, incidents and catalog sources its
.ograph/config.toml names, harvests when it has no store, then compares
  - `before INC --window W --json`: the CONFIG_CHANGE rows equal the raw rows on the incident's
    scope (catalog dependsOn within depth) at or after the opening minus W and at or before it;
    each row's `value`, and `previous` (from, value, at), equal the recomputed ones;
  - `why INC --json`: `config` equals, per application of the scope and key, the latest raw row
    at or before the opening.
The raw rules: a row's value is `value` (a JSON string as is, anything else as its JSON text);
its previous is its stated `from`/`old`, else the value of the latest earlier row of the same
(application, key) when that row has one; a row without a value has neither.

Usage: config_gate.py --bin BIN --cases DIR [--cases DIR] [--workspace DIR] [--window 8d]
"""
import argparse, datetime, json, pathlib, re, subprocess

DEPTH = 4


def sources(ws):
    out, kind = {}, None
    for line in (ws / ".ograph" / "config.toml").read_text().splitlines():
        if m := re.match(r'kind = "(.*)"', line):
            kind = m[1]
        elif (m := re.match(r'path = "(.*)"', line)) and kind not in out:
            out[kind] = (ws / m[1]).resolve()
    return out


def text(v):
    return None if v is None else v if isinstance(v, str) else json.dumps(v)


def raw_changes(path):
    rows = []
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        r = json.loads(line)
        key = next((r[k] for k in ("key", "setting", "summary") if isinstance(r.get(k), str)), "config")
        at = r.get("at", r.get("time"))
        rows.append({"app": r.get("service") or r.get("app"), "key": key, "at": int(at * 1000), "value": text(r.get("value")),
                     "stated": text(r.get("from", r.get("old")))})
    rows.sort(key=lambda r: r["at"])
    return rows


def deps_of(catalog):
    deps, name = {}, None
    files = [catalog] if catalog.is_file() else sorted(catalog.rglob("*.yaml"))
    for f in files:
        for line in f.read_text().splitlines():
            if m := re.match(r"^  name: (\S+)", line):
                name = m[1]
                deps.setdefault(name, [])
            elif m := re.match(r"^\s+- component:(\S+)", line):
                deps[name].append(m[1])
    return deps


def scope_of(deps, app):
    dist, frontier = {app: 0}, [app]
    for d in range(1, DEPTH + 1):
        nxt = []
        for x in frontier:
            for y in deps.get(x, []):
                if y not in dist:
                    dist[y] = d
                    nxt.append(y)
        frontier = nxt
    return dist


def previous(rows, r):
    if r["value"] is None:
        return None
    if r["stated"] is not None:
        return {"from": "stated", "value": r["stated"]}
    earlier = [x for x in rows if x["app"] == r["app"] and x["key"] == r["key"] and x["at"] < r["at"]]
    if not earlier or earlier[-1]["value"] is None:
        return None
    return {"from": "earlier_change", "value": earlier[-1]["value"], "at": earlier[-1]["at"]}


def ms(iso):
    return int(datetime.datetime.fromisoformat(iso.replace("Z", "+00:00")).timestamp() * 1000)


def run(binp, ws, *args):
    p = subprocess.run([binp, *args, "--json"], cwd=ws, capture_output=True, text=True)
    if p.returncode not in (0, 1) or not p.stdout.strip():
        raise RuntimeError(f"{ws}: {' '.join(args)} failed: {p.stderr.strip()[-300:]}")
    return json.loads(p.stdout)


def check(binp, ws, incidents, window_s, tally):
    src = sources(ws)
    if not (ws / ".ograph" / "store.redb").exists():
        subprocess.run([binp, "harvest", "--json"], cwd=ws, capture_output=True, check=True)
    rows = raw_changes(src["config_changes"])
    deps = deps_of(src["catalog"])
    opened = {i["id"]: (i["service"], int(i["opened"] * 1000)) for i in json.loads(src["incidents"].read_text())}
    diffs = []
    for inc in incidents:
        app, t = opened[inc]
        scope = scope_of(deps, app)
        want = {(r["app"], r["at"]): r for r in rows if r["app"] in scope and t - window_s * 1000 <= r["at"] <= t}
        b = run(binp, ws, "before", inc, "--window", f"{window_s}s")
        got = {(e["app"], ms(e["at"])): e for e in b["events"] if e["signal"] == "CONFIG_CHANGE"}
        if set(got) != set(want):
            diffs.append(f"{ws.name} {inc}: before lists {sorted(set(got) - set(want))} not in the raw rows and misses {sorted(set(want) - set(got))}")
        for k in set(got) & set(want):
            r, e = want[k], got[k]
            p = previous(rows, r)
            gp = e.get("previous")
            if gp and "at" in gp:
                gp = gp | {"at": ms(gp["at"])}
                gp.pop("event")
            if e.get("value") != r["value"] or gp != p:
                diffs.append(f"{ws.name} {inc} {k}: value {e.get('value')!r} previous {gp} against raw {r['value']!r} {p}")
            tally["rows"] += 1
            tally["valued"] += r["value"] is not None
            if p:
                tally[p["from"]] += 1
        latest = {}
        for r in rows:
            if r["app"] in scope and r["at"] <= t:
                latest[(r["app"], r["key"])] = r
        want_cfg = sorted((a, k, r["value"], r["at"]) for (a, k), r in latest.items())
        got_cfg = sorted((c["app"], c["key"], c.get("value"), ms(c["since"])) for c in run(binp, ws, "why", inc).get("config", []))
        if want_cfg != got_cfg:
            diffs.append(f"{ws.name} {inc}: why config {got_cfg} against raw {want_cfg}")
        tally["in_effect"] += len(want_cfg)
        tally["superseded"] += sum(1 for (a, k), r in latest.items() if any(x["app"] == a and x["key"] == k and x["at"] < r["at"] for x in rows))
        tally["incidents"] += 1
    return diffs


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", required=True)
    ap.add_argument("--cases", action="append", default=[]); ap.add_argument("--workspace", action="append", default=[])
    ap.add_argument("--window", default="8d")
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    window_s = int(a.window[:-1]) * {"s": 1, "m": 60, "h": 3600, "d": 86400}[a.window[-1]]
    targets = []
    for c in a.cases:
        root = pathlib.Path(c)
        targets += [(c, root / cid, [lab["incident"]]) for cid, lab in sorted(json.loads((root / "labels.json").read_text()).items())]
    for w in a.workspace:
        ws = pathlib.Path(w)
        targets.append((w, ws, [i["id"] for i in json.loads(sources(ws)["incidents"].read_text())]))
    ok = True
    for name in dict.fromkeys(t[0] for t in targets):
        tally = dict.fromkeys(["incidents", "rows", "valued", "stated", "earlier_change", "in_effect", "superseded"], 0)
        diffs = [d for n, ws, incs in targets if n == name for d in check(binp, ws, incs, window_s, tally)]
        print(f"{name}: {tally['incidents']} incidents, {tally['rows']} CONFIG_CHANGE rows ({tally['valued']} with a value; previous stated {tally['stated']}, "
              f"from an earlier change {tally['earlier_change']}), {tally['in_effect']} in-effect entries ({tally['superseded']} after an earlier change of the key), "
              f"{len(diffs)} differences")
        for d in diffs[:10]:
            print("  " + d)
        ok &= not diffs
    print("PASS" if ok else "FAIL")


main()
