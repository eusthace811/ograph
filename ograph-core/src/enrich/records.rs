//! Record sources: incidents, alerts, deployments, config changes, ownership and news. Each
//! record becomes one event node whose evidence is `file#n`, the n-th record of the file
//! counting from 1 (an array element, or a non-blank JSON line).

use super::{Ctx, Event, EvidenceRef, app, dt, event, json_records, ogrep, parse_time, rel, str_field};
use crate::model::{Batch, EntityRef, Extraction, Object, entity, known, lit, obj, slug};
use crate::vocab::{RDF_TYPE, evt, inc, ops};
use oxrdf::NamedNode;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

fn class(c: &str) -> Object {
    obj(NamedNode::new_unchecked(c))
}

fn rule(name: &str) -> Extraction {
    Extraction::Rule { extractor: name.into() }
}

/// How one incident field is chosen when several records state it.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    /// The last record that states it, in file path order and then record order.
    #[default]
    Last,
    First,
    /// The earliest or latest time (`at`, `resolved`).
    Earliest,
    Latest,
    /// The most or least severe (`severity`).
    Max,
    Min,
}

impl Pick {
    fn name(self) -> &'static str {
        match self {
            Pick::Last => "last",
            Pick::First => "first",
            Pick::Earliest => "earliest",
            Pick::Latest => "latest",
            Pick::Max => "max",
            Pick::Min => "min",
        }
    }
}

/// `[incidents] merge`: a [`Pick`] per functional field, and `default` for the rest.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Merge {
    pub default: Pick,
    pub at: Option<Pick>,
    pub resolved: Option<Pick>,
    pub severity: Option<Pick>,
    pub service: Option<Pick>,
}

/// The fields of an incident that hold one value, by config name. Records that disagree on one
/// of them are a conflict, and the values not kept are quarantined. The status is not one: it
/// moves from open to resolved, so a later export that states another status updates it.
const FUNCTIONAL: [(&str, &str); 4] = [("at", evt::AT), ("resolved", inc::RESOLVED_AT), ("severity", evt::SEVERITY), ("service", evt::ON)];

impl Merge {
    fn pick(&self, field: &str) -> Pick {
        let set = match field {
            "at" => self.at,
            "resolved" => self.resolved,
            "severity" => self.severity,
            "service" => self.service,
            _ => None,
        };
        set.unwrap_or(self.default)
    }

    /// A time pick on a field that is not a time, or a severity pick on one that is not the
    /// severity, is refused rather than read as `last`.
    pub fn check(&self) -> anyhow::Result<()> {
        for (field, _) in FUNCTIONAL {
            let p = self.pick(field);
            let fits = match p {
                Pick::Last | Pick::First => true,
                Pick::Earliest | Pick::Latest => matches!(field, "at" | "resolved"),
                Pick::Max | Pick::Min => field == "severity",
            };
            anyhow::ensure!(fits, "[incidents] merge: {field} = \"{}\" does not apply to {field}", p.name());
        }
        Ok(())
    }
}

