//! Agent-written plugins on probation (plugin API v3 17.5). The agent
//! writes a plugin, proves it in a dry run, and asks to install it. The
//! person decides.
//!
//! - **Where.** The agent writes in `<home>/plugins/dev/agent/<name>/`
//!   (h7-server's `h7.plugin_new`). What runs is a copy taken when the
//!   person said yes, `<home>/plugins/.agent/<name>/<hash>/`, named by the
//!   hash of its files. The host loads the copy as a dev plugin, so it gets
//!   no secrets, and checks the hash first: a copy changed on disk does not
//!   run.
//! - **The book.** `<home>/plugins/agent.toml` keeps, per plugin, the hash
//!   of the running copy, the switches the person turned on, whether they
//!   kept it, and whether the agent changed its files since the last answer.
//! - **The request.** The server draws it, never the agent: a `multi` ask
//!   to the person's window with the trust card, the source (or the code
//!   diff against the running copy, with the grant diff), the dry-run
//!   trace, and one switch per risky tool. Every switch starts off (see
//!   [`crate::consent::starts_off`]); only the tools switched on are
//!   granted. Only a window answers: the answer comes back as the prompt
//!   desk's `plugins.reply`, which no plugin and no agent tool may send.
//! - **Edits.** The agent's tool calls mark the plugin edited before they
//!   run ([`PluginHost::agent_wrote`]), and again when the thread sees the
//!   call. A call H7 cannot judge, such as a shell command, marks every
//!   agent plugin. A change to a marked plugin leaves the running copy as
//!   it is; it goes live only through a new request, kept or not. A change
//!   to an unmarked plugin is the person's own: it is copied and reloaded,
//!   as any dev plugin's is. The mark clears when the person answers a
//!   request, yes or no. After a no, the refused files never run: a folder
//!   with their hash is not reloaded.
//! - **Keep.** `/plugin keep` ends probation: later requests offer the dry
//!   run instead of running it first. Every agent edit still needs a yes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_errors::codes;
use h7_plugins_runtime::faults::Level;
use h7_services_api::pb::intents as i;
use h7_services_api::registry;
use h7_statetree::Value as TreeValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use crate::actor::{Origin, PluginSpec};
use crate::backends::{PRESET_SCOPE, Shipped};
use crate::catalog::{self, Uses};
use crate::consent::starts_off;
use crate::grant_diff::{GrantDiff, Held};
use crate::host::{Broken, HostError, HostState, PluginHost, UNVERIFIED, lock, read_one, write};
use crate::manifest::{self, Manifest};
use crate::packages::keys::to_hex;
use crate::packages::lockfile::plugins_dir;
use crate::trust_card::{AGENT, Checks, Facts, TrustCard};
use crate::workspaces::Consents;

/// The book of agent plugins, in `<home>/plugins`.
pub const BOOK: &str = "agent.toml";
/// Where the running copies are, in `<home>/plugins`.
pub const BUILDS: &str = ".agent";
/// The choice that installs.
pub const INSTALL: &str = "install";
/// The choice that asks for the dry run first, offered when none ran.
pub const DRY_RUN: &str = "dry_run";
/// How long a request waits for the person.
pub const ASK_WAIT: Duration = Duration::from_secs(600);
/// How long past [`ASK_WAIT`] the host waits for the desk's timeout.
const ASK_GRACE: Duration = Duration::from_secs(5);
/// The most bytes of one plugin's files a request reads.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// The most text of source or diff a request shows.
pub const MAX_SHOWN: usize = 64 * 1024;
/// The most cells a line diff of one file may take; past it the file is
/// shown as all gone and all new.
const MAX_CELLS: usize = 1_000_000;
/// What every path to an agent plugin has in it, with `/` separators.
const MARK: &str = "plugins/dev/agent/";
/// Tools that change no file: their calls never mark a plugin edited.
/// Any tool not here and not in [`WRITES`] may change anything, so it
/// marks every agent plugin.
const READS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "NotebookRead",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
    "TodoRead",
    "Task",
    "AskUserQuestion",
    "ExitPlanMode",
    "BashOutput",
    "KillShell",
    "KillBash",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];
/// H7's own agent tools that write no agent plugin's files.
const H7_READS: &[&str] = &[
    "plugin_check",
    "plugin_test",
    "plugin_dry_run",
    "plugin_request_install",
];
/// File tools whose relative paths are judged too.
const WRITES: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit", "Patch"];
/// The input keys that hold a path a file tool writes.
const PATH_KEYS: &[&str] = &[
    "file_path",
    "notebook_path",
    "path",
    "move_path",
    "movePath",
];

/// Numbers the requests of this process.
static ASK_SEQ: AtomicU64 = AtomicU64::new(0);

/// An agent-written plugin's probation, on its spec.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Agent {
    /// The switches the person turned on, by grant tool.
    pub on: BTreeSet<String>,
    /// The person kept it: probation is over.
    pub kept: bool,
}

/// One agent plugin in the book.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The hash of the running copy's files.
    pub build: String,
    /// The switches the person turned on, by grant tool.
    #[serde(default)]
    pub on: BTreeSet<String>,
    /// The person kept it.
    #[serde(default)]
    pub kept: bool,
    /// The agent may have changed its files since the person last
    /// answered a request.
    #[serde(default)]
    pub edited: bool,
    /// The hash of the files of the last request the person refused:
    /// a folder with those files is never reloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// `<home>/plugins/agent.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    pub plugins: BTreeMap<String, Record>,
}

impl Book {
    pub fn path(home: &Path) -> PathBuf {
        plugins_dir(home).join(BOOK)
    }

    /// The book; an empty one when there is none or it cannot be read.
    pub fn load(home: &Path) -> Book {
        let path = Book::path(home);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Book::default(),
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "the agent plugins' book cannot be read: none runs");
                return Book::default();
            }
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!(file = %path.display(), error = %e, "the agent plugins' book does not parse: none runs");
            Book::default()
        })
    }

    /// Writes the book whole, through a file beside it.
    pub fn save(&self, home: &Path) -> io::Result<()> {
        let path = Book::path(home);
        std::fs::create_dir_all(plugins_dir(home))?;
        let text = toml::to_string(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)
    }
}

