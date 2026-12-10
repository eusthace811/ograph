//! The window contract for the signal files ofetch publishes in windows (a generation's
//! `windows`). A window file holds rows from `context_from` and is authoritative for
//! `[window_from, window_to)`.
//!
//! For metrics, rows before `window_from` are detector baseline only. The detector state of each
//! series at the end of a window is kept, and the next window of the series goes on from it, so
//! an episode under way at a boundary is carried, and written to the graph of the window it
//! started in. The episodes are those one continuous file of the same rows gives. A missing
//! window before one is an explicit gap: nothing is carried across it, and the window says so.
//! A window that arrives late, or in a new revision, is computed again with the windows after
//! it, up to the first whose start state is unchanged.
//!
//! For logs, a window's bursts are those that start inside it; rows before it count only toward
//! the trailing rates. Log detection keeps no state between windows.

use super::Detect;
use super::signals::{self, Detector, Episode};
use crate::generation::Window;
use crate::model::Batch;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One series (one column of the window file) at a window boundary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub detector: Detector,
    /// Fixed by the series' first window, so every window judges by the same baseline.
    pub window_ms: i64,
    pub counter: bool,
    /// The window whose graph holds the episode under way, if one is.
    pub open_in: Option<String>,
}

/// A window file as the store keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub path: String,
    pub context_from: i64,
    pub window_from: i64,
    pub window_to: i64,
    pub revision: u64,
    pub detector_version: String,
    /// The interval between the window before this one and this one that no window covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_before: Option<(i64, i64)>,
    /// Per metric column, the detector state the window started from and ended with.
    #[serde(default)]
    pub start: BTreeMap<String, Column>,
    #[serde(default)]
    pub end: BTreeMap<String, Column>,
    /// Per metric column, the episodes that started in this window; the last may be under way.
    #[serde(default)]
    pub episodes: BTreeMap<String, Vec<Episode>>,
}

impl Record {
    fn new(path: &str, w: &Window, version: String) -> Self {
        Self { path: path.to_owned(), context_from: w.context_from, window_from: w.window_from, window_to: w.window_to, revision: w.revision, detector_version: version, gap_before: None, start: BTreeMap::new(), end: BTreeMap::new(), episodes: BTreeMap::new() }
    }

    fn window(&self) -> Window {
        Window { path: self.path.clone(), context_from: self.context_from, window_from: self.window_from, window_to: self.window_to, complete_through: self.window_to, revision: self.revision }
    }
}

/// The series directory of a window file: its path without the day directory and the file name
/// (`signals/<kind>/<source>/<dataset>/<env>/<service>`). Each column is one series within it.
/// An incident-triggered pull (`.../<service>/incidents/<incident-id>/<file>`) is a series of its
/// own, so it neither continues the scheduled windows nor another incident's pull.
pub fn series(path: &str) -> &str {
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    match dir.rsplit_once('/') {
        Some((above, _)) if above.ends_with("/incidents") || above == "incidents" => dir,
        Some((above, _)) => above,
        None => dir,
    }
}

/// Runs the metric windows `todo` in series and time order, from and into `records` (which must
/// hold every record of their series), then, after each, the windows that follow it whose start
/// state the run changed. Returns the batches of every window whose episodes changed, and the
/// paths whose records changed.
pub fn harvest_metrics(root: &Path, d: &Detect, todo: &[&Window], records: &mut BTreeMap<String, Record>) -> (Vec<Batch>, BTreeSet<String>) {
    let mut todo: Vec<&Window> = todo.to_vec();
    todo.sort_by(|a, b| (series(&a.path), a.window_from).cmp(&(series(&b.path), b.window_from)));
    let pending: BTreeSet<&str> = todo.iter().map(|w| w.path.as_str()).collect();
    let mut touched = BTreeSet::new();
    let mut failed: Vec<Batch> = Vec::new();
    for w in todo {
        match compute(root, d, w, records) {
            Ok(t) => touched.extend(t),
            Err(e) => {
                failed.push(failure(&w.path, format!("{}: {e:#}", w.path)));
                continue;
            }
        }
        let mut at = w.path.clone();
        loop {
            let (end, to) = (records[&at].end.clone(), records[&at].window_to);
            let Some(next) = records.values().find(|r| series(&r.path) == series(&at) && r.window_from == to).cloned() else { break };
            if pending.contains(next.path.as_str()) || (next.start == end && next.gap_before.is_none()) {
                break;
            }
            match compute(root, d, &next.window(), records) {
                Ok(t) => touched.extend(t),
                Err(e) => {
                    failed.push(failure(&next.path, format!("{}: cannot compute it again after the window before it changed ({e:#}); its episodes are as last harvested", next.path)));
                    break;
                }
            }
            at = next.path;
        }
    }
    let mut out: Vec<Batch> = touched.iter().filter_map(|p| records.get(p)).map(|r| batch(root, r)).collect();
    out.extend(failed.into_iter().filter(|f| !touched.contains(&f.key)));
    (out, touched)
}

fn failure(path: &str, why: String) -> Batch {
    let mut b = Batch::new("metrics", path, "failed");
    b.degraded.push(why);
    b
}