/// Every incident file of every incident source, as one batch keyed `all`. An incident may
/// appear in several records and files, each stating some of its fields. By default a field
/// comes from the last record that states it, in file path order and then record order, so a
/// later export of an incident updates it; `[incidents] merge` can choose another record per
/// field. When records disagree on a functional field, each value not kept goes to the
/// quarantine with the record that stated it, so `ograph why` shows the disagreement. The
/// fields are merged before the gateway checks the incident, so one harvest sees all of them. A
/// file that cannot be read fails the whole batch, which keeps its last good facts. Titles from
/// a file marked to be classified get a fault class from the model.
pub fn incidents(files: &[(PathBuf, String, bool)], mut degraded: Vec<String>, ctx: &Ctx<'_>) -> Batch {
    let mut b = Batch::new("incidents", "all", "incidents-v1");
    let mut parsed = Vec::with_capacity(files.len());
    for (path, key, classify) in files {
        match json_records(path) {
            Ok(records) => parsed.push((key, *classify, records)),
            Err(e) => degraded.push(format!("{key}: {e:#}")),
        }
    }
    if !degraded.is_empty() {
        b.degraded = degraded;
        return b;
    }
    let records: Vec<(String, bool, IncidentRecord)> = parsed.iter().flat_map(|(key, classify, rs)| rs.iter().enumerate().map(move |(i, r)| (format!("{key}#{}", i + 1), *classify, incident_fields(r)))).collect();
    // Keyed by the node's name, so ids that differ only in case or punctuation are one incident.
    let keys: Vec<String> = records.iter().map(|(_, _, (id, _))| crate::model::slug(id)).collect();
    // Per incident and field, the records that state it, in order.
    let mut stated: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
    for (n, (_, _, (_, values))) in records.iter().enumerate() {
        stated.entry((keys[n].as_str(), "id")).or_default().push(n);
        for v in values {
            stated.entry((keys[n].as_str(), v.predicate)).or_default().push(n);
        }
    }
    let value = |n: usize, p: &str| records[n].2.1.iter().find(|v| v.predicate == p);
    let m = rule("incident-export");
    let mut titles = Vec::new();
    let mut kept: HashMap<(&str, &str), usize> = HashMap::new();
    // Values outside a closed vocabulary take no part in the merge; each goes to the gateway,
    // which quarantines it for that reason.
    let mut invalid: std::collections::HashSet<(usize, &str)> = std::collections::HashSet::new();
    let valid = |n: usize, p: &str| match (ctx.ontology.vocabulary(p), &value(n, p).unwrap().object) {
        (Some(v), Object::Literal(l)) => v.iter().any(|x| x.value == l.value()),
        _ => true,
    };
    for (&(key, p), all) in &stated {
        let Some((field, _)) = FUNCTIONAL.iter().find(|(_, q)| *q == p) else {
            kept.insert((key, p), *all.last().unwrap());
            continue;
        };
        let (ns, bad): (Vec<usize>, Vec<usize>) = all.iter().partition(|&&n| valid(n, p));
        invalid.extend(bad.into_iter().map(|n| (n, p)));
        let Some(&last) = ns.last() else {
            kept.insert((key, p), *all.last().unwrap());
            continue;
        };
        let pick = ctx.merge.pick(field);
        let rank = |n: &usize| value(*n, p).and_then(|v| v.rank);
        let chosen = match pick {
            Pick::Last => ns.last(),
            Pick::First => ns.first(),
            // Among equal values the last record wins, as with `last`.
            Pick::Earliest | Pick::Max => ns.iter().rev().filter(|n| rank(n).is_some()).min_by_key(|n| rank(n)),
            Pick::Latest | Pick::Min => ns.iter().filter(|n| rank(n).is_some()).max_by_key(|n| rank(n)),
        }
        .copied()
        .unwrap_or(last);
        kept.insert((key, p), chosen);
        let winner = &value(chosen, p).unwrap().object;
        for &n in &ns {
            let loser = value(n, p).unwrap();
            if !same(&loser.object, winner) && !records[n].2.0.is_empty() {
                let ev = b.record(records[n].0.as_str());
                b.withhold(known("inc", &records[n].2.0), p, loser.object.clone(), &ev, &m, format!("{} disagrees with {} (kept by policy {})", records[n].0, records[chosen].0, pick.name()));
            }
        }
    }
    for (n, (record, classify, (id, values))) in records.iter().enumerate() {
        if id.is_empty() {
            continue;
        }
        let ev = b.record(record.as_str());
        let s = known("inc", id);
        b.add(s.clone(), RDF_TYPE, class(inc::INCIDENT), &ev, &m);
        // The kept value's evidence is every record that states it, so the gateway can trace
        // each fact of an incident several records state to the records behind it.
        let also = |b: &mut Batch, p: &str, same_value: &dyn Fn(usize) -> bool| -> Vec<EvidenceRef> {
            let others = stated[&(keys[n].as_str(), p)].iter().filter(|&&o| o != n && same_value(o));
            std::iter::once(ev.clone()).chain(others.map(|&o| b.record(records[o].0.as_str()))).collect()
        };
        if kept[&(keys[n].as_str(), "id")] == n {
            let evidence = also(&mut b, "id", &|o| records[o].2.0 == *id);
            b.add_stated(s.clone(), inc::ID, lit(id.as_str()), evidence, &m);
        }
        for v in values {
            if kept[&(keys[n].as_str(), v.predicate)] == n || invalid.contains(&(n, v.predicate)) {
                if let (true, inc::TITLE, Object::Literal(l)) = (classify, v.predicate, &v.object) {
                    titles.push((s.clone(), ev.clone(), l.value().to_owned()));
                }
                let evidence = also(&mut b, v.predicate, &|o| !invalid.contains(&(o, v.predicate)) && value(o, v.predicate).is_some_and(|w| same(&w.object, &v.object)));
                b.add_stated(s.clone(), v.predicate, v.object.clone(), evidence, &m);
            }
        }
        b.add(s.clone(), evt::SOURCE_RECORD, lit(record.as_str()), &ev, &m);
        b.add(s, evt::SIGNAL, lit("INCIDENT"), &ev, &m);
    }
    fault_classes(&mut b, ctx, titles);
    b
}

