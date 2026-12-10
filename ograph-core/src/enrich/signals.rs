//! Signal sources: logs, metrics and traces. Raw lines, points and spans stay in their files;
//! the graph gets only the episodes a detector finds (one event per episode) with a pointer
//! back to the first record. That is what bounds the graph's size.
//!
//! Detectors are online: each point is judged against a trailing baseline, never against a
//! label or a known incident time.

use super::drain::Drain;
use super::{Ctx, Detect, Event, app, code_location, dt, event, json_fields, json_record_texts, ogrep, parse_time_str, raw_f64, raw_str, raw_time};
use crate::model::{Batch, EntityRef, EvidenceRef, Extraction, known, lit, slug};
use crate::vocab::{evt, ops};
use oxrdf::{Literal, NamedNode};
use rustc_hash::FxHashMap;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

fn severity(score: f64) -> &'static str {
    if score >= 0.8 {
        "SEV1"
    } else if score >= 0.5 {
        "SEV2"
    } else if score >= 0.25 {
        "SEV3"
    } else {
        "SEV4"
    }
}

/// Normalized strength of an anomaly in [0, 1]: log-scaled so z=5 is 0 and z=200 is 1.
pub fn strength(z: f64) -> f64 {
    (((z.abs().max(1.0)).ln() - 5f64.ln()).max(0.0) / (200f64.ln() - 5f64.ln())).min(1.0)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Episode {
    pub start_ms: i64,
    pub end_ms: i64,
    pub peak: f64,
    pub first_row: usize,
    pub len: usize,
}

const MIN_BASELINE_POINTS: i64 = 12;

fn median(v: &mut [f64]) -> f64 {
    let n = v.len();
    let (below, mid, _) = v.select_nth_unstable_by(n / 2, f64::total_cmp);
    let mid = *mid;
    if n % 2 == 1 { mid } else { (below.iter().copied().max_by(f64::total_cmp).unwrap() + mid) / 2.0 }
}

/// The trailing window a point's baseline is drawn from: `metric_baseline_s`, widened for a
/// coarsely sampled series until it holds enough points.
pub fn baseline_window_ms(series: &[(i64, f64, usize)], d: &Detect) -> i64 {
    let mut steps: Vec<f64> = series.windows(2).take(256).map(|w| (w[1].0 - w[0].0) as f64).filter(|s| *s > 0.0).collect();
    let step = if steps.is_empty() { 0 } else { median(&mut steps) as i64 };
    (d.metric_baseline_s * 1000).max(MIN_BASELINE_POINTS * step + BASELINE_GAP_MS)
}

/// Points this close before a point stay out of its baseline.
const BASELINE_GAP_MS: i64 = 10_000;

/// The robust z-score detector of one series between points: the baseline it judges by, when
/// that was drawn, and the episode under way. Everything else it needs is the points of the
/// trailing baseline window, so it can stop at the end of one file and go on in the next.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Detector {
    base: Option<(f64, f64)>,
    last_base_at: Option<i64>,
    pub cur: Option<Episode>,
    misses: usize,
}

impl Detector {
    /// Judges the points of `series` at or after `from_ms`; earlier points serve only as
    /// baseline. Returns the episodes that ended. One-sided (increases) unless `two_sided`.
    pub fn run(&mut self, series: &[(i64, f64, usize)], d: &Detect, two_sided: bool, window_ms: i64, from_ms: i64) -> Vec<Episode> {
        let mut out = Vec::new();
        let mut lo = 0;
        for (i, &(t, v, row)) in series.iter().enumerate() {
            if !v.is_finite() || t < from_ms {
                continue;
            }
            if self.cur.is_none() && self.last_base_at.is_none_or(|b| t - b >= 10_000) {
                while lo < i && series[lo].0 < t - window_ms {
                    lo += 1;
                }
                let mut hist: Vec<f64> = series[lo..i].iter().filter(|x| x.0 < t - BASELINE_GAP_MS && x.1.is_finite()).map(|x| x.1).collect();
                if hist.len() >= MIN_BASELINE_POINTS as usize && t - series[lo].0 >= d.metric_min_history_s * 1000 {
                    let m = median(&mut hist);
                    let mut dev: Vec<f64> = hist.iter().map(|x| (x - m).abs()).collect();
                    let mad = median(&mut dev);
                    let (lo_v, hi_v) = hist.iter().fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
                    // Sparse series (mostly zero with spikes) have a MAD of 0; the baseline's own
                    // range keeps one routine spike from scoring like an outage.
                    self.base = Some((m, (1.4826 * mad).max(0.01 * m.abs()).max((hi_v - lo_v) / 6.0).max(1e-6)));
                    self.last_base_at = Some(t);
                }
            }
            let Some((m, scale)) = self.base else { continue };
            let z = (v - m) / scale;
            let z = if two_sided { z.abs() } else { z };
            if z >= d.metric_z {
                self.misses = 0;
                match &mut self.cur {
                    Some(e) => {
                        e.len += 1;
                        e.end_ms = t;
                        if z > e.peak {
                            e.peak = z;
                        }
                    }
                    None => self.cur = Some(Episode { start_ms: t, end_ms: t, peak: z, first_row: row, len: 1 }),
                }
            } else if let Some(e) = &self.cur {
                self.misses += 1;
                if self.misses > 2 {
                    if e.len >= d.metric_min_run {
                        out.push(self.cur.take().unwrap());
                    } else {
                        self.cur = None;
                    }
                    self.last_base_at = None;
                }
            }
        }
        out
    }

