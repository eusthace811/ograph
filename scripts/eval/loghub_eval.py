"""Score ograph's Drain (ograph-bench drain_parse) on Loghub-2.0 with the benchmark's metrics.

GA, FGA, PA and FTA follow the Loghub-2.0 evaluation code (logpai/loghub-2.0 at ac4aad2,
benchmark/logparser/utils/evaluator.py get_accuracy, benchmark/evaluation/utils/PA_calculator.py
calculate_parsing_accuracy, benchmark/evaluation/utils/template_level_analysis.py
evaluate_template_level), reimplemented here without pandas rather than vendored, since the two
evaluation/utils files are GPL-3.0. Parsed lines are grouped by template text, as the benchmark groups its
parsers' EventTemplate column. GA_id and FGA_id group by Drain template index instead, which is
what ograph keys a log event on. See docs/evidence/precision/loghub.txt.

Usage: python3 -I scripts/eval/loghub_eval.py --bin target/release/drain_parse \
           --data data/loghub2/full [--datasets Apache,HDFS] [--examples DIR] [--equal-words]
--equal-words parses as `[detect] drain_equal_words = true` does (D1 of loghub.txt).
"""

import argparse
import collections
import csv
import json
import os
import subprocess
import sys
import tempfile

DATASETS = ["Proxifier", "Linux", "Apache", "Zookeeper", "Hadoop", "HealthApp", "OpenStack",
            "HPC", "Mac", "OpenSSH", "Spark", "Thunderbird", "BGL", "HDFS"]

# pandas.read_csv's default NA strings: the benchmark reads both CSVs with pandas, so a
# template equal to one of these is NaN there (dropped as ground truth, "" once parsed).
PANDAS_NA = {"", "#N/A", "#N/A N/A", "#NA", "-1.#IND", "-1.#QNAN", "-NaN", "-nan", "1.#IND",
             "1.#QNAN", "<NA>", "N/A", "NA", "NULL", "NaN", "None", "n/a", "nan", "null"}


def token_level(template, cache):
    if template not in cache:
        cache[template] = ["<*>" if "<*>" in t else t for t in template.split(" ")]
    return cache[template]


def f1(p, r):
    return 2 * p * r / (p + r) if p or r else 0.0


def grouping(gt, parsed):
    """GA and FGA (evaluator.get_accuracy). A ground-truth group is right when all its lines
    share one parsed label and no other line has that label."""
    parsed_count = collections.Counter(parsed)
    groups = collections.defaultdict(collections.Counter)
    for g, p in zip(gt, parsed):
        groups[g][p] += 1
    events = templates = 0
    for labels in groups.values():
        if len(labels) == 1:
            (p, n), = labels.items()
            if parsed_count[p] == n:
                events += n
                templates += 1
    return events / len(gt), f1(templates / len(parsed_count), templates / len(groups))


def template_level(gt, parsed):
    """FTA (template_level_analysis.evaluate_template_level). A parsed template is right when
    its lines are exactly one ground-truth template and its text equals that template."""
    members = collections.defaultdict(set)
    for g, p in zip(gt, parsed):
        members[p].add(g)
    right = sum(1 for p, gs in members.items() if gs == {p})
    return f1(right / len(members), right / len(set(gt)))


def run_dataset(name, data, binary, examples):
    path = os.path.join(data, name, f"{name}_full.log_structured.csv")
    csv.field_size_limit(sys.maxsize)
    contents, gt_all = [], []
    with open(path, newline="", encoding="utf-8", errors="replace") as f:
        reader = csv.DictReader(f)
        for row in reader:
            contents.append(row["Content"].replace("\n", " ").replace("\r", " "))
            t = row["EventTemplate"]
            gt_all.append(None if t in PANDAS_NA else sys.intern(t))
    with tempfile.NamedTemporaryFile("w", delete=False, encoding="utf-8", suffix=".txt") as tmp:
        tmp.write("\n".join(contents))
        tmp.write("\n")
    try:
        out = subprocess.run(binary, stdin=open(tmp.name, "rb"), capture_output=True, check=True).stdout
    finally:
        os.unlink(tmp.name)
    ids, texts = [], []
    for line in out.decode("utf-8", "replace").split("\n")[: len(contents)]:
        i, _, t = line.partition("\t")
        ids.append(int(i))
        texts.append("" if t in PANDAS_NA else sys.intern(t))
    assert len(texts) == len(contents), (name, len(texts), len(contents))
    # PA counts every line, a NaN ground truth never equal; the other metrics drop those lines.
    pa = sum(1 for g, p in zip(gt_all, texts) if g is not None and g == p) / len(gt_all)
    # PA_tok is the benchmark's calculate_parsing_accuracy_lstm: a ground-truth token holding
    # <*> anywhere counts as <*>, so a whole-token mask is not wrong for dropping `]` or `blk_`.
    whole = {}
    pa_tok = sum(1 for g, p in zip(gt_all, texts) if g is not None and token_level(g, whole) == p.split(" ")) / len(gt_all)
    keep = [k for k, g in enumerate(gt_all) if g is not None]
    gt = [gt_all[k] for k in keep]
    by_text = [texts[k] for k in keep]
    by_id = [ids[k] for k in keep]
    ga, fga = grouping(gt, by_text)
    ga_id, fga_id = grouping(gt, by_id)
    result = {
        "dataset": name, "lines": len(gt_all), "gt_null": len(gt_all) - len(gt),
        "gt_templates": len(set(gt)), "parsed_templates": len(set(by_text)),
        "drain_templates": len(set(by_id)),
        "GA": ga, "FGA": fga, "PA": pa, "PA_tok": pa_tok, "FTA": template_level(gt, by_text),
        "GA_id": ga_id, "FGA_id": fga_id,
    }
    result.update(error_shape(gt, by_text))
    result["causes"], result["mask_rules"], result["mask_examples"] = causes(gt, by_text, contents, keep)
    if examples:
        write_examples(os.path.join(examples, f"{name}.txt"), gt, by_text, contents, keep)
    return result


