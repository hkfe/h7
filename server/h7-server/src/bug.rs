//! `h7 bug` (`h7-server bug`): a bug report, written to a file on this
//! machine for the user to read, scrubbed of what identifies them. Nothing
//! is sent anywhere. Ported from 0.5's `h7-server bug`.
//!
//! Only these sections, from an allowlist: Versions, the newest crash
//! record (or `--crash <id>`), Plugins (names, versions, where from),
//! Config keys (names only, never values), and with `--with-log` the last
//! lines of `logs/server.log`. Never chats, titles, asks, tool arguments
//! or config values. Every section goes through the scrubber
//! ([`crate::scrub`]) first, after the H7 home's path and the values
//! `config.toml` sets are taken out; if anything fails, no report is
//! written. The log is scrubbed whole (its last [`LOG_READ`] bytes), then
//! cut to its tail (a key's first line may be further up).
//!
//! `h7 bug` (clients/tui/src/bug.ts) asks the running server first and
//! hands what it said over with `--live <file>`: the server's version and
//! its clients (Live server), and, only when the person said yes in a
//! terminal, the server's replay ring, redacted (Debug records, its last
//! [`RECORDS_READ`] bytes; contract spec 8.5). Both are scrubbed as the
//! rest is. Without `--live` the report has neither. With `--issue` the
//! report is filed in public, so it never has the records.
//!
//! 0.6 writes a server panic into `server.log` (Plan 11a), not a crash
//! record: `--with-log` reports it. The records in `<home>/crashes` are
//! the TUI's (`tui-<id>.json`, clients/tui/src/crash.ts).
//!
//! ```text
//! h7 bug                 write a report; print its path, sections, sizes, redactions
//! h7 bug --list          the crashes on file
//! h7 bug --crash <id>    that crash instead of the newest
//! h7 bug --with-log      add the last 300 lines of server.log
//! h7 bug --out <file>    write there (default <home>/bug-reports/bug-<time>.md)
//! h7 bug --issue         then, asked first, file that file as a public issue
//! ```
//!
//! `--issue` only ever runs in a terminal, and asks first: it shows the
//! file and files it with `gh issue create --body-file -` only on `y`.
//! Without `gh` (or when it fails) it prints the new-issue address and
//! the file to paste. It never opens a browser.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_accounts::Shield;
use serde::Deserialize;

use crate::error::ServerError;
use crate::scrub::{ScrubError, Scrubber};

/// The log's section.
const LOG: &str = "Server log";
/// What the running server said, from `--live`.
const LIVE: &str = "Live server";
/// The replay ring's records, from `--live`.
const RECORDS: &str = "Debug records";
/// The most of the ring's records a report keeps, the newest.
pub const RECORDS_READ: usize = 4 << 20;

/// Lines of `server.log` `--with-log` adds.
pub const LOG_LINES: usize = 300;
/// The most of the log read (from its end) and scrubbed.
pub const LOG_READ: u64 = 4 << 20;
/// Backtrace lines kept from a crash.
const FRAMES: usize = 80;
/// How long a backend CLI has to print its version.
const VERSION_WAIT: Duration = Duration::from_secs(5);
/// How long `gh issue create` may take.
const GH_WAIT: Duration = Duration::from_secs(60);

/// The folder crash records are in.
pub const CRASHES: &str = "crashes";

/// The markers the scrubber leaves, counted for the summary.
const MARKERS: &[&str] = &[
    "<home>",
    "<config>",
    "~",
    "<redacted>",
    "<token>",
    "<secret>",
    "<private key>",
    "<email>",
    "<user>",
    "<id>",
    h7_accounts::FOLDER_GONE,
    h7_accounts::ACCOUNT_GONE,
];

/// Stands for what cannot be cleaned while the account names are unknown.
const NO_ACCOUNTS: &str =
    "left out: accounts.toml cannot be read, so your accounts' names in this cannot be found";

/// Why `h7 bug` wrote or filed nothing.
#[derive(Debug, thiserror::Error)]
pub enum BugError {
    #[error("no crash {0} on file (h7 bug --list); no report was written")]
    NoCrash(String),
    #[error("{0}; no report was written")]
    Scrub(#[from] ScrubError),
    #[error("cannot write {}; no report was written", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "--issue asks before filing, so it needs a terminal; nothing was filed. The report is {}",
        .0.display()
    )]
    NoTerminal(PathBuf),
    #[error("cannot ask whether to file it; nothing was filed")]
    Ask(#[source] io::Error),
    #[error("cannot read {}; nothing was filed", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BugOptions {
    pub home: Option<PathBuf>,
    pub list: bool,
    pub crash: Option<String>,
    pub with_log: bool,
    pub out: Option<PathBuf>,
    pub issue: bool,
    /// What `h7 bug` got from the running server ([`Live`]).
    pub live: Option<PathBuf>,
}

/// What `h7 bug` hands over with `--live`: lines it built from the
/// running server's answers, nothing else.
#[derive(Debug, Default, Deserialize)]
pub struct Live {
    /// The server and its clients, one line each.
    #[serde(default)]
    pub server: Vec<String>,
    /// How far back the replay ring held; unset when no records came.
    #[serde(default)]
    pub ring: Option<String>,
    /// One redacted record a line; unset when none were attached.
    #[serde(default)]
    pub records: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: &'static str,
    pub body: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub sections: Vec<Section>,
    /// How many of each marker the scrubber left.
    pub redactions: BTreeMap<&'static str, usize>,
}

/// `--live <file>` is left out: it is h7's own handoff, not the person's.
pub const USAGE: &str =
    "usage: h7 bug [--list] [--crash <id>] [--with-log] [--out <file>] [--issue] [--home <dir>]";

