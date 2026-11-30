#!/usr/bin/env python3
"""Mirror the dev split of a suite (rep 1 cases) with config settings added, for the opt-in
lane (docs/evidence/precision/opt-in.txt). Input files are symlinks, .ograph/config.toml a copy
with each --set section.key=value written under its [section] (the table is added when the
config has none). An existing mirror is rewritten, its store removed.

Usage: opt_in_dev.py --cases data/rcaeval-tt --out target/optin/dev-spectrum/re2tt \
           [--set correlation.tie_break='"spectrum"'] [--reps 1]
"""
import argparse, json, pathlib, shutil

ap = argparse.ArgumentParser()
ap.add_argument("--cases", required=True); ap.add_argument("--out", required=True)
ap.add_argument("--set", action="append", default=[]); ap.add_argument("--reps", default="1")
a = ap.parse_args()
src, out = pathlib.Path(a.cases).resolve(), pathlib.Path(a.out).resolve()
reps = {int(r) for r in a.reps.split(",")}
labels = {k: v for k, v in json.loads((src / "labels.json").read_text()).items() if v["rep"] in reps}
sets = {}
for kv in a.set:
    key, value = kv.split("=", 1)
    section, name = key.split(".", 1)
    sets.setdefault(section, []).append(f"{name} = {value}")


def configure(text):
    lines = text.splitlines()
    for section, kvs in sets.items():
        header = f"[{section}]"
        if header in (l.strip() for l in lines):
            at = next(i for i, l in enumerate(lines) if l.strip() == header)
            lines[at + 1:at + 1] = kvs
        else:
            lines += ["", header] + kvs
    return "\n".join(lines) + "\n"


out.mkdir(parents=True, exist_ok=True)
(out / "labels.json").write_text(json.dumps(labels))
for cid in sorted(labels):
    d, m = src / cid, out / cid
    (m / ".ograph").mkdir(parents=True, exist_ok=True)
    for f in d.iterdir():
        if f.name != ".ograph" and not (m / f.name).is_symlink():
            (m / f.name).symlink_to(f)
    (m / ".ograph" / "store.redb").unlink(missing_ok=True)
    (m / ".ograph" / "config.toml").write_text(configure((d / ".ograph" / "config.toml").read_text()))
print(f"mirrored {len(labels)} cases into {out}")
