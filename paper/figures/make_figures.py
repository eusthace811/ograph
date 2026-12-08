"""Figures for the ograph paper.

Every number below is copied from a file under docs/evidence/ (named next to it), so the
figures can be checked against the record. Run with a Python that has matplotlib:
    python paper/figures/make_figures.py LAB_SCREENSHOT.png

Style follows the project site (docs/ograph-internals.html): one accent blue for ograph, greys
for everything else, orange only for a failure, labels written next to what they name, no
legend where a direct label fits, and no text placed on a mark.
"""
import sys
from pathlib import Path

import matplotlib
import matplotlib.ticker

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
from matplotlib.colors import LinearSegmentedColormap

OUT = Path(__file__).parent
plt.rcParams.update({
    "font.family": "sans-serif",
    "font.sans-serif": ["Helvetica Neue", "Helvetica", "Arial", "DejaVu Sans"],
    "font.size": 7.5,
    "axes.titlesize": 8,
    "axes.titleweight": "bold",
    "axes.titlepad": 8,
    "axes.labelsize": 7.5,
    "axes.labelcolor": "#3a3a3c",
    "axes.edgecolor": "#8e8e93",
    "axes.linewidth": 0.6,
    "legend.fontsize": 7,
    "xtick.labelsize": 7,
    "ytick.labelsize": 7,
    "xtick.color": "#3a3a3c",
    "ytick.color": "#3a3a3c",
    "xtick.major.size": 0,
    "ytick.major.size": 0,
    "axes.spines.top": False,
    "axes.spines.right": False,
    "axes.grid": False,
    "axes.axisbelow": True,
    "pdf.fonttype": 42,
})
INK = "#1d1d1f"
INK2 = "#48484a"
ACC = "#0071e3"      # ograph
ACC2 = "#7fb6f2"     # ograph, secondary measure
ACC3 = "#c9e0fa"     # ograph, before a change
G1 = "#636366"       # other system / reference
G2 = "#aeaeb2"
G3 = "#d8d8dc"
BAD = "#e8590c"      # a failure
GRID = "#ececf0"
W1 = 3.35   # one column of a two-column page, inches
W2 = 6.9    # full width


def ygrid(ax):
    ax.yaxis.grid(True, color=GRID, lw=0.6)


def xgrid(ax):
    ax.xaxis.grid(True, color=GRID, lw=0.6)
    ax.spines["left"].set_visible(False)


def title(ax, t):
    ax.set_title(t, loc="left", color=INK)


def save(fig, name):
    fig.savefig(OUT / f"{name}.pdf", bbox_inches="tight", pad_inches=0.03)
    plt.close(fig)


