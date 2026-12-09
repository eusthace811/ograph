# ograph

ograph builds an ontology-driven observability knowledge graph and queries it from the command line, in the way Netflix's "Ontology-Driven Observability" describes. It works the same way on a laptop and on a corporate network.

- **Ingest.** It reads your catalog, deployments, config changes, commits, alerts, incidents, logs, metrics, traces, error reports, chat threads (with the operator actions they report) and news.
- **The gateway.** Every proposed fact passes a validation gateway against the ontology before it is stored.
- **The store.** Facts go into a pure-Rust quad store on redb.
- **Questions.** It answers four investigation questions on native indexes.
- **SPARQL and agents.** Everything else is SPARQL, available to people and to agents through pi or MCP.

New here? Start with [`docs/GUIDE.md`](docs/GUIDE.md). For a plain-language tour with diagrams, read [ograph, explained](https://eusthace811.github.io/ograph/). For how it works inside, read [ograph internals](https://eusthace811.github.io/ograph/ograph-internals.html). For the design, the benchmarks and what failed, read the paper, [*Episodes, Not Telemetry: An Open-Source Observability Knowledge Graph for Root-Cause Analysis, and Where It Fails*](https://eusthace811.github.io/ograph/ograph-paper.pdf) (DOI [10.5281/zenodo.25025793](https://doi.org/10.5281/zenodo.25025793), source in [`paper/`](paper/)). Agents use the skill in [`skills/ograph/`](skills/ograph/SKILL.md).

Install a prebuilt release on Linux, macOS or Windows (Git Bash). It also installs `ogrep` 0.3+, which ograph needs on `PATH`:

```sh
curl -fsSL https://raw.githubusercontent.com/eusthace811/ograph/main/install.sh | sh
```

Or build from source, where downloaded executables are not allowed. That needs Rust 1.90+ and `ogrep` (`cargo install --locked --git https://github.com/eusthace811/ogrep ogrep-cli`):

```sh
./x doctor          # checks cargo, the crate registry (Artifactory on a corporate network) and ogrep
./x install         # ~/.cargo/bin/ograph, or ~/bin/ograph.exe on Windows
./x install-skill   # the agent skill, into ~/.claude/skills and ~/.agents/skills
./x install-hook    # optional: a Claude Code session-start line when the graph is stale
```

```sh
ograph init
ograph harvest                     # one named graph per source file, then correlation
ograph before INC-5377             # 1. which recent events could explain this incident
ograph chains INC-5377             #    ranked root-cause candidates with their evidence chains
ograph blast ledger-db             # 2. which services and business processes this affects
ograph similar INC-5377            # 3. past incidents like this one, their causes and mitigations
ograph news                        # 4. news touching the vendors our applications use
ograph code INC-5377               # with a code source: the lines, commits and files behind it
ograph suspects INC-5377           # likely causes from dependencies and recent commits
ograph why id:inc/inc-4120         # provenance of every fact about a node
ograph changes --since 2d          # what the sources state differently now than two days ago
ograph chains INC-5377 --known-at 2d   # the answer the store gave then; also on before, blast, sparql
ograph chains INC-5377 --since 2d      # which source files moved the ranking since then
ograph uses alerts.json            # the facts, chains and verdicts a source file feeds
ograph blast ledger-db --at INC-5377   # only through dependencies that held when it opened
ograph verdict id:chain/inc-4120-1 accept --evidence PM-4120 --by oncall   # the chain ranked 1 now
ograph sparql 'SELECT ?app WHERE { ?app ops:dependsOn+ id:app\/ledger-db }'
ograph lab                         # one HTML page over the whole graph
```

## How it works

- **Raw telemetry stays in its own systems.** ograph keeps only episodes, such as "a burst of this log template" or "this metric left its band", with a pointer back to the first raw record. It does not keep every line, point or span. On one RCAEval case that is 370 quads instead of 3.9 million, and it ranks root causes better (0.93 top-1, against 0.63 for a fixed-window mean-shift ranking written in SPARQL; see `docs/EVIDENCE.md`).
- **The gateway owns every write.** Enrichers propose facts. The gateway checks:
  - IRIs, and catalog membership with fuzzy matching that refuses near-twins such as `-uk` against `-eu` and variants such as `-canary`;
  - closed vocabularies, model confidence and evidence;
  - incremental SHACL on the nodes the batch touches.

  Rejected facts are kept in a quarantine graph with their reason.
- **Each source file is one named graph.** Incidents share one, so an incident's fields merge across files. Re-harvesting writes only the difference.
- **The questions run on native indexes.** A per-application time index answers "what happened before", and the dependency index answers "what does this affect". SPARQL, through Oxigraph's `spareval`, covers everything else.
- **Correlation follows Netflix's published rule.** Known causal pairs carry a 0.9 prior. Other pairs score `time_proximity * 0.6 + severity * 0.4`, and chains under 0.6 are discarded. The window is 30 minutes. A chain is a hypothesis until someone records a verdict.
- **A cascade ranks under its start.** A known pair holds only within one application, and an application ranks above the applications its chain `explains`: those whose own chains are a later part of its cascade. `own_degradation = false` restores the earlier ranking.
- **Background is marked, not hidden.** An event whose series fired at least twice in the 30 minutes before the incident carries `chronic`, as likely background, in `before`, `chains`, `why`, the lab and the MCP tools. The mark changes no rank.
- **Dependencies have dates.** ogrep dates each dependency by the catalog commit that added it (`ops:validFrom`). Correlation does not follow one added after an incident opened, and lists it under `withheld`.
- **A model proposes, and data confirms.** A model-proposed dependency needs a catalog or trace edge behind it. A thread label needs a quote from the thread, or it becomes UNKNOWN. Aliases come only from phrases that state them outright.
- **Models run through `pi`.** ograph holds no credentials. Answers are cached by content hash, so a re-harvest makes no model calls.

## Results

| Check | Result |
|---|---|
| Root cause on RCAEval RE2-OB (90 labeled failures), held-out reps | AC@1 0.93, AC@3 0.98, Avg@5 0.97 (network loss 0.80, delay 0.87). The published numbers are TORAI 0.83/0.95/0.93, CIRCA 0.67/0.89/0.85 and BARO 0.67/0.82/0.80 |
| Root cause on two RCAEval applications never tuned on, all 90 cases each (`docs/evidence/rcaeval-more.txt`) | Sock Shop (RE2-SS) AC@1 0.84, AC@3 0.98, Avg@5 0.95, against published TORAI 0.84/0.96/0.94 and CIRCA 0.74/0.92/0.90. Train Ticket (RE2-TT) AC@1 0.74, AC@3 0.89, Avg@5 0.87 (0.61 / 0.84 / 0.82 before the gateway tie-break, `docs/evidence/precision/gateway.txt`), against published TORAI 0.77/0.92/0.89 and BARO 0.67/0.82/0.80 |
| Root cause on five RCAEval suites no build had scored, 435 cases (`docs/evidence/precision.txt`) | AC@1 / AC@3 / Avg@5: RE1-OB 0.83 / 0.97 / 0.93, RE1-SS 0.92 / 1.00 / 0.98, RE1-TT 0.63 / 0.89 / 0.82 with the gateway tie-break, 0.62 / 0.88 / 0.81 before it (metrics only, 125 cases each); RE3-SS 0.80 / 0.97 / 0.94, RE3-TT 0.67 / 0.87 / 0.84 (code-level faults, 30 each) |
| Root cause on ITBench-Lite SRE, 33 scenarios on the OpenTelemetry demo (`docs/evidence/precision/itbench.txt`) | AC@1 0.06, AC@3 0.12 with the incident opened at the first alert, about chance (0.05 for 21 services): the first alerts are background ones that precede the fault. Opened when the snapshot ends, 0.12 / 0.33 (chain) and 0.18 / 0.48 (propagation) |
| Log templates on Loghub-2.0, 14 datasets, 50 M lines (`docs/evidence/precision/loghub.txt`) | GA 0.776, FGA 0.759, PA 0.437, FTA 0.415, against the published per-dataset-tuned Drain 0.843 / 0.554 / 0.468 / 0.282 |
| Root cause on OpenRCA, 335 failures in four systems (`docs/evidence/precision/openrca.txt`) | Chain AC@1 Bank 0.20, Telecom 0.04, Market cloudbed-1 0.03, cloudbed-2 0.10 (uniform guess 0.02 to 0.06). Rank 1 ties on score in 44% to 96% of cases and the earliest onset wins, often far before the failure |
| Root cause on SREGym, 9 live problems on hotel-reservation in a local kind cluster (`docs/evidence/precision/sregym.txt`) | Chain AC@1 0.43, AC@3 0.57 on 7 faults (uniform guess 0.06). On both no-fault runs rank 1 still claims a cause at 0.88 to 0.90 confidence, as high as on real faults |
| Chain rank 1 on a fresh 150-case distractor suite (`examples/distractors`) | 143/150 with `own_degradation`, against 114/150 without: 29 better and 0 worse (p = 3.7e-09). RCAEval rank 1 identical on 90 of 90 |
| An agent with ograph's MCP tools on Haiku, 55 held-out RCAEval cases, 3 runs each | 127/165 (0.77) with `chronic` marking, against 56/165 (0.34) without; better on 36 cases, worse on 2 |
| Similar past incident shares the root cause | 0.92 top-1 (82 of 89) and 0.98 on the held-out reps (59 of 60), 0.94 top-3, against about 0.20 by chance |
| SPARQL correctness against Oxigraph in memory | 0 mismatches over 41 queries on 3.5 M quads |
| W2, the 10 minutes before an incident | 0.003 ms native, 0.16 ms SPARQL, 0.10 ms Oxigraph |
| W3, blast radius of the hub application | 15 ms native, 18 ms SPARQL, 137 ms Oxigraph |
| SHACL Core, W3C test suite | 98 of 98 |
| Gateway, 18 kinds of bad write plus a broken model | 0 invalid facts committed, every rejection quarantined with a reason |
| Model-proposed dependencies | Committed only when a catalog or trace edge backs them. Co-occurring events were tested as support and rejected: 0.18 precision against a 0.14 base rate |
| Thread classifier on 16 labeled threads | 16 of 16 in the recorded gate run, up from 13; uncached reruns scored 15 or 16, and their logs are not checked in. It quotes the cause or answers UNKNOWN; voting across samples or models did not help |
| Ontology coverage on 10 held-out questions | 6, 6, 6 and 5 of 6 covered and 4 of 4 gaps in four runs, up from 3 or 4 covered |
| Aliases from runbooks | 3 of 3 stated aliases, 0 of 6 decoys |
| Misspelled names in SPARQL | Rejected with the nearest declared name; 0 false rejections over every stored predicate and class. A superclass such as `evt:Event`, which no node stores, is rejected with its subclasses |
| Build | Pure Rust: no `cc`, `cmake` or `bindgen`, and a clean CLI build takes 8 s |

Every number comes from a script in `scripts/eval/` or a binary in `ograph-bench/`, with its output in `docs/evidence/`. `docs/EVIDENCE.md` explains each one, and `docs/PLAN.md` records the decisions.

## Layout

| Path | What it holds |
|---|---|
| `ograph-core/` | The store, SPARQL adapter, ontology, SHACL, gateway, enrichers, correlation, queries, serve and lab |
| `ograph-cli/` | The `ograph` binary |
| `ograph-bench/` | `store_bench`, `gateway_eval`, `confirm_eval`, `shacl_case`, `purekg_bench` and `profile_query` |
| `ontology/` | `ograph.ttl` (classes, properties, closed vocabularies with definitions) and `shapes.ttl` |
| `scripts/eval/` | The RCAEval export and scoring, the similar-incident eval, the model, alias and coverage gates, and the SHACL suite runner. `agent_rca_eval.py` runs agents on labeled incidents in pi or, with `--runner claude`, in headless Claude Code; `distractor_eval.py` runs and scores the distractor suite; `misled_by.py` finds the tool output that first showed each wrong answer |
| `skills/ograph/` | The agent skill: `SKILL.md` and task references (investigation, verdicts, SPARQL, sources, data quality, serving, ontology) |
| `scripts/agent/` | The pi extension, its tool instructions, the installer and the contract test |
| `examples/demo/` | A deterministic demo company for the four questions |
| `examples/distractors/` | `generate.py` writes 35 labeled incidents, each with one planted distractor: a chronic series, a deploy on a healthy service, an early downstream alert, a sparse series, or precedents with another root |
