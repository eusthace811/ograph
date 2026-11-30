//! Kubernetes events: `kubectl get events -o json` (a `List` of `items`), a watch stream
//! (`{"type": "ADDED", "object": {...}}` per line), JSON lines of events, or a tab-separated
//! export with a `Body` column holding one of those per row. Both the core `v1` form
//! (`involvedObject`, `message`, `count`, `firstTimestamp`) and the `events.k8s.io/v1` form
//! (`regarding`, `note`, `deprecatedCount`, `deprecatedFirstTimestamp`) are read.
//!
//! An event object is updated in place while its reason repeats, so the records of one object
//! (one `metadata.uid`) are one event: from its first time to its last, with its highest count.
//! Only warnings become events. Normal events are the pod lifecycle (scheduled, pulled,
//! created, started) and the rollouts the `deployments` source records.

use super::{Ctx, Event, event, json_record_texts, parse_time, read_text, str_field};
use crate::gateway::{Catalog, Resolution};
use crate::model::{Batch, Extraction, known, lit, slug};
use crate::vocab::{evt, ops};
use oxrdf::{Literal, NamedNode};
use std::collections::BTreeMap;
use std::path::Path;

/// The kinds of object whose name leads to the workload, and so to the application, it runs.
/// Chaos experiments, volumes, nodes and the like are left out: they name no workload.
const WORKLOAD_KINDS: [&str; 9] = ["Pod", "ReplicaSet", "Deployment", "StatefulSet", "DaemonSet", "Job", "CronJob", "HorizontalPodAutoscaler", "Service"];

/// Warnings that mean the workload's pods cannot start or keep running. Any other warning,
/// such as a failed probe or a volume mount retried, is about pods that run.
const CANNOT_RUN: [&str; 17] = [
    "BackOff",
    "CrashLoopBackOff",
    "Failed",
    "FailedCreate",
    "FailedScheduling",
    "FailedCreatePodSandBox",
    "FailedPostStartHook",
    "InspectFailed",
    "ErrImagePull",
    "ImagePullBackOff",
    "ErrImageNeverPull",
    "InvalidImageName",
    "OOMKilling",
    "Evicted",
    "Preempted",
    "ProgressDeadlineExceeded",
    "FailedAttachVolume",
];

/// The severity of a warning by its reason.
pub fn severity(reason: &str) -> &'static str {
    if CANNOT_RUN.contains(&reason) { "SEV2" } else { "SEV3" }
}

/// One Kubernetes event object, as its last record states it.
#[derive(Debug, Clone)]
struct K8sEvent {
    record: usize,
    warning: bool,
    reason: String,
    kind: String,
    name: String,
    message: String,
    first: i64,
    last: i64,
    count: i64,
}

/// The pod-name alphabet Kubernetes generates names from (`SafeEncodeString`): no vowels and
/// no 0, 1 or 3, so a generated suffix cannot spell a word.
fn generated(s: &str, len: std::ops::RangeInclusive<usize>) -> bool {
    len.contains(&s.len()) && s.bytes().all(|c| b"bcdfghjklmnpqrstvwxz2456789".contains(&c))
}

/// The workload an object belongs to: a Deployment's pod `name-<template hash>-<5>` and its
/// ReplicaSet `name-<template hash>`, a DaemonSet's or Job's pod `name-<5>` and a StatefulSet's
/// pod `name-<ordinal>` all give `name`. Other kinds are named as they are.
pub fn workload(kind: &str, name: &str) -> String {
    let strip = |n: &str, len: std::ops::RangeInclusive<usize>| n.rsplit_once('-').filter(|(head, tail)| !head.is_empty() && generated(tail, len.clone())).map(|(head, _)| head.to_owned());
    match kind {
        "Pod" => match strip(name, 5..=5) {
            Some(n) => strip(&n, 6..=10).unwrap_or(n),
            None => name.rsplit_once('-').filter(|(h, t)| !h.is_empty() && !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit())).map_or(name, |(h, _)| h).to_owned(),
        },
        "ReplicaSet" => strip(name, 6..=10).unwrap_or_else(|| name.to_owned()),
        _ => name.to_owned(),
    }
}