    /// The episode under way, if it has run long enough to count.
    pub fn open(&self, d: &Detect) -> Option<&Episode> {
        self.cur.as_ref().filter(|e| e.len >= d.metric_min_run)
    }
}

/// Robust z-score episodes over one series of `(ms, value, row)`, the last one possibly still
/// under way at its end.
fn episodes(series: &[(i64, f64, usize)], d: &Detect, two_sided: bool) -> Vec<Episode> {
    let mut det = Detector::default();
    let mut out = det.run(series, d, two_sided, baseline_window_ms(series, d), i64::MIN);
    out.extend(det.open(d).cloned());
    out
}

/// A metrics CSV: its header, which column is the time, each column's points as `(ms, value,
/// row)`, and how many rows it read and how many had no time ograph can read.
pub struct Csv<'a> {
    pub header: Vec<&'a str>,
    pub tcol: usize,
    pub cols: Vec<Vec<(i64, f64, usize)>>,
    pub rows: usize,
    pub skipped: usize,
}

pub fn read_csv(text: &str) -> anyhow::Result<Csv<'_>> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().ok_or_else(|| anyhow::anyhow!("empty CSV"))?.split(',').collect();
    let tcol = header.iter().position(|h| matches!(h.trim(), "time" | "timestamp" | "ts")).ok_or_else(|| anyhow::anyhow!("no time column"))?;
    let mut cols: Vec<Vec<(i64, f64, usize)>> = vec![Vec::new(); header.len()];
    let (mut rows, mut skipped) = (0, 0);
    for (row, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        rows += 1;
        let cells: Vec<&str> = line.split(',').collect();
        let Some(t) = cells.get(tcol).and_then(|c| parse_time_str(c.trim())) else {
            skipped += 1;
            continue;
        };
        for (c, cell) in cells.iter().enumerate() {
            if c != tcol
                && let Some(col) = cols.get_mut(c)
                && let Ok(v) = cell.trim().parse::<f64>()
            {
                col.push((t, v, row + 2));
            }
        }
    }
    for col in &mut cols {
        col.sort_by_key(|x| x.0);
    }
    Ok(Csv { header, tcol, cols, rows, skipped })
}

/// The extractor of metric episodes.
pub const METRIC_EXTRACTOR: &str = "robust-z-v1";

/// What a metric episode was detected with: the detector and a hash of the settings that move
/// its episodes, so a change to either is visible on every episode it changes.
pub fn detector_version(d: &Detect) -> String {
    let settings = format!("{}|{}|{}|{}|{:?}", d.metric_z, d.metric_baseline_s, d.metric_min_run, d.metric_min_history_s, d.two_sided);
    format!("{METRIC_EXTRACTOR}/{}", &crate::llm::hash(&settings)[..8])
}

/// Faults raise resource use, latency and errors; a drop there is a symptom of less traffic.
/// Only throughput-like series count in both directions.
pub fn two_sided(metric: &str, d: &Detect) -> bool {
    d.two_sided.iter().any(|k| metric.contains(k.as_str()))
}

/// One metric episode of column `name` as an event, with its record in the file `key`.
pub fn metric_event(b: &mut Batch, key: &str, name: &str, e: &Episode, version: &str) {
    let Some((svc, metric)) = name.split_once('_') else { return };
    let m = Extraction::Rule { extractor: "robust-z".into() };
    let ev = b.record(format!("{key}:{}", e.first_row));
    let s = known("ev", &format!("metric/{}/{}/{}", slug(svc), slug(metric), e.start_ms));
    let st = strength(e.peak);
    let details = [(evt::UNTIL, dt(e.end_ms)), (evt::METRIC, lit(metric)), (evt::DETECTOR_VERSION, lit(version))];
    event(b, &s, Event { class: evt::METRIC_ANOMALY, on: svc, at: e.start_ms, signal: "METRIC_ANOMALY", severity: severity(st), value: Some(e.peak) }, details, &ev, &m);
}

/// CSV with a `time` column and one `<service>_<metric>` column per series.
pub fn metrics(path: &Path, key: &str, d: &Detect) -> anyhow::Result<Batch> {
    let mut b = Batch::new("metrics", key, METRIC_EXTRACTOR);
    let text = super::read_text(path)?;
    let mut csv = read_csv(&text)?;
    b.skipped(csv.skipped, csv.rows, "rows", &format!("no time ograph can read in column {}", csv.header[csv.tcol].trim()));
    let version = detector_version(d);
    for (c, series) in csv.cols.iter_mut().enumerate() {
        if c == csv.tcol || series.len() < 40 {
            continue;
        }
        let name = csv.header[c].trim();
        if is_counter(name, series, d) {
            *series = deltas(series);
        }
        let Some((_, metric)) = name.split_once('_') else { continue };
        for e in episodes(series, d, two_sided(metric, d)) {
            metric_event(&mut b, key, name, &e, &version);
        }
    }
    Ok(b)
}

