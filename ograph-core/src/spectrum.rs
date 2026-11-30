//! MicroRank's trace spectrum (DStar2, `ef² / (ep + nf)`), the tie-break of
//! `[correlation] tie_break = "spectrum"` (docs/evidence/precision.txt, arm C).
//!
//! A trace fails when one of its spans failed or it lasted longer than the 95th percentile of
//! the traces that started in `[t - 30 min, t - 10 min)`. The counts come from the traces that
//! started in `[t - 10 min, t]`. Both windows hang on the incident's time, which a harvest of
//! the traces does not know, so the traces enricher writes a profile instead of the counts:
//! per service and for the whole file, the traces that started in each 10 s, by duration on a
//! log scale of eight steps per doubling, failed or not. Bucketing moves a window's edge by
//! under 10 s and the threshold to the top of its step, about 9%; the evidence checks that
//! this ranks as the exact rule did (docs/evidence/precision/opt-in.txt).

use rustc_hash::FxHashMap;

/// Milliseconds per time bucket.
pub const BUCKET_MS: i64 = 10_000;
/// Duration steps per doubling.
const STEPS_PER_DOUBLING: f64 = 8.0;
const BASELINE_FROM_MS: i64 = 30 * 60_000;
const WINDOW_MS: i64 = 10 * 60_000;
/// Fewer baseline traces than this give no threshold, and so no spectrum.
const MIN_BASELINE_TRACES: u64 = 20;

/// Traces by (10 s bucket, duration step): how many failed and how many did not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile(pub std::collections::BTreeMap<(i64, i32), (u64, u64)>);

/// The step of a duration in milliseconds; every duration under 1 ms shares the lowest.
pub fn step(ms: f64) -> i32 {
    if ms < 1.0 { -1 } else { (ms.log2() * STEPS_PER_DOUBLING).floor() as i32 }
}

impl Profile {
    pub fn add(&mut self, start_ms: i64, duration_ms: f64, failed: bool) {
        let e = self.0.entry((start_ms.div_euclid(BUCKET_MS), step(duration_ms))).or_default();
        if failed { e.0 += 1 } else { e.1 += 1 }
    }

    /// `bucket step failed passed` per entry, entries separated by `;`.
    pub fn encode(&self) -> String {
        self.0.iter().map(|((b, s), (f, p))| format!("{b} {s} {f} {p}")).collect::<Vec<_>>().join(";")
    }

    pub fn decode(text: &str) -> Option<Self> {
        let mut out = Self::default();
        for entry in text.split(';').filter(|e| !e.is_empty()) {
            let mut it = entry.split(' ');
            let (b, s): (i64, i32) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?);
            let (f, p): (u64, u64) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?);
            let e = out.0.entry((b, s)).or_insert((0, 0));
            (e.0, e.1) = (e.0 + f, e.1 + p);
        }
        Some(out)
    }

    pub fn merge(&mut self, other: &Profile) {
        for (k, (f, p)) in &other.0 {
            let e = self.0.entry(*k).or_default();
            (e.0, e.1) = (e.0 + f, e.1 + p);
        }
    }

    fn within(&self, from_ms: i64, to_ms: i64, to_inclusive: bool) -> impl Iterator<Item = (i32, u64, u64)> + '_ {
        self.0.iter().filter(move |((b, _), _)| *b * BUCKET_MS >= from_ms && (*b * BUCKET_MS < to_ms || (to_inclusive && *b * BUCKET_MS == to_ms))).map(|((_, s), (f, p))| (*s, *f, *p))
    }

    /// The step of the 95th percentile of the baseline traces before `t`, as the prototype
    /// takes it: the element at `floor(0.95 * (n - 1))` of the sorted durations.
    fn threshold(&self, t: i64) -> Option<i32> {
        let mut by_step: std::collections::BTreeMap<i32, u64> = std::collections::BTreeMap::new();
        for (s, f, p) in self.within(t - BASELINE_FROM_MS, t - WINDOW_MS, false) {
            *by_step.entry(s).or_default() += f + p;
        }
        let n: u64 = by_step.values().sum();
        if n < MIN_BASELINE_TRACES {
            return None;
        }
        let rank = (0.95 * (n - 1) as f64) as u64;
        let mut seen = 0;
        by_step.into_iter().find(|(_, c)| {
            seen += c;
            seen > rank
        }).map(|(s, _)| s)
    }

    /// Failing and passing traces in the window before `t`, given the threshold step.
    fn counts(&self, t: i64, threshold: i32) -> (u64, u64) {
        self.within(t - WINDOW_MS, t, true).fold((0, 0), |(ef, ep), (s, f, p)| if s > threshold { (ef + f + p, ep) } else { (ef + f, ep + p) })
    }
}

/// DStar2 per service for an incident at `t` (Unix ms): `all` profiles every trace, `per`
/// each service's own. Empty without enough baseline traces or any trace in the window.
pub fn dstar<K: Copy + Eq + std::hash::Hash>(all: &Profile, per: &FxHashMap<K, Profile>, t: i64) -> FxHashMap<K, f64> {
    let Some(threshold) = all.threshold(t) else { return FxHashMap::default() };
    let (failed, passed) = all.counts(t, threshold);
    if failed + passed == 0 {
        return FxHashMap::default();
    }
    per.iter()
        .map(|(&k, p)| {
            let (ef, ep) = p.counts(t, threshold);
            (k, (ef * ef) as f64 / ((ep + failed - ef) as f64).max(1.0))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Profile, dstar};

    #[test]
    fn a_profile_reads_back_as_written() {
        let mut p = Profile::default();
        p.add(1_795_386_000_123, 80.0, false);
        p.add(1_795_386_004_000, 81.0, true);
        p.add(1_795_386_010_000, 0.2, false);
        assert_eq!(p.encode(), "179538600 50 1 1;179538601 -1 0 1");
        assert_eq!(Profile::decode(&p.encode()), Some(p));
    }

    #[test]
    fn the_service_on_the_failing_traces_has_the_highest_spectrum() {
        let t = 1_795_386_000_000;
        let (mut all, mut db, mut web) = (Profile::default(), Profile::default(), Profile::default());
        for k in 0..180 {
            let at = t - 30 * 60_000 + k * 10_000;
            let slow = at >= t - 10 * 60_000 && k % 2 == 0;
            let ms = if slow { 900.0 } else { 100.0 + (k % 5) as f64 };
            all.add(at, ms, false);
            web.add(at, ms, false);
            if slow || k % 3 == 0 {
                db.add(at, ms, false);
            }
        }
        let per = [("db", db), ("web", web)].into_iter().collect();
        let sp = dstar(&all, &per, t);
        assert!(sp["db"] > sp["web"], "{sp:?}");
        assert!(dstar(&Profile::default(), &per, t).is_empty());
    }
}
