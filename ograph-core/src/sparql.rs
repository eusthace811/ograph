//! SPARQL over the store through `spareval::QueryableDataset`. This module is the only place that
//! touches spareval, so a breaking change in the pinned 0.x crates lands here alone.

use crate::store::{GraphSel, Result as StoreResult, Snapshot, corrupted};
use crate::term::{self, EPHEMERAL, Id};
use crate::vocab;
use oxrdf::{Term, Triple, Variable};
use spareval::{ExpressionTerm, InternalQuad, QueryEvaluator, QueryResults, QueryableDataset};
use spargebra::SparqlParser;
use std::cell::RefCell;
use rustc_hash::FxHashMap;

/// One query's view: the snapshot plus query-time terms that are not in the dictionary.
pub struct View<'a> {
    snap: &'a Snapshot,
    extra: RefCell<(Vec<Term>, FxHashMap<Term, Id>)>,
    memo: RefCell<FxHashMap<Id, ExpressionTerm>>,
}

impl<'a> View<'a> {
    pub fn new(snap: &'a Snapshot) -> Self {
        Self { snap, extra: RefCell::default(), memo: RefCell::default() }
    }
}

impl<'a> QueryableDataset<'a> for View<'a> {
    type InternalTerm = Id;
    type Error = redb::Error;

    fn internal_quads_for_pattern(
        &self,
        subject: Option<&Id>,
        predicate: Option<&Id>,
        object: Option<&Id>,
        graph_name: Option<Option<&Id>>,
    ) -> impl Iterator<Item = StoreResult<InternalQuad<Id>>> + use<'a> {
        let spo = [subject.copied(), predicate.copied(), object.copied()];
        let sel = match graph_name {
            Some(None) => GraphSel::Union,
            Some(Some(&g)) => GraphSel::Named(g),
            None => GraphSel::AnyNamed,
        };
        let snap: &'a Snapshot = self.snap;
        snap.quads(spo, sel).map(move |q| {
            q.map(|[s, p, o, g]| InternalQuad {
                subject: s,
                predicate: p,
                object: o,
                graph_name: (sel != GraphSel::Union).then_some(g),
            })
        })
    }

    fn internal_named_graphs(&self) -> impl Iterator<Item = StoreResult<Id>> + use<'a> {
        let graphs = self.snap.graphs().map(|g| g.into_iter().map(|(g, _)| g).collect::<Vec<_>>());
        let (ok, err) = match graphs {
            Ok(g) => (g, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        err.map(Err).into_iter().chain(ok.into_iter().map(Ok))
    }

    fn contains_internal_graph_name(&self, g: &Id) -> StoreResult<bool> {
        self.snap.has_graph(*g)
    }

    fn internalize_term(&self, term: Term) -> StoreResult<Id> {
        if let Some(id) = self.snap.id(&term)? {
            return Ok(id);
        }
        let (terms, ids) = &mut *self.extra.borrow_mut();
        Ok(*ids.entry(term).or_insert_with_key(|t| {
            terms.push(t.clone());
            EPHEMERAL | (terms.len() as Id - 1)
        }))
    }

    fn externalize_term(&self, id: Id) -> StoreResult<Term> {
        if id & EPHEMERAL != 0 {
            return self.extra.borrow().0.get((id & !EPHEMERAL) as usize).cloned().ok_or_else(|| corrupted("bad ephemeral id"));
        }
        self.snap.term(id)
    }

    fn externalize_expression_term(&self, id: Id) -> StoreResult<ExpressionTerm> {
        if id & EPHEMERAL == 0
            && let Some(t) = term::inline_expression(id) {
                return Ok(t);
            }
        if let Some(t) = self.memo.borrow().get(&id) {
            return Ok(t.clone());
        }
        let t = ExpressionTerm::from(self.externalize_term(id)?);
        self.memo.borrow_mut().insert(id, t.clone());
        Ok(t)
    }

    fn internalize_expression_term(&self, term: ExpressionTerm) -> StoreResult<Id> {
        if let ExpressionTerm::DateTimeLiteral(dt) = &term
            && let Some(m) = term::millis_of(*dt) {
                return Ok(term::time_id(m));
            }
        self.internalize_term(term.into())
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Answer {
    /// `truncated`: the limit stopped it, and more rows match.
    Solutions {
        variables: Vec<String>,
        rows: Vec<Vec<Option<String>>>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    Boolean { value: bool },
    Graph {
        triples: Vec<[String; 3]>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
}

pub fn parse(query: &str) -> anyhow::Result<spargebra::Query> {
    let mut parser = SparqlParser::new();
    for (p, ns) in vocab::PREFIXES {
        parser = parser.with_prefix(*p, *ns)?;
    }
    parser.clone().parse_query(query).or_else(|e| {
        if parser.clone().parse_update(query).is_ok_and(|u| !u.operations.is_empty()) {
            anyhow::bail!("read-only: SPARQL updates are not allowed");
        }
        match unescaped_id(&parser, query) {
            Some(name) => anyhow::bail!("{e}: write {name} as {} inside a query, or use the full IRI", escape_id(name)),
            None => Err(e.into()),
        }
    })
}

/// A data id written as commands print it (`id:app/ledger-db`, `id:ev/deploy-x-2.3.1-17953...`),
/// which SPARQL cannot parse: a `/`, or more than one `.`, stops the parser with an error that
/// does not mention it. Comments, strings and IRIs are matched first, so ids inside them are
/// skipped, and an id is named only when escaping every id makes the query parse.
fn unescaped_id<'q>(parser: &SparqlParser, query: &'q str) -> Option<&'q str> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        let skipped = concat!(
            r#"#[^\n]*|"""(?:"{0,2}(?:[^"\\]|\\.))*(?:"""|$)|'''(?:'{0,2}(?:[^'\\]|\\.))*(?:'''|$)"#,
            r#"|"(?:[^"\\\n]|\\.)*"?|'(?:[^'\\\n]|\\.)*'?|<[^<>"{}|^`\\\s]*>"#,
        );
        // One step of a local name: word characters, `-`, inner dots and %XX (graph ids of paths).
        let step = r"(?:[\w-]|%[0-9A-Fa-f]{2})(?:(?:[\w.-]|%[0-9A-Fa-f]{2})*(?:[\w-]|%[0-9A-Fa-f]{2}))?";
        regex::Regex::new(&format!(r"{skipped}|\b((?:id|g):{step}(?:/{step})+)")).unwrap()
    });
    let first = re.captures_iter(query).find_map(|c| c.get(1))?;
    let escaped = re.replace_all(query, |c: &regex::Captures| c.get(1).map_or_else(|| c[0].to_string(), |id| escape_id(id.as_str())));
    parser.clone().parse_query(&escaped).is_ok().then(|| first.as_str())
}

