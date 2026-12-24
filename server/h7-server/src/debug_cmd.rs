//! `h7 debug`: a live, read-only view of what this home's server does,
//! through the debug tap (see `tap` and `h7_protocol::debug`).
//!
//! ```text
//! h7 debug [filters] [--out FILE] [--json] [--redact] [--count N]
//! h7 debug state [--json]
//! h7 debug clients
//! h7 debug view FILE [filters] [--json] [--redact]
//! ```
//!
//! It never starts a server, and declares itself a `debug` client, which
//! the server serves read-only.

use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use h7_protocol::debug::{TapFilter, TapKind, TapRecord};
use h7_protocol::{ClientDeclaration, ClientKind, PROTOCOL, Platform, transport};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt};

const USAGE: &str = "\
usage: h7 debug [filters] [--out FILE] [--json] [--redact] [--count N]
       h7 debug state [--json]
       h7 debug clients
       h7 debug view FILE [filters] [--json] [--redact]
       h7 debug stats FILE [filters] [--json]
       h7 debug chrome FILE [filters but --grep] [--out TRACE.json]

Watches what this home's H7 server does, live: every line each client
sends and gets, clients coming and going, and server.log lines. Bodies are
cut to 32 KiB and secrets are replaced by the server.

filters (each but --grep may repeat, or take a comma-separated list):
  --session ID       one thread
  --conn N           one connection (h7 debug clients lists them)
  --client-kind K    tui, web, qa, debug, cli, ...
  --kind K           in, out, wire (both), life, log; claude (its
                     stdin, stdout and stderr: the chat itself; shown
                     only when named), claude_in, claude_out, claude_err;
                     plugin (each plugin event, key, call and timer, its
                     time, errors and overruns; only when named);
                     lock (each time a server lock was taken: where,
                     its wait and hold; only when named; server-wide,
                     so --conn, --session and --client-kind keep all)
  --type GLOB        message type: session.*, *error*
  --grep TEXT        records whose body contains TEXT (any case)
  --self             this command's own requests too

  --out FILE         also write each record to FILE, one JSON line each
  --json             print records as JSON lines instead of one line each
  --redact           keep only the type and ids of bodies that may hold
                     what a person typed or a model said
  --count N          stop after N records

\"Only when named\" is for live tapping. Reading a recording (view, stats,
chrome) keeps its plugin and lock records unless --kind names others;
Claude's own lines still show only when named.

chrome writes a recording as a Chrome trace for ui.perfetto.dev or
chrome://tracing: each request a span from send to reply, the rest marks
in time; names, ids and error codes only, no message or log text.";

/// What the command line asked for.
#[derive(Debug, Default, PartialEq)]
struct Options {
    filter: TapFilter,
    grep: Option<String>,
    out: Option<PathBuf>,
    json: bool,
    redact: bool,
    count: Option<u64>,
}

#[derive(Debug, PartialEq)]
enum Action {
    Tap(Box<Options>),
    State {
        json: bool,
    },
    Clients,
    View(PathBuf, Box<Options>),
    /// `h7 debug stats FILE`: request counts, latencies, errors and
    /// unanswered requests in a recording.
    Stats(PathBuf, Box<Options>),
    /// `h7 debug chrome FILE`: a recording as a Chrome trace.
    Chrome(PathBuf, Box<Options>),
    Help,
}

