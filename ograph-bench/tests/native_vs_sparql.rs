//! The native paths behind `before` (correlate::candidates over Snapshot::events_on) and `blast`
//! (correlate::upstream) against equivalent SPARQL on random small stores, now and in a
//! --known-at view, and that SPARQL against Oxigraph (docs/evidence/robustness.txt, part P).
//! OGRAPH_PROP_SEED=<seed> runs one case; OGRAPH_PROP_CASES=<n> sets how many (1,000 in a
//! release build, the gate's count, and 100 in a debug build, which CI's `./x test` runs).

use ograph_core::correlate::{self, Ids, Settings};
use ograph_core::store::{GraphSel, Snapshot, Store};
use ograph_core::term::{self, Id};
use ograph_core::vocab::{DATA, RDF_TYPE, evt, inc, ops};
use ograph_core::sparql;
use oxrdf::vocab::xsd;
use oxrdf::{GraphName, Literal, NamedNode, Quad, Term};
use std::path::PathBuf;

const T0: i64 = 1_790_812_800_000;
const MIN: i64 = 60_000;
const DAY: i64 = 86_400_000;
const CLASSES: [&str; 5] = [evt::DEPLOYMENT, evt::LOG_ERROR, evt::ALERT, evt::CONFIG_CHANGE, evt::METRIC_ANOMALY];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len() as u64) as usize]
    }
}

fn node(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("{DATA}{local}"))
}
fn graph(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("https://ograph.dev/graph/{local}"))
}
fn date(ms: i64) -> Term {
    Literal::new_typed_literal(term::format_millis(ms), xsd::DATE_TIME).into()
}
fn quad(s: &NamedNode, p: &str, o: impl Into<Term>, g: &NamedNode) -> Quad {
    Quad::new(s.clone(), NamedNode::new_unchecked(p), o.into(), GraphName::NamedNode(g.clone()))
}

struct World {
    quads: Vec<Quad>,
    apps: Vec<NamedNode>,
    incidents: Vec<NamedNode>,
    /// The incidents' times and a few others: dependency dates and blast times are drawn from
    /// them half the time, so a date equal to the time asked about is common.
    moments: Vec<i64>,
    /// Extra events a graph replace brings in.
    late: Vec<Quad>,
}