/// Whether two stated values agree: application names as the catalog matches them, the rest
/// exactly.
fn same(a: &Object, b: &Object) -> bool {
    match (a, b) {
        (Object::Entity(EntityRef::Provisional { class: c, name: x }), Object::Entity(EntityRef::Provisional { class: d, name: y })) => c == d && crate::gateway::norm(x) == crate::gateway::norm(y),
        _ => a == b,
    }
}

fn fault_prompt(ont: &crate::ontology::Ontology) -> String {
    let mut p = String::from(
        "You classify the fault an incident title states. Reply with one JSON object and nothing else:\n\
         {\"fault_class\": <one value>, \"quote\": <the words of the title that state the fault, copied exactly, or null>, \"confidence\": <0 to 1>}\n\nAllowed fault_class values:\n",
    );
    super::push_vocabulary(&mut p, ont, inc::FAULT_CLASS);
    p.push_str("\nUse only these values. When the title names only a symptom (errors, slow, down) and not the kind of fault, answer UNKNOWN with quote null; do not guess. The title:\n");
    p
}

/// `inc:faultClass` for each title, from the model. A class the model cannot quote from the
/// title is not stated there, so it becomes UNKNOWN; a value outside the vocabulary still goes
/// to the gateway, which quarantines it.
fn fault_classes(b: &mut Batch, ctx: &Ctx<'_>, titles: Vec<(EntityRef, EvidenceRef, String)>) {
    if titles.is_empty() {
        return;
    }
    let Some(llm) = ctx.llm else {
        b.degraded.push(format!("classify = true needs an [llm.extract] model; {} incident titles have no fault class", titles.len()));
        return;
    };
    let p = fault_prompt(ctx.ontology);
    let prompt_hash = crate::llm::hash(&p);
    let texts: Vec<String> = titles.iter().map(|t| t.2.clone()).collect();
    let valid = ctx.ontology.vocabulary(inc::FAULT_CLASS).unwrap_or_default();
    for ((node, ev, title), answer) in titles.into_iter().zip(llm.ask_all(&p, &texts)) {
        let v = match answer.map(|a| super::model_json(&a)) {
            Ok(Ok(v)) => v,
            Ok(Err(note)) => {
                b.degraded.push(note);
                continue;
            }
            Err(e) => {
                b.degraded.push(format!("model call failed for incident title {title:?}: {e:#}"));
                continue;
            }
        };
        let Some(c) = str_field(&v, &["fault_class"]) else { continue };
        let confidence = super::stated_confidence(&v);
        let m = Extraction::Llm { model: llm.config.model.clone(), prompt_hash: prompt_hash.clone(), confidence };
        let stated = str_field(&v, &["quote"]).is_some_and(|q| crate::llm::quoted(&title, q));
        let known = valid.iter().any(|t| t.value == c);
        b.add(node, inc::FAULT_CLASS, lit(if stated || !known { c } else { "UNKNOWN" }), &ev, &m);
    }
}