pub fn command(args: &[String]) -> ExitCode {
    let action = match parse(args) {
        Ok(action) => action,
        Err(why) => {
            eprintln!("h7 debug: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let run = match action {
        Action::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Action::View(path, options) => view(&path, &options),
        Action::Stats(path, options) => {
            crate::debug_stats::stats(&path, &options.filter, options.json)
        }
        Action::Chrome(path, options) => {
            crate::debug_chrome::convert(&path, &options.filter, options.out.as_deref())
        }
        live => live_command(live),
    };
    match run {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("h7 debug: {why}");
            ExitCode::FAILURE
        }
    }
}

fn parse(args: &[String]) -> Result<Action, String> {
    let (verb, rest) = match args.first().map(String::as_str) {
        Some("state") => ("state", &args[1..]),
        Some("clients") => ("clients", &args[1..]),
        Some("view") => ("view", &args[1..]),
        Some("stats") => ("stats", &args[1..]),
        Some("chrome") => ("chrome", &args[1..]),
        Some("help" | "-h" | "--help") => return Ok(Action::Help),
        _ => ("tap", args),
    };
    let mut options = Options::default();
    let mut file = None;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        // A value that looks like an option is a missing value: `--out
        // --redact` must not record unredacted to a file named `--redact`.
        let mut value = |name: &str| match it.next() {
            Some(next) if !next.starts_with("--") => Ok(next.clone()),
            _ => Err(format!("{name} needs a value")),
        };
        let list = |text: String| -> Vec<String> {
            text.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        };
        match arg.as_str() {
            "--session" => options.filter.sessions.extend(list(value(arg)?)),
            "--conn" => {
                for n in list(value(arg)?) {
                    let conn = n.parse().map_err(|_| format!("not a connection: {n}"))?;
                    options.filter.conns.push(conn);
                }
            }
            "--client-kind" => {
                for k in list(value(arg)?) {
                    options.filter.client_kinds.push(client_kind(&k)?);
                }
            }
            "--kind" => {
                for k in list(value(arg)?) {
                    options.filter.kinds.extend(kinds(&k)?);
                }
            }
            "--type" => options.filter.types.extend(list(value(arg)?)),
            "--grep" => options.grep = Some(value(arg)?.to_lowercase()),
            "--self" => options.filter.include_self = true,
            "--out" => options.out = Some(PathBuf::from(value(arg)?)),
            "--json" => options.json = true,
            "--redact" => options.redact = true,
            "--count" => {
                let n = value(arg)?;
                let count: u64 = n.parse().map_err(|_| format!("not a count: {n}"))?;
                if count == 0 {
                    return Err("--count must be 1 or more".into());
                }
                options.count = Some(count);
            }
            other
                if matches!(verb, "view" | "stats" | "chrome")
                    && file.is_none()
                    && !other.starts_with('-') =>
            {
                file = Some(PathBuf::from(other));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(match verb {
        "state" => Action::State { json: options.json },
        "clients" => Action::Clients,
        "view" => Action::View(file.ok_or("view needs a file")?, Box::new(options)),
        "stats" if options.grep.is_some() || options.out.is_some() || options.redact => {
            return Err("stats takes filters and --json only".into());
        }
        "stats" => Action::Stats(file.ok_or("stats needs a file")?, Box::new(options)),
        "chrome"
            if options.grep.is_some()
                || options.json
                || options.redact
                || options.count.is_some() =>
        {
            return Err("chrome takes filters and --out only".into());
        }
        "chrome" => Action::Chrome(file.ok_or("chrome needs a file")?, Box::new(options)),
        _ => Action::Tap(Box::new(options)),
    })
}

fn client_kind(name: &str) -> Result<ClientKind, String> {
    serde_json::from_value::<ClientKind>(json!(name))
        .ok()
        .filter(|k| *k != ClientKind::Other || name == "other")
        .ok_or_else(|| format!("not a client kind: {name}"))
}

fn kinds(name: &str) -> Result<Vec<TapKind>, String> {
    Ok(match name {
        "in" | "wire_in" => vec![TapKind::WireIn],
        "out" | "wire_out" => vec![TapKind::WireOut],
        "wire" => vec![TapKind::WireIn, TapKind::WireOut],
        "life" => vec![TapKind::Life],
        "log" => vec![TapKind::Log],
        "lost" => vec![TapKind::Lost],
        "claude" => vec![TapKind::ClaudeIn, TapKind::ClaudeOut, TapKind::ClaudeErr],
        "claude_in" => vec![TapKind::ClaudeIn],
        "claude_out" => vec![TapKind::ClaudeOut],
        "claude_err" => vec![TapKind::ClaudeErr],
        "plugin" => vec![TapKind::Plugin],
        "lock" => vec![TapKind::Lock],
        other => return Err(format!("not a record kind: {other}")),
    })
}

/// `h7 debug view FILE`: a recording, filtered and printed as live.
fn view(path: &Path, options: &Options) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if let Some(out) = &options.out
        && let (Ok(a), Ok(b)) = (std::fs::canonicalize(out), std::fs::canonicalize(path))
        && a == b
    {
        return Err(format!(
            "--out would write over the recording it reads ({})",
            path.display()
        ));
    }
    let mut printer = Printer::new(options, None)?;
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: TapRecord = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: not a tap record: {e}", path.display(), n + 1))?;
        if crate::debug_stats::keeps(&options.filter, &record) && !printer.show(record)? {
            break;
        }
    }
    Ok(())
}

fn live_command(action: Action) -> Result<(), String> {
    let home = transport::canonical_home(&transport::resolve_home())
        .map_err(|e| format!("no H7 home here ({e}): is H7 running?"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start: {e}"))?;
    runtime.block_on(async {
        let mut server = Link::open(&home).await?;
        match action {
            Action::State { json } => {
                let state = server.request(json!({"type":"debug.state"})).await?;
                if json {
                    println!("{state}");
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&state).unwrap_or_default()
                    );
                }
                Ok(())
            }
            Action::Clients => {
                let state = server.request(json!({"type":"debug.state"})).await?;
                print!("{}", clients_table(&state));
                Ok(())
            }
            Action::Tap(options) => tap(&mut server, &options).await,
            Action::View(..) | Action::Stats(..) | Action::Chrome(..) | Action::Help => Ok(()),
        }
    })
}

async fn tap(server: &mut Link, options: &Options) -> Result<(), String> {
    lock_tap_served(&options.filter, &server.caps)?;
    let mut printer = Printer::new(options, Some(server.conn))?;
    server
        .request(json!({"type":"debug.tap","filter":options.filter}))
        .await?;
    eprintln!(
        "h7 debug: tapping the server of {} (connection {}); Ctrl+C stops",
        server.home.display(),
        server.conn
    );
    loop {
        let Some(message) = server.next().await? else {
            eprintln!("h7 debug: the server closed the connection");
            return Ok(());
        };
        if message["type"] != "tap" {
            continue;
        }
        let record: TapRecord = serde_json::from_value(message["record"].clone())
            .map_err(|e| format!("not a tap record: {e}"))?;
        if !printer.show(record)? {
            return Ok(());
        }
    }
}

/// A server that started before lock taps existed takes `--kind lock`
/// but never sends one: say so rather than wait forever.
fn lock_tap_served(filter: &TapFilter, caps: &[Value]) -> Result<(), String> {
    if filter.wants(TapKind::Lock) && !caps.contains(&json!(h7_protocol::caps::DEBUG_LOCK)) {
        return Err("this server cannot time its locks: restart it on the updated H7".into());
    }
    Ok(())
}

/// Prints records, writes them to `--out`, counts them.
struct Printer<'a> {
    options: &'a Options,
    out: Option<io::BufWriter<File>>,
    shown: u64,
    width: Option<usize>,
    color: bool,
    me: Option<u64>,
}