fn generate(rng: &mut Rng) -> World {
    let mut quads = Vec::new();
    let catalogs = [graph("harvest/catalog/a"), graph("harvest/catalog/b"), graph("harvest/code/c")];
    let evgraphs = [graph("harvest/logs/x"), graph("harvest/alerts/y")];
    let incg = graph("harvest/incidents/all");
    let apps: Vec<NamedNode> = (0..2 + rng.below(7)).map(|i| node(&format!("app/a{i}"))).collect();
    let opened: Vec<i64> = (0..1 + rng.below(3)).map(|_| T0 + DAY + rng.below(24 * 60) as i64 * MIN).collect();
    let mut moments = opened.clone();
    moments.extend((0..4).map(|_| T0 + rng.below(48 * 60) as i64 * MIN));
    let when = |rng: &mut Rng| if rng.chance(50) { *rng.pick(&moments) } else { T0 + rng.below(48 * 60) as i64 * MIN };
    for a in &apps {
        quads.push(quad(a, RDF_TYPE, NamedNode::new_unchecked(ops::APPLICATION), &catalogs[0]));
    }
    for (i, x) in apps.iter().enumerate() {
        for (j, y) in apps.iter().enumerate() {
            if !rng.chance(if i == j { 5 } else { 30 }) {
                continue;
            }
            let mut stated = vec![rng.below(3) as usize];
            if rng.chance(25) {
                stated.push(rng.below(3) as usize);
            }
            for &g in &stated {
                quads.push(quad(x, ops::DEPENDS_ON, y.clone(), &catalogs[g]));
            }
            if rng.chance(40) {
                let n = node(&format!("dep/{i}-{j}"));
                let g = &catalogs[*rng.pick(&stated)];
                quads.push(quad(&n, ops::CALLER, x.clone(), g));
                quads.push(quad(&n, ops::CALLEE, y.clone(), g));
                for &g in &stated {
                    if rng.chance(70) {
                        for _ in 0..1 + rng.below(2) {
                            quads.push(quad(&n, ops::VALID_FROM, date(when(rng)), &catalogs[g]));
                        }
                    }
                }
                if rng.chance(15) {
                    quads.push(quad(&n, ops::VALID_FROM, date(when(rng)), &catalogs[rng.below(3) as usize]));
                }
            }
        }
    }
    let mut incidents = Vec::new();
    for (k, &t) in opened.iter().enumerate() {
        let i = node(&format!("inc/i{k}"));
        quads.push(quad(&i, RDF_TYPE, NamedNode::new_unchecked(inc::INCIDENT), &incg));
        quads.push(quad(&i, evt::ON, rng.pick(&apps).clone(), &incg));
        quads.push(quad(&i, evt::AT, date(t), &incg));
        incidents.push(i);
    }
    let event = |rng: &mut Rng, n: usize, out: &mut Vec<Quad>| {
        let e = node(&format!("ev/e{n}"));
        let t = *rng.pick(&opened);
        // Offsets that land on the window bounds (1, 5 and 30 minutes, the 24 hour episode
        // lookback, the incident itself) as well as anywhere in the two days.
        let at = match rng.below(4) {
            0 => t - *rng.pick(&[0, 1, 5, 30, 31, 24 * 60, 24 * 60 + 1, 24 * 60 + 5, 24 * 60 + 30, 24 * 60 + 31, -1]) * MIN,
            1 => t - rng.below(40) as i64 * MIN,
            _ => T0 + rng.below(3 * 24 * 60) as i64 * MIN,
        };
        let g = rng.pick(&evgraphs).clone();
        let other = rng.pick(&evgraphs).clone();
        let class = if rng.chance(5) { inc::INCIDENT } else { *rng.pick(&CLASSES) };
        out.push(quad(&e, RDF_TYPE, NamedNode::new_unchecked(class), &g));
        out.push(quad(&e, evt::ON, rng.pick(&apps).clone(), &g));
        if rng.chance(10) {
            out.push(quad(&e, evt::ON, rng.pick(&apps).clone(), &other));
        }
        out.push(quad(&e, evt::AT, date(at), if rng.chance(15) { &other } else { &g }));
        if rng.chance(5) {
            out.push(quad(&e, evt::AT, date(at + rng.below(10) as i64 * MIN), &other));
        }
        if rng.chance(25) {
            out.push(quad(&e, evt::UNTIL, date(at + *rng.pick(&[0, 1, 29, 30, 31, 24 * 60]) * MIN), &g));
        }
    };
    let n_events = rng.below(26) as usize;
    for n in 0..n_events {
        event(rng, n, &mut quads);
    }
    let mut late = Vec::new();
    for n in 0..rng.below(4) as usize {
        event(rng, 100 + n, &mut late);
    }
    World { quads, apps, incidents, moments, late }
}

fn ids(tx: &mut ograph_core::store::Tx<'_>, qs: &[Quad]) -> ograph_core::store::Result<Vec<[Id; 4]>> {
    qs.iter()
        .map(|q| {
            let GraphName::NamedNode(g) = &q.graph_name else { unreachable!() };
            Ok([tx.intern(&q.subject.clone().into())?, tx.intern(&q.predicate.clone().into())?, tx.intern(&q.object)?, tx.intern(&g.clone().into())?])
        })
        .collect()
}

