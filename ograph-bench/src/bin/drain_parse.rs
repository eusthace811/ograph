//! Parses log message lines with ograph's Drain, as the logs enricher feeds one service's
//! messages to one `Drain`, and prints `id<TAB>template` per input line once every line is in,
//! so each line shows its template's final text, as `evt:template` does. A blank line, which
//! `Drain::add` refuses, prints `-1` and an empty template. Used by scripts/eval/loghub_eval.py
//! (docs/evidence/precision/loghub.txt).
//!
//! `--equal-words` parses as `[detect] drain_equal_words = true` does.
//!
//! Usage: drain_parse [--equal-words] < messages.txt > parsed.tsv

use ograph_core::enrich::drain::Drain;
use std::io::{BufRead, BufWriter, Write};

fn main() -> anyhow::Result<()> {
    let equal_words = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--equal-words") => true,
        Some(other) => anyhow::bail!("unknown argument {other:?}; usage: drain_parse [--equal-words]"),
    };
    let mut drain = Drain::new(equal_words);
    let mut ids: Vec<Option<usize>> = Vec::new();
    let mut buf = Vec::new();
    let mut input = std::io::stdin().lock();
    loop {
        buf.clear();
        if input.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        ids.push(drain.add(line.trim_end_matches(['\n', '\r'])));
    }
    let texts: Vec<String> = drain.templates.iter().map(|t| t.text()).collect();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for id in ids {
        match id {
            Some(i) => writeln!(out, "{i}\t{}", texts[i])?,
            None => writeln!(out, "-1\t")?,
        }
    }
    out.flush()?;
    Ok(())
}