impl<'a> Printer<'a> {
    fn new(options: &'a Options, me: Option<u64>) -> Result<Printer<'a>, String> {
        let out = match &options.out {
            Some(path) => {
                Some(io::BufWriter::new(File::create(path).map_err(|e| {
                    format!("cannot write {}: {e}", path.display())
                })?))
            }
            None => None,
        };
        let terminal = io::stdout().is_terminal();
        let width = terminal.then(|| {
            std::env::var("COLUMNS")
                .ok()
                .and_then(|c| c.parse().ok())
                .unwrap_or(160)
        });
        let color = terminal
            && std::env::var_os("NO_COLOR").is_none()
            && (!cfg!(windows)
                || std::env::var_os("WT_SESSION").is_some()
                || std::env::var_os("TERM").is_some());
        Ok(Printer {
            options,
            out,
            shown: 0,
            width,
            color,
            me,
        })
    }

    /// Shows one record that passed the server's filter. False once
    /// `--count` records were shown.
    fn show(&mut self, record: TapRecord) -> Result<bool, String> {
        if let Some(grep) = &self.options.grep {
            let body = record.body.to_string().to_lowercase();
            if !body.contains(grep.as_str()) && record.kind != TapKind::Lost {
                return Ok(true);
            }
        }
        let record = if self.options.redact {
            redact(record)
        } else {
            record
        };
        let text = serde_json::to_string(&record).unwrap_or_default();
        if let Some(out) = &mut self.out {
            writeln!(out, "{text}")
                .and_then(|()| out.flush())
                .map_err(|e| format!("cannot write the recording: {e}"))?;
        }
        let mut stdout = io::stdout().lock();
        let line = if self.options.json {
            text
        } else {
            pretty(&record, self.me, self.width, self.color)
        };
        // A closed pipe (`| head`) ends the command quietly.
        if writeln!(stdout, "{line}").is_err() {
            return Ok(false);
        }
        self.shown += 1;
        Ok(self.options.count.is_none_or(|n| self.shown < n))
    }
}

/// A sensitive record keeps only what names it: its type, ids and code.
fn redact(mut record: TapRecord) -> TapRecord {
    if !record.sensitive {
        return record;
    }
    let mut kept = Map::new();
    for key in ["type", "id", "session_id", "code", "ui_id", "seq", "pid"] {
        if let Some(value) = record.body.get(key) {
            kept.insert(key.into(), value.clone());
        }
    }
    if let Some(kind) = record.body.pointer("/event/kind") {
        kept.insert("event".into(), json!({ "kind": kind }));
    }
    kept.insert("redacted".into(), json!(true));
    record.body = Value::Object(kept);
    record
}

/// A plugin entry: `motion event 0.42 ms`, `git error`.
fn plugin(body: &Value) -> String {
    let name = body["plugin"].as_str().unwrap_or("?");
    let kind = body["type"].as_str().unwrap_or("?");
    let kind = kind.strip_prefix("plugin.").unwrap_or(kind);
    match body["ms"].as_f64() {
        Some(ms) => format!("{name} {kind} {ms} ms"),
        None => format!("{name} {kind}"),
    }
}

/// A lock hold: `hub.state hub.rs:429 wait 1.2 ms hold 0.035 ms`.
fn lock(body: &Value) -> String {
    let name = body["lock"].as_str().unwrap_or("?");
    let site = body["site"].as_str().unwrap_or("?");
    let site = site.rsplit('/').next().unwrap_or(site);
    let ms = |key: &str| body[key].as_u64().map_or(0.0, |ns| ns as f64 / 1e6);
    format!(
        "{name} {site} wait {} ms hold {} ms",
        round(ms("wait_ns")),
        round(ms("hold_ns"))
    )
}

/// To three decimals: a hold of a few microseconds is not 0.
fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// A line to or from `claude`: `claude 4242 stream_event {...}`.
fn claude(body: &Value) -> String {
    let line = &body["line"];
    let what = match line {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("?");
            format!("{kind} {line}")
        }
        // Redacted: only its type is left.
        Value::Null => body["type"].as_str().unwrap_or("…").to_string(),
        other => other.to_string(),
    };
    format!("claude {} {what}", body["pid"])
}