/// Where issues go: github.com always, whatever `GH_HOST` says.
const REPO: &str = "github.com/hkfe/h7";

/// The words after `bug`.
pub fn parse(args: &[String]) -> Result<BugOptions, ServerError> {
    let usage = || ServerError::Usage(USAGE.into());
    let mut opts = BugOptions::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => opts.list = true,
            "--with-log" => opts.with_log = true,
            "--issue" => opts.issue = true,
            "--crash" => opts.crash = Some(args.next().ok_or_else(usage)?.clone()),
            "--out" => opts.out = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            "--home" => opts.home = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            "--live" => opts.live = Some(PathBuf::from(args.next().ok_or_else(usage)?)),
            _ => return Err(usage()),
        }
    }
    Ok(opts)
}

/// A crash record (`<home>/crashes/<component>-<id>.json`), as read: the
/// fields a report shows.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Crash {
    pub id: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub component: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub recovered: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub thread: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub backtrace: Vec<String>,
}

/// Every crash record in `home`, oldest first (by id: ids start with the
/// time). Only `server-<id>.json` and `tui-<id>.json`; unreadable ones
/// are skipped.
pub fn crashes(home: &Path) -> Vec<Crash> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(home.join(CRASHES))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (component, id) = name.strip_suffix(".json")?.split_once('-')?;
            let stamped = id.len() > 16
                && id.as_bytes()[8] == b'T'
                && id[..8].bytes().all(|b| b.is_ascii_digit());
            (matches!(component, "server" | "tui") && stamped)
                .then(|| (id.to_string(), entry.path()))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .filter_map(|(_, path)| serde_json::from_slice(&std::fs::read(path).ok()?).ok())
        .collect()
}

/// The report's sections as found, not yet scrubbed. `versions` is the
/// Versions section ([`versions`]).
pub fn collect(home: &Path, opts: &BugOptions, versions: String) -> Result<Report, BugError> {
    let mut sections = vec![Section {
        title: "Versions",
        body: versions,
    }];
    let crashes = crashes(home);
    let chosen = match &opts.crash {
        Some(id) => Some(
            crashes
                .iter()
                .find(|c| &c.id == id)
                .ok_or_else(|| BugError::NoCrash(id.clone()))?,
        ),
        None => crashes.last(),
    };
    sections.push(Section {
        title: "Crash",
        body: chosen.map_or_else(
            || "none on file (a server panic is in server.log: h7 bug --with-log)".to_string(),
            crash_text,
        ),
    });
    sections.push(Section {
        title: "Plugins",
        body: plugins(home),
    });
    sections.push(Section {
        title: "Config keys",
        body: config_keys(home),
    });
    if let Some(path) = &opts.live {
        sections.extend(live_sections(path, opts.issue));
    }
    if opts.with_log {
        sections.push(Section {
            title: LOG,
            body: log_text(home),
        });
    }
    Ok(Report {
        sections,
        redactions: BTreeMap::new(),
    })
}

/// This server's version, the wire's, each backend CLI's (`--version`,
/// [`VERSION_WAIT`] each, the program `home`'s config.toml names, see
/// [`crate::programs`]), the OS and the terminal.
pub fn versions(home: &Path) -> String {
    let mut text = format!(
        "h7-server {}\nprotowire {}\n",
        env!("CARGO_PKG_VERSION"),
        h7_kernel::PROTOWIRE_VERSION,
    );
    text.push_str(&backend_versions(&crate::programs::programs(home)));
    text.push_str(&format!(
        "os {} {}\nterminal {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var("TERM_PROGRAM")
            .or_else(|_| std::env::var("TERM"))
            .unwrap_or_else(|_| "unknown".into()),
    ));
    text
}

/// One line per backend this build ships that runs a CLI: its version
/// (of the program config.toml names for it, else its own), or why there
/// is none.
fn backend_versions(programs: &BTreeMap<String, PathBuf>) -> String {
    let Ok(engines) = crate::systems::threads::engines(Arc::new(h7_warden::Vault::new()), None)
    else {
        return "backends: the manifests do not load\n".into();
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return "backends: no runtime to ask them\n".into();
    };
    let mut text = String::new();
    for engine in &engines {
        let manifest = engine.manifest();
        let Some(install) = &manifest.install else {
            continue;
        };
        let program = programs
            .get(&manifest.backend.id)
            .cloned()
            .unwrap_or_else(|| PathBuf::from(&install.program));
        let env = manifest.without_nested(&BTreeMap::new());
        let found = runtime.block_on(h7_backend_runtime::launch::detect(
            &program,
            install,
            &env,
            VERSION_WAIT,
        ));
        let said = match found {
            Ok(d) => d.version,
            Err(e) => e.to_string(),
        };
        text.push_str(&format!("{} {said}\n", manifest.backend.id));
    }
    text
}

