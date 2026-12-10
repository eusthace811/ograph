//! What ofetch observed of each service: the coverage rows of the generations harvested, per
//! service and signal kind. Without them a healthy service cannot be told from one nobody
//! observed, so `chains` says when the evidence behind its candidates is insufficient.

use crate::generation::{Completeness, Coverage, Finality, Generation};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The signal kinds whose coverage decides whether an investigation has enough evidence.
pub const SIGNALS: [&str; 3] = ["logs", "metrics", "traces"];

/// One coverage row as the store keeps it: the generation's row, the kind of signal or record
/// its dataset holds, and the generation that stated it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub kind: String,
    pub generation: u64,
}

impl Row {
    pub fn key(&self) -> String {
        format!("{}\0{}\0{}", self.coverage.env, self.coverage.service, self.coverage.dataset)
    }
}

/// The rows of a generation, each with its kind: the `<kind>` of a path
/// `signals/<kind>/<source>/<dataset>/...` the generation names, else the first part of a dataset
/// named after its kind (`metrics-prom`), else the dataset itself.
pub fn rows(g: &Generation) -> Vec<Row> {
    let paths: Vec<&str> = g.touched().chain(g.windows.iter().map(|w| w.path.as_str())).collect();
    g.coverage
        .iter()
        .map(|c| {
            let from_path = paths.iter().find_map(|p| {
                let parts: Vec<&str> = p.split('/').collect();
                (parts.first() == Some(&"signals") && parts.get(3) == Some(&c.dataset.as_str())).then(|| parts[1].to_owned())
            });
            let named = c.dataset.split(['-', '_']).next().filter(|h| SIGNALS.contains(h)).map(str::to_owned);
            Row { coverage: c.clone(), kind: from_path.or(named).unwrap_or_else(|| c.dataset.clone()), generation: g.generation }
        })
        .collect()
}

/// The stored rows.
pub fn stored(snap: &crate::store::Snapshot) -> anyhow::Result<Vec<Row>> {
    snap.coverage()?.iter().map(|r| Ok(serde_json::from_str(r)?)).collect()
}

/// One kind of evidence about a service, over every dataset that holds it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct KindCoverage {
    /// The least complete of its datasets: `partial` over `unknown` over `complete`. A signal kind
    /// other services have and this one lacks is `unknown`.
    pub completeness: Completeness,
    /// `provisional` when any of its datasets is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finality: Option<Finality>,
    /// The records its datasets hold, where they state it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quarantined: Option<u64>,
    /// The oldest upstream watermark of its datasets: how fresh the evidence is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_watermark: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub datasets: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceCoverage {
    pub service: String,
    pub env: String,
    #[serde(flatten)]
    pub kinds: BTreeMap<String, KindCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub investigation_status: Option<&'static str>,
}

fn worse(a: Completeness, b: Completeness) -> Completeness {
    let rank = |c| match c {
        Completeness::Complete => 0,
        Completeness::Unknown => 1,
        Completeness::Partial => 2,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        _ => Some(a.unwrap_or(0) + b.unwrap_or(0)),
    }
}

/// Each service's coverage per kind, by service name.
pub fn by_service(rows: &[Row]) -> Vec<ServiceCoverage> {
    let mut out: BTreeMap<(String, String), BTreeMap<String, KindCoverage>> = BTreeMap::new();
    for r in rows {
        let c = &r.coverage;
        let kinds = out.entry((c.service.clone(), c.env.clone())).or_default();
        let k = kinds.entry(r.kind.clone()).or_insert(KindCoverage { completeness: Completeness::Complete, finality: None, records: None, quarantined: None, upstream_watermark: None, datasets: vec![] });
        k.completeness = worse(k.completeness, c.completeness);
        k.finality = Some(if k.finality == Some(Finality::Provisional) { Finality::Provisional } else { c.finality });
        k.records = add(k.records, c.records);
        k.quarantined = add(k.quarantined, c.quarantined);
        k.upstream_watermark = match (k.upstream_watermark.take(), &c.upstream_watermark) {
            (Some(a), Some(b)) => Some(match (crate::term::instant_millis(&a), crate::term::instant_millis(b)) {
                (Some(x), Some(y)) if y < x => b.clone(),
                _ => a,
            }),
            (a, b) => a.or_else(|| b.clone()),
        };
        k.datasets.push(c.dataset.clone());
    }
    out.into_iter().map(|((service, env), kinds)| ServiceCoverage { service, env, kinds, investigation_status: None }).collect()
}

/// Whether the evidence behind an investigation is enough, with the coverage of each service it
/// rests on.
#[derive(Debug, Clone, Serialize)]
pub struct Evidence {
    pub investigation_status: &'static str,
    pub coverage: Vec<ServiceCoverage>,
}

pub const INSUFFICIENT: &str = "insufficient_evidence";
pub const SUFFICIENT: &str = "sufficient";