/// A cumulative counter: its name ends in `_total`, `_count`, `_sum` or `_bucket`, and over its first
/// baseline window at least 95% of the steps that change the value raise it, and it takes more
/// than 5 values. Steps that do not change the value are left out, because a gauge sampled
/// faster than it is scraped repeats most points. The name is required because a gauge can
/// also rise at nearly every step, and as deltas a lasting jump in it is one point, not an
/// episode.
pub fn is_counter(name: &str, series: &[(i64, f64, usize)], d: &Detect) -> bool {
    let name = name.to_ascii_lowercase();
    if !["_total", "_count", "_sum", "_bucket"].iter().any(|s| name.ends_with(s)) {
        return false;
    }
    let Some(&(t0, ..)) = series.first() else { return false };
    let base: Vec<f64> = series.iter().take_while(|x| x.0 - t0 < d.metric_baseline_s * 1000).map(|x| x.1).filter(|v| v.is_finite()).collect();
    let changed: Vec<f64> = base.windows(2).map(|w| w[1] - w[0]).filter(|s| *s != 0.0).collect();
    let mut distinct = base.clone();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    changed.len() >= MIN_BASELINE_POINTS as usize && changed.iter().filter(|s| **s > 0.0).count() as f64 >= 0.95 * changed.len() as f64 && distinct.len() > 5
}

/// A counter's increase at each point after the first; a fall is a reset, so the increase is
/// the value itself.
pub fn deltas(series: &[(i64, f64, usize)]) -> Vec<(i64, f64, usize)> {
    let finite: Vec<&(i64, f64, usize)> = series.iter().filter(|x| x.1.is_finite()).collect();
    finite.windows(2).map(|w| (w[1].0, if w[1].1 >= w[0].1 { w[1].1 - w[0].1 } else { w[1].1 }, w[1].2)).collect()
}

fn error_like() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)\b(error|exception|fail(ed|ure|s)?|timeout|timed out|refused|unavailable|deadline|panic|critical|fatal|unreachable|reset)\b").unwrap())
}