fn escape_id(id: &str) -> String {
    id.replace('/', "\\/").replace('.', "\\.")
}

pub fn show(t: &Term) -> String {
    match t {
        Term::NamedNode(n) => vocab::compact(n.as_str()),
        Term::Literal(l) if l.datatype() == oxrdf::vocab::xsd::STRING => l.value().to_owned(),
        Term::Literal(l) if l.datatype() == oxrdf::vocab::xsd::DATE_TIME || l.datatype() == oxrdf::vocab::xsd::INTEGER || l.datatype() == oxrdf::vocab::xsd::DECIMAL => l.value().to_owned(),
        other => other.to_string(),
    }
}

/// Text outside the string literals of a query's canonical serialization, where spargebra
/// writes every literal in double quotes, escaping `"` and backslash.
fn outside_literals(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (i, c) in text.char_indices() {
        match (quoted, escaped, c) {
            (true, true, _) => escaped = false,
            (true, false, '\\') => escaped = true,
            (true, false, '"') => (quoted, start) = (false, i + 1),
            (false, _, '"') => {
                out.push(&text[start..i]);
                quoted = true;
            }
            _ => {}
        }
    }
    if !quoted {
        out.push(&text[start..]);
    }
    out
}

/// Parses a query and rejects ontology names it cannot match: a class or property in one of the
/// ontology's namespaces that it does not declare (a typo returns no rows and looks like an
/// answer), with the nearest declared name, and a class with subclasses, since the store holds
/// only each node's most specific type.
pub fn check(query: &str, ont: &crate::ontology::Ontology) -> anyhow::Result<spargebra::Query> {
    static TOKEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = TOKEN.get_or_init(|| regex::Regex::new(r"<[^<>\s]*>|[?$]\w+|_:\w+|\w+|\S").unwrap());
    let schema = [vocab::ops::NS, vocab::evt::NS, vocab::inc::NS, vocab::disc::NS, vocab::corr::NS, vocab::rca::NS, vocab::harv::NS];
    let declared: std::collections::BTreeSet<String> =
        ont.graph.iter().filter_map(|t| match t.subject {
            oxrdf::NamedOrBlankNodeRef::NamedNode(n) => Some(n.as_str().to_owned()),
            _ => None,
        }).collect();
    let parsed = parse(query)?;
    let text = parsed.to_string();
    let (mut unknown, mut abstract_): (Vec<String>, Vec<String>) = Default::default();
    let segments: Vec<Vec<&str>> = outside_literals(&text).into_iter().map(|t| re.find_iter(t).map(|m| m.as_str()).collect()).collect();
    let iris = segments.iter().flat_map(|t| {
        t.iter().enumerate().filter_map(move |(i, x)| {
            let iri = x.strip_prefix('<')?.strip_suffix('>')?;
            iri.starts_with("https://ograph.dev/").then(|| (iri, matched_as_type(t, i)))
        })
    });
    for (iri, typed) in iris {
        let name = vocab::compact(iri);
        let is_leaf = |c: &String| !ont.classes.iter().any(|(d, sups)| d != c && sups.contains(c));
        let leaves: Vec<String> = ont.classes.iter().filter(|(c, sups)| typed && *c != iri && sups.contains(iri) && is_leaf(c)).map(|(c, _)| vocab::compact(c)).collect();
        let (list, msg) = if !leaves.is_empty() {
            (&mut abstract_, format!("{name} has subclasses, and each node stores only its most specific type, so match those: VALUES ?type {{ {} }} ?x a ?type", leaves.join(" ")))
        } else if !schema.iter().any(|ns| iri.starts_with(ns)) || declared.contains(iri) {
            continue;
        } else {
            let local = |s: &str| s.rsplit([':', '#', '/']).next().unwrap_or(s).to_lowercase();
            let nearest = declared
                .iter()
                .map(|d| vocab::compact(d))
                .map(|d| (strsim::jaro_winkler(&local(&name), &local(&d)), d))
                .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
                .filter(|(s, _)| *s >= 0.8);
            (&mut unknown, match nearest {
                Some((_, d)) => format!("{name} (did you mean {d}?)"),
                None => name,
            })
        };
        if !list.contains(&msg) {
            list.push(msg);
        }
    }
    anyhow::ensure!(unknown.is_empty(), "the ontology declares no {}; a query with an undeclared name matches nothing", unknown.join(", "));
    anyhow::ensure!(abstract_.is_empty(), "{}", abstract_.join("; "));
    Ok(parsed)
}