/// Three dated inserts, then removals, a graph clear or a graph replace at 4000 ms.
fn build(path: &PathBuf, w: &World, rng: &mut Rng) -> Store {
    let store = Store::open(path).unwrap();
    let mut parts: [Vec<Quad>; 3] = Default::default();
    for q in &w.quads {
        parts[rng.below(3) as usize].push(q.clone());
    }
    for (k, part) in parts.iter().enumerate() {
        store.transact_at(1000 * (k as i64 + 1), |tx| { let q = ids(tx, part)?; tx.insert(q) }).unwrap();
    }
    let gone: Vec<Quad> = w.quads.iter().filter(|_| rng.chance(10)).cloned().collect();
    let clear = rng.chance(30).then(|| w.quads[rng.below(w.quads.len() as u64) as usize].graph_name.clone());
    let replace = rng.chance(40).then(|| w.quads[rng.below(w.quads.len() as u64) as usize].graph_name.clone());
    let late = w.late.clone();
    let keep = rng.next();
    store
        .transact_at(4000, |tx| {
            let q = ids(tx, &gone)?;
            tx.remove(q)?;
            if let Some(GraphName::NamedNode(g)) = &clear {
                let g = tx.intern(&g.clone().into())?;
                tx.clear_graph(g)?;
            }
            if let Some(GraphName::NamedNode(gn)) = &replace {
                let g = tx.intern(&gn.clone().into())?;
                let mut keep = Rng(keep);
                let mut triples: Vec<[Id; 3]> = tx.graph_quads(g)?.into_iter().filter(|_| keep.chance(60)).map(|[s, p, o, _]| [s, p, o]).collect();
                let new: Vec<Quad> = late.iter().map(|q| Quad::new(q.subject.clone(), q.predicate.clone(), q.object.clone(), GraphName::NamedNode(gn.clone()))).collect();
                triples.extend(ids(tx, &new)?.into_iter().map(|[s, p, o, _]| [s, p, o]));
                tx.replace_graph(g, triples)?;
            }
            Ok(())
        })
        .unwrap();
    store
}

fn dt(ms: i64) -> String {
    format!("\"{}\"^^<{}>", term::format_millis(ms), xsd::DATE_TIME.as_str())
}

/// A filter that keeps the dependency `u -> w` when it held at `at`: some graph states it with
/// no date for its dating node in that graph, or with a date at or before `at`.
fn holds(u: &str, w: &str, at: Option<i64>, k: &mut usize) -> String {
    let Some(at) = at else { return String::new() };
    *k += 1;
    let (g, n, v) = (format!("?g{k}"), format!("?n{k}"), format!("?v{k}"));
    let (dep, caller, callee, vf) = (ops::DEPENDS_ON, ops::CALLER, ops::CALLEE, ops::VALID_FROM);
    format!(
        "FILTER EXISTS {{ GRAPH {g} {{ {u} <{dep}> {w} }} FILTER(NOT EXISTS {{ {n} <{caller}> {u} ; <{callee}> {w} . GRAPH {g} {{ {n} <{vf}> {v} }} }} || EXISTS {{ {n} <{caller}> {u} ; <{callee}> {w} . GRAPH {g} {{ {n} <{vf}> {v} FILTER({v} <= {}) }} }}) }}",
        dt(at)
    )
}

/// Walks of `hops` dependency hops from `from` to `to`, binding `?d` to `hops`, through
/// dependencies that held at `at`.
fn walk(from: &str, to: &str, hops: usize, at: Option<i64>, k: &mut usize) -> String {
    let dep = ops::DEPENDS_ON;
    let nodes: Vec<String> = (0..=hops).map(|h| if h == 0 { from.to_owned() } else if h == hops { to.to_owned() } else { format!("?w{h}") }).collect();
    let mut body = String::new();
    for h in 0..hops {
        body += &format!("{} <{dep}> {} . {} ", nodes[h], nodes[h + 1], holds(&nodes[h], &nodes[h + 1], at, k));
    }
    format!("{{ {body} BIND({hops} AS ?d) }}")
}