/// One field an incident record states. `rank` orders the values a time or severity pick
/// compares: milliseconds for a time, and 1 (SEV1) to 4 for a severity.
struct Stated {
    predicate: &'static str,
    object: Object,
    rank: Option<i64>,
}

/// The id of an incident record (empty when it has none) and the fields it states.
type IncidentRecord = (String, Vec<Stated>);

fn incident_fields(r: &serde_json::Value) -> IncidentRecord {
    let id = ["id", "number", "key"].iter().find_map(|f| match r.get(*f)? {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    });
    let time = |names: &[&str]| names.iter().find_map(|f| r.get(*f).and_then(parse_time)).map(|t| (dt(t), Some(t)));
    let text = |names: &[&str]| str_field(r, names).map(|v| (lit(v), None));
    let values = [
        (inc::TITLE, text(&["title", "summary", "name"])),
        (evt::ON, str_field(r, &["service", "app", "application"]).map(|v| (app(v), None))),
        (evt::AT, time(&["opened", "opened_at", "created_at", "at"])),
        (inc::RESOLVED_AT, time(&["resolved", "resolved_at"])),
        (evt::SEVERITY, str_field(r, &["severity"]).map(|v| (lit(v), severity(v)[3..].parse().ok()))),
        (inc::STATUS, text(&["status"])),
        (inc::MITIGATION, text(&["mitigation"])),
        (inc::FAULT_TYPE, text(&["fault", "fault_type"])),
    ];
    (id.unwrap_or_default(), values.into_iter().filter_map(|(predicate, v)| v.map(|(object, rank)| Stated { predicate, object, rank })).collect())
}

/// A monitoring tool's severity label as an `evt:severity` value.
pub(super) fn severity(label: &str) -> &'static str {
    match label.to_lowercase().as_str() {
        "critical" | "page" | "sev1" => "SEV1",
        "error" | "major" | "sev2" => "SEV2",
        "warning" | "minor" | "sev3" => "SEV3",
        _ => "SEV4",
    }
}

/// The alerts of one record: an Alertmanager webhook (`{"alerts": [...]}`), Prometheus'
/// `/api/v1/alerts` (`{"data": {"alerts": [...]}}`) or `/api/v1/rules`
/// (`{"data": {"groups": [{"rules": [{"alerts": [...]}]}]}}`), or else one alert.
fn alert_list(r: serde_json::Value) -> Vec<serde_json::Value> {
    let list = |v: Option<&serde_json::Value>| v.and_then(|a| a.as_array()).cloned();
    let data = r.get("data");
    if let Some(alerts) = list(r.get("alerts")).or_else(|| list(data.and_then(|d| d.get("alerts")))) {
        return alerts;
    }
    if let Some(groups) = data.and_then(|d| d.get("groups")).and_then(|g| g.as_array()) {
        let rules = groups.iter().filter_map(|g| g.get("rules")?.as_array()).flatten();
        return rules.filter_map(|rule| list(rule.get("alerts"))).flatten().collect();
    }
    vec![r]
}

/// The labels kube-state-metrics gives the Kubernetes object an alert is about.
const OBJECT_LABELS: [&str; 4] = ["deployment", "statefulset", "daemonset", "horizontalpodautoscaler"];

/// The application an alert is about. Labels that name the subject come before `service` and
/// `job`, which on a Prometheus-scraped alert name the scrape target: `service_name` (the
/// OpenTelemetry service), kube-state-metrics' object labels, then the pod's workload. The last
/// two name Kubernetes objects only beside a `namespace`, so a hand-written alert's
/// `deployment: canary` is not taken for one.
fn alert_service(labels: &serde_json::Value) -> Option<&str> {
    let kubernetes = labels.get("namespace").is_some();
    str_field(labels, &["service_name"])
        .or_else(|| str_field(labels, &OBJECT_LABELS).filter(|_| kubernetes))
        .or_else(|| str_field(labels, &["pod"]).filter(|_| kubernetes).map(workload_of))
        .or_else(|| str_field(labels, &["service", "app", "job"]))
}