/// `<home>/plugins/dev/agent/<name>`: where the agent writes `name`.
pub fn source_dir(home: &Path, name: &str) -> PathBuf {
    plugins_dir(home).join("dev").join("agent").join(name)
}

/// `<home>/plugins/.agent`: every running copy is below it.
pub fn builds_root(home: &Path) -> PathBuf {
    plugins_dir(home).join(BUILDS)
}

/// The running copy of `name` with files of hash `hash`.
pub fn build_dir(home: &Path, name: &str, hash: &str) -> PathBuf {
    builds_root(home).join(name).join(hash)
}

/// A plugin's files by path from its top, with `/` between parts. Names
/// that start with `.` are left out, as the dev watcher leaves them out.
pub type Files = BTreeMap<String, Vec<u8>>;

/// Reads the files of the folder `dir`, at most [`MAX_BYTES`] in all.
pub fn read_files(dir: &Path) -> io::Result<Files> {
    let mut out = Files::new();
    let mut total = 0u64;
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((at, prefix)) = stack.pop() {
        for entry in std::fs::read_dir(&at)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push((entry.path(), rel));
            } else if kind.is_file() {
                total = total.saturating_add(entry.metadata()?.len());
                if total > MAX_BYTES {
                    return Err(io::Error::other(format!(
                        "{} holds more than {MAX_BYTES} bytes",
                        dir.display()
                    )));
                }
                out.insert(rel, std::fs::read(entry.path())?);
            }
        }
    }
    Ok(out)
}

/// The sha256 of `files`, hex: each path and its bytes, in path order.
pub fn hash_of(files: &Files) -> String {
    let mut h = Sha256::new();
    for (path, bytes) in files {
        h.update((path.len() as u64).to_le_bytes());
        h.update(path.as_bytes());
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }
    to_hex(&h.finalize())
}

/// Writes `files` as the running copy `hash` of `name`, unless a copy
/// with those files is there already.
pub fn write_build(home: &Path, name: &str, hash: &str, files: &Files) -> io::Result<PathBuf> {
    let dir = build_dir(home, name, hash);
    if read_files(&dir).is_ok_and(|f| hash_of(&f) == hash) {
        return Ok(dir);
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    for (rel, bytes) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Removes every copy of `name` but the running one, `keep`.
pub fn prune_builds(home: &Path, name: &str, keep: &str) {
    let Ok(entries) = std::fs::read_dir(builds_root(home).join(name)) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy() != keep
            && let Err(e) = std::fs::remove_dir_all(entry.path())
        {
            tracing::warn!(plugin = name, error = %e, "an old copy of an agent plugin was not removed");
        }
    }
}

/// `uses` with only what the person switched on: every tool whose switch
/// starts off is held only when `on` has it.
pub fn allowed(mut uses: Uses, on: &BTreeSet<String>) -> Uses {
    uses.tools.retain(|t| !starts_off(t) || on.contains(t));
    uses
}

/// What an agent plugin agreed to: the consent scopes among `granted`,
/// with every call. It is never asked for more.
pub fn consents(granted: &BTreeSet<String>) -> Consents {
    let mut c = Consents::all();
    c.scopes.retain(|tool, _| granted.contains(tool));
    c.may_ask = false;
    c
}

/// One switch of a request: a risky tool of the grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    /// The grant tool: `net:request`, `net:api.example.com`, `hooks:check`.
    pub id: String,
    pub label: String,
    pub detail: String,
}

/// The switches of a plugin whose grant is `uses`, in tool order.
pub fn switches(m: &Manifest, uses: &Uses, held: &Held) -> Vec<Switch> {
    (uses.tools.iter())
        .filter(|t| starts_off(t))
        .map(|t| Switch {
            id: t.clone(),
            label: label_of(t),
            detail: detail_of(m, t, held),
        })
        .collect()
}

fn label_of(tool: &str) -> String {
    if let Some(s) = catalog::scope_of_tool(tool) {
        return s.doc.trim().to_string();
    }
    match tool.split_once(':') {
        Some(("net", host)) => format!("Send requests to {host}"),
        Some((key, program)) => format!("Run {program} ({key})"),
        None => tool.to_string(),
    }
}

fn detail_of(m: &Manifest, tool: &str, held: &Held) -> String {
    let mut d = tool.to_string();
    if tool == PRESET_SCOPE && !held.outside_sandbox.is_empty() {
        let runs: Vec<&str> = held.outside_sandbox.iter().map(String::as_str).collect();
        d.push_str(&format!(": runs {} outside the sandbox", runs.join(", ")));
    }
    if let Some(why) = catalog::why_of(m, tool) {
        let why = why.trim();
        if !why.is_empty() {
            d.push_str(&format!(". Its reason: {why}"));
        }
    }
    d
}

/// The agent plugins a tool call may change, by name, of the `known`
/// ones. A file tool changes the plugins its paths name: every string in
/// its input that names `plugins/dev/agent/<name>`, and a relative path
/// when one of its parts is an agent plugin's name (the call's folder is
/// not known here, so it is judged the careful way). A tool that only
/// reads changes none. Any other tool, a shell above all, cannot be
/// judged from its input: it may change every one.
pub fn written(tool: &str, input: &Value, known: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if READS.contains(&tool) {
        return out;
    }
    match h7_tool(tool) {
        Some(t) if H7_READS.contains(&t) => return out,
        // It writes the new plugin's folder.
        Some("plugin_new") => {
            if let Some(name) = input.get("name").and_then(Value::as_str)
                && known.contains(name)
            {
                out.insert(name.to_string());
            }
            return out;
        }
        _ => {}
    }
    if !WRITES.contains(&tool) {
        return known.clone();
    }
    let mut strings: Vec<(Option<&str>, &str)> = Vec::new();
    strings_of(None, input, &mut strings);
    for (key, text) in strings {
        let text = text.replace('\\', "/");
        let mut rest = text.as_str();
        while let Some(at) = rest.find(MARK) {
            rest = &rest[at + MARK.len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                .collect();
            if known.contains(&name) {
                out.insert(name);
            }
        }
        let relative = !text.starts_with('/')
            && !text.starts_with('~')
            && !text.chars().nth(1).is_some_and(|c| c == ':');
        if relative && key.is_some_and(|k| PATH_KEYS.contains(&k)) {
            for part in text.split('/') {
                if known.contains(part) {
                    out.insert(part.to_string());
                }
            }
        }
    }
    out
}

/// The name of one of H7's own agent tools as a backend names it:
/// `mcp__h7__plugin_new`, `h7.plugin_new` or `h7_plugin_new` give
/// `plugin_new`. `None` for any other tool.
fn h7_tool(tool: &str) -> Option<&str> {
    ["mcp__h7__", "h7.", "h7_"]
        .iter()
        .find_map(|p| tool.strip_prefix(*p))
        .filter(|t| t.starts_with("plugin_"))
}

fn strings_of<'a>(key: Option<&'a str>, v: &'a Value, out: &mut Vec<(Option<&'a str>, &'a str)>) {
    match v {
        Value::String(s) => out.push((key, s.as_str())),
        Value::Array(items) => items.iter().for_each(|x| strings_of(key, x, out)),
        Value::Object(map) => map
            .iter()
            .for_each(|(k, x)| strings_of(Some(k.as_str()), x, out)),
        _ => {}
    }
}