/// The evidence behind an investigation of `services` (the incident's application, then the
/// candidates). `None` when the store holds no coverage, as in a workspace ofetch does not feed.
/// It is insufficient when any of them has a signal kind (one any service has coverage for)
/// that is `partial` or `unknown`, or that it has no coverage for.
pub fn evidence(rows: &[Row], services: &[&str]) -> Option<Evidence> {
    if rows.is_empty() {
        return None;
    }
    let observed: Vec<&str> = SIGNALS.into_iter().filter(|k| rows.iter().any(|r| r.kind == *k)).collect();
    let all = by_service(rows);
    let mut coverage: Vec<ServiceCoverage> = Vec::new();
    for s in services {
        if coverage.iter().any(|c| c.service.eq_ignore_ascii_case(s)) {
            continue;
        }
        let mut c = all.iter().find(|c| c.service.eq_ignore_ascii_case(s)).cloned().unwrap_or_else(|| ServiceCoverage { service: (*s).to_owned(), env: String::new(), kinds: BTreeMap::new(), investigation_status: None });
        for k in &observed {
            c.kinds.entry((*k).to_owned()).or_insert(KindCoverage { completeness: Completeness::Unknown, finality: None, records: None, quarantined: None, upstream_watermark: None, datasets: vec![] });
        }
        let short = observed.iter().any(|k| c.kinds[*k].completeness != Completeness::Complete);
        c.investigation_status = Some(if short { INSUFFICIENT } else { SUFFICIENT });
        coverage.push(c);
    }
    let status = if coverage.iter().any(|c| c.investigation_status == Some(INSUFFICIENT)) { INSUFFICIENT } else { SUFFICIENT };
    Some(Evidence { investigation_status: status, coverage })
}

/// [`evidence`] for a `chains` answer: its incident's application, then its ranked applications.
pub fn of_chains(snap: &crate::store::Snapshot, a: &crate::correlate::Analysis) -> anyhow::Result<Option<Evidence>> {
    let rows = stored(snap)?;
    let services: Vec<&str> = std::iter::once(a.app.as_str()).chain(a.apps.iter().map(|r| r.app.as_str())).collect();
    Ok(evidence(&rows, &services))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(dataset: &str, service: &str, completeness: &str, records: Option<u64>) -> String {
        let records = records.map(|n| format!(r#","records":{n}"#)).unwrap_or_default();
        format!(r#"{{"dataset":"{dataset}","service":"{service}","env":"prod-uk","completeness":"{completeness}","finality":"final","upstream_watermark":"2026-12-10T09:15:00Z"{records}}}"#)
    }

    #[test]
    fn a_kind_comes_from_a_signal_path_or_a_dataset_named_after_it() {
        let g = Generation::parse(&format!(
            r#"{{"generation":1,"changed":["signals/logs/splunk/app-logs/prod-uk/pay/2026-12-10/0900-0915.jsonl"],"coverage":[{},{},{}]}}"#,
            row("app-logs", "pay", "complete", Some(3)),
            row("metrics-prom", "pay", "partial", None),
            row("deployments", "pay", "complete", None)
        ))
        .unwrap();
        let kinds: Vec<String> = rows(&g).into_iter().map(|r| r.kind).collect();
        assert_eq!(kinds, ["logs", "metrics", "deployments"]);
    }

    #[test]
    fn evidence_is_insufficient_when_a_signal_kind_is_partial_unknown_or_missing() {
        let g = |rows: &[String]| Generation::parse(&format!(r#"{{"generation":1,"coverage":[{}]}}"#, rows.join(","))).unwrap();
        let complete = rows(&g(&[row("metrics-prom", "pay", "complete", Some(5)), row("logs-splunk", "pay", "complete", Some(0)), row("logs-splunk", "ledger", "complete", None)]));
        assert_eq!(evidence(&complete, &["pay"]).unwrap().investigation_status, SUFFICIENT);
        let e = evidence(&complete, &["pay", "ledger"]).unwrap();
        assert_eq!(e.investigation_status, INSUFFICIENT, "ledger has no metrics coverage");
        assert_eq!(e.coverage[1].kinds["metrics"].completeness, Completeness::Unknown);
        let partial = rows(&g(&[row("metrics-prom", "pay", "complete", Some(5)), row("metrics-other", "pay", "partial", Some(2))]));
        let e = evidence(&partial, &["pay"]).unwrap();
        assert_eq!((e.investigation_status, e.coverage[0].kinds["metrics"].records), (INSUFFICIENT, Some(7)));
        assert!(evidence(&[], &["pay"]).is_none());
        let json = serde_json::to_value(&evidence(&complete, &["pay"]).unwrap().coverage[0]).unwrap();
        assert_eq!(json["metrics"]["completeness"], "complete");
        assert_eq!(json["logs"]["records"], 0);
        assert_eq!(json["investigation_status"], "sufficient");
    }
}
