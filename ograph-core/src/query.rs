//! The investigation verbs on native paths: `before`, `blast`, `similar`, `why`, `uses`, `news`, `code`.
//! SPARQL stays for ad hoc questions; these run on the indexes directly.

use crate::correlate::{self, Ids, Settings, app_name, literal};
use crate::enrich::{ogrep, rel};
use crate::store::{GraphSel, Snapshot};
use crate::term::{self, Id};
use crate::vocab::{self, corr, disc, evt, harv, inc, ops, rca};
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Finds a node from an IRI, a prefixed name, an incident id (`INC-5377`), or an app's name or alias.
pub fn lookup(s: &Snapshot, name: &str) -> anyhow::Result<Id> {
    lookup_in(s, name, false)
}

/// [`lookup`], which with `quarantined` also finds a node whose only facts are in quarantine.
fn lookup_in(s: &Snapshot, name: &str, quarantined: bool) -> anyhow::Result<Id> {
    let found = find(s, name)?;
    // The dictionary keeps every name the store ever held, so a view of an earlier time can find
    // a node that has no facts in it yet, and the store can find one whose facts all left.
    if let Some(id) = found {
        let as_subject = s.quads([Some(id), None, None], GraphSel::Union).next().is_some();
        if s.as_of_counts().is_some() {
            anyhow::ensure!(as_subject, "{name} was not known at that time: the store recorded it later");
            return Ok(id);
        }
        if as_subject || s.quads([None, None, Some(id)], GraphSel::Union).next().is_some() {
            return Ok(id);
        }
    }
    match (quarantine_reason(s, name)?, found) {
        (Some(_), Some(id)) if quarantined => Ok(id),
        (Some(reason), _) => anyhow::bail!("{name} is in quarantine: {reason}"),
        (None, _) => anyhow::bail!("nothing in the graph is called {name}"),
    }
}

/// The reasons, sorted and joined, of the quarantined facts about the node `name` names, if any.
fn quarantine_reason(s: &Snapshot, name: &str) -> anyhow::Result<Option<String>> {
    let (Some(fp), Some(rp)) = (s.iri(harv::FACT)?, s.iri(harv::REASON)?) else { return Ok(None) };
    let mut names: Vec<String> = ["inc", "app", "chain", "ev", "vendor", "process"].iter().map(|k| crate::model::entity(k, name).as_str().to_owned()).collect();
    names.push(crate::workspace::resolve_iri(name));
    let names: FxHashSet<String> = names.iter().flat_map(|n| [vocab::compact(n), n.clone()]).collect();
    let mut reasons = std::collections::BTreeSet::new();
    for q in s.quads([None, Some(fp), None], GraphSel::Union) {
        let [sub, _, o, _] = q?;
        if literal(s, o).is_some_and(|text| text.split_whitespace().next().is_some_and(|first| names.contains(first) || names.contains(first.trim_matches(['<', '>']))))
            && let Some(r) = s.object(sub, rp)?.and_then(|v| literal(s, v))
        {
            reasons.insert(r);
        }
    }
    Ok((!reasons.is_empty()).then(|| reasons.into_iter().collect::<Vec<_>>().join("; ")))
}

fn find(s: &Snapshot, name: &str) -> anyhow::Result<Option<Id>> {
    let iri = crate::workspace::resolve_iri(name);
    if let Some(id) = s.iri(&iri)? {
        return Ok(Some(id));
    }
    for kind in ["inc", "app", "chain", "ev", "vendor", "process"] {
        if let Some(id) = s.iri(crate::model::entity(kind, name).as_str())? {
            return Ok(Some(id));
        }
    }
    for p in [inc::ID, ops::NAME, ops::ALIAS] {
        if let (Some(p), Some(v)) = (s.iri(p)?, s.id(&oxrdf::Literal::new_simple_literal(name).into())?)
            && let Some(&i) = s.subjects(p, v)?.first()
        {
            return Ok(Some(i));
        }
    }
    Ok(None)
}

#[derive(Serialize)]
pub struct Before {
    pub incident: String,
    pub app: String,
    pub at: String,
    pub scope: Vec<(String, usize)>,
    pub events: Vec<BeforeEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<correlate::Withheld>,
    /// Events the correlation window holds that this shorter window leaves out: `chains` can
    /// rank a root that `before` does not list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beyond_window: Option<BeyondWindow>,
    #[serde(flatten)]
    pub observed: Unobserved,
}

/// What the telemetry in the store does not cover, from the `ops:Coverage` that
/// `[output] coverage` writes. Empty without it.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Unobserved {
    /// Per kind of telemetry the store holds, the applications of the scope it has no data for
    /// in the window: no event from them there means not observed, not healthy.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub unobserved: std::collections::BTreeMap<String, Vec<String>>,
    /// The applications of the scope no kind has data for in the window.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub silent: Vec<String>,
}

/// [`Unobserved`] for the applications `app` reaches within `depth` at `t` (Unix ms), over the
/// `window_s` before it.
pub fn unobserved(s: &Snapshot, ids: &Ids, app: Id, t: i64, window_s: i64, depth: usize) -> anyhow::Result<Unobserved> {
    let mut out = Unobserved::default();
    let (Some(class), Some(of), Some(kind), Some(start), Some(end)) = (s.iri(vocab::ops::COVERAGE)?, s.iri(vocab::ops::COVERAGE_OF)?, s.iri(vocab::ops::TELEMETRY)?, s.iri(vocab::ops::COVERED_FROM)?, s.iri(vocab::ops::COVERED_UNTIL)?) else { return Ok(out) };
    let (from, to) = (t - window_s * 1000, t);
    let mut covered: FxHashMap<Id, FxHashSet<String>> = FxHashMap::default();
    let mut kinds: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for c in s.subjects(ids.ty, class)? {
        let Some(k) = s.object(c, kind)?.and_then(|k| literal(s, k)) else { continue };
        kinds.insert(k.clone());
        let time = |p| s.object(c, p).ok().flatten().and_then(term::millis);
        if let (Some(a), Some(f), Some(u)) = (s.object(c, of)?, time(start), time(end))
            && f <= to
            && u >= from
        {
            covered.entry(a).or_default().insert(k);
        }
    }
    if kinds.is_empty() {
        return Ok(out);
    }
    for a in correlate::downstream(s, ids, app, depth, Some(t))?.into_keys() {
        let mine = covered.get(&a);
        for k in &kinds {
            if !mine.is_some_and(|c| c.contains(k)) {
                out.unobserved.entry(k.clone()).or_default().push(app_name(s, ids, a));
            }
        }
        if mine.is_none_or(|c| c.is_empty()) {
            out.silent.push(app_name(s, ids, a));
        }
    }
    for v in out.unobserved.values_mut() {
        v.sort();
    }
    out.silent.sort();
    Ok(out)
}

#[derive(Serialize)]
pub struct BeyondWindow {
    pub events: usize,
    pub lookback: String,
}

#[derive(Serialize)]
pub struct BeforeEvent {
    pub at: String,
    pub minutes_before: f64,
    pub app: String,
    pub distance: usize,
    pub signal: String,
    pub severity: f64,
    pub event: String,
    pub source_record: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chronic: Option<String>,
    /// The runbook an alert links to, as the alert states it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runbook: Option<String>,
    /// The value a config change set its key to, when its record states one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// For a config change with a value, the value its key had just before, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
}

/// The value a config key had just before a change, and what says so.
#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Previous {
    /// The change's own record states the old value.
    Stated { value: String },
    /// The latest earlier change of the same key on the same application set it.
    EarlierChange { value: String, at: String, event: String },
}

/// One change of a config key in the view: it sets `key` to `value` (unknown when the record
/// states none) from `at_ms` until the next change of the same key on the same application.
struct ConfigSet {
    event: Id,
    at_ms: i64,
    key: String,
    value: Option<String>,
    stated_previous: Option<String>,
}

/// Every config change in the view, per application, oldest first.
fn config_history(s: &Snapshot, ids: &Ids) -> anyhow::Result<FxHashMap<Id, Vec<ConfigSet>>> {
    let mut out: FxHashMap<Id, Vec<ConfigSet>> = FxHashMap::default();
    let Some(class) = s.iri(evt::CONFIG_CHANGE)? else { return Ok(out) };
    let (summary, value, previous) = (s.iri(evt::SUMMARY)?, s.iri(evt::CONFIG_VALUE)?, s.iri(evt::PREVIOUS_VALUE)?);
    let text = |e: Id, p: Option<Id>| p.and_then(|p| s.object(e, p).ok().flatten()).and_then(|v| literal(s, v));
    for e in s.subjects(ids.ty, class)? {
        let (Some(app), Some(at_ms), Some(key)) = (s.object(e, ids.on)?, s.object(e, ids.at)?.and_then(term::millis), text(e, summary)) else { continue };
        out.entry(app).or_default().push(ConfigSet { event: e, at_ms, key, value: text(e, value), stated_previous: text(e, previous) });
    }
    for v in out.values_mut() {
        v.sort_by_key(|c| (c.at_ms, c.event));
    }
    Ok(out)
}

/// The value `change`'s key had just before it: the one its record states, else the one the
/// latest earlier change of that key set, when that change states one.
fn previous_value(s: &Snapshot, history: &[ConfigSet], change: &ConfigSet) -> Option<Previous> {
    if let Some(value) = &change.stated_previous {
        return Some(Previous::Stated { value: value.clone() });
    }
    let earlier = history.iter().rev().find(|c| c.key == change.key && c.at_ms < change.at_ms)?;
    Some(Previous::EarlierChange { value: earlier.value.clone()?, at: term::format_millis(earlier.at_ms), event: vocab::compact(&literal(s, earlier.event).unwrap_or_default()) })
}

/// A config key's latest change on an application at a time.
#[derive(Serialize, Debug, PartialEq)]
pub struct ConfigInEffect {
    pub app: String,
    pub key: String,
    /// Absent when the change that set it states no value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub since: String,
    pub event: String,
}

/// The config in effect at `t` (Unix ms) on `app` and the applications it depends on within
/// `depth`: per application and key, the latest change at or before `t`.
pub fn config_in_effect(s: &Snapshot, ids: &Ids, app: Id, t: i64, depth: usize) -> anyhow::Result<Vec<ConfigInEffect>> {
    let history = config_history(s, ids)?;
    let mut out = Vec::new();
    for a in correlate::downstream(s, ids, app, depth, Some(t))?.into_keys() {
        let Some(changes) = history.get(&a) else { continue };
        let mut latest: FxHashMap<&str, &ConfigSet> = FxHashMap::default();
        for c in changes.iter().filter(|c| c.at_ms <= t) {
            latest.insert(&c.key, c);
        }
        let name = app_name(s, ids, a);
        out.extend(latest.into_values().map(|c| ConfigInEffect {
            app: name.clone(),
            key: c.key.clone(),
            value: c.value.clone(),
            since: term::format_millis(c.at_ms),
            event: vocab::compact(&literal(s, c.event).unwrap_or_default()),
        }));
    }
    out.sort_by(|x, y| (&x.app, &x.key).cmp(&(&y.app, &y.key)));
    Ok(out)
}

/// `seconds` in whole minutes when it is whole minutes, else in seconds.
fn span(seconds: i64, min: &str, s: &str) -> String {
    if seconds % 60 == 0 { format!("{}{min}", seconds / 60) } else { format!("{seconds}{s}") }
}

/// What a chronic mark says of the lookback before an incident.
pub fn chronic_span(lookback_s: i64) -> String {
    format!("in the {} before the incident", span(lookback_s, " min", " s"))
}

/// Q1: which recent events could explain this incident. Events whose series fired again and
/// again in the `lookback_s` before it (the correlation window) are marked chronic.
pub fn before(s: &Snapshot, incident: &str, window_s: i64, depth: usize, lookback_s: i64) -> anyhow::Result<Before> {
    let ids = Ids::new(s)?;
    let i = lookup(s, incident)?;
    let st = Settings { window_s, depth, ..Settings::default() };
    let (app, t, mut cands) = correlate::candidates(s, &ids, i, &st)?;
    correlate::mark_chronic(s, &ids, t - lookback_s * 1000, t, &chronic_span(lookback_s), cands.iter_mut())?;
    let beyond_window = if lookback_s > window_s {
        let shown: FxHashSet<Id> = cands.iter().map(|c| c.id).collect();
        let (_, _, wider) = correlate::candidates(s, &ids, i, &Settings { window_s: lookback_s, ..st.clone() })?;
        let events = wider.iter().filter(|c| !shown.contains(&c.id)).count();
        (events > 0).then(|| BeyondWindow { events, lookback: span(lookback_s, "m", "s") })
    } else {
        None
    };
    let (src, runbook) = (s.iri(evt::SOURCE_RECORD)?, s.iri(evt::RUNBOOK)?);
    let detail = |e: Id, p: Option<Id>| p.and_then(|p| s.object(e, p).ok().flatten()).and_then(|v| literal(s, v));
    let history = config_history(s, &ids)?;
    let valued = |c: &correlate::Signal| history.get(&c.app).and_then(|h| Some((h.as_slice(), h.iter().find(|x| x.event == c.id)?))).filter(|(_, x)| x.value.is_some());
    let mut scope: Vec<(String, usize)> = correlate::downstream(s, &ids, app, depth, Some(t))?.into_iter().map(|(a, d)| (app_name(s, &ids, a), d)).collect();
    scope.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    Ok(Before {
        incident: vocab::compact(&literal(s, i).unwrap_or_default()),
        app: app_name(s, &ids, app),
        at: term::format_millis(t),
        scope,
        withheld: correlate::withheld(s, &ids, app, depth, t)?,
        beyond_window,
        observed: unobserved(s, &ids, app, t, window_s, depth)?,
        events: cands
            .iter()
            .rev()
            .map(|c| BeforeEvent {
                at: term::format_millis(c.at_ms),
                minutes_before: ((t - c.at_ms) as f64 / 60_000.0 * 10.0).round() / 10.0,
                app: c.app_name.clone(),
                distance: c.distance,
                signal: c.kind.clone(),
                severity: (c.severity * 100.0).round() / 100.0,
                event: vocab::compact(&c.iri),
                source_record: detail(c.id, src),
                chronic: c.chronic.clone(),
                runbook: detail(c.id, runbook),
                value: valued(c).and_then(|(_, x)| x.value.clone()),
                previous: valued(c).and_then(|(h, x)| previous_value(s, h, x)),
            })
            .collect(),
    })
}

/// The time `when` names: an incident's opening time, or a time as `--known-at` takes it.
pub fn time_of(s: &Snapshot, when: &str) -> anyhow::Result<i64> {
    // A dateTime names no node; looking it up first would scan the quarantine to say so.
    if let Some(ms) = term::instant_millis(when) {
        return Ok(ms);
    }
    if let Ok(i) = lookup(s, when)
        && let Some(at) = s.iri(evt::AT)?
        && let Some(t) = s.object(i, at)?.and_then(term::millis)
    {
        return Ok(t);
    }
    crate::workspace::when_ms(when)
}