/// One line: `10:02:03.123  17 tui   s3-1    ->  session.send #4  {"text":"hi"}`.
/// The time is UTC.
fn pretty(record: &TapRecord, me: Option<u64>, width: Option<usize>, color: bool) -> String {
    let time = clock(record.ts_us);
    let who = match (record.conn, record.client_kind) {
        (Some(conn), Some(kind)) => format!("{conn} {}", kind.as_str()),
        (Some(conn), None) => format!("{conn} ?"),
        _ => "-".into(),
    };
    let who = if record.conn.is_some() && record.conn == me {
        format!("{who}*")
    } else {
        who
    };
    let session = record.session.as_deref().unwrap_or("-");
    let (mark, what) = match record.kind {
        TapKind::WireIn => ("->", wire(&record.body)),
        TapKind::WireOut => ("<-", wire(&record.body)),
        TapKind::Life => ("**", life(&record.body)),
        TapKind::Log => (
            "..",
            record.body["msg"].as_str().unwrap_or_default().to_string(),
        ),
        TapKind::Lost => (
            "!!",
            format!("lost {} records (reading too slowly)", record.body["lost"]),
        ),
        TapKind::ClaudeIn => (">>", claude(&record.body)),
        TapKind::ClaudeOut => ("<<", claude(&record.body)),
        TapKind::ClaudeErr => ("!>", claude(&record.body)),
        TapKind::Plugin => ("fn", plugin(&record.body)),
        TapKind::Lock => ("lk", lock(&record.body)),
        TapKind::Other => ("??", record.body.to_string()),
    };
    let mut line = format!("{time}  {who:<10} {session:<10} {mark}  {what}");
    if let Some(width) = width
        && line.chars().count() > width
    {
        line = line.chars().take(width.saturating_sub(1)).collect();
        line.push('…');
    }
    if !color {
        return line;
    }
    let paint = if record.body["type"] == "error" || record.kind == TapKind::Lost {
        "31"
    } else if record.kind == TapKind::Life {
        "36"
    } else if record.kind == TapKind::Log {
        "2"
    } else {
        return line;
    };
    format!("\x1b[{paint}m{line}\x1b[0m")
}

/// `type #id`, then the rest of the body as compact JSON.
fn wire(body: &Value) -> String {
    let kind = body["type"].as_str().unwrap_or("?");
    let mut head = kind.to_string();
    if let Some(id) = body.get("id").and_then(Value::as_u64) {
        head.push_str(&format!(" #{id}"));
    }
    let mut rest = body.as_object().cloned().unwrap_or_default();
    for key in ["type", "id", "session_id"] {
        rest.remove(key);
    }
    if rest.is_empty() {
        head
    } else {
        format!("{head}  {}", Value::Object(rest))
    }
}