/// JSON lines `{"ts", "service", "message", "level"?}` or plain text with leading timestamps
/// (the service is then the file stem). With a `code` source, each burst also gets the line of
/// code that writes its template. With `window`, a window file's authoritative interval, only
/// the events that start inside it are kept; earlier lines count only toward the trailing rates.
pub fn logs(path: &Path, key: &str, ctx: &Ctx<'_>, window: Option<(i64, i64)>) -> anyhow::Result<(Batch, Vec<Burst>)> {
    let d = ctx.detect;
    let locate = !ctx.code.is_empty();
    let mut b = Batch::new("logs", key, "drain-burst-v1");
    let text = super::read_text(path)?;
    let otlp = super::otlp::logs(&text)?;
    if let Some(f) = &otlp {
        b.skipped(f.bad_requests, f.requests, "OTLP export requests", "not valid OTLP/JSON");
        b.skipped(f.skipped, f.read, "OTLP log records", "no service.name or host.name resource attribute, or no timeUnixNano or observedTimeUnixNano");
    }
    let text = otlp.as_ref().map_or(text.as_str(), |f| f.lines.as_str());
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    // Per service: one Drain, per line its (time ms, template index, error-like), and when
    // bursts are located in code, the first raw message of each template.
    type Lines = Vec<(i64, usize, bool)>;
    let mut per: BTreeMap<String, (Drain, Lines, Vec<String>)> = BTreeMap::new();
    let (mut read, mut timed) = (0, 0);
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        read += 1;
        // Borrowed where the line allows: a message is copied only to be kept.
        let (svc, t, msg, level): (Cow<str>, i64, Cow<str>, Option<Cow<str>>) = if line.trim_start().starts_with('{') {
            let Ok(f) = json_fields(line, ["ts", "timestamp", "time", "service", "container_name", "app", "message", "msg", "log", "level", "severity"]) else { continue };
            let Some(t) = f[0..3].iter().flatten().find_map(|v| raw_time(v)) else { continue };
            (first_str(&f[3..6]).unwrap_or(Cow::Borrowed(&stem)), t, first_str(&f[6..9]).unwrap_or_default(), first_str(&f[9..11]))
        } else {
            let (Some(t), rest) = super::drain::leading_timestamp(line) else { continue };
            (Cow::Borrowed(&stem), t * 1000, Cow::Borrowed(rest), None)
        };
        timed += 1;
        let errorish = level.is_some_and(|l| ["error", "err", "fatal", "critical", "warn", "warning"].iter().any(|k| l.eq_ignore_ascii_case(k))) || error_like().is_match(&msg);
        let entry = per.entry(svc.into_owned()).or_insert_with(|| (Drain::default(), Vec::new(), Vec::new()));
        let Some(idx) = entry.0.add(&msg) else { continue };
        entry.1.push((t, idx, errorish));
        if locate {
            if entry.2.len() <= idx {
                entry.2.resize(idx + 1, String::new());
            }
            if entry.2[idx].is_empty() {
                entry.2[idx] = msg.into_owned();
            }
        }
    }
    // Lines without a time of their own, such as stack frames, are expected; a file with none
    // at all is in a format ograph does not read.
    if timed == 0 {
        b.skipped(read, read, "lines", "none starts with a time ograph can read, or is JSON with ts, timestamp or time");
    }
    let (m, new_m) = (Extraction::Rule { extractor: "drain-burst".into() }, Extraction::Rule { extractor: "drain-new-message".into() });
    let (log_burst, new_message) = (("log", "LOG_ERROR", &m), ("log-new", "LOG_NEW", &new_m));
    let mut fired = Vec::new();
    for (svc, (drain, lines, examples)) in per {
        let Some(t0) = lines.iter().map(|l| l.0).min() else { continue };
        let mut buckets: BTreeMap<usize, BTreeMap<i64, (usize, i64)>> = BTreeMap::new();
        // When each template was first written, at any level.
        let mut first_seen: BTreeMap<usize, i64> = BTreeMap::new();
        for &(t, idx, errorish) in &lines {
            first_seen.entry(idx).and_modify(|s| *s = (*s).min(t)).or_insert(t);
            if errorish {
                let e = buckets.entry(idx).or_default().entry(t.div_euclid(60_000)).or_insert((0, t));
                e.0 += 1;
                e.1 = e.1.min(t);
            }
        }
        for (idx, minutes) in buckets {
            let (text, first_line) = drain.templates.get(idx).map(|t| (t.text(), t.first_line.as_str())).unwrap_or_default();
            let example = examples.get(idx).filter(|x| !x.trim().is_empty());
            // One LOG_ERROR event of a kind at `first`, and a burst to locate in the code.
            let mut emit = |(prefix, signal, m): (&str, &'static str, &Extraction), severity: &'static str, value: Option<f64>, count: usize, first: i64| {
                if window.is_some_and(|(from, to)| !(from..to).contains(&first)) {
                    return;
                }
                let ev = b.record(format!("{key}@{first}"));
                let s = known("ev", &format!("{prefix}/{}/{}/{first}", slug(&svc), &hex::encode(crate::gateway::sha2_hash(first_line))[..12]));
                let e = Event { class: evt::LOG_ERROR, on: &svc, at: first, signal, severity, value };
                event(&mut b, &s, e, [(evt::TEMPLATE, lit(text.chars().take(300).collect::<String>())), (evt::COUNT, lit(Literal::from(count as i64)))], &ev, m);
                if let Some(example) = example {
                    fired.push(Burst { event: s, evidence: ev, template: text.clone(), example: example.clone() });
                }
            };
            let mut fired_until = i64::MIN;
            let mut bursts: Vec<i64> = Vec::new();
            for (&minute, &(count, first)) in &minutes {
                let prior: f64 = (1..=5).map(|k| minutes.get(&(minute - k)).map_or(0, |x| x.0) as f64).sum::<f64>() / 5.0;
                let warm = first - t0 >= 120_000;
                let burst = count >= d.log_min_count && (count as f64) >= d.log_burst_factor * prior.max(1.0 / d.log_burst_factor);
                if !(warm && burst) || minute <= fired_until {
                    continue;
                }
                fired_until = minute + 5;
                bursts.push(minute);
                let ratio = count as f64 / prior.max(0.2);
                emit(log_burst, severity(strength(ratio * 5.0)), Some(ratio * 5.0), count, first);
            }
            // A message the service never wrote before: one or two error lines are too few
            // for a burst, and they are often the first sign of a change. A burst in the same
            // five minutes already says it.
            let Some((&minute, &(_, first))) = minutes.iter().next() else { continue };
            let new = d.log_new_after_s > 0 && first_seen.get(&idx).is_some_and(|seen| seen.div_euclid(60_000) == minute && seen - t0 >= d.log_new_after_s * 1000);
            if !new || bursts.iter().any(|b| (minute..=minute + 5).contains(b)) {
                continue;
            }
            let count: usize = minutes.range(minute..=minute + 5).map(|(_, x)| x.0).sum();
            emit(new_message, "SEV4", None, count, first);
        }
    }
    Ok((b, fired))
}

/// A log burst that a `code` source can locate.
pub struct Burst {
    event: EntityRef,
    evidence: EvidenceRef,
    template: String,
    example: String,
}

/// Adds `evt:codeLocation` to each burst whose message ogrep finds in a code repository.
/// `fired` holds the bursts of each log file with the index of its batch. Each file is one
/// ogrep call per repository, and the files run side by side: one call for all of them would
/// be cheaper still, but ogrep merges similar messages into one template and answers only for
/// its first line, which lost one location in ten on real code (docs/EVIDENCE.md).
pub fn locate_bursts(batches: &mut [Batch], ctx: &Ctx<'_>, fired: &[(usize, Vec<Burst>)]) {
    let fired: Vec<&(usize, Vec<Burst>)> = fired.iter().filter(|(_, bursts)| !bursts.is_empty()).collect();
    let m = Extraction::Rule { extractor: "ogrep-template-to-code".into() };
    for ((n, bursts), (found, notes)) in fired.iter().zip(ogrep::each(&fired, |(_, bursts)| locate(ctx, bursts))) {
        batches[*n].degraded.extend(notes);
        for (f, at) in bursts.iter().zip(found) {
            if let Some(at) = at {
                batches[*n].add(f.event.clone(), evt::CODE_LOCATION, lit(at), &f.evidence, &m);
            }
        }
    }
}