/// The event objects in one record: a `List`'s items, a watch event's object, or an event.
fn objects(v: serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match v {
        serde_json::Value::Object(mut m) => {
            if let Some(serde_json::Value::Array(items)) = m.remove("items") {
                out.extend(items);
            } else if m.get("type").and_then(|t| t.as_str()).is_some_and(|t| matches!(t, "ADDED" | "MODIFIED" | "DELETED")) && m.get("object").is_some_and(|o| o.is_object()) {
                out.push(m.remove("object").unwrap());
            } else {
                out.push(serde_json::Value::Object(m));
            }
        }
        serde_json::Value::Array(items) => out.extend(items),
        _ => {}
    }
}

/// The fields of a tab-separated file with a header, quoted as CSV quotes (`"` around a field
/// that holds a tab, a newline or `"`, which it doubles).
fn tsv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, c) => field.push(c),
            (false, '"') if field.is_empty() => quoted = true,
            (false, '\t') => row.push(std::mem::take(&mut field)),
            (false, '\n') => {
                row.push(std::mem::take(&mut field).trim_end_matches('\r').to_owned());
                rows.push(std::mem::take(&mut row));
            }
            (false, c) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Every event object in the file, in file order.
fn records(text: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    if text.trim_start().starts_with(['{', '[']) {
        for t in json_record_texts(text)? {
            objects(serde_json::from_str(t)?, &mut out);
        }
        return Ok(out);
    }
    let rows = tsv(text);
    let body = rows.first().and_then(|h| h.iter().position(|c| c == "Body")).ok_or_else(|| anyhow::anyhow!("neither JSON nor a tab-separated file with a Body column"))?;
    for r in rows.iter().skip(1).filter(|r| r.iter().any(|f| !f.is_empty())) {
        let Some(b) = r.get(body).filter(|b| !b.is_empty()) else { continue };
        objects(serde_json::from_str(b)?, &mut out);
    }
    Ok(out)
}

fn read(o: &serde_json::Value, record: usize) -> Option<K8sEvent> {
    let involved = o.get("involvedObject").or_else(|| o.get("regarding"))?;
    let time = |names: &[&str]| names.iter().find_map(|f| o.get(*f).and_then(parse_time));
    let series = o.get("series");
    let first = time(&["firstTimestamp", "deprecatedFirstTimestamp", "eventTime"]).or_else(|| o.get("metadata")?.get("creationTimestamp").and_then(parse_time))?;
    let last = time(&["lastTimestamp", "deprecatedLastTimestamp"]).or_else(|| series?.get("lastObservedTime").and_then(parse_time)).unwrap_or(first).max(first);
    let count = ["count", "deprecatedCount"].iter().find_map(|f| o.get(*f).and_then(|c| c.as_i64())).or_else(|| series?.get("count")?.as_i64()).unwrap_or(1).max(1);
    Some(K8sEvent {
        record,
        warning: str_field(o, &["type"]) == Some("Warning"),
        reason: str_field(o, &["reason"]).unwrap_or("").to_owned(),
        kind: str_field(involved, &["kind"])?.to_owned(),
        name: str_field(involved, &["name"])?.to_owned(),
        message: str_field(o, &["message", "note"]).unwrap_or("").trim().to_owned(),
        first,
        last,
        count,
    })
}

/// The gateway's catalog of the applications this harvest knows, so a workload is matched to
/// an application as the gateway would match its name.
fn catalog(ctx: &Ctx<'_>) -> Catalog {
    let mut c = Catalog::default();
    for a in ctx.apps {
        let names: Vec<&str> = std::iter::once(a.name.as_str()).chain(a.aliases.iter().map(String::as_str)).collect();
        c.add(ops::APPLICATION, &NamedNode::new_unchecked(format!("{}app/{}", crate::vocab::DATA, slug(&a.name))), &names);
    }
    c
}