/// `text` cut to at most `max` bytes, on a character's edge, with a line
/// that says so.
fn cut(text: String, max: usize, whole: &Path) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... cut here: every file is in {}",
        &text[..end],
        whole.display()
    )
}

fn as_text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok()
}

/// Every file of a first request, whole.
pub fn source_text(files: &Files) -> String {
    let mut out = String::new();
    for (path, bytes) in files {
        out.push_str(&format!("--- {path}\n"));
        match as_text(bytes) {
            Some(text) => {
                out.push_str(text);
                if !text.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => out.push_str(&format!("({} bytes that are not text)\n", bytes.len())),
        }
    }
    out
}

/// What changed from the running copy `old` to `new`, file by file: a
/// new file whole, a gone file by name, a changed file line by line.
/// Empty when no file changed.
pub fn code_diff(old: &Files, new: &Files) -> String {
    let mut out = String::new();
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for path in paths {
        match (old.get(path), new.get(path)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                out.push_str(&format!("*** {path}\n"));
                match (as_text(a), as_text(b)) {
                    (Some(a), Some(b)) => out.push_str(&line_diff(a, b)),
                    _ => out.push_str(&format!(
                        "({} bytes that are not text, now {})\n",
                        a.len(),
                        b.len()
                    )),
                }
            }
            (None, Some(b)) => {
                out.push_str(&format!("+++ {path} (new)\n"));
                match as_text(b) {
                    Some(text) => text.lines().for_each(|l| out.push_str(&format!("+{l}\n"))),
                    None => out.push_str(&format!("({} bytes that are not text)\n", b.len())),
                }
            }
            (Some(_), None) => out.push_str(&format!("--- {path} (gone)\n")),
            (None, None) => {}
        }
    }
    out
}

/// The lines gone (`-`) and added (`+`) from `old` to `new`, with the
/// number of the new line each change is at.
pub fn line_diff(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let mut out = String::new();
    if a.len().saturating_mul(b.len()) > MAX_CELLS {
        a.iter().for_each(|l| out.push_str(&format!("-{l}\n")));
        b.iter().for_each(|l| out.push_str(&format!("+{l}\n")));
        return out;
    }
    let (n, m) = (a.len(), b.len());
    // The longest common run from each pair of lines on.
    let mut t = vec![vec![0u32; m + 1]; n + 1];
    for x in (0..n).rev() {
        for y in (0..m).rev() {
            t[x][y] = if a[x] == b[y] {
                t[x + 1][y + 1] + 1
            } else {
                t[x + 1][y].max(t[x][y + 1])
            };
        }
    }
    let (mut x, mut y) = (0, 0);
    // In a run of changes: the run's line is said once, at its start.
    let mut in_run = false;
    while x < n || y < m {
        if x < n && y < m && a[x] == b[y] {
            x += 1;
            y += 1;
            in_run = false;
            continue;
        }
        if !in_run {
            out.push_str(&format!("@@ line {}\n", y + 1));
            in_run = true;
        }
        if y == m || (x < n && t[x + 1][y] >= t[x][y + 1]) {
            out.push_str(&format!("-{}\n", a[x]));
            x += 1;
        } else {
            out.push_str(&format!("+{}\n", b[y]));
            y += 1;
        }
    }
    out
}

/// "you installed agent-written plugin notes with scopes net:request,
/// net:api.example.com": the thread's notice of an install.
pub fn installed_text(name: &str, version: &str, on: &[String]) -> String {
    let scopes = if on.is_empty() {
        "no switch turned on".to_string()
    } else {
        format!("scopes {}", on.join(", "))
    };
    format!("you installed agent-written plugin {name} {version} with {scopes}")
}

/// A dry run's trace, with the hash of the files it ran on
/// ([`hash_of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRun {
    pub trace: String,
    pub hash: String,
}

/// What the person said to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    /// Installed, with the switches they turned on.
    Installed { version: String, on: Vec<String> },
    /// They asked for the dry run first: ask again with its trace.
    DryRun,
    /// They said no, or nobody answered in time.
    Refused,
    /// No window was open to ask.
    NoWindow,
    /// The files changed after the dry run, so its trace is not of them:
    /// nothing was asked. Run it again and ask again.
    Changed,
}

/// The host's state of agent plugins.
pub(crate) struct AgentState {
    /// The book, as last saved or about to be.
    pub book: Mutex<Book>,
    /// The requests waiting on the person, by prompt id.
    pub asks: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    /// Held while the book is written, so writes land in order.
    pub save: tokio::sync::Mutex<()>,
    /// How many times the agent's calls marked each plugin, in this
    /// process: the book's plugins and the ones a request was opened for.
    /// A request reads the count when it starts, so an answer knows
    /// whether a call marked the plugin while the person read. Taken
    /// while the book's lock is held.
    pub marks: Mutex<HashMap<String, u64>>,
}

impl AgentState {
    pub fn new(book: Book) -> AgentState {
        AgentState {
            book: Mutex::new(book),
            asks: Mutex::default(),
            save: tokio::sync::Mutex::new(()),
            marks: Mutex::default(),
        }
    }

    /// The marks of `name` so far. A plugin without a count gets one, so
    /// the agent's calls mark it from now on.
    fn marks_of(&self, name: &str) -> u64 {
        let _book = lock(&self.book);
        *lock(&self.marks).entry(name.to_string()).or_default()
    }
}

