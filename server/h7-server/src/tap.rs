//! The debug tap: a bus every connection, the log and the hub can put
//! records on, and each `debug.tap` client reads (see
//! `h7_protocol::debug`). Nothing is built while nobody listens: callers
//! pass [`emit`] a closure.
//!
//! Records are bounded and redacted here, always: a body is at most
//! [`MAX_BODY`] bytes of JSON, secrets (`nonce`, `proof`, `token`, ...)
//! become `"…"`, and image data becomes its size and hash.
//!
//! With `H7_TRACE_DIR` set (tests and CI do), every record also goes to a
//! file there: [`trace_to_dir`].

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_protocol::debug::{TapFilter, TapKind, TapRecord};
use h7_protocol::{ClientKind, ServerMessage};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::conn::{Conn, line};

/// Records waiting for the slowest tapper. Past this it gets `lost`.
const CAPACITY: usize = 2048;

/// The most a record's body takes as JSON.
pub const MAX_BODY: usize = 32 * 1024;

/// A string longer than this is cut first, when a body is too big.
const LONG: usize = 1024;

/// Tap records wait while this much waits for the tapper already: they
/// never push a debug client toward the outbox's limits (see `conn`).
const TAP_BACKLOG: usize = 1024 * 1024;

/// Keys whose values never reach a tapper.
const SECRETS: &[&str] = &[
    "nonce",
    "proof",
    "token",
    "key",
    "secret",
    "password",
    "authorization",
    "api_key",
];

static BUS: OnceLock<broadcast::Sender<Arc<Bused>>> = OnceLock::new();
/// The order things happened in, for the tap: see [`next_seq`].
static SEQ: AtomicU64 = AtomicU64::new(0);
static TAPPERS: AtomicUsize = AtomicUsize::new(0);
/// Tappers whose filter names Claude's lines: only then are they made,
/// so a flood of tokens never crowds out what other tappers watch.
static CLAUDE_TAPPERS: AtomicUsize = AtomicUsize::new(0);
/// Tappers whose filter names `plugin`, likewise.
static PLUGIN_TAPPERS: AtomicUsize = AtomicUsize::new(0);
/// Tappers whose filter names `lock`: only then are locks timed.
static LOCK_TAPPERS: AtomicUsize = AtomicUsize::new(0);
/// Tappers that may want lines on the wire (no kinds, or `wire_in` or
/// `wire_out` named): only then are they parsed and redacted, so a tapper
/// of locks alone does not slow the sends it times.
static WIRE_TAPPERS: AtomicUsize = AtomicUsize::new(0);

fn bus() -> &'static broadcast::Sender<Arc<Bused>> {
    BUS.get_or_init(|| broadcast::channel(CAPACITY).0)
}

/// A record on the bus, with its place in the order things happened.
struct Bused {
    /// From [`next_seq`]: when it happened, which Unix time cannot say
    /// once the wall clock steps back or stands still.
    seq: u64,
    record: TapRecord,
}

/// The next place in the order things happened: never the same twice,
/// and always later than any read before it, whatever the wall clock
/// does.
pub(crate) fn next_seq() -> u64 {
    SEQ.fetch_add(1, Ordering::SeqCst)
}

fn send(seq: u64, record: TapRecord) {
    let _ = bus().send(Arc::new(Bused { seq, record }));
}

/// Whether anyone is tapping: when not, [`emit`] builds nothing.
pub fn listening() -> bool {
    TAPPERS.load(Ordering::Relaxed) > 0
}

/// Whether anyone may want lines on the wire: when not, build none.
pub fn wire_tapped() -> bool {
    WIRE_TAPPERS.load(Ordering::Relaxed) > 0
}

/// How many clients are tapping.
pub fn tappers() -> usize {
    TAPPERS.load(Ordering::Relaxed)
}

/// Puts the record `make` builds on the bus, if anyone listens.
pub fn emit(make: impl FnOnce() -> TapRecord) {
    if !listening() {
        return;
    }
    send(next_seq(), make());
}

/// Unix time in microseconds.
pub fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// A record about connection `conn` (of `kind`, once known).
pub fn record(
    kind: TapKind,
    conn: Option<u64>,
    client_kind: Option<ClientKind>,
    body: Value,
) -> TapRecord {
    let session = session_of(&body);
    let sensitive = kind != TapKind::Life && sensitive(&body);
    TapRecord {
        ts_us: now_us(),
        kind,
        conn,
        client_kind,
        session,
        bytes: None,
        sensitive,
        body: bound(body),
    }
}