#[derive(Serialize)]
pub struct Blast {
    pub app: String,
    /// The time whose dependencies were followed, when one was given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The team that owned the application at `at`, or now without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub dependents: Vec<(String, usize)>,
    /// The owner of each dependent that has one, as `owner` is chosen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<(String, String)>,
    pub processes: Vec<(String, Vec<String>)>,
    pub open_incidents: Vec<String>,
    /// With `--at` an incident: the dependents with an event of their own in its correlation
    /// window, each with its strongest one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected: Option<Vec<Affected>>,
    /// With `--at` an incident: the dependents reached only through the dependency graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topology_only: Option<Vec<(String, usize)>>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Affected {
    pub app: String,
    pub distance: usize,
    pub signal: String,
    pub severity: f64,
    pub at: String,
    pub event: String,
}

/// The team that owned `app` at `at` (Unix ms): that of its latest dated ownership begun by
/// then, else its undated `ops:ownedBy`. Without `at`, its latest dated ownership.
pub fn owner_at(s: &Snapshot, ids: &Ids, app: Id, at: Option<i64>) -> anyhow::Result<Option<String>> {
    if let (Some(of), Some(team), Some(since)) = (s.iri(ops::OWNERSHIP_OF)?, s.iri(ops::OWNER_TEAM)?, s.iri(ops::OWNED_SINCE)?) {
        let mut best: Option<(i64, Id)> = None;
        for o in s.subjects(of, app)? {
            let (Some(t), Some(tm)) = (s.object(o, since)?.and_then(term::millis), s.object(o, team)?) else { continue };
            if at.is_none_or(|at| t <= at) && best.is_none_or(|(b, bt)| (t, tm) > (b, bt)) {
                best = Some((t, tm));
            }
        }
        if let Some((_, tm)) = best {
            return Ok(Some(app_name(s, ids, tm)));
        }
    }
    let Some(p) = s.iri(ops::OWNED_BY)? else { return Ok(None) };
    Ok(s.object(app, p)?.map(|t| app_name(s, ids, t)))
}

/// Q2: which services and business processes this failure might affect. With `at`, only through
/// dependencies that held then: an incident (its opening time, and then the dependents are
/// split by whether they had an event of their own in its correlation window), or a time as
/// [`time_of`] reads it.
pub fn blast(s: &Snapshot, app: &str, depth: usize, at: Option<&str>, st: &Settings) -> anyhow::Result<Blast> {
    let ids = Ids::new(s)?;
    let a = lookup(s, app)?;
    let incident = match at {
        Some(w) if term::instant_millis(w).is_none() => lookup(s, w).ok().filter(|&i| ids.incident.is_some_and(|c| s.contains([i, ids.ty, c]).unwrap_or(false))),
        _ => None,
    };
    let at = at.map(|w| time_of(s, w)).transpose()?;
    let ups = correlate::upstream(s, &ids, a, depth, at)?;
    let mut processes: FxHashMap<String, Vec<String>> = FxHashMap::default();
    let mut open = Vec::new();
    let supports = s.iri(ops::SUPPORTS)?;
    let status = s.iri(inc::STATUS)?;
    let resolved_at = s.iri(inc::RESOLVED_AT)?;
    for &(x, _) in ups.iter().chain([(a, 0)].iter()) {
        if let Some(p) = supports {
            for proc_ in s.objects(x, p)? {
                processes.entry(app_name(s, &ids, proc_)).or_default().push(app_name(s, &ids, x));
            }
        }
        if let Some(c) = ids.incident {
            for i in s.subjects(ids.on, x)? {
                if s.contains([i, ids.ty, c])? {
                    let state = match status {
                        Some(st) => s.object(i, st)?.and_then(|v| literal(s, v)),
                        None => None,
                    };
                    let resolved = match resolved_at {
                        Some(r) => s.object(i, r)?,
                        None => None,
                    };
                    // A stated status decides now, since a reopened incident can keep an old
                    // resolved time; without one, a resolved time means closed. The status is
                    // today's, so at a time the times decide: open if it had opened by then and
                    // was not resolved by then. Without a resolved time, the status decides.
                    let stated_closed = state.as_deref().is_some_and(|st| st.eq_ignore_ascii_case("resolved") || st.eq_ignore_ascii_case("closed"));
                    let closed = match at {
                        Some(t) => {
                            let opened = s.object(i, ids.at)?.and_then(term::millis);
                            opened.is_none_or(|o| o > t) || resolved.and_then(term::millis).map_or(stated_closed, |r| r <= t)
                        }
                        None if state.is_some() => stated_closed,
                        None => resolved.is_some(),
                    };
                    if !closed {
                        open.push(vocab::compact(&literal(s, i).unwrap_or_default()));
                    }
                }
            }
        }
    }
    let (affected, topology_only) = match incident {
        Some(i) => {
            let (_, _, cands) = correlate::causes(s, &ids, i, &Settings { ignore_dependencies: true, ..st.clone() })?;
            let mut strongest: FxHashMap<Id, &correlate::Signal> = FxHashMap::default();
            for c in &cands {
                let e = strongest.entry(c.app).or_insert(c);
                if c.severity > e.severity {
                    *e = c;
                }
            }
            let (mut hit, mut miss) = (Vec::new(), Vec::new());
            for &(x, d) in &ups {
                match strongest.get(&x) {
                    Some(c) => hit.push(Affected { app: app_name(s, &ids, x), distance: d, signal: c.kind.clone(), severity: (c.severity * 100.0).round() / 100.0, at: term::format_millis(c.at_ms), event: vocab::compact(&c.iri) }),
                    None => miss.push((app_name(s, &ids, x), d)),
                }
            }
            (Some(hit), Some(miss))
        }
        None => (None, None),
    };
    let mut owners = Vec::new();
    for &(x, _) in &ups {
        if let Some(o) = owner_at(s, &ids, x, at)? {
            owners.push((app_name(s, &ids, x), o));
        }
    }
    let mut processes: Vec<(String, Vec<String>)> = processes.into_iter().collect();
    processes.sort();
    open.sort();
    Ok(Blast {
        app: app_name(s, &ids, a),
        at: at.map(term::format_millis),
        owner: owner_at(s, &ids, a, at)?,
        dependents: ups.into_iter().map(|(x, d)| (app_name(s, &ids, x), d)).collect(),
        owners,
        processes,
        open_incidents: open,
        affected,
        topology_only,
    })
}

#[derive(Serialize, Clone)]
pub struct Similar {
    pub incident: String,
    pub similarity: f64,
    pub app: String,
    pub at: String,
    pub causes: Vec<String>,
    pub cause_apps: Vec<String>,
    pub mitigations: Vec<String>,
    pub title: Option<String>,
    /// Roots people rejected on that incident: what it was found not to be.
    pub ruled_out: Vec<RuledOut>,
    /// The chat threads that name that incident, oldest first: where its cause was discussed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ThreadRef>,
    /// With an accepted cause, the deployments and config changes on each cause's application
    /// from that incident's resolution (or its opening plus the correlation window) until this
    /// one opened, oldest first. Empty when nothing changed; absent without an accepted cause.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_since: Option<Vec<Change>>,
}

/// A deployment or config change the store holds.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Change {
    pub app: String,
    pub signal: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub event: String,
}

/// The deployments and config changes on `apps` at `[from, to)` (Unix ms), oldest first.
fn changes_on(s: &Snapshot, ids: &Ids, apps: &[Id], from: i64, to: i64) -> anyhow::Result<Vec<Change>> {
    let mut out = Vec::new();
    if from >= to {
        return Ok(vec![]);
    }
    let (deploy, config, version, summary) = (s.iri(evt::DEPLOYMENT)?, s.iri(evt::CONFIG_CHANGE)?, s.iri(evt::VERSION)?, s.iri(evt::SUMMARY)?);
    let text = |e: Id, p: Option<Id>| p.and_then(|p| s.object(e, p).ok().flatten()).and_then(|v| literal(s, v));
    for &a in apps {
        for (t, e) in s.events_on(a, term::time_id(from), term::time_id(to - 1))? {
            let (signal, version, key) = if deploy.is_some_and(|c| s.contains([e, ids.ty, c]).unwrap_or(false)) {
                ("DEPLOYMENT", text(e, version), None)
            } else if config.is_some_and(|c| s.contains([e, ids.ty, c]).unwrap_or(false)) {
                ("CONFIG_CHANGE", None, text(e, summary))
            } else {
                continue;
            };
            out.push((t, Change { app: app_name(s, ids, a), signal: signal.into(), at: term::format_millis(term::millis(t).unwrap_or(0)), version, key, event: vocab::compact(&literal(s, e).unwrap_or_default()) }));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.event.cmp(&b.1.event)));
    out.dedup();
    Ok(out.into_iter().map(|(_, c)| c).collect())
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ThreadRef {
    pub thread: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// The threads `disc:about` an incident, oldest first; with `before` (Unix ms), only those known
/// to have started before it.
fn threads_about(s: &Snapshot, incident: Id, before: Option<i64>) -> anyhow::Result<Vec<ThreadRef>> {
    let Some(about) = s.iri(disc::ABOUT)? else { return Ok(vec![]) };
    let (at_p, channel_p, category_p) = (s.iri(disc::AT)?, s.iri(disc::CHANNEL)?, s.iri(disc::CATEGORY)?);
    let value = |n: Id, p: Option<Id>| -> anyhow::Result<Option<String>> { Ok(match p { Some(p) => s.object(n, p)?.and_then(|v| literal(s, v)), None => None }) };
    let mut out: Vec<(i64, ThreadRef)> = Vec::new();
    for n in s.subjects(about, incident)? {
        let at = match at_p { Some(p) => s.object(n, p)?.and_then(term::millis), None => None };
        if before.is_some_and(|b| at.is_none_or(|at| at >= b)) {
            continue;
        }
        let thread = ThreadRef { thread: vocab::compact(&literal(s, n).unwrap_or_default()), at: at.map(term::format_millis), channel: value(n, channel_p)?, category: value(n, category_p)? };
        out.push((at.unwrap_or(i64::MIN), thread));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.thread.cmp(&b.1.thread)));
    Ok(out.into_iter().map(|(_, t)| t).collect())
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RuledOut {
    pub app: String,
    pub signal: String,
    pub evidence: Vec<String>,
}

/// An incident's signature: (application, signal) pairs seen before it, summed over their events'
/// strengths. Strength saturates at 1, so a max made every strongly anomalous application look
/// alike; the sum keeps how much of the onset each application carries.
type Signature = FxHashMap<(String, String), f64>;

/// The correlation signatures of incidents, each computed once. `past` and `similar` compare an
/// incident with every other one, so a loop over incidents would otherwise compute each
/// signature once per incident. One `Signatures` serves one snapshot and one set of settings.
#[derive(Default)]
pub struct Signatures(FxHashMap<Id, Signature>);

impl Signatures {
    fn of(&mut self, s: &Snapshot, ids: &Ids, i: Id, st: &Settings) -> anyhow::Result<&Signature> {
        Ok(match self.0.entry(i) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(signature(s, ids, i, st)?),
        })
    }
}

fn signature(s: &Snapshot, ids: &Ids, i: Id, st: &Settings) -> anyhow::Result<Signature> {
    let st = Settings { window_s: st.signature_window_s, ..st.clone() };
    let (_, _, cands) = correlate::causes(s, ids, i, &st)?;
    let mut sig: FxHashMap<(String, String), f64> = FxHashMap::default();
    for c in cands {
        *sig.entry((c.app_name, c.kind)).or_default() += 0.3 + 0.7 * c.severity;
    }
    Ok(sig)
}

fn cosine(a: &Signature, b: &Signature) -> f64 {
    let dot: f64 = a.iter().filter_map(|(k, v)| b.get(k).map(|w| v * w)).sum();
    let na: f64 = a.values().map(|v| v * v).sum::<f64>().sqrt();
    let nb: f64 = b.values().map(|v| v * v).sum::<f64>().sqrt();
    if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na * nb) }
}

/// One closed-vocabulary fact an incident states about itself.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Stated {
    On(Id),
    FaultType(Id),
    FaultClass(Id),
}

/// An incident's stated signature: the application it is on, its stated fault type and the
/// fault class proposed from its title. Every value is an application of the catalog or a
/// closed-vocabulary literal, so equal means the same. Accepted causes are left out: an
/// incident's own verdict would then pick the past incidents that share its answer.
fn statement(s: &Snapshot, ids: &Ids, i: Id) -> anyhow::Result<FxHashSet<Stated>> {
    let mut out = FxHashSet::default();
    if let Some(a) = s.object(i, ids.on)? {
        out.insert(Stated::On(a));
    }
    if let Some(p) = s.iri(inc::FAULT_TYPE)? {
        out.extend(s.objects(i, p)?.into_iter().map(Stated::FaultType));
    }
    if let Some(p) = s.iri(inc::FAULT_CLASS)? {
        let unknown = s.id(&oxrdf::Literal::new_simple_literal("UNKNOWN").into())?;
        out.extend(s.objects(i, p)?.into_iter().filter(|v| Some(*v) != unknown).map(Stated::FaultClass));
    }
    Ok(out)
}

fn overlap(a: &FxHashSet<Stated>, b: &FxHashSet<Stated>) -> f64 {
    if a.is_empty() || b.is_empty() { 0.0 } else { a.intersection(b).count() as f64 / ((a.len() * b.len()) as f64).sqrt() }
}

/// Reciprocal rank fusion (Cormack et al. 2009, k = 60) of two scores per item. Equal scores
/// share a rank, so a ranking that cannot tell items apart leaves the other's order alone.
fn fuse(scores: &[(f64, f64)]) -> Vec<f64> {
    let rank = |pick: fn(&(f64, f64)) -> f64| {
        let mut sorted: Vec<f64> = scores.iter().map(pick).collect();
        sorted.sort_by(|x, y| y.total_cmp(x));
        move |v: f64| 1.0 + sorted.partition_point(|&w| w > v) as f64
    };
    let (ra, rb) = (rank(|x| x.0), rank(|x| x.1));
    scores.iter().map(|&(a, b)| 1.0 / (60.0 + ra(a)) + 1.0 / (60.0 + rb(b))).collect()
}