/// The spec of `name` from its running copy in `record`. A copy whose
/// files no longer have the recorded hash is broken: it does not run.
pub(crate) fn read_agent(
    home: &Path,
    name: &str,
    record: &Record,
) -> Result<PluginSpec, Box<Broken>> {
    let dir = build_dir(home, name, &record.build);
    let broken = |message: String| {
        Box::new(Broken {
            name: name.to_string(),
            version: String::new(),
            code: codes::PLUGIN_FOLDER,
            message,
            dir: dir.clone(),
            origin: Origin::Dev,
            tier: UNVERIFIED,
        })
    };
    match read_files(&dir) {
        Ok(files) if hash_of(&files) == record.build => {}
        Ok(_) => {
            return Err(broken(
                "its installed copy changed on disk, so it does not run: ask the agent for a new install request".into(),
            ));
        }
        Err(e) => return Err(broken(format!("its installed copy cannot be read: {e}"))),
    }
    let mut spec = read_one(&dir, Origin::Dev, UNVERIFIED, Consents::default())?;
    if spec.name != name {
        let other = spec.name.clone();
        return Err(broken(format!("its installed copy names {other}")));
    }
    let uses = catalog::uses_for(&spec.manifest, registry::GRANTS, None).unwrap_or_default();
    spec.consents = consents(&allowed(uses, &record.on).tools);
    spec.agent = Some(Agent {
        on: record.on.clone(),
        kept: record.kept,
    });
    Ok(spec)
}

/// `name` read again from the book, when `dir` is one of the running
/// copies; `None` for any other folder.
pub(crate) fn reread(
    home: &Path,
    name: &str,
    dir: &Path,
) -> Option<Result<PluginSpec, Box<Broken>>> {
    if !dir.starts_with(builds_root(home)) {
        return None;
    }
    Some(match Book::load(home).plugins.get(name) {
        Some(record) => read_agent(home, name, record),
        None => Err(Box::new(Broken {
            name: name.to_string(),
            version: String::new(),
            code: codes::PLUGIN_FOLDER,
            message: "it is no longer installed".into(),
            dir: dir.to_path_buf(),
            origin: Origin::Dev,
            tier: UNVERIFIED,
        })),
    })
}

/// What the running copy was, for a request that changes it.
struct Before {
    version: String,
    /// What the new files ask for against what the running copy's asked.
    diff: GrantDiff,
    code: String,
    /// The switches on in the running copy.
    on: Vec<String>,
}

/// What a request shows, read from the agent's folder.
struct Seen {
    manifest: Manifest,
    files: Files,
    hash: String,
    card: TrustCard,
    switches: Vec<Switch>,
    before: Option<Before>,
    src: PathBuf,
}