/// One `evt:KubernetesWarning` per warning object on a workload of a catalog application,
/// from its first time (`evt:at`) to its last (`evt:until`, when later), with its count and
/// `reason: message` as its summary. A warning on a workload no catalog application names
/// (the cluster's own, a monitoring stack's) is not this workspace's and is passed over, as are
/// normal events and objects that are no workload. A workspace whose ontology predates the
/// class gets a note instead of a quarantine full of events.
pub fn harvest(path: &Path, key: &str, ctx: &Ctx<'_>) -> anyhow::Result<Batch> {
    let mut b = Batch::new("k8s_events", key, "k8s-events-v1");
    if !ctx.ontology.is_class(evt::KUBERNETES_WARNING) {
        b.left_out.push(format!("{key}: the workspace ontology has no evt:KubernetesWarning; copy the current ontology.ttl and shapes.ttl into .ograph/ to read Kubernetes events"));
        return Ok(b);
    }
    let objects = records(&read_text(path)?)?;
    let mut by_uid: BTreeMap<String, K8sEvent> = BTreeMap::new();
    let mut unreadable = 0;
    for (i, o) in objects.iter().enumerate() {
        let Some(e) = read(o, i + 1) else {
            unreadable += 1;
            continue;
        };
        let uid = o.get("metadata").and_then(|m| str_field(m, &["uid"])).map_or_else(|| format!("{}/{}/{}/{}", e.kind, e.name, e.reason, e.first), str::to_owned);
        match by_uid.get_mut(&uid) {
            Some(seen) if (e.count, e.last) < (seen.count, seen.last) => seen.first = seen.first.min(e.first),
            Some(seen) => *seen = K8sEvent { first: seen.first.min(e.first), ..e },
            None => {
                by_uid.insert(uid, e);
            }
        }
    }
    b.skipped(unreadable, objects.len(), "Kubernetes events", "no involved object (involvedObject or regarding) with a kind and a name, or no time ograph can read");
    let apps = catalog(ctx);
    let m = Extraction::Rule { extractor: "k8s-events".into() };
    for e in by_uid.values().filter(|e| e.warning && WORKLOAD_KINDS.contains(&e.kind.as_str())) {
        let w = workload(&e.kind, &e.name);
        if matches!(apps.resolve(ops::APPLICATION, &w), Resolution::Missing) {
            continue;
        }
        let ev = b.record(format!("{key}#{}", e.record));
        let s = known("ev", &format!("k8s/{}/{}/{}/{}", slug(&w), slug(&e.reason), slug(&e.name), e.first));
        let summary: String = format!("{}: {}", e.reason, e.message).chars().take(300).collect();
        event(&mut b, &s, Event { class: evt::KUBERNETES_WARNING, on: &w, at: e.first, signal: "K8S_WARNING", severity: severity(&e.reason), value: None }, [(evt::SUMMARY, lit(summary)), (evt::COUNT, lit(Literal::from(e.count)))], &ev, &m);
        if e.last > e.first {
            b.add(s, evt::UNTIL, super::dt(e.last), &ev, &m);
        }
    }
    Ok(b)
}

#[cfg(all(test, unix))]
mod workspace_tests {
    use crate::workspace::Workspace;
    use crate::workspace::tests::{T, fixture, harvest, sparql};
    use std::path::Path;

    fn iso(s: i64) -> String {
        crate::term::format_millis(s * 1000)
    }