# ---------------------------------------------------------------------------------------------
# 1. RCAEval, nine suites (docs/evidence/precision.txt baseline table; precision/gateway.txt for
#    the TT rows with the wide-entry tie-break that now ships; README Results).
def rcaeval_suites():
    suites = ["RE1-OB", "RE2-OB", "RE3-OB", "RE1-SS", "RE2-SS", "RE3-SS", "RE1-TT", "RE2-TT", "RE3-TT"]
    n = [125, 90, 30, 125, 90, 30, 125, 90, 30]
    ac1 = [0.83, 0.93, 0.77, 0.92, 0.84, 0.80, 0.62, 0.74, 0.67]  # fresh suites at frozen defaults (precision.txt:50-62)
    ac3 = [0.97, 0.99, 0.97, 1.00, 0.98, 0.97, 0.88, 0.89, 0.87]
    # Published AC@1 (TORAI Tables 2-4; RCAEval Table 6) where a row exists.
    pub = {"RE2-OB": [("TORAI", 0.83), ("CIRCA", 0.67), ("BARO", 0.67)],
           "RE2-SS": [("TORAI", 0.84), ("CIRCA", 0.74)],
           "RE2-TT": [("TORAI", 0.77), ("BARO", 0.67)]}
    fresh = {"RE1-OB", "RE1-SS", "RE1-TT", "RE3-SS", "RE3-TT"}
    marker = {"TORAI": ("-", INK), "CIRCA": ("--", BAD), "BARO": (":", INK)}

    fig, ax = plt.subplots(figsize=(W2, 2.3))
    x = np.arange(len(suites), dtype=float)
    w = 0.3
    ax.bar(x - w / 2, ac1, w, color=ACC, label="ograph AC@1")
    ax.bar(x + w / 2, ac3, w, color=ACC2, label="ograph AC@3")
    for i, s in enumerate(suites):
        # value inside the bar's foot, so no published marker can sit on it
        ax.text(x[i] - w / 2, 0.035, f"{ac1[i]:.2f}", ha="center", va="bottom", fontsize=6.3,
                color="white", rotation=90)
        for name, v in pub.get(s, []):
            ls, c = marker[name]
            ax.plot([x[i] - w * 1.05, x[i] + w * 0.05], [v, v], ls=ls, color=c, lw=1.3, zorder=5)
    for name, (ls, c) in marker.items():
        ax.plot([], [], ls=ls, color=c, lw=1.3, label=f"{name} AC@1 (published)")
    labels = [f"{s}{'*' if s in fresh else ''}\nn={k}" for s, k in zip(suites, n)]
    ax.set_xticks(x, labels)
    ax.set_ylim(0, 1.0)
    ax.set_xlim(-0.75, len(suites) - 0.4)
    ax.set_ylabel("accuracy")
    ygrid(ax)
    for b in (2.5, 5.5):
        ax.axvline(b, color=G3, lw=0.8)
    for xc, t in ((1, "Online Boutique"), (4, "Sock Shop"), (7, "Train Ticket")):
        ax.text(xc, 1.03, t, ha="center", fontsize=7.2, color=INK2)
    ax.legend(ncol=5, loc="upper center", bbox_to_anchor=(0.5, -0.24), frameon=False,
              handlelength=1.2, columnspacing=1.4)
    save(fig, "rcaeval_suites")


# ---------------------------------------------------------------------------------------------
# 2. Window and ablations (docs/evidence/rcaeval-lag.txt as summarised in EVIDENCE.md Phase 5;
#    ablations: EVIDENCE.md Phase 5 and the internals page, Figure 13).
def window_and_ablations():
    fig, (a, b) = plt.subplots(1, 2, figsize=(W2, 2.05), gridspec_kw={"width_ratios": [1, 1.2]})
    lag = [120, 300, 600, 900]
    acc30 = [0.87, 0.87, 0.79, 0.78]
    a.plot(lag, acc30, "-o", color=ACC, ms=3.5, lw=1.4)
    for xx, v in zip(lag, acc30):
        a.text(xx, v + 0.05, f"{v:.2f}", ha="center", fontsize=6.5, color=ACC)
    a.text(150, 0.66, "30-minute window (shipped)", fontsize=6.8, color=ACC)
    a.scatter([600], [0.11], marker="o", s=22, color=BAD, zorder=5)
    a.text(570, 0.11, "10-minute window: 0.11", ha="right", va="center", fontsize=6.8, color=BAD)
    a.set_xlabel("delay from fault to incident opening (s)")
    a.set_ylabel("chain AC@1 on RE2-OB")
    a.set_ylim(0, 1.05)
    a.set_xlim(60, 960)
    a.set_xticks(lag)
    ygrid(a)
    title(a, "(a) Window against detection delay")

    names = ["chain ranking (default)", "propagation, metrics only*", "propagation, edges kept*",
             "propagation, edges ignored*"]
    vals = [0.93, 0.86, 0.84, 0.79]  # * earlier build (EVIDENCE.md:123-124)
    cols = [ACC, G2, G2, G1]
    y = np.arange(len(names))[::-1]
    b.barh(y, vals, color=cols, height=0.6)
    for yy, v in zip(y, vals):
        b.text(v + 0.006, yy, f"{v:.2f}", va="center", fontsize=6.8, color=INK)
    b.set_yticks(y, names)
    b.set_xlim(0.5, 1.0)
    b.set_xlabel("AC@1 on the 90 RE2-OB cases")
    xgrid(b)
    title(b, "(b) Ablations")
    fig.tight_layout(w_pad=2.5)
    save(fig, "window_ablations")