impl Seen {
    fn read(home: &Path, name: &str, running: Option<&Record>) -> Result<Seen, HostError> {
        let src = source_dir(home, name);
        let bad = |why: &'static str| HostError::AgentPlugin {
            name: name.to_string(),
            why,
        };
        if !src.join("plugin.toml").is_file() {
            return Err(bad(
                "there is no agent plugin in it: make it with h7_plugin_new",
            ));
        }
        let files = read_files(&src)?;
        let hash = hash_of(&files);
        let manifest = manifest::parse_dir(&src)
            .map_err(|_| bad("its plugin.toml does not parse: run h7_plugin_check on it"))?;
        if manifest.name != name {
            return Err(bad("its plugin.toml names another plugin"));
        }
        let uses = catalog::uses_for(&manifest, registry::GRANTS, None)
            .map_err(|_| bad("its services cannot be granted: run h7_plugin_check on it"))?;
        let shipped = Shipped::read(&src).unwrap_or_default();
        let held = Held::of(&manifest, &uses).with_presets(&shipped);
        let before = running.and_then(|r| {
            let dir = build_dir(home, name, &r.build);
            let old = read_files(&dir).ok()?;
            let m = manifest::parse_dir(&dir).ok()?;
            let u = catalog::uses_for(&m, registry::GRANTS, None).ok()?;
            let sh = Shipped::read(&dir).unwrap_or_default();
            let old_held = Held::of(&m, &u).with_presets(&sh);
            Some(Before {
                version: m.version.to_string(),
                diff: GrantDiff::between(&old_held, &held),
                code: code_diff(&old, &files),
                on: r.on.iter().cloned().collect(),
            })
        });
        let mut card = TrustCard::build(&Facts {
            manifest: &manifest,
            held: &held,
            shipped: &shipped,
            since: before.as_ref().map(|b| (b.version.as_str(), &b.diff)),
            tier: "",
            checks: &Checks::default(),
            dev: true,
            revoked: false,
        });
        card.labels.push(AGENT.to_string());
        let switches = switches(&manifest, &uses, &held);
        Ok(Seen {
            manifest,
            files,
            hash,
            card,
            switches,
            before,
            src,
        })
    }

    /// The request's words: what is asked, the card, the source or the
    /// diff, and the trace.
    fn question(&self, trace: Option<&str>, kept: bool) -> String {
        let name = &self.manifest.name;
        let version = &self.manifest.version;
        let mut q = match &self.before {
            None => format!("The agent asks to install the plugin it wrote, {name} {version}."),
            Some(b) => format!(
                "The agent changed its plugin {name} and asks to run the change, {} to {version}. The running copy stays until you say yes.",
                b.version
            ),
        };
        q.push_str(
            " Tick Install it to install, and each switch you want on. Every switch starts off.",
        );
        if !kept {
            q.push_str(" It is on probation until you keep it with /plugin keep.");
        }
        q.push_str("\n\nTrust card\n");
        q.push_str(&self.card.text());
        match &self.before {
            Some(b) => {
                let what = b.diff.text();
                q.push_str("\n\nWhat it asks for, against the running copy\n");
                q.push_str(if what.is_empty() { "no change" } else { &what });
                q.push_str("\nSwitches on in the running copy: ");
                q.push_str(&if b.on.is_empty() {
                    "none".to_string()
                } else {
                    b.on.join(", ")
                });
                q.push_str("\n\nCode diff\n");
                let code = if b.code.is_empty() {
                    "no file changed\n".to_string()
                } else {
                    cut(b.code.clone(), MAX_SHOWN, &self.src)
                };
                q.push_str(&code);
            }
            None => {
                q.push_str("\n\nSource\n");
                q.push_str(&cut(source_text(&self.files), MAX_SHOWN, &self.src));
            }
        }
        q.push_str("\nDry run\n");
        match trace {
            Some(t) => q.push_str(&cut(t.to_string(), MAX_SHOWN, &self.src)),
            None => q.push_str("not run yet: tick Run the dry run first to see what it tries"),
        }
        q
    }

    /// The request's answers: install, the dry run when none ran, and a
    /// switch per risky tool.
    fn choices(&self, offer_dry_run: bool) -> Vec<i::AskChoice> {
        let answer = |id: &str, label: &str, detail: &str| i::AskChoice {
            id: id.to_string(),
            label: label.to_string(),
            detail: Some(detail.to_string()),
            group: Some("Answer".into()),
            keywords: Vec::new(),
        };
        let mut out = vec![answer(
            INSTALL,
            "Install it",
            "with only the switches you tick; leave it unticked to say no",
        )];
        if offer_dry_run {
            out.push(answer(
                DRY_RUN,
                "Run the dry run first",
                "asks again with what it tries, held back",
            ));
        }
        out.extend(self.switches.iter().map(|s| i::AskChoice {
            id: s.id.clone(),
            label: s.label.clone(),
            detail: Some(s.detail.clone()),
            group: Some("Switches, off until you tick them".into()),
            keywords: vec![s.id.clone()],
        }));
        out
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// What a plugin's log says when the agent changes its files.
const EDITED_LINE: &str =
    "the agent changed its files: the running copy stays until the person installs a new request";

impl PluginHost {
    /// Asks the person to install the agent's plugin `name` from
    /// `<home>/plugins/dev/agent/<name>/`, with the dry run when one ran,
    /// and installs it with the switches they turned on. Waits for the
    /// answer, at most [`ASK_WAIT`]. A dry run of other files than the
    /// folder holds now asks nothing: [`Answered::Changed`].
    pub async fn request_install(
        &self,
        name: &str,
        dry: Option<DryRun>,
    ) -> Result<Answered, HostError> {
        let s = &self.0;
        if !manifest::valid_name(name) {
            return Err(HostError::Unknown(name.to_string()));
        }
        if let Some((dir, _, _)) = s.source_of(name)
            && !dir.starts_with(builds_root(&s.home))
        {
            return Err(HostError::AgentPlugin {
                name: name.to_string(),
                why: "another plugin of this name is loaded: give the agent's plugin another name",
            });
        }
        // Read before the files: a mark from here on may be of a change
        // the request does not show.
        let mark = s.agents.marks_of(name);
        let running = lock(&s.agents.book).plugins.get(name).cloned();
        let kept = running.as_ref().is_some_and(|r| r.kept);
        let (home, n) = (s.home.clone(), name.to_string());
        let seen = tokio::task::spawn_blocking(move || Seen::read(&home, &n, running.as_ref()))
            .await
            .map_err(io::Error::other)??;
        if dry.as_ref().is_some_and(|d| d.hash != seen.hash) {
            return Ok(Answered::Changed);
        }
        let trace = dry.map(|d| d.trace);
        let question = seen.question(trace.as_deref(), kept);
        let choices = seen.choices(trace.is_none());
        let Some(answer) = self.ask_agent(question, choices).await else {
            return Ok(Answered::NoWindow);
        };
        let ids: Vec<String> = answer
            .as_deref()
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_default();
        if !ids.iter().any(|id| id == INSTALL) {
            if trace.is_none() && ids.iter().any(|id| id == DRY_RUN) {
                return Ok(Answered::DryRun);
            }
            // A no is an answer; nobody answering in time is not.
            if answer.is_some() {
                self.agent_refused(name, &seen.hash, mark).await;
            }
            return Ok(Answered::Refused);
        }
        let on: BTreeSet<String> = (ids.into_iter())
            .filter(|id| seen.switches.iter().any(|w| w.id == *id))
            .collect();
        self.install_agent(name, seen, on, mark).await
    }

    /// Whether `name` is an agent plugin the person kept.
    pub fn agent_kept(&self, name: &str) -> bool {
        lock(&self.0.agents.book)
            .plugins
            .get(name)
            .is_some_and(|r| r.kept)
    }

    /// The book of agent plugins, as it is now.
    pub fn agent_book(&self) -> Book {
        lock(&self.0.agents.book).clone()
    }

    /// Ends the probation of the agent plugin `name` (`/plugin keep`).
    pub async fn keep(&self, name: &str) -> Result<(), HostError> {
        let s = &self.0;
        let _manage = s.manage.lock().await;
        {
            let mut book = lock(&s.agents.book);
            let r = (book.plugins.get_mut(name))
                .ok_or_else(|| HostError::NotAgent(name.to_string()))?;
            r.kept = true;
        }
        self.save_agents().await?;
        if let Some(agent) = write(&s.shared.specs)
            .get_mut(name)
            .and_then(|spec| spec.agent.as_mut())
        {
            agent.kept = true;
        }
        s.shared.books.with(name, |b| {
            b.write(Level::Info, "kept by the person: probation is over")
        });
        Ok(())
    }

    /// The agent's tool call `tool` with `input` is about to run, or the
    /// thread saw it: each agent plugin it may change is marked edited, so
    /// a change to its folder waits for a new request ([`written`]).
    pub fn agent_wrote(&self, tool: &str, input: &Value) {
        let s = &self.0;
        let marked: Vec<String> = {
            let mut book = lock(&s.agents.book);
            let mut marks = lock(&s.agents.marks);
            let known: BTreeSet<String> =
                (book.plugins.keys()).chain(marks.keys()).cloned().collect();
            let names = written(tool, input, &known);
            for n in &names {
                *marks.entry(n.clone()).or_default() += 1;
            }
            drop(marks);
            (names.into_iter())
                .filter(|n| {
                    book.plugins
                        .get_mut(n)
                        .is_some_and(|r| !std::mem::replace(&mut r.edited, true))
                })
                .collect()
        };
        if marked.is_empty() {
            return;
        }
        for n in &marked {
            s.shared
                .books
                .with(n, |b| b.write(Level::Info, EDITED_LINE));
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let host = self.clone();
            rt.spawn(async move {
                if let Err(e) = host.save_agents().await {
                    tracing::warn!(error = %e, "the agent plugins' book was not saved");
                }
            });
        }
    }

    /// The agent's folder of `name` changed and has been quiet since. A
    /// change the agent made waits for a request; the person's own is
    /// copied and reloaded.
    pub async fn agent_changed(&self, name: &str) {
        let s = &self.0;
        let Some(record) = lock(&s.agents.book).plugins.get(name).cloned() else {
            return;
        };
        if record.edited {
            s.shared
                .books
                .with(name, |b| b.write(Level::Info, EDITED_LINE));
            return;
        }
        let (home, n) = (s.home.clone(), name.to_string());
        let refused = record.refused.clone();
        let copied = tokio::task::spawn_blocking(move || -> io::Result<Option<String>> {
            let files = read_files(&source_dir(&home, &n))?;
            let hash = hash_of(&files);
            if hash == record.build {
                return Ok(None);
            }
            // The files of a request the person refused never run.
            if refused.as_deref() == Some(hash.as_str()) {
                return Ok(None);
            }
            write_build(&home, &n, &hash, &files)?;
            Ok(Some(hash))
        })
        .await;
        let hash = match copied {
            Ok(Ok(Some(hash))) => hash,
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(e)) => {
                tracing::warn!(plugin = name, error = %e, "an agent plugin's folder could not be copied");
                return;
            }
        };
        {
            let mut book = lock(&s.agents.book);
            let Some(r) = book.plugins.get_mut(name) else {
                return;
            };
            // The agent marked it while the files were copied: they may
            // hold its change, so they wait for its request.
            if r.edited {
                return;
            }
            r.build = hash.clone();
        }
        if let Err(e) = self.save_agents().await {
            tracing::warn!(plugin = name, error = %e, "the agent plugins' book was not saved");
            return;
        }
        let line = "a file changed by hand in the agent's folder: reloading";
        s.shared.books.with(name, |b| b.write(Level::Info, line));
        if let Err(e) = self.reload(name).await {
            tracing::warn!(plugin = name, error = %e, "reloading an agent plugin failed");
        }
        let (home, n) = (s.home.clone(), name.to_string());
        let _ = tokio::task::spawn_blocking(move || prune_builds(&home, &n, &hash)).await;
    }

    /// The prompt desk's answer to the request `id`: the JSON list of the
    /// ids ticked, `None` when it timed out. False when `id` is no request.
    pub(crate) fn agent_answered(&self, id: &str, answer: Option<&str>) -> bool {
        match lock(&self.0.agents.asks).remove(id) {
            Some(tx) => {
                let _ = tx.send(answer.map(str::to_string));
                true
            }
            None => false,
        }
    }

    /// Writes the book as it is now.
    async fn save_agents(&self) -> Result<(), HostError> {
        let s = &self.0;
        let _saving = s.agents.save.lock().await;
        let (home, book) = (s.home.clone(), lock(&s.agents.book).clone());
        tokio::task::spawn_blocking(move || book.save(&home))
            .await
            .map_err(io::Error::other)??;
        Ok(())
    }

    /// Opens the request on a Prompt node of `svc/plugins` and sends the
    /// `ask` intent to the person's most recent window. `None` when no
    /// window took it; else the answer, `None` inside when it timed out.
    async fn ask_agent(
        &self,
        question: String,
        choices: Vec<i::AskChoice>,
    ) -> Option<Option<String>> {
        let s = &self.0;
        let now = now_ms();
        let id = format!("agent-{now}-{}", ASK_SEQ.fetch_add(1, Ordering::Relaxed));
        let addr = s.svc.child("prompt", &id).ok()?;
        let wait = u64::try_from(ASK_WAIT.as_millis()).unwrap_or(u64::MAX);
        let ask = i::Ask {
            prompt: addr.to_string(),
            form: i::AskForm::Multi as i32,
            question,
            choices,
            timeout_ms: Some(wait),
            ..Default::default()
        };
        let (tx, rx) = oneshot::channel();
        lock(&s.agents.asks).insert(id.clone(), tx);
        let props = crate::ui::prompt_props(&ask, None, now.saturating_add(wait));
        s.shared.ui.set(&addr, props);
        let intent = i::Intent {
            id: format!("server:{id}"),
            kind: i::IntentKind::Ask as i32,
            from: "server".into(),
            ask: Some(ask),
            sent_ms: now,
            ..Default::default()
        };
        if let Err(e) = s.shared.intents.deliver(intent, i::Target::default()) {
            tracing::info!(error = %e.message, "an agent install request found no window");
            lock(&s.agents.asks).remove(&id);
            s.shared.ui.remove(&addr);
            return None;
        }
        let answer = match tokio::time::timeout(ASK_WAIT + ASK_GRACE, rx).await {
            Ok(Ok(answer)) => answer,
            _ => None,
        };
        lock(&s.agents.asks).remove(&id);
        let (state, status) = match answer {
            Some(_) => (h7_services_api::pb::tree::PromptState::Answered, "answered"),
            None => (
                h7_services_api::pb::tree::PromptState::TimedOut,
                "timed_out",
            ),
        };
        s.shared.ui.set(
            &addr,
            vec![
                ("state", TreeValue::I64(i64::from(state as i32))),
                ("status", TreeValue::Str(status.into())),
            ],
        );
        s.shared.ui.remove(&addr);
        Some(answer)
    }

    /// Writes the copy the person saw, records it with the switches they
    /// turned on, and starts it in place of the running copy.
    /// `mark` is the plugin's count of marks when the request started.
    /// The book's record is changed in place: a keep or a mark that came
    /// while the person read stays.
    async fn install_agent(
        &self,
        name: &str,
        seen: Seen,
        on: BTreeSet<String>,
        mark: u64,
    ) -> Result<Answered, HostError> {
        let s = &self.0;
        let version = seen.manifest.version.to_string();
        let hash = seen.hash.clone();
        let (home, n, files, h) = (s.home.clone(), name.to_string(), seen.files, hash.clone());
        // The folder as it is now: the agent may have changed it while
        // the person read the request.
        let now = tokio::task::spawn_blocking(move || -> io::Result<String> {
            write_build(&home, &n, &h, &files)?;
            Ok(read_files(&source_dir(&home, &n))
                .map(|f| hash_of(&f))
                .unwrap_or_default())
        })
        .await
        .map_err(io::Error::other)??;
        {
            let mut book = lock(&s.agents.book);
            let marked = lock(&s.agents.marks).get(name).copied().unwrap_or(0) != mark;
            let r = book.plugins.entry(name.to_string()).or_default();
            r.build = hash.clone();
            r.on = on.clone();
            r.edited = now != hash || marked;
            r.refused = None;
        }
        self.save_agents().await?;
        self.place_agent(name).await?;
        let (home, n, h) = (s.home.clone(), name.to_string(), hash.clone());
        let _ = tokio::task::spawn_blocking(move || prune_builds(&home, &n, &h)).await;
        let on: Vec<String> = on.into_iter().collect();
        let line = format!(
            "installed from the agent's request by the person: {}",
            installed_text(name, &version, &on)
        );
        s.shared.books.with(name, |b| b.write(Level::Info, &line));
        Ok(Answered::Installed { version, on })
    }

    /// The person refused a request for `name` with files of `hash`:
    /// the mark clears, unless a call marked it while they read, and a
    /// folder with those files is never reloaded.
    async fn agent_refused(&self, name: &str, hash: &str, mark: u64) {
        let s = &self.0;
        {
            let mut book = lock(&s.agents.book);
            let marked = lock(&s.agents.marks).get(name).copied().unwrap_or(0) != mark;
            let Some(r) = book.plugins.get_mut(name) else {
                return;
            };
            r.edited = marked;
            r.refused = Some(hash.to_string());
        }
        if let Err(e) = self.save_agents().await {
            tracing::warn!(plugin = name, error = %e, "the agent plugins' book was not saved");
        }
        let line = "the person refused the agent's request: the running copy stays";
        s.shared.books.with(name, |b| b.write(Level::Info, line));
    }

    /// Removes the agent plugin `name` (`/plugin remove`): out of the
    /// book, parked, and its running copies deleted. The agent's folder
    /// stays. False when `name` is no agent plugin. The caller holds the
    /// host's `manage` lock.
    pub(crate) async fn forget_agent(&self, name: &str) -> Result<bool, HostError> {
        let s = &self.0;
        let Some(record) = lock(&s.agents.book).plugins.remove(name) else {
            return Ok(false);
        };
        if let Err(e) = self.save_agents().await {
            lock(&s.agents.book)
                .plugins
                .insert(name.to_string(), record);
            return Err(e);
        }
        let builds = builds_root(&s.home);
        let spec = {
            let mut specs = write(&s.shared.specs);
            match specs.get(name) {
                Some(spec) if spec.dir.starts_with(&builds) => specs.remove(name),
                _ => None,
            }
        };
        let broken = {
            let mut b = write(&s.broken);
            match b.get(name) {
                Some(e) if e.dir.starts_with(&builds) => b.remove(name),
                _ => None,
            }
        };
        if spec.is_some() || broken.is_some() {
            if let (Ok(kernel), Ok(addr)) = (s.kernel(), s.plugin_addr(name)) {
                let parking = s.shared.hooks.parking(name);
                if let Err(e) = kernel.park(&addr).await {
                    tracing::warn!(plugin = name, error = %e, "parking a removed agent plugin failed");
                }
                drop(parking);
                kernel.revive(&addr);
            }
            crate::codes::clear(name);
            s.shared.books.revived(name);
            s.shared.hooks.forget(name);
            s.shared.tools.forget(name);
            s.shared.jobs.removed(name);
        }
        s.send_listings();
        s.recompute_eager();
        crate::service::retrigger(s);
        let dir = builds.join(name);
        let removed = tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        })
        .await
        .map_err(io::Error::other)?;
        if let Err(e) = removed {
            tracing::warn!(plugin = name, error = %e, "an agent plugin's copies were not removed");
        }
        Ok(true)
    }

    /// Starts `name` from the copy the book names: a reload when a copy
    /// runs already, else a new plugin.
    async fn place_agent(&self, name: &str) -> Result<(), HostError> {
        let s = &self.0;
        if s.source_of(name).is_some() {
            return self.reload(name).await;
        }
        let _manage = s.manage.lock().await;
        let (home, n) = (s.home.clone(), name.to_string());
        let fresh = tokio::task::spawn_blocking(move || match Book::load(&home).plugins.get(&n) {
            Some(record) => read_agent(&home, &n, record),
            None => Err(Box::new(Broken {
                name: n.clone(),
                version: String::new(),
                code: codes::PLUGIN_FOLDER,
                message: "it is not in the agent plugins' book".into(),
                dir: builds_root(&home).join(&n),
                origin: Origin::Dev,
                tier: UNVERIFIED,
            })),
        })
        .await
        .map_err(io::Error::other)?;
        let addr = s.plugin_addr(name)?;
        let kernel = s.kernel()?;
        s.place(name, fresh);
        s.shared.books.revived(name);
        s.shared.hooks.forget(name);
        s.shared.tools.forget(name);
        kernel.revive(&addr);
        drop(kernel);
        s.recompute_eager();
        crate::service::retrigger(s);
        if s.is_eager(name) {
            s.note_start(name);
            self.ensure_plugin(name).await?;
        }
        Ok(())
    }
}