/// A line on the wire, in or out. `None` for a line the tap must not see
/// (its own `tap` messages).
pub fn wire(
    kind: TapKind,
    conn: u64,
    client_kind: Option<ClientKind>,
    text: &str,
) -> Option<TapRecord> {
    if text.starts_with(r#"{"type":"tap""#) {
        return None;
    }
    // A line that is not plain JSON is shown by its size only: its text
    // could be anything, and could not be redacted.
    let parsed = serde_json::from_str(text.trim_end()).ok();
    let unparsed = parsed.is_none();
    let body = parsed.unwrap_or_else(|| json!({"unparsed": true}));
    let mut record = record(kind, Some(conn), client_kind, body);
    record.bytes = Some(text.len() as u64);
    record.sensitive |= unparsed;
    Some(record)
}

/// A line to or from a `claude` process: always sensitive (it is the
/// chat itself). A JSON line is nested under `line`, so Claude's own
/// `session_id` is not taken for an H7 thread, with its `type` beside it
/// for `--type` and for what redaction keeps. Any other line (stderr) is
/// kept as text, cut to [`LONG`] characters.
pub fn claude_line(seen: &h7_claude::ClaudeLine<'_>) {
    if CLAUDE_TAPPERS.load(Ordering::Relaxed) == 0 {
        return;
    }
    emit(|| claude_record(seen.direction, seen.pid, seen.line));
}

fn claude_record(direction: h7_claude::Direction, pid: u32, line: &str) -> TapRecord {
    let kind = match direction {
        h7_claude::Direction::In => TapKind::ClaudeIn,
        h7_claude::Direction::Out => TapKind::ClaudeOut,
        h7_claude::Direction::Err => TapKind::ClaudeErr,
    };
    let parsed = serde_json::from_str::<Value>(line).ok();
    let line_type = parsed
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str)
        .map(|t| cut(t, ID));
    let line_value = parsed.unwrap_or_else(|| Value::String(cut(line, LONG)));
    let mut body = json!({ "pid": pid, "line": line_value });
    if let Some(line_type) = line_type {
        body["type"] = json!(line_type);
    }
    let mut record = record(kind, None, None, body);
    record.sensitive = true;
    record.bytes = Some(line.len() as u64);
    record
}

/// A plugin entry: which plugin, what ran and how long it took. Never
/// sensitive: it holds no text of the plugin's, only its name.
pub fn plugin_entry(seen: &h7_lua::stats::Entered<'_>) {
    if PLUGIN_TAPPERS.load(Ordering::Relaxed) == 0 {
        return;
    }
    emit(|| plugin_record(&seen.plugin.name, seen.kind, seen.took));
}

fn plugin_record(plugin: &str, kind: &str, took: Option<Duration>) -> TapRecord {
    // A script's file name could hold anything a terminal acts on.
    let plugin: String = plugin.chars().filter(|c| !c.is_control()).collect();
    let mut body =
        json!({ "type": format!("plugin.{}", cut(kind, ID)), "plugin": cut(&plugin, ID) });
    if let Some(took) = took {
        body["ms"] = json!((took.as_secs_f64() * 1000.0 * 100.0).round() / 100.0);
    }
    let mut record = record(TapKind::Plugin, None, None, body);
    record.sensitive = false;
    record
}

/// Whether anyone taps lock holds: when not, no lock is timed.
pub fn locks_tapped() -> bool {
    LOCK_TAPPERS.load(Ordering::Relaxed) > 0
}

/// A timed lock was let go: which, where it was taken, how long it was
/// waited for and held.
pub fn lock_held(held: crate::lock_timing::Held) {
    if !locks_tapped() {
        return;
    }
    let site = crate::lock_timing::site_name(held.site);
    let mut record = lock_record(held.lock, &site, held.wait, held.hold);
    // Its own time and place in the order, not when it was told.
    record.ts_us = held.at_us;
    send(held.seq, record);
}

fn lock_record(lock: &str, site: &str, wait: Duration, hold: Duration) -> TapRecord {
    let body = json!({
        "type": "lock.held",
        "lock": lock,
        "site": site,
        // Nanoseconds: a hold under a microsecond still adds to the totals.
        "wait_ns": wait.as_nanos() as u64,
        "hold_ns": hold.as_nanos() as u64,
    });
    let mut record = record(TapKind::Lock, None, None, body);
    record.sensitive = false;
    record
}