# ---------------------------------------------------------------------------------------------
# 3. Pure knowledge graph vs. episodes (docs/evidence/purekg.txt, EVIDENCE.md "Why not a pure KG").
def purekg():
    rows = [("quads", 3_924_039, 370),
            ("store (MiB)", 1088, 0.52),
            ("ingest (s)", 15.9, 0.23),
            ("records, last 10 min", 279_168, 12),
            ("text, last 10 min (KiB)", 5.5 * 1024, 2.6),
            ("query time (ms)", 387, 0.07)]
    fig, ax = plt.subplots(figsize=(W1, 2.3))
    y = np.arange(len(rows))[::-1]
    pk = [r[1] for r in rows]
    og = [r[2] for r in rows]
    ax.barh(y + 0.19, pk, 0.36, color=G2, label="raw telemetry as RDF")
    ax.barh(y - 0.19, og, 0.36, color=ACC, label="ograph episodes")
    ax.set_xscale("log")
    ax.set_yticks(y, [r[0] for r in rows])
    for yy, p, o in zip(y, pk, og):
        ax.text(p * 1.6, yy + 0.19, f"{p/o:,.0f}× more", va="center", fontsize=6.3, color=G1)
    ax.set_xlim(0.03, 1e9)
    ax.set_xlabel("value, log scale (one RCAEval case: 24 min, 11 services)")
    xgrid(ax)
    ax.legend(loc="lower center", bbox_to_anchor=(0.45, 1.0), frameon=False, ncol=2,
              handlelength=1.2)
    save(fig, "purekg")


# ---------------------------------------------------------------------------------------------
# 4. Store latency, 3.52 M quads (docs/EVIDENCE.md:31-36, Phase 2 summary; docs/PLAN.md measured results).
def store_latency():
    engines = ["ograph native", "ograph SPARQL", "Oxigraph (memory)", "Apache AGE", "HugeGraph"]
    # Phase 2 store (EVIDENCE.md:31-36) for ograph and Oxigraph; spike medians (PLAN.md) for AGE and
    # HugeGraph, which were measured only in the spike, midpoint of the reported range.
    w1 = [7.7, 10.2, 5.7, (3.6 + 5.1) / 2, (6.4 + 12.5) / 2]
    w2 = [0.003, 0.16, 0.10, (0.28 + 0.33) / 2, (0.80 + 1.47) / 2]
    w3 = [15.1, 17.8, 136.6, 28, (61 + 64) / 2]
    cols = [ACC, ACC2, G1, G2, G3]
    fig, ax = plt.subplots(figsize=(W1, 2.15))
    x = np.arange(3)
    w = 0.15
    for i, (e, c) in enumerate(zip(engines, cols)):
        vals = [w1[i], w2[i], w3[i]]
        ax.bar(x + (i - 2) * w, vals, w * 0.92, color=c, label=e)
    ax.set_yscale("log")
    ax.set_ylim(1e-3, 400)
    ax.annotate("3 µs", (1 - 2 * w, 0.003), xytext=(1 - 2 * w, 0.02), ha="center", fontsize=6.3,
                color=ACC, arrowprops=dict(arrowstyle="-", lw=0.5, color=ACC))
    ax.set_xticks(x, ["W1 filter join\n1,938 rows", "W2 10 min before\nan incident", "W3 blast radius\n19,999 rows"])
    ax.set_ylabel("warm median (ms, log scale)")
    ygrid(ax)
    ax.legend(ncol=3, frameon=False, loc="upper center", bbox_to_anchor=(0.45, -0.25),
              handlelength=1.0, columnspacing=1.0)
    save(fig, "store_latency")