fn life(body: &Value) -> String {
    let event = body["event"].as_str().unwrap_or("?");
    if event != "hello" {
        return event.to_string();
    }
    let d = &body["declaration"];
    let mut text = format!(
        "hello  {} {} {} {}/{} protocol {}",
        d["kind"].as_str().unwrap_or("?"),
        d["name"].as_str().unwrap_or("?"),
        d["version"].as_str().unwrap_or("?"),
        d["platform"]["os"].as_str().unwrap_or("?"),
        d["platform"]["arch"].as_str().unwrap_or("?"),
        body["protocol"],
    );
    if let Some(caps) = body["caps"].as_array().filter(|c| !c.is_empty()) {
        let caps: Vec<&str> = caps.iter().filter_map(Value::as_str).collect();
        text.push_str(&format!(" caps {}", caps.join(",")));
    }
    if let Some(was) = body["was"].as_u64() {
        text.push_str(&format!(" (was connection {was})"));
    }
    text
}

/// `HH:MM:SS.mmm`, UTC.
fn clock(ts_us: u64) -> String {
    let ms = ts_us / 1000;
    let day = ms % 86_400_000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        day / 3_600_000,
        day / 60_000 % 60,
        day / 1000 % 60,
        day % 1000
    )
}

/// `h7 debug clients`: one line per client.
fn clients_table(state: &Value) -> String {
    let mut out = String::from(
        "CONN  KIND     NAME          VERSION        PLATFORM          PROTO  THREAD\n",
    );
    for c in state["clients"].as_array().into_iter().flatten() {
        let platform = format!(
            "{}/{}",
            c["platform"]["os"].as_str().unwrap_or("?"),
            c["platform"]["arch"].as_str().unwrap_or("?")
        );
        out.push_str(&format!(
            "{:<5} {:<8} {:<13} {:<14} {:<17} {:<6} {}\n",
            c["conn"].to_string(),
            c["kind"].as_str().unwrap_or("?"),
            c["name"].as_str().unwrap_or("?"),
            c["version"].as_str().unwrap_or("?"),
            platform,
            c["protocol"].to_string(),
            c["session"].as_str().unwrap_or("-"),
        ));
    }
    out
}

pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// One connection to the server, as a `debug` client.
struct Link {
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::io::ReadHalf<Box<dyn Io>>>>,
    write: tokio::io::WriteHalf<Box<dyn Io>>,
    next_id: u64,
    /// What came while waiting for a reply.
    queue: std::collections::VecDeque<Value>,
    conn: u64,
    /// What the server granted.
    caps: Vec<Value>,
    home: PathBuf,
}

impl Link {
    async fn open(home: &Path) -> Result<Link, String> {
        let endpoint = transport::endpoint(home);
        let io = open(&endpoint)
            .await
            .map_err(|_| format!("no H7 server is running for {}", home.display()))?;
        let (read, write) = tokio::io::split(io);
        let mut link = Link {
            lines: tokio::io::BufReader::new(read).lines(),
            write,
            next_id: 1,
            queue: Default::default(),
            conn: 0,
            caps: Vec::new(),
            home: home.to_path_buf(),
        };
        // The server is up, so its key is there: reading it makes nothing.
        let key = transport::server_key(home).map_err(|e| format!("cannot read the key: {e}"))?;
        let nonce = transport::nonce().map_err(|e| format!("no random numbers: {e}"))?;
        let version = env!("CARGO_PKG_VERSION");
        let declaration = ClientDeclaration {
            kind: ClientKind::Debug,
            name: "h7-debug".into(),
            version: version.into(),
            platform: Platform {
                os: std::env::consts::OS.into(),
                arch: std::env::consts::ARCH.into(),
                runtime: Some("rust".into()),
                terminal: None,
            },
            caps: vec!["errors.v2".into(), "debug".into(), "debug.lock".into()],
            instance: nonce.clone(),
            pid: Some(std::process::id()),
            label: None,
            view: None,
        };
        let hello = json!({"type":"hello","protocol":PROTOCOL,"min_protocol":7,
            "client":"h7-debug","version":version,"nonce":nonce,"declaration":declaration});
        let reply = match link.exchange(hello).await {
            Ok(reply) => reply,
            Err(why) if why.contains("protocol") => {
                return Err(format!(
                    "this server is too old for h7 debug ({why}): update H7"
                ));
            }
            Err(why) => return Err(why),
        };
        if reply["proof"].as_str() != Some(transport::proof(&key, &nonce).as_str()) {
            return Err("the server did not prove it is this home's: not tapping".into());
        }
        let caps = reply["caps"].as_array().cloned().unwrap_or_default();
        if !caps.contains(&json!("debug")) {
            return Err("this server has no debug tap: update H7".into());
        }
        link.conn = reply["conn"].as_u64().unwrap_or(0);
        link.caps = caps;
        Ok(link)
    }

