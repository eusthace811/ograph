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