    /// A crash loop on ledger-db's pod in both API forms of one object (the core form with the
    /// higher count), its normal image pull, a warning on a pod of no catalog application and
    /// one on a chaos experiment.
    fn events() -> Vec<String> {
        let core = |uid: &str, ty: &str, reason: &str, kind: &str, name: &str, count: i64, first: i64, last: i64| {
            format!(r#"{{"apiVersion":"v1","kind":"Event","metadata":{{"uid":"{uid}"}},"type":"{ty}","reason":"{reason}","message":"{reason} happened","involvedObject":{{"kind":"{kind}","name":"{name}","namespace":"shop"}},"count":{count},"firstTimestamp":"{}","lastTimestamp":"{}"}}"#, iso(first), iso(last))
        };
        let newer = format!(r#"{{"apiVersion":"events.k8s.io/v1","kind":"Event","metadata":{{"uid":"u1"}},"type":"Warning","reason":"BackOff","note":"BackOff happened","regarding":{{"kind":"Pod","name":"ledger-db-7d4f9c6b8d-x2k4p"}},"deprecatedCount":2,"deprecatedFirstTimestamp":"{}","deprecatedLastTimestamp":"{}"}}"#, iso(T - 600), iso(T - 500));
        vec![
            newer,
            core("u1", "Warning", "BackOff", "Pod", "ledger-db-7d4f9c6b8d-x2k4p", 5, T - 600, T - 60),
            core("u2", "Normal", "Pulled", "Pod", "ledger-db-7d4f9c6b8d-x2k4p", 1, T - 700, T - 700),
            core("u3", "Warning", "Unhealthy", "Pod", "kube-proxy-x7k2p", 3, T - 300, T - 200),
            core("u4", "Warning", "Failed", "NetworkChaos", "checkout-partition", 1, T - 300, T - 300),
        ]
    }

    fn warnings(root: &Path) -> Vec<Vec<String>> {
        sparql(root, "SELECT ?app ?signal ?sev ?count ?until WHERE { ?e a evt:KubernetesWarning ; evt:on ?app ; evt:signal ?signal ; evt:severity ?sev ; evt:count ?count ; evt:until ?until }")
    }

    fn rank1(root: &Path) -> String {
        let ws = Workspace::open(root).unwrap();
        let snap = ws.store.snapshot().unwrap();
        let ids = crate::correlate::Ids::new(&snap).unwrap();
        let a = crate::correlate::analyze(&snap, &ids, crate::query::lookup(&snap, "INC-1").unwrap(), &ws.config.correlation, &[]).unwrap();
        let c = a.apps[0].chain.as_ref().unwrap();
        format!("{}:{}", a.apps[0].app, c.root.kind)
    }

    #[test]
    fn a_warning_on_a_catalog_workload_becomes_one_event_on_its_application() {
        let list = format!(r#"{{"kind":"List","items":[{}]}}"#, events().join(","));
        let root = fixture("k8s-list", &[("k8s_events", "events.json", &list)]);
        let out = harvest(&root, None);
        assert!(out.iter().all(|o| o.quarantined.is_empty() && o.degraded.is_empty()), "{:?}", out.iter().map(|o| (&o.quarantined, &o.degraded)).collect::<Vec<_>>());
        assert_eq!(warnings(&root), [["id:app/ledger-db".to_owned(), "K8S_WARNING".into(), "SEV2".into(), "5".into(), iso(T - 60)]]);
        assert_eq!(rank1(&root), "ledger-db:K8S_WARNING");
    }

    #[test]
    fn a_tab_separated_watch_export_reads_as_the_list_does() {
        let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let rows: Vec<String> = events().iter().map(|e| format!("2026-01-01 00:00:00\t\t{}", quote(&format!(r#"{{"type":"ADDED","object":{e}}}"#)))).collect();
        let tsv = format!("Timestamp\tSeverityText\tBody\n{}\n", rows.join("\n"));
        let root = fixture("k8s-tsv", &[("k8s_events", "events.tsv", &tsv)]);
        harvest(&root, None);
        assert_eq!(warnings(&root), [["id:app/ledger-db".to_owned(), "K8S_WARNING".into(), "SEV2".into(), "5".into(), iso(T - 60)]]);
    }

    #[test]
    fn an_ontology_copy_without_the_class_gets_a_note_not_a_quarantine() {
        let root = fixture("k8s-old-ontology", &[("k8s_events", "events.json", &format!("[{}]", events().join(",")))]);
        let ttl = crate::ontology::DEFAULT_TTL.lines().filter(|l| !l.contains("KubernetesWarning") && !l.contains("K8S_WARNING")).collect::<Vec<_>>().join("\n");
        std::fs::write(root.join(".ograph/ontology.ttl"), ttl).unwrap();
        let out = harvest(&root, None);
        let k8s = out.iter().find(|o| o.graph.contains("/k8s_events/")).unwrap();
        assert_eq!((k8s.proposed, k8s.quarantined.len()), (0, 0));
        assert!(k8s.degraded.iter().any(|d| d.contains("has no evt:KubernetesWarning")), "{:?}", k8s.degraded);
    }
}

#[cfg(test)]
mod tests {
    use super::workload;

    #[test]
    fn a_pod_or_replica_set_name_gives_its_workload() {
        for (kind, name, want) in [
            ("Pod", "valkey-cart-58df56c79c-sps5b", "valkey-cart"),
            ("Pod", "checkout-d75b77f99-5mcsx", "checkout"),
            ("Pod", "frontend-proxy-6b4d584985-kxdcl", "frontend-proxy"),
            ("Pod", "node-exporter-x7k2p", "node-exporter"),
            ("Pod", "kafka-0", "kafka"),
            ("Pod", "web-cart", "web-cart"),
            ("ReplicaSet", "product-catalog-fcf7564cf", "product-catalog"),
            ("ReplicaSet", "frontend-proxy", "frontend-proxy"),
            ("Deployment", "ad-dd7f45975", "ad-dd7f45975"),
        ] {
            assert_eq!(workload(kind, name), want, "{kind} {name}");
        }
    }
}