/// A pod's workload: its name without the suffixes Kubernetes generates, a Deployment's
/// pod-template hash and pod id (`cart-7d5756fbd9-x2kq4`), a DaemonSet's or Job's pod id
/// (`agent-x2kq4`) or a StatefulSet's ordinal (`db-0`). Generated parts use an alphabet with no
/// vowels, so a word such as `cache` is never taken for one.
fn workload_of(pod: &str) -> &str {
    let generated = |s: &str, len: std::ops::RangeInclusive<usize>| len.contains(&s.len()) && s.bytes().all(|c| b"bcdfghjklmnpqrstvwxz2456789".contains(&c));
    let Some((rest, last)) = pod.rsplit_once('-') else { return pod };
    if !last.is_empty() && last.bytes().all(|c| c.is_ascii_digit()) {
        return rest;
    }
    if !generated(last, 5..=5) {
        return pod;
    }
    match rest.rsplit_once('-') {
        Some((name, hash)) if generated(hash, 6..=10) => name,
        _ => rest,
    }
}

/// Alerts as Alertmanager or Prometheus give them (see [`alert_list`]), or one alert per line.
/// An alert still pending (or an inactive rule's) has not fired, and one of severity `none`
/// says it needs no one's attention (kube-prometheus' Watchdog and InfoInhibitor, which fire
/// about the alerting itself), so both are left out uncounted.
pub fn alerts(path: &Path, key: &str) -> anyhow::Result<Batch> {
    let mut b = Batch::new("alerts", key, "alertmanager-v1");
    let m = rule("alertmanager");
    let flat: Vec<serde_json::Value> = json_records(path)?.into_iter().flat_map(alert_list).collect();
    let (mut skipped, mut firing) = (0, 0);
    for (i, a) in flat.iter().enumerate() {
        let labels = a.get("labels").unwrap_or(a);
        if matches!(str_field(a, &["state"]), Some("pending" | "inactive")) || str_field(labels, &["severity"]) == Some("none") {
            continue;
        }
        firing += 1;
        let ev = b.record(format!("{key}#{}", i + 1));
        let (Some(svc), Some(t)) = (alert_service(labels), ["startsAt", "activeAt", "at", "time"].iter().find_map(|f| a.get(*f).and_then(parse_time))) else {
            skipped += 1;
            continue;
        };
        let name = str_field(labels, &["alertname", "name"]).unwrap_or("alert");
        let s = known("ev", &format!("alert/{}/{}/{t}", slug(svc), slug(name)));
        let severity = severity(str_field(labels, &["severity"]).unwrap_or(""));
        event(&mut b, &s, Event { class: evt::ALERT, on: svc, at: t, signal: "ALERT", severity, value: None }, [(evt::SUMMARY, lit(name))], &ev, &m);
        if let Some(runbook) = a.get("annotations").and_then(|n| str_field(n, &["runbook_url", "runbook"])) {
            b.add(s, evt::RUNBOOK, lit(runbook), &ev, &m);
        }
    }
    b.skipped(skipped, firing, "alerts", "no service (labels.service_name, deployment, pod, service, app or job) or no time ograph can read (startsAt, activeAt, at or time)");
    Ok(b)
}

/// A deployment whose changed files a `code` source can name.
pub struct Deploy {
    event: EntityRef,
    evidence: EvidenceRef,
    service: String,
    version: String,
    at: i64,
}

/// The version a deployment whose record states none gets.
pub const UNKNOWN_VERSION: &str = "unknown";

/// The fields a deployment's time is read from, in order.
const DEPLOY_TIMES: [&str; 5] = ["at", "time", "started_at", "start_time", "finished_at"];

