---
name: ograph
description: Investigate an incident with ograph, the observability knowledge graph. Use when asked why an incident happened, what changed before it, what a failure affects, whether it happened before, or what news touches our vendors, in a directory with .ograph/.
---

# Investigating with ograph

ograph holds harvested facts (catalog, dependencies, deployments, config changes, alerts,
incidents, log and metric anomalies, slow and failed traces, chat threads, news) and pointers
back to the raw records. Raw logs, metrics and traces stay in their own systems.

Work in this order and cite what each step returned:

1. `ograph_before {incident}`: the events before the incident on its application and its
   dependencies, newest first. Read the signal types and strengths.
2. `ograph_chains {incident}`: ranked root-cause candidates, each with its chain of evidence.
   A chain is a hypothesis. Say so. Report rank 1 as the strongest candidate unless a fact the
   ranking does not use contradicts it: a verdict, a chat message or operator action, or a
   change that no ranked chain contains. Quote that fact when you leave rank 1. The ranking
   already weighed time, severity and dependencies, so these are not such facts: an event
   earlier or stronger than rank 1's, a rank-1 chain with no links (its root links straight to
   the incident), another order under `rank: propagation`. Nor is a `chronic` event, or an
   application whose only event is one metric anomaly.
3. `ograph_similar {incident}`: past incidents with the same pattern, their accepted causes and
   the mitigations that worked. Prefer a mitigation that worked before.
4. `ograph_blast {app}` for the suspected cause: who else is affected, and which business
   processes.
5. `ograph_why {node}` before you rely on a fact: which harvest asserted it, from which source
   record, and whether a model proposed it (with its confidence).
6. Drill into the raw record named in `source_record` in its own system when you need detail.
7. `ograph_sparql` for anything the verbs do not answer. Each node stores only its most
   specific type, so match `evt:Event` through its subclasses
   (`VALUES ?type { evt:Alert evt:Deployment ... } ?e a ?type`); the error for
   `?e a evt:Event` lists them.

8. `ograph_resolve {mentions}` before you name an application no tool answer showed you.
   `ambiguous` and `unresolved` names are not applications.
9. `ograph_cite_check {text}` on your draft answer. Fix or drop every `stale` or `unknown`
   citation before you answer.

Only call `ograph_verdict` after a person confirms the cause, and pass their evidence.
Never present a chain as a conclusion without that verdict.