fn candidates_query(i: &str, app: &str, t: i64, st: &Settings) -> String {
    let mut k = 0;
    let mut branches = vec![format!("{{ BIND({app} AS ?x) BIND(0 AS ?d) }}")];
    branches.extend((1..=st.depth).map(|h| walk(app, "?x", h, Some(t), &mut k)));
    let opens = t - st.window_s * 1000;
    let (from, to) = (opens - DAY, t + st.after_s * 1000);
    let (on, at, until, ty, incident) = (evt::ON, evt::AT, evt::UNTIL, RDF_TYPE, inc::INCIDENT);
    format!(
        "SELECT ?e ?x ?t ?u (MIN(?d) AS ?dist) WHERE {{ {} ?e <{on}> ?x ; <{at}> ?t . OPTIONAL {{ ?e <{until}> ?u }} \
         FILTER(datatype(?t) = <{}> && ?t >= {} && ?t <= {}) FILTER(?e != {i}) FILTER NOT EXISTS {{ ?e <{ty}> <{incident}> }} \
         FILTER(IF(BOUND(?u) && ?u > ?t, ?u, ?t) >= {}) }} GROUP BY ?e ?x ?t ?u",
        branches.join(" UNION "),
        xsd::DATE_TIME.as_str(),
        dt(from),
        dt(to),
        dt(opens)
    )
}

fn upstream_query(app: &str, depth: usize, at: Option<i64>) -> String {
    let mut k = 0;
    let branches: Vec<String> = (1..=depth).map(|h| walk("?y", app, h, at, &mut k)).collect();
    format!("SELECT ?y (MIN(?d) AS ?dist) WHERE {{ {} FILTER(?y != {app}) }} GROUP BY ?y", branches.join(" UNION "))
}

fn show(t: &Option<Term>) -> String {
    match t {
        None => "-".into(),
        Some(Term::NamedNode(n)) => n.as_str().to_owned(),
        Some(Term::Literal(l)) if l.datatype() == xsd::DATE_TIME => term::parse_millis(l.value()).map_or_else(|| l.value().to_owned(), |m| m.to_string()),
        Some(Term::Literal(l)) => l.value().to_owned(),
        Some(t) => t.to_string(),
    }
}

/// Rows as text, with a candidate's `?u` turned into its end (max of until and at), as the
/// native signal holds it.
fn rows(sols: Vec<Vec<Option<Term>>>, candidates: bool) -> Vec<String> {
    let mut out: Vec<String> = sols
        .iter()
        .map(|r| {
            let mut v: Vec<String> = r.iter().map(show).collect();
            if candidates {
                let t: i64 = v[2].parse().unwrap();
                let end = v[3].parse::<i64>().map_or(t, |u| u.max(t));
                v[3] = end.to_string();
            }
            v.join(" ")
        })
        .collect();
    out.sort();
    out
}

fn ox_solutions(store: &oxigraph::store::Store, q: &str) -> Vec<Vec<Option<Term>>> {
    let mut prepared = oxigraph::sparql::SparqlEvaluator::new().for_query(sparql::parse(q).unwrap());
    prepared.dataset_mut().set_default_graph_as_union();
    let oxigraph::sparql::QueryResults::Solutions(s) = prepared.on_store(store).execute().unwrap() else { unreachable!() };
    s.map(|s| s.unwrap().values().to_vec()).collect()
}

fn oxigraph_of(snap: &Snapshot) -> oxigraph::store::Store {
    let store = oxigraph::store::Store::new().unwrap();
    for q in snap.quads([None, None, None], GraphSel::AnyNamed) {
        let [s, p, o, g] = q.unwrap().map(|x| snap.term(x).unwrap());
        let (Term::NamedNode(s), Term::NamedNode(p), Term::NamedNode(g)) = (s, p, g) else { unreachable!() };
        store.insert(&Quad::new(s, p, o, GraphName::NamedNode(g))).unwrap();
    }
    store
}

#[derive(Default)]
struct Tally {
    before: usize,
    blast: usize,
    past_views: usize,
    mismatches: Vec<String>,
}

