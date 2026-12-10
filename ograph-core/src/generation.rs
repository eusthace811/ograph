//! An ofetch generation: the files one publication changed and deleted, with the window and
//! coverage rows ofetch recorded for them. `ograph harvest --generation FILE` reruns only the
//! batches these paths feed. Paths are relative to the workspace root.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct Generation {
    pub generation: u64,
    #[serde(default)]
    pub sync_ids: Vec<String>,
    #[serde(default)]
    pub changed: Vec<String>,
    #[serde(default)]
    pub deleted: Vec<Deletion>,
    #[serde(default)]
    pub windows: Vec<Window>,
    #[serde(default)]
    pub coverage: Vec<Coverage>,
    /// The sha256 of each changed file's bytes, in hex, where ofetch states it.
    #[serde(default)]
    pub sha256: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Deletion {
    pub path: String,
    pub reason: Reason,
}

/// Why a file left the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    /// Retention removed the raw data; what was derived from it stays.
    Expired,
    /// The object no longer exists upstream.
    Gone,
    /// A newer version replaced the object.
    Corrected,
    /// A legal or security purge: the facts and their history go.
    Purged,
}

/// The interval a signal file is authoritative for, and the rows before it it holds only as
/// detector baseline. Times are Unix ms.
#[derive(Debug, Clone, Deserialize)]
pub struct Window {
    pub path: String,
    #[serde(deserialize_with = "instant")]
    pub context_from: i64,
    #[serde(deserialize_with = "instant")]
    pub window_from: i64,
    #[serde(deserialize_with = "instant")]
    pub window_to: i64,
    #[serde(deserialize_with = "instant")]
    pub complete_through: i64,
    pub revision: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Coverage {
    pub dataset: String,
    /// Empty for record datasets (incidents, deployments), which ofetch does not split by service.
    #[serde(default)]
    pub service: String,
    pub env: String,
    pub completeness: Completeness,
    pub finality: Finality,
    /// The interval the row speaks for, `[from, to]`. A row without one speaks for all time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_watermark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Completeness {
    Complete,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Finality {
    Provisional,
    Final,
}

fn instant<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let s = String::deserialize(d)?;
    crate::term::instant_millis(&s).ok_or_else(|| serde::de::Error::custom(format!("{s:?} is not an xsd:dateTime with a zone")))
}

impl Generation {
    /// A generation file, or the generation itself as JSON text.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let g: Self = serde_json::from_str(text)?;
        let paths = g.changed.iter().chain(g.deleted.iter().map(|d| &d.path)).chain(g.windows.iter().map(|w| &w.path)).chain(g.sha256.keys());
        for p in paths {
            anyhow::ensure!(relative(p), "generation {}: {p:?} is not a path relative to the workspace root", g.generation);
        }
        for w in &g.windows {
            anyhow::ensure!(w.context_from <= w.window_from && w.window_from < w.window_to, "generation {}: window {} does not satisfy context_from <= window_from < window_to", g.generation, w.path);
        }
        Ok(g)
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| e.context(path.display().to_string()))
    }

    /// Every path the generation changed, deleted or gave a window.
    pub fn touched(&self) -> impl Iterator<Item = &str> {
        self.changed.iter().map(String::as_str).chain(self.deleted.iter().map(|d| d.path.as_str())).chain(self.windows.iter().map(|w| w.path.as_str()))
    }
}

/// `/`-separated, not absolute, and with no `.` or `..` part, so it names one file below the root.
fn relative(p: &str) -> bool {
    !p.is_empty() && !p.starts_with('/') && !p.contains('\\') && p.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// Whether `path` is `dir` or lies below it; both are relative to the workspace root.
pub fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generation_reads_the_shape_ofetch_writes() {
        let records = Generation::parse(r#"{"generation":1,"sync_ids":["s-1"],"changed":["records/incidents/pd/prod/2026/12/INC-1.json"],"deleted":[],"windows":[],"coverage":[{"dataset":"incidents","env":"prod","fetch_status":"success","completeness":"complete","finality":"final","records":1}]}"#).unwrap();
        assert_eq!(records.coverage[0].service, "");
        let g = Generation::parse(r#"{"generation":412,"sync_ids":["s-000981"],"changed":["records/deployments/argo/prod-uk/2026/12/d-123.json"],"deleted":[{"path":"signals/logs/splunk/prod-uk/payments-api/2026-11-26/0900-0915.jsonl","reason":"expired"}],"windows":[{"path":"signals/metrics/prom/prod-uk/payments-api/2026-12-10/0900-0915.csv","context_from":"2026-12-10T08:50:00Z","window_from":"2026-12-10T09:00:00Z","window_to":"2026-12-10T09:15:00Z","complete_through":"2026-12-10T09:15:00Z","revision":1}],"coverage":[{"dataset":"metrics-prom","service":"payments-api","env":"prod-uk","completeness":"complete","finality":"final","upstream_watermark":"2026-12-10T09:15:00Z"}]}"#).unwrap();
        assert_eq!(g.generation, 412);
        assert_eq!(g.deleted[0].reason, Reason::Expired);
        assert_eq!(g.windows[0].window_to - g.windows[0].window_from, 15 * 60_000);
        assert_eq!(g.coverage[0].completeness, Completeness::Complete);
        assert_eq!(g.touched().count(), 3);
    }

    #[test]
    fn a_path_outside_the_root_or_an_unknown_reason_is_refused() {
        for bad in [r#"{"generation":1,"changed":["/etc/passwd"]}"#, r#"{"generation":1,"changed":["records/../../x"]}"#, r#"{"generation":1,"deleted":[{"path":"a","reason":"lost"}]}"#] {
            assert!(Generation::parse(bad).is_err(), "{bad}");
        }
        assert!(under("records/a/b.json", "records") && !under("records2/b.json", "records") && under("x", ""));
    }
}