# ---------------------------------------------------------------------------------------------
# 5. External benchmarks against chance (precision/itbench.txt, openrca.txt via README Results,
#    sregym.txt, gateway.txt for Telecom after the wide-entry tie-break).
def external():
    rows = [("RCAEval RE2-OB", 0.93, 0.09),
            ("SREGym (7 live faults)", 0.43, 0.06),
            ("OpenRCA Bank", 0.20, 0.06),          # uniform guess per system: precision/openrca.txt:120
            ("OpenRCA Telecom", 0.14, 0.02),
            ("OpenRCA Market cb-1", 0.03, 0.02),
            ("OpenRCA Market cb-2", 0.10, 0.02),
            ("ITBench, at first alert", 0.06, 0.05),
            ("ITBench, at snapshot end", 0.12, 0.05)]
    fig, ax = plt.subplots(figsize=(W1, 2.25))
    y = np.arange(len(rows))[::-1]
    v = [r[1] for r in rows]
    ax.barh(y, v, color=ACC, height=0.56, zorder=1)
    for yy, r in zip(y, rows):
        if r[2] is not None:
            ax.plot([r[2], r[2]], [yy - 0.4, yy + 0.4], color=INK, lw=1.1, zorder=3)
        ax.text(max(r[1], r[2] or 0) + 0.02, yy, f"{r[1]:.2f}", va="center", fontsize=6.8, color=INK)
    ax.set_yticks(y, [r[0] for r in rows])
    ax.set_xlim(0, 1)
    ax.set_xlabel("chain AC@1")
    xgrid(ax)
    ax.plot([], [], color=INK, lw=1.1, label="uniform guess")
    ax.legend(loc="lower right", frameon=False, handlelength=1.2)
    save(fig, "external")


# ---------------------------------------------------------------------------------------------
# 6. Agents (EVIDENCE.md lane T chronic-signals; rank1-guidance.txt; lane F agent-rca.txt).
def agents():
    fig, (a, b) = plt.subplots(1, 2, figsize=(W2, 2.15), gridspec_kw={"width_ratios": [1.1, 1]})
    # (a) phase 12 lane F, gpt-5.6-terra, one run, RCAEval sample.
    arms = ["chains\nrank 1", "agent,\nraw files", "agent,\nMCP tools", "agent,\nskill + shell"]
    acc = [29 / 30, 19 / 22, 18 / 26, 15 / 25]
    tok = [0, 225_366, 22_574, 85_169]
    cols = [G1, G2, ACC, ACC2]
    a.bar(range(4), acc, color=cols, width=0.6)
    for i, (v, t) in enumerate(zip(acc, tok)):
        a.text(i, v + 0.025, f"{v:.2f}", ha="center", fontsize=7, color=INK)
        a.text(i, 0.04, f"{t/1000:.0f}K\ntokens" if t else "no\nmodel", ha="center", fontsize=6.2,
               color="white" if cols[i] in (G1, ACC) else INK)
    a.set_xticks(range(4), arms)
    a.set_ylim(0, 1.08)
    a.set_ylabel("AC@1")
    ygrid(a)
    title(a, "(a) First study: agents below the ranking they read")

    # (b) Haiku, MCP arm; chronic marking (lane T, held-out 55 x 3) and rank-1 guidance
    # (rank1-guidance.txt, pooled RCAEval reps 2-3 + distractors seed 31415).
    labels = ["chronic marks\n165 held-out runs", "rank-1 guidance\n420 pooled runs"]
    before = [56 / 165, 0.798]
    after = [127 / 165, 0.914]
    x = np.arange(2)
    b.bar(x - 0.17, before, 0.32, color=ACC3, label="before")
    b.bar(x + 0.17, after, 0.32, color=ACC, label="after")
    for i in range(2):
        b.text(x[i] - 0.17, before[i] - 0.03, f"{before[i]:.2f}", ha="center", va="top", fontsize=7, color=INK)
        b.text(x[i] + 0.17, after[i] - 0.03, f"{after[i]:.2f}", ha="center", va="top", fontsize=7, color="white")
    b.plot([0.68, 1.36], [0.948, 0.948], "--", color=INK, lw=0.8)
    b.text(1.39, 0.948, "ranking\nalone 0.95", va="center", fontsize=6.3, color=INK)
    b.set_xticks(x, labels)
    b.set_ylim(0, 1.08)
    b.set_xlim(-0.5, 1.85)
    ygrid(b)
    b.legend(frameon=False, loc="upper left", handlelength=1.0)
    title(b, "(b) Claude Haiku with MCP tools, two gated fixes")
    fig.tight_layout(w_pad=2.5)
    save(fig, "agents")


