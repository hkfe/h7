//! `h7 debug stats FILE`: what a recording says about the server, at a
//! glance. Each request a client sent is paired with its reply (same
//! connection, same id), so it shows how long each kind of request took,
//! which failed and how, which never got a reply, and whether the
//! recording itself lost records. A `--redact`ed recording works as well:
//! types, ids and codes are all it needs.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use h7_protocol::debug::{TapFilter, TapKind, TapRecord};
use serde_json::{Value, json};

/// What one request type did.
#[derive(Debug, Default, PartialEq)]
struct Kind {
    count: u64,
    errors: BTreeMap<String, u64>,
    /// Microseconds from the request to its reply.
    latencies: Vec<u64>,
}

/// What one plugin's entries did (`h7 debug --kind plugin` records).
#[derive(Debug, Default, PartialEq)]
struct Plugin {
    /// Microseconds each entry took.
    times: Vec<u64>,
    errors: u64,
    overruns: u64,
}

/// What one lock call site did (`h7 debug --kind lock` records).
#[derive(Debug, Default, PartialEq)]
struct LockSite {
    /// Nanoseconds each caller waited for the lock.
    waits: Vec<u64>,
    /// Nanoseconds each caller held it.
    holds: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct Stats {
    plugins: BTreeMap<String, Plugin>,
    /// By lock and call site.
    locks: BTreeMap<(String, String), LockSite>,
    records: u64,
    by_kind: BTreeMap<&'static str, u64>,
    requests: BTreeMap<String, Kind>,
    /// Requests sent but not answered in the recording: (conn, id) to
    /// (type, when), oldest first (a client may reuse an id while its
    /// first request runs; replies then pair in order).
    open: HashMap<(u64, u64), VecDeque<(String, u64)>>,
    lost: u64,
    connections: u64,
    first_us: Option<u64>,
    last_us: Option<u64>,
}

impl Stats {
    /// Counts `record`. One the filter left out (`kept` false) still
    /// pairs a reply with a request that was counted, so `--type
    /// sessions.list` still sees those requests answered.
    pub fn add(&mut self, record: &TapRecord, kept: bool) {
        let is_reply = record.kind == TapKind::WireOut
            && matches!(
                record.body.get("type").and_then(Value::as_str),
                Some("ok" | "error")
            );
        if !kept {
            if is_reply {
                self.pair(record);
            }
            return;
        }
        self.records += 1;
        self.by_kind
            .entry(record.kind.as_str())
            .and_modify(|n| *n += 1)
            .or_insert(1);
        self.first_us = Some(self.first_us.map_or(record.ts_us, |t| t.min(record.ts_us)));
        self.last_us = Some(self.last_us.map_or(record.ts_us, |t| t.max(record.ts_us)));
        let body = &record.body;
        let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
        match record.kind {
            TapKind::Lost => {
                self.lost += body.get("lost").and_then(Value::as_u64).unwrap_or(0);
            }
            TapKind::Life => {
                if body.get("event").and_then(Value::as_str) == Some("connected") {
                    self.connections += 1;
                }
            }
            TapKind::WireIn => {
                let (Some(conn), Some(id)) = (record.conn, body.get("id").and_then(Value::as_u64))
                else {
                    return;
                };
                if kind.is_empty() || kind == "hello" {
                    return;
                }
                self.requests.entry(kind.to_string()).or_default().count += 1;
                let waiting = self.open.entry((conn, id)).or_default();
                waiting.push_back((kind.to_string(), record.ts_us));
            }
            TapKind::WireOut if is_reply => self.pair(record),
            TapKind::Plugin => {
                let Some(name) = body.get("plugin").and_then(Value::as_str) else {
                    return;
                };
                let plugin = self.plugins.entry(name.to_string()).or_default();
                match kind {
                    "plugin.error" => plugin.errors += 1,
                    "plugin.overrun" => plugin.overruns += 1,
                    _ => {
                        if let Some(ms) = body.get("ms").and_then(Value::as_f64)
                            && ms.is_finite()
                        {
                            plugin.times.push((ms.max(0.0) * 1000.0) as u64);
                        }
                    }
                }
            }
            TapKind::Lock => {
                let (Some(lock), Some(site)) = (
                    body.get("lock").and_then(Value::as_str),
                    body.get("site").and_then(Value::as_str),
                ) else {
                    return;
                };
                let ns = |key: &str| body.get(key).and_then(Value::as_u64).unwrap_or(0);
                let entry = (self.locks)
                    .entry((lock.to_string(), site.to_string()))
                    .or_default();
                entry.waits.push(ns("wait_ns"));
                entry.holds.push(ns("hold_ns"));
            }
            _ => {}
        }
    }

