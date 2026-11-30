"""Per-dataset GA, FGA, PA and FTA of two loghub_eval.py --json files. Usage: loghub_compare.py BASE.json NEW.json"""
import json, sys
a, b = (json.load(open(f)) for f in sys.argv[1:3])
da = a["datasets"]; db = b["datasets"]
names = list(da) if isinstance(da, dict) else [d["dataset"] for d in da]
get = (lambda d, n: d[n]) if isinstance(da, dict) else (lambda d, n: next(x for x in d if x["dataset"] == n))
print(f"{'dataset':12} {'GA':>13} {'FGA':>13} {'PA':>13} {'FTA':>13}  templates")
for n in names:
    x, y = get(da, n), get(db, n)
    print(f"{n:12} " + " ".join(f"{x[m]:.3f}->{y[m]:.3f}" for m in ("GA", "FGA", "PA", "FTA")) + f"  {x.get('parsed_templates', '')}->{y.get('parsed_templates', '')}")
x, y = a["average"], b["average"]
print(f"{'Average':12} " + " ".join(f"{x[m]:.3f}->{y[m]:.3f}" for m in ("GA", "FGA", "PA", "FTA")))