# ---------------------------------------------------------------------------------------------
# 7. Distractor suite heatmap (EVIDENCE.md lane U baseline at 74b3696, Haiku, 3 runs).
def distractors():
    arms = ["agent, MCP tools", "agent, skill", "agent, raw files", "chains rank 1"]
    types = ["all", "chronic", "deploy", "alert", "sparse", "precedent"]
    m = np.array([[0.60, 0.19, 0.81, 1.00, 0.00, 1.00],
                  [0.92, 0.70, 1.00, 1.00, 0.90, 1.00],
                  [0.94, 0.90, 1.00, 1.00, 0.81, 1.00],
                  [0.69, 0.86, 0.57, 0.71, 0.57, 0.71]])
    cmap = LinearSegmentedColormap.from_list("acc", ["#ffffff", ACC3, ACC2, ACC])
    fig, ax = plt.subplots(figsize=(W1, 1.6))
    ax.imshow(m, cmap=cmap, vmin=0, vmax=1, aspect="auto")
    ax.set_xticks(range(len(types)), types)
    ax.xaxis.tick_top()
    ax.set_yticks(range(len(arms)), arms)
    for i in range(m.shape[0]):
        for j in range(m.shape[1]):
            ax.text(j, i, f"{m[i, j]:.2f}", ha="center", va="center", fontsize=6.8,
                    color="white" if m[i, j] > 0.75 else INK)
    ax.set_xticks(np.arange(-0.5, len(types)), minor=True)
    ax.set_yticks(np.arange(-0.5, len(arms)), minor=True)
    ax.grid(which="minor", color="white", lw=1.5)
    ax.tick_params(which="both", length=0)
    for s in ax.spines.values():
        s.set_visible(False)
    save(fig, "distractors")


# ---------------------------------------------------------------------------------------------
# 8. Investigation memory (similar-eval.txt; EVIDENCE.md Phase 5; internals Figure 14).
def similar():
    names = ["chance", "signature keeps max strength", "signature sums strengths (shipped)",
             "ceiling: an earlier same-root\nincident exists"]
    vals = [0.20, 66 / 89, 82 / 89, 85 / 89]
    cols = [G2, ACC3, ACC, G3]
    fig, ax = plt.subplots(figsize=(W1, 1.55))
    y = np.arange(4)[::-1]
    ax.barh(y, vals, color=cols, height=0.58)
    for yy, v, t in zip(y, vals, ["0.20", "0.74  (66/89)", "0.92  (82/89)", "0.96  (85/89)"]):
        ax.text(v + 0.015, yy, t, va="center", fontsize=6.8, color=INK)
    ax.set_yticks(y, names)
    ax.set_xlim(0, 1.25)
    ax.set_xticks([0, 0.25, 0.5, 0.75, 1.0])
    ax.set_xlabel("top-1 similar incident has the same root cause (RE2-OB)")
    xgrid(ax)
    save(fig, "similar")