def error_shape(gt, parsed):
    """Lines GA misses, split by cause: a parsed template that mixes ground-truth templates
    (merged), or a ground-truth template spread over parsed templates (split). A line can be
    both."""
    gt_of = collections.defaultdict(set)
    p_of = collections.defaultdict(set)
    for g, p in zip(gt, parsed):
        gt_of[p].add(g)
        p_of[g].add(p)
    merged = sum(1 for g, p in zip(gt, parsed) if len(gt_of[p]) > 1)
    split = sum(1 for g, p in zip(gt, parsed) if len(p_of[g]) > 1)
    return {"merged_lines": merged / len(gt), "split_lines": split / len(gt),
            "merged_templates": sum(1 for s in gt_of.values() if len(s) > 1),
            "split_templates": sum(1 for s in p_of.values() if len(s) > 1)}


MASK_PUNCT = ",;:()[]{}\"'"


def mask_rule(token):
    """Which rule of ograph's `is_variable` (ograph-core/src/enrich/drain.rs) masks a token,
    or None. Ported rule for rule; keep in step with that function."""
    keyed = "=" in token
    value = token.rsplit("=", 1)[1] if keyed else token
    t = value.strip(MASK_PUNCT)
    if not t:
        return None
    digits = sum(c.isdigit() and c.isascii() for c in t)
    hexdigits = set("0123456789abcdefABCDEF")
    rule = None
    if digits and digits * 2 >= len(t):
        rule = "digit-majority"
    elif digits and "-" in t and len(t) >= 16:
        rule = "dashed-id"
    elif digits and t.startswith("0x"):
        rule = "0x"
    elif len(t) >= 16 and all(c in hexdigits for c in t):
        rule = "hex16"
    elif digits and len(t) >= 8 and all(c.isascii() and (c.isupper() or c.isdigit()) for c in t):
        rule = "upper-id"
    return rule and ("key=" + rule if keyed else rule)


def causes(gt, parsed, contents, keep):
    """Lines GA misses, by mechanism. A split line is in a ground-truth template's minority
    parsed template, which differs from the majority one in token count (`length`), else in
    its first token (`first-token`: ograph's Drain buckets by the first token as written), else
    elsewhere (`other`). A merged line is in a parsed template's minority ground-truth template;
    it is `mask` when both ground-truth templates align token for token with their messages
    and differ at a position whose message tokens ograph masks in both (`user=5` vs `size=5`:
    the masking erased a difference the ground truth keeps), else `masked-similarity` when the
    two messages agree on fewer than half their positions counting words alone and on at least
    half once tokens masked in both count as agreeing (ograph's Drain counts a masked position
    as equal; Loghub's Drain skips `<*>` when it scores similarity), else `generalise` (Drain's
    similarity merged lines that differ in words it did not mask)."""
    pair = collections.Counter(zip(gt, parsed))
    first = {}
    for k, key in zip(keep, zip(gt, parsed)):
        first.setdefault(key, contents[k])
    p_of = collections.defaultdict(list)
    g_of = collections.defaultdict(list)
    for (g, p), n in pair.items():
        p_of[g].append((n, p))
        g_of[p].append((n, g))
    out = collections.Counter()
    rules = collections.Counter()
    mask_examples = []
    for g, ps in p_of.items():
        if len(ps) < 2:
            continue
        _, maj = max(ps)
        mt = maj.split()
        for n, p in ps:
            if p == maj:
                continue
            pt = p.split()
            kind = "length" if len(pt) != len(mt) else "first-token" if pt[:1] != mt[:1] else "other"
            out["split:" + kind] += n
    for p, gs in g_of.items():
        if len(gs) < 2:
            continue
        _, maj = max(gs)
        a = first[(maj, p)].split()
        for n, g in gs:
            if g == maj:
                continue
            b = first[(g, p)].split()
            ga, gb = maj.split(), g.split()
            aligned = len(ga) == len(a) and len(gb) == len(b) and len(a) == len(b)
            hits = [(x, y, mask_rule(x)) for x, y, s, t in zip(a, b, ga, gb)
                    if aligned and s != t and mask_rule(x) and mask_rule(y)]
            if hits:
                out["merge:mask"] += n
                for x, y, r in hits[:1]:
                    rules[r] += n
                    mask_examples.append((n, p, maj, g, x, y, r))
            else:
                words = sum(1 for x, y in zip(a, b) if x == y and not mask_rule(x))
                masked = sum(1 for x, y in zip(a, b) if mask_rule(x) and mask_rule(y))
                by_mask = len(a) == len(b) and words * 2 < len(a) <= (words + masked) * 2
                out["merge:masked-similarity" if by_mask else "merge:generalise"] += n
    total = len(gt)
    mask_examples.sort(reverse=True)
    return ({k: v / total for k, v in out.items()}, {r: v / total for r, v in rules.items()},
            mask_examples[:6])


