#!/usr/bin/env python3
"""Crash consistency of harvest (docs/evidence/robustness.txt, part K).

Kills `ograph harvest` with SIGKILL after a seeded random delay, runs one more harvest, and
compares the store with a clean harvest's: every quad but the harv:at times, and the HARVESTED
marker but its start time. Two modes alternate: `fresh` (no store yet) and `update` (a harvested
workspace whose inputs then changed). Setup harvests the demo once, which may ask the model;
rounds reuse that model cache and fail if it changes.

Usage: crash_harvest.py --bin target/release/ograph [--rounds 120] [--work DIR] [--out FILE] [--demo DIR]
       CRASH_SEED=<seed> crash_harvest.py --bin ...   replays one round and keeps its directory
"""
import argparse, collections, json, os, pathlib, random, shutil, signal, subprocess, sys, time

BASE_SEED = 2026
QUERY = ("SELECT ?g ?s ?p (STR(?o) AS ?v) (DATATYPE(?o) AS ?dt) (LANG(?o) AS ?l) "
         "WHERE { GRAPH ?g { ?s ?p ?o } }")
DEMO = pathlib.Path(__file__).resolve().parents[2] / "examples" / "demo"


def run(binp, ws, *args, check=True):
    p = subprocess.run([binp, *args], cwd=ws, capture_output=True, text=True)
    if check and p.returncode != 0:
        raise RuntimeError(f"{ws}: ograph {' '.join(args)} exited {p.returncode}: {p.stderr.strip()[-400:]}")
    return p


def quads(binp, ws):
    rows = json.loads(run(binp, ws, "sparql", QUERY, "--json", "--limit", "100000000").stdout)["rows"]
    return sorted(tuple("<time>" if r[2] == "harv:at" and i == 3 else str(x) for i, x in enumerate(r)) for r in rows)


def marker(ws):
    p = ws / ".ograph" / "harvested"
    return p.read_text().splitlines()[1:] if p.exists() else None


def cache_lines(ws):
    p = ws / ".ograph" / "cache" / "llm.jsonl"
    return p.read_text() if p.exists() else ""


def copy(src, dst):
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst, symlinks=True)


def setup(binp, work, demo):
    """The `fresh` and `update` starting workspaces, and each one's reference after a clean harvest."""
    base = work / "base"
    if not (base / ".ograph" / "cache" / "llm.jsonl").exists():
        copy(demo, base)
        (base / ".ograph" / "store.redb").unlink(missing_ok=True)
        subprocess.run([sys.executable, "generate.py"], cwd=base, check=True, capture_output=True)
        # Fills the model cache; every later harvest answers from it.
        warm = work / "warm"
        copy(base, warm)
        run(binp, warm, "harvest")
        shutil.copy2(warm / ".ograph" / "cache" / "llm.jsonl", base / ".ograph" / "cache" / "llm.jsonl")
        shutil.rmtree(warm)
    starts = {"fresh": base}
    upd = work / "update-start"
    copy(base, upd)
    run(binp, upd, "harvest")
    (upd / "runbooks" / "platform.md").unlink()
    deps = upd / "deployments.jsonl"
    lines = deps.read_text().splitlines(keepends=True)
    # Up to 5 records, keeping one: an empty file keeps the facts it had, which replaces nothing.
    deps.write_text("".join(lines[:max(1, len(lines) - 5)]))
    starts["update"] = upd
    refs = {}
    for mode, start in starts.items():
        ref = work / f"ref-{mode}"
        copy(start, ref)
        before = cache_lines(ref)
        t = time.monotonic()
        run(binp, ref, "harvest")
        took = time.monotonic() - t
        if cache_lines(ref) != before:
            raise RuntimeError(f"the {mode} reference harvest asked the model; rerun setup with a fresh --work")
        refs[mode] = {"quads": quads(binp, ref), "marker": marker(ref), "seconds": took}
    return starts, refs