# ---------------------------------------------------------------------------------------------
# 9. Loghub-2.0 (precision/loghub.txt results table, ograph default Drain vs. published Drain).
def loghub():
    d = ["Hadoop", "HDFS", "OpenStack", "Spark", "Zookeeper", "BGL", "HPC", "Thunderbird", "Linux", "Mac",
         "Apache", "OpenSSH", "HealthApp", "Proxifier"]
    ga_o = [0.926, 0.999, 0.345, 0.754, 0.994, 0.925, 0.843, 0.812, 0.923, 0.762, 1.000, 0.705, 0.862, 0.015]  # precision/drain/loghub-d3.txt (shipped)
    ga_d = [0.921, 0.999, 0.752, 0.888, 0.994, 0.919, 0.793, 0.831, 0.686, 0.761, 1.000, 0.707, 0.862, 0.692]
    fta_o = [0.550, 0.622, 0.214, 0.462, 0.747, 0.259, 0.278, 0.333, 0.447, 0.296, 0.483, 0.500, 0.449, 0.174]
    fta_d = [0.384, 0.609, 0.002, 0.412, 0.614, 0.193, 0.152, 0.071, 0.259, 0.069, 0.517, 0.487, 0.004, 0.176]
    fig, axes = plt.subplots(1, 2, figsize=(W2, 2.45), sharey=True)
    y = np.arange(len(d))[::-1]
    for ax, o, p, t in ((axes[0], ga_o, ga_d, "(a) Grouping accuracy (GA)"),
                        (axes[1], fta_o, fta_d, "(b) Template accuracy F1 (FTA)")):
        for yy, a_, b_ in zip(y, o, p):
            ax.plot([a_, b_], [yy, yy], color=G3, lw=1.6, zorder=1, solid_capstyle="round")
        ax.scatter(p, y, color=G1, s=13, zorder=2, lw=0, label="Drain, published, tuned per dataset")
        ax.scatter(o, y, color=ACC, s=13, zorder=3, lw=0, label="ograph's Drain, one setting")
        ax.set_xlim(-0.03, 1.03)
        xgrid(ax)
        title(ax, t)
    axes[0].set_yticks(y, d)
    h, l = axes[0].get_legend_handles_labels()
    fig.legend(h, l, ncol=2, loc="lower center", bbox_to_anchor=(0.5, -0.04), frameon=False)
    fig.tight_layout(w_pad=1.5, rect=(0, 0.05, 1, 1))
    save(fig, "loghub")


# ---------------------------------------------------------------------------------------------
# 10. Confidence is not a probability (placebo.txt; chain-calibration.txt; precision/ties.txt).
def placebo():
    fig, (a, b) = plt.subplots(1, 2, figsize=(W2, 2.0), gridspec_kw={"width_ratios": [1.15, 1]})
    groups = ["real incidents\n125", "RCAEval placebo\n360", "distractor placebo\n140"]
    ge06 = [125 / 125, 328 / 360, 44 / 140]
    a.bar(range(3), ge06, color=[ACC, BAD, G2], width=0.56)
    for i, v in enumerate(ge06):
        a.text(i, v + 0.025, f"{v:.2f}", ha="center", fontsize=7, color=INK)
    a.set_xticks(range(3), groups)
    a.set_ylim(0, 1.1)
    a.set_ylabel("share with rank 1 ≥ 0.6")
    ygrid(a)
    title(a, "(a) A confident chain when nothing broke")

    labels = ["rank-1 confidence", "fresh_confidence\n(shipped field)"]
    pooled = [0.9534, 0.9610]
    fresh = [0.9730, 0.9837]
    x = np.arange(2)
    b.bar(x - 0.17, pooled, 0.32, color=ACC3, label="pooled: 1,295 fault, 1,102 no-fault")
    b.bar(x + 0.17, fresh, 0.32, color=ACC, label="never-seen part: 525, 602")
    for i in range(2):
        b.text(x[i] - 0.17, pooled[i] + 0.002, f"{pooled[i]:.3f}", ha="center", fontsize=6.5, color=INK)
        b.text(x[i] + 0.17, fresh[i] + 0.002, f"{fresh[i]:.3f}", ha="center", fontsize=6.5, color=INK)
    b.set_ylim(0.93, 1.0)
    b.set_xlim(-0.55, 1.55)
    b.set_xticks(x, labels)
    b.set_ylabel("AUROC, fault vs. no fault")
    ygrid(b)
    b.legend(frameon=False, loc="upper center", bbox_to_anchor=(0.5, -0.3), ncol=2, handlelength=1.0,
             columnspacing=1.0)
    title(b, "(b) Separating fault from no fault")
    fig.tight_layout(w_pad=2.5)
    save(fig, "placebo")