def write_examples(path, gt, parsed, contents, keep):
    """The largest merges and splits, each with its line counts and one raw message apiece."""
    pair = collections.Counter(zip(gt, parsed))
    first = {}
    for k, key in zip(keep, zip(gt, parsed)):
        first.setdefault(key, contents[k])
    gt_of = collections.defaultdict(list)
    p_of = collections.defaultdict(list)
    for (g, p), n in pair.items():
        gt_of[p].append((n, g))
        p_of[g].append((n, p))
    with open(path, "w", encoding="utf-8") as f:
        f.write("MERGED: one parsed template, several ground-truth templates\n")
        for p, gs in sorted(gt_of.items(), key=lambda x: -sum(n for n, _ in x[1])):
            if len(gs) < 2:
                continue
            f.write(f"\n{sum(n for n, _ in gs)}\tPARSED\t{p}\n")
            for n, g in sorted(gs, reverse=True)[:8]:
                f.write(f"  {n}\tGT\t{g}\n  \tMSG\t{first[(g, p)]}\n")
        f.write("\nSPLIT: one ground-truth template, several parsed templates\n")
        for g, ps in sorted(p_of.items(), key=lambda x: -sum(n for n, _ in x[1])):
            if len(ps) < 2:
                continue
            f.write(f"\n{sum(n for n, _ in ps)}\tGT\t{g}\t({len(ps)} parsed)\n")
            for n, p in sorted(ps, reverse=True)[:8]:
                f.write(f"  {n}\tPARSED\t{p}\n  \tMSG\t{first[(g, p)]}\n")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--data", required=True)
    ap.add_argument("--datasets", default=",".join(DATASETS))
    ap.add_argument("--examples")
    ap.add_argument("--json")
    ap.add_argument("--equal-words", action="store_true")
    args = ap.parse_args()
    cmd = [args.bin] + (["--equal-words"] if args.equal_words else [])
    if args.examples:
        os.makedirs(args.examples, exist_ok=True)
    rows = []
    cols = ["GA", "FGA", "PA", "FTA", "PA_tok", "GA_id", "FGA_id", "merged_lines", "split_lines"]
    print("dataset\tlines\tgt_tpl\tparsed_tpl\t" + "\t".join(cols), flush=True)
    for name in args.datasets.split(","):
        r = run_dataset(name, args.data, cmd, args.examples)
        rows.append(r)
        print(f"{name}\t{r['lines']}\t{r['gt_templates']}\t{r['parsed_templates']}\t"
              + "\t".join(f"{r[c]:.3f}" for c in cols), flush=True)
    avg = {c: sum(r[c] for r in rows) / len(rows) for c in cols}
    print("Average\t\t\t\t" + "\t".join(f"{avg[c]:.3f}" for c in cols))
    kinds = ["split:first-token", "split:length", "split:other", "merge:mask", "merge:masked-similarity",
             "merge:generalise"]
    print("\nShare of lines by cause\ndataset\t" + "\t".join(kinds) + "\tmask rules")
    for r in rows:
        rules = ", ".join(f"{k} {v:.4f}" for k, v in sorted(r["mask_rules"].items(), key=lambda x: -x[1]))
        print(r["dataset"] + "\t" + "\t".join(f"{r['causes'].get(k, 0):.4f}" for k in kinds) + "\t" + rules)
    for r in rows:
        for n, p, a, b, x, y, rule in r["mask_examples"][:3]:
            print(f"\nMASK MERGE {r['dataset']} {n} lines, rule {rule}: {x!r} vs {y!r}\n  parsed {p}\n  gt     {a}\n  gt     {b}")
    if args.json:
        with open(args.json, "w") as f:
            json.dump({"datasets": rows, "average": avg}, f, indent=1)


if __name__ == "__main__":
    main()