/// Runs one metric window from the end state of the window before it, stores its record, and
/// updates the episode it carried in the record of the window that episode started in. Returns
/// the paths whose episodes changed.
fn compute(root: &Path, d: &Detect, w: &Window, records: &mut BTreeMap<String, Record>) -> anyhow::Result<BTreeSet<String>> {
    let s = series(&w.path);
    let prev = records.values().filter(|r| r.path != w.path && series(&r.path) == s && r.window_to <= w.window_from).max_by_key(|r| r.window_to);
    let (start, gap) = match prev {
        Some(p) if p.window_to == w.window_from => (p.end.clone(), None),
        // Nothing is carried across a gap but what the series' first window fixed.
        Some(p) => (p.end.iter().map(|(k, c)| (k.clone(), Column { detector: Detector::default(), window_ms: c.window_ms, counter: c.counter, open_in: None })).collect(), Some((p.window_to, w.window_from))),
        None => (BTreeMap::new(), None),
    };
    let old = records.get(&w.path).cloned();
    let text = super::read_text(&root.join(&w.path))?;
    let mut csv = signals::read_csv(&text)?;
    let mut rec = Record::new(&w.path, w, signals::detector_version(d));
    rec.gap_before = gap;
    let mut touched = BTreeSet::from([w.path.clone()]);
    let mut carried: Vec<(String, String, i64, Option<Episode>)> = Vec::new();
    for (c, points) in csv.cols.iter_mut().enumerate() {
        let name = csv.header[c].trim();
        let Some((_, metric)) = name.split_once('_').filter(|_| c != csv.tcol) else { continue };
        points.retain(|x| x.0 >= w.context_from && x.0 < w.window_to);
        let mut col = match start.get(name) {
            Some(col) => col.clone(),
            None if points.len() < 40 => continue,
            None => Column { detector: Detector::default(), window_ms: signals::baseline_window_ms(points, d), counter: signals::is_counter(name, points, d), open_in: None },
        };
        if col.counter {
            *points = signals::deltas(points);
        }
        let under_way = col.open_in.clone().zip(col.detector.cur.clone());
        let ended = col.detector.run(points, d, signals::two_sided(metric, d), col.window_ms, w.window_from);
        let open = col.detector.open(d).cloned();
        let mut here: Vec<Episode> = ended.iter().filter(|e| e.start_ms >= w.window_from).cloned().collect();
        here.extend(open.clone().filter(|o| o.start_ms >= w.window_from));
        col.open_in = match &col.detector.cur {
            Some(e) if e.start_ms >= w.window_from => Some(w.path.clone()),
            Some(_) => under_way.clone().map(|(from, _)| from),
            None => None,
        };
        // The window ends as it did before, so the windows after it are unchanged, and the
        // episode under way at its end is already stored as they finished it.
        let settled = col.detector.cur.as_ref().filter(|_| old.as_ref().and_then(|o| o.end.get(name)) == Some(&col));
        if let Some(cur) = settled.filter(|_| col.open_in.as_deref() == Some(w.path.as_str())) {
            here.retain(|e| e.start_ms != cur.start_ms);
            here.extend(old.as_ref().and_then(|o| o.episodes.get(name)).into_iter().flatten().filter(|e| e.start_ms == cur.start_ms).cloned());
            here.sort_by_key(|e| e.start_ms);
        }
        if !here.is_empty() {
            rec.episodes.insert(name.to_owned(), here);
        }
        if let Some((from, e)) = under_way.as_ref().filter(|_| settled.is_none() || col.open_in.as_deref() == Some(w.path.as_str())) {
            let now = ended.iter().find(|x| x.start_ms == e.start_ms).cloned().or_else(|| open.clone().filter(|o| o.start_ms == e.start_ms));
            carried.push((from.clone(), name.to_owned(), e.start_ms, now));
        }
        rec.end.insert(name.to_owned(), col);
    }
    rec.start = start;
    for (from, name, start_ms, now) in carried {
        let Some(r) = records.get_mut(&from) else { continue };
        let list = r.episodes.entry(name.clone()).or_default();
        list.retain(|e| e.start_ms != start_ms);
        list.extend(now);
        list.sort_by_key(|e| e.start_ms);
        if list.is_empty() {
            r.episodes.remove(&name);
        }
        touched.insert(from);
    }
    records.insert(w.path.clone(), rec);
    Ok(touched)
}

/// The batch of a metric window: the episodes that started in it, and a note of the gap before it.
pub fn batch(root: &Path, r: &Record) -> Batch {
    let mut b = Batch::new("metrics", &r.path, signals::METRIC_EXTRACTOR);
    for (name, eps) in &r.episodes {
        for e in eps {
            signals::metric_event(&mut b, &r.path, name, e, &r.detector_version);
        }
    }
    if let Some((from, to)) = r.gap_before {
        b.left_out.push(format!("{}: gap: no window of {} covers {} to {}; no episode is carried across it", r.path, series(&r.path), crate::term::format_millis(from), crate::term::format_millis(to)));
    }
    b.hashes.extend(super::sha256_file(&root.join(&r.path)).ok().map(|h| (r.path.clone(), h)));
    b
}

/// The record of a log window: its interval only, since log detection keeps no state.
pub fn log_record(w: &Window) -> Record {
    Record::new(&w.path, w, String::new())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_series_is_the_directory_above_the_day() {
        assert_eq!(super::series("signals/metrics/prom/m/prod-uk/pay/2026-12-10/0900-0915.csv"), "signals/metrics/prom/m/prod-uk/pay");
        assert_eq!(super::series("w/0900.csv"), "w");
        assert_eq!(super::series("signals/metrics/prom/prod-uk/pay/incidents/INC-7/0850-0915.csv"), "signals/metrics/prom/prod-uk/pay/incidents/INC-7");
    }
}