# ---------------------------------------------------------------------------------------------
# 11. Detector: robust z and the strength curve (internals page, Figures 10 and 11; formula in
#     ograph-core/src/enrich/signals.rs).
def strength():
    fig, ax = plt.subplots(figsize=(W1, 1.75))
    z = np.logspace(np.log10(2), np.log10(500), 300)
    s = np.clip((np.log(z) - np.log(5)) / (np.log(200) - np.log(5)), 0, 1)
    ax.plot(z, s, color=ACC, lw=1.6)
    ax.set_xscale("log")
    ax.xaxis.set_minor_locator(matplotlib.ticker.NullLocator())
    zz = 50.98
    ss = (np.log(zz) - np.log(5)) / (np.log(200) - np.log(5))
    ax.scatter([zz], [ss], color=ACC, edgecolor="white", lw=1, zorder=5, s=26)
    ax.annotate(f"ledger-db connections:\nz = 51, strength {ss:.2f}", (zz, ss), xytext=(2.2, 0.98),
                ha="left", va="top", fontsize=6.5, color=INK,
                arrowprops=dict(arrowstyle="-", lw=0.5, color=G1, shrinkB=4))
    ax.text(5, -0.12, "opens at z = 5", ha="center", fontsize=6.2, color=G1)
    ax.text(215, 0.88, "saturates\nat z = 200", ha="left", va="center", fontsize=6.2, color=G1)
    ax.set_ylim(-0.17, 1.15)
    ax.set_yticks([0, 0.5, 1])
    ax.set_xticks([2, 5, 20, 50, 200, 500], ["2", "5", "20", "50", "200", "500"])
    ax.set_xlabel("robust z-score (log scale)")
    ax.set_ylabel("strength")
    save(fig, "strength")


# ---------------------------------------------------------------------------------------------
# 12. Development record: commits per day (git log) and gate outcomes (EVIDENCE.md, precision*).
def timeline():
    days = ["11-23", "11-24", "11-25", "11-26", "11-27", "11-28", "11-29", "11-30"]
    commits = [65, 15, 113, 30, 2, 2, 127, 44]
    fig, (a, b) = plt.subplots(1, 2, figsize=(W2, 1.95), gridspec_kw={"width_ratios": [1.3, 1]})
    a.bar(days, commits, color=ACC, width=0.6)
    for i, v in enumerate(commits):
        a.text(i, v + 3, str(v), ha="center", fontsize=6.8, color=INK)
    marks = {0: "phases 1–9", 2: "phases 10–13", 6: "precision lanes"}
    for i, t in marks.items():
        a.text(i, commits[i] + 17, t, ha="left" if i == 0 else "center", fontsize=6.3, color=G1)
    a.set_ylabel("commits")
    a.set_xlabel("day, November 2026 (398 commits in all)")
    a.set_ylim(0, 175)
    ygrid(a)
    title(a, "(a) Eight days of development")

    outcomes = ["shipped on", "shipped opt-in", "dropped or reverted"]
    counts = [32, 4, 22]
    yy = np.arange(3)[::-1]
    b.barh(yy, counts, color=[ACC, ACC2, G2], height=0.56)
    for y_, v in zip(yy, counts):
        b.text(v + 0.5, y_, str(v), va="center", fontsize=7, color=INK)
    b.set_yticks(yy, outcomes)
    b.set_xlabel("recorded decisions (lanes and arms)")
    b.set_xlim(0, 38)
    xgrid(b)
    title(b, "(b) What the gates decided")
    fig.tight_layout(w_pad=2.5)
    save(fig, "timeline")


def lab(png):
    """Crop a light-mode screenshot of `ograph lab` on the demo (Chrome, 980 px wide, scale 3)
    to the INC-5377 card: candidates and timeline."""
    img = plt.imread(png)
    h, w = img.shape[:2]
    crop = img[int(h * 0.153): int(h * 0.794), int(w * 0.017): int(w * 0.988), :3]
    fig, ax = plt.subplots(figsize=(W2, W2 * crop.shape[0] / crop.shape[1]))
    ax.imshow(crop)
    ax.axis("off")
    fig.subplots_adjust(0, 0, 1, 1)
    fig.savefig(OUT / "lab.png", dpi=300)
    plt.close(fig)


if __name__ == "__main__":
    rcaeval_suites()
    window_and_ablations()
    purekg()
    store_latency()
    external()
    agents()
    distractors()
    similar()
    loghub()
    placebo()
    strength()
    timeline()
    if len(sys.argv) > 1:
        lab(sys.argv[1])
    print("figures written to", OUT)