/// The code location of each burst of one log file, and what went wrong on the way: one
/// example message per template goes to a temporary file, and `ogrep --template-to-code` names
/// the statement that writes each line. The first repository that locates a line wins.
fn locate(ctx: &Ctx<'_>, bursts: &[Burst]) -> (Vec<Option<String>>, Vec<String>) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    // ogrep reports only the first line of a group of lines with one template, so each
    // template is written once and every burst of it shares the answer.
    let mut templates: Vec<&str> = Vec::new();
    let mut lines = String::new();
    for f in bursts {
        if !templates.contains(&f.template.as_str()) {
            templates.push(&f.template);
            lines.extend(f.example.chars().map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }));
            lines.push('\n');
        }
    }
    let file = std::env::temp_dir().join(format!("ograph-log-examples-{}-{}.txt", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    if let Err(e) = std::fs::write(&file, lines) {
        return (vec![None; bursts.len()], vec![format!("cannot write {}: {e}", file.display())]);
    }
    let mut found: Vec<Option<String>> = vec![None; templates.len()];
    let mut notes = Vec::new();
    for repo in ctx.code {
        if found.iter().all(Option::is_some) {
            break;
        }
        match ogrep::template_to_code(repo, &file) {
            Ok(hits) => {
                for (line, at) in hits {
                    if let Some(slot) = line.checked_sub(1).and_then(|n| found.get_mut(n)).filter(|slot| slot.is_none()) {
                        *slot = Some(code_location(ctx.root, repo, &at));
                    }
                }
            }
            Err(e) => {
                let stop = e.stops_all();
                notes.push(e.to_string());
                if stop {
                    break;
                }
            }
        }
    }
    let _ = std::fs::remove_file(&file);
    let at = |f: &Burst| found[templates.iter().position(|t| *t == f.template).expect("every template is listed")].clone();
    (bursts.iter().map(at).collect(), notes)
}

/// The first of `fields` that is a string.
fn first_str<'a>(fields: &[Option<&'a RawValue>]) -> Option<Cow<'a, str>> {
    fields.iter().flatten().find_map(|v| raw_str(v))
}

/// One service's spans in one minute. An episode's evidence is the first span that shows it, so
/// its record leads to a trace that failed or was slow, not to whatever ran first.
struct Minute {
    spans: usize,
    errors: usize,
    p95: f64,
    failed_row: usize,
    slow_row: usize,
}

struct Span {
    service: u32,
    start: i64,
    dur_us: f64,
    error: bool,
    row: usize,
}