    /// Pairs a reply with the oldest open request of its connection and id.
    fn pair(&mut self, record: &TapRecord) {
        let body = &record.body;
        let (Some(conn), Some(id)) = (record.conn, body.get("id").and_then(Value::as_u64)) else {
            return;
        };
        let Some(waiting) = self.open.get_mut(&(conn, id)) else {
            return;
        };
        let Some((request, sent)) = waiting.pop_front() else {
            return;
        };
        if waiting.is_empty() {
            self.open.remove(&(conn, id));
        }
        let entry = self.requests.entry(request).or_default();
        entry.latencies.push(record.ts_us.saturating_sub(sent));
        if body.get("type").and_then(Value::as_str) == Some("error") {
            let code = body
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string();
            *entry.errors.entry(code).or_default() += 1;
        }
    }

    /// The report as JSON, for tools.
    pub fn to_json(&self) -> Value {
        let requests: serde_json::Map<String, Value> = self
            .requests
            .iter()
            .map(|(name, kind)| {
                let mut sorted = kind.latencies.clone();
                sorted.sort_unstable();
                (
                    name.clone(),
                    json!({
                        "count": kind.count,
                        "answered": sorted.len(),
                        "errors": kind.errors,
                        "p50_ms": percentile(&sorted, 50).map(ms),
                        "p95_ms": percentile(&sorted, 95).map(ms),
                        "max_ms": sorted.last().copied().map(ms),
                    }),
                )
            })
            .collect();
        let mut unanswered: Vec<Value> = self
            .open
            .iter()
            .flat_map(|((conn, id), waiting)| {
                waiting.iter().map(
                    move |(kind, at)| json!({"conn": conn, "id": id, "type": kind, "ts_us": at}),
                )
            })
            .collect();
        unanswered.sort_by_key(|v| v["ts_us"].as_u64());
        json!({
            "records": self.records,
            "kinds": self.by_kind,
            "span_ms": match (self.first_us, self.last_us) {
                (Some(a), Some(b)) => Some(ms(b - a)),
                _ => None,
            },
            "connections": self.connections,
            "lost": self.lost,
            "requests": requests,
            "unanswered": unanswered,
            "plugins": self.plugins_json(),
            "locks": self.locks_json(),
        })
    }

    /// Per lock and call site, keyed `lock site`.
    fn locks_json(&self) -> Value {
        let locks: serde_json::Map<String, Value> = (self.locks.iter())
            .map(|((lock, site), seen)| {
                let mut waits = seen.waits.clone();
                waits.sort_unstable();
                let mut holds = seen.holds.clone();
                holds.sort_unstable();
                (
                    format!("{lock} {site}"),
                    json!({
                        "lock": lock,
                        "site": site,
                        "count": holds.len(),
                        // Nanoseconds: many holds are under a microsecond,
                        // and the totals must still count them.
                        "wait_p95_ns": percentile(&waits, 95),
                        "wait_max_ns": waits.last(),
                        "wait_total_ns": waits.iter().sum::<u64>(),
                        "hold_p50_ns": percentile(&holds, 50),
                        "hold_p95_ns": percentile(&holds, 95),
                        "hold_max_ns": holds.last(),
                        "hold_total_ns": holds.iter().sum::<u64>(),
                    }),
                )
            })
            .collect();
        Value::Object(locks)
    }