pub fn deployments(path: &Path, key: &str) -> anyhow::Result<(Batch, Vec<Deploy>)> {
    let mut b = Batch::new("deployments", key, "deployments-v1");
    let m = rule("deploy-export");
    let mut deploys = Vec::new();
    let records = json_records(path)?;
    let mut skipped = 0;
    for (i, r) in records.iter().enumerate() {
        let ev = b.record(format!("{key}#{}", i + 1));
        // A rollout can hurt from its first instance on, so it counts from when it started.
        let (Some(svc), Some(t)) = (str_field(r, &["service", "app"]), DEPLOY_TIMES.iter().find_map(|f| r.get(*f).and_then(parse_time))) else {
            skipped += 1;
            continue;
        };
        let version = str_field(r, &["version", "tag", "commit"]);
        let s = known("ev", &format!("deploy/{}/{}/{t}", slug(svc), slug(version.unwrap_or(UNKNOWN_VERSION))));
        event(&mut b, &s, Event { class: evt::DEPLOYMENT, on: svc, at: t, signal: "DEPLOYMENT", severity: "SEV4", value: None }, [(evt::VERSION, lit(version.unwrap_or(UNKNOWN_VERSION)))], &ev, &m);
        if let Some(version) = version {
            deploys.push(Deploy { event: s, evidence: ev, service: svc.to_owned(), version: version.to_owned(), at: t });
        }
    }
    b.skipped(skipped, records.len(), "deployments", &format!("no service (service or app) or no time ograph can read ({})", DEPLOY_TIMES.join(", ")));
    Ok((b, deploys))
}

/// A release can hold hundreds of commits; this many files say which parts of the code it
/// touched.
const MAX_FILES: usize = 200;

/// Adds `evt:changedFile` to each deployment of one file whose version, and the version the
/// same service ran before it, are revisions of a code repository (a tag or a commit id): the
/// files of the commits to the service between the two, from `ogrep --timeline`. Deployments
/// whose versions are not revisions keep no files, and one note says how many.
pub fn deployment_files(b: &mut Batch, ctx: &Ctx<'_>, mut deploys: Vec<Deploy>) {
    deploys.sort_by(|x, y| (&x.service, x.at).cmp(&(&y.service, y.at)));
    let pairs: Vec<(&Deploy, &Deploy)> = deploys.windows(2).map(|w| (&w[0], &w[1])).filter(|(before, d)| before.service == d.service && before.version != d.version).collect();
    // Per pair: the commits between the two versions in the first repository that knows both.
    let shipped = ogrep::each(&pairs, |(before, d)| {
        let mut failure = None;
        for repo in ctx.code {
            match ogrep::timeline(repo, &d.service, &before.version, Some(&d.version)) {
                Ok(commits) => return Ok((repo, commits)),
                Err(e) => failure = failure.or(Some(e.to_string())),
            }
        }
        Err(failure)
    });
    let m = rule("ogrep-timeline");
    let mut failures = Vec::new();
    for ((_, d), shipped) in pairs.iter().zip(shipped) {
        match shipped {
            Ok((repo, commits)) => {
                let mut files: Vec<String> = commits.iter().flat_map(|c| &c.files).map(|f| rel(ctx.root, &repo.join(f))).collect();
                files.sort();
                files.dedup();
                for file in files.into_iter().take(MAX_FILES) {
                    b.add(d.event.clone(), evt::CHANGED_FILE, lit(file), &d.evidence, &m);
                }
            }
            Err(e) => failures.extend(e),
        }
    }
    if let Some(first) = failures.first() {
        // What ogrep 0.2.0 answers when `--timeline` is given `--until`.
        let first = if first.contains("--until and --author") { "this ogrep cannot compare two revisions; it needs ogrep 0.3 or newer" } else { first.as_str() };
        b.degraded.push(format!("{}: {} of {} deployments could not be compared with the version before, so they list no changed files: {first}", b.key, failures.len(), pairs.len()));
    }
}

