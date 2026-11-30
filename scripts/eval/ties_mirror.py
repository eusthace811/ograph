#!/usr/bin/env python3
"""Mirrors a case suite for the ties lane (docs/evidence/precision/ties.txt) and keeps one part of
its split in labels.json: OpenRCA by failure date (the 1st, 3rd ... distinct UTC+8 date of the
system is dev, the 2nd, 4th ... held), ITBench by scenario number (odd dev, even held), any other
suite whole. A catalog path into a worktree that no longer exists is pointed at data/fixtures/.

Usage: ties_mirror.py --cases data/openrca-bank-cases --out target/ties/orca-bank --part dev|held|all
"""
import argparse, datetime, json, pathlib, re, subprocess

ap = argparse.ArgumentParser()
ap.add_argument("--cases", required=True); ap.add_argument("--out", required=True)
ap.add_argument("--part", choices=["dev", "held", "all"], default="all")
a = ap.parse_args()
here = pathlib.Path(__file__).resolve().parent
subprocess.run(["python3", str(here / "mirror_cases.py"), "--cases", a.cases, "--out", a.out], check=True, capture_output=True)
out = pathlib.Path(a.out)
fixtures = (here.parent.parent / "data" / "fixtures").resolve()
for cfg in out.glob("*/.ograph/config.toml"):
    text = re.sub(r'path = "[^"]*/data/fixtures/([^"/]+)"', lambda m: f'path = "{fixtures / m.group(1)}"', cfg.read_text())
    cfg.write_text(text)

labels = json.loads((out / "labels.json").read_text())


def date(lab):
    return datetime.datetime.fromtimestamp(lab["inject"], datetime.timezone(datetime.timedelta(hours=8))).date()


def is_dev(lab):
    if "scenario" in lab:
        return int(lab["scenario"].split("-")[1]) % 2 == 1
    if lab.get("suite", "").startswith("OpenRCA"):
        days = sorted({date(l) for l in labels.values()})
        return days.index(date(lab)) % 2 == 0
    raise SystemExit(f"{a.cases}: no split for suite {lab.get('suite')}")


if a.part != "all":
    labels = {c: l for c, l in labels.items() if is_dev(l) == (a.part == "dev")}
    (out / "labels.json").write_text(json.dumps(labels, indent=1))
print(f"{out}: {len(labels)} cases ({a.part})")