/// JSON lines of spans: `trace_id`/`traceID`, `span_id`/`spanID`, `parent_span_id`/`parentSpanID`,
/// `service`/`serviceName`, `start_ms`/`startTimeMillis`, `duration_us`/`duration`, `status`/`statusCode`.
/// A parent is looked up in the span's own trace; spans without a trace id form one trace.
pub fn traces(path: &Path, key: &str, d: &Detect) -> anyhow::Result<Batch> {
    let mut b = Batch::new("traces", key, "span-stats-v1");
    let text = super::read_text(path)?;
    let otlp = super::otlp::spans(&text)?;
    if let Some(f) = &otlp {
        b.skipped(f.bad_requests, f.requests, "OTLP export requests", "not valid OTLP/JSON");
        b.skipped(f.skipped, f.read, "spans", "no service.name or host.name resource attribute, or no startTimeUnixNano");
    }
    let records = json_record_texts(otlp.as_ref().map_or(text.as_str(), |f| f.lines.as_str()))?;
    let mut services: Vec<Cow<str>> = Vec::new();
    let mut service_ids: FxHashMap<Cow<str>, u32> = FxHashMap::default();
    let mut spans = Vec::with_capacity(records.len());
    let mut by_id: FxHashMap<(Option<Cow<str>>, Cow<str>), usize> = FxHashMap::with_capacity_and_hasher(records.len(), Default::default());
    let mut parents = Vec::with_capacity(records.len());
    let keys = ["service", "serviceName", "start_ms", "startTimeMillis", "duration_us", "duration", "status", "statusCode", "span_id", "spanID", "parent_span_id", "parentSpanID", "trace_id", "traceID"];
    let read = records.len();
    let mut skipped = 0;
    for (i, record) in records.into_iter().enumerate() {
        let f = json_fields(record, keys)?;
        let (Some(svc), Some(start)) = (first_str(&f[0..2]), f[2..4].iter().flatten().find_map(|v| raw_time(v))) else {
            skipped += 1;
            continue;
        };
        let dur = f[4..6].iter().flatten().find_map(|v| raw_f64(v).or_else(|| raw_str(v)?.parse().ok())).unwrap_or(0.0);
        let error = f[6].or(f[7]).is_some_and(span_failed);
        let trace = first_str(&f[12..14]);
        if let Some(id) = first_str(&f[8..10]) {
            by_id.insert((trace.clone(), id), spans.len());
        }
        parents.push(first_str(&f[10..12]).map(|p| (trace, p)));
        let service = *service_ids.entry(svc).or_insert_with_key(|s| {
            services.push(s.clone());
            services.len() as u32 - 1
        });
        spans.push(Span { service, start, dur_us: dur, error, row: i + 1 });
    }
    b.skipped(skipped, read, "spans", "no service (service or serviceName) or no start time ograph can read (start_ms or startTimeMillis)");
    let rule = Extraction::Rule { extractor: "span-stats".into() };
    let mut edges: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (i, p) in parents.iter().enumerate() {
        if let Some(&j) = p.as_ref().and_then(|p| by_id.get(p))
            && spans[j].service != spans[i].service {
                edges.entry((&services[spans[j].service as usize], &services[spans[i].service as usize])).or_insert(spans[i].row);
            }
    }
    let inferred = Extraction::Rule { extractor: "span-parent:inferred".into() };
    for ((from, to), row) in edges {
        let ev = b.record(format!("{key}#{row}"));
        b.facts.push(crate::model::ProposedFact {
            subject: EntityRef::Provisional { class: ops::APPLICATION, name: from.to_owned() },
            predicate: NamedNode::new_unchecked(ops::DEPENDS_ON),
            object: app(to),
            evidence: vec![ev],
            method: inferred.clone(),
        });
    }
    let mut per: BTreeMap<&str, BTreeMap<i64, Vec<usize>>> = BTreeMap::new();
    for (i, s) in spans.iter().enumerate() {
        per.entry(&services[s.service as usize]).or_default().entry(s.start.div_euclid(60_000)).or_default().push(i);
    }
    for (svc, minutes) in per {
        let stats: BTreeMap<i64, Minute> = minutes
            .iter()
            .map(|(&m, idx)| {
                let mut durs: Vec<f64> = idx.iter().map(|&i| spans[i].dur_us).collect();
                durs.sort_by(f64::total_cmp);
                let p95 = durs[((durs.len() - 1) as f64 * 0.95) as usize];
                let first_row = |keep: &dyn Fn(&Span) -> bool| idx.iter().map(|&i| &spans[i]).filter(|s| keep(s)).map(|s| s.row).min();
                let failed_row = first_row(&|s| s.error).unwrap_or(0);
                let slow_row = first_row(&|s| s.dur_us >= p95).unwrap_or(0);
                (m, Minute { spans: idx.len(), errors: idx.iter().filter(|&&i| spans[i].error).count(), p95, failed_row, slow_row })
            })
            .collect();
        let mut fired = [i64::MIN, i64::MIN];
        for (&m, now) in &stats {
            let prior: Vec<&Minute> = (1..=5).filter_map(|k| stats.get(&(m - k))).collect();
            if prior.len() < 3 {
                continue;
            }
            let base_err = prior.iter().map(|x| x.errors as f64 / x.spans.max(1) as f64).sum::<f64>() / prior.len() as f64;
            let mut base_p95: Vec<f64> = prior.iter().map(|x| x.p95).collect();
            let base_p95 = median(&mut base_p95).max(1.0);
            let rate = now.errors as f64 / now.spans.max(1) as f64;
            let t = minutes[&m].iter().map(|&i| spans[i].start).min().unwrap_or(m * 60_000);
            let mut emit = |b: &mut Batch, kind: &str, class: &str, signal: &str, score: f64, k: usize, row: usize| {
                if m <= fired[k] {
                    return;
                }
                fired[k] = m + 5;
                let ev = b.record(format!("{key}#{row}"));
                let s = known("ev", &format!("trace/{}/{kind}/{t}", slug(svc)));
                event(b, &s, Event { class, on: svc, at: t, signal, severity: severity(strength(score)), value: Some(score) }, [], &ev, &rule);
            };
            if now.errors >= 3 && rate >= d.trace_error_rate.max(3.0 * base_err) {
                emit(&mut b, "failed", evt::TRACE_FAILED, "TRACE_FAILED", 5.0 * rate / base_err.max(0.01), 0, now.failed_row);
            }
            if now.spans >= 5 && now.p95 >= d.trace_slow_factor * base_p95 {
                emit(&mut b, "slow", evt::TRACE_SLOW, "TRACE_SLOW", 5.0 * now.p95 / base_p95, 1, now.slow_row);
            }
        }
    }
    if d.call_gap {
        call_gaps(&mut b, key, d, &spans, &parents, &by_id, &services);
    }
    Ok(b)
}

type SpanKey<'a> = (Option<Cow<'a, str>>, Cow<'a, str>);