/// The thread a message is about, where it says.
fn session_of(body: &Value) -> Option<String> {
    let found = body
        .get("session_id")
        .or_else(|| body.pointer("/session/session_id"))
        .or_else(|| body.pointer("/result/session/session_id"));
    (found.and_then(Value::as_str)).map(|id| cut(id, ID))
}

/// A thread id longer than this is cut (a real one is a few characters).
const ID: usize = 128;

/// Whether a body can hold what a person typed or a model said: all but
/// the messages known to carry only names, ids and settings.
fn sensitive(body: &Value) -> bool {
    if body.get("msg").is_some() {
        return true;
    }
    // A shell's PATH and variables are the user's.
    if body.get("env").is_some_and(|env| !env.is_null()) {
        return true;
    }
    let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
    !matches!(
        kind,
        "hello"
            | "hello_ok"
            | "sessions.list"
            | "chats.list"
            | "commands.list"
            | "backends.list"
            | "session.open"
            | "session.detach"
            | "session.close"
            | "session.interrupt"
            | "session.set_model"
            | "session.set_mode"
            | "server.stop"
            | "server_stopping"
            | "debug.tap"
            | "debug.untap"
            | "debug.state"
    )
}

/// `body` with secrets and image data replaced and, if it is still over
/// [`MAX_BODY`], long strings cut; if even that is too big, a summary.
pub fn bound(body: Value) -> Value {
    let body = redact(body);
    if size(&body) <= MAX_BODY {
        return body;
    }
    let shortened = shorten(body.clone());
    if size(&shortened) <= MAX_BODY {
        return shortened;
    }
    // Only short strings and numbers are kept: what is left always fits.
    let mut summary = Map::new();
    for key in ["type", "id", "kind", "session_id", "code", "pid"] {
        match body.get(key) {
            Some(Value::String(text)) => {
                summary.insert(key.into(), json!(cut(text, ID)));
            }
            Some(number @ Value::Number(_)) => {
                summary.insert(key.into(), number.clone());
            }
            _ => {}
        }
    }
    summary.insert("cut".into(), json!(size(&body)));
    Value::Object(summary)
}

fn size(value: &Value) -> usize {
    serde_json::to_string(value).map_or(0, |text| text.len())
}

fn redact(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let image = map.contains_key("media_type") && map.contains_key("data");
            let out = map.into_iter().map(|(key, value)| {
                let lower = key.to_ascii_lowercase();
                let value = if SECRETS.contains(&lower.as_str()) && !value.is_null() {
                    json!("…")
                } else if image && key == "data" {
                    let data = value.as_str().unwrap_or_default();
                    let hash = Sha256::digest(data.as_bytes());
                    let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
                    json!({"bytes": data.len(), "sha256": hex})
                } else {
                    redact(value)
                };
                (key, value)
            });
            Value::Object(out.collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(redact).collect()),
        other => other,
    }
}

fn shorten(value: Value) -> Value {
    match value {
        Value::String(text) if text.len() > LONG => Value::String(cut(&text, LONG)),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(k, v)| (k, shorten(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(shorten).collect()),
        other => other,
    }
}

/// The first `max` bytes of `text` (at a character boundary), and how
/// many more there were.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…(+{} bytes)", &text[..end], text.len() - end)
}

/// One `debug.tap`: records that pass `filter` go to the tapper's
/// connection until this is dropped (`debug.untap`, another `debug.tap`,
/// or the client leaving). Once dropped, nothing more is queued: the
/// forwarder sends under `open`, which the drop closes.
pub struct Tapping {
    task: JoinHandle<()>,
    open: Arc<Mutex<bool>>,
    go: Option<oneshot::Sender<()>>,
}

impl Drop for Tapping {
    fn drop(&mut self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.task.abort();
    }
}

/// How often a tapper that lost records hears of it, if nothing else
/// comes to carry the news.
const LOST_EVERY: Duration = Duration::from_millis(500);