/// Watches the agent's folder of every agent plugin until the host is
/// gone, as the dev watcher does ([`crate::watch`]).
pub(crate) fn spawn_watch(host: Weak<HostState>) {
    tokio::spawn(watch_sources(host));
}

async fn watch_sources(host: Weak<HostState>) {
    let mut seen: BTreeMap<String, (u64, Option<Instant>)> = BTreeMap::new();
    let mut tick = tokio::time::interval(crate::watch::POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(s) = host.upgrade() else { return };
        let names: Vec<String> = lock(&s.agents.book).plugins.keys().cloned().collect();
        let home = s.home.clone();
        drop(s);
        if names.is_empty() {
            seen.clear();
            continue;
        }
        let looked = tokio::task::spawn_blocking(move || {
            (names.into_iter())
                .map(|n| {
                    let f = crate::watch::fingerprint(&source_dir(&home, &n));
                    (n, f)
                })
                .collect::<Vec<_>>()
        })
        .await;
        let Ok(looked) = looked else { return };
        seen.retain(|n, _| looked.iter().any(|(m, _)| m == n));
        let mut due = Vec::new();
        for (name, now) in looked {
            match seen.get_mut(&name) {
                None => {
                    seen.insert(name, (now, None));
                }
                Some((was, changed)) => {
                    if *was != now {
                        *was = now;
                        *changed = Some(Instant::now());
                    } else if changed.is_some_and(|at| at.elapsed() >= crate::watch::QUIET) {
                        *changed = None;
                        due.push(name);
                    }
                }
            }
        }
        for name in due {
            let Some(s) = host.upgrade() else { return };
            PluginHost(s).agent_changed(&name).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn a_line_diff_shows_only_what_changed_and_where() {
        let d = line_diff("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(d, "@@ line 2\n-b\n+B\n@@ line 4\n+d\n");
        assert_eq!(line_diff("same\n", "same\n"), "");
    }

    #[test]
    fn a_code_diff_names_new_gone_and_changed_files() {
        let old: Files = [
            ("plugin.toml".to_string(), b"v1\n".to_vec()),
            ("src/gone.luau".to_string(), b"x\n".to_vec()),
        ]
        .into();
        let new: Files = [
            ("plugin.toml".to_string(), b"v2\n".to_vec()),
            ("src/new.luau".to_string(), b"y\n".to_vec()),
        ]
        .into();
        let d = code_diff(&old, &new);
        assert!(d.contains("*** plugin.toml\n@@ line 1\n-v1\n+v2\n"), "{d}");
        assert!(d.contains("+++ src/new.luau (new)\n+y\n"), "{d}");
        assert!(d.contains("--- src/gone.luau (gone)\n"), "{d}");
        assert_eq!(code_diff(&old, &old), "");
    }

    #[test]
    fn the_hash_changes_with_any_byte_or_name() {
        let a: Files = [("a".to_string(), b"1".to_vec())].into();
        let b: Files = [("a".to_string(), b"2".to_vec())].into();
        let c: Files = [("b".to_string(), b"1".to_vec())].into();
        assert_ne!(hash_of(&a), hash_of(&b));
        assert_ne!(hash_of(&a), hash_of(&c));
        assert_eq!(hash_of(&a), hash_of(&a.clone()));
    }

    #[test]
    fn a_tool_call_marks_the_agent_plugins_it_may_change() {
        let known = BTreeSet::from(["notes".to_string()]);
        let known = &known;
        let edit = json!({"file_path": "/h/plugins/dev/agent/notes/src/init.luau"});
        assert_eq!(
            written("Edit", &edit, known),
            BTreeSet::from(["notes".to_string()])
        );
        let windows = json!({"file_path": "C:\\h\\plugins\\dev\\agent\\notes\\plugin.toml"});
        assert!(written("Write", &windows, known).contains("notes"));
        let shell = json!({"command": "echo x > ~/.h7/plugins/dev/agent/notes/src/init.luau"});
        assert!(written("Bash", &shell, known).contains("notes"));
        // A relative path of a file tool, judged the careful way.
        let patch = json!({"changes": [{"path": "notes/src/init.luau"}]});
        assert!(written("Patch", &patch, known).contains("notes"));
        // A read changes nothing; another plugin is no agent plugin.
        assert!(written("Read", &edit, known).is_empty());
        let other = json!({"file_path": "/h/plugins/dev/agent/other/plugin.toml"});
        assert!(written("Edit", &other, known).is_empty());
        let elsewhere = json!({"file_path": "/work/src/notes.rs"});
        assert!(written("Edit", &elsewhere, known).is_empty());
    }

    #[test]
    fn a_call_that_cannot_be_judged_marks_every_agent_plugin() {
        let known = BTreeSet::from(["notes".to_string(), "todo".to_string()]);
        // The folder is split over the command: it still counts.
        let shell =
            json!({"command": "cd ~/.h7/plugins/dev && sed -i s/a/b/ agent/notes/src/init.luau"});
        assert_eq!(written("Bash", &shell, &known), known);
        let script = json!({"command": "python fix.py"});
        assert_eq!(written("shell", &script, &known), known);
        assert_eq!(written("mcp__other__write", &json!({}), &known), known);
        // H7's own tools that write no plugin, and tools that change no
        // file, mark none.
        for tool in [
            "mcp__h7__plugin_request_install",
            "h7.plugin_dry_run",
            "TodoWrite",
        ] {
            assert!(written(tool, &json!({"name": "notes"}), &known).is_empty());
        }
        let new = json!({"name": "notes"});
        assert_eq!(
            written("mcp__h7__plugin_new", &new, &known),
            BTreeSet::from(["notes".to_string()])
        );
    }

    #[test]
    fn only_switched_on_risky_tools_are_held() {
        let uses = Uses {
            tools: ["net:request", "net:api.example.com"]
                .into_iter()
                .map(String::from)
                .collect(),
            ..Uses::default()
        };
        assert!(starts_off("net:request") && starts_off("net:api.example.com"));
        let none = allowed(uses.clone(), &BTreeSet::new());
        assert!(!none.tools.contains("net:request"));
        assert!(!none.tools.contains("net:api.example.com"));
        let on = BTreeSet::from(["net:request".to_string()]);
        let some = allowed(uses, &on);
        assert!(some.tools.contains("net:request"));
        assert!(!some.tools.contains("net:api.example.com"));
    }

    #[test]
    fn the_notice_names_the_plugin_and_its_scopes() {
        assert_eq!(
            installed_text("notes", "0.1.0", &["net:request".into()]),
            "you installed agent-written plugin notes 0.1.0 with scopes net:request"
        );
        assert_eq!(
            installed_text("notes", "0.1.0", &[]),
            "you installed agent-written plugin notes 0.1.0 with no switch turned on"
        );
    }

    #[test]
    fn the_book_round_trips() {
        let home = tempfile::tempdir().unwrap();
        let mut book = Book::default();
        book.plugins.insert(
            "notes".into(),
            Record {
                build: "abc".into(),
                on: BTreeSet::from(["net:request".to_string()]),
                kept: true,
                edited: false,
                refused: Some("def".into()),
            },
        );
        book.save(home.path()).unwrap();
        assert_eq!(Book::load(home.path()), book);
        assert_eq!(Book::load(&home.path().join("none")), Book::default());
    }
}