    /// Sends a request; its `result`, or the error's message.
    async fn request(&mut self, message: Value) -> Result<Value, String> {
        let reply = self.exchange(message).await?;
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Sends `message` with the next id; the reply with that id.
    async fn exchange(&mut self, mut message: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        message["id"] = json!(id);
        let mut text = message.to_string();
        text.push('\n');
        self.write
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("cannot write to the server: {e}"))?;
        loop {
            let reply = tokio::time::timeout(Duration::from_secs(30), self.read())
                .await
                .map_err(|_| "the server did not answer in 30 s".to_string())??
                .ok_or("the server closed the connection")?;
            if reply["id"] != json!(id) {
                self.queue.push_back(reply);
                continue;
            }
            if reply["type"] == "error" {
                return Err(format!(
                    "{}: {}",
                    reply["code"].as_str().unwrap_or("error"),
                    reply["message"].as_str().unwrap_or_default()
                ));
            }
            return Ok(reply);
        }
    }

    /// The next message: queued, or read. `None` once the server is gone.
    async fn next(&mut self) -> Result<Option<Value>, String> {
        match self.queue.pop_front() {
            Some(message) => Ok(Some(message)),
            None => self.read().await,
        }
    }

    async fn read(&mut self) -> Result<Option<Value>, String> {
        loop {
            match self.lines.next_line().await {
                Ok(Some(line)) if line.trim().is_empty() => continue,
                Ok(Some(line)) => {
                    return serde_json::from_str(&line)
                        .map(Some)
                        .map_err(|e| format!("the server sent something unreadable: {e}"));
                }
                Ok(None) => return Ok(None),
                Err(e) => return Err(format!("cannot read from the server: {e}")),
            }
        }
    }
}

