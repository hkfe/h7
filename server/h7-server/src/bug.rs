//! `h7 bug` (`h7-server bug`): a bug report, written to a file on this
//! machine for the user to read, scrubbed of what identifies them. Nothing
//! is sent anywhere.
//!
//! Only these sections, from an allowlist: Versions, the newest crash (or
//! `--crash <id>`), Plugins (names, versions, where from), Config keys
//! (names only, never values), and with `--with-log` the last lines of
//! `server.log`. Never chats, titles, asks, tool arguments or config
//! values. Every section goes through the core scrubber first, after the
//! H7 home's path and the values `config.toml` sets are taken out; if
//! anything fails, no report is written. The log is scrubbed whole, then
//! cut to its tail (a key's first line may be further up).
//!
//! ```text
//! h7 bug                 write a report; print its path, sections, sizes, redactions
//! h7 bug --list          the crashes on file
//! h7 bug --crash <id>    that crash instead of the newest
//! h7 bug --with-log      add the last 300 lines of server.log
//! h7 bug --out <file>    write there (default <home>/bug-reports/bug-<time>.md)
//! ```

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use h7_lua::Scrubber;

use crate::crash::{self, Crash};

/// The log's section.
const LOG: &str = "Server log";

/// Lines of `server.log` `--with-log` adds.
pub const LOG_LINES: usize = 300;
/// Backtrace lines kept from a crash.
const FRAMES: usize = 80;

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
];

#[derive(Debug, Default, PartialEq)]
pub struct BugOptions {
    pub list: bool,
    pub crash: Option<String>,
    pub with_log: bool,
    pub out: Option<PathBuf>,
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

pub const USAGE: &str = "usage: h7 bug [--list] [--crash <id>] [--with-log] [--out <file>]";

pub fn parse(args: &[String]) -> Result<BugOptions, String> {
    let mut opts = BugOptions::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => opts.list = true,
            "--with-log" => opts.with_log = true,
            "--crash" => opts.crash = Some(args.next().ok_or(USAGE)?.clone()),
            "--out" => opts.out = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            _ => return Err(USAGE.to_string()),
        }
    }
    Ok(opts)
}

/// The report's sections as found, not yet scrubbed.
pub fn collect(home: &Path, opts: &BugOptions) -> Result<Report, String> {
    let mut sections = vec![Section {
        title: "Versions",
        body: versions(home),
    }];
    let crashes = crash::all(home);
    let chosen = match &opts.crash {
        Some(id) => Some(
            crashes
                .iter()
                .find(|c| &c.id == id)
                .ok_or_else(|| format!("no crash {id} (h7 bug --list)"))?,
        ),
        None => crashes.last(),
    };
    sections.push(Section {
        title: "Crash",
        body: chosen.map_or_else(|| "none on file".to_string(), crash_text),
    });
    sections.push(Section {
        title: "Plugins",
        body: plugins(home),
    });
    sections.push(Section {
        title: "Config keys",
        body: config_keys(home),
    });
    if opts.with_log {
        // All of it: cut to its tail once scrubbed.
        sections.push(Section {
            title: LOG,
            body: std::fs::read_to_string(home.join("server.log")).unwrap_or_default(),
        });
    }
    Ok(Report {
        sections,
        redactions: BTreeMap::new(),
    })
}

fn versions(home: &Path) -> String {
    let claude = claude_version(home);
    format!(
        "h7-server {}\nprotocol {}\nclaude {claude}\nos {} {}\nterminal {}",
        env!("CARGO_PKG_VERSION"),
        h7_protocol::PROTOCOL,
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var("TERM_PROGRAM")
            .or_else(|_| std::env::var("TERM"))
            .unwrap_or_else(|_| "unknown".into()),
    )
}

/// `claude --version`, with five seconds to answer.
fn claude_version(home: &Path) -> String {
    let configured = h7_core::Config::load(home).ok().and_then(|c| c.claude);
    let program = match configured {
        Some(path) => Some(path),
        None => h7_core::run::find("claude", std::env::var_os("PATH")),
    };
    let Some(program) = program else {
        return "not found".into();
    };
    let run = h7_core::run::Run {
        cmd: "claude".into(),
        args: vec!["--version".into()],
        cwd: home.to_path_buf(),
        timeout: Duration::from_secs(5),
        input: None,
    };
    match h7_core::run::run(&program, &run) {
        Ok(out) if out.code == Some(0) && !out.stdout.trim().is_empty() => out
            .stdout
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_string(),
        Ok(_) | Err(_) => "did not answer --version".into(),
    }
}

