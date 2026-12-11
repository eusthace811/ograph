// The stand-in for ogrep is a shell script, which Windows cannot run as a command.
#![cfg(unix)]

use ograph_core::generation::Generation;
use ograph_core::workspace::Workspace;
use std::path::{Path, PathBuf};

/// A workspace whose catalog (a stand-in for ogrep) lists the one application `pay`.
fn workspace(name: &str, sources: &str, files: &[(&str, &str)]) -> PathBuf {
    let tmp = std::env::temp_dir();
    static OGREP: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    OGREP.get_or_init(|| {
        let ogrep = tmp.join(format!("ograph-generation-test-ogrep-{}.sh", std::process::id()));
        let entity = r#"{"data":{"entity":{"id":"pay","kind":"service","locations":[{"file":"x","line":1}]}}}"#;
        let list = "find . -path '*/.*' -prune -o -type f -print";
        std::fs::write(&ogrep, format!("#!/bin/sh\nif [ \"$1\" = --files ]; then {list}; else echo '{entity}'; fi\n")).unwrap();
        std::fs::set_permissions(&ogrep, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // SAFETY: set once, before any harvest reads it.
        unsafe { std::env::set_var("OGRAPH_OGREP", &ogrep) };
        ogrep
    });
    let root = tmp.join(format!("ograph-generation-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("catalog")).unwrap();
    write(&root, files);
    let dir = Workspace::init(&root).unwrap();
    std::fs::write(dir.join("config.toml"), format!("[[source]]\nkind = \"catalog\"\npath = \"catalog\"\n{sources}")).unwrap();
    root
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, body) in files {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
}

fn values(root: &Path, query: &str) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let snap = ws.store.snapshot().unwrap();
    let mut out: Vec<String> = ograph_core::sparql::solutions(&snap, query)
        .unwrap()
        .into_iter()
        .map(|row| match &row[0] {
            Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
            other => format!("{other:?}"),
        })
        .collect();
    out.sort();
    out
}

fn harvest(root: &Path) {
    Workspace::open(root).unwrap().harvest(None, |_, _| {}).unwrap();
}

fn harvest_generation(root: &Path, json: &str) -> anyhow::Result<Vec<ograph_core::gateway::Outcome>> {
    Workspace::open(root).unwrap().harvest_generation(&Generation::parse(json).unwrap(), |_, _| {})
}

fn status(root: &Path) -> ograph_core::status::Status {
    ograph_core::status::status(&Workspace::open(root).unwrap()).unwrap()
}

const DEPLOYMENTS: &str = "[[source]]\nkind = \"deployments\"\npath = \"records/deployments\"\n";
const INCIDENTS: &str = "[[source]]\nkind = \"incidents\"\npath = \"records/incidents\"\n";
const VERSIONS: &str = "PREFIX evt: <https://ograph.dev/evt#> SELECT ?v WHERE { ?e evt:version ?v }";
const TITLES: &str = "PREFIX inc: <https://ograph.dev/inc#> SELECT ?t WHERE { ?i inc:title ?t }";

fn deploy(version: &str) -> String {
    format!(r#"{{"service": "pay", "version": "{version}", "at": "2026-11-22T10:00:00Z"}}"#)
}

fn incident(id: &str, title: &str, opened: &str) -> String {
    format!(r#"{{"id": "{id}", "title": "{title}", "service": "pay", "opened": "{opened}"}}"#)
}

#[test]
fn a_generation_reruns_only_the_files_it_names_and_records_its_number() {
    let a = "records/deployments/argo/prod-uk/2026/11/a.json";
    let b = "records/deployments/argo/prod-uk/2026/11/b.json";
    let root = workspace("only-named", DEPLOYMENTS, &[(a, &deploy("1.0.0")), (b, &deploy("2.0.0"))]);
    harvest(&root);
    assert_eq!(status(&root).generation, None);
    write(&root, &[(a, &deploy("1.1.0")), (b, &deploy("2.1.0"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 412, "changed": ["{a}"]}}"#)).unwrap();
    assert_eq!(values(&root, VERSIONS), ["1.1.0", "2.0.0"], "b.json is not in the generation, so its graph stays as harvested");
    assert!(out.iter().all(|o| !o.graph.contains("b.json")), "{out:?}");
    let s = status(&root);
    assert_eq!(s.generation, Some(412));
    assert_eq!(s.changed, [b], "status still sees the edit the generation did not name, and only it");
    assert_eq!(serde_json::to_value(&s).unwrap()["generation"], 412);
}

#[test]
fn a_deleted_path_in_a_generation_drops_its_graph() {
    let a = "records/deployments/a.json";
    let root = workspace("deleted", DEPLOYMENTS, &[(a, &deploy("1.0.0")), ("records/deployments/b.json", &deploy("2.0.0"))]);
    harvest(&root);
    std::fs::remove_file(root.join(a)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 2, "deleted": [{{"path": "{a}", "reason": "gone"}}]}}"#)).unwrap();
    assert_eq!(values(&root, VERSIONS), ["2.0.0"]);
}

#[test]
fn an_incident_path_reruns_the_whole_incident_batch_and_no_other_path_does() {
    let old = "records/incidents/pd/prod-uk/2025/01/INC-1.json";
    let new = "records/incidents/pd/prod-uk/2026/12/INC-2.json";
    let d = "records/deployments/a.json";
    let root = workspace("incidents", &format!("{DEPLOYMENTS}{INCIDENTS}"), &[(old, &incident("INC-1", "pay down", "2025-01-02T10:00:00Z")), (d, &deploy("1.0.0"))]);
    harvest(&root);
    // An edit to the old incident the generations below do not name.
    write(&root, &[(old, &incident("INC-1", "pay down (edited)", "2025-01-02T10:00:00Z")), (d, &deploy("1.1.0"))]);
    harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{d}"]}}"#)).unwrap();
    assert_eq!(values(&root, TITLES), ["pay down"], "no incident path in the generation: the incident batch did not run");
    write(&root, &[(new, &incident("INC-2", "pay slow", "2026-12-10T09:00:00Z"))]);
    harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{new}"]}}"#)).unwrap();
    assert_eq!(values(&root, TITLES), ["pay down (edited)", "pay slow"], "the batch reran over every incident file, with no time filter");
}

#[test]
fn an_older_generation_is_refused_and_the_same_one_again_is_harvested() {
    let a = "records/deployments/a.json";
    let root = workspace("order", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    let g = |n: u64| format!(r#"{{"generation": {n}, "changed": ["{a}"]}}"#);
    harvest_generation(&root, &g(412)).unwrap();
    let e = harvest_generation(&root, &g(411)).unwrap_err();
    assert!(format!("{e:#}").contains("older than generation 412"), "{e:#}");
    harvest_generation(&root, &g(412)).unwrap();
    assert_eq!(status(&root).generation, Some(412));
}

#[test]
fn the_serve_harvest_method_takes_a_generation_file() {
    let a = "records/deployments/a.json";
    let root = workspace("rpc", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    write(&root, &[(a, &deploy("1.2.0")), (".ofetch/generations/7.json", &format!(r#"{{"generation": 7, "changed": ["{a}"]}}"#))]);
    let ws = Workspace::open(&root).unwrap();
    let reply = ograph_core::serve::call(&ws, "harvest", &serde_json::json!({"generation": ".ofetch/generations/7.json"})).unwrap();
    assert_eq!(reply["generation"], 7);
    assert!(reply["batches"].as_array().unwrap().iter().any(|b| b["graph"].as_str().unwrap().ends_with("records/deployments/a.json")), "{reply}");
    drop(ws);
    assert_eq!(values(&root, VERSIONS), ["1.2.0"]);
    assert_eq!(status(&root).generation, Some(7));
}

#[test]
fn a_pause_refuses_every_writer_until_resume_and_outlasts_the_workspace_that_asked() {
    let a = "records/deployments/a.json";
    let root = workspace("pause", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    Workspace::open(&root).unwrap().pause("ofetch checkpoint").unwrap();
    let ws = Workspace::open(&root).unwrap();
    let e = ws.harvest(None, |_, _| {}).unwrap_err();
    assert!(format!("{e:#}").contains("paused by ofetch checkpoint"), "{e:#}");
    assert!(ws.harvest_generation(&Generation::parse(&format!(r#"{{"generation": 1, "changed": ["{a}"]}}"#)).unwrap(), |_, _| {}).is_err());
    assert!(status(&root).paused.is_some_and(|p| p.starts_with("paused by ofetch checkpoint at ")));
    ws.store.resume().unwrap();
    ws.harvest(None, |_, _| {}).unwrap();
    assert_eq!(status(&root).paused, None);
}

#[test]
fn a_pause_returns_only_once_the_write_in_flight_has_committed() {
    let root = workspace("pause-waits", DEPLOYMENTS, &[("records/deployments/a.json", &deploy("1.0.0"))]);
    let ws = Workspace::open(&root).unwrap();
    let writing = ws.store.write_lock().unwrap();
    let released = std::sync::Mutex::new(None);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            *released.lock().unwrap() = Some(std::time::Instant::now());
            drop(writing);
        });
        ws.pause("test").unwrap();
        let paused = std::time::Instant::now();
        assert!(released.lock().unwrap().is_some_and(|r| r <= paused), "the pause returned while a writer held the lock");
    });
    ws.store.resume().unwrap();
}

#[test]
fn a_backup_restores_what_the_store_held_and_runs_while_writes_are_paused() {
    let a = "records/deployments/a.json";
    let root = workspace("backup", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    harvest_generation(&root, &format!(r#"{{"generation": 9, "changed": ["{a}"]}}"#)).unwrap();
    let ws = Workspace::open(&root).unwrap();
    ws.pause("checkpoint").unwrap();
    let restore = root.with_extension("restore");
    let _ = std::fs::remove_dir_all(&restore);
    let b = ws.backup(&restore.join(".ograph")).unwrap();
    assert_eq!(b.generation, Some(9));
    assert!(ws.backup(&restore.join(".ograph")).is_err(), "a backup never overwrites");
    ws.store.resume().unwrap();
    assert!(!restore.join(".ograph/store.paused").exists() && !restore.join(".ograph/store.lock").exists());
    assert_eq!(values(&restore, VERSIONS), ["1.0.0"]);
    assert_eq!(status(&restore).generation, Some(9));
}

/// The values `query` selects in the store as known at `t`.
fn values_known_at(root: &Path, t: i64, query: &str) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let (snap, _) = ws.known_at(&ograph_core::term::format_millis(t)).unwrap();
    let mut out: Vec<String> = ograph_core::sparql::solutions(&snap, query).unwrap().into_iter().map(|row| match &row[0] {
        Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
        other => format!("{other:?}"),
    }).collect();
    out.sort();
    out
}

/// A time strictly between what was recorded before the call and what is recorded after it.
fn instant() -> i64 {
    std::thread::sleep(std::time::Duration::from_millis(5));
    let t = ograph_core::workspace::now_ms();
    std::thread::sleep(std::time::Duration::from_millis(5));
    t
}

fn delete(root: &Path, generation: u64, path: &str, reason: &str) {
    std::fs::remove_file(root.join(path)).unwrap();
    harvest_generation(root, &format!(r#"{{"generation": {generation}, "deleted": [{{"path": "{path}", "reason": "{reason}"}}]}}"#)).unwrap();
}

/// The status `why` shows for the graphs that state the version of the deployment event.
fn deployment_status(root: &Path) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let snap = ws.store.snapshot().unwrap();
    let rows = ograph_core::sparql::solutions(&snap, "PREFIX evt: <https://ograph.dev/evt#> SELECT ?e WHERE { ?e evt:version ?v }").unwrap();
    let Some(oxrdf::Term::NamedNode(e)) = &rows[0][0] else { panic!("{rows:?}") };
    let why = serde_json::to_value(ograph_core::query::why(&snap, e.as_str(), None, 4).unwrap()).unwrap();
    let fact = why["facts"].as_array().unwrap().iter().find(|f| f["predicate"].as_str().unwrap().ends_with("sourceRecord")).unwrap().clone();
    fact["graphs"].as_array().unwrap().iter().map(|g| g["status"].as_str().unwrap_or_default().to_owned()).collect()
}

#[test]
fn an_expired_file_keeps_its_episodes_marked_unavailable_and_a_full_harvest_keeps_them() {
    let a = "records/deployments/a.json";
    let root = workspace("expired", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    assert_eq!(deployment_status(&root), ["complete"]);
    delete(&root, 1, a, "expired");
    assert_eq!(values(&root, VERSIONS), ["1.0.0"]);
    assert_eq!(deployment_status(&root), ["expired"]);
    harvest(&root);
    assert_eq!(values(&root, VERSIONS), ["1.0.0"], "a full harvest does not prune an expired file's graph");
    write(&root, &[(a, &deploy("1.0.1"))]);
    harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{a}"]}}"#)).unwrap();
    assert_eq!((values(&root, VERSIONS), deployment_status(&root)), (vec!["1.0.1".to_owned()], vec!["complete".to_owned()]), "a file fetched again is harvested as usual");
}

#[test]
fn a_file_caught_mid_write_keeps_the_hash_and_status_of_its_last_good_read() {
    let (a, b) = ("records/deployments/a.json", "records/deployments/b.json");
    let root = workspace("mid-write", DEPLOYMENTS, &[(a, &deploy("1.0.0")), (b, &deploy("2.0.0"))]);
    harvest(&root);
    let good = cited_hashes(&root, None);
    assert_eq!(good.len(), 1, "{good:?}");
    write(&root, &[(a, r#"{"service": "pay", "vers"#)]);
    harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{a}"]}}"#)).unwrap();
    assert_eq!(cited_hashes(&root, None), good, "the hash of the bytes the kept facts came from");

    delete(&root, 2, b, "expired");
    std::fs::create_dir_all(root.join("records/deployments")).unwrap();
    write(&root, &[(b, r#"{"service": "pay", "vers"#)]);
    harvest_generation(&root, &format!(r#"{{"generation": 3, "changed": ["{b}"]}}"#)).unwrap();
    std::fs::remove_file(root.join(b)).unwrap();
    harvest(&root);
    assert_eq!(values(&root, VERSIONS), ["1.0.0", "2.0.0"], "a failed read keeps an expired file expired, so a full harvest keeps it");
}

#[test]
fn gone_and_corrected_retract_and_the_history_keeps_what_they_retracted() {
    for reason in ["gone", "corrected"] {
        let a = "records/deployments/a.json";
        let root = workspace(&format!("retract-{reason}"), DEPLOYMENTS, &[(a, &deploy("1.0.0")), ("records/deployments/b.json", &deploy("2.0.0"))]);
        harvest(&root);
        let t = instant();
        delete(&root, 1, a, reason);
        assert_eq!(values(&root, VERSIONS), ["2.0.0"], "{reason}");
        assert_eq!(values_known_at(&root, t, VERSIONS), ["1.0.0", "2.0.0"], "{reason}");
    }
}

#[test]
fn under_the_tombstone_policy_a_gone_file_keeps_its_facts() {
    let a = "records/deployments/a.json";
    let root = workspace("tombstone", &format!("{DEPLOYMENTS}[generations]\ngone = \"tombstone\"\n"), &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    delete(&root, 1, a, "gone");
    assert_eq!(values(&root, VERSIONS), ["1.0.0"]);
    assert_eq!(deployment_status(&root), ["tombstoned"]);
}

#[test]
fn a_purge_removes_the_facts_their_history_and_the_model_answers_of_the_purged_files_only() {
    let (one, two) = ("records/incidents/pd/one.json", "records/incidents/pd/two.json");
    let d = "records/deployments/a.json";
    let root = workspace(
        "purge",
        &format!("{DEPLOYMENTS}[[source]]\nkind = \"incidents\"\npath = \"records/incidents\"\nclassify = true\n"),
        &[(one, &incident("INC-1", "pay name not resolved", "2026-12-10T09:00:00Z")), (two, &incident("INC-2", "pay disk full", "2026-12-10T10:00:00Z")), (d, &deploy("1.0.0"))],
    );
    let model = r#"cat >/dev/null; echo '{"fault_class":"UNKNOWN","quote":"","confidence":0.5}'"#;
    let config = std::fs::read_to_string(root.join(".ograph/config.toml")).unwrap();
    std::fs::write(root.join(".ograph/config.toml"), format!("{config}[llm.extract]\ncommand = [\"sh\", \"-c\", {model:?}]\nmodel = \"stand-in\"\n")).unwrap();
    harvest(&root);
    let cache = || std::fs::read_to_string(root.join(".ograph/cache/llm.jsonl")).unwrap().lines().count();
    assert_eq!(cache(), 2);
    // A second version of the deployment, so its graph has history before the purge.
    write(&root, &[(d, &deploy("1.0.1"))]);
    harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{d}"]}}"#)).unwrap();
    let t = instant();
    assert_eq!(values_known_at(&root, t, VERSIONS), ["1.0.1"]);
    std::fs::remove_file(root.join(one)).unwrap();
    std::fs::remove_file(root.join(d)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 2, "deleted": [{{"path": "{one}", "reason": "purged"}}, {{"path": "{d}", "reason": "purged"}}]}}"#)).unwrap();
    assert_eq!(values(&root, TITLES), ["pay disk full"]);
    assert!(values(&root, VERSIONS).is_empty());
    assert_eq!(values_known_at(&root, t, TITLES), ["pay disk full"], "the history no longer holds the purged incident");
    assert!(values_known_at(&root, t, VERSIONS).is_empty(), "nor the purged deployment, in either version");
    let ws = Workspace::open(&root).unwrap();
    assert_eq!(cache(), 1, "the purged title's model answer is gone, the other one stays");
    assert!(!root.join(".ograph/purge.pending").exists());
    let history = ograph_core::sparql::solutions(&ws.known_at(&ograph_core::term::format_millis(t)).unwrap().0, "SELECT ?s WHERE { ?s ?p \"pay name not resolved\" }").unwrap();
    assert!(history.is_empty(), "{history:?}");
}

/// The `harv:sha256` values `why` shows on the graphs of the deployment event's source record,
/// in the store now or as known at `t`.
fn cited_hashes(root: &Path, t: Option<i64>) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let snap = match t {
        Some(t) => ws.known_at(&ograph_core::term::format_millis(t)).unwrap().0,
        None => ws.store.snapshot().unwrap(),
    };
    let rows = ograph_core::sparql::solutions(&snap, "PREFIX evt: <https://ograph.dev/evt#> SELECT ?e WHERE { ?e evt:version ?v }").unwrap();
    let Some(oxrdf::Term::NamedNode(e)) = &rows[0][0] else { panic!("{rows:?}") };
    let why = serde_json::to_value(ograph_core::query::why(&snap, e.as_str(), None, 4).unwrap()).unwrap();
    let fact = why["facts"].as_array().unwrap().iter().find(|f| f["predicate"].as_str().unwrap().ends_with("sourceRecord")).unwrap().clone();
    fact["graphs"][0]["sha256"].as_array().map(|a| a.iter().map(|h| h.as_str().unwrap().to_owned()).collect()).unwrap_or_default()
}

#[test]
fn an_old_citation_resolves_to_the_hash_of_the_bytes_it_was_read_from() {
    let a = "records/deployments/a.json";
    let root = workspace("sha256", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    let h1 = ograph_core::enrich::sha256_file(&root.join(a)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{a}"], "sha256": {{"{a}": "{h1}"}}}}"#)).unwrap();
    assert_eq!(cited_hashes(&root, None), [format!("{a}@sha256:{h1}")]);
    let uses = ograph_core::query::uses(&Workspace::open(&root).unwrap().store.snapshot().unwrap(), &ograph_core::ontology::Ontology::load_default().unwrap(), &Default::default(), a).unwrap();
    assert_eq!(uses.sha256, [format!("{a}@sha256:{h1}")]);
    // The file is pinned at h1, then changes upstream and is synced again.
    let t = instant();
    write(&root, &[(a, &deploy("1.0.1"))]);
    let h2 = ograph_core::enrich::sha256_file(&root.join(a)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{a}"], "sha256": {{"{a}": "{h2}"}}}}"#)).unwrap();
    assert_eq!(cited_hashes(&root, None), [format!("{a}@sha256:{h2}")]);
    assert_eq!(cited_hashes(&root, Some(t)), [format!("{a}@sha256:{h1}")], "the citation as known when it was made names the pinned bytes");
    harvest(&root);
    assert_eq!(cited_hashes(&root, None), [format!("{a}@sha256:{h2}")], "a full harvest keeps the hash of the bytes it read");
}

#[test]
fn a_hash_the_generation_states_that_the_bytes_do_not_have_degrades_the_batch() {
    let a = "records/deployments/a.json";
    let root = workspace("sha256-differs", DEPLOYMENTS, &[(a, &deploy("1.0.0"))]);
    harvest(&root);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{a}"], "sha256": {{"{a}": "00"}}}}"#)).unwrap();
    let notes: Vec<&String> = out.iter().flat_map(|o| &o.degraded).collect();
    assert!(notes.iter().any(|n| n.contains("not the 00 generation 1 states")), "{notes:?}");
    assert_eq!(values(&root, VERSIONS), ["1.0.0"]);
}

#[test]
fn the_incident_graph_keeps_the_hash_of_every_file_it_read() {
    let (one, two) = ("records/incidents/one.json", "records/incidents/two.json");
    let root = workspace("sha256-incidents", INCIDENTS, &[(one, &incident("INC-1", "a", "2026-12-10T09:00:00Z")), (two, &incident("INC-2", "b", "2026-12-10T10:00:00Z"))]);
    harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{one}"]}}"#)).unwrap();
    let hashes = values(&root, "PREFIX harv: <https://ograph.dev/harv#> SELECT ?h WHERE { ?g harv:sha256 ?h }");
    let expect: Vec<String> = [one, two].iter().map(|p| format!("{p}@sha256:{}", ograph_core::enrich::sha256_file(&root.join(p)).unwrap())).collect();
    assert_eq!(hashes, expect);
}

const MIN: i64 = 60_000;
/// 2026-12-10T08:00:00Z.
const T0: i64 = 1_796_889_600_000;

/// A latency series of `pay` every 15 s from T0 for 70 minutes: noise around 100, an anomaly
/// inside one window, one that crosses the boundary at T0 + 40 min and peaks after it, and one
/// that crosses the boundary at T0 + 55 min.
fn latency(t: i64) -> f64 {
    let i = (t - T0) / 15_000;
    let m = (t - T0) as f64 / MIN as f64;
    let noise = 100.0 + ((i * 37 + 11) % 17) as f64 * 0.3;
    match m {
        m if (28.0..30.0).contains(&m) => 300.0,
        m if (37.0..44.0).contains(&m) => 250.0 + (m - 37.0) * 20.0,
        m if (53.0..57.0).contains(&m) => 400.0,
        _ => noise,
    }
}

fn csv(from: i64, to: i64) -> String {
    let rows: Vec<String> = (0..).map(|k| from + k * 15_000).take_while(|t| *t < to).map(|t| format!("{},{}", ograph_core::term::format_millis(t), latency(t))).collect();
    format!("time,pay_latency\n{}\n", rows.join("\n"))
}

/// The windows [T0 + 10 + 15k, T0 + 25 + 15k) minutes, each with 10 minutes of context.
fn window(k: i64) -> (String, String, String) {
    let (from, to) = (T0 + (10 + 15 * k) * MIN, T0 + (25 + 15 * k) * MIN);
    let hhmm = |t: i64| ograph_core::term::format_millis(t)[11..16].replace(':', "");
    let path = format!("signals/metrics/prom/metrics-prom/prod-uk/pay/2026-12-10/{}-{}.csv", hhmm(from), hhmm(to));
    let f = ograph_core::term::format_millis;
    let meta = format!(r#"{{"path":"{path}","context_from":"{}","window_from":"{}","window_to":"{}","complete_through":"{}","revision":1}}"#, f(from - 10 * MIN), f(from), f(to), f(to));
    (path, csv(from - 10 * MIN, to), meta)
}

/// Every metric episode with every field but its record, which names its file.
fn episodes(root: &Path) -> Vec<Vec<String>> {
    let ws = Workspace::open(root).unwrap();
    let q = "PREFIX evt: <https://ograph.dev/evt#> SELECT ?e ?on ?at ?until ?v ?sev ?sig ?metric ?dv WHERE { ?e a evt:MetricAnomaly ; evt:on ?on ; evt:at ?at ; evt:until ?until ; evt:value ?v ; evt:severity ?sev ; evt:signal ?sig ; evt:metric ?metric ; evt:detectorVersion ?dv } ORDER BY ?at";
    ograph_core::sparql::solutions(&ws.store.snapshot().unwrap(), q).unwrap().into_iter().map(|row| row.iter().map(|t| t.as_ref().map(ToString::to_string).unwrap_or_default()).collect()).collect()
}

fn windowed(name: &str, generations: &[&[i64]]) -> (PathBuf, Vec<Vec<ograph_core::gateway::Outcome>>) {
    let files: Vec<(String, String, String)> = (0..4).map(window).collect();
    let root = workspace(name, "[[source]]\nkind = \"metrics\"\npath = \"signals/metrics\"\n", &[]);
    harvest(&root);
    let mut outs = Vec::new();
    for (n, ks) in generations.iter().enumerate() {
        let mine: Vec<&(String, String, String)> = ks.iter().map(|&k| &files[k as usize]).collect();
        write(&root, &mine.iter().map(|(p, body, _)| (p.as_str(), body.as_str())).collect::<Vec<_>>());
        let changed: Vec<String> = mine.iter().map(|(p, ..)| format!("{p:?}")).collect();
        let metas: Vec<&str> = mine.iter().map(|(.., m)| m.as_str()).collect();
        outs.push(harvest_generation(&root, &format!(r#"{{"generation":{},"changed":[{}],"windows":[{}]}}"#, n + 1, changed.join(","), metas.join(","))).unwrap());
    }
    (root, outs)
}

#[test]
fn windows_with_context_give_the_episodes_of_one_continuous_stream_field_for_field() {
    let continuous = workspace("continuous", "[[source]]\nkind = \"metrics\"\npath = \"metrics\"\n", &[("metrics/pay.csv", &csv(T0, T0 + 70 * MIN))]);
    harvest(&continuous);
    let want = episodes(&continuous);
    let at = |row: &Vec<String>, k: usize| ograph_core::workspace::when_ms(row[k].split('"').nth(1).unwrap()).unwrap();
    assert_eq!(want.len(), 3, "{want:#?}");
    assert!(want.iter().any(|e| at(e, 2) < T0 + 40 * MIN && at(e, 3) >= T0 + 40 * MIN), "an episode crosses a window boundary: {want:#?}");
    assert!(want[0][8].contains("robust-z-v1/"), "{:?}", want[0]);

    let (one_by_one, _) = windowed("one-by-one", &[&[0], &[1], &[2], &[3]]);
    assert_eq!(episodes(&one_by_one), want, "one window per generation");
    let (together, _) = windowed("together", &[&[0, 1, 2, 3]]);
    assert_eq!(episodes(&together), want, "every window in one generation");

    // The window that holds the start of the crossing episode arrives last.
    let (late, outs) = windowed("late", &[&[0], &[2, 3], &[1]]);
    let notes: Vec<&String> = outs[1].iter().flat_map(|o| &o.degraded).collect();
    assert!(notes.iter().any(|n| n.contains("gap: no window of signals/metrics/prom/metrics-prom/prod-uk/pay covers 2026-12-10T08:25:00Z to 2026-12-10T08:40:00Z")), "{notes:?}");
    assert_eq!(episodes(&late), want, "the missing window, once it arrives, is computed with the windows after it");
    let last: Vec<&String> = outs[2].iter().flat_map(|o| &o.degraded).collect();
    assert!(last.is_empty(), "no gap is left: {last:?}");
    harvest(&late);
    assert_eq!(episodes(&late), want, "a full harvest emits each window from its record");
}

#[test]
fn a_missing_middle_window_is_a_gap_nothing_is_carried_across() {
    let (root, _) = windowed("gap", &[&[0], &[1], &[3]]);
    let got = episodes(&root);
    let span = |e: &Vec<String>| (e[2][1..21].to_owned(), e[3][1..21].to_owned());
    let spans: Vec<(String, String)> = got.iter().map(span).collect();
    let want = [("2026-12-10T08:28:00Z", "2026-12-10T08:29:45Z"), ("2026-12-10T08:37:00Z", "2026-12-10T08:39:45Z"), ("2026-12-10T08:55:00Z", "2026-12-10T08:56:45Z")];
    // The episode under way when W2 is missing ends where W1 does, and W4 starts afresh: the
    // anomaly that began at 08:53 inside the gap is seen from W4's first point.
    assert_eq!(spans, want.map(|(a, b)| (a.to_owned(), b.to_owned())), "{got:#?}");
    let ws = Workspace::open(&root).unwrap();
    let reasons = ograph_core::sparql::solutions(&ws.store.snapshot().unwrap(), "PREFIX harv: <https://ograph.dev/harv#> SELECT ?r WHERE { ?g harv:reason ?r }").unwrap();
    assert!(reasons.iter().any(|r| r[0].as_ref().unwrap().to_string().contains("gap: no window")), "{reasons:?}");
}

#[test]
fn a_log_window_keeps_only_the_events_that_start_inside_it() {
    let f = ograph_core::term::format_millis;
    let mut lines = Vec::new();
    for s in (0..25 * 60).step_by(5) {
        lines.push(format!(r#"{{"ts":"{}","service":"pay","level":"info","message":"served request {s}"}}"#, f(T0 + s * 1000)));
    }
    for (minute, what) in [(6, "card vault timeout"), (17, "ledger write refused")] {
        for k in 0..30 {
            lines.push(format!(r#"{{"ts":"{}","service":"pay","level":"error","message":"{what} after {k} ms"}}"#, f(T0 + minute * MIN + k * 1000)));
        }
    }
    lines.sort();
    let body = lines.join("\n") + "\n";
    let path = "signals/logs/loki/logs-loki/prod-uk/pay/2026-12-10/0810-0825.jsonl";
    let at = |root: &Path| -> Vec<String> {
        let ws = Workspace::open(root).unwrap();
        let q = "PREFIX evt: <https://ograph.dev/evt#> SELECT ?at WHERE { ?e a evt:LogError ; evt:at ?at } ORDER BY ?at";
        ograph_core::sparql::solutions(&ws.store.snapshot().unwrap(), q).unwrap().into_iter().map(|r| r[0].as_ref().unwrap().to_string()[1..21].to_owned()).collect()
    };
    let config = "[[source]]\nkind = \"logs\"\npath = \"signals/logs\"\n";
    let whole = workspace("log-whole", config, &[(path, &body)]);
    harvest(&whole);
    let all = at(&whole);
    assert!(all.iter().any(|t| t.as_str() < "2026-12-10T08:10:00Z") && all.iter().any(|t| t.as_str() >= "2026-12-10T08:10:00Z"), "{all:?}");

    let root = workspace("log-window", config, &[]);
    harvest(&root);
    write(&root, &[(path, &body)]);
    let meta = format!(r#"{{"path":"{path}","context_from":"{}","window_from":"{}","window_to":"{}","complete_through":"{}","revision":1}}"#, f(T0), f(T0 + 10 * MIN), f(T0 + 25 * MIN), f(T0 + 25 * MIN));
    harvest_generation(&root, &format!(r#"{{"generation":1,"changed":["{path}"],"windows":[{meta}]}}"#)).unwrap();
    let inside: Vec<String> = all.iter().filter(|t| t.as_str() >= "2026-12-10T08:10:00Z").cloned().collect();
    assert_eq!(at(&root), inside);
    harvest(&root);
    assert_eq!(at(&root), inside, "a full harvest keeps the window's interval");
}

#[test]
fn purging_the_last_incident_empties_the_store_of_it_though_the_directory_is_left_empty() {
    let one = "records/incidents/pd/one.json";
    let root = workspace("purge-last", INCIDENTS, &[(one, &incident("INC-1", "pay name not resolved", "2026-12-10T09:00:00Z"))]);
    harvest(&root);
    assert_eq!(values(&root, TITLES), ["pay name not resolved"]);
    std::fs::remove_file(root.join(one)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 1, "deleted": [{{"path": "{one}", "reason": "purged"}}]}}"#)).unwrap();
    assert!(values(&root, TITLES).is_empty(), "the generation explains the empty directory");
    // Without a generation, an emptied directory is still treated as an unmounted share.
    let other = workspace("empty-share", INCIDENTS, &[(one, &incident("INC-1", "pay name not resolved", "2026-12-10T09:00:00Z"))]);
    harvest(&other);
    std::fs::remove_file(other.join(one)).unwrap();
    harvest(&other);
    assert_eq!(values(&other, TITLES), ["pay name not resolved"]);
}

/// Each chain as "incident <- root alert name".
fn chains(root: &Path) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let snap = ws.store.snapshot().unwrap();
    let q = "PREFIX corr: <https://ograph.dev/corr#> PREFIX inc: <https://ograph.dev/inc#> PREFIX evt: <https://ograph.dev/evt#> \
             SELECT ?id ?v WHERE { ?c a corr:Chain ; corr:leadsTo ?i ; corr:rootCause ?r . ?i inc:id ?id . ?r evt:summary ?v }";
    let lit = |t: &Option<oxrdf::Term>| match t {
        Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
        other => format!("{other:?}"),
    };
    let mut out: Vec<String> = ograph_core::sparql::solutions(&snap, q).unwrap().iter().map(|r| format!("{} <- {}", lit(&r[0]), lit(&r[1]))).collect();
    out.sort();
    out
}

/// Every fact in the chain graphs, with its graph.
fn chain_facts(root: &Path) -> Vec<String> {
    let ws = Workspace::open(root).unwrap();
    let snap = ws.store.snapshot().unwrap();
    let q = r#"SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } FILTER(CONTAINS(STR(?g), "correlation")) }"#;
    let mut out: Vec<String> = ograph_core::sparql::solutions(&snap, q).unwrap().iter().map(|r| format!("{r:?}")).collect();
    out.sort();
    out
}

/// A full correlation of every incident leaves the chain graphs as the generation left them.
fn assert_full_pass_changes_nothing(root: &Path) {
    let before = chain_facts(root);
    Workspace::open(root).unwrap().harvest(Some("correlation"), |_, _| {}).unwrap();
    assert_eq!(chain_facts(root), before, "a full correlation changed chains the generation left");
}

/// The incidents a harvest re-correlated, by their chain graphs.
fn correlated(out: &[ograph_core::gateway::Outcome]) -> Vec<String> {
    let mut v: Vec<String> = out.iter().filter(|o| o.graph.contains("/correlation/")).map(|o| o.graph.rsplit('/').next().unwrap().to_owned()).collect();
    v.sort();
    v
}

const ALERTS: &str = "[[source]]\nkind = \"alerts\"\npath = \"records/alerts\"\n";

fn alert_at(name: &str, at: &str) -> String {
    format!(r#"[{{"labels": {{"alertname": "{name}", "service": "pay", "severity": "critical"}}, "startsAt": "{at}"}}]"#)
}

#[test]
fn an_event_generation_recorrelates_only_the_incidents_near_its_events_and_a_full_pass_then_changes_nothing() {
    let near = "records/alerts/near.json";
    let far = "records/alerts/far.json";
    let files = [
        ("records/incidents/INC-1.json", incident("INC-1", "pay down", "2026-11-22T10:20:00Z")),
        ("records/incidents/INC-2.json", incident("INC-2", "pay slow", "2025-01-02T10:00:00Z")),
        (near, alert_at("v1", "2026-11-22T10:00:00Z")),
        (far, alert_at("far", "2025-01-02T09:50:00Z")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (*p, b.as_str())).collect();
    let root = workspace("banded", &format!("{ALERTS}{INCIDENTS}"), &files);
    harvest(&root);
    assert_eq!(chains(&root), ["INC-1 <- v1", "INC-2 <- far"]);

    // A new alert near INC-1: only INC-1 is re-correlated.
    write(&root, &[(near, &alert_at("v2", "2026-11-22T10:05:00Z"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{near}"]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-1"]);
    assert_eq!(chains(&root), ["INC-1 <- v2", "INC-2 <- far"]);
    assert_full_pass_changes_nothing(&root);

    // The alert moves away from INC-1: its old time still puts INC-1 in the band, so the chain goes.
    write(&root, &[(near, &alert_at("v3", "2026-06-01T00:00:00Z"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{near}"]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-1"]);
    assert_eq!(chains(&root), ["INC-2 <- far"]);
    assert_full_pass_changes_nothing(&root);

    // A deleted alert file reaches the incident its events were near.
    std::fs::remove_file(root.join(far)).unwrap();
    let out = harvest_generation(&root, &format!(r#"{{"generation": 3, "deleted": [{{"path": "{far}", "reason": "gone"}}]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-2"]);
    assert!(chains(&root).is_empty());
    assert_full_pass_changes_nothing(&root);

    // New correlation settings: the next generation re-correlates every incident.
    let config = root.join(".ograph/config.toml");
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + "\n[correlation]\nwindow_s = 3600\n").unwrap();
    write(&root, &[(near, &alert_at("v4", "2026-11-22T10:10:00Z"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 4, "changed": ["{near}"]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-1", "inc-2"]);
    assert_eq!(chains(&root), ["INC-1 <- v4"]);
    assert_full_pass_changes_nothing(&root);
}

#[test]
fn an_incident_generation_recorrelates_the_incidents_it_changed_and_a_full_pass_then_changes_nothing() {
    let (one, two) = ("records/incidents/INC-1.json", "records/incidents/INC-2.json");
    let files = [
        (one, incident("INC-1", "pay down", "2026-11-22T10:20:00Z")),
        (two, incident("INC-2", "pay slow", "2025-01-02T10:00:00Z")),
        ("records/alerts/near.json", alert_at("v1", "2026-11-22T10:00:00Z")),
        ("records/alerts/far.json", alert_at("far", "2025-01-02T09:50:00Z")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (*p, b.as_str())).collect();
    let root = workspace("banded-incident", &format!("{ALERTS}{INCIDENTS}"), &files);
    harvest(&root);

    write(&root, &[(one, &incident("INC-1", "pay down (edited)", "2026-11-22T10:20:00Z"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 1, "changed": ["{one}"]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-1"]);
    assert_full_pass_changes_nothing(&root);

    // INC-2 now opens near the v1 alert: its chain moves with it. INC-1 opened before it, so no
    // event at INC-2's times can reach INC-1.
    write(&root, &[(two, &incident("INC-2", "pay slow", "2026-11-22T10:30:00Z"))]);
    let out = harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{two}"]}}"#)).unwrap();
    assert_eq!(correlated(&out), ["inc-2"]);
    assert_eq!(chains(&root), ["INC-1 <- v1", "INC-2 <- v1"]);
    assert_full_pass_changes_nothing(&root);

    // A removed incident takes its chains with it.
    std::fs::remove_file(root.join(two)).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 3, "deleted": [{{"path": "{two}", "reason": "gone"}}]}}"#)).unwrap();
    assert_eq!(chains(&root), ["INC-1 <- v1"]);
    assert_full_pass_changes_nothing(&root);
}

#[test]
fn an_incident_file_whose_size_and_time_did_not_move_is_taken_from_the_cache_unless_the_generation_names_it() {
    let (one, two) = ("records/incidents/one.json", "records/incidents/two.json");
    let root = workspace("incident-cache", INCIDENTS, &[(one, &incident("INC-1", "aaaa", "2026-12-10T09:00:00Z")), (two, &incident("INC-2", "bbbb", "2026-12-10T10:00:00Z"))]);
    harvest(&root);
    assert_eq!(values(&root, TITLES), ["aaaa", "bbbb"]);
    // New bytes in two.json, of the same size and with its old modification time.
    let path = root.join(two);
    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, incident("INC-2", "cccc", "2026-12-10T10:00:00Z")).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    harvest_generation(&root, &format!(r#"{{"generation": 2, "changed": ["{one}"]}}"#)).unwrap();
    assert_eq!(values(&root, TITLES), ["aaaa", "bbbb"], "two.json's size and time did not move, so its records came from the cache");
    harvest_generation(&root, &format!(r#"{{"generation": 3, "changed": ["{two}"]}}"#)).unwrap();
    assert_eq!(values(&root, TITLES), ["aaaa", "cccc"], "a file the generation names is read");
}