/// The application of a cause: from its telemetry, or from the verdict that judged it once the
/// telemetry is gone.
fn cause_app(s: &Snapshot, ids: &Ids, e: Id) -> anyhow::Result<Option<Id>> {
    if let Some(a) = s.object(e, ids.on)? {
        return Ok(Some(a));
    }
    let (Some(root), Some(root_on)) = (s.iri(corr::ROOT_CAUSE)?, s.iri(rca::ROOT_ON)?) else { return Ok(None) };
    for c in s.subjects(root, e)? {
        if let Some(&v) = verdicts(s, c)?.last()
            && let Some(a) = s.object(v, root_on)?
        {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

/// What people did in an incident, by time: the actions whose thread names it, and the actions
/// on its application from when it opened until it was resolved, or for the correlation window
/// when it has no resolved time. Each reads `KIND app at TIME: words`.
fn actions_in(s: &Snapshot, ids: &Ids, incident: Id, app: Id, at: i64, st: &Settings) -> anyhow::Result<Vec<String>> {
    let (Some(class), Some(kind_p)) = (s.iri(evt::OPERATOR_ACTION)?, s.iri(evt::ACTION_KIND)?) else { return Ok(vec![]) };
    let until = s.iri(inc::RESOLVED_AT)?.and_then(|p| s.object(incident, p).ok().flatten()).and_then(term::millis).unwrap_or(at + st.window_s * 1000);
    let mut found: Vec<Id> = s.events_on(app, term::time_id(at), term::time_id(until))?.into_iter().map(|(_, e)| e).collect();
    if let Some(p) = s.iri(evt::DURING)? {
        found.extend(s.subjects(p, incident)?);
    }
    let summary = s.iri(evt::SUMMARY)?;
    let mut out = Vec::new();
    for e in found {
        if !s.contains([e, ids.ty, class])? {
            continue;
        }
        let (Some(t), Some(on)) = (s.object(e, ids.at)?.and_then(term::millis), s.object(e, ids.on)?) else { continue };
        let get = |p: Option<Id>| p.and_then(|p| s.object(e, p).ok().flatten()).and_then(|v| literal(s, v)).unwrap_or_default();
        out.push((t, format!("{} {} at {}: {}", get(Some(kind_p)), app_name(s, ids, on), term::format_millis(t), get(summary))));
    }
    out.sort();
    out.dedup();
    Ok(out.into_iter().map(|(_, m)| m).collect())
}

/// A root a verdict judged: its application and signal as the verdict kept them, so they
/// outlive the root's telemetry.
struct JudgedRoot {
    accepted: bool,
    app: Option<Id>,
    signal: String,
    evidence: Vec<String>,
}

/// The current verdict on each chain of `incident`; a verdict a later one superseded is history.
fn judged_roots(s: &Snapshot, incident: Id) -> anyhow::Result<Vec<JudgedRoot>> {
    let (Some(leads), Some(state)) = (s.iri(vocab::corr::LEADS_TO)?, s.iri(vocab::rca::STATE)?) else { return Ok(vec![]) };
    let (root_on, root_signal, root_class, evidence) = (s.iri(vocab::rca::ROOT_ON)?, s.iri(vocab::rca::ROOT_SIGNAL)?, s.iri(vocab::rca::ROOT_CLASS)?, s.iri(vocab::rca::EVIDENCE)?);
    let mut out = Vec::new();
    for chain in s.subjects(leads, incident)? {
        if let Some(&v) = verdicts(s, chain)?.last() {
            let text = |p: Option<Id>| p.and_then(|p| s.object(v, p).ok().flatten()).and_then(|o| literal(s, o));
            let Some(state) = text(Some(state)) else { continue };
            let signal = text(root_signal).or_else(|| text(root_class).map(|c| c.rsplit('#').next().unwrap_or("").to_uppercase())).unwrap_or_default();
            let mut evidence = correlate::texts(s, v, evidence)?;
            evidence.sort();
            out.push(JudgedRoot { accepted: state == "accepted", app: root_on.and_then(|p| s.object(v, p).ok().flatten()), signal, evidence });
        }
    }
    Ok(out)
}

/// Incidents that resemble `i`, best match first: the incident, its similarity, application
/// and time. Past ones only, unless `past_any_time`. An incident with telemetry is compared by
/// its telemetry signature, and the stated signature reorders the matches by rank fusion; one
/// without telemetry is compared by what it states. The similarity is the cosine of the
/// signature that chose the candidates.
fn resembling(s: &Snapshot, ids: &Ids, i: Id, st: &Settings, sigs: &mut Signatures) -> anyhow::Result<Vec<(Id, f64, Id, i64)>> {
    let (_, t) = correlate::incident_anchor(s, ids, i)?;
    let mine_empty = sigs.of(s, ids, i, st)?.is_empty();
    let stated = statement(s, ids, i)?;
    let Some(c) = ids.incident else { return Ok(vec![]) };
    let mut out = Vec::new();
    let mut scores = Vec::new();
    for other in s.subjects(ids.ty, c)? {
        if other == i {
            continue;
        }
        let Ok((app, at)) = correlate::incident_anchor(s, ids, other) else { continue };
        if at >= t && !st.past_any_time {
            continue;
        }
        let round = |x: f64| (x.max(0.0) * 1000.0).round() / 1000.0;
        let told = round(overlap(&stated, &statement(s, ids, other)?));
        let similarity = if mine_empty {
            told
        } else {
            sigs.of(s, ids, other, st)?;
            round(cosine(&sigs.0[&i], &sigs.0[&other]))
        };
        if similarity == 0.0 {
            continue;
        }
        scores.push((similarity, told));
        out.push((other, similarity, app, at));
    }
    let mut ranked: Vec<(f64, (Id, f64, Id, i64))> = fuse(&scores).into_iter().zip(out).collect();
    ranked.sort_by(|(fx, x), (fy, y)| fy.total_cmp(fx).then(y.1.total_cmp(&x.1)).then(y.3.cmp(&x.3)));
    Ok(ranked.into_iter().map(|(_, x)| x).collect())
}

/// Q3: past incidents that resemble this one, with their accepted causes and mitigations, and
/// the roots people rejected on them.
pub fn similar(s: &Snapshot, incident: &str, st: &Settings, limit: usize, sigs: &mut Signatures) -> anyhow::Result<Vec<Similar>> {
    let ids = Ids::new(s)?;
    let i = lookup(s, incident)?;
    // A thread started once this incident opened may already discuss it.
    let opened = correlate::incident_anchor(s, &ids, i)?.1;
    let before = if st.past_any_time { None } else { Some(opened) };
    let (cause_p, mit_p, title_p, resolved_p) = (s.iri(inc::CAUSE)?, s.iri(inc::MITIGATION)?, s.iri(inc::TITLE)?, s.iri(inc::RESOLVED_AT)?);
    let mut out = Vec::new();
    for (other, similarity, app, at) in resembling(s, &ids, i, st, sigs)?.into_iter().take(limit) {
        let causes: Vec<Id> = cause_p.map(|p| s.objects(other, p)).transpose()?.unwrap_or_default();
        let mut roots: Vec<Id> = causes.iter().map(|&e| cause_app(s, &ids, e)).collect::<anyhow::Result<Vec<_>>>()?.into_iter().flatten().collect();
        roots.sort_unstable();
        roots.dedup();
        let changed_since = if roots.is_empty() {
            None
        } else {
            let ended = resolved_p.and_then(|p| s.object(other, p).ok().flatten()).and_then(term::millis).unwrap_or(at + st.window_s * 1000);
            Some(changes_on(s, &ids, &roots, ended, opened)?)
        };
        let mut ruled_out: Vec<RuledOut> = judged_roots(s, other)?.into_iter().filter(|v| !v.accepted).map(|v| RuledOut { app: v.app.map(|a| app_name(s, &ids, a)).unwrap_or_default(), signal: v.signal, evidence: v.evidence }).collect();
        ruled_out.sort_by(|a, b| (&a.app, &a.signal).cmp(&(&b.app, &b.signal)));
        out.push(Similar {
            incident: vocab::compact(&literal(s, other).unwrap_or_default()),
            similarity,
            app: app_name(s, &ids, app),
            at: term::format_millis(at),
            cause_apps: causes.iter().map(|&e| cause_app(s, &ids, e)).collect::<anyhow::Result<Vec<_>>>()?.into_iter().flatten().map(|a| app_name(s, &ids, a)).collect(),
            causes: causes.iter().filter_map(|&e| literal(s, e)).map(|x| vocab::compact(&x)).collect(),
            mitigations: mit_p.map(|p| s.objects(other, p)).transpose()?.unwrap_or_default().into_iter().filter_map(|v| literal(s, v)).chain(actions_in(s, &ids, other, app, at, st)?).collect(),
            title: title_p.and_then(|p| s.object(other, p).ok().flatten()).and_then(|v| literal(s, v)),
            ruled_out,
            threads: threads_about(s, other, before)?,
            changed_since,
        });
    }
    Ok(out)
}

/// How many similar incidents with an accepted cause `chains` consults.
const PAST_TOP: usize = 3;

/// The accepted causes of the `PAST_TOP` incidents most like `i` that have one, most similar
/// first. Empty, and free, in a store without verdicts.
pub fn past(s: &Snapshot, ids: &Ids, i: Id, st: &Settings, sigs: &mut Signatures) -> anyhow::Result<Vec<correlate::PastRoot>> {
    let mut past = Vec::new();
    if s.iri(vocab::rca::STATE)?.is_none() {
        return Ok(past);
    }
    let mut incidents = 0;
    for (other, similarity, _, _) in resembling(s, ids, i, st, sigs)? {
        let incident = vocab::compact(&literal(s, other).unwrap_or_default());
        let mut roots: Vec<correlate::PastRoot> = judged_roots(s, other)?
            .into_iter()
            .filter(|v| v.accepted)
            .map(|v| correlate::PastRoot { incident: incident.clone(), similarity, app: v.app.map(|a| app_name(s, ids, a)).unwrap_or_default(), signal: v.signal, evidence: v.evidence })
            .collect();
        if roots.is_empty() {
            continue;
        }
        roots.sort_by(|a, b| (&a.app, &a.signal).cmp(&(&b.app, &b.signal)));
        past.extend(roots);
        incidents += 1;
        if incidents == PAST_TOP {
            break;
        }
    }
    Ok(past)
}

/// `ograph chains`: the chains of an incident, ranked and marked with the causes people accepted
/// on the incidents most like it.
/// Chain events whose series fired again and again in the window before the incident are
/// marked chronic; the ranking does not change.
pub fn chains(s: &Snapshot, ids: &Ids, i: Id, st: &Settings, sigs: &mut Signatures) -> anyhow::Result<correlate::Analysis> {
    let past = past(s, ids, i, st, sigs)?;
    chains_with(s, ids, i, st, &past, correlate::causes(s, ids, i, st)?)
}

/// [`chains`] given the past and the [`correlate::causes`] of the incident, already read.
pub fn chains_with(s: &Snapshot, ids: &Ids, i: Id, st: &Settings, past: &[correlate::PastRoot], causes: (Id, i64, Vec<correlate::Signal>)) -> anyhow::Result<correlate::Analysis> {
    let cands = if st.against { causes.2.clone() } else { vec![] };
    let mut a = correlate::analyze_with(s, ids, i, st, past, causes)?;
    if st.against {
        let t = a.at_ms;
        correlate::mark_against(s, ids, st, &mut a, cands, t)?;
    }
    for r in &mut a.apps {
        if let Some(root) = r.chain.as_ref().map(|c| &c.root).filter(|root| root.kind == "DEPLOYMENT") {
            r.rollback_to = Some(rollback_to(s, ids, root)?);
        }
    }
    let t = a.at_ms;
    let sigs = a.apps.iter_mut().filter_map(|r| r.chain.as_mut()).flat_map(correlate::Chain::events_mut);
    correlate::mark_chronic(s, ids, t - st.window_s * 1000, t, &chronic_span(st.window_s), sigs)?;
    let fresh = a.apps.iter().filter_map(|r| r.chain.as_ref()).filter(|c| c.root.chronic.is_none()).map(|c| c.confidence);
    let fresh = fresh.fold(0.0, f64::max);
    a.fresh_confidence = Some(fresh);
    a.inconclusive = st.abstain.then_some(fresh < correlate::INCONCLUSIVE_BELOW);
    Ok(a)
}

/// The version the root deployment's application ran before it: the latest earlier deployment
/// of that application in the view whose version differs from the root's. A version the
/// deployments source could not read is not one to roll back to.
fn rollback_to(s: &Snapshot, ids: &Ids, root: &correlate::Signal) -> anyhow::Result<correlate::Rollback> {
    let (Some(deployment), Some(version)) = (s.iri(evt::DEPLOYMENT)?, s.iri(evt::VERSION)?) else { return Ok(correlate::Rollback::NoneKnown) };
    let version_of = |e: Id| s.object(e, version).ok().flatten().and_then(|v| literal(s, v));
    let mine = version_of(root.id);
    let earlier = s.events_on(root.app, term::time_id(0), term::time_id(root.at_ms - 1))?;
    for &(t, e) in earlier.iter().rev() {
        if !s.contains([e, ids.ty, deployment])? {
            continue;
        }
        let v = version_of(e);
        if v == mine && mine.as_deref() != Some(crate::enrich::records::UNKNOWN_VERSION) {
            continue;
        }
        return Ok(match v.filter(|v| v != crate::enrich::records::UNKNOWN_VERSION) {
            Some(version) => correlate::Rollback::Known { version, deployed: term::format_millis(term::millis(t).unwrap_or_default()), event: vocab::compact(&literal(s, e).unwrap_or_default()) },
            None => correlate::Rollback::NoneKnown,
        });
    }
    Ok(correlate::Rollback::NoneKnown)
}

#[derive(Serialize)]
pub struct Provenance {
    pub node: String,
    pub facts: Vec<FactProvenance>,
    pub quarantined: Vec<(String, String)>,
    /// For a chain, every verdict on it, oldest first; the last is the current one.
    pub verdicts: Vec<VerdictEvent>,
    /// For a detected event, set when its series fired again and again within the lookback of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chronic: Option<String>,
    /// For an incident, the team that owned its application when it opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// For an incident, the config in effect when it opened on its application and the
    /// applications it depends on: per key, the latest change by then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub config: Vec<ConfigInEffect>,
}

#[derive(Serialize)]
pub struct VerdictEvent {
    pub verdict: String,
    pub state: String,
    pub by: String,
    pub at: String,
    pub evidence: Vec<String>,
    /// The rank the chain had when it was judged, if correlation ranked it then.
    pub rank: Option<String>,
    pub superseded_by: Option<String>,
}

/// The verdicts on a chain, oldest first: each one but the last is `rca:supersededBy` the next.
pub fn verdicts(s: &Snapshot, chain: Id) -> anyhow::Result<Vec<Id>> {
    let Some(on) = s.iri(rca::ON_CHAIN)? else { return Ok(vec![]) };
    let mut events = s.subjects(on, chain)?;
    events.sort_unstable();
    let next: FxHashMap<Id, Id> = match s.iri(rca::SUPERSEDED_BY)? {
        Some(p) => events.iter().filter_map(|&v| s.object(v, p).ok().flatten().map(|n| (v, n))).collect(),
        None => FxHashMap::default(),
    };
    let later: FxHashSet<Id> = next.values().copied().collect();
    let mut order: Vec<Id> = Vec::with_capacity(events.len());
    let mut cur = events.iter().copied().find(|v| !later.contains(v));
    while let Some(v) = cur.filter(|v| !order.contains(v)) {
        order.push(v);
        cur = next.get(&v).copied();
    }
    // A history the links do not order (an edited store) keeps every verdict, by id.
    order.extend(events.into_iter().filter(|v| !order.contains(v)).collect::<Vec<_>>());
    Ok(order)
}

pub(crate) fn verdict_event(s: &Snapshot, v: Id) -> anyhow::Result<VerdictEvent> {
    let one = |p: &str| -> anyhow::Result<Option<String>> { Ok(s.iri(p)?.and_then(|p| s.object(v, p).ok().flatten()).and_then(|o| literal(s, o))) };
    let mut evidence: Vec<String> = match s.iri(rca::EVIDENCE)? {
        Some(p) => s.objects(v, p)?.into_iter().filter_map(|o| literal(s, o)).collect(),
        None => vec![],
    };
    evidence.sort();
    Ok(VerdictEvent {
        verdict: vocab::compact(&literal(s, v).unwrap_or_default()),
        state: one(rca::STATE)?.unwrap_or_default(),
        by: one(rca::BY)?.unwrap_or_default(),
        at: one(rca::AT)?.unwrap_or_default(),
        evidence,
        rank: one(rca::RANK)?,
        superseded_by: one(rca::SUPERSEDED_BY)?.map(|x| vocab::compact(&x)),
    })
}

#[derive(Serialize)]
pub struct Replay {
    /// The hash of `config.toml`'s settings and of the settings replayed, as chains store them.
    pub config_settings: String,
    pub settings: String,
    /// Stored chains ranked under other settings than `config.toml`'s: a harvest would move them.
    pub stale_chains: usize,
    pub verdicts: Vec<Replayed>,
    /// Verdicts the configured settings agree with and the replayed settings contradict.
    pub flips: usize,
    /// The reverse: verdicts only the replayed settings agree with.
    pub fixed: usize,
    /// Verdicts the replayed settings contradict, flipped or not.
    pub contradicted: usize,
}

#[derive(Serialize)]
pub struct Replayed {
    pub incident: String,
    pub chain: String,
    pub state: String,
    pub app: String,
    /// The chain's rank when it was judged.
    pub judged_rank: Option<String>,
    /// Under the configured settings, then under the replayed ones.
    pub before: Judged,
    pub after: Judged,
    /// "lost rank 1" or "dropped out" for an accepted chain, "rose to rank 1" for a rejected one,
    /// when the configured settings agree with the verdict and the replayed ones do not.
    pub flip: Option<&'static str>,
}

#[derive(Serialize)]
pub struct Judged {
    /// The rank of the judged root's application, and of the judged chain.
    pub app_rank: Option<usize>,
    pub chain_rank: Option<usize>,
    pub contradicts: Option<Contradiction>,
}

/// How a ranking contradicts a verdict.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Contradiction {
    /// An accepted root's application ranks, but not first.
    BelowRank1,
    /// An accepted root's application is not among the `max_chains` a harvest stores.
    DroppedOut,
    /// A rejected chain ranks first.
    AtRank1,
}

impl Contradiction {
    pub fn name(self) -> &'static str {
        match self {
            Self::BelowRank1 => "below rank 1",
            Self::DroppedOut => "dropped out",
            Self::AtRank1 => "at rank 1",
        }
    }

    /// What a change of settings that brings it about does to the verdict.
    pub fn flip(self) -> &'static str {
        match self {
            Self::BelowRank1 => "lost rank 1",
            Self::DroppedOut => "dropped out",
            Self::AtRank1 => "rose to rank 1",
        }
    }
}