/// Whether the term at `t[i]`, a token of a canonical query, is the object of a predicate path
/// through `rdf:type` or `rdfs:subClassOf`: where a class with subclasses matches nothing.
fn matched_as_type(t: &[&str], i: usize) -> bool {
    let mut j = i;
    while j > 0 && matches!(t[j - 1], "*" | "+" | "?") {
        j -= 1;
    }
    let mut depth = 0;
    loop {
        let Some(k) = j.checked_sub(1) else { return false };
        j = k;
        match t[j] {
            "(" if depth == 0 => return false,
            "(" => depth -= 1,
            ")" => depth += 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    while j > 0 && t[j - 1] == "^" {
        j -= 1;
    }
    let subject = j.checked_sub(1).is_some_and(|k| ["?", "$", "_:", "<"].iter().any(|p| t[k].starts_with(p)));
    let typing = ["<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>", "<http://www.w3.org/2000/01/rdf-schema#subClassOf>"];
    subject && t[j..i].iter().any(|x| typing.contains(x))
}

/// An IRI as spargebra prints one, or a call of NOW: the IRI is matched first so a `NOW()` inside
/// it stays.
fn iri_or_now() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"<[^<>"{}|^`\\\s]*>|NOW\(\)"#).unwrap())
}

/// `parsed` with every `NOW()` read as `t_ms`. spareval takes "now" from the clock and has no
/// setting for it, so on a view of the past the query would otherwise mix that store with
/// today's time.
fn now_at(parsed: &spargebra::Query, t_ms: i64) -> anyhow::Result<spargebra::Query> {
    let text = parsed.to_string();
    let segments = outside_literals(&text);
    if !segments.iter().any(|t| t.contains("NOW()")) {
        return Ok(parsed.clone());
    }
    let instant = format!("\"{}\"^^<{}>", crate::term::format_millis(t_ms), oxrdf::vocab::xsd::DATE_TIME.as_str());
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for segment in segments {
        let start = segment.as_ptr() as usize - text.as_ptr() as usize;
        out.push_str(&text[done..start]);
        out.push_str(&iri_or_now().replace_all(segment, |c: &regex::Captures| if &c[0] == "NOW()" { instant.clone() } else { c[0].to_string() }));
        done = start + segment.len();
    }
    out.push_str(&text[done..]);
    Ok(SparqlParser::new().parse_query(&out)?)
}

/// Runs a parsed query and collects the answer. `limit` caps solution rows and graph triples,
/// and the answer says when it did. On a
/// [`Snapshot::known_at`] view, `NOW()` is that time.
pub fn run(snap: &Snapshot, parsed: &spargebra::Query, limit: Option<usize>) -> anyhow::Result<Answer> {
    let at_then;
    let parsed = match snap.known_at_ms() {
        Some(t) => {
            at_then = now_at(parsed, t)?;
            &at_then
        }
        None => parsed,
    };
    let evaluator = QueryEvaluator::new();
    let view = View::new(snap);
    let limit = limit.unwrap_or(usize::MAX);
    Ok(match evaluator.prepare(parsed).execute(view)? {
        QueryResults::Solutions(sols) => {
            let variables: Vec<String> = sols.variables().iter().map(|v| v.as_str().to_owned()).collect();
            let vars: Vec<Variable> = sols.variables().to_vec();
            let mut rows: Vec<Vec<Option<String>>> = Vec::new();
            for s in sols.take(limit.saturating_add(1)) {
                let s = s?;
                rows.push(vars.iter().map(|v| s.get(v).map(show)).collect());
            }
            let truncated = rows.len() > limit;
            rows.truncate(limit);
            Answer::Solutions { variables, rows, truncated }
        }
        QueryResults::Boolean(value) => Answer::Boolean { value },
        QueryResults::Graph(triples) => {
            let mut triples: Vec<[String; 3]> = triples
                .take(limit.saturating_add(1))
                .map(|t| t.map(|t: Triple| [show(&t.subject.into()), show(&t.predicate.into()), show(&t.object)]))
                .collect::<Result<_, _>>()?;
            let truncated = triples.len() > limit;
            triples.truncate(limit);
            Answer::Graph { triples, truncated }
        }
    })
}

/// Raw solutions as terms, for tests and the correctness gate.
pub fn solutions(snap: &Snapshot, query: &str) -> anyhow::Result<Vec<Vec<Option<Term>>>> {
    let parsed = parse(query)?;
    let evaluator = QueryEvaluator::new();
    let QueryResults::Solutions(sols) = evaluator.prepare(&parsed).execute(View::new(snap))? else {
        anyhow::bail!("not a SELECT query");
    };
    let vars: Vec<Variable> = sols.variables().to_vec();
    sols.map(|s| s.map(|s| vars.iter().map(|v| s.get(v).cloned()).collect()).map_err(Into::into)).collect()
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn an_answer_cut_at_its_limit_says_so() {
        let path = std::env::temp_dir().join(format!("ograph-sparql-limit-{}.redb", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = crate::store::Store::open(&path).unwrap();
        let snap = store.snapshot().unwrap();
        let answer = |q: &str, limit| serde_json::to_string(&super::run(&snap, &super::parse(q).unwrap(), Some(limit)).unwrap()).unwrap();
        let select = "SELECT ?n WHERE { VALUES ?n { 1 2 3 } }";
        assert_eq!(answer(select, 2), r#"{"kind":"solutions","variables":["n"],"rows":[["1"],["2"]],"truncated":true}"#);
        assert_eq!(answer(select, 3), r#"{"kind":"solutions","variables":["n"],"rows":[["1"],["2"],["3"]]}"#);
        let construct = "CONSTRUCT { ?n ops:name \"x\" } WHERE { VALUES ?n { id:app\\/a id:app\\/b } }";
        assert_eq!(answer(construct, 1), r#"{"kind":"graph","triples":[["id:app/a","ops:name","x"]],"truncated":true}"#);
        drop(snap);
        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn now_on_an_earlier_view_is_that_time() {
        let path = std::env::temp_dir().join(format!("ograph-sparql-now-{}.redb", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = crate::store::Store::open(&path).unwrap();
        let q = super::parse(r#"SELECT (NOW() AS ?now) ("NOW()" AS ?text) (NOW() > "2023-11-14T00:00:00Z"^^xsd:dateTime AS ?later) (<http://x/NOW()> AS ?iri) WHERE {}"#).unwrap();
        let then = store.snapshot().unwrap().known_at(1_700_000_000_000).unwrap();
        let super::Answer::Solutions { rows, .. } = super::run(&then, &q, None).unwrap() else { panic!("a SELECT answers with rows") };
        assert_eq!(rows, [[Some("2023-11-14T22:13:20Z".to_owned()), Some("NOW()".to_owned()), Some("\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>".to_owned()), Some("<http://x/NOW()>".to_owned())]]);
        let super::Answer::Solutions { rows, .. } = super::run(&store.snapshot().unwrap(), &q, None).unwrap() else { panic!("a SELECT answers with rows") };
        assert_ne!(rows[0][0], Some("2023-11-14T22:13:20Z".to_owned()));
        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn check_reads_names_not_literals() {
        let ont = crate::ontology::Ontology::load_default().unwrap();
        let err = |q: &str| check(q, &ont).err().map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(err(r#"SELECT ("<https://ograph.dev/ops#typo> \" <https://ograph.dev/ops#typo2>" AS ?t) WHERE {}"#), "");
        assert_eq!(err("SELECT ?x WHERE { ?x evt:severty ?s FILTER(?s < 2) }"), "the ontology declares no evt:severty (did you mean evt:severity?); a query with an undeclared name matches nothing");
        assert!(err("SELECT ?x WHERE { ?x a/rdfs:subClassOf* evt:Event }").starts_with("evt:Event has subclasses, and each node stores only its most specific type, so match those: VALUES ?type { evt:Alert "));
        assert_eq!(err("SELECT ?x WHERE { VALUES ?t { evt:Alert inc:Incident } ?x a ?t }"), "");
    }

    #[test]
    fn an_unescaped_slash_in_an_id_names_the_fix() {
        let named = |q: &str| {
            let err = super::parse(q).unwrap_err().to_string();
            err.split_once(": write ").and_then(|(_, h)| h.split_once(" as ")).map(|(id, _)| id.to_owned())
        };
        for (q, id) in [
            ("SELECT ?a WHERE {\n  id:app/payments-api ops:alias ?a }", "id:app/payments-api"),
            ("# was id:app/old-name\nSELECT ?a WHERE { id:app/payments-api ops:alias ?a }", "id:app/payments-api"),
            (r#"SELECT ?a WHERE { id:app/payments-api ops:alias ?a FILTER(?a != "id:app/foo") }"#, "id:app/payments-api"),
            ("SELECT ?a WHERE { ?a ops:name 'id:app/x' ; ops:dependsOn <https://ograph.dev/id/app/x> . id:app/payments-api ops:alias ?a }", "id:app/payments-api"),
            (r#"SELECT ?a WHERE { ?a ops:name "a#b" . id:app/x ops:alias ?a }"#, "id:app/x"),
            (r#"SELECT ?a WHERE { <http://x/y#z> ?p ?o . id:app/x ops:alias ?a }"#, "id:app/x"),
            (r#"SELECT ?a WHERE { ?a ops:name """x " id:app/q """ . id:app/x ops:alias ?a }"#, "id:app/x"),
            (r#"SELECT ?a WHERE { ?a ops:name 'it\'s' . id:app/x ops:alias ?a }"#, "id:app/x"),
            (r#"SELECT ?a WHERE { ?a ops:p ?b FILTER(?b < 3) . id:app/x ops:alias ?a }"#, "id:app/x"),
            (r#"SELECT ?a WHERE { ?a ops:name ?n FILTER(?n<"z>") id:app/x ops:alias ?a }"#, "id:app/x"),
            ("SELECT ?n WHERE { ?a ops:dependsOn id:app/ledger-db. ?a ops:name ?n }", "id:app/ledger-db"),
            ("SELECT ?p WHERE { id:ev/deploy-payments-api-2.3.1-1795386160000 ?p ?o }", "id:ev/deploy-payments-api-2.3.1-1795386160000"),
            ("SELECT * WHERE { GRAPH g:harvest/docs/v1.2%20on%20call.md { ?s ?p ?o } }", "g:harvest/docs/v1.2%20on%20call.md"),
            (r#"SELECT ?a WHERE { ?a ops:name "see id:app/x" ; ops:alias }"#, ""),
            ("SELECT ?a WHERE { # id:app/x\n ?a ops:alias }", ""),
            (r#"SELECT ?a WHERE { ?a ops:name """x id:app/q"#, ""),
            ("SELECT ?a WHERE { ?a ops:dependsOn/ops:name ?n . <https://ograph.dev/id/app/x> ?p ?o ", ""),
        ] {
            assert_eq!(named(q).unwrap_or_default(), id, "{q}");
        }
        let err = super::parse("SELECT ?p WHERE { id:ev/deploy-x-2.3.1 ?p ?o }").unwrap_err().to_string();
        assert!(err.ends_with(r"write id:ev/deploy-x-2.3.1 as id:ev\/deploy-x-2\.3\.1 inside a query, or use the full IRI"), "{err}");
        assert!(super::parse(r"SELECT ?p WHERE { id:ev\/deploy-x-2\.3\.1 ?p ?o }").is_ok());
    }

    #[test]
    fn only_an_update_that_does_something_is_refused_as_one() {
        for q in ["", "  # nothing\n"] {
            assert!(!super::parse(q).unwrap_err().to_string().contains("read-only"), "{q:?}");
        }
        assert!(super::parse("CLEAR ALL").unwrap_err().to_string().contains("read-only"));
    }

    #[test]
    fn the_subclass_hint_applies_only_where_a_type_is_matched() {
        let ont = crate::ontology::Ontology::load_default().unwrap();
        let err = |q: &str| check(q, &ont).err().map(|e| e.to_string()).unwrap_or_default();
        for q in ["SELECT (evt:Event AS ?class) WHERE {}", "SELECT ?x WHERE { ?x evt:on ?a FILTER(?a != evt:Event) }", "SELECT ?x WHERE { VALUES (?a ?c) { (ops:Application evt:Event) } ?x a ?a }"] {
            assert_eq!(err(q), "", "{q}");
        }
        for q in ["SELECT ?x WHERE { ?x a evt:Event }", "SELECT ?x WHERE { ?x rdf:type evt:Event }", "SELECT ?x WHERE { ?x (a|evt:on)+ evt:Event }", "SELECT ?x WHERE { ?x evt:on ?a FILTER EXISTS { ?y ^evt:on/a evt:Event } }"] {
            assert!(err(q).starts_with("evt:Event has subclasses"), "{q}: {}", err(q));
        }
    }
}