/// The sections of what `h7 bug` got from the running server: Live
/// server, and Debug records only when they were attached. With `issue`
/// the records are left out: an issue is public, and GitHub refuses a
/// body over 65,536 characters.
fn live_sections(path: &Path, issue: bool) -> Vec<Section> {
    let unread = |e: &dyn std::fmt::Display| {
        vec![Section {
            title: LIVE,
            body: format!("what h7 bug got from the server does not read: {e}"),
        }]
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => return unread(&e),
    };
    let live = match serde_json::from_slice::<Live>(&bytes) {
        Ok(live) => live,
        Err(e) => return unread(&e),
    };
    let mut server = live.server.join("\n");
    if issue && live.records.is_some() {
        server.push_str("\ndebug records: left out, as --issue files the report in public");
        return vec![Section {
            title: LIVE,
            body: server,
        }];
    }
    let Some(records) = live.records else {
        server.push_str("\ndebug records: not attached");
        return vec![Section {
            title: LIVE,
            body: server,
        }];
    };
    // The newest records that fit, oldest of them first.
    let mut size = 0;
    let from = records
        .iter()
        .rposition(|line| {
            size += line.len() + 1;
            size > RECORDS_READ
        })
        .map_or(0, |at| at + 1);
    let kept = records.len() - from;
    let mut body = records[from..].join("\n");
    let mut said: Vec<String> = live.ring.into_iter().collect();
    if kept < records.len() {
        said.push(format!("the newest {kept} of {} records", records.len()));
    }
    if !said.is_empty() {
        server.push_str(&format!("\ndebug records: {}", said.join("; ")));
    }
    if body.is_empty() {
        body = "none".into();
    }
    vec![
        Section {
            title: LIVE,
            body: server,
        },
        Section {
            title: RECORDS,
            body,
        },
    ]
}

fn crash_text(c: &Crash) -> String {
    let mut text = format!(
        "id {}\nat {}\ncomponent {}\nkind {}\nrecovered {}\nversion {}\nthread {}\nlocation {}\nmessage {}",
        c.id,
        c.at,
        c.component,
        c.kind,
        c.recovered,
        c.version,
        c.thread.as_deref().unwrap_or("-"),
        c.location.as_deref().unwrap_or("-"),
        c.message.replace('\n', " "),
    );
    if !c.backtrace.is_empty() {
        text.push_str("\nbacktrace:");
        for line in c.backtrace.iter().take(FRAMES) {
            text.push('\n');
            text.push_str(line);
        }
    }
    text
}