/// `[detect] call_gap`: per callee, the time its callers spend around its spans, the parent
/// span's duration minus the callee's, as a series of 10 s medians through the metric detector.
/// A lossy link shows there before either side's own duration moves (coroot's call gap).
fn call_gaps(b: &mut Batch, key: &str, d: &Detect, spans: &[Span], parents: &[Option<SpanKey<'_>>], by_id: &FxHashMap<SpanKey<'_>, usize>, services: &[Cow<str>]) {
    let mut per: BTreeMap<u32, BTreeMap<i64, (Vec<f64>, usize)>> = BTreeMap::new();
    for (i, p) in parents.iter().enumerate() {
        let Some(&j) = p.as_ref().and_then(|p| by_id.get(p)) else { continue };
        let (callee, caller) = (&spans[i], &spans[j]);
        if callee.service == caller.service {
            continue;
        }
        let bucket = per.entry(callee.service).or_default().entry(callee.start.div_euclid(10_000)).or_insert((Vec::new(), callee.row));
        bucket.0.push(caller.dur_us - callee.dur_us);
        bucket.1 = bucket.1.min(callee.row);
    }
    let m = Extraction::Rule { extractor: "call-gap".into() };
    for (svc, buckets) in per {
        let series: Vec<(i64, f64, usize)> = buckets.into_iter().map(|(k, (mut gaps, row))| (k * 10_000, median(&mut gaps), row)).collect();
        if series.len() < 40 {
            continue;
        }
        let svc = &services[svc as usize];
        for e in episodes(&series, d, false) {
            let ev = b.record(format!("{key}#{}", e.first_row));
            let s = known("ev", &format!("metric/{}/call_gap/{}", slug(svc), e.start_ms));
            let details = [(evt::UNTIL, dt(e.end_ms)), (evt::METRIC, lit(CALL_GAP))];
            event(b, &s, Event { class: evt::METRIC_ANOMALY, on: svc, at: e.start_ms, signal: "METRIC_ANOMALY", severity: severity(strength(e.peak)), value: Some(e.peak) }, details, &ev, &m);
        }
    }
}

/// The metric name of a call-gap episode.
pub const CALL_GAP: &str = "call_gap";

/// A span status that says it failed: OpenTelemetry's ERROR (`2`, `error`, `STATUS_CODE_ERROR`)
/// or an HTTP status of 500 and above, written as a number or as a string. A 4xx is the
/// client's fault: OpenTelemetry leaves a server span's status unset for it.
fn span_failed(v: &RawValue) -> bool {
    let code = match raw_str(v) {
        Some(s) if matches!(s.to_lowercase().as_str(), "error" | "status_code_error") => return true,
        Some(s) => s.trim().parse::<i64>().ok(),
        None => serde_json::from_str::<i64>(v.get()).ok(),
    };
    code.is_some_and(|n| n == 2 || n >= 500)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_span_is_told_by_its_status_as_a_number_or_a_string() {
        let failed = |s: &str| super::span_failed(&serde_json::value::RawValue::from_string(s.to_owned()).unwrap());
        for yes in ["500", "\"500\"", "2", "\"2\"", "\"error\"", "\"STATUS_CODE_ERROR\""] {
            assert!(failed(yes), "{yes}");
        }
        for no in ["200", "\"200\"", "0", "\"ok\"", "\"unset\"", "404", "\"499\""] {
            assert!(!failed(no), "{no}");
        }
    }

    #[test]
    fn a_spike_in_minute_samples_is_an_episode() {
        let series: Vec<(i64, f64, usize)> =
            (0..60).map(|i| (i * 60_000, if (40..45).contains(&i) { 100.0 } else { 10.0 + (i % 3) as f64 }, i as usize)).collect();
        let found = episodes(&series, &Detect::default(), false);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].start_ms, 40 * 60_000);
    }

    #[test]
    fn a_counter_is_judged_by_how_fast_it_grows() {
        let episodes = |reset_at: Option<i64>| {
            let (mut v, mut rows) = (0.0, vec!["time,api_errors_total".to_owned()]);
            for i in 0..360i64 {
                v += if (240..270).contains(&i) { 100.0 } else { 10.0 + (i % 3) as f64 };
                if reset_at == Some(i) {
                    v = 10.0;
                }
                rows.push(format!("{},{v}", 1795386000 + i * 10));
            }
            let path = std::env::temp_dir().join(format!("ograph-counter-test-{}-{reset_at:?}.csv", std::process::id()));
            std::fs::write(&path, rows.join("\n")).unwrap();
            let b = metrics(&path, "m.csv", &Detect::default()).unwrap();
            let mut found: Vec<String> = b
                .facts
                .iter()
                .filter_map(|f| match &f.subject {
                    EntityRef::Known(n) => n.as_str().rsplit_once('/').map(|(_, id)| id.to_owned()),
                    _ => None,
                })
                .collect();
            found.dedup();
            found
        };
        assert_eq!(episodes(None), ["metric-api-errors_total-1795388400000"]);
        assert_eq!(episodes(Some(100)), ["metric-api-errors_total-1795388400000"]);
    }

    #[test]
    fn a_rising_gauge_that_jumps_and_stays_is_one_episode() {
        let (mut v, mut rows) = (200.0, vec!["time,api_mem".to_owned()]);
        for i in 0..360i64 {
            v += 1.0 + (i % 3) as f64 + if i == 240 { 600.0 } else { 0.0 };
            rows.push(format!("{},{v}", 1795386000 + i * 10));
        }
        let path = std::env::temp_dir().join(format!("ograph-gauge-test-{}.csv", std::process::id()));
        std::fs::write(&path, rows.join("\n")).unwrap();
        let b = metrics(&path, "m.csv", &Detect::default()).unwrap();
        let mut found: Vec<&str> = b.facts.iter().filter_map(|f| match &f.subject {
            EntityRef::Known(n) => n.as_str().rsplit_once('/').map(|(_, id)| id),
            _ => None,
        }).collect();
        found.dedup();
        assert_eq!(found, ["metric-api-mem-1795388400000"]);
    }

    #[test]
    fn a_parent_span_is_found_only_in_its_own_trace() {
        let spans = [
            r#"{"trace_id": "t1", "span_id": "p", "service": "checkout", "start_ms": 1795386000000}"#,
            r#"{"trace_id": "t1", "span_id": "c", "parent_span_id": "p", "service": "ledger-db", "start_ms": 1795386000000}"#,
            r#"{"trace_id": "t2", "span_id": "p", "service": "search-api", "start_ms": 1795386000000}"#,
            r#"{"span_id": "q", "service": "web", "start_ms": 1795386000000}"#,
            r#"{"span_id": "r", "parent_span_id": "q", "service": "pay", "start_ms": 1795386000000}"#,
        ];
        let path = std::env::temp_dir().join(format!("ograph-trace-test-{}.json", std::process::id()));
        std::fs::write(&path, spans.join("\n")).unwrap();
        let b = traces(&path, "t.json", &Detect::default()).unwrap();
        let name = |e: &EntityRef| match e {
            EntityRef::Provisional { name, .. } => name.clone(),
            EntityRef::Known(n) => n.to_string(),
        };
        let edges: Vec<(String, String)> = b
            .facts
            .iter()
            .filter(|f| f.predicate.as_str() == ops::DEPENDS_ON)
            .map(|f| (name(&f.subject), match &f.object { crate::model::Object::Entity(e) => name(e), o => format!("{o:?}") }))
            .collect();
        assert_eq!(edges, [("checkout".to_owned(), "ledger-db".to_owned()), ("web".to_owned(), "pay".to_owned())]);
    }

    #[test]
    fn a_callers_wait_around_a_callee_is_a_call_gap_episode_when_the_setting_is_on() {
        let mut spans = Vec::new();
        for k in 0..80i64 {
            let gap = if (60..66).contains(&k) { 50_000 } else { 1_000 + (k % 3) * 10 };
            for n in 0..3 {
                let (trace, start) = (format!("t{k}-{n}"), 1795386000000 + k * 10_000 + n * 100);
                spans.push(format!(r#"{{"trace_id": "{trace}", "span_id": "p", "service": "api", "start_ms": {start}, "duration_us": {}}}"#, 5_000 + gap));
                spans.push(format!(r#"{{"trace_id": "{trace}", "span_id": "c", "parent_span_id": "p", "service": "db", "start_ms": {start}, "duration_us": 5000}}"#));
            }
        }
        let path = std::env::temp_dir().join(format!("ograph-call-gap-{}.json", std::process::id()));
        std::fs::write(&path, spans.join("\n")).unwrap();
        let gaps = |call_gap: bool| {
            let b = traces(&path, "t.json", &Detect { call_gap, ..Detect::default() }).unwrap();
            b.facts.iter().filter(|f| f.predicate.as_str() == evt::METRIC && matches!(&f.object, crate::model::Object::Literal(l) if l.value() == CALL_GAP)).map(|f| format!("{:?}", f.subject)).collect::<Vec<_>>()
        };
        let (off, on) = (gaps(false), gaps(true));
        let _ = std::fs::remove_file(&path);
        assert!(off.is_empty());
        assert_eq!(on.len(), 1);
        assert!(on[0].contains("ev/metric-db-call_gap-1795386600000"), "{on:?}");
    }

    #[test]
    fn a_source_whose_times_cannot_be_read_says_so() {
        let dir = std::env::temp_dir().join(format!("ograph-unread-times-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.csv"), "time,pay_cpu\n2026-11-20T10:00:00Z,1\n20/11/2026 10:01,2\n\n").unwrap();
        assert_eq!(metrics(&dir.join("m.csv"), "m.csv", &Detect::default()).unwrap().left_out, ["m.csv: 1 of 2 rows left out: no time ograph can read in column time"]);
        let ontology = crate::ontology::Ontology::load_default().unwrap();
        let merge = super::super::records::Merge::default();
        let ctx = Ctx { root: &dir, detect: &Detect::default(), llm: None, ontology: &ontology, code: &[], merge: &merge, apps: &[], windows: &Default::default() };
        std::fs::write(dir.join("unread.log"), "20/11/2026 10:00 ERROR pool exhausted\n20/11/2026 10:01 ERROR pool exhausted\n").unwrap();
        assert_eq!(logs(&dir.join("unread.log"), "unread.log", &ctx, None).unwrap().0.left_out, ["unread.log: 2 of 2 lines left out: none starts with a time ograph can read, or is JSON with ts, timestamp or time"]);
        std::fs::write(dir.join("frames.log"), "2026-11-20T10:00:00Z ERROR pool exhausted\n    at Pool.get(pool.rs:10)\n").unwrap();
        assert!(logs(&dir.join("frames.log"), "frames.log", &ctx, None).unwrap().0.left_out.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_trace_episode_cites_a_span_that_shows_it() {
        let span = |minute: i64, dur: u32, status: &str| format!(r#"{{"service": "pay", "start_ms": {}, "duration_us": {dur}, "status": "{status}"}}"#, 1795386000000 + minute * 60_000);
        let mut spans: Vec<String> = (0..5).flat_map(|m| (0..10).map(move |_| span(m, 100, "ok"))).collect();
        spans.push(span(5, 100, "ok"));
        spans.extend((0..4).map(|_| span(5, 100, "error")));
        spans.extend((0..5).map(|_| span(5, 10_000, "ok")));
        let path = std::env::temp_dir().join(format!("ograph-trace-evidence-{}.json", std::process::id()));
        std::fs::write(&path, spans.join("\n")).unwrap();
        let b = traces(&path, "t.json", &Detect::default()).unwrap();
        let cited = |kind: &str| -> Vec<String> {
            let mut ids: Vec<String> = b.facts.iter().filter(|f| matches!(&f.subject, EntityRef::Known(n) if n.as_str().contains(kind))).flat_map(|f| f.evidence.iter().map(|e| e.0.clone())).collect();
            ids.dedup();
            ids
        };
        assert_eq!((cited("-failed-"), cited("-slow-")), (vec!["t.json#52".to_owned()], vec!["t.json#56".to_owned()]));
    }
}