def round_(binp, work, starts, refs, seed):
    rng = random.Random(seed)
    mode = ("fresh", "update")[seed % 2]
    ref = refs[mode]
    ws = work / f"round-{seed}"
    copy(starts[mode], ws)
    cache = cache_lines(ws)
    delay = rng.uniform(0, 1.2 * ref["seconds"])
    out = open(ws / "killed.stdout", "w")
    p = subprocess.Popen([binp, "harvest"], cwd=ws, stdout=out, stderr=subprocess.STDOUT)
    time.sleep(delay)
    exited_first = p.poll() is not None
    if not exited_first:
        p.send_signal(signal.SIGKILL)
    p.wait()
    out.close()
    printed = (ws / "killed.stdout").read_text().splitlines()
    point = sum(1 for line in printed if " proposed, " in line)
    rec = run(binp, ws, "harvest", check=False)
    row = {"seed": seed, "mode": mode, "delay_ms": round(delay * 1000, 1), "killed": not exited_first,
           "kill_point": point, "recovery_exit": rec.returncode}
    problems = []
    if rec.returncode != 0:
        problems.append(f"recovery harvest exited {rec.returncode}: {rec.stderr.strip()[-400:]}")
    else:
        got = quads(binp, ws)
        if got != ref["quads"]:
            have, want = collections.Counter(got), collections.Counter(ref["quads"])
            extra, missing = list((have - want).elements()), list((want - have).elements())
            problems.append(f"store differs: {len(extra)} extra, {len(missing)} missing; e.g. extra {extra[:3]} missing {missing[:3]}")
        if marker(ws) != ref["marker"]:
            problems.append("HARVESTED marker differs")
    if cache_lines(ws) != cache:
        problems.append("the model cache changed: a harvest asked the model")
    row["problems"] = problems
    if not problems:
        shutil.rmtree(ws)
    return row


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--rounds", type=int, default=120)
    ap.add_argument("--work", default="target/crash-harvest")
    ap.add_argument("--out")
    ap.add_argument("--demo", default=str(DEMO), help="the workspace to copy (default examples/demo)")
    a = ap.parse_args()
    binp = str(pathlib.Path(a.bin).resolve())
    work = pathlib.Path(a.work).resolve()
    work.mkdir(parents=True, exist_ok=True)
    starts, refs = setup(binp, work, pathlib.Path(a.demo))
    for mode, r in refs.items():
        print(f"reference {mode}: {len(r['quads'])} quads, clean harvest {r['seconds'] * 1000:.0f} ms")
    replay = os.environ.get("CRASH_SEED")
    seeds = [int(replay)] if replay else [BASE_SEED + r for r in range(a.rounds)]
    rows = []
    for seed in seeds:
        row = round_(binp, work, starts, refs, seed)
        rows.append(row)
        if row["problems"]:
            print(f"FAIL CRASH_SEED={seed} ({row['mode']}, killed after {row['kill_point']} batches, {row['delay_ms']} ms); kept {work / f'round-{seed}'}")
            for p in row["problems"]:
                print(f"  {p}")
    if a.out:
        pathlib.Path(a.out).write_text("".join(json.dumps(r) + "\n" for r in rows))
    killed = [r for r in rows if r["killed"]]
    failed = [r for r in rows if r["problems"]]
    print(f"\n{len(rows)} rounds, {len(killed)} killed before the harvest exited, {len(failed)} failed")
    print("\n| mode | kill point (batches committed) | rounds |\n|---|---|---|")
    for (mode, point), n in sorted(collections.Counter((r["mode"], r["kill_point"]) for r in killed).items()):
        print(f"| {mode} | {point} | {n} |")
    points = {(r["mode"], r["kill_point"]) for r in killed}
    ok = not failed and (replay or (len(killed) >= 100 and len(points) >= 10))
    print(f"\ndistinct kill points: {len(points)}; verdict: {'PASS' if ok else 'FAIL'}")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