fn check(seed: u64, dir: &std::path::Path, tally: &mut Tally) {
    let mut rng = Rng(seed);
    let w = generate(&mut rng);
    let path = dir.join(format!("case-{seed}.redb"));
    let _ = std::fs::remove_file(&path);
    let store = build(&path, &w, &mut rng);
    let at_past = rng.below(5001) as i64;
    let views = [("now", store.snapshot().unwrap()), ("past", store.snapshot().unwrap().known_at(at_past).unwrap())];
    for (view, s) in &views {
        let ox = (*view == "now").then(|| oxigraph_of(s));
        let ids = Ids::new(s).unwrap();
        let compare = |what: String, q: String, native: Vec<String>, candidates: bool| {
            let mut out = Vec::new();
            let ours = rows(sparql::solutions(s, &q).unwrap(), candidates);
            if ours != native {
                out.push(format!("seed {seed} {view} {what}: native {native:?}, SPARQL {ours:?}"));
            }
            if let Some(ox) = &ox {
                let theirs = rows(ox_solutions(ox, &q), candidates);
                if theirs != ours {
                    out.push(format!("seed {seed} {view} {what}: Oxigraph {theirs:?}, ours {ours:?}"));
                }
            }
            out
        };
        for i in &w.incidents {
            let iri = format!("<{}>", i.as_str());
            let anchor = sparql::solutions(s, &format!("SELECT ?a ?t WHERE {{ {iri} <{}> ?a ; <{}> ?t }}", evt::ON, evt::AT)).unwrap();
            let Some(inc_id) = s.iri(i.as_str()).unwrap() else { continue };
            let st = Settings { window_s: *rng.pick(&[60, 300, 1800]), depth: rng.below(5) as usize, ..Settings::default() };
            match (anchor.as_slice(), correlate::candidates(s, &ids, inc_id, &st)) {
                ([row], Ok((_, t, cands))) => {
                    let app = format!("<{}>", show(&row[0]));
                    let mut nat: Vec<String> = cands.iter().map(|c| format!("{} {} {} {} {}", c.iri, c.app_iri, c.at_ms, c.until_ms, c.distance)).collect();
                    nat.sort();
                    tally.mismatches.extend(compare(format!("before {iri} depth {} window {}", st.depth, st.window_s), candidates_query(&iri, &app, t, &st), nat, true));
                    tally.before += 1;
                }
                ([], Err(_)) => {}
                (rows, native) => tally.mismatches.push(format!("seed {seed} {view} anchor of {iri}: SPARQL {} rows, native ok {}", rows.len(), native.is_ok())),
            }
        }
        for a in &w.apps {
            let Some(app) = s.iri(a.as_str()).unwrap() else { continue };
            let iri = format!("<{}>", a.as_str());
            let depth = 1 + rng.below(4) as usize;
            for at in [None, Some(if rng.chance(50) { *rng.pick(&w.moments) } else { T0 + rng.below(48 * 60) as i64 * MIN })] {
                let mut nat: Vec<String> = correlate::upstream(s, &ids, app, depth, at).unwrap().into_iter().map(|(y, d)| format!("{} {d}", show(&Some(s.term(y).unwrap())))).collect();
                nat.sort();
                tally.mismatches.extend(compare(format!("blast {iri} depth {depth} at {at:?}"), upstream_query(&iri, depth, at), nat, false));
                tally.blast += 1;
            }
        }
        if *view == "past" {
            tally.past_views += 1;
        }
    }
    drop(views);
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn native_paths_answer_as_sparql_does_on_random_stores() {
    let dir = std::env::temp_dir().join(format!("ograph-prop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let seeds: Vec<u64> = match std::env::var("OGRAPH_PROP_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => (0..std::env::var("OGRAPH_PROP_CASES").map_or(if cfg!(debug_assertions) { 100 } else { 1000 }, |n| n.parse().unwrap())).collect(),
    };
    let mut tally = Tally::default();
    for &seed in &seeds {
        check(seed, &dir, &mut tally);
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("{} cases: {} before comparisons, {} blast comparisons, {} past views, {} mismatches", seeds.len(), tally.before, tally.blast, tally.past_views, tally.mismatches.len());
    for m in tally.mismatches.iter().take(20) {
        println!("MISMATCH {m}");
    }
    assert!(tally.mismatches.is_empty(), "{} mismatches; first: {}", tally.mismatches.len(), tally.mismatches[0]);
}
