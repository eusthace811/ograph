#!/usr/bin/env python3
"""Component and time accuracy of OpenRCA's archived RCA-agent predictions, for comparison with
openrca_onset.py's numbers on ograph.

OpenRCA ships the predictions of its RCA-agent (Claude 3.5 Sonnet) in rca/archive/agent-<system>.csv,
one row per query, each with the agent's JSON answer and the labelled record as `groundtruth`.
Every answer states a component and a time whatever the task asked, so this reads them all:
component (equals the label) and time (within 60 s, OpenRCA's rule), over the queries about one
failure. These are computed here from the archive; they are not numbers the paper reports.

Usage: openrca_archive.py OpenRCA/rca/archive/agent-Bank.csv [...]
"""
import csv, datetime as dt, re, sys

PRED = re.compile(r'"root cause occurrence datetime":\s*"(.*?)".*?"root cause component":\s*"(.*?)"', re.S)
for path in sys.argv[1:]:
    rows = list(csv.DictReader(open(path, newline="")))
    n = comp = when = both = 0
    for r in rows:
        gt = r["groundtruth"]
        comps, times = re.findall(r"component: (\S+)", gt), re.findall(r"datetime: ([\d-]+ [\d:]+)", gt)
        if len(comps) != 1:
            continue
        preds = PRED.findall(r["prediction"] or "")
        n += 1
        if not preds:
            continue
        t, c = preds[0]
        ok_c = c.strip() == comps[0]
        try:
            ok_t = abs((dt.datetime.strptime(t.strip(), "%Y-%m-%d %H:%M:%S") - dt.datetime.strptime(times[0], "%Y-%m-%d %H:%M:%S")).total_seconds()) <= 60
        except ValueError:
            ok_t = False
        comp += ok_c; when += ok_t; both += ok_c and ok_t
    print(f"{path}: {n} single-failure queries of {len(rows)}; component {comp / n:.2f}, time within 60 s {when / n:.2f}, both {both / n:.2f}")
