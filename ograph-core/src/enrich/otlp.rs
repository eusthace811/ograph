//! OTLP/JSON, as the collector's file exporter writes it (one export request per line) or as
//! one request document, flattened into the JSON lines the `traces` and `logs` readers take.
//! The detectors stay theirs: this only renames and unnests.

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

/// The flat lines of one OTLP file, with how many records it held and how many had no service
/// or no time.
pub struct Flat {
    pub lines: String,
    pub read: usize,
    pub skipped: usize,
    /// Export requests in the file, and those left out as not valid OTLP/JSON, such as a last
    /// line the exporter is still writing.
    pub requests: usize,
    pub bad_requests: usize,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Request {
    resource_spans: Vec<ResourceSpans>,
    resource_logs: Vec<ResourceLogs>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ResourceSpans {
    resource: Resource,
    scope_spans: Vec<ScopeSpans>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ResourceLogs {
    resource: Resource,
    scope_logs: Vec<ScopeLogs>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Resource {
    attributes: Vec<KeyValue>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ScopeSpans {
    spans: Vec<Span>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ScopeLogs {
    log_records: Vec<LogRecord>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Span {
    trace_id: String,
    span_id: String,
    parent_span_id: String,
    #[serde(deserialize_with = "nanos")]
    start_time_unix_nano: u64,
    #[serde(deserialize_with = "nanos")]
    end_time_unix_nano: u64,
    status: Status,
    events: Vec<SpanEvent>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Status {
    /// 2 is ERROR. Kept raw, since some encoders write the enum name.
    code: Value,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SpanEvent {
    #[serde(deserialize_with = "nanos")]
    time_unix_nano: u64,
    name: String,
    attributes: Vec<KeyValue>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct LogRecord {
    #[serde(deserialize_with = "nanos")]
    time_unix_nano: u64,
    #[serde(deserialize_with = "nanos")]
    observed_time_unix_nano: u64,
    severity_number: Value,
    severity_text: String,
    body: Value,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct KeyValue {
    key: String,
    /// An AnyValue: `{"stringValue": ..}`, `{"intValue": "42"}` and so on.
    value: Value,
}

/// A 64-bit nanosecond time, which OTLP/JSON writes as a decimal string. Unreadable is 0, the
/// protocol's "not set".
fn nanos<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s.trim().parse().unwrap_or(0),
        Value::Number(n) => n.as_u64().unwrap_or(0),
        _ => 0,
    })
}

fn millis(ns: u64) -> Option<i64> {
    (ns > 0).then_some((ns / 1_000_000) as i64)
}

/// An AnyValue as text: scalars as they read, arrays and maps as their JSON.
fn any_text(v: &Value) -> Option<String> {
    let Value::Object(o) = v else { return None };
    let (kind, inner) = o.iter().next()?;
    match (kind.as_str(), inner) {
        (_, Value::String(s)) => Some(s.clone()),
        (_, Value::Number(n)) => Some(n.to_string()),
        (_, Value::Bool(b)) => Some(b.to_string()),
        ("arrayValue" | "kvlistValue", x) => Some(x.to_string()),
        _ => None,
    }
}

fn attr<'a>(attrs: &'a [KeyValue], key: &str) -> Option<&'a Value> {
    attrs.iter().find(|a| a.key == key).map(|a| &a.value)
}

/// The application a resource is: `service.name`, else `host.name`.
fn service(r: &Resource) -> Option<String> {
    ["service.name", "host.name"].iter().find_map(|k| any_text(attr(&r.attributes, k)?).filter(|s| !s.trim().is_empty()))
}

/// The requests of an OTLP file that parse, and an empty `Flat` that counts them; nothing when
/// the file is not OTLP. A file is OTLP when it starts as JSON and names `resourceSpans` or
/// `resourceLogs` in its first 4 KB, which a pretty-printed request does on a later line. It
/// is then read strictly: a request that does not parse, such as a last line still being
/// written, is left out and counted, and a file with none readable, or an array cut off, fails,
/// so the harvest keeps what it read from it last time.
fn requests(text: &str) -> serde_json::Result<Option<(Vec<Request>, Flat)>> {
    let mut end = text.len().min(4096);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    if !text.trim_start().starts_with(['[', '{']) || !(head.contains("\"resourceSpans\"") || head.contains("\"resourceLogs\"")) {
        return Ok(None);
    }
    let records = super::json_record_texts(text)?;
    // A flat record that carries an OTLP payload in one of its fields is still a flat file.
    if records.first().and_then(|r| super::json_fields(r, ["resourceSpans", "resourceLogs"]).ok()).is_some_and(|[s, l]| s.is_none() && l.is_none()) {
        return Ok(None);
    }
    let n = records.len();
    let good: Vec<Request> = records.iter().filter_map(|r| serde_json::from_str::<Request>(r).ok()).filter(|r| !r.resource_spans.is_empty() || !r.resource_logs.is_empty()).collect();
    if good.is_empty() {
        serde_json::from_str::<Request>(records.first().copied().unwrap_or_default())?;
    }
    let f = Flat { lines: String::new(), read: 0, skipped: 0, requests: n, bad_requests: n - good.len() };
    Ok(Some((good, f)))
}

fn push(out: &mut String, line: Value) {
    out.push_str(&line.to_string());
    out.push('\n');
}

/// Spans as `traces` lines.
pub fn spans(text: &str) -> serde_json::Result<Option<Flat>> {
    let Some((requests, mut f)) = requests(text)? else { return Ok(None) };
    for rs in requests.iter().flat_map(|r| &r.resource_spans) {
        let svc = service(&rs.resource);
        for s in rs.scope_spans.iter().flat_map(|ss| &ss.spans) {
            f.read += 1;
            let (Some(svc), Some(start_ms)) = (&svc, millis(s.start_time_unix_nano)) else {
                f.skipped += 1;
                continue;
            };
            let dur_us = s.end_time_unix_nano.saturating_sub(s.start_time_unix_nano) as f64 / 1000.0;
            let id = |s: &String| (!s.is_empty()).then(|| s.clone());
            push(&mut f.lines, json!({"trace_id": id(&s.trace_id), "span_id": id(&s.span_id), "parent_span_id": id(&s.parent_span_id), "service": svc, "start_ms": start_ms, "duration_us": dur_us, "status": s.status.code}));
        }
    }
    Ok(Some(f))
}

/// A record's level as a flat log line states it: its severityText, or the OpenTelemetry name
/// of its severityNumber. The flat reader then judges it, so a WARN line is error-like in either
/// format.
fn level(r: &LogRecord) -> Option<String> {
    let text = r.severity_text.trim();
    if !text.is_empty() {
        return Some(text.to_owned());
    }
    let n = match &r.severity_number {
        Value::Number(n) => n.as_i64()?,
        Value::String(s) => ["TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL"].iter().position(|l| s.starts_with(&format!("SEVERITY_NUMBER_{l}")))? as i64 * 4 + 1,
        _ => return None,
    };
    Some(match n {
        1..=4 => "trace",
        5..=8 => "debug",
        9..=12 => "info",
        13..=16 => "warn",
        17..=20 => "error",
        21..=24 => "fatal",
        _ => return None,
    }.to_owned())
}

/// Log records, and the exception events of spans, as `logs` lines. A record without a time
/// of its own takes the time the collector observed it.
pub fn logs(text: &str) -> serde_json::Result<Option<Flat>> {
    let Some((requests, mut f)) = requests(text)? else { return Ok(None) };
    let line = |f: &mut Flat, svc: &Option<String>, ts: Option<i64>, message: String, level: Option<String>| {
        f.read += 1;
        let (Some(svc), Some(ts)) = (svc, ts) else {
            f.skipped += 1;
            return;
        };
        push(&mut f.lines, json!({"ts": ts, "service": svc, "message": message, "level": level}));
    };
    for r in &requests {
        for rl in &r.resource_logs {
            let svc = service(&rl.resource);
            for rec in rl.scope_logs.iter().flat_map(|s| &s.log_records) {
                let ts = millis(rec.time_unix_nano).or_else(|| millis(rec.observed_time_unix_nano));
                line(&mut f, &svc, ts, any_text(&rec.body).unwrap_or_default(), level(rec));
            }
        }
        for rs in &r.resource_spans {
            let svc = service(&rs.resource);
            for e in rs.scope_spans.iter().flat_map(|ss| &ss.spans).flat_map(|s| &s.events) {
                if e.name != "exception" && !e.attributes.iter().any(|a| a.key.starts_with("exception.")) {
                    continue;
                }
                let part = |k| attr(&e.attributes, k).and_then(any_text);
                let message = match (part("exception.type"), part("exception.message")) {
                    (Some(t), Some(m)) => format!("{t}: {m}"),
                    (t, m) => t.or(m).unwrap_or_else(|| e.name.clone()),
                };
                line(&mut f, &svc, millis(e.time_unix_nano), message, Some("error".to_owned()));
            }
        }
    }
    Ok(Some(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EntityRef, Object};

    fn lines(f: &Flat) -> Vec<Value> {
        f.lines.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn resource(attrs: Value) -> Value {
        json!({"attributes": attrs})
    }

    #[test]
    fn a_span_keeps_the_millisecond_of_its_nanosecond_strings_and_its_service_name() {
        let span = json!({"traceId": "t", "spanId": "b", "parentSpanId": "a", "startTimeUnixNano": "1795386000123456789", "endTimeUnixNano": "1795386000124956789", "status": {"code": 2}});
        let req = json!({"resourceSpans": [
            {"resource": resource(json!([{"key": "service.instance.id", "value": {"stringValue": "pay-7f9"}}, {"key": "service.name", "value": {"stringValue": "pay"}}])), "scopeSpans": [{"spans": [span]}]},
            {"resource": resource(json!([{"key": "host.name", "value": {"stringValue": "db-1"}}])), "scopeSpans": [{"spans": [{"spanId": "c", "startTimeUnixNano": 1795386000000000000u64}]}]},
            {"resource": resource(json!([{"key": "service.instance.id", "value": {"stringValue": "pay-7f9"}}])), "scopeSpans": [{"spans": [{"spanId": "d", "startTimeUnixNano": "1795386000000000000"}]}]},
            {"resource": resource(json!([{"key": "service.name", "value": {"stringValue": "pay"}}])), "scopeSpans": [{"spans": [{"spanId": "e", "startTimeUnixNano": "0"}]}]},
        ]});
        let f = spans(&req.to_string()).unwrap().unwrap();
        assert_eq!((f.read, f.skipped), (4, 2));
        assert_eq!(lines(&f), [
            json!({"trace_id": "t", "span_id": "b", "parent_span_id": "a", "service": "pay", "start_ms": 1795386000123i64, "duration_us": 1500.0, "status": 2}),
            json!({"trace_id": null, "span_id": "c", "parent_span_id": null, "service": "db-1", "start_ms": 1795386000000i64, "duration_us": 0.0, "status": null}),
        ]);
    }

    #[test]
    fn a_half_written_last_request_is_left_out_and_counted() {
        let rec = json!({"timeUnixNano": "1795386000000000000", "severityNumber": 17, "body": {"stringValue": "pool exhausted"}});
        let req = json!({"resourceLogs": [{"resource": resource(json!([{"key": "service.name", "value": {"stringValue": "pay"}}])), "scopeLogs": [{"logRecords": [rec]}]}]});
        let f = logs(&format!("{req}\n{{\"resourceLogs\": [{{\"reso")).unwrap().unwrap();
        assert_eq!((f.requests, f.bad_requests, lines(&f).len()), (2, 1, 1));
        assert!(logs(r#"{"resourceLogs": 7}"#).is_err());
        assert!(logs(r#"{"resourceLogs": [{"reso"#).is_err());
        assert!(logs(&format!("[{req}, {{\"resou")).is_err());
        let pretty = serde_json::to_string_pretty(&req).unwrap();
        assert!(logs(&pretty[..pretty.len() / 2]).is_err());
    }

    #[test]
    fn a_log_without_a_time_takes_the_observed_time_and_its_level_is_named() {
        let rec = |time: &str, observed: &str, number: Value, text: &str, body: Value| json!({"timeUnixNano": time, "observedTimeUnixNano": observed, "severityNumber": number, "severityText": text, "body": body});
        let req = json!({"resourceLogs": [{"resource": resource(json!([{"key": "service.name", "value": {"intValue": "7"}}])), "scopeLogs": [{"logRecords": [
            rec("0", "1795386000500000000", json!(17), "", json!({"stringValue": "pool exhausted"})),
            rec("1795386001000000000", "0", json!(9), "FATAL", json!({"intValue": "42"})),
            rec("1795386002000000000", "", json!(13), "WARN", json!({"boolValue": true})),
            rec("1795386003000000000", "", json!("SEVERITY_NUMBER_ERROR2"), "", json!({"doubleValue": 0.5})),
            rec("0", "0", json!(17), "ERROR", json!({"stringValue": "no time at all"})),
        ]}]}]});
        let f = logs(&req.to_string()).unwrap().unwrap();
        assert_eq!((f.read, f.skipped), (5, 1));
        assert_eq!(lines(&f), [
            json!({"ts": 1795386000500i64, "service": "7", "message": "pool exhausted", "level": "error"}),
            json!({"ts": 1795386001000i64, "service": "7", "message": "42", "level": "FATAL"}),
            json!({"ts": 1795386002000i64, "service": "7", "message": "true", "level": "WARN"}),
            json!({"ts": 1795386003000i64, "service": "7", "message": "0.5", "level": "error"}),
        ]);
    }

    #[test]
    fn a_span_exception_event_is_an_error_log_line() {
        let event = json!({"timeUnixNano": "1795386000250000000", "name": "exception", "attributes": [{"key": "exception.type", "value": {"stringValue": "IOError"}}, {"key": "exception.message", "value": {"stringValue": "disk full"}}]});
        let other = json!({"timeUnixNano": "1795386000300000000", "name": "retry", "attributes": []});
        let req = json!({"resourceSpans": [{"resource": resource(json!([{"key": "service.name", "value": {"stringValue": "ledger"}}])), "scopeSpans": [{"spans": [{"spanId": "a", "startTimeUnixNano": "1795386000000000000", "events": [event, other]}]}]}]});
        let f = logs(&req.to_string()).unwrap().unwrap();
        assert_eq!(lines(&f), [json!({"ts": 1795386000250i64, "service": "ledger", "message": "IOError: disk full", "level": "error"})]);
    }

    #[test]
    fn flat_lines_are_not_otlp() {
        assert!(spans(r#"{"trace_id": "t", "service": "pay", "start_ms": 1795386000000}"#).unwrap().is_none());
        assert!(logs("2026-11-20T10:00:00Z ERROR pool exhausted\n").unwrap().is_none());
        assert!(logs("[2026-11-20 10:00:00] ERROR pool exhausted\n").unwrap().is_none());
        let flat = r#"{"ts": "2026-11-20T10:00:00Z", "service": "collector", "message": "export failed", "payload": {"resourceLogs": []}}"#;
        assert!(logs(&format!("{flat}\n{flat}\n")).unwrap().is_none());
        // Byte 4096 falls inside "é", and a line after the first 4 KB carries the key nested.
        let first = |pad: usize| format!("{{\"ts\": \"2026-11-20T10:00:00Z\", \"service\": \"pay\", \"message\": \"{}é\"}}\n", "x".repeat(pad));
        let pad = 4095 - first(0).find('é').unwrap();
        let text = format!("{}{flat}\n", first(pad));
        assert!(!text.is_char_boundary(4096));
        assert!(logs(&text).unwrap().is_none());
    }

    #[test]
    fn an_otlp_trace_file_fails_on_status_2_and_counts_spans_it_cannot_place() {
        let span = |minute: u64, code: u8| {
            let start = (1795386000000 + minute * 60_000) * 1_000_000;
            json!({"spanId": "s", "startTimeUnixNano": start.to_string(), "endTimeUnixNano": (start + 100_000).to_string(), "status": {"code": code}})
        };
        let mut pay: Vec<Value> = (0..5).flat_map(|m| (0..10).map(move |_| span(m, 1))).collect();
        pay.push(span(5, 0));
        pay.extend((0..4).map(|_| span(5, 2)));
        let req = json!({"resourceSpans": [
            {"resource": resource(json!([{"key": "service.name", "value": {"stringValue": "pay"}}])), "scopeSpans": [{"spans": pay}]},
            {"resource": resource(json!([])), "scopeSpans": [{"spans": [span(5, 2)]}]},
        ]});
        let path = std::env::temp_dir().join(format!("ograph-otlp-traces-{}.json", std::process::id()));
        std::fs::write(&path, req.to_string()).unwrap();
        let b = super::super::signals::traces(&path, "t.json", &super::super::Detect::default(), super::super::Also::default()).unwrap();
        let _ = std::fs::remove_file(&path);
        let signals: Vec<(String, String)> = b
            .facts
            .iter()
            .filter(|f| f.predicate.as_str() == crate::vocab::evt::SIGNAL)
            .map(|f| (match &f.subject { EntityRef::Known(n) => n.as_str().to_owned(), e => format!("{e:?}") }, match &f.object { Object::Literal(l) => l.value().to_owned(), o => format!("{o:?}") }))
            .collect();
        assert_eq!(signals, [("https://ograph.dev/id/ev/trace-pay-failed-1795386300000".to_owned(), "TRACE_FAILED".to_owned())]);
        assert_eq!(b.left_out, ["t.json: 1 of 56 spans left out: no service.name or host.name resource attribute, or no startTimeUnixNano"]);
    }
}
