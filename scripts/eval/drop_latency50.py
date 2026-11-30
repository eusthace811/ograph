"""Copies of RCAEval cases (reps given) without the `_latency-50` metric columns, as RCAEval's own
preprocessing drops them (docs/evidence/precision.txt). Usage: drop_latency50.py CASES OUT REPS"""
import csv, json, pathlib, shutil, sys
src, out, reps = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), {int(r) for r in sys.argv[3].split(",")}
labels = {k: v for k, v in json.loads((src / "labels.json").read_text()).items() if v["rep"] in reps}
out.mkdir(parents=True, exist_ok=True); (out / "labels.json").write_text(json.dumps(labels))
for cid in labels:
    d, o = src / cid, out / cid
    (o / ".ograph").mkdir(parents=True, exist_ok=True); shutil.copy(d / ".ograph/config.toml", o / ".ograph/config.toml")
    for f in d.iterdir():
        if f.is_file() and f.name != "metrics.csv": (o / f.name).symlink_to(f.resolve())
    rows = list(csv.reader(open(d / "metrics.csv")))
    keep = [i for i, h in enumerate(rows[0]) if not h.endswith("_latency-50")]
    with open(o / "metrics.csv", "w", newline="") as w: csv.writer(w).writerows([[r[i] for i in keep] for r in rows])