pub fn config_changes(path: &Path, key: &str) -> anyhow::Result<Batch> {
    let mut b = Batch::new("config", key, "config-v1");
    let m = rule("config-export");
    let records = json_records(path)?;
    let mut skipped = 0;
    for (i, r) in records.iter().enumerate() {
        let ev = b.record(format!("{key}#{}", i + 1));
        let (Some(svc), Some(t)) = (str_field(r, &["service", "app"]), ["at", "time"].iter().find_map(|f| r.get(*f).and_then(parse_time))) else {
            skipped += 1;
            continue;
        };
        let what = str_field(r, &["key", "setting", "summary"]).unwrap_or("config");
        let s = known("ev", &format!("config/{}/{}/{t}", slug(svc), slug(what)));
        event(&mut b, &s, Event { class: evt::CONFIG_CHANGE, on: svc, at: t, signal: "CONFIG_CHANGE", severity: "SEV4", value: None }, [(evt::SUMMARY, lit(what))], &ev, &m);
        // A change that states no value writes what it wrote before values were read.
        if let Some(value) = setting(r, &["value"]) {
            b.add(s.clone(), evt::CONFIG_VALUE, lit(value), &ev, &m);
            if let Some(old) = setting(r, &["from", "old"]) {
                b.add(s.clone(), evt::PREVIOUS_VALUE, lit(old), &ev, &m);
            }
        }
    }
    b.skipped(skipped, records.len(), "config changes", "no service (service or app) or no time ograph can read (at or time)");
    Ok(b)
}

/// A setting's value as a config record states it: a string as is, a number or boolean as its
/// JSON text.
fn setting(r: &serde_json::Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| match r.get(*n)? {
        serde_json::Value::Null => None,
        serde_json::Value::String(v) => Some(v.clone()),
        v => Some(v.to_string()),
    })
}

/// `{"app", "process"}` (business processes), `{"app", "vendor"}` (external vendors),
/// `{"app", "alias"}` (another name telemetry uses for the app) and `{"app", "team", "since"?}`
/// (the owning team; `owner` also works). An undated owner is `ops:ownedBy`; a dated one is an
/// `ops:Ownership` that holds from `since`, so an application can change owners.
pub fn ownership(path: &Path, key: &str) -> anyhow::Result<Batch> {
    let mut b = Batch::new("ownership", key, "ownership-v1");
    let m = rule("ownership");
    // A file that names teams is their catalog: only a catalog method may create a team.
    let teams = Extraction::Catalog { catalog: "ownership".into() };
    let records = json_records(path)?;
    let mut undated = 0;
    for (i, r) in records.iter().enumerate() {
        let ev = b.record(format!("{key}#{}", i + 1));
        let Some(a) = str_field(r, &["app", "service"]) else { continue };
        let subject = EntityRef::Provisional { class: ops::APPLICATION, name: a.to_owned() };
        if let Some(team) = str_field(r, &["team", "owner"]) {
            let since = r.get("since").filter(|v| !v.is_null()).map(|v| parse_time(v).ok_or(()));
            if let Some(Err(())) = since {
                undated += 1;
            } else {
                let tn = entity("team", team);
                b.add(EntityRef::Known(tn.clone()), RDF_TYPE, class(ops::TEAM), &ev, &teams);
                b.add(EntityRef::Known(tn.clone()), ops::NAME, lit(team), &ev, &teams);
                match since {
                    Some(Ok(t)) => {
                        let o = known("ownership", &format!("{}/{t}", slug(a)));
                        b.add(o.clone(), RDF_TYPE, class(ops::OWNERSHIP), &ev, &m);
                        b.add(o.clone(), ops::OWNERSHIP_OF, Object::Entity(subject.clone()), &ev, &m);
                        b.add(o.clone(), ops::OWNER_TEAM, obj(tn), &ev, &m);
                        b.add(o, ops::OWNED_SINCE, dt(t), &ev, &m);
                    }
                    _ => b.add(subject.clone(), ops::OWNED_BY, obj(tn), &ev, &m),
                }
            }
        }
        if let Some(p) = str_field(r, &["process"]) {
            let pn = entity("process", p);
            b.add(EntityRef::Known(pn.clone()), RDF_TYPE, class(ops::BUSINESS_PROCESS), &ev, &m);
            b.add(EntityRef::Known(pn.clone()), ops::NAME, lit(p), &ev, &m);
            b.add(subject.clone(), ops::SUPPORTS, obj(pn), &ev, &m);
        }
        if let Some(alias) = str_field(r, &["alias"]) {
            b.add(subject.clone(), ops::ALIAS, lit(alias), &ev, &m);
        }
        if let Some(v) = str_field(r, &["vendor"]) {
            let vn = entity("vendor", v);
            b.add(EntityRef::Known(vn.clone()), RDF_TYPE, class(ops::VENDOR), &ev, &m);
            b.add(EntityRef::Known(vn.clone()), ops::NAME, lit(v), &ev, &m);
            b.add(subject, ops::USES_VENDOR, obj(vn), &ev, &m);
        }
    }
    b.skipped(undated, records.len(), "owners", "a since ograph cannot read as a time");
    Ok(b)
}