/// `H7_TRACE_DIR`: when set and not empty, every record also goes to
/// `<dir>/server-<pid>.jsonl`, one JSON line each, written out whenever
/// the bus is drained, so a test that fails, or a server that dies, still
/// leaves what it did. For tests and CI: the records are bounded and
/// redacted as for any tapper, but a person's words are in them. `None`
/// when it is not set or the file cannot be made (said in the log).
pub fn trace_to_dir() -> Option<JoinHandle<()>> {
    use std::io::Write;

    let dir = std::env::var_os("H7_TRACE_DIR").filter(|d| !d.is_empty())?;
    let path = std::path::Path::new(&dir).join(format!("server-{}.jsonl", std::process::id()));
    let opened = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
    });
    let file = match opened {
        Ok(file) => file,
        Err(e) => {
            crate::log::write(format!(
                "H7_TRACE_DIR: cannot write {}: {e}",
                path.display()
            ));
            return None;
        }
    };
    crate::log::write(format!("tracing every record to {}", path.display()));
    // Not Claude's lines: a trace is for H7's own side, and parsing every
    // token would slow the tests it is there to explain.
    let mut listener = Subscriber::new(None);
    Some(tokio::spawn(async move {
        let mut out = std::io::BufWriter::new(file);
        loop {
            let lost;
            let bused;
            let record = match listener.receiver.recv().await {
                Ok(got) => {
                    bused = got;
                    &bused.record
                }
                Err(RecvError::Lagged(n)) => {
                    lost = TapRecord {
                        ts_us: now_us(),
                        kind: TapKind::Lost,
                        conn: None,
                        client_kind: None,
                        session: None,
                        bytes: None,
                        sensitive: false,
                        body: json!({ "lost": n }),
                    };
                    &lost
                }
                Err(RecvError::Closed) => break,
            };
            if serde_json::to_writer(&mut out, record).is_ok() {
                let _ = out.write_all(b"\n");
            }
            if listener.receiver.is_empty() {
                let _ = out.flush();
            }
        }
        let _ = out.flush();
    }))
}

/// Counts a tapper while it lives, and the opt-in kinds it wants.
struct Subscriber {
    receiver: broadcast::Receiver<Arc<Bused>>,
    counted: Vec<&'static AtomicUsize>,
    /// When it started, from [`next_seq`].
    since: u64,
}