/// An accepted verdict holds while its root's application ranks first, as `chains` would print
/// it; it has dropped out when that application is not among the `max_chains` a harvest stores.
/// A rejected verdict condemns its chain, not the application, so only that chain at rank 1
/// contradicts it.
fn judge(state: &str, a: Option<&correlate::Analysis>, app: &str, chain: &str, max_chains: usize) -> Judged {
    let ranked = a.map(|a| a.apps.as_slice()).unwrap_or_default();
    let app_rank = ranked.iter().position(|r| r.app == app).map(|k| k + 1);
    let chain_rank = ranked.iter().position(|r| r.chain.as_ref().is_some_and(|c| c.id == chain)).map(|k| k + 1);
    let contradicts = match (state, app_rank) {
        ("accepted", Some(1)) => None,
        ("accepted", Some(k)) if k <= max_chains => Some(Contradiction::BelowRank1),
        ("accepted", _) => Some(Contradiction::DroppedOut),
        _ if chain_rank == Some(1) => Some(Contradiction::AtRank1),
        _ => None,
    };
    Judged { app_rank, chain_rank, contradicts }
}

/// The ranking a harvest stores: the past is read only when `precedent_weight` lets it move a rank.
fn ranked(s: &Snapshot, ids: &Ids, i: Id, st: &Settings, sigs: &mut Signatures) -> anyhow::Result<correlate::Analysis> {
    let past = if st.precedent_weight > 0.0 { past(s, ids, i, st, sigs)? } else { vec![] };
    correlate::analyze(s, ids, i, st, &past)
}

/// `ograph replay`: correlation again for every incident with a current verdict, under the
/// configured settings and under `st`, paired, so a flip is a verdict that `st` alone breaks.
pub fn replay(s: &Snapshot, st: &Settings, config: &Settings) -> anyhow::Result<Replay> {
    let ids = Ids::new(s)?;
    let (config_settings, settings) = (config.hash(), st.hash());
    let paired = config_settings != settings;
    let mut out = Replay { config_settings, settings, stale_chains: 0, verdicts: vec![], flips: 0, fixed: 0, contradicted: 0 };
    if let (Some(rank), Some(sp)) = (s.iri(corr::RANK)?, s.iri(corr::SETTINGS)?) {
        let current = s.id(&oxrdf::Literal::new_simple_literal(&out.config_settings).into())?;
        for q in s.quads([None, Some(rank), None], GraphSel::Union) {
            let c = q?[0];
            out.stale_chains += usize::from(current.is_none() || s.object(c, sp)? != current);
        }
    }
    let (Some(ty), Some(verdict), Some(on_chain)) = (s.iri(vocab::RDF_TYPE)?, s.iri(rca::VERDICT)?, s.iri(rca::ON_CHAIN)?) else { return Ok(out) };
    let sup = s.iri(rca::SUPERSEDED_BY)?;
    let get = |x: Id, p: &str| -> anyhow::Result<Option<Id>> { Ok(match s.iri(p)? { Some(p) => s.object(x, p)?, None => None }) };
    let mut analyses: FxHashMap<Id, [Option<correlate::Analysis>; 2]> = FxHashMap::default();
    let (mut config_sigs, mut sigs) = (Signatures::default(), Signatures::default());
    for v in s.subjects(ty, verdict)? {
        if let Some(p) = sup
            && s.object(v, p)?.is_some()
        {
            continue;
        }
        let Some(chain) = s.object(v, on_chain)? else { continue };
        let Some(incident) = get(chain, corr::LEADS_TO)? else { continue };
        let [parent, candidate] = analyses.entry(incident).or_insert_with(|| {
            let parent = ranked(s, &ids, incident, config, &mut config_sigs).ok();
            let candidate = if paired { ranked(s, &ids, incident, st, &mut sigs).ok() } else { parent.clone() };
            [parent, candidate]
        });
        let chain_iri = literal(s, chain).unwrap_or_default();
        let app = get(v, rca::ROOT_ON)?.map(|a| app_name(s, &ids, a)).unwrap_or_default();
        let state = get(v, rca::STATE)?.and_then(|x| literal(s, x)).unwrap_or_default();
        let before = judge(&state, parent.as_ref(), &app, &chain_iri, config.max_chains);
        let after = judge(&state, candidate.as_ref(), &app, &chain_iri, st.max_chains);
        let flip = if before.contradicts.is_none() { after.contradicts.map(Contradiction::flip) } else { None };
        out.flips += usize::from(flip.is_some());
        out.fixed += usize::from(before.contradicts.is_some() && after.contradicts.is_none());
        out.contradicted += usize::from(after.contradicts.is_some());
        out.verdicts.push(Replayed {
            incident: get(incident, inc::ID)?.and_then(|x| literal(s, x)).unwrap_or_else(|| vocab::compact(&literal(s, incident).unwrap_or_default())),
            chain: vocab::compact(&chain_iri),
            state,
            app,
            judged_rank: get(v, rca::RANK)?.and_then(|x| literal(s, x)),
            before,
            after,
            flip,
        });
    }
    out.verdicts.sort_by(|a, b| (&a.incident, &a.chain).cmp(&(&b.incident, &b.chain)));
    Ok(out)
}

#[derive(Serialize)]
pub struct FactProvenance {
    pub predicate: String,
    pub object: String,
    pub graphs: Vec<GraphInfo>,
    pub model: Option<(String, String, String)>,
}

#[derive(Serialize, Clone)]
pub struct GraphInfo {
    pub graph: String,
    pub source: Option<String>,
    pub extractor: Option<String>,
    pub harvested_at: Option<String>,
    pub status: Option<String>,
}

fn graph_info(s: &Snapshot, g: Id, cache: &mut FxHashMap<Id, GraphInfo>) -> GraphInfo {
    if let Some(i) = cache.get(&g) {
        return i.clone();
    }
    let get = |p: &str| s.iri(p).ok().flatten().and_then(|pid| s.quads([Some(g), Some(pid), None], GraphSel::Named(g)).next()?.ok()).and_then(|q| literal(s, q[2]));
    let info = GraphInfo { graph: vocab::compact(&literal(s, g).unwrap_or_default()), source: get(harv::SOURCE), extractor: get(harv::EXTRACTOR), harvested_at: get(harv::AT), status: get(harv::STATUS) };
    cache.insert(g, info.clone());
    info
}

#[derive(Serialize, Debug, PartialEq)]
pub struct FactChange {
    /// `added`, `removed`, or `changed` when one value of a subject's property replaced another.
    pub change: &'static str,
    pub at: String,
    pub subject: String,
    pub predicate: String,
    pub object: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    pub graph: String,
    pub source: Option<String>,
    pub extractor: Option<String>,
}

/// What the sources stated at the time of `then` (a [`Snapshot::known_at`] view) and state
/// differently in `now`, by subject. Harvest bookkeeping, quarantined proposals and chains are
/// left out: chains are recomputed from the facts listed here.
pub fn changes(then: &Snapshot, now: &Snapshot) -> anyhow::Result<Vec<FactChange>> {
    let records = [format!("{}fact/", vocab::DATA), format!("{}quarantine/", vocab::DATA)];
    let (mut cache_then, mut cache_now) = (FxHashMap::default(), FxHashMap::default());
    let mut by_property: std::collections::BTreeMap<(String, String), [Vec<FactChange>; 2]> = Default::default();
    for c in then.changes()? {
        let [s, p, o, g] = c.quad;
        let (Term::NamedNode(subject), Term::NamedNode(predicate), Term::NamedNode(graph)) = (now.term(s)?, now.term(p)?, now.term(g)?) else { continue };
        if s == g
            || predicate.as_str().starts_with(harv::NS)
            || records.iter().any(|r| subject.as_str().starts_with(r.as_str()))
            || derived_graph(graph.as_str())
        {
            continue;
        }
        let info = if c.added { graph_info(now, g, &mut cache_now) } else { graph_info(then, g, &mut cache_then) };
        let (subject, predicate) = (vocab::compact(subject.as_str()), vocab::compact(predicate.as_str()));
        by_property.entry((subject.clone(), predicate.clone())).or_default()[usize::from(c.added)].push(FactChange {
            change: if c.added { "added" } else { "removed" },
            at: term::format_millis(c.at_ms),
            subject,
            predicate,
            object: crate::sparql::show(&now.term(o)?),
            was: None,
            graph: info.graph,
            source: info.source,
            extractor: info.extractor,
        });
    }
    let mut out = Vec::new();
    for [mut removed, mut added] in by_property.into_values() {
        if let ([old], [new]) = (removed.as_slice(), added.as_mut_slice()) {
            new.change = "changed";
            new.was = Some(old.object.clone());
            removed.clear();
        }
        for side in [&mut removed, &mut added] {
            side.sort_by(|a, b| a.object.cmp(&b.object));
            out.append(side);
        }
    }
    Ok(out)
}