    fn plugins_json(&self) -> Value {
        let plugins: serde_json::Map<String, Value> = (self.plugins.iter())
            .map(|(name, plugin)| {
                let mut sorted = plugin.times.clone();
                sorted.sort_unstable();
                (
                    name.clone(),
                    json!({
                        "entries": sorted.len(),
                        "p50_ms": percentile(&sorted, 50).map(ms),
                        "p95_ms": percentile(&sorted, 95).map(ms),
                        "max_ms": sorted.last().copied().map(ms),
                        "total_ms": ms(sorted.iter().sum()),
                        "errors": plugin.errors,
                        "overruns": plugin.overruns,
                    }),
                )
            })
            .collect();
        Value::Object(plugins)
    }

    /// The report for a person.
    pub fn to_text(&self) -> String {
        let report = self.to_json();
        let mut out = String::new();
        let span = report["span_ms"].as_f64().unwrap_or(0.0);
        out.push_str(&format!(
            "{} records over {:.1} s, {} connection(s) came",
            self.records,
            span / 1000.0,
            self.connections
        ));
        if self.lost > 0 {
            out.push_str(&format!(
                "; the recording LOST {} records, so the numbers below are partial",
                self.lost
            ));
        }
        out.push('\n');
        if self.requests.is_empty() {
            out.push_str("no requests in it\n");
        } else {
            out.push_str(&format!(
                "\n{:<22} {:>6} {:>8} {:>9} {:>9} {:>9}  errors\n",
                "request", "count", "answered", "p50 ms", "p95 ms", "max ms"
            ));
            for (name, row) in report["requests"].as_object().into_iter().flatten() {
                let num = |key: &str| ms_cell(&row[key]);
                let errors: Vec<String> = row["errors"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(code, n)| format!("{code} {n}"))
                    .collect();
                out.push_str(&format!(
                    "{:<22} {:>6} {:>8} {:>9} {:>9} {:>9}  {}\n",
                    name,
                    row["count"].to_string(),
                    row["answered"].to_string(),
                    num("p50_ms"),
                    num("p95_ms"),
                    num("max_ms"),
                    if errors.is_empty() {
                        "-".to_string()
                    } else {
                        errors.join(", ")
                    }
                ));
            }
        }
        let plugins = report["plugins"].as_object().cloned().unwrap_or_default();
        if !plugins.is_empty() {
            out.push_str(&format!(
                "\n{:<22} {:>7} {:>9} {:>9} {:>9} {:>10} {:>6} {:>8}\n",
                "plugin", "entries", "p50 ms", "p95 ms", "max ms", "total ms", "errors", "overruns"
            ));
            // The busiest first: where H7's time went.
            let mut rows: Vec<(&String, &Value)> = plugins.iter().collect();
            rows.sort_by(|a, b| {
                let total = |row: &Value| row["total_ms"].as_f64().unwrap_or(0.0);
                total(b.1).total_cmp(&total(a.1)).then_with(|| a.0.cmp(b.0))
            });
            for (name, row) in rows {
                let num = |key: &str| ms_cell(&row[key]);
                out.push_str(&format!(
                    "{:<22} {:>7} {:>9} {:>9} {:>9} {:>10} {:>6} {:>8}\n",
                    name,
                    row["entries"].to_string(),
                    num("p50_ms"),
                    num("p95_ms"),
                    num("max_ms"),
                    num("total_ms"),
                    row["errors"].to_string(),
                    row["overruns"].to_string(),
                ));
            }
        }
        let locks = report["locks"].as_object().cloned().unwrap_or_default();
        if !locks.is_empty() {
            out.push_str(&format!(
                "\n{:<12} {:<30} {:>6} {:>11} {:>11} {:>11} {:>11} {:>13}\n",
                "lock",
                "site",
                "count",
                "wait p95 ms",
                "wait max ms",
                "hold p95 ms",
                "hold max ms",
                "hold total ms"
            ));
            // The longest held first: where callers waited on each other.
            let mut rows: Vec<&Value> = locks.values().collect();
            rows.sort_by(|a, b| {
                let total = |row: &Value| row["hold_total_ns"].as_u64().unwrap_or(0);
                total(b).cmp(&total(a))
            });
            for row in rows {
                // Nanoseconds, shown as ms to three decimals.
                let num = |key: &str| {
                    row[key]
                        .as_u64()
                        .map_or_else(|| "-".to_string(), |ns| format!("{:.3}", ns as f64 / 1e6))
                };
                let site = row["site"].as_str().unwrap_or("?");
                // The file name and line: the path adds nothing here.
                let site = site.rsplit('/').next().unwrap_or(site);
                out.push_str(&format!(
                    "{:<12} {:<30} {:>6} {:>11} {:>11} {:>11} {:>11} {:>13}\n",
                    row["lock"].as_str().unwrap_or("?"),
                    site,
                    row["count"].to_string(),
                    num("wait_p95_ns"),
                    num("wait_max_ns"),
                    num("hold_p95_ns"),
                    num("hold_max_ns"),
                    num("hold_total_ns"),
                ));
            }
        }
        let unanswered = report["unanswered"].as_array().cloned().unwrap_or_default();
        if !unanswered.is_empty() {
            out.push_str(&format!(
                "\n{} request(s) with no reply in the recording:\n",
                unanswered.len()
            ));
            for item in unanswered.iter().take(20) {
                out.push_str(&format!(
                    "  conn {} id {} {}\n",
                    item["conn"],
                    item["id"],
                    item["type"].as_str().unwrap_or("?")
                ));
            }
            if unanswered.len() > 20 {
                out.push_str(&format!("  ... and {} more\n", unanswered.len() - 20));
            }
        }
        out
    }
}

/// The `p`th percentile of sorted values (nearest rank).
fn percentile(sorted: &[u64], p: usize) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (p * sorted.len()).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

/// A cell of milliseconds (already rounded by [`ms`]), or `-`.
fn ms_cell(value: &Value) -> String {
    value
        .as_f64()
        .map_or_else(|| "-".to_string(), |v| format!("{v:.1}"))
}

fn ms(us: u64) -> f64 {
    (us as f64 / 100.0).round() / 10.0
}

/// Whether a reader of a recording (`view`, `stats`, `chrome`) keeps
/// `record`. A recording holds only the kinds it was made with, so the
/// opt-in plugin and lock kinds are kept unless the filter names other
/// kinds: `view FILE` alone shows them. Claude's own lines (the chat
/// itself) still show only when named, as live.
pub(crate) fn keeps(filter: &TapFilter, record: &TapRecord) -> bool {
    if filter.kinds.is_empty() && record.kind.opt_in() && !record.kind.is_claude() {
        let named = TapFilter {
            kinds: vec![record.kind],
            ..filter.clone()
        };
        return named.matches(record, None);
    }
    filter.matches(record, None)
}

/// Reads a recording and reports on the records `filter` lets through.
pub fn stats(path: &Path, filter: &TapFilter, json_out: bool) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut stats = Stats::default();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: TapRecord = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: not a tap record: {e}", path.display(), n + 1))?;
        stats.add(&record, keeps(filter, &record));
    }
    if json_out {
        println!("{}", stats.to_json());
    } else {
        print!("{}", stats.to_text());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn record(ts_us: u64, kind: TapKind, conn: Option<u64>, body: Value) -> TapRecord {
        TapRecord {
            ts_us,
            kind,
            conn,
            client_kind: None,
            session: None,
            bytes: None,
            sensitive: false,
            body,
        }
    }

    #[test]
    fn plugin_entries_are_summed_busiest_first() {
        let mut stats = Stats::default();
        let entry = |ts, plugin: &str, kind: &str, ms: Option<f64>| {
            let mut body = json!({"type": kind, "plugin": plugin});
            if let Some(ms) = ms {
                body["ms"] = json!(ms);
            }
            record(ts, TapKind::Plugin, None, body)
        };
        for r in [
            entry(1, "motion", "plugin.timer", Some(0.5)),
            entry(2, "motion", "plugin.timer", Some(1.5)),
            entry(3, "git", "plugin.call", Some(40.0)),
            entry(4, "git", "plugin.error", None),
            entry(5, "git", "plugin.overrun", None),
        ] {
            stats.add(&r, true);
        }
        let report = stats.to_json();
        assert_eq!(report["plugins"]["motion"]["entries"], 2);
        assert_eq!(report["plugins"]["motion"]["max_ms"], 1.5);
        assert_eq!(report["plugins"]["motion"]["total_ms"], 2.0);
        assert_eq!(report["plugins"]["git"]["errors"], 1);
        assert_eq!(report["plugins"]["git"]["overruns"], 1);
        let text = stats.to_text();
        let git = text.find("\ngit ").unwrap();
        let motion = text.find("\nmotion ").unwrap();
        assert!(git < motion, "{text}");
        // The times are shown in ms: p50 0.5, p95 and max 1.5, total 2.0.
        let row: Vec<&str> = text[motion + 1..]
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(
            row,
            ["motion", "2", "0.5", "1.5", "1.5", "2.0", "0", "0"],
            "{text}"
        );
    }

    #[test]
    fn lock_holds_are_summed_per_site_longest_held_first() {
        let mut stats = Stats::default();
        let held = |ts, lock: &str, site: &str, wait_ns: u64, hold_ns: u64| {
            record(
                ts,
                TapKind::Lock,
                None,
                json!({"type": "lock.held", "lock": lock, "site": site,
                       "wait_ns": wait_ns, "hold_ns": hold_ns}),
            )
        };
        for r in [
            held(1, "hub.state", "hub.rs:429", 0, 100_000),
            held(2, "hub.state", "hub.rs:429", 2_000_000, 300_000),
            held(3, "hub.state", "hub.rs:1966", 0, 9_000_000),
            held(4, "hub.memory", "hub.rs:669", 500_000, 1_000_000),
        ] {
            stats.add(&r, true);
        }
        let report = stats.to_json();
        let site = &report["locks"]["hub.state hub.rs:429"];
        assert_eq!(site["lock"], "hub.state");
        assert_eq!(site["site"], "hub.rs:429");
        assert_eq!(site["count"], 2);
        assert_eq!(site["wait_max_ns"], 2_000_000);
        assert_eq!(site["hold_p50_ns"], 100_000);
        assert_eq!(site["hold_max_ns"], 300_000);
        assert_eq!(site["hold_total_ns"], 400_000);
        assert_eq!(
            report["locks"]["hub.memory hub.rs:669"]["wait_total_ns"],
            500_000
        );
        let text = stats.to_text();
        let long = text.find("hub.rs:1966").unwrap();
        let short = text.find("hub.rs:429").unwrap();
        assert!(long < short, "{text}");
        assert!(text.contains("hold max ms"), "{text}");
    }

    fn lock_held(ts: u64, site: &str, hold_ns: u64) -> TapRecord {
        record(
            ts,
            TapKind::Lock,
            None,
            json!({"type": "lock.held", "lock": "hub.state", "site": site,
                   "wait_ns": 0, "hold_ns": hold_ns}),
        )
    }

    #[test]
    fn short_holds_keep_their_microseconds() {
        let mut stats = Stats::default();
        // 35 + 35 = 70 us against 49 us: both 0.0 ms at a tenth of a ms.
        for r in [
            lock_held(1, "hub.rs:1", 49_000),
            lock_held(2, "hub.rs:2", 35_000),
            lock_held(3, "hub.rs:2", 35_000),
        ] {
            stats.add(&r, true);
        }
        let report = stats.to_json();
        assert_eq!(
            report["locks"]["hub.state hub.rs:2"]["hold_total_ns"],
            70_000
        );
        assert_eq!(report["locks"]["hub.state hub.rs:1"]["hold_max_ns"], 49_000);
        let text = stats.to_text();
        let more = text.find("hub.rs:2").unwrap();
        let less = text.find("hub.rs:1 ").unwrap();
        assert!(more < less, "{text}");
        assert!(text.contains("0.070"), "{text}");
        assert!(text.contains("0.049"), "{text}");
    }

    #[test]
    fn holds_under_a_microsecond_still_add_up() {
        let mut stats = Stats::default();
        // Three holds of 0.4 us outweigh one of 1 us.
        for r in [
            lock_held(1, "hub.rs:1", 1_000),
            lock_held(2, "hub.rs:2", 400),
            lock_held(3, "hub.rs:2", 400),
            lock_held(4, "hub.rs:2", 400),
        ] {
            stats.add(&r, true);
        }
        let report = stats.to_json();
        assert_eq!(
            report["locks"]["hub.state hub.rs:2"]["hold_total_ns"],
            1_200
        );
        let text = stats.to_text();
        let more = text.find("hub.rs:2").unwrap();
        let less = text.find("hub.rs:1 ").unwrap();
        assert!(more < less, "{text}");
    }

    #[test]
    fn stats_alone_counts_a_recording_of_lock_and_plugin_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locks.jsonl");
        let plugin = record(
            2,
            TapKind::Plugin,
            None,
            json!({"type": "plugin.event", "plugin": "motion", "ms": 0.5}),
        );
        let said = record(3, TapKind::ClaudeOut, None, json!({"pid": 9, "line": "hi"}));
        let lines: Vec<String> = [lock_held(1, "hub.rs:7", 80_000), plugin, said]
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect();
        std::fs::write(&path, lines.join("\n")).unwrap();
        let mut stats = Stats::default();
        let none = TapFilter::default();
        for r in read(&path) {
            stats.add(&r, keeps(&none, &r));
        }
        let report = stats.to_json();
        assert_eq!(report["locks"]["hub.state hub.rs:7"]["count"], 1);
        assert!(report["plugins"]["motion"].is_object(), "{report}");
        // Claude's lines, the chat itself, only when named.
        let kept: Vec<TapKind> = (read(&path).into_iter())
            .filter(|r| keeps(&none, r))
            .map(|r| r.kind)
            .collect();
        assert_eq!(kept, [TapKind::Lock, TapKind::Plugin]);
        let claude = TapFilter {
            kinds: vec![TapKind::ClaudeOut],
            ..TapFilter::default()
        };
        assert!(read(&path).iter().any(|r| keeps(&claude, r)));
        // Naming other kinds still leaves them out.
        let wire = TapFilter {
            kinds: vec![TapKind::WireIn],
            ..TapFilter::default()
        };
        assert!(read(&path).iter().all(|r| !keeps(&wire, r)));
    }

    fn read(path: &Path) -> Vec<TapRecord> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn sample() -> Stats {
        let mut stats = Stats::default();
        let records = [
            record(0, TapKind::Life, Some(1), json!({"event":"connected"})),
            record(10, TapKind::WireIn, Some(1), json!({"type":"hello","id":0})),
            record(
                1_000,
                TapKind::WireIn,
                Some(1),
                json!({"type":"sessions.list","id":1}),
            ),
            record(
                3_000,
                TapKind::WireOut,
                Some(1),
                json!({"type":"ok","id":1}),
            ),
            // The same id on another connection is another request.
            record(
                4_000,
                TapKind::WireIn,
                Some(2),
                json!({"type":"sessions.list","id":1}),
            ),
            record(
                14_000,
                TapKind::WireOut,
                Some(2),
                json!({"type":"ok","id":1}),
            ),
            record(
                20_000,
                TapKind::WireIn,
                Some(1),
                json!({"type":"session.open","id":2}),
            ),
            record(
                21_000,
                TapKind::WireOut,
                Some(1),
                json!({"type":"error","id":2,"code":"busy"}),
            ),
            record(
                30_000,
                TapKind::WireIn,
                Some(1),
                json!({"type":"command.run","id":3}),
            ),
            record(31_000, TapKind::Lost, None, json!({"lost": 5})),
        ];
        for r in &records {
            stats.add(r, true);
        }
        stats
    }

    #[test]
    fn a_filter_keeps_the_replies_of_the_requests_it_keeps() {
        let mut stats = Stats::default();
        let request = record(
            0,
            TapKind::WireIn,
            Some(1),
            json!({"type":"sessions.list","id":1}),
        );
        let reply = record(
            5_000,
            TapKind::WireOut,
            Some(1),
            json!({"type":"ok","id":1}),
        );
        // `--type sessions.list`: the reply (type ok) is not kept, but pairs.
        stats.add(&request, true);
        stats.add(&reply, false);
        let report = stats.to_json();
        assert_eq!(report["requests"]["sessions.list"]["answered"], 1);
        assert_eq!(report["unanswered"], json!([]));
        assert_eq!(report["records"], 1);
    }

    #[test]
    fn a_reused_id_pairs_in_order() {
        let mut stats = Stats::default();
        for r in [
            record(
                0,
                TapKind::WireIn,
                Some(1),
                json!({"type":"backends.list","id":7}),
            ),
            record(
                1_000,
                TapKind::WireIn,
                Some(1),
                json!({"type":"sessions.list","id":7}),
            ),
            record(
                2_000,
                TapKind::WireOut,
                Some(1),
                json!({"type":"ok","id":7}),
            ),
            record(
                9_000,
                TapKind::WireOut,
                Some(1),
                json!({"type":"ok","id":7}),
            ),
        ] {
            stats.add(&r, true);
        }
        let report = stats.to_json();
        assert_eq!(report["requests"]["backends.list"]["max_ms"], 2.0);
        assert_eq!(report["requests"]["sessions.list"]["max_ms"], 8.0);
        assert_eq!(report["unanswered"], json!([]));
    }

    #[test]
    fn requests_are_paired_with_their_replies_per_connection() {
        let report = sample().to_json();
        assert_eq!(report["records"], 10);
        assert_eq!(report["connections"], 1);
        assert_eq!(report["lost"], 5);
        let list = &report["requests"]["sessions.list"];
        assert_eq!(list["count"], 2);
        assert_eq!(list["answered"], 2);
        assert_eq!(list["p50_ms"], 2.0);
        assert_eq!(list["max_ms"], 10.0);
        assert_eq!(report["requests"]["session.open"]["errors"]["busy"], 1);
        assert!(report["requests"].get("hello").is_none());
        assert_eq!(
            report["unanswered"],
            json!([{"conn":1,"id":3,"type":"command.run","ts_us":30000}])
        );
    }

    #[test]
    fn the_text_says_what_was_lost_and_left_unanswered() {
        let text = sample().to_text();
        assert!(text.contains("LOST 5 records"), "{text}");
        assert!(text.contains("sessions.list"), "{text}");
        assert!(text.contains("busy 1"), "{text}");
        assert!(text.contains("conn 1 id 3 command.run"), "{text}");
        // Its times in ms: p50 2.0, p95 and max 10.0, no errors.
        let row: Vec<&str> = (text.lines())
            .find(|l| l.starts_with("sessions.list "))
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(
            row,
            ["sessions.list", "2", "2", "2.0", "10.0", "10.0", "-"],
            "{text}"
        );
    }

    #[test]
    fn percentiles_by_nearest_rank() {
        assert_eq!(percentile(&[], 50), None);
        assert_eq!(percentile(&[7], 95), Some(7));
        let values: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&values, 50), Some(50));
        assert_eq!(percentile(&values, 95), Some(95));
    }

    #[test]
    fn an_empty_recording_says_so() {
        assert!(Stats::default().to_text().contains("no requests"));
    }
}