/// Connects to the server on `endpoint`.
#[cfg(windows)]
pub(crate) async fn open(endpoint: &Path) -> io::Result<Box<dyn Io>> {
    // ERROR_PIPE_BUSY: every instance is taken for a moment, until the
    // server makes the next one. Not a missing server: try again.
    const PIPE_BUSY: i32 = 231;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
            Ok(pipe) => return Ok(Box::new(pipe)),
            Err(e)
                if e.raw_os_error() == Some(PIPE_BUSY) && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Connects to the server on `endpoint`.
#[cfg(unix)]
pub(crate) async fn open(endpoint: &Path) -> io::Result<Box<dyn Io>> {
    Ok(Box::new(tokio::net::UnixStream::connect(endpoint).await?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    fn record(kind: TapKind, body: Value) -> TapRecord {
        TapRecord {
            ts_us: 37_323_123_000,
            kind,
            conn: Some(17),
            client_kind: Some(ClientKind::Tui),
            session: body["session_id"].as_str().map(String::from),
            bytes: None,
            sensitive: true,
            body,
        }
    }

    #[test]
    fn filters_take_lists_and_aliases() {
        let Action::Tap(options) = parse(&args(
            "--session s1-2,s3-4 --conn 3 --conn 4 --client-kind tui,qa --kind wire,life \
             --type session.* --grep Hello --self --json --count 5",
        ))
        .unwrap() else {
            panic!("not a tap");
        };
        assert_eq!(options.filter.sessions, ["s1-2", "s3-4"]);
        assert_eq!(options.filter.conns, [3, 4]);
        assert_eq!(
            options.filter.client_kinds,
            [ClientKind::Tui, ClientKind::Qa]
        );
        assert_eq!(
            options.filter.kinds,
            [TapKind::WireIn, TapKind::WireOut, TapKind::Life]
        );
        assert_eq!(options.filter.types, ["session.*"]);
        assert_eq!(options.grep.as_deref(), Some("hello"));
        assert!(options.filter.include_self && options.json);
        assert_eq!(options.count, Some(5));
    }

    #[test]
    fn verbs_and_mistakes() {
        assert_eq!(
            parse(&args("state")).unwrap(),
            Action::State { json: false }
        );
        assert_eq!(
            parse(&args("state --json")).unwrap(),
            Action::State { json: true }
        );
        assert_eq!(parse(&args("clients")).unwrap(), Action::Clients);
        assert_eq!(parse(&args("--help")).unwrap(), Action::Help);
        let Action::View(file, options) = parse(&args("view t.jsonl --kind log")).unwrap() else {
            panic!("not a view");
        };
        assert_eq!(file, PathBuf::from("t.jsonl"));
        assert_eq!(options.filter.kinds, [TapKind::Log]);
        assert!(parse(&args("view")).is_err());
        assert!(parse(&args("stats")).is_err());
        assert!(parse(&args("stats t.jsonl --grep x")).is_err());
        let Action::Chrome(file, options) =
            parse(&args("chrome t.jsonl --kind wire --out t.json")).unwrap()
        else {
            panic!("not chrome");
        };
        assert_eq!(file, PathBuf::from("t.jsonl"));
        assert_eq!(options.out, Some(PathBuf::from("t.json")));
        assert!(parse(&args("chrome")).is_err());
        assert!(parse(&args("chrome t.jsonl --redact")).is_err());
        let Action::Stats(file, options) = parse(&args("stats t.jsonl --conn 3 --json")).unwrap()
        else {
            panic!("not stats");
        };
        assert_eq!(file, PathBuf::from("t.jsonl"));
        assert_eq!(options.filter.conns, [3]);
        assert!(options.json);
        assert!(parse(&args("--kind teleport")).is_err());
        assert!(parse(&args("--client-kind robot")).is_err());
        assert!(parse(&args("--conn x")).is_err());
        assert!(parse(&args("--session")).is_err());
        assert!(parse(&args("--bogus")).is_err());
        // An option where a value belongs is a missing value.
        assert_eq!(
            parse(&args("--out --redact")).unwrap_err(),
            "--out needs a value"
        );
        assert!(parse(&args("--count 0")).is_err());
    }

    #[test]
    fn claude_lines_show_only_when_asked() {
        let Action::Tap(asked) = parse(&args("--kind claude")).unwrap() else {
            panic!("not a tap");
        };
        assert_eq!(
            asked.filter.kinds,
            [TapKind::ClaudeIn, TapKind::ClaudeOut, TapKind::ClaudeErr]
        );
        let line = record(
            TapKind::ClaudeOut,
            json!({"pid": 4242, "type": "result", "line": {"type": "result", "result": "hi"}}),
        );
        let shown = pretty(&line, None, None, false);
        assert!(shown.contains("<<  claude 4242 result"), "{shown}");
        let kept = redact(line);
        assert_eq!(
            kept.body,
            json!({"type": "result", "pid": 4242, "redacted": true})
        );
        let shown = pretty(&kept, None, None, false);
        assert!(shown.ends_with("<<  claude 4242 result"), "{shown}");
        let Action::Tap(plugins) = parse(&args("--kind plugin")).unwrap() else {
            panic!("not a tap");
        };
        assert_eq!(plugins.filter.kinds, [TapKind::Plugin]);
        let ran = record(
            TapKind::Plugin,
            json!({"type": "plugin.event", "plugin": "motion", "ms": 0.42}),
        );
        assert!(pretty(&ran, None, None, false).ends_with("fn  motion event 0.42 ms"));
        let failed = record(
            TapKind::Plugin,
            json!({"type": "plugin.error", "plugin": "git"}),
        );
        assert!(pretty(&failed, None, None, false).ends_with("fn  git error"));
    }

    #[test]
    fn kind_lock_shows_each_hold_by_its_site() {
        let Action::Tap(locks) = parse(&args("--kind lock")).unwrap() else {
            panic!("not a tap");
        };
        assert_eq!(locks.filter.kinds, [TapKind::Lock]);
        let held = record(
            TapKind::Lock,
            json!({"type": "lock.held", "lock": "hub.state",
                   "site": "server/h7-server/src/hub.rs:429", "wait_ns": 1_200_000, "hold_ns": 35_000}),
        );
        let shown = pretty(&held, None, None, false);
        assert!(
            shown.ends_with("lk  hub.state hub.rs:429 wait 1.2 ms hold 0.035 ms"),
            "{shown}"
        );
        let short = record(
            TapKind::Lock,
            json!({"type": "lock.held", "lock": "hub.state",
                   "site": "server/h7-server/src/hub.rs:429", "wait_ns": 2_000, "hold_ns": 4_400}),
        );
        let shown = pretty(&short, None, None, false);
        assert!(
            shown.ends_with("lk  hub.state hub.rs:429 wait 0.002 ms hold 0.004 ms"),
            "{shown}"
        );
    }

    #[test]
    fn a_lock_tap_needs_a_server_that_serves_it() {
        let locks = TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        };
        let old = [json!("errors.v2"), json!("debug")];
        let why = lock_tap_served(&locks, &old).unwrap_err();
        assert!(why.contains("restart"), "{why}");
        assert!(lock_tap_served(&TapFilter::default(), &old).is_ok());
        let new = [json!("debug"), json!("debug.lock")];
        assert!(lock_tap_served(&locks, &new).is_ok());
    }

    #[test]
    fn view_does_not_write_over_its_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, "").unwrap();
        let options = Options {
            out: Some(path.clone()),
            ..Options::default()
        };
        assert!(view(&path, &options).unwrap_err().contains("write over"));
        assert!(path.exists());
    }

    #[test]
    fn view_file_alone_keeps_opt_in_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let held = record(
            TapKind::Lock,
            json!({"type": "lock.held", "lock": "hub.state", "site": "hub.rs:7",
                   "wait_ns": 0, "hold_ns": 10}),
        );
        let log = record(TapKind::Log, json!({"msg": "x"}));
        let said = record(TapKind::ClaudeOut, json!({"pid": 9, "line": "hi"}));
        let lines = [&held, &log, &said].map(|r| serde_json::to_string(r).unwrap());
        std::fs::write(&path, lines.join("\n")).unwrap();
        let read_back = |kinds: Vec<TapKind>| {
            let out = dir.path().join("out.jsonl");
            let options = Options {
                out: Some(out.clone()),
                filter: TapFilter {
                    kinds,
                    ..TapFilter::default()
                },
                ..Options::default()
            };
            view(&path, &options).unwrap();
            let text = std::fs::read_to_string(out).unwrap();
            text.lines()
                .map(|l| serde_json::from_str::<TapRecord>(l).unwrap().kind)
                .collect::<Vec<_>>()
        };
        // Claude's lines, the chat itself, still show only when named.
        assert_eq!(read_back(vec![]), [TapKind::Lock, TapKind::Log]);
        assert_eq!(read_back(vec![TapKind::ClaudeOut]), [TapKind::ClaudeOut]);
        // Naming other kinds still leaves them out.
        assert_eq!(read_back(vec![TapKind::Log]), [TapKind::Log]);
        // And the help says so, apart from live tapping.
        assert!(USAGE.contains("Reading a recording (view, stats,\nchrome) keeps"));
    }

    #[test]
    fn a_pretty_line_names_time_client_thread_and_message() {
        let send = record(
            TapKind::WireIn,
            json!({"type":"session.send","id":4,"session_id":"s3-1","text":"hi"}),
        );
        let line = pretty(&send, None, None, false);
        assert_eq!(
            line,
            r#"10:22:03.123  17 tui     s3-1       ->  session.send #4  {"text":"hi"}"#
        );
        let mine = pretty(&send, Some(17), None, false);
        assert!(mine.contains("17 tui*"), "{mine}");
        let cut = pretty(&send, None, Some(40), false);
        assert_eq!(cut.chars().count(), 40);
        assert!(cut.ends_with('…'));
        let painted = pretty(
            &record(TapKind::WireOut, json!({"type":"error","code":"busy"})),
            None,
            None,
            true,
        );
        assert!(painted.starts_with("\x1b[31m"), "{painted:?}");
    }

    #[test]
    fn a_hello_shows_the_declaration() {
        let hello = record(
            TapKind::Life,
            json!({"event":"hello","protocol":7,"caps":["ui.list"],"was":12,
                   "declaration":{"kind":"tui","name":"h7-tui","version":"0.3.0",
                                  "platform":{"os":"windows","arch":"x86_64"}}}),
        );
        let line = pretty(&hello, None, None, false);
        assert!(
            line.ends_with(
                "**  hello  tui h7-tui 0.3.0 windows/x86_64 protocol 7 caps ui.list (was connection 12)"
            ),
            "{line}"
        );
    }

    #[test]
    fn redact_keeps_only_names_of_sensitive_bodies() {
        let send = record(
            TapKind::WireIn,
            json!({"type":"session.send","id":4,"session_id":"s3-1","text":"secret plan"}),
        );
        let out = redact(send);
        assert_eq!(
            out.body,
            json!({"type":"session.send","id":4,"session_id":"s3-1","redacted":true})
        );
        let event = redact(record(
            TapKind::WireOut,
            json!({"type":"event","session_id":"s","seq":3,"event":{"kind":"text","text":"x"}}),
        ));
        assert_eq!(event.body["event"], json!({"kind":"text"}));
        let mut plain = record(TapKind::WireIn, json!({"type":"sessions.list","id":1}));
        plain.sensitive = false;
        assert_eq!(redact(plain.clone()), plain);
    }

    #[test]
    fn the_clock_is_utc() {
        assert_eq!(clock(0), "00:00:00.000");
        assert_eq!(clock(86_400_000_000 + 3_723_004_000), "01:02:03.004");
    }

    #[test]
    fn the_clients_table_has_one_line_each() {
        let state = json!({"clients":[{"conn":3,"kind":"tui","name":"h7-tui","version":"0.3.0",
            "platform":{"os":"linux","arch":"x86_64"},"protocol":7,"session":"s1-1"}]});
        let table = clients_table(&state);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[1].starts_with("3     tui      h7-tui"), "{table}");
        assert!(lines[1].ends_with("s1-1"), "{table}");
    }
}