/// What `plugins/lock.json` lists, then any plugin folder it does not. A
/// reserved name such as `dev` is H7's own folder, not a plugin.
fn plugins(home: &Path) -> String {
    use h7_plugins_host::manifest::RESERVED;
    use h7_plugins_host::packages::lockfile;
    let (mut lines, listed) = match lockfile::read(home) {
        Ok(lock) => {
            let lines = (lock.plugins.iter())
                .map(|(name, entry)| format!("{name} {} ({})", entry.version, entry.source))
                .collect::<Vec<_>>();
            (lines, lock.plugins)
        }
        Err(_) => (
            vec!["a lock.json that does not parse".to_string()],
            BTreeMap::new(),
        ),
    };
    let mut folders: Vec<String> = std::fs::read_dir(lockfile::plugins_dir(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && !RESERVED.contains(&name.as_str()))
        .filter(|name| !listed.contains_key(name))
        .collect();
    folders.sort();
    lines.extend(
        folders
            .into_iter()
            .map(|name| format!("{name} (a folder lock.json does not list)")),
    );
    if lines.is_empty() {
        return "none".into();
    }
    lines.join("\n")
}

/// The dotted names of the keys `config.toml` sets; never their values.
fn config_keys(home: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(home.join("config.toml")) else {
        return "no config.toml".into();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return "a config.toml that does not parse".into();
    };
    let mut keys = Vec::new();
    key_names(&table, "", &mut keys);
    if keys.is_empty() {
        return "none".into();
    }
    keys.join("\n")
}

fn key_names(table: &toml::Table, prefix: &str, out: &mut Vec<String>) {
    for (key, value) in table {
        let name = format!("{prefix}{key}");
        match value {
            toml::Value::Table(inner) => key_names(inner, &format!("{name}."), out),
            _ => out.push(name),
        }
    }
}

/// The end of `logs/server.log` (with `server.log.1` before it, so a log
/// that just rotated still has a tail): at most [`LOG_READ`] bytes, from a
/// line start.
fn log_text(home: &Path) -> String {
    let dir = home.join("logs");
    let current = read_tail(&dir.join("server.log"), LOG_READ);
    let room = LOG_READ.saturating_sub(current.len() as u64);
    let mut text = if room > 0 {
        read_tail(&dir.join("server.log.1"), room)
    } else {
        String::new()
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&current);
    if text.is_empty() {
        return "no server.log".into();
    }
    text
}

/// The last `max` bytes of `path` (none if it cannot be read), without the
/// partial line they may start in.
fn read_tail(path: &Path, max: u64) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(max);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(from)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if from == 0 {
        return text;
    }
    match text.find('\n') {
        Some(at) => text[at + 1..].to_string(),
        None => String::new(),
    }
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// The string values `config.toml` sets (model names, paths, tokens a
/// plugin keeps there): the log may repeat them.
fn config_values(home: &Path) -> Vec<String> {
    fn walk(value: &toml::Value, out: &mut Vec<String>) {
        match value {
            toml::Value::String(s) if s.chars().count() >= 3 => out.push(s.clone()),
            toml::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            toml::Value::Table(table) => table.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string(home.join("config.toml"))
        && let Ok(table) = text.parse::<toml::Table>()
    {
        table.values().for_each(|v| walk(v, &mut out));
    }
    out
}

/// `text` without the H7 home's path (as given and from `H7_HOME`, either
/// slash) and the config's values; longest first.
fn take_out(text: &str, home: &Path, values: &[String]) -> String {
    let mut homes: Vec<String> = Vec::new();
    for path in [
        Some(home.to_path_buf()),
        std::env::var_os("H7_HOME").map(PathBuf::from),
    ]
    .into_iter()
    .flatten()
    {
        let shown = path.to_string_lossy().into_owned();
        if shown.chars().count() >= 3 {
            homes.push(shown.replace('\\', "/"));
            homes.push(shown.replace('/', "\\"));
            homes.push(shown);
        }
    }
    homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
    let mut out = text.to_string();
    for h in &homes {
        out = out.replace(h.as_str(), "<home>");
    }
    let mut values = values.to_vec();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in &values {
        out = out.replace(v.as_str(), "<config>");
    }
    out
}

/// `section` without the folders, ids and names of the user's accounts.
/// While their list cannot be read, what others wrote (the log, a crash's
/// message and backtrace) is left out whole.
fn without_accounts(section: Section, shield: &Shield, known: bool) -> Section {
    let mut body = section.body;
    if !known && section.title == LOG {
        body = NO_ACCOUNTS.into();
    } else if !known && section.title == "Crash" {
        // The message is the last thing before the backtrace.
        if let Some(at) = body.find("\nmessage ") {
            body.truncate(at);
            body.push_str("\nmessage ");
            body.push_str(NO_ACCOUNTS);
        }
    }
    Section {
        title: section.title,
        body: shield.for_report(&body),
    }
}

/// `report` with every section scrubbed: the user names in any of them
/// (and the home's) go from all. An error: no report.
pub fn scrub(report: Report, scrubber: &Scrubber, home: &Path) -> Result<Report, ScrubError> {
    let values = config_values(home);
    let shield = crate::systems::logins::shield(home);
    let known = shield.readable();
    let sections: Vec<Section> = (report.sections.into_iter())
        .map(|s| without_accounts(s, &shield, known))
        .map(|s| Section {
            title: s.title,
            body: take_out(&s.body, home, &values),
        })
        .collect();
    let mut names: Vec<String> = Vec::new();
    let home_text = home.to_string_lossy();
    for text in (sections.iter().map(|s| s.body.as_str())).chain([home_text.as_ref()]) {
        names.extend(scrubber.names(text)?);
    }
    for var in ["USER", "USERNAME"] {
        if let Ok(name) = std::env::var(var)
            && name.chars().count() > 1
        {
            names.push(name);
        }
    }
    names.sort();
    names.dedup();
    let mut redactions = BTreeMap::new();
    let mut scrubbed = Vec::new();
    for section in sections {
        let mut body = scrubber.scrub(&section.body, &names)?;
        if section.title == LOG {
            body = tail(&body, LOG_LINES);
        }
        for marker in MARKERS {
            let added = body
                .matches(marker)
                .count()
                .saturating_sub(section.body.matches(marker).count());
            *redactions.entry(*marker).or_insert(0) += added;
        }
        scrubbed.push(Section {
            title: section.title,
            body,
        });
    }
    redactions.retain(|_, n| *n > 0);
    Ok(Report {
        sections: scrubbed,
        redactions,
    })
}

pub fn render_markdown(report: &Report) -> String {
    let mut out = String::from(
        "<!-- h7 bug report: written on this machine, scrubbed; read it before you share it -->\n",
    );
    for section in &report.sections {
        out.push_str(&format!("\n## {}\n\n```text\n", section.title));
        // A fence in the text would end the block early.
        out.push_str(&section.body.replace("```", "'''"));
        out.push_str("\n```\n");
    }
    out
}

/// Writes `text` as a new file only the user can read (on Unix; on
/// Windows it has its folder's access, private in the H7 home). A file
/// half written is removed.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(path)?.write_all(text.as_bytes());
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// `<home>/bug-reports/bug-<yyyymmddThhmmssZ>-<pid>.md`.
fn default_out(home: &Path) -> PathBuf {
    let now = h7_plugins_host::packages::lockfile::now_rfc3339().replace(['-', ':'], "");
    home.join("bug-reports")
        .join(format!("bug-{now}-{}.md", std::process::id()))
}

/// The report for `opts` collected, scrubbed and written to `out`: what
/// was written, to say on stdout, and the issue title. If anything fails,
/// nothing is written.
pub fn make(
    home: &Path,
    opts: &BugOptions,
    versions: String,
    out: &Path,
) -> Result<(String, String), BugError> {
    let report = collect(home, opts, versions)?;
    let report = scrub(report, &Scrubber::new()?, home)?;
    let said = write(&report, out)?;
    Ok((said, issue_title(&report)))
}

/// A scrubbed `report` written to `out`; what was written.
fn write(report: &Report, out: &Path) -> Result<String, BugError> {
    let text = render_markdown(report);
    write_private(out, &text).map_err(|source| BugError::Write {
        path: out.to_path_buf(),
        source,
    })?;
    let mut said = format!("Wrote {} ({} bytes):\n", out.display(), text.len());
    for section in &report.sections {
        said.push_str(&format!(
            "  {:<12} {} bytes\n",
            section.title,
            section.body.len()
        ));
    }
    if report.redactions.is_empty() {
        said.push_str("Nothing was redacted.\n");
    } else {
        let counts: Vec<String> = (report.redactions.iter())
            .map(|(marker, n)| format!("{n} {marker}"))
            .collect();
        said.push_str(&format!("Redacted: {}.\n", counts.join(", ")));
    }
    said.push_str("Nothing was sent. Read it before you share it.\n");
    Ok(said)
}

/// The whole command.
pub fn run(opts: BugOptions) -> Result<(), ServerError> {
    let home = crate::boot::resolve_home(opts.home.as_deref());
    if opts.list {
        let crashes = crashes(&home);
        if crashes.is_empty() {
            println!("No crashes on file.");
        }
        for c in crashes {
            let recovered = if c.recovered { ", recovered" } else { "" };
            println!("{}  {}  {} {}{recovered}", c.id, c.at, c.component, c.kind);
        }
        return Ok(());
    }
    let out = opts.out.clone().unwrap_or_else(|| default_out(&home));
    let (said, title) = make(&home, &opts, versions(&home), &out)?;
    print!("{said}");
    if !opts.issue {
        return Ok(());
    }
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    file_issue(
        &out,
        &title,
        interactive,
        &mut io::stdin().lock(),
        &mut io::stdout(),
        std::env::var_os("PATH"),
    )?;
    Ok(())
}

/// `h7 bug: <the crash's message>` (scrubbed, at most 80 characters),
/// or `h7 bug report` without a crash.
fn issue_title(report: &Report) -> String {
    let message = (report.sections.iter())
        .find(|s| s.title == "Crash")
        .and_then(|s| s.body.lines().find_map(|l| l.strip_prefix("message ")))
        .map(str::trim)
        .filter(|m| !m.is_empty());
    match message {
        Some(m) => format!("h7 bug: {}", m.chars().take(80).collect::<String>()),
        None => "h7 bug report".into(),
    }
}

/// The new-issue page, for filing by hand.
fn new_issue_url() -> String {
    // No labels in the address: without the right to label, GitHub
    // answers 404.
    format!("https://{REPO}/issues/new")
}

/// `text` safe to show in a terminal: control characters (a carriage
/// return, an escape sequence) become `?`.
fn shown(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Files the report at `out` as a public issue, if the user says yes in a
/// terminal (`interactive`). `path` is where `gh` is looked for.
fn file_issue(
    out: &Path,
    title: &str,
    interactive: bool,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    path: Option<OsString>,
) -> Result<(), BugError> {
    if !interactive {
        return Err(BugError::NoTerminal(out.to_path_buf()));
    }
    let title = shown(title);
    let ask = format!(
        "File {} as a PUBLIC issue on {REPO}, titled \"{title}\"? Read it first. [y/N] ",
        shown(&out.display().to_string())
    );
    output.write_all(ask.as_bytes()).map_err(BugError::Ask)?;
    output.flush().map_err(BugError::Ask)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(BugError::Ask)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
        let _ = writeln!(output, "Not filed.");
        return Ok(());
    }
    let by_hand = format!(
        "File it by hand at {} and paste {}.",
        new_issue_url(),
        shown(&out.display().to_string())
    );
    // The body is the file as written and shown, read once, given on
    // stdin: no path for gh to resolve elsewhere.
    let body = std::fs::read_to_string(out).map_err(|source| BugError::Read {
        path: out.to_path_buf(),
        source,
    })?;
    let Some(gh) = h7_svc_exec::find_on("gh", path.as_deref()) else {
        let _ = writeln!(output, "gh was not found. {by_hand}");
        return Ok(());
    };
    let args = [
        "issue",
        "create",
        "--repo",
        REPO,
        "--label",
        "bug-report",
        "--title",
        title.as_str(),
        "--body-file",
        "-",
    ];
    match run_gh(&gh, &args, body) {
        Ok((true, stdout, _)) => {
            let _ = writeln!(output, "Filed: {}", stdout.trim());
        }
        Ok((false, _, stderr)) => {
            let _ = writeln!(
                output,
                "gh could not file it ({}). {by_hand}",
                stderr.trim()
            );
        }
        Err(e) => {
            let _ = writeln!(output, "gh did not run ({e}). {by_hand}");
        }
    }
    Ok(())
}

/// Runs `gh` with `args` and `body` on stdin, in the temp folder, with no
/// window of its own, killed after [`GH_WAIT`]: whether it succeeded, its
/// stdout and its stderr.
fn run_gh(gh: &Path, args: &[&str], body: String) -> io::Result<(bool, String, String)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        use tokio::io::AsyncWriteExt as _;
        let mut cmd = tokio::process::Command::new(gh);
        cmd.args(args)
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        h7_backend_runtime::tree::prepare(&mut cmd);
        let mut child = cmd.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(body.as_bytes()).await?;
        }
        let done = tokio::time::timeout(GH_WAIT, child.wait_with_output())
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        Ok::<_, io::Error>((
            done.status.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        ))
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn options_are_parsed_strictly() {
        assert_eq!(parse(&[]).unwrap(), BugOptions::default());
        let opts = parse(&args(&[
            "--crash",
            "x",
            "--with-log",
            "--out",
            "r.md",
            "--issue",
            "--home",
            "h",
            "--live",
            "l.json",
        ]))
        .unwrap();
        assert_eq!(opts.live, Some(PathBuf::from("l.json")));
        assert_eq!(opts.crash.as_deref(), Some("x"));
        assert!(opts.with_log && opts.issue && !opts.list);
        assert_eq!(opts.out, Some(PathBuf::from("r.md")));
        assert_eq!(opts.home, Some(PathBuf::from("h")));
        for bad in [&["--crash"][..], &["--with-chat", "t"], &["--out"]] {
            let err = parse(&args(bad)).unwrap_err();
            assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage", "{bad:?}");
        }
    }

    #[test]
    fn the_issue_title_is_the_crash_message_cut() {
        let crash = |body: &str| Report {
            sections: vec![Section {
                title: "Crash",
                body: body.into(),
            }],
            ..Report::default()
        };
        let long = format!("id x\nmessage {}\nlocation y", "z".repeat(200));
        let title = issue_title(&crash(&long));
        assert_eq!(title, format!("h7 bug: {}", "z".repeat(80)));
        assert_eq!(issue_title(&Report::default()), "h7 bug report");
        assert_eq!(issue_title(&crash("message ")), "h7 bug report");
    }

    /// A `gh` that records its arguments and its stdin next to itself
    /// (Unix: a script).
    #[cfg(unix)]
    fn fake_gh(dir: &Path, code: i32) -> Option<OsString> {
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.join("gh");
        let script = format!(
            "#!/bin/sh\nhere=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$here/gh-args\"\ncat > \"$here/gh-body\"\necho https://github.com/hkfe/h7/issues/1\nexit {code}\n"
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Some(dir.as_os_str().to_owned())
    }

    #[test]
    fn what_is_shown_has_no_control_characters() {
        assert_eq!(shown("a\rb\u{1b}[2Kc"), "a?b?[2Kc");
        assert_eq!(new_issue_url(), "https://github.com/hkfe/h7/issues/new");
    }

    #[test]
    fn filing_needs_a_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("bug.md");
        let mut said = Vec::new();
        let mut input: &[u8] = b"y\n";
        let filed = file_issue(&out, "t", false, &mut input, &mut said, None);
        assert!(matches!(filed, Err(BugError::NoTerminal(_))));
        assert!(said.is_empty(), "nothing is asked");
        assert_eq!(input, b"y\n", "nothing is read");
    }

    #[test]
    fn anything_but_yes_files_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("bug.md");
        #[cfg(unix)]
        let path = fake_gh(temp.path(), 0);
        #[cfg(not(unix))]
        let path = Some(temp.path().as_os_str().to_owned());
        for answer in ["n\n", "\n", "", "no\n", "yy\n"] {
            let mut said = Vec::new();
            let mut input = answer.as_bytes();
            file_issue(&out, "t", true, &mut input, &mut said, path.clone()).unwrap();
            let said = String::from_utf8(said).unwrap();
            assert!(said.contains("PUBLIC issue"), "{said}");
            assert!(said.ends_with("Not filed.\n"), "{answer:?}: {said}");
            assert!(!temp.path().join("gh-args").exists(), "{answer:?}");
        }
    }

    #[test]
    fn without_gh_the_way_by_hand_is_said() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("bug.md");
        std::fs::write(&out, "report").unwrap();
        let mut said = Vec::new();
        let mut input: &[u8] = b"y\n";
        let empty = Some(temp.path().as_os_str().to_owned());
        file_issue(&out, "t", true, &mut input, &mut said, empty).unwrap();
        let said = String::from_utf8(said).unwrap();
        assert!(said.contains("gh was not found"), "{said}");
        assert!(
            said.contains("https://github.com/hkfe/h7/issues/new"),
            "{said}"
        );
        assert!(said.contains("bug.md"), "{said}");
    }

    #[cfg(unix)]
    #[test]
    fn yes_files_that_file_with_gh() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("bug.md");
        std::fs::write(&out, "report").unwrap();
        let mut said = Vec::new();
        let mut input: &[u8] = b"y\n";
        let path = fake_gh(temp.path(), 0);
        file_issue(&out, "h7 bug: boom", true, &mut input, &mut said, path).unwrap();
        let args = std::fs::read_to_string(temp.path().join("gh-args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(
            args,
            [
                "issue",
                "create",
                "--repo",
                "github.com/hkfe/h7",
                "--label",
                "bug-report",
                "--title",
                "h7 bug: boom",
                "--body-file",
                "-",
            ]
        );
        // Exactly the file shown, whatever gh's folder holds.
        let body = std::fs::read_to_string(temp.path().join("gh-body")).unwrap();
        assert_eq!(body, "report");
        let said = String::from_utf8(said).unwrap();
        assert!(
            said.contains("Filed: https://github.com/hkfe/h7/issues/1"),
            "{said}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_gh_leaves_the_way_by_hand() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("bug.md");
        let mut said = Vec::new();
        std::fs::write(&out, "report").unwrap();
        let mut input: &[u8] = b"yes\n";
        let path = fake_gh(temp.path(), 1);
        file_issue(&out, "t", true, &mut input, &mut said, path).unwrap();
        let said = String::from_utf8(said).unwrap();
        assert!(said.contains("gh could not file it"), "{said}");
        assert!(said.contains("issues/new"), "{said}");
    }

    #[test]
    fn config_keys_are_named_never_valued() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join("config.toml"),
            "claude = \"/secret/path\"\n[motion]\nreduced = true\n[plugins.x]\ntoken = \"ghp_x\"\n",
        )
        .unwrap();
        let keys = config_keys(temp.path());
        assert_eq!(keys, "claude\nmotion.reduced\nplugins.x.token");
    }

    #[test]
    fn plugins_are_the_lockfile_and_unlisted_folders() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("plugins");
        assert_eq!(plugins(temp.path()), "none");
        std::fs::create_dir_all(dir.join("stray")).unwrap();
        std::fs::create_dir_all(dir.join("git")).unwrap();
        std::fs::create_dir_all(dir.join(".staging")).unwrap();
        std::fs::write(
            dir.join("lock.json"),
            r#"{"version":2,"plugins":{"git":{"version":"1.2.0","source":"registry"}}}"#,
        )
        .unwrap();
        assert_eq!(
            plugins(temp.path()),
            "git 1.2.0 (registry)\nstray (a folder lock.json does not list)"
        );
    }

    #[test]
    fn the_newest_crash_or_the_one_asked_for_is_reported() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(CRASHES);
        std::fs::create_dir_all(&dir).unwrap();
        let record = |id: &str, message: &str| {
            let json = format!(
                r#"{{"v":1,"id":"{id}","at":"t","component":"tui","kind":"uncaught","message":"{message}"}}"#
            );
            std::fs::write(dir.join(format!("tui-{id}.json")), json).unwrap();
        };
        let old = "20261201T000000Z-000000001-0000000001-000000";
        let new = "20261227T000000Z-000000001-0000000001-000000";
        record(old, "old one");
        record(new, "new one");
        std::fs::write(dir.join("notes.json"), "{}").unwrap();
        std::fs::write(dir.join("tui-20261228T000000Z-x.json"), "{half").unwrap();
        assert_eq!(crashes(temp.path()).len(), 2);
        let crash_of = |opts: &BugOptions| {
            let report = collect(temp.path(), opts, String::new()).unwrap();
            report.sections[1].body.clone()
        };
        assert!(crash_of(&BugOptions::default()).contains("message new one"));
        let asked = BugOptions {
            crash: Some(old.into()),
            ..BugOptions::default()
        };
        assert!(crash_of(&asked).contains("message old one"));
    }

    #[test]
    fn only_allowlisted_sections_are_reported() {
        let temp = tempfile::tempdir().unwrap();
        let titles = |opts: &BugOptions| {
            let report = collect(temp.path(), opts, String::new()).unwrap();
            report.sections.iter().map(|s| s.title).collect::<Vec<_>>()
        };
        assert_eq!(
            titles(&BugOptions::default()),
            ["Versions", "Crash", "Plugins", "Config keys"]
        );
        let with_log = BugOptions {
            with_log: true,
            ..BugOptions::default()
        };
        assert_eq!(
            titles(&with_log),
            ["Versions", "Crash", "Plugins", "Config keys", LOG]
        );
    }

    #[test]
    fn what_the_server_said_is_reported_and_its_records_only_when_attached() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("live.json");
        let opts = BugOptions {
            live: Some(file.clone()),
            ..BugOptions::default()
        };
        let report = |live: serde_json::Value| {
            std::fs::write(&file, live.to_string()).unwrap();
            collect(temp.path(), &opts, String::new()).unwrap().sections
        };

        // No consent: the server's lines, no record.
        let said = report(serde_json::json!({ "server": ["h7-server 0.6.0-dev"] }));
        let titles: Vec<_> = said.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            ["Versions", "Crash", "Plugins", "Config keys", LIVE]
        );
        assert_eq!(
            said[4].body,
            "h7-server 0.6.0-dev\ndebug records: not attached"
        );

        // Consent: the records, the newest that fit.
        let records: Vec<String> = (0..3).map(|i| format!("{{\"at\":{i}}}")).collect();
        let said = report(serde_json::json!({
            "server": ["h7-server 0.6.0-dev"],
            "ring": "the replay ring holds 3 records",
            "records": records,
        }));
        assert_eq!(said[5].title, RECORDS);
        assert_eq!(said[5].body, records.join("\n"));
        assert!(
            said[4]
                .body
                .ends_with("debug records: the replay ring holds 3 records")
        );
        let big = "x".repeat(RECORDS_READ / 2);
        let said = report(serde_json::json!({ "server": [], "records": [&big, &big, "last"] }));
        assert_eq!(said[5].body, format!("{big}\nlast"));
        assert!(
            said[4].body.contains("the newest 2 of 3 records"),
            "{}",
            said[4].body
        );

        // A file that does not read is said, and nothing else.
        std::fs::write(&file, "not json").unwrap();
        let said = collect(temp.path(), &opts, String::new()).unwrap().sections;
        assert_eq!(said.len(), 5);
        assert!(
            said[4]
                .body
                .starts_with("what h7 bug got from the server does not read")
        );
    }

    #[test]
    fn an_issue_never_has_the_records_and_fits_on_github() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("live.json");
        let big = "x".repeat(RECORDS_READ / 2);
        std::fs::write(
            &file,
            serde_json::json!({
                "server": ["h7-server 0.6.0-dev"],
                "ring": "the replay ring holds 3 records",
                "records": [&big, &big, "last"],
            })
            .to_string(),
        )
        .unwrap();
        let opts = BugOptions {
            live: Some(file),
            issue: true,
            ..BugOptions::default()
        };
        let report = collect(temp.path(), &opts, String::new()).unwrap();
        assert!(report.sections.iter().all(|s| s.title != RECORDS));
        assert!(
            report.sections[4]
                .body
                .ends_with("debug records: left out, as --issue files the report in public")
        );
        assert!(render_markdown(&report).chars().count() < 65_536);
    }

    #[test]
    fn a_report_that_cannot_be_made_writes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("r.md");
        let unknown = BugOptions {
            crash: Some("nope".into()),
            ..BugOptions::default()
        };
        let made = make(temp.path(), &unknown, String::new(), &out);
        assert!(matches!(made, Err(BugError::NoCrash(_))));
        assert!(!out.exists());
        let (said, title) = make(temp.path(), &BugOptions::default(), String::new(), &out).unwrap();
        assert!(said.contains("Nothing was sent"), "{said}");
        assert_eq!(title, "h7 bug report");
        assert!(out.is_file());
        // Never over another file.
        let again = make(temp.path(), &BugOptions::default(), String::new(), &out);
        assert!(matches!(again, Err(BugError::Write { .. })));
    }

    #[test]
    fn a_fence_in_a_section_cannot_end_its_block() {
        let report = Report {
            sections: vec![Section {
                title: "Crash",
                body: "a ``` b".into(),
            }],
            redactions: BTreeMap::new(),
        };
        let text = render_markdown(&report);
        assert_eq!(text.matches("```").count(), 2);
    }

    #[test]
    fn the_log_tail_is_the_last_lines() {
        let lines: Vec<String> = (0..500).map(|i| format!("line {i}")).collect();
        let tail = tail(&lines.join("\n"), LOG_LINES);
        assert_eq!(tail.lines().count(), LOG_LINES);
        assert!(tail.ends_with("line 499"));
        assert!(tail.starts_with("line 200"));
    }

    #[test]
    fn the_log_is_read_from_a_line_start_across_a_rotation() {
        let temp = tempfile::tempdir().unwrap();
        let logs = temp.path().join("logs");
        assert_eq!(log_text(temp.path()), "no server.log");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("server.log.1"), "older a\nolder b\n").unwrap();
        std::fs::write(logs.join("server.log"), "newer c\n").unwrap();
        assert_eq!(log_text(temp.path()), "older a\nolder b\nnewer c\n");
        assert_eq!(read_tail(&logs.join("server.log.1"), 10), "older b\n");
    }

    #[test]
    fn the_home_and_config_values_are_taken_out() {
        let home = Path::new("/srv/profiles/Zorblax/.h7");
        let values = vec!["sonnet-x".to_string()];
        let text = "listening on /srv/profiles/Zorblax/.h7/server.sock, model sonnet-x";
        assert_eq!(
            take_out(text, home, &values),
            "listening on <home>/server.sock, model <config>"
        );
    }

    #[test]
    fn a_report_is_scrubbed_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::write(home.join("config.toml"), "model = \"sonnet-x\"\n").unwrap();
        std::fs::create_dir_all(home.join("logs")).unwrap();
        let token = format!("ghp_{}", "a1".repeat(18));
        let log: Vec<String> = (0..400)
            .map(|i| format!("{i} at /home/zorblax/w with {token} model sonnet-x"))
            .collect();
        std::fs::write(home.join("logs").join("server.log"), log.join("\n")).unwrap();
        let opts = BugOptions {
            with_log: true,
            ..BugOptions::default()
        };
        let report = collect(home, &opts, "h7-server 0.6.0".into()).unwrap();
        let report = scrub(report, &Scrubber::new().unwrap(), home).unwrap();
        let log = &report.sections[4].body;
        assert_eq!(log.lines().count(), LOG_LINES);
        for gone in [token.as_str(), "zorblax", "sonnet-x"] {
            assert!(!log.contains(gone), "{gone} kept");
        }
        assert!(
            log.ends_with("399 at ~/w with <token> model <config>"),
            "{log}"
        );
        assert_eq!(report.redactions.get("<token>"), Some(&LOG_LINES));
    }

    /// Spec case 70: nothing about an account is in a report, and what
    /// cannot be cleaned is not in it at all.
    #[test]
    fn a_report_names_no_account() {
        use h7_accounts::{AccountsFile, Around, NewAccount};
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(home.join("logs")).unwrap();
        std::fs::create_dir_all(home.join(CRASHES)).unwrap();
        let chosen = temp.path().join("chosen place");
        std::fs::create_dir(&chosen).unwrap();
        let file = AccountsFile::new(&home);
        let add = |name, folder| {
            file.add(&NewAccount {
                backend: "claude",
                name,
                folder,
                main: None,
                around: Around::default(),
            })
            .unwrap()
        };
        let work = add("Acme Corp", None);
        let away = add("Zorbl\u{e4}x", Some(chosen.as_path()));
        file.update(|a| a.remove(away.id.as_str())).unwrap();
        let line = |name: &str| {
            format!(
                "WARN {name} on {} in {}/projects/x.jsonl then {}/a.json by kim@example.com, id {}",
                work.id,
                work.folder.display(),
                chosen.display(),
                away.id,
            )
        };
        let log = format!("{}\n{}\n", line("Acme Corp"), line("zorbl\u{e4}x"));
        std::fs::write(home.join("logs").join("server.log"), log).unwrap();
        let crash = serde_json::json!({
            "v": 1, "id": "20261227T000000Z-000000001-0000000001-000000", "component": "tui",
            "kind": "uncaught", "message": line("ACME CORP"), "backtrace": [line("Acme Corp")],
        });
        let name = "tui-20261227T000000Z-000000001-0000000001-000000.json";
        std::fs::write(home.join(CRASHES).join(name), crash.to_string()).unwrap();
        let opts = BugOptions {
            with_log: true,
            ..BugOptions::default()
        };
        let secret_part =
            |id: &h7_accounts::AccountId| id.to_string().split('.').next_back().unwrap().to_owned();
        let gone = [
            "acme",
            "zorbl",
            &secret_part(&work.id),
            &secret_part(&away.id),
            "chosen",
            "x.jsonl",
            "kim",
            "example.com",
        ];
        let report = |out: &str| {
            let out = temp.path().join(out);
            let (_, title) = make(&home, &opts, String::new(), &out).unwrap();
            let text = std::fs::read_to_string(&out).unwrap();
            for gone in gone {
                assert!(!text.to_lowercase().contains(gone), "{gone} in {text}");
                assert!(!title.to_lowercase().contains(gone), "{gone} in {title}");
            }
            text
        };
        let text = report("a.md");
        assert!(
            text.contains("WARN <account> on claude.<account> in <account folder>"),
            "{text}"
        );
        // A damaged list: the names are unknown, so nobody's words stay.
        std::fs::write(file.path(), "version = [").unwrap();
        let text = report("b.md");
        assert_eq!(text.matches(NO_ACCOUNTS).count(), 2, "{text}");
        assert!(
            text.contains("kind uncaught") && !text.contains("WARN"),
            "{text}"
        );
    }

    #[test]
    fn the_agent_dev_folder_is_not_an_unlisted_plugin() {
        let temp = tempfile::tempdir().unwrap();
        let x = temp.path().join("plugins/dev/agent/x");
        std::fs::create_dir_all(&x).unwrap();
        std::fs::write(x.join("plugin.toml"), "").unwrap();
        std::fs::create_dir_all(temp.path().join("plugins/stray")).unwrap();
        assert_eq!(
            plugins(temp.path()),
            "stray (a folder lock.json does not list)"
        );
    }
}