fn crash_text(c: &Crash) -> String {
    let mut text = format!(
        "id {}\nat {}\ncomponent {:?}\nkind {:?}\nrecovered {}\nversion {}\nthread {}\nlocation {}\nmessage {}",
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

fn plugins(home: &Path) -> String {
    let path = crate::seed::plugins_dir(home).join("lock.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return "no lockfile".into();
    };
    let Ok(lock) = serde_json::from_str::<crate::seed::Lock>(&text) else {
        return "a lockfile that does not parse".into();
    };
    if lock.plugins.is_empty() {
        return "none".into();
    }
    lock.plugins
        .iter()
        .map(|(name, entry)| format!("{name} {} ({})", entry.version, entry.source))
        .collect::<Vec<_>>()
        .join("\n")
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

/// `text` without the H7 home's path (as given and resolved, either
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

/// `report` with every section scrubbed: the user names in any of them
/// (and the home's) go from all. An error: no report.
pub fn scrub(report: Report, scrubber: &Scrubber, home: &Path) -> Result<Report, String> {
    let values = config_values(home);
    let report = Report {
        sections: report
            .sections
            .into_iter()
            .map(|s| Section {
                title: s.title,
                body: take_out(&s.body, home, &values),
            })
            .collect(),
        redactions: report.redactions,
    };
    let mut names: Vec<String> = Vec::new();
    let home_text = home.to_string_lossy();
    for text in report
        .sections
        .iter()
        .map(|s| s.body.as_str())
        .chain([home_text.as_ref()])
    {
        names.extend(scrubber.names(text).map_err(|e| e.to_string())?);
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
    let mut sections = Vec::new();
    for section in report.sections {
        let mut body = scrubber
            .scrub(&section.body, &names)
            .map_err(|e| e.to_string())?;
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
        sections.push(Section {
            title: section.title,
            body,
        });
    }
    redactions.retain(|_, n| *n > 0);
    Ok(Report {
        sections,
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

fn default_out(home: &Path) -> PathBuf {
    // A crash id: the time, then what makes it unique.
    let stamp = crash::new(crash::Kind::Panic, String::new()).id;
    home.join("bug-reports").join(format!("bug-{stamp}.md"))
}

/// The whole command: `report` (already collected and scrubbed, or why
/// not) written to `out`, and what was written said on stdout.
fn write(report: Result<Report, String>, out: &Path) -> Result<String, String> {
    let report = report?;
    let text = render_markdown(&report);
    write_private(out, &text).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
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
        let counts: Vec<String> = report
            .redactions
            .iter()
            .map(|(marker, n)| format!("{n} {marker}"))
            .collect();
        said.push_str(&format!("Redacted: {}.\n", counts.join(", ")));
    }
    said.push_str("Nothing was sent. Read it before you share it.\n");
    Ok(said)
}

pub fn run(home: &Path, args: &[String]) -> ExitCode {
    let opts = match parse(args) {
        Ok(opts) => opts,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::from(2);
        }
    };
    if opts.list {
        let crashes = crash::all(home);
        if crashes.is_empty() {
            println!("No crashes on file.");
        }
        for c in crashes {
            let recovered = if c.recovered { ", recovered" } else { "" };
            println!(
                "{}  {}  {:?} {:?}{recovered}",
                c.id, c.at, c.component, c.kind
            );
        }
        return ExitCode::SUCCESS;
    }
    let out = opts.out.clone().unwrap_or_else(|| default_out(home));
    let report = collect(home, &opts).and_then(|report| {
        let scrubber = Scrubber::new().map_err(|e| e.to_string())?;
        scrub(report, &scrubber, home)
    });
    match write(report, &out) {
        Ok(said) => {
            print!("{said}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7 bug: {e}; no report was written");
            ExitCode::FAILURE
        }
    }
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
        let opts = parse(&args(&["--crash", "x", "--with-log", "--out", "r.md"])).unwrap();
        assert_eq!(opts.crash.as_deref(), Some("x"));
        assert!(opts.with_log);
        assert_eq!(opts.out, Some(PathBuf::from("r.md")));
        assert!(parse(&args(&["--crash"])).is_err());
        assert!(parse(&args(&["--with-chat", "t"])).is_err());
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
    fn a_report_that_cannot_be_made_writes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let out = temp.path().join("r.md");
        assert!(write(Err("the scrubber failed".into()), &out).is_err());
        assert!(!out.exists());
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
    fn the_home_and_config_values_are_taken_out() {
        let home = Path::new("/srv/profiles/Zorblax/.h7");
        let values = vec!["sonnet-x".to_string()];
        let text = "listening on /srv/profiles/Zorblax/.h7/server.sock, model sonnet-x";
        assert_eq!(
            take_out(text, home, &values),
            "listening on <home>/server.sock, model <config>"
        );
    }
}