impl Subscriber {
    /// A tapper wanting `filter`'s kinds; `None`: no opt-in kinds.
    fn new(filter: Option<&TapFilter>) -> Subscriber {
        let since = next_seq();
        TAPPERS.fetch_add(1, Ordering::Relaxed);
        let mut counted: Vec<&'static AtomicUsize> = Vec::new();
        let wire = filter.is_none_or(|f| {
            f.kinds.is_empty() || f.wants(TapKind::WireIn) || f.wants(TapKind::WireOut)
        });
        if wire {
            counted.push(&WIRE_TAPPERS);
        }
        if let Some(filter) = filter {
            if filter.wants_claude() {
                counted.push(&CLAUDE_TAPPERS);
            }
            if filter.wants(TapKind::Plugin) {
                counted.push(&PLUGIN_TAPPERS);
            }
            if filter.wants(TapKind::Lock) {
                counted.push(&LOCK_TAPPERS);
            }
        }
        for counter in &counted {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        Subscriber {
            receiver: bus().subscribe(),
            counted,
            since,
        }
    }

    /// Whether `record` is a lock hold let go before this tapper started.
    /// A hold let go under another is told only once the outer one is,
    /// which may be after a new tapper started: that tapper skips it.
    /// Ordered by [`next_seq`], not Unix time, which can step back.
    fn before_me(&self, bused: &Bused) -> bool {
        bused.record.kind == TapKind::Lock && bused.seq < self.since
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        TAPPERS.fetch_sub(1, Ordering::Relaxed);
        for counter in &self.counted {
            counter.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Tapping {
    /// Starts forwarding to `conn`. A tapper that reads slowly loses
    /// records (and is told how many) but is never disconnected for it,
    /// and never slows anyone else.
    ///
    /// Subscribes at once, but forwards only after [`Tapping::go`]: what
    /// happens in between waits, so the `ok` to `debug.tap` can go first.
    pub fn start(conn: Conn, filter: TapFilter) -> Tapping {
        let mut listener = Subscriber::new(Some(&filter));
        let open = Arc::new(Mutex::new(true));
        let gate = Arc::clone(&open);
        let (go, started) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            if started.await.is_err() {
                return;
            }
            let mut lost: u64 = 0;
            // When the tapper hears of what it lost, if nothing else
            // carries the news first: set at the first loss, kept across
            // records the filter drops.
            let mut tell_at: Option<tokio::time::Instant> = None;
            loop {
                let next = match tell_at {
                    Some(at) => tokio::time::timeout_at(at, listener.receiver.recv())
                        .await
                        .ok(),
                    None => Some(listener.receiver.recv().await),
                };
                let record = match next {
                    Some(Ok(record)) => Some(record),
                    Some(Err(RecvError::Lagged(n))) => {
                        lost += n;
                        tell_at.get_or_insert_with(|| tokio::time::Instant::now() + LOST_EVERY);
                        continue;
                    }
                    Some(Err(RecvError::Closed)) => return,
                    // Quiet: say what was lost, if there is room now.
                    None => {
                        tell_at = None;
                        None
                    }
                };
                if let Some(record) = &record
                    && (listener.before_me(record)
                        || !filter.matches(&record.record, Some(conn.id)))
                {
                    continue;
                }
                if conn.waiting() > TAP_BACKLOG {
                    lost += u64::from(record.is_some());
                    tell_at.get_or_insert_with(|| tokio::time::Instant::now() + LOST_EVERY);
                    continue;
                }
                let open = gate.lock().unwrap_or_else(|e| e.into_inner());
                if !*open {
                    return;
                }
                if lost > 0 {
                    let note = TapRecord {
                        ts_us: now_us(),
                        kind: TapKind::Lost,
                        conn: None,
                        client_kind: None,
                        session: None,
                        bytes: None,
                        sensitive: false,
                        body: json!({ "lost": lost }),
                    };
                    conn.send_line(line(&ServerMessage::Tap { record: note }));
                    lost = 0;
                    tell_at = None;
                }
                if let Some(record) = record {
                    let message = ServerMessage::Tap {
                        record: record.record.clone(),
                    };
                    conn.send_line(line(&message));
                }
            }
        });
        Tapping {
            task,
            open,
            go: Some(go),
        }
    }

    /// Lets the records through, from the first since [`Tapping::start`].
    pub fn go(&mut self) {
        if let Some(go) = self.go.take() {
            let _ = go.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Tests that add tappers or need none: one at a time, as the tapper
    /// counts are global.
    static TAPPER_COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn counts_to_myself() -> std::sync::MutexGuard<'static, ()> {
        TAPPER_COUNTS.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn a_plugin_entry_names_the_plugin_and_its_time() {
        let ran = plugin_record("motion", "event", Some(Duration::from_micros(4_217)));
        assert_eq!(ran.kind, TapKind::Plugin);
        assert!(!ran.sensitive);
        assert_eq!(
            ran.body,
            json!({"type": "plugin.event", "plugin": "motion", "ms": 4.22})
        );
        let odd = plugin_record("a\nb\u{1b}[2J", "call", None);
        assert_eq!(odd.body["plugin"], "ab[2J");
        let failed = plugin_record("git", "error", None);
        assert_eq!(
            failed.body,
            json!({"type": "plugin.error", "plugin": "git"})
        );
    }

    #[test]
    fn a_lock_hold_names_the_lock_its_site_and_times() {
        let held = lock_record(
            "hub.state",
            "server/h7-server/src/hub.rs:429",
            Duration::from_micros(1_234),
            Duration::from_micros(56),
        );
        assert_eq!(held.kind, TapKind::Lock);
        assert!(!held.sensitive);
        assert_eq!(
            held.body,
            json!({"type": "lock.held", "lock": "hub.state",
                   "site": "server/h7-server/src/hub.rs:429", "wait_ns": 1_234_000, "hold_ns": 56_000})
        );
    }

    #[test]
    fn locks_are_timed_only_while_a_tapper_names_them() {
        let _mine = counts_to_myself();
        assert!(!locks_tapped());
        let wire = Subscriber::new(Some(&TapFilter::default()));
        assert!(!locks_tapped());
        let locks = Subscriber::new(Some(&TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        }));
        assert!(locks_tapped());
        drop(locks);
        drop(wire);
        assert!(!locks_tapped());
    }

    #[test]
    fn a_tapper_of_locks_alone_builds_no_wire_records() {
        let _mine = counts_to_myself();
        assert!(!wire_tapped());
        let locks = Subscriber::new(Some(&TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        }));
        assert!(listening() && !wire_tapped());
        let outs = Subscriber::new(Some(&TapFilter {
            kinds: vec![TapKind::WireOut, TapKind::Lock],
            ..TapFilter::default()
        }));
        assert!(wire_tapped());
        drop(outs);
        assert!(!wire_tapped());
        let all = Subscriber::new(Some(&TapFilter::default()));
        assert!(wire_tapped());
        drop(all);
        let trace = Subscriber::new(None);
        assert!(wire_tapped());
        drop(trace);
        drop(locks);
        assert!(!wire_tapped());
    }

    /// The `lock.held` records for `lock` waiting on `listener`, as its
    /// forwarder would send them.
    fn holds_of(listener: &mut Subscriber, lock: &str) -> Vec<TapRecord> {
        let mut found = Vec::new();
        while let Ok(bused) = listener.receiver.try_recv() {
            let record = &bused.record;
            if record.kind == TapKind::Lock
                && record.body["lock"] == lock
                && !listener.before_me(&bused)
            {
                found.push(record.clone());
            }
        }
        found
    }

    #[test]
    fn a_timed_mutex_taps_its_holds_with_the_callers_site() {
        use crate::lock_timing::TimedMutex;
        let _mine = counts_to_myself();
        let mutex = TimedMutex::new("test.tapped", 0u32);

        // A tapper, but not of locks: nothing.
        let mut wire = Subscriber::new(Some(&TapFilter::default()));
        *mutex.lock() += 1;
        assert!(holds_of(&mut wire, "test.tapped").is_empty());
        drop(wire);

        let mut locks = Subscriber::new(Some(&TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        }));
        let line = line!() + 1;
        *mutex.lock() += 1;
        let held = holds_of(&mut locks, "test.tapped");
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].body["type"], "lock.held");
        let site = held[0].body["site"].as_str().unwrap();
        assert!(site.ends_with(&format!("src/tap.rs:{line}")), "{site}");
        assert!(held[0].body["hold_ns"].is_u64(), "{:?}", held[0].body);
        assert!(held[0].body["wait_ns"].is_u64(), "{:?}", held[0].body);
    }

    /// Unix time for the holds of the next test, set by it.
    static AT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    #[test]
    fn a_tapper_never_gets_a_hold_let_go_before_it_started() {
        use crate::lock_timing::{Clock, TimedMutex};
        use std::panic::Location;
        let _mine = counts_to_myself();
        let clock = Clock {
            now: std::time::Instant::now,
            unix_us: || AT_US.load(Ordering::SeqCst),
        };
        let wants = TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        };
        let outer = TimedMutex::new("test.boundary.outer", ());
        let inner = TimedMutex::new("test.boundary.inner", ());
        // Unix time when the inner and the outer are let go: going
        // forward, stepping back, standing still. All are far behind the
        // real time the tappers start at, and none changes who gets what.
        for (inner_us, outer_us) in [(150, 250), (250, 150), (200, 200)] {
            let mut first = Subscriber::new(Some(&wants));
            let held = outer.lock_into(Location::caller(), Some(lock_held), clock);
            // Let go under the outer hold: told only once that is let go.
            AT_US.store(inner_us, Ordering::SeqCst);
            drop(inner.lock_into(Location::caller(), Some(lock_held), clock));
            let mut second = Subscriber::new(Some(&wants));
            AT_US.store(outer_us, Ordering::SeqCst);
            drop(held);

            // Both are told when the outer is let go: the first tapper gets
            // both, the second only the outer, let go after it started.
            let told = |s: &mut Subscriber| {
                let mut got = Vec::new();
                while let Ok(bused) = s.receiver.try_recv() {
                    let lock = bused.record.body["lock"].as_str().unwrap_or("");
                    if lock.starts_with("test.boundary.") && !s.before_me(&bused) {
                        got.push((lock.to_string(), bused.record.ts_us));
                    }
                }
                got
            };
            let (inner_at, outer_at) = (
                ("test.boundary.inner".to_string(), inner_us),
                ("test.boundary.outer".to_string(), outer_us),
            );
            assert_eq!(told(&mut first), [inner_at, outer_at.clone()]);
            assert_eq!(told(&mut second), [outer_at]);
        }
    }

    #[test]
    fn a_claude_line_is_sensitive_redacted_and_typed() {
        use h7_claude::Direction as ClaudeDirection;
        let out = claude_record(
            ClaudeDirection::Out,
            7,
            r#"{"type":"system","session_id":"c-1","api_key":"sk-x"}"#,
        );
        assert_eq!(out.kind, TapKind::ClaudeOut);
        assert!(out.sensitive);
        assert_eq!(out.body["type"], "system");
        assert_eq!(out.body["pid"], 7);
        assert_eq!(out.body["line"]["api_key"], "…");
        // Claude's own session id is not an H7 thread.
        assert_eq!(out.session, None);
        let err = claude_record(ClaudeDirection::Err, 7, &"e".repeat(5000));
        assert_eq!(err.kind, TapKind::ClaudeErr);
        assert!(err.body.get("type").is_none());
        let text = err.body["line"].as_str().unwrap();
        assert!(text.starts_with(&"e".repeat(LONG)), "{text}");
        assert!(text.ends_with("…(+3976 bytes)"), "{text}");
        assert_eq!(err.bytes, Some(5000));
    }

    #[test]
    fn emit_builds_nothing_when_nobody_listens() {
        let _mine = counts_to_myself();
        // Other tests in this binary may tap; this one only runs the
        // check when nobody does.
        if listening() {
            return;
        }
        let mut built = 0;
        emit(|| {
            built += 1;
            record(TapKind::Log, None, None, json!({}))
        });
        assert_eq!(built, 0);
    }

    #[test]
    fn secrets_and_images_are_replaced() {
        let body = json!({"type":"hello","nonce":"abc","declaration":{"name":"x"},
            "nested":{"Token":"t","list":[{"password":"p"}]},
            "attachments":[{"kind":"image","media_type":"image/png","data":"aGVsbG8="}]});
        let out = bound(body);
        assert_eq!(out["nonce"], "…");
        assert_eq!(out["nested"]["Token"], "…");
        assert_eq!(out["nested"]["list"][0]["password"], "…");
        assert_eq!(out["declaration"]["name"], "x");
        assert_eq!(out["attachments"][0]["data"]["bytes"], 8);
        assert_eq!(
            out["attachments"][0]["data"]["sha256"]
                .as_str()
                .unwrap()
                .len(),
            16
        );
        assert_eq!(out["attachments"][0]["media_type"], "image/png");
    }

    #[test]
    fn a_big_body_is_cut_to_fit() {
        let text = "é".repeat(40_000);
        let out = bound(json!({"type":"session.send","text":text}));
        assert!(size(&out) <= MAX_BODY);
        let shown = out["text"].as_str().unwrap();
        assert!(shown.ends_with("bytes)"), "{shown}");
        assert_eq!(out["type"], "session.send");

        let many: Vec<String> = (0..100).map(|_| "x".repeat(900)).collect();
        let out = bound(json!({"type":"ok","id":4,"result":many}));
        assert!(size(&out) <= MAX_BODY);
        assert_eq!(out["type"], "ok");
        assert_eq!(out["id"], 4);
        assert!(out["cut"].as_u64().unwrap() > MAX_BODY as u64);
    }

    #[test]
    fn a_tap_line_is_never_tapped_and_a_wire_record_knows_its_thread() {
        let tap = r#"{"type":"tap","record":{}}"#;
        assert!(wire(TapKind::WireOut, 1, None, tap).is_none());
        let send = r#"{"type":"session.send","id":3,"session_id":"s1-2","text":"hi"}"#;
        let record = wire(TapKind::WireIn, 1, Some(ClientKind::Tui), send).unwrap();
        assert_eq!(record.session.as_deref(), Some("s1-2"));
        assert_eq!(record.bytes, Some(send.len() as u64));
        assert!(record.sensitive);
        let list = wire(
            TapKind::WireIn,
            1,
            None,
            r#"{"type":"sessions.list","id":1}"#,
        );
        assert!(!list.unwrap().sensitive);
    }

    #[test]
    fn an_open_with_a_shells_environment_is_sensitive() {
        let plain = r#"{"type":"session.open","id":1,"cwd":"/w"}"#;
        let plain = wire(TapKind::WireIn, 1, None, plain).unwrap();
        assert!(!plain.sensitive);
        let open = r#"{"type":"session.open","id":2,"cwd":"/w","env":{"PATH":"/home/me/bin"}}"#;
        let open = wire(TapKind::WireIn, 1, None, open).unwrap();
        assert!(open.sensitive);
    }
}