/// News items: `{"at", "title", "summary", "mentions": [names]}`. Each mention becomes a vendor
/// node `id:vendor/<name>`; `ograph news` reports the items whose vendors an application uses.
pub fn news(path: &Path, key: &str) -> anyhow::Result<Batch> {
    let mut b = Batch::new("news", key, "news-v1");
    let m = rule("news-feed");
    for (i, r) in json_records(path)?.iter().enumerate() {
        let ev = b.record(format!("{key}#{}", i + 1));
        let Some(t) = ["at", "published", "time"].iter().find_map(|f| r.get(*f).and_then(parse_time)) else { continue };
        let title = str_field(r, &["title"]).unwrap_or("news");
        let s = known("ev", &format!("news/{}/{t}", slug(title)));
        b.add(s.clone(), RDF_TYPE, class(evt::NEWS_ITEM), &ev, &m);
        b.add(s.clone(), evt::AT, dt(t), &ev, &m);
        b.add(s.clone(), evt::SUMMARY, lit(str_field(r, &["summary"]).unwrap_or(title)), &ev, &m);
        b.add(s.clone(), evt::SIGNAL, lit("NEWS"), &ev, &m);
        for name in r.get("mentions").and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
            b.add(s.clone(), evt::MENTIONS, obj(entity("vendor", name)), &ev, &m);
        }
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_deployment_counts_from_its_start_and_one_left_out_is_reported() {
        let path = std::env::temp_dir().join(format!("ograph-deploy-times-{}.jsonl", std::process::id()));
        let lines = [
            r#"{"service": "pay", "version": "1.0", "started_at": "2026-11-20T10:00:00Z", "finished_at": "2026-11-20T10:20:00Z"}"#,
            r#"{"service": "cart", "version": "2.0", "finished_at": "2026-11-20T11:00:00Z"}"#,
            r#"{"version": "3.0", "started_at": "2026-11-20T12:00:00Z"}"#,
            r#"{"service": "web", "version": "4.0", "when": "yesterday"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let (b, deploys) = super::deployments(&path, "d.jsonl").unwrap();
        let at: Vec<(String, String)> = deploys.iter().map(|d| (d.service.clone(), crate::term::format_millis(d.at))).collect();
        assert_eq!(at, [("pay".to_owned(), "2026-11-20T10:00:00Z".to_owned()), ("cart".to_owned(), "2026-11-20T11:00:00Z".to_owned())]);
        assert_eq!(b.left_out, ["d.jsonl: 2 of 4 deployments left out: no service (service or app) or no time ograph can read (at, time, started_at, start_time, finished_at)"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_pod_names_its_workload_without_the_suffixes_kubernetes_generates() {
        let cases = [
            ("frontend-675fd7b5c5-cmhqq", "frontend"),
            ("otel-collector-564d9c7987-ls78p", "otel-collector"),
            ("prometheus-prometheus-kube-prometheus-prometheus-0", "prometheus-prometheus-kube-prometheus-prometheus"),
            ("clickhouse-unified-recorder-tbbfv", "clickhouse-unified-recorder"),
            ("ledger-cache", "ledger-cache"),
            ("checkout", "checkout"),
        ];
        assert_eq!(cases.map(|(pod, _)| super::workload_of(pod)), cases.map(|(_, w)| w));
    }
}