/// How an incident's ranked root causes moved between a time and now, and which source files
/// moved them.
#[derive(Serialize, Debug, PartialEq)]
pub struct RankShift {
    pub since: String,
    pub then: Vec<RankedApp>,
    pub now: Vec<RankedApp>,
    /// The graphs that recorded or removed a fact since, chains, quarantine and harvest
    /// bookkeeping aside.
    pub changed_graphs: usize,
    /// The changed graphs that move the ranking when tested one at a time; empty when the
    /// ranking did not move.
    pub causes: Vec<RankCause>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct RankedApp {
    pub app: String,
    pub score: f64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct RankCause {
    pub graph: String,
    pub source: Option<String>,
    /// Taking this graph alone back to the time changes the ranking now.
    pub needed: bool,
    /// This graph's change alone, on the store as it was at the time, changes the ranking then.
    pub enough: bool,
}

/// A graph ograph writes from other graphs: quarantine and correlation. A change there follows
/// from a change of the sources, so it is no cause of its own.
fn derived_graph(iri: &str) -> bool {
    iri.starts_with(vocab::QUARANTINE) || iri.strip_prefix(vocab::GRAPH).is_some_and(|r| r.starts_with("harvest/correlation/"))
}

/// Ranks `incident` at `t_ms` (a time the history covers) and now, and when the ranked
/// applications differ, tests each changed source graph twice: now with only that graph taken
/// back, and then with only that graph brought forward. A graph is a cause when either test
/// changes the order of the top `top` applications. Every view reads the one state of the store
/// `s` holds.
pub fn rank_shift(s: &Snapshot, t_ms: i64, incident: &str, st: &Settings, top: usize) -> anyhow::Result<RankShift> {
    let ranking = |v: &Snapshot| -> anyhow::Result<Vec<RankedApp>> {
        // An incident not yet known, or known without its application or time, ranks nothing.
        let (Ok(i), Ok(ids)) = (lookup(v, incident), Ids::new(v)) else { return Ok(vec![]) };
        if correlate::incident_anchor(v, &ids, i).is_err() {
            return Ok(vec![]);
        }
        let a = ranked(v, &ids, i, st, &mut Signatures::default())?;
        Ok(a.apps.into_iter().take(top).map(|r| RankedApp { app: r.app, score: r.score }).collect())
    };
    let order = |r: &[RankedApp]| r.iter().map(|a| a.app.clone()).collect::<Vec<_>>();
    let d = s.delta(t_ms)?;
    let mut bookkeeping: FxHashMap<Id, bool> = FxHashMap::default();
    let mut changed = std::collections::BTreeSet::new();
    for &[subject, p, _, g] in d.quads() {
        if subject != g && !*bookkeeping.entry(p).or_insert_with(|| literal(s, p).is_some_and(|p| p.starts_with(harv::NS))) {
            changed.insert(g);
        }
    }
    let graphs: Vec<(Id, String)> = changed
        .into_iter()
        .map(|g| (g, literal(s, g).unwrap_or_default()))
        .filter(|(_, iri)| !derived_graph(iri))
        .collect();
    let then_view = s.now()?.revert(&d, |_| true)?;
    let (then, current) = (ranking(&then_view)?, ranking(s)?);
    let mut causes = Vec::new();
    if order(&then) != order(&current) {
        let (mut cache_now, mut cache_then) = (FxHashMap::default(), FxHashMap::default());
        for &(g, ref iri) in &graphs {
            let needed = order(&ranking(&s.now()?.revert(&d, |x| x == g)?)?) != order(&current);
            let enough = order(&ranking(&s.now()?.revert(&d, |x| x != g)?)?) != order(&then);
            if needed || enough {
                let source = graph_info(s, g, &mut cache_now).source.or_else(|| graph_info(&then_view, g, &mut cache_then).source);
                causes.push(RankCause { graph: vocab::compact(iri), source, needed, enough });
            }
        }
    }
    Ok(RankShift { since: term::format_millis(t_ms), then, now: current, changed_graphs: graphs.len(), causes })
}

/// Provenance of every fact about a node: which harvest graphs assert it, their source,
/// extractor and time, model provenance for model-proposed facts, and quarantined proposals.
/// For an incident, `depth` bounds the applications whose config in effect it lists.
pub fn why(s: &Snapshot, node: &str, lookback_s: Option<i64>, depth: usize) -> anyhow::Result<Provenance> {
    let n = lookup_in(s, node, true)?;
    let me = literal(s, n).unwrap_or_default();
    let mut cache = FxHashMap::default();
    let fact_p = s.iri(harv::FACT)?;
    let model_p = s.iri(harv::MODEL)?;
    let hash_p = s.iri(harv::PROMPT_HASH)?;
    let conf_p = s.iri(crate::vocab::corr::CONFIDENCE)?;
    let mut facts = Vec::new();
    for q in s.quads([Some(n), None, None], GraphSel::Union) {
        let [_, p, o, _] = q?;
        let graphs = s.graphs_of([n, p, o])?.into_iter().map(|g| graph_info(s, g, &mut cache)).collect();
        let triple = oxrdf::Triple::new(
            oxrdf::NamedNode::new_unchecked(&me),
            match s.term(p)? {
                Term::NamedNode(x) => x,
                _ => continue,
            },
            s.term(o)?,
        )
        .to_string();
        let model = match (fact_p, s.id(&oxrdf::Literal::new_simple_literal(&triple).into())?) {
            // A fact several incident records state has provenance with no model.
            (Some(fp), Some(v)) => s.subjects(fp, v)?.into_iter().find(|&f| model_p.is_some_and(|m| s.object(f, m).ok().flatten().is_some())).map(|f| {
                let g = |p: Option<Id>| p.and_then(|p| s.object(f, p).ok().flatten()).and_then(|v| literal(s, v)).unwrap_or_default();
                (g(model_p), g(hash_p), g(conf_p))
            }),
            _ => None,
        };
        facts.push(FactProvenance { predicate: vocab::compact(&literal(s, p).unwrap_or_default()), object: crate::sparql::show(&s.term(o)?), graphs, model });
    }
    let mut quarantined = Vec::new();
    if let (Some(fp), Some(rp)) = (fact_p, s.iri(harv::REASON)?) {
        let short = vocab::compact(&me);
        let ty = s.iri(crate::vocab::RDF_TYPE)?.ok_or_else(|| anyhow::anyhow!("empty store"))?;
        for q in s.quads([None, Some(fp), None], GraphSel::Union) {
            let [sub, _, o, _] = q?;
            let Some(text) = literal(s, o) else { continue };
            if (mentions(&text, &short) || mentions(&text, &me))
                && let Some(r) = s.object(sub, rp)?.and_then(|v| literal(s, v))
                    && s.object(sub, ty)?.is_some_and(|c| literal(s, c).as_deref() == Some(harv::QUARANTINED)) {
                        quarantined.push((text, r));
                    }
        }
    }
    let verdicts = verdicts(s, n)?.into_iter().map(|v| verdict_event(s, v)).collect::<anyhow::Result<_>>()?;
    let mut chronic = None;
    if let Some(lookback_s) = lookback_s
        && let Ok(ids) = Ids::new(s)
        && let Some(mut sig) = correlate::event_signal(s, &ids, n)?
    {
        let at = sig.at_ms;
        correlate::mark_chronic(s, &ids, at - lookback_s * 1000, at + lookback_s * 1000, &format!("within {} of it", span(lookback_s, " min", " s")), [&mut sig])?;
        chronic = sig.chronic;
    }
    let (mut owner, mut config) = (None, Vec::new());
    if let Ok(ids) = Ids::new(s)
        && ids.incident.is_some_and(|c| s.contains([n, ids.ty, c]).unwrap_or(false))
        && let Ok((app, at)) = correlate::incident_anchor(s, &ids, n)
    {
        owner = owner_at(s, &ids, app, Some(at))?;
        config = config_in_effect(s, &ids, app, at, depth)?;
    }
    Ok(Provenance { node: vocab::compact(&me), facts, quarantined, verdicts, chronic, owner, config })
}

/// `text` names `node` as a whole term, so `id:app/cart` is not found in `id:app/cartservice`.
fn mentions(text: &str, node: &str) -> bool {
    let name_char = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '%');
    text.match_indices(node).any(|(i, _)| {
        !text[..i].ends_with(name_char) && !text[i + node.len()..].starts_with(name_char)
    })
}

#[derive(Serialize)]
pub struct Uses {
    /// The file, directory or record, as harvests name it.
    pub source: String,
    /// The harvest graphs that hold its facts.
    pub graphs: Vec<String>,
    /// The naming source (`catalog`, `ownership` or `docs`) it feeds. Every other file's
    /// application names are checked against it, so without it facts elsewhere can change too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub naming: Option<String>,
    pub facts: Vec<UsedFact>,
    /// The events and incidents that no other source states.
    pub events: Vec<UsedEvent>,
    /// Nodes it states together with records of other files. They stay without it, and a
    /// field only it set may take another record's value.
    pub shared: Vec<String>,
    /// The stored chains that would change without it, and those that would enter.
    pub chains: Vec<ChainChange>,
    /// The current verdict on each chain that would go or be relinked.
    pub verdicts: Vec<UsedVerdict>,
    pub quarantined: Vec<UsedQuarantine>,
    /// What this answer cannot trace, such as incidents harvested before they named their records.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
pub struct UsedFact {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    pub graph: String,
    /// Other sources that state the same fact; when there are none it goes with this source.
    pub also_in: Vec<String>,
    /// For a fact of another source: why its next harvest would quarantine it without this
    /// one, such as an action whose incident goes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub because: Option<String>,
}

#[derive(Serialize)]
pub struct UsedEvent {
    pub node: String,
    pub signal: String,
    pub app: Option<String>,
    pub at: Option<String>,
    pub record: Option<String>,
}

#[derive(Serialize)]
pub struct ChainChange {
    pub chain: String,
    pub incident: String,
    /// `gone`, `relinked` (another root or set of links), `moved` (another rank) or `new`.
    pub change: &'static str,
    pub rank: Option<usize>,
    pub rank_after: Option<usize>,
    /// Its root, links and incident that go with the source. Empty when the chain changes
    /// through something else the source states, such as a dependency its links cross.
    pub uses: Vec<String>,
}

#[derive(Serialize)]
pub struct UsedVerdict {
    pub chain: String,
    pub incident: String,
    pub state: String,
    pub by: String,
    pub at: String,
}

#[derive(Serialize)]
pub struct UsedQuarantine {
    pub node: String,
    pub fact: String,
    pub reason: String,
}

/// A record id's file and its suffix: `path#n` (a JSON record), `path:n` (a line) or `path@n`
/// (a time in milliseconds).
pub fn split_record(t: &str) -> (&str, Option<&str>) {
    match t.rfind(['#', ':', '@']) {
        Some(i) if i > 0 && i + 1 < t.len() && t[i + 1..].bytes().all(|b| b.is_ascii_digit()) => (&t[..i], Some(&t[i..])),
        _ => (t, None),
    }
}

/// A path given relative to `cwd`, with an optional record suffix, as harvests key its file:
/// relative to the workspace root when it is below it, absolute otherwise.
pub fn source_key(root: &Path, cwd: &Path, arg: &str) -> String {
    let (path, record) = split_record(arg);
    let key = rel(&lexical(&cwd.join(root)), &lexical(&cwd.join(path)));
    format!("{}{}", key.trim_end_matches('/'), record.unwrap_or_default())
}

/// `p` without `.` and with each `..` taking the component before it, as the name reads and
/// not through symbolic links, so `sub/../alerts.json` is the `alerts.json` a harvest keys.
fn lexical(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// `ograph uses`: what depends on a source file, a directory of them or one record. Its facts
/// are those of the graphs keyed by the file and, in a graph that spans several files (the
/// incidents), those of the nodes whose `evt:sourceRecord` names it. Chains are ranked again
/// for every incident over a view of the store without those facts, so a chain that changes
/// through a dependency the file states is found as well as one whose events go.
pub fn uses(s: &Snapshot, ont: &crate::ontology::Ontology, st: &Settings, target: &str) -> anyhow::Result<Uses> {
    let (key, record) = split_record(target);
    let enc = crate::model::path_iri(key);
    let below = |path: &str, top: &str| path == top || path.strip_prefix(top).is_some_and(|r| r.starts_with('/'));
    // The workspace root, which `uses .` names there, holds every source.
    let within = |path: &str, top: &str| top.is_empty() || below(path, top);
    let names = |r: &str| match record {
        Some(suffix) => r.strip_prefix(key) == Some(suffix),
        None => within(split_record(r).0, key),
    };
    let (harvest, quarantine) = (format!("{}harvest/", vocab::GRAPH), format!("{}/", vocab::QUARANTINE));
    let (file_p, rec_p) = (s.iri(harv::FILE)?, s.iri(evt::SOURCE_RECORD)?);
    let mut out = Uses { source: if target.is_empty() { ".".to_owned() } else { target.to_owned() }, graphs: vec![], naming: None, facts: vec![], events: vec![], shared: vec![], chains: vec![], verdicts: vec![], quarantined: vec![], warnings: vec![] };
    // Graphs keyed by the file, graphs of several files that read it, and every input graph.
    let (mut own, mut spanning, mut input) = (Vec::new(), Vec::new(), FxHashSet::default());
    let mut quarantines: Vec<(Id, bool)> = Vec::new();
    let mut spanning_keys = Vec::new();
    let graphs = s.graphs()?;
    for &(g, _) in &graphs {
        let Some(iri) = literal(s, g) else { continue };
        let Some((source, path)) = iri.strip_prefix(&harvest).and_then(|r| r.split_once('/')) else { continue };
        if source == "correlation" || source == "verdicts" {
            continue;
        }
        input.insert(g);
        let read = |p: Id| -> anyhow::Result<bool> {
            for q in s.quads([Some(g), Some(p), None], GraphSel::Named(g)) {
                if literal(s, q?[2]).is_some_and(|f| within(&f, key)) {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        if within(path, &enc) {
            own.push(g);
        } else if file_p.map(read).transpose()?.unwrap_or(false) {
            spanning.push(g);
            spanning_keys.push(format!("{source}/{path}"));
        } else if source == "catalog" && below(&enc, path) {
            out.naming = Some(source.to_owned());
            out.graphs.push(vocab::compact(&iri));
            continue;
        } else {
            continue;
        }
        if crate::gateway::NAMING_SOURCES.contains(&source) {
            out.naming = Some(source.to_owned());
        }
        out.graphs.push(vocab::compact(&iri));
    }
    for &(g, _) in &graphs {
        let Some(rest) = literal(s, g).and_then(|iri| iri.strip_prefix(&quarantine).map(str::to_owned)) else { continue };
        let own = rest.split_once('/').is_some_and(|(_, p)| within(p, &enc));
        if own || spanning_keys.contains(&rest) {
            // A record's entries, and a shared graph's, are those it proposed or whose reason
            // names it, such as a value that disagrees with one it states.
            quarantines.push((g, own && record.is_none()));
        }
    }

    let mut derived: FxHashSet<[Id; 4]> = FxHashSet::default();
    if record.is_none() {
        for &g in &own {
            for q in s.quads([None; 3], GraphSel::Named(g)) {
                let q = q?;
                if q[0] != g {
                    derived.insert(q);
                }
            }
        }
    }
    let mut shared = FxHashSet::default();
    let by_record: Vec<Id> = if record.is_some() { own.iter().chain(&spanning).copied().collect() } else { spanning.clone() };
    let (fact_p, thread_c) = (s.iri(harv::FACT)?, s.iri(disc::THREAD)?);
    let ty = s.iri(vocab::RDF_TYPE)?;
    let records_of = |f: Id, g: Id| -> anyhow::Result<Vec<String>> {
        let Some(rp) = rec_p else { return Ok(vec![]) };
        s.quads([Some(f), Some(rp), None], GraphSel::Named(g)).map(|q| Ok(literal(s, q?[2]).unwrap_or_default())).collect()
    };
    for &g in &spanning {
        if rec_p.is_none_or(|rp| s.quads([None, Some(rp), None], GraphSel::Named(g)).next().is_none()) {
            let name = vocab::compact(&literal(s, g).unwrap_or_default());
            out.warnings.push(format!("{name} names no evt:sourceRecord, so its incidents cannot be traced to their files; harvest once to record them"));
        }
    }
    if let Some(rp) = rec_p {
        for &g in &by_record {
            let mut subjects = FxHashSet::default();
            for q in s.quads([None, Some(rp), None], GraphSel::Named(g)) {
                let q = q?;
                if literal(s, q[2]).is_some_and(|r| names(&r)) {
                    subjects.insert(q[0]);
                }
            }
            let mut subjects: Vec<Id> = subjects.into_iter().collect();
            subjects.sort_unstable();
            for x in subjects {
                let quads: Vec<[Id; 4]> = s.quads([Some(x), None, None], GraphSel::Named(g)).collect::<Result<_, _>>()?;
                let only_here = quads.iter().filter(|q| q[1] == rp).all(|q| literal(s, q[2]).is_some_and(|r| names(&r)));
                let described = fact_p.and_then(|fp| quads.iter().find(|q| q[1] == fp)).and_then(|q| literal(s, q[2]));
                let this_record = quads.iter().filter(|q| q[1] == rp && literal(s, q[2]).is_some_and(|r| names(&r))).copied().collect::<Vec<_>>();
                if only_here {
                    // The provenance of one fact: the fact goes with the records behind it.
                    if let Some(fact) = &described {
                        derived.extend(fact_quad(s, fact, x, g)?);
                    }
                    derived.extend(quads);
                    continue;
                }
                derived.extend(this_record);
                if described.is_some() {
                    continue;
                }
                // A node other records state too stays, but loses each fact only these records state.
                shared.insert(x);
                let mut traced = false;
                for q in &quads {
                    let Some(f) = s.iri(crate::gateway::fact_node(&triple_of(s, q)?).as_str())? else { continue };
                    let rs = records_of(f, g)?;
                    traced |= !rs.is_empty();
                    if !rs.is_empty() && rs.iter().all(|r| names(r)) {
                        derived.insert(*q);
                    }
                }
                let me = vocab::compact(&literal(s, x).unwrap_or_default());
                if let (Some(t), Some(c)) = (ty, thread_c)
                    && s.contains([x, t, c])?
                {
                    out.warnings.push(format!("{me} keeps its other messages; without this one its text, and so the model's answers on it, change in ways this answer does not predict"));
                } else if !traced && spanning.contains(&g) {
                    out.warnings.push(format!("{me} is also stated by other files, and this store does not trace its fields to their records; harvest once to record them"));
                }
            }
        }
    }

    let gone_of = |derived: &FxHashSet<[Id; 4]>| -> anyhow::Result<(Vec<Id>, FxHashSet<Id>)> {
        let mut subjects: Vec<Id> = derived.iter().map(|q| q[0]).collect::<FxHashSet<_>>().into_iter().collect();
        subjects.sort_unstable();
        let mut gone = FxHashSet::default();
        'node: for &x in &subjects {
            for q in s.quads([Some(x), None, None], GraphSel::AnyNamed) {
                let q = q?;
                if input.contains(&q[3]) && !derived.contains(&q) {
                    continue 'node;
                }
            }
            gone.insert(x);
        }
        Ok((subjects, gone))
    };
    let (subjects, gone) = gone_of(&derived)?;
    // Other sources' facts that name what goes, or describe a node that loses a fact, are
    // checked again by their next harvest, and SHACL can quarantine them.
    let mut again = FxHashSet::default();
    for &x in &subjects {
        let side = if gone.contains(&x) { [None, None, Some(x)] } else { [Some(x), None, None] };
        for q in s.quads(side, GraphSel::AnyNamed) {
            let q = q?;
            if input.contains(&q[3]) && !derived.contains(&q) {
                again.insert(q[3]);
            }
        }
    }
    let mut because: FxHashMap<[Id; 4], String> = FxHashMap::default();
    if !again.is_empty() {
        let view = s.now()?.without(derived.iter().copied())?;
        let mut again: Vec<Id> = again.into_iter().collect();
        again.sort_unstable();
        for g in again {
            let now: FxHashSet<oxrdf::Triple> = crate::gateway::rejected_again(s, ont, g)?.into_iter().map(|(t, _)| t).collect();
            for (t, why) in crate::gateway::rejected_again(&view, ont, g)?.into_iter().filter(|(t, _)| !now.contains(t)) {
                let ids = [s.id(&t.subject.clone().into())?, s.id(&t.predicate.clone().into())?, s.id(&t.object)?];
                let [Some(x), Some(p), Some(o)] = ids else { continue };
                because.insert([x, p, o, g], why);
                if let Some(f) = s.iri(crate::gateway::fact_node(&t).as_str())? {
                    for q in s.quads([Some(f), None, None], GraphSel::Named(g)) {
                        derived.insert(q?);
                    }
                }
            }
        }
        derived.extend(because.keys().copied());
    }
    let (subjects, gone) = if because.is_empty() { (subjects, gone) } else { gone_of(&derived)? };

    let mut cache = FxHashMap::default();
    let mut facts: Vec<UsedFact> = Vec::with_capacity(derived.len());
    for q in &derived {
        let [x, p, o, g] = *q;
        let mut also_in: Vec<String> = s.graphs_of([x, p, o])?.into_iter().filter(|h| *h != g && input.contains(h) && !derived.contains(&[x, p, o, *h])).map(|h| graph_info(s, h, &mut cache).graph).collect();
        also_in.sort();
        facts.push(UsedFact { subject: vocab::compact(&literal(s, x).unwrap_or_default()), predicate: vocab::compact(&literal(s, p).unwrap_or_default()), object: crate::sparql::show(&s.term(o)?), graph: graph_info(s, g, &mut cache).graph, also_in, because: because.get(q).cloned() });
    }
    facts.sort_by(|a, b| (&a.subject, &a.predicate, &a.object, &a.graph).cmp(&(&b.subject, &b.predicate, &b.object, &b.graph)));
    out.facts = facts;

    let ids = Ids::new(s)?;
    let mut events = Vec::new();
    let one = |x: Id, p: &str| -> anyhow::Result<Option<Id>> { Ok(match s.iri(p)? { Some(p) => s.object(x, p)?, None => None }) };
    for &x in &subjects {
        if !gone.contains(&x) {
            continue;
        }
        let Some(signal) = one(x, evt::SIGNAL)?.and_then(|v| literal(s, v)) else { continue };
        let at = one(x, evt::AT)?;
        events.push((at.and_then(term::millis), UsedEvent {
            node: vocab::compact(&literal(s, x).unwrap_or_default()),
            signal,
            app: one(x, evt::ON)?.map(|a| app_name(s, &ids, a)),
            at: at.and_then(|v| literal(s, v)),
            record: one(x, evt::SOURCE_RECORD)?.and_then(|v| literal(s, v)),
        }));
    }
    // By time, not by its text: "…:40Z" sorts after "…:40.5Z".
    events.sort_by(|(a, x), (b, y)| (a, &x.node).cmp(&(b, &y.node)));
    out.events = events.into_iter().map(|(_, e)| e).collect();
    out.shared = shared.iter().filter(|x| !gone.contains(x)).filter_map(|&x| literal(s, x)).map(|x| vocab::compact(&x)).collect();
    out.shared.sort();

    let gone_iris: FxHashSet<String> = gone.iter().filter_map(|&x| literal(s, x)).collect();
    if !derived.is_empty() {
        out.chains = chain_changes(s, s.now()?.without(derived.iter().copied())?, st, &gone_iris)?;
    }
    for c in out.chains.iter().filter(|c| matches!(c.change, "gone" | "relinked")) {
        let Some(chain) = s.iri(&crate::workspace::resolve_iri(&c.chain))? else { continue };
        let Some(&v) = verdicts(s, chain)?.last() else { continue };
        let e = verdict_event(s, v)?;
        out.verdicts.push(UsedVerdict { chain: c.chain.clone(), incident: c.incident.clone(), state: e.state, by: e.by, at: e.at });
    }

    if let (Some(fp), Some(rp)) = (s.iri(harv::FACT)?, s.iri(harv::REASON)?) {
        for (g, whole) in quarantines {
            for q in s.quads([None, Some(fp), None], GraphSel::Named(g)) {
                let q = q?;
                let reason = s.object(q[0], rp)?.and_then(|r| literal(s, r)).unwrap_or_default();
                if whole || records_of(q[0], g)?.iter().any(|r| names(r)) || reason.split_whitespace().any(names) {
                    out.quarantined.push(UsedQuarantine { node: vocab::compact(&literal(s, q[0]).unwrap_or_default()), fact: literal(s, q[2]).unwrap_or_default(), reason });
                }
            }
        }
        out.quarantined.sort_by(|a, b| (&a.fact, &a.reason).cmp(&(&b.fact, &b.reason)));
    }
    Ok(out)
}

/// A stored quad as a triple.
fn triple_of(s: &Snapshot, q: &[Id; 4]) -> anyhow::Result<oxrdf::Triple> {
    let (Term::NamedNode(x), Term::NamedNode(p)) = (s.term(q[0])?, s.term(q[1])?) else { anyhow::bail!("a stored subject or predicate is not an IRI") };
    Ok(oxrdf::Triple::new(x, p, s.term(q[2])?))
}

/// The quad in `g` that the provenance node `node` describes as `fact`.
fn fact_quad(s: &Snapshot, fact: &str, node: Id, g: Id) -> anyhow::Result<Option<[Id; 4]>> {
    let Some(subject) = fact.split_whitespace().next().and_then(|x| x.strip_prefix('<')?.strip_suffix('>')) else { return Ok(None) };
    let (Some(x), Some(me)) = (s.iri(subject)?, literal(s, node)) else { return Ok(None) };
    for q in s.quads([Some(x), None, None], GraphSel::Named(g)) {
        let q = q?;
        if crate::gateway::fact_node(&triple_of(s, &q)?).as_str() == me {
            return Ok(Some(q));
        }
    }
    Ok(None)
}

/// Every incident ranked as a harvest stores it, over the store and over `view`, the store
/// without a source's facts, and the chains that differ.
fn chain_changes(s: &Snapshot, view: Snapshot, st: &Settings, gone: &FxHashSet<String>) -> anyhow::Result<Vec<ChainChange>> {
    type Stored = std::collections::BTreeMap<String, (usize, String, std::collections::BTreeSet<String>)>;
    let stored = |a: &correlate::Analysis| -> Stored {
        a.apps.iter().take(st.max_chains).enumerate().filter_map(|(k, r)| r.chain.as_ref().map(|c| (c.id.clone(), (k + 1, c.root.iri.clone(), c.links.iter().map(|l| l.iri.clone()).collect())))).collect()
    };
    let (ids, view_ids) = (Ids::new(s)?, Ids::new(&view)?);
    let (Some(ty), Some(class)) = (s.iri(vocab::RDF_TYPE)?, s.iri(inc::INCIDENT)?) else { return Ok(vec![]) };
    let mut out = Vec::new();
    let (mut sigs, mut view_sigs) = (Signatures::default(), Signatures::default());
    for i in s.subjects(ty, class)? {
        let Ok(now) = ranked(s, &ids, i, st, &mut sigs) else { continue };
        let (before, after) = (stored(&now), ranked(&view, &view_ids, i, st, &mut view_sigs).map(|a| stored(&a)).unwrap_or_default());
        let incident = match s.iri(inc::ID)? {
            Some(p) => s.object(i, p)?.and_then(|x| literal(s, x)),
            None => None,
        }
        .unwrap_or_else(|| vocab::compact(&now.incident));
        for (id, (rank, root, links)) in &before {
            let change = match after.get(id) {
                None => "gone",
                Some((_, r, l)) if r != root || l != links => "relinked",
                Some((k, ..)) if k != rank => "moved",
                _ => continue,
            };
            let uses = std::iter::once(root).chain(links).chain(std::iter::once(&now.incident)).filter(|x| gone.contains(*x)).map(|x| vocab::compact(x)).collect();
            out.push(ChainChange { chain: vocab::compact(id), incident: incident.clone(), change, rank: Some(*rank), rank_after: after.get(id).map(|a| a.0), uses });
        }
        for (id, (rank, ..)) in after.iter().filter(|(id, _)| !before.contains_key(*id)) {
            out.push(ChainChange { chain: vocab::compact(id), incident: incident.clone(), change: "new", rank: None, rank_after: Some(*rank), uses: vec![] });
        }
    }
    out.sort_by(|a, b| (&a.incident, a.rank.or(a.rank_after), &a.chain).cmp(&(&b.incident, b.rank.or(b.rank_after), &b.chain)));
    Ok(out)
}

#[derive(Serialize)]
pub struct NewsHit {
    pub at: String,
    pub summary: String,
    pub vendor: String,
    pub apps: Vec<String>,
    pub processes: Vec<String>,
    pub related_threads: usize,
}

/// Q4: news items that mention a vendor our applications use, newest first, with the
/// applications and business processes behind each vendor.
pub fn news(s: &Snapshot, since_ms: Option<i64>) -> anyhow::Result<Vec<NewsHit>> {
    let ids = Ids::new(s)?;
    let (Some(item), Some(mentions), Some(uses)) = (s.iri(evt::NEWS_ITEM)?, s.iri(evt::MENTIONS)?, s.iri(ops::USES_VENDOR)?) else { return Ok(vec![]) };
    let summary = s.iri(evt::SUMMARY)?;
    let supports = s.iri(ops::SUPPORTS)?;
    let about = s.iri(disc::ABOUT)?;
    let mut out = Vec::new();
    for n in s.subjects(ids.ty, item)? {
        let at = s.object(n, ids.at)?.and_then(term::millis).unwrap_or(0);
        if since_ms.is_some_and(|x| at < x) {
            continue;
        }
        for v in s.objects(n, mentions)? {
            let apps = s.subjects(uses, v)?;
            if apps.is_empty() {
                continue;
            }
            let mut procs: FxHashSet<String> = FxHashSet::default();
            // A thread about several of these applications is one thread.
            let mut threads: FxHashSet<Id> = FxHashSet::default();
            for &a in &apps {
                if let Some(p) = supports {
                    procs.extend(s.objects(a, p)?.into_iter().map(|x| app_name(s, &ids, x)));
                }
                if let Some(p) = about {
                    threads.extend(s.subjects(p, a)?);
                }
            }
            let mut processes: Vec<String> = procs.into_iter().collect();
            processes.sort();
            out.push((at, NewsHit {
                at: term::format_millis(at),
                summary: summary.and_then(|p| s.object(n, p).ok().flatten()).and_then(|x| literal(s, x)).unwrap_or_default(),
                vendor: app_name(s, &ids, v),
                apps: apps.iter().map(|&a| app_name(s, &ids, a)).collect(),
                processes,
                related_threads: threads.len(),
            }));
        }
    }
    // By time, not by its text: "…:40Z" sorts after "…:40.5Z".
    out.sort_by(|(a, _), (b, _)| b.cmp(a));
    Ok(out.into_iter().map(|(_, hit)| hit).collect())
}

/// A duration such as `90`, `90s`, `10m`, `2h` or `1d`, in seconds.
pub fn duration_s(s: &str) -> anyhow::Result<i64> {
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().map_err(|e: std::num::ParseIntError| match e.kind() {
        std::num::IntErrorKind::PosOverflow => anyhow::anyhow!("duration {s} is longer than a century"),
        _ => anyhow::anyhow!("{s:?} is not a duration: a number with s, m, h or d, such as 90m"),
    })?;
    let scale = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => anyhow::bail!("unknown unit in {s}"),
    };
    let d = n.checked_mul(scale).filter(|&d| d <= crate::correlate::MAX_SPAN_S);
    d.ok_or_else(|| anyhow::anyhow!("duration {s} is longer than a century"))
}

#[derive(Serialize)]
pub struct Code {
    pub incident: String,
    pub app: String,
    pub at: String,
    /// Candidate events that carry a line of code, newest first.
    pub locations: Vec<CodeLocation>,
    /// Candidate commits: those that changed a located file first, then newest first.
    pub commits: Vec<CodeCommit>,
    /// Deployments before the incident whose changed files are known, those that changed a
    /// located file first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deployments: Vec<CodeDeployment>,
    /// The files the incident's description is about, best first.
    pub files: Vec<CodeFile>,
    /// `confident` or `unsure`: whether ogrep's first file stands clear of the rest.
    pub files_confidence: Option<String>,
    /// Past incident write-ups in the code repositories that share words with this one.
    pub writeups: Vec<Writeup>,
    /// Write-ups left out because they name this incident or one that opened after it, so they
    /// were written after it began.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub writeups_withheld: Vec<String>,
    pub degraded: Vec<String>,
}

#[derive(Serialize)]
pub struct CodeLocation {
    pub event: String,
    pub app: String,
    pub signal: String,
    pub at: String,
    pub location: String,
    pub summary: Option<String>,
    /// For a log message: the commit that first added it to the code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub introduced: Option<Introduced>,
}

#[derive(Serialize, Clone)]
pub struct Introduced {
    pub revision: String,
    pub at: String,
    pub days_before: f64,
    pub summary: String,
    /// Where the commit added it, which is another path if the file has moved since.
    pub path: String,
}

#[derive(Serialize)]
pub struct CodeCommit {
    pub event: String,
    pub app: String,
    pub at: String,
    pub minutes_before: f64,
    pub revision: Option<String>,
    pub summary: Option<String>,
    pub files: Vec<String>,
    /// The locations of this answer in a file the commit changed.
    pub touches: Vec<String>,
}

#[derive(Serialize)]
pub struct CodeDeployment {
    pub event: String,
    pub app: String,
    pub at: String,
    pub minutes_before: f64,
    pub version: Option<String>,
    /// The files changed since the version the application ran before.
    pub files: Vec<String>,
    /// The locations of this answer in a file the deployment changed.
    pub touches: Vec<String>,
}

#[derive(Serialize)]
pub struct CodeFile {
    pub path: String,
    pub score: f64,
    pub line: Option<u64>,
}

#[derive(Serialize)]
pub struct Writeup {
    pub path: String,
    pub score: f64,
    pub terms: Vec<String>,
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// The graph half of `ograph code`: where an incident's candidate events point in the code and
/// which candidate commits changed those files. The second value describes the incident in
/// words, for [`code_search`]: its title, then the applications and messages along its
/// top-ranked chain.
pub fn code(s: &Snapshot, incident: &str, st: &Settings) -> anyhow::Result<(Code, String)> {
    let ids = Ids::new(s)?;
    let i = lookup(s, incident)?;
    let (app, t, cands) = correlate::candidates(s, &ids, i, st)?;
    let (template, summary, revision, title) = (s.iri(evt::TEMPLATE)?, s.iri(evt::SUMMARY)?, s.iri(evt::REVISION)?, s.iri(inc::TITLE)?);
    let text = |e: Id, p: Option<Id>| p.and_then(|p| s.object(e, p).ok().flatten()).and_then(|v| literal(s, v));
    let describe = |e: Id| text(e, template).or_else(|| text(e, summary));
    let version = s.iri(evt::VERSION)?;
    let minutes_before = |at_ms: i64| ((t - at_ms) as f64 / 60_000.0 * 10.0).round() / 10.0;
    let (mut locations, mut commits, mut deployments) = (Vec::new(), Vec::new(), Vec::new());
    for c in cands.iter().rev() {
        let at = term::format_millis(c.at_ms);
        let mut found = correlate::texts(s, c.id, ids.code_location)?;
        found.sort();
        locations.extend(found.into_iter().map(|location| CodeLocation { event: vocab::compact(&c.iri), app: c.app_name.clone(), signal: c.kind.clone(), at: at.clone(), location, summary: describe(c.id), introduced: None }));
        if c.kind == "COMMIT" {
            let mut files = correlate::texts(s, c.id, ids.changed_file)?;
            files.sort();
            commits.push(CodeCommit { event: vocab::compact(&c.iri), app: c.app_name.clone(), at, minutes_before: minutes_before(c.at_ms), revision: text(c.id, revision), summary: describe(c.id), files, touches: vec![] });
        } else if c.kind == "DEPLOYMENT" {
            let mut files = correlate::texts(s, c.id, ids.changed_file)?;
            files.sort();
            if !files.is_empty() {
                deployments.push(CodeDeployment { event: vocab::compact(&c.iri), app: c.app_name.clone(), at, minutes_before: minutes_before(c.at_ms), version: text(c.id, version), files, touches: vec![] });
            }
        }
    }
    let touched = |files: &[String]| {
        let mut touches: Vec<String> = Vec::new();
        for l in &locations {
            if files.iter().any(|f| f == correlate::location_file(&l.location)) && !touches.contains(&l.location) {
                touches.push(l.location.clone());
            }
        }
        touches
    };
    for c in &mut commits {
        c.touches = touched(&c.files);
    }
    for d in &mut deployments {
        d.touches = touched(&d.files);
    }
    commits.sort_by_key(|c| c.touches.is_empty());
    deployments.sort_by_key(|d| d.touches.is_empty());
    let mut words: Vec<String> = text(i, title).into_iter().collect();
    let analysis = ranked(s, &ids, i, st, &mut Signatures::default())?;
    if let Some(chain) = analysis.apps.first().and_then(|r| r.chain.as_ref()) {
        for link in chain.events() {
            words.push(link.app_name.clone());
            words.extend(describe(link.id));
        }
    }
    let words = words.join(" ").replace("<*>", " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let answer = Code { incident: vocab::compact(&literal(s, i).unwrap_or_default()), app: app_name(s, &ids, app), at: term::format_millis(t), locations, commits, deployments, files: vec![], files_confidence: None, writeups: vec![], writeups_withheld: vec![], degraded: vec![] };
    Ok((answer, words))
}

/// Whether a write-up was written after `incident` began: it names that incident, or one the
/// store holds that opened at or after it. A write-up has no date of its own, and an incident's
/// own postmortem or a later one would tell an investigation the answer.
pub fn written_after<'s>(s: &'s Snapshot, incident: &str) -> anyhow::Result<impl Fn(&Path, &str) -> bool + 's> {
    let ids = Ids::new(s)?;
    let (_, t) = correlate::incident_anchor(s, &ids, lookup(s, incident)?)?;
    Ok(move |repo: &Path, path: &str| {
        let Ok(text) = crate::enrich::read_text(&repo.join(path)) else { return false };
        // A postmortem is often filed under its incident (`INC-12.md`, `INC-12/README.md`) and
        // need not repeat the id inside. Only the path within the code source counts.
        crate::enrich::discussions::incident_ids(&text).into_iter().chain(crate::enrich::discussions::incident_ids(path)).any(|name| {
            find(s, name).ok().flatten().and_then(|other| correlate::incident_anchor(s, &ids, other).ok()).is_some_and(|(_, at)| at >= t)
        })
    })
}

/// The ogrep half of `ograph code`: the files and the past write-ups `text` is about, from
/// every code repository, merged by score. A repository ogrep cannot answer for is named in
/// `degraded` and the others still count. A write-up `later` accepts, given its repository and
/// its path in it, is withheld.
pub fn code_search(answer: &mut Code, text: &str, root: &Path, repos: &[PathBuf], top: usize, later: &dyn Fn(&Path, &str) -> bool) {
    if text.is_empty() || top == 0 {
        return;
    }
    // The confidence of the repository whose first file ranks first overall.
    let mut first: Option<(f64, Option<String>)> = None;
    for repo in repos {
        let within = |path: &str| rel(root, &repo.join(path));
        let mut failed = |e: ogrep::Failure| {
            answer.degraded.push(format!("{}: {e}", rel(root, repo)));
            e.stops_all()
        };
        match ogrep::about(repo, text, top) {
            Ok(about) => {
                // ogrep's confidence says whether its first file stands clear; when that file is
                // withheld, it says nothing of the first one listed.
                let confidence = if about.files.first().is_some_and(|f| later(repo, &f.path)) { None } else { about.confidence };
                // `--about` ranks prose too, so the incident's own postmortem can come back here.
                let (withheld, kept): (Vec<_>, Vec<_>) = about.files.into_iter().partition(|f| later(repo, &f.path));
                if let Some(f) = kept.first().filter(|f| first.as_ref().is_none_or(|(score, _)| f.score > *score)) {
                    first = Some((f.score, confidence));
                }
                answer.writeups_withheld.extend(withheld.iter().map(|f| within(&f.path)));
                answer.files.extend(kept.into_iter().map(|f| CodeFile { path: within(&f.path), score: f.score, line: f.line }));
            }
            Err(e) => {
                // A missing repository has nothing more to say than that.
                let missing = matches!(e, ogrep::Failure::NoRepository(_));
                if failed(e) {
                    break;
                }
                if missing {
                    continue;
                }
            }
        }
        match ogrep::similar_incidents(repo, text) {
            Ok(found) => {
                for w in found {
                    if later(repo, &w.path) {
                        answer.writeups_withheld.push(within(&w.path));
                    } else {
                        answer.writeups.push(Writeup { path: within(&w.path), score: w.score, terms: w.terms });
                    }
                }
            }
            Err(e) => {
                if failed(e) {
                    break;
                }
            }
        }
    }
    answer.files.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
    answer.files.truncate(top);
    answer.writeups.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
    answer.writeups.truncate(top);
    answer.writeups_withheld.sort();
    answer.writeups_withheld.dedup();
    for score in answer.files.iter_mut().map(|f| &mut f.score).chain(answer.writeups.iter_mut().map(|w| &mut w.score)) {
        *score = round2(*score);
    }
    answer.files_confidence = first.and_then(|(_, level)| level);
}

/// A message shorter than this is in too many lines of a repository to date.
const MIN_MESSAGE: usize = 12;

/// The longest part of a log template between its variable parts: what the code most likely
/// holds as written.
fn constant_part(template: &str) -> Option<&str> {
    template.split("<*>").map(str::trim).filter(|part| part.chars().count() >= MIN_MESSAGE).max_by_key(|part| part.len())
}

/// The history half of `ograph code`: for each located log message, the commit that first
/// added it, among the commits made until the incident. A message can enter the code days
/// before it is first written, which the commits of the correlation window do not show. One
/// ogrep call per distinct message, side by side.
pub fn code_history(answer: &mut Code, root: &Path, repos: &[PathBuf]) {
    let Some(t) = crate::enrich::parse_iso(&answer.at) else { return };
    let mut asks: Vec<(&PathBuf, &str)> = Vec::new();
    let mut ask_of = Vec::new();
    for l in &answer.locations {
        let file = correlate::location_file(&l.location);
        let ask = l.summary.as_deref().filter(|_| l.signal.starts_with("LOG_")).and_then(constant_part).zip(repos.iter().find(|r| Path::new(file).starts_with(rel(root, r))));
        ask_of.push(ask.map(|(part, repo)| {
            asks.iter().position(|a| *a == (repo, part)).unwrap_or_else(|| {
                asks.push((repo, part));
                asks.len() - 1
            })
        }));
    }
    let found = ogrep::each(&asks, |(repo, part)| ogrep::introduced(repo, part, &answer.at));
    let mut notes = Vec::new();
    let found: Vec<Option<Introduced>> = found
        .into_iter()
        .zip(&asks)
        .map(|(r, (repo, _))| match r {
            Ok(c) => c.map(|c| Introduced { revision: c.sha, at: term::format_millis(c.time * 1000), days_before: ((t - c.time * 1000) as f64 / 86_400_000.0 * 10.0).round() / 10.0, summary: c.subject, path: rel(root, &repo.join(c.path)) }),
            Err(e) => {
                let note = format!("{}: {e}", rel(root, repo));
                if !notes.contains(&note) {
                    notes.push(note);
                }
                None
            }
        })
        .collect();
    drop(asks);
    for (l, ask) in answer.locations.iter_mut().zip(ask_of) {
        l.introduced = ask.and_then(|n| found[n].clone());
    }
    answer.degraded.extend(notes);
}

/// The applications `ograph suspects` asks ogrep about, and how far back it looks by default.
pub struct Failing {
    pub apps: Vec<String>,
    pub since: String,
    /// For an incident, the time it opened: commits made after it cannot have caused it.
    pub until: Option<String>,
}

/// The graph half of `ograph suspects`. An incident fails its own application and those of the
/// other incidents opened within the correlation window of it, and looks back to the day
/// before it. Anything else is a comma-separated list of application names, looking back 24
/// hours; a name the catalog knows by an alias becomes its catalog name.
pub fn failing(s: &Snapshot, target: &str, st: &Settings) -> anyhow::Result<Failing> {
    let ids = Ids::new(s).ok();
    let is_a = |node: Id, class: Option<Id>| ids.as_ref().zip(class).is_some_and(|(ids, c)| s.contains([node, ids.ty, c]).unwrap_or(false));
    if let (Some(ids), Ok(i)) = (&ids, lookup(s, target))
        && is_a(i, ids.incident)
    {
        let (app, t) = correlate::incident_anchor(s, ids, i)?;
        let mut others = Vec::new();
        for other in ids.incident.map(|c| s.subjects(ids.ty, c)).transpose()?.unwrap_or_default() {
            if let Ok((a, at)) = correlate::incident_anchor(s, ids, other)
                && a != app
                && (at - t).abs() <= st.window_s * 1000
            {
                others.push(app_name(s, ids, a));
            }
        }
        others.sort();
        others.dedup();
        let apps = std::iter::once(app_name(s, ids, app)).chain(others).collect();
        return Ok(Failing { apps, since: term::format_millis(t - 86_400_000).chars().take(10).collect(), until: Some(term::format_millis(t)) });
    }
    let application = s.iri(ops::APPLICATION)?;
    let apps: Vec<String> = target
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| match (&ids, lookup(s, n)) {
            (Some(ids), Ok(a)) if is_a(a, application) => app_name(s, ids, a),
            _ => n.to_owned(),
        })
        .collect();
    anyhow::ensure!(!apps.is_empty(), "suspects needs an incident or application names");
    Ok(Failing { apps, since: "24h".into(), until: None })
}

#[derive(Serialize, Clone)]
pub struct Suspect {
    pub rank: usize,
    pub app: String,
    pub score: f64,
    /// Dependency hops from the failing applications.
    pub distance: f64,
    /// The failing applications this one could explain.
    pub explains: Vec<String>,
    pub changes: Vec<SuspectChange>,
}

#[derive(Serialize, Clone)]
pub struct SuspectChange {
    pub revision: String,
    pub summary: String,
    pub at: String,
    pub files: Vec<String>,
}

/// The ogrep half of `ograph suspects`: likely causes from the dependency graph and the commits
/// from `since` to `until`, from the first of `repos` ogrep answers for. The second value says
/// why the repositories before it gave nothing. An ogrep too old to take `until` is asked
/// again without it, and the answer then also counts later commits, which a note says.
pub fn suspects(root: &Path, repos: &[PathBuf], failing: &[String], since: &str, until: Option<&str>) -> (Vec<Suspect>, Vec<String>) {
    let mut degraded = Vec::new();
    for repo in repos {
        let mut answer = ogrep::suspects(repo, failing, since, until);
        if let (Some(until), Err(ogrep::Failure::Failed { stderr, .. })) = (until, &answer)
            && stderr.contains("--until")
        {
            degraded.push(format!("{}: this ogrep cannot stop at {until}, so commits made after it count too", rel(root, repo)));
            answer = ogrep::suspects(repo, failing, since, None);
        }
        match answer {
            Ok(found) => {
                let change = |c: ogrep::Commit| SuspectChange { revision: c.sha, summary: c.subject, at: term::format_millis(c.time * 1000), files: c.files.iter().map(|f| rel(root, &repo.join(f))).collect() };
                let out = found.into_iter().enumerate().map(|(k, x)| Suspect { rank: k + 1, app: x.service, score: round2(x.score), distance: x.distance, explains: x.explains, changes: x.changes.into_iter().map(change).collect() });
                return (out.collect(), degraded);
            }
            Err(e) => {
                degraded.push(format!("{}: {e}", rel(root, repo)));
                if e.stops_all() {
                    break;
                }
            }
        }
    }
    (vec![], degraded)
}

/// What `ograph chains` answers: the analysis and, when telemetry ranked no application, the
/// suspects the dependency graph and recent commits give.
#[derive(Serialize)]
pub struct Chains {
    #[serde(flatten)]
    pub analysis: correlate::Analysis,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suspects: Vec<Suspect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shift: Option<RankShift>,
    #[serde(flatten)]
    pub observed: Unobserved,
}

/// At most this many mentions per `resolve` call, so an agent names what it needs, not a list.
pub const MAX_MENTIONS: usize = 5;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MentionStatus {
    Resolved,
    Ambiguous,
    Unresolved,
}

#[derive(Serialize)]
pub struct Mention {
    pub mention: String,
    pub status: MentionStatus,
    /// The application, only when `status` is resolved.
    pub app: Option<String>,
    pub name: Option<String>,
    pub rationale: String,
    pub candidates: Vec<Candidate>,
}

#[derive(Serialize)]
pub struct Candidate {
    pub app: String,
    pub name: String,
    pub score: f64,
}

#[derive(Serialize)]
pub struct Resolved {
    pub results: Vec<Mention>,
    /// Mentions past the first [`MAX_MENTIONS`], not looked at.
    pub skipped: Vec<String>,
}

/// Application names, aliases or IRIs to catalog applications, by the gateway's own rules: a
/// name the gateway would accept resolves, one it would quarantine as ambiguous or missing does
/// not, so an answer never names an application a harvest would refuse.
pub fn resolve(s: &Snapshot, mentions: &[String]) -> anyhow::Result<Resolved> {
    let catalog = crate::gateway::Catalog::from_snapshot(s, None)?;
    let ids = Ids::new(s)?;
    let named = |n: &oxrdf::NamedNode| -> anyhow::Result<(String, String)> {
        let name = s.iri(n.as_str())?.map(|i| app_name(s, &ids, i)).unwrap_or_default();
        Ok((vocab::compact(n.as_str()), name))
    };
    let mentions: Vec<&String> = mentions.iter().filter(|m| !m.trim().is_empty()).collect();
    let mut results = Vec::new();
    for m in mentions.iter().take(MAX_MENTIONS) {
        let m = m.trim();
        let iri = crate::workspace::resolve_iri(m);
        let r = if iri.starts_with(vocab::DATA) {
            let n = oxrdf::NamedNode::new_unchecked(&iri);
            let found = match (s.iri(&iri)?, s.iri(ops::APPLICATION)?) {
                (Some(i), Some(c)) => s.contains([i, ids.ty, c])?,
                _ => false,
            };
            crate::gateway::Match {
                resolution: if found { crate::gateway::Resolution::Exact(n.clone()) } else { crate::gateway::Resolution::Missing },
                why: if found { "an application IRI in the catalog".into() } else { "an IRI that is not a catalog application".into() },
                candidates: if found { vec![(n, 1.0)] } else { vec![] },
            }
        } else {
            catalog.explain(ops::APPLICATION, m)
        };
        let (status, app) = match &r.resolution {
            crate::gateway::Resolution::Exact(n) | crate::gateway::Resolution::Fuzzy(n, _) => (MentionStatus::Resolved, Some(n)),
            crate::gateway::Resolution::Ambiguous(..) => (MentionStatus::Ambiguous, None),
            crate::gateway::Resolution::Missing => (MentionStatus::Unresolved, None),
        };
        let app = app.map(named).transpose()?;
        let candidates = r.candidates.iter().map(|(n, score)| named(n).map(|(app, name)| Candidate { app, name, score: (score * 1000.0).round() / 1000.0 })).collect::<anyhow::Result<_>>()?;
        results.push(Mention { mention: m.to_owned(), status, name: app.as_ref().map(|a| a.1.clone()), app: app.map(|a| a.0), rationale: r.why, candidates });
    }
    Ok(Resolved { results, skipped: mentions.iter().skip(MAX_MENTIONS).map(|m| m.trim().to_owned()).collect() })
}

#[cfg(all(test, unix))]
mod tests {
    use crate::correlate::{PastRoot, Settings};

    #[test]
    fn a_duration_is_at_most_a_century() {
        assert_eq!(super::duration_s("90m").unwrap(), 5400);
        assert_eq!(super::duration_s("36500d").unwrap(), 36500 * 86_400);
        for s in ["99999999999999d", "9999999999999999s", "36501d", "99999999999999999999"] {
            assert_eq!(super::duration_s(s).unwrap_err().to_string(), format!("duration {s} is longer than a century"));
        }
        assert!(super::duration_s("abc").unwrap_err().to_string().contains("is not a duration"));
        let st = crate::correlate::Settings { window_s: 9_999_999_999_999_999, ..Default::default() };
        assert!(st.check().is_err());
    }
    use crate::workspace::Workspace;
    use crate::workspace::tests::{T, alert, fixture, harvest};
    use std::path::{Path, PathBuf};

    const DAY: i64 = 86_400;

    /// INC-1 and, a day later, INC-2, each after the same two alerts, so they are fully similar
    /// and both rank ledger-db above payments-api at 0.9.
    fn twice(name: &str) -> PathBuf {
        let alerts = [alert("ledger-db", "PoolSaturated", T - 600), alert("payments-api", "ErrorRate", T - 300), alert("ledger-db", "PoolSaturated", T + DAY - 600), alert("payments-api", "ErrorRate", T + DAY - 300)];
        let root = fixture(name, &[("alerts", "alerts.json", &format!("[{}]", alerts.join(",")))]);
        std::fs::write(root.join("incidents.json"), format!(r#"[{{"id":"INC-1","service":"checkout","opened":{T}}},{{"id":"INC-2","service":"checkout","opened":{}}}]"#, T + DAY)).unwrap();
        harvest(&root, None);
        root
    }

    /// Application, score to three decimals, and the accepted cause it matches, per ranked application.
    fn ranked(root: &Path, incident: &str, st: impl FnOnce(&mut Settings)) -> Vec<(String, String, Option<PastRoot>)> {
        let ws = Workspace::open(root).unwrap();
        let snap = ws.store.snapshot().unwrap();
        let ids = crate::correlate::Ids::new(&snap).unwrap();
        let mut settings = ws.config.correlation;
        st(&mut settings);
        let a = super::chains(&snap, &ids, super::lookup(&snap, incident).unwrap(), &settings, &mut Default::default()).unwrap();
        a.apps.into_iter().map(|r| (r.app, format!("{:.3}", r.score), r.precedent)).collect()
    }

    #[test]
    fn a_lookback_that_is_not_whole_minutes_is_told_in_seconds() {
        assert_eq!((super::chronic_span(1800), super::chronic_span(1290)), ("in the 30 min before the incident".to_owned(), "in the 1290 s before the incident".to_owned()));
    }

    #[test]
    fn a_write_up_named_after_this_or_a_later_incident_is_written_after_it() {
        let alerts = [alert("ledger-db", "PoolSaturated", T - 600)];
        let root = fixture("written-after", &[("alerts", "alerts.json", &format!("[{}]", alerts.join(",")))]);
        std::fs::write(root.join("incidents.json"), format!(r#"[{{"id":"INC-11","service":"checkout","opened":{T}}},{{"id":"INC-12","service":"checkout","opened":{}}},{{"id":"INC-10","service":"checkout","opened":{}}}]"#, T + DAY, T - DAY)).unwrap();
        harvest(&root, None);
        let ws = Workspace::open(&root).unwrap();
        let snap = ws.store.snapshot().unwrap();
        let later = super::written_after(&snap, "INC-11").unwrap();
        let file = |name: &str| {
            let p = root.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "# Postmortem: the ledger pool ran out\n").unwrap();
            later(&root, name)
        };
        assert_eq!((file("INC-11.md"), file("INC-12-followup.md"), file("incidents/INC-12/README.md")), (true, true, true));
        assert_eq!((file("INC-10.md"), file("ledger-pool.md")), (false, false));
        // A directory above the code source that names an incident does not count.
        assert!(!later(&root.join("incidents/INC-12"), "README.md"));
    }

    #[test]
    fn similar_lists_the_threads_that_name_a_past_incident() {
        let alerts = [alert("ledger-db", "PoolSaturated", T - 600), alert("ledger-db", "PoolSaturated", T + DAY - 600)];
        let chat = format!(
            r#"[{{"ts":"{}.000100","channel":"incidents","text":"INC-11: ledger-db pool is saturated"}},{{"ts":"{}.000200","channel":"ops","text":"unrelated deploy note"}},{{"ts":"{}.000300","channel":"incidents","text":"INC-12 looks like INC-11 again"}}]"#,
            T + 120,
            T + 180,
            T + DAY + 300
        );
        let root = fixture("similar-threads", &[("alerts", "alerts.json", &format!("[{}]", alerts.join(","))), ("discussions", "chat.json", &chat)]);
        std::fs::write(root.join("incidents.json"), format!(r#"[{{"id":"INC-11","service":"checkout","opened":{T}}},{{"id":"INC-12","service":"checkout","opened":{}}}]"#, T + DAY)).unwrap();
        harvest(&root, None);
        let ws = Workspace::open(&root).unwrap();
        let similar = super::similar(&ws.store.snapshot().unwrap(), "INC-12", &ws.config.correlation, 5, &mut Default::default()).unwrap();
        let threads: Vec<(Option<String>, Option<String>)> = similar[0].threads.iter().map(|t| (t.at.clone(), t.channel.clone())).collect();
        assert_eq!((similar[0].incident.as_str(), threads), ("id:inc/inc-11", vec![(Some(crate::term::format_millis((T + 120) * 1000)), Some("incidents".to_owned()))]));
    }

    #[test]
    fn similar_lists_the_roots_rejected_on_a_past_incident_and_chains_ranks_as_before() {
        let root = twice("ruled-out");
        Workspace::open(&root).unwrap().verdict("id:chain/inc-1-1", false, "oncall", &["pool was at 40%".into()]).unwrap();
        let ws = Workspace::open(&root).unwrap();
        let similar = super::similar(&ws.store.snapshot().unwrap(), "INC-2", &ws.config.correlation, 5, &mut Default::default()).unwrap();
        assert_eq!(similar.len(), 1);
        assert_eq!(similar[0].ruled_out, [super::RuledOut { app: "ledger-db".into(), signal: "ALERT".into(), evidence: vec!["pool was at 40%".into()] }]);
        assert!(similar[0].cause_apps.is_empty());
        assert_eq!(ranked(&root, "INC-2", |st| st.precedent_weight = 0.1), [("ledger-db".to_owned(), "0.900".to_owned(), None), ("payments-api".to_owned(), "0.900".to_owned(), None)]);
    }

    #[test]
    fn a_superseded_verdict_is_neither_a_precedent_nor_ruled_out() {
        let root = twice("superseded");
        let ws = Workspace::open(&root).unwrap();
        ws.verdict("id:chain/inc-1-1", false, "oncall", &["pool was at 40%".into()]).unwrap();
        ws.verdict("id:chain/inc-1-1", true, "oncall", &["PM-9".into()]).unwrap();
        let similar = super::similar(&ws.store.snapshot().unwrap(), "INC-2", &ws.config.correlation, 5, &mut Default::default()).unwrap();
        assert_eq!(similar[0].ruled_out, []);
        assert_eq!(similar[0].cause_apps, ["ledger-db"]);
        let mark = Some(PastRoot { incident: "id:inc/inc-1".into(), similarity: 1.0, app: "ledger-db".into(), signal: "ALERT".into(), evidence: vec!["PM-9".into()] });
        assert_eq!(ranked(&root, "INC-2", |_| {}), [("ledger-db".to_owned(), "0.900".to_owned(), mark), ("payments-api".to_owned(), "0.900".to_owned(), None)]);
        ws.verdict("id:chain/inc-1-1", false, "oncall", &["PM-9 was wrong".into()]).unwrap();
        let similar = super::similar(&ws.store.snapshot().unwrap(), "INC-2", &ws.config.correlation, 5, &mut Default::default()).unwrap();
        assert_eq!(similar[0].ruled_out, [super::RuledOut { app: "ledger-db".into(), signal: "ALERT".into(), evidence: vec!["PM-9 was wrong".into()] }]);
        assert_eq!(ranked(&root, "INC-2", |_| {}), [("ledger-db".to_owned(), "0.900".to_owned(), None), ("payments-api".to_owned(), "0.900".to_owned(), None)]);
    }

    #[test]
    fn a_cause_accepted_on_a_similar_incident_is_marked_and_can_be_ranked_higher() {
        let root = twice("precedent");
        Workspace::open(&root).unwrap().verdict("id:chain/inc-1-2", true, "oncall", &["PM-7".into()]).unwrap();
        let mark = Some(PastRoot { incident: "id:inc/inc-1".into(), similarity: 1.0, app: "payments-api".into(), signal: "ALERT".into(), evidence: vec!["PM-7".into()] });
        assert_eq!(ranked(&root, "INC-2", |_| {}), [("ledger-db".to_owned(), "0.900".to_owned(), None), ("payments-api".to_owned(), "0.900".to_owned(), mark.clone())]);
        assert_eq!(ranked(&root, "INC-2", |st| st.precedent_weight = 0.1), [("payments-api".to_owned(), "1.000".to_owned(), mark), ("ledger-db".to_owned(), "0.900".to_owned(), None)]);
        // INC-2 opened later, so it is no precedent for INC-1, unless an evaluation says so.
        assert!(ranked(&root, "INC-1", |st| st.precedent_weight = 0.1).iter().all(|r| r.2.is_none()));
        Workspace::open(&root).unwrap().verdict("id:chain/inc-2-2", true, "oncall", &["PM-9".into()]).unwrap();
        assert_eq!(ranked(&root, "INC-1", |st| st.past_any_time = true)[1].2.as_ref().map(|p| p.incident.as_str()), Some("id:inc/inc-2"));
    }

    #[test]
    fn a_harvest_stores_the_ranks_the_precedent_weight_gives() {
        let root = twice("precedent-stored");
        Workspace::open(&root).unwrap().verdict("id:chain/inc-1-2", true, "oncall", &[]).unwrap();
        let config = std::fs::read_to_string(root.join(".ograph/config.toml")).unwrap();
        std::fs::write(root.join(".ograph/config.toml"), config + "[correlation]\nprecedent_weight = 0.1\n").unwrap();
        harvest(&root, None);
        let ws = Workspace::open(&root).unwrap();
        let rows = crate::sparql::run(&ws.store.snapshot().unwrap(), &crate::sparql::parse("SELECT ?app WHERE { ?c corr:leadsTo ?i ; corr:rank 1 ; corr:candidateApp ?app . ?i inc:id \"INC-2\" }").unwrap(), None).unwrap();
        assert_eq!(serde_json::to_value(&rows).unwrap()["rows"], serde_json::json!([["id:app/payments-api"]]));
    }

    #[test]
    fn chains_list_what_weakens_each_application_when_asked() {
        // checkout -> payments-api -> ledger-db from the catalog, and ledger-db -> payments-api
        // from spans: ledger-db shares payments-api with checkout without depending on it.
        let span = |id: &str, parent: &str, service: &str| format!(r#"{{"trace_id":"t1","span_id":"{id}","parent_span_id":"{parent}","service":"{service}","start_ms":{}000,"duration_us":1000,"status":"ok"}}"#, T - 900);
        let traces = [span("a", "", "ledger-db"), span("b", "a", "payments-api")].join("\n");
        let alerts = format!("[{},{}]", alert("ledger-db", "PoolSaturated", T - 600), alert("payments-api", "ErrorRate", T - 300));
        let deployment = format!(r#"{{"service":"checkout","version":"2","at":{}}}"#, T - 100);
        let root = fixture("against", &[("alerts", "alerts.json", &alerts), ("traces", "traces.jsonl", &traces), ("deployments", "deployments.jsonl", &deployment)]);
        harvest(&root, None);
        let against = |on: bool| -> Vec<(String, serde_json::Value)> {
            let ws = Workspace::open(&root).unwrap();
            let snap = ws.store.snapshot().unwrap();
            let ids = crate::correlate::Ids::new(&snap).unwrap();
            let st = Settings { against: on, ..ws.config.correlation };
            let mut a = super::chains(&snap, &ids, super::lookup(&snap, "INC-1").unwrap(), &st, &mut Default::default()).unwrap();
            a.apps.sort_by(|x, y| x.app.cmp(&y.app));
            a.apps.into_iter().map(|r| (r.app, serde_json::to_value(&r.against).unwrap())).collect()
        };
        let at = |s: i64| crate::term::format_millis(s * 1000);
        let earlier = |app: &str, s: i64| serde_json::json!({"type": "callee_earlier", "app": app, "signal": "ALERT", "at": at(s), "event": format!("id:ev/alert-{app}-{}-{}000", if app == "ledger-db" { "poolsaturated" } else { "errorrate" }, s)});
        // ledger-db's sibling under payments-api is checkout, which depends on ledger-db.
        let want = vec![
            ("checkout".to_owned(), serde_json::json!([earlier("payments-api", T - 300), {"type": "siblings_degraded", "callee": "payments-api", "apps": ["ledger-db"]}, {"type": "change_without_anomaly"}])),
            ("ledger-db".to_owned(), serde_json::json!([])),
            ("payments-api".to_owned(), serde_json::json!([earlier("ledger-db", T - 600)])),
        ];
        assert_eq!(against(true), want);
        assert!(against(false).iter().all(|(_, v)| v == &serde_json::json!([])), "nothing without the setting");
    }
}
