//! Distinct Drain templates per service over a directory of cases, each with a `logs.jsonl`
//! (docs/evidence/log-templates.txt). Prints one TSV row per service: the service, the cases
//! that log it, and the templates summed over those cases; then a TOTAL row. With `--list`,
//! prints every template as `case<TAB>service<TAB>template` instead.
//!
//! Usage: template_census CASES_DIR [--list]

use ograph_core::enrich::drain::Drain;
use std::collections::BTreeMap;

fn field<'a>(v: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(|x| x.as_str()))
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args.first().ok_or_else(|| anyhow::anyhow!("usage: template_census CASES_DIR [--list]"))?;
    let list = args.iter().any(|a| a == "--list");
    let mut cases: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.join("logs.jsonl").is_file()).collect();
    cases.sort();
    let mut per: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for case in &cases {
        let mut drains: BTreeMap<String, Drain> = BTreeMap::new();
        for line in std::fs::read_to_string(case.join("logs.jsonl"))?.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let svc = field(&v, &["service", "container_name", "app"]).unwrap_or("").to_owned();
            let msg = field(&v, &["message", "msg", "log"]).unwrap_or("");
            drains.entry(svc).or_default().add(msg);
        }
        let name = case.file_name().unwrap_or_default().to_string_lossy();
        for (svc, d) in drains {
            if list {
                for t in &d.templates {
                    println!("{name}\t{svc}\t{}", t.text());
                }
            }
            let e = per.entry(svc).or_default();
            e.0 += 1;
            e.1 += d.templates.len();
        }
    }
    if !list {
        println!("service\tcases\ttemplates");
        for (svc, (n, t)) in &per {
            println!("{svc}\t{n}\t{t}");
        }
        println!("TOTAL\t{}\t{}", cases.len(), per.values().map(|x| x.1).sum::<usize>());
    }
    Ok(())
}
