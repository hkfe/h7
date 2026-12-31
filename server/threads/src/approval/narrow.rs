//! The approvals service's deny and ask rules, applied by the gate (owner
//! decision G8, 28 Dec): as 0.5's approvals plugin did, a rule whose tool
//! and pattern match a request denies it or asks the user about it, even
//! where a kept rule would have allowed it. A hook may only narrow, so an
//! `allow` rule from the service is not applied here: allowing is the
//! kept rules' job ([`super::kept`]).
//!
//! A rule is `{tool, pattern, decision, folder}` (`approvals.toml`):
//!
//! - `tool` is a tool kind (plugin API v3 14.3): `run`, `edit`, `create`,
//!   `look`, `web`, `agent`, `plan`, `mcp` or `other`, read from the call's
//!   [`ToolView`], so a rule holds on every backend. A Codex file change
//!   (`Patch`) is both an `edit` and a `create`. `<plugin>.<tool>` and
//!   `<plugin>.*` name H7 plugin tools. A name a backend gave its tool is
//!   read through one table ([`NAME_KINDS`]: `Bash(x)` as `run(x)`); any
//!   other name is a glob over the tool's name, as before, and is reported
//!   once as `h7/thread_rule_backend_bound` ([`backend_bound`]).
//! - `pattern` is a glob over the request's subjects; `*` or `**` alone
//!   matches every request of the tool. A `run` call's subjects are its
//!   `ToolView.command`, whole, then each part split at `;`, `&`, `|` and
//!   line breaks; a `look`, `edit` or `create` call's, each of its
//!   `ToolView.paths` with `\` read as `/` (and lowercased on Windows), as
//!   given and as a full path from the thread's folder; a web fetch's, the
//!   URL's host, lowercased.
//! - In a pattern, `*` is any run of characters (in a path, within one
//!   folder), `**` any run across folders, `?` one character.
//! - A Codex change whose files are not known is asked about when a file
//!   rule could have matched it, and so is any request whose rules cannot
//!   be read, or whose pattern and subject are too big to weigh
//!   ([`MAX_GLOB_CELLS`]): never passed.
//!
//! [`rules_for`](RulesSource::rules_for) gives a folder's rules, most
//! specific folder first; every deny rule is tried before any ask rule.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use h7_backend_contract::{ToolKind, ToolView};
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::approvals::Rule as ServiceRule;

use super::gate::{ApprovalHooks, GateRequest, Narrow, OfferChoice, Verdicts};
use super::rules::{H7_TOOLS, PATCH};

/// The name the gate gives this hook's answers (a denial says it).
pub const BY: &str = "approvals";

/// Where the rules come from: the approvals service's log (h7-server).
pub trait RulesSource: Send + Sync + 'static {
    /// The rules that apply in `folder`, most specific folder first;
    /// `None` when they cannot be read, and then every request is asked
    /// about (a deny rule that cannot be read must not let a kept rule
    /// allow).
    fn rules_for(&self, folder: &Path) -> BoxFuture<'static, Option<Vec<ServiceRule>>>;
}

/// The gate hook over a [`RulesSource`].
pub struct ApprovalRules {
    source: Arc<dyn RulesSource>,
    windows: bool,
    /// The backend-bound rules already reported, by label: each once.
    reported: Arc<Mutex<HashSet<String>>>,
}

impl ApprovalRules {
    pub fn new(source: Arc<dyn RulesSource>) -> ApprovalRules {
        ApprovalRules {
            source,
            windows: cfg!(windows),
            reported: Arc::default(),
        }
    }
}

impl ApprovalHooks for ApprovalRules {
    fn active(&self, _cwd: &Path) -> bool {
        true
    }

    fn decide(&self, req: GateRequest, _deadline: Duration) -> BoxFuture<'static, Verdicts> {
        let rules = self.source.rules_for(&req.cwd);
        let windows = self.windows;
        let reported = self.reported.clone();
        Box::pin(async move {
            let rules = rules.await;
            let answer = match &rules {
                Some(rules) => narrow(rules, &req.tool, &req.input, &req.cwd, windows),
                None => Narrow::Ask,
            };
            let backend_bound = {
                let mut seen = reported.lock().unwrap_or_else(|p| p.into_inner());
                // narrow() never applies allow rules, so only deny and
                // ask rules are reported.
                (rules.iter().flatten())
                    .filter(|r| r.decision == "deny" || r.decision == "ask")
                    .filter(|r| backend_bound(r))
                    .map(label)
                    .filter(|l| seen.insert(l.clone()))
                    .collect()
            };
            Verdicts {
                answers: vec![(BY.to_string(), answer, OfferChoice::default())],
                backend_bound,
                ..Verdicts::default()
            }
        })
    }
}

/// What `rules` say about a request of `tool` with `input` in `cwd`:
/// deny for the first deny rule it matches, else ask for the first ask
/// rule, else pass. `windows`: paths are read as Windows reads them.
pub fn narrow(
    rules: &[ServiceRule],
    tool: &str,
    input: &Value,
    cwd: &Path,
    windows: bool,
) -> Narrow {
    let call = Call::of(tool, input, cwd, windows);
    let pick = |decision: &str| {
        let mut unsure = None;
        for r in rules.iter().filter(|r| r.decision == decision) {
            match call.matches(r, windows) {
                Some(true) => return (Some(r), None),
                None if unsure.is_none() => unsure = Some(r),
                _ => {}
            }
        }
        (None, unsure)
    };
    let (denied, unsure_deny) = pick("deny");
    if let Some(r) = denied {
        return Narrow::Deny {
            reason: format!("matches {}", label(r)),
        };
    }
    let (asked, unsure_ask) = pick("ask");
    if asked.or(unsure_deny).or(unsure_ask).is_some() {
        return Narrow::Ask;
    }
    Narrow::Pass
}

/// A rule as the person wrote it: `Tool(pattern)`.
pub fn label(rule: &ServiceRule) -> String {
    format!("{}({})", rule.tool, rule.pattern)
}

/// The tool kinds a rule may name: `thread.ToolKind`'s values.
pub static KINDS: [&str; 9] = [
    "run", "look", "edit", "create", "web", "agent", "plan", "mcp", "other",
];

/// The one table from the names backends give their tools (Claude Code's,
/// which every backend's mapper uses) to the kinds a rule reads them as
/// (plugin API v3 14.3). A rule is read so, never rewritten.
pub static NAME_KINDS: [(&str, &[&str]); 6] = [
    ("Bash", &["run"]),
    ("PowerShell", &["run"]),
    ("Write", &["edit", "create"]),
    ("Edit", &["edit", "create"]),
    ("MultiEdit", &["edit", "create"]),
    ("Read", &["look"]),
];

/// What a rule's `tool` matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleTool {
    /// Every call of these kinds.
    Kinds(&'static [&'static str]),
    /// Calls whose tool name this glob matches.
    Name(String),
}

/// How a rule's `tool` is read: a kind, a name in [`NAME_KINDS`], a plugin
/// tool (`<plugin>.<tool>`, read as `mcp__h7__<plugin>_<tool>`), or else a
/// glob over the tool's name.
pub fn rule_tool(tool: &str) -> RuleTool {
    if let Some(kinds) = one_kind(tool) {
        return RuleTool::Kinds(kinds);
    }
    if let Some((_, kinds)) = NAME_KINDS.iter().find(|(name, _)| *name == tool) {
        return RuleTool::Kinds(*kinds);
    }
    RuleTool::Name(plugin_tool(tool).unwrap_or_else(|| tool.to_string()))
}

/// `<plugin>.<tool>` (or a glob such as `<plugin>.*`) as the name the
/// backend sees, `mcp__h7__<plugin>_<tool>`. `None` for anything else.
/// A plugin's name has no `_`, so the first `_` ends it.
pub fn plugin_tool(tool: &str) -> Option<String> {
    let (plugin, name) = tool.split_once('.')?;
    let plugin_ok = plugin.starts_with(|c: char| c.is_ascii_lowercase())
        && (plugin.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let name_ok = !name.is_empty()
        && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || b"_-*?".contains(&b));
    (plugin_ok && name_ok).then(|| format!("{H7_TOOLS}{plugin}_{name}"))
}

/// True for a rule that names a tool only one backend has: a name that is
/// not a kind, not in [`NAME_KINDS`] and not an H7 plugin tool. It keeps
/// matching that name, and the gate reports it once.
pub fn backend_bound(rule: &ServiceRule) -> bool {
    match rule_tool(&rule.tool) {
        RuleTool::Kinds(_) => false,
        RuleTool::Name(name) => !name.starts_with(H7_TOOLS) && !matches!(name.as_str(), "*" | "**"),
    }
}

/// Kind `name` as a list of one, if it is a kind.
fn one_kind(name: &str) -> Option<&'static [&'static str]> {
    let i = KINDS.iter().position(|k| *k == name)?;
    Some(&KINDS[i..=i])
}

/// A kind's name in rules.
pub(crate) fn kind_name(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Run => "run",
        ToolKind::Look => "look",
        ToolKind::Edit => "edit",
        ToolKind::Create => "create",
        ToolKind::Web => "web",
        ToolKind::Agent => "agent",
        ToolKind::Plan => "plan",
        ToolKind::Mcp => "mcp",
        ToolKind::Other => "other",
    }
}

/// Names a Codex change is checked against by a name rule.
const PATCH_AS: [&str; 4] = ["Patch", "Edit", "MultiEdit", "Write"];

/// A request as rules see it.
struct Call<'a> {
    tool: &'a str,
    /// Its kinds: a Codex change is both an edit and a create.
    kinds: &'static [&'static str],
    /// Its subjects are paths (`*` stops at `/`).
    path: bool,
    /// Its subjects are a host (patterns are read lowercased).
    web: bool,
    subjects: Vec<String>,
}

impl<'a> Call<'a> {
    fn of(tool: &'a str, input: &Value, cwd: &Path, windows: bool) -> Call<'a> {
        let view = ToolView::of(tool, input, cwd);
        let kinds = if tool == PATCH {
            &["edit", "create"][..]
        } else {
            one_kind(kind_name(view.kind)).unwrap_or(&["other"])
        };
        let mut call = Call {
            tool,
            kinds,
            path: false,
            web: false,
            subjects: Vec::new(),
        };
        match view.kind {
            ToolKind::Run => {
                if let Some(command) = &view.command {
                    call.subjects = command_subjects(command);
                }
            }
            ToolKind::Look | ToolKind::Edit | ToolKind::Create => {
                call.path = true;
                call.subjects = (view.paths.iter())
                    .flat_map(|f| with_full(f, cwd, windows))
                    .collect();
            }
            ToolKind::Web => {
                call.web = true;
                // The host with its port, and without it: a rule for a host
                // covers every port of it.
                if let Some(host) = input["url"].as_str().and_then(url_host) {
                    let bare = host_without_port(&host);
                    call.subjects.push(host.clone());
                    if bare != host {
                        call.subjects.push(bare);
                    }
                }
            }
            _ => {}
        }
        call
    }

    /// Whether `rule` matches: `None` when it may have (a Codex change
    /// whose files are not known, and a rule with a real pattern).
    fn matches(&self, rule: &ServiceRule, windows: bool) -> Option<bool> {
        let named = match rule_tool(&rule.tool) {
            RuleTool::Kinds(kinds) => Some(kinds.iter().any(|k| self.kinds.contains(k))),
            RuleTool::Name(name) if self.tool == PATCH => {
                let all: Vec<Option<bool>> =
                    PATCH_AS.iter().map(|t| glob(&name, t, false)).collect();
                if all.contains(&Some(true)) {
                    Some(true)
                } else if all.contains(&None) {
                    None
                } else {
                    Some(false)
                }
            }
            RuleTool::Name(name) => glob(&name, self.tool, false),
        };
        match named {
            Some(true) => {}
            Some(false) => return Some(false),
            None => return None,
        }
        let every = matches!(rule.pattern.trim(), "" | "*" | "**");
        if every {
            return Some(true);
        }
        let mut pattern = rule.pattern.clone();
        if self.path {
            pattern = pattern.replace('\\', "/");
            if windows {
                pattern = pattern.to_lowercase();
            }
        } else if self.web {
            pattern = pattern.to_lowercase();
        }
        let mut unknown = self.tool == PATCH && self.subjects.is_empty();
        for s in &self.subjects {
            match glob(&pattern, s, self.path) {
                Some(true) => return Some(true),
                Some(false) => {}
                // Too big to weigh: asked about, never passed.
                None => unknown = true,
            }
        }
        if unknown { None } else { Some(false) }
    }
}

/// A command, then each part of it split at `;`, `&`, `|` and line breaks.
fn command_subjects(command: &str) -> Vec<String> {
    let mut out = vec![command.to_string()];
    let parts = command
        .split([';', '&', '|', '\n', '\r'])
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != command);
    for part in parts {
        if !out.iter().any(|o| o == part) {
            out.push(part.to_string());
        }
    }
    out
}

/// A path as globs see it (`/` for `\`, any case on Windows), and also as
/// a full path from `cwd` with `.` and `..` worked out, when that differs.
fn with_full(file: &str, cwd: &Path, windows: bool) -> Vec<String> {
    let seen = |p: &str| {
        let p = p.replace('\\', "/");
        if windows { p.to_lowercase() } else { p }
    };
    let given = seen(file);
    let mut out = vec![given.clone()];
    let joined = if Path::new(file).is_absolute() || given.starts_with('/') {
        PathBuf::from(file)
    } else if cwd.as_os_str().is_empty() {
        return out;
    } else {
        cwd.join(file)
    };
    let full: PathBuf = joined.components().fold(PathBuf::new(), |mut p, c| {
        match c {
            Component::ParentDir => {
                p.pop();
            }
            Component::CurDir => {}
            other => p.push(other),
        }
        p
    });
    let full = seen(&full.to_string_lossy());
    if full != given {
        out.push(full);
    }
    out
}

/// A host without its port (`[::1]:80` keeps its brackets).
fn host_without_port(host: &str) -> String {
    if let Some(v6) = host.strip_prefix('[') {
        return v6
            .split_once(']')
            .map_or(host.to_string(), |(a, _)| format!("[{a}]"));
    }
    host.split(':').next().unwrap_or(host).to_string()
}

/// A URL's host, lowercased, with its port if it has one.
fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?.to_lowercase();
    (!host.is_empty()).then_some(host)
}

/// The most (pattern, text) positions one glob match may weigh; past it
/// the match is unknown, and the request is asked about.
pub const MAX_GLOB_CELLS: usize = 1 << 22;

/// Whether all of `text` matches glob `pat`; `None` when the pair is too
/// big to weigh ([`MAX_GLOB_CELLS`]). In a path, `*` and `?` stop at `/`,
/// and a `**/` folder also matches no folder at all. Worked out bottom up,
/// one row per pattern position, so neither time nor stack grows past
/// the table.
pub fn glob(pat: &str, text: &str, path: bool) -> Option<bool> {
    let pat: Vec<char> = pat.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (np, nt) = (pat.len(), text.len());
    if (np + 1).saturating_mul(nt + 1) > MAX_GLOB_CELLS {
        return None;
    }
    let slash = |k: usize| path && text.get(k) == Some(&'/');
    // rows[p][t]: pat[p..] matches all of text[t..].
    let mut rows = vec![vec![false; nt + 1]; np + 1];
    rows[np][nt] = true;
    for p in (0..np).rev() {
        let mut row = vec![false; nt + 1];
        match pat[p] {
            '*' if pat.get(p + 1) == Some(&'*') => {
                let rest = p + 2;
                let whole = path && (p == 0 || pat[p - 1] == '/') && pat.get(rest) == Some(&'/');
                let mut any_rest = false;
                for t in (0..=nt).rev() {
                    any_rest |= rows[rest][t];
                    row[t] = any_rest || (whole && rows[rest + 1][t]);
                }
            }
            '*' => {
                for t in (0..=nt).rev() {
                    row[t] = rows[p + 1][t] || (t < nt && !slash(t) && row[t + 1]);
                }
            }
            '?' => {
                for t in 0..nt {
                    row[t] = !slash(t) && rows[p + 1][t + 1];
                }
            }
            c => {
                for t in 0..nt {
                    row[t] = text[t] == c && rows[p + 1][t + 1];
                }
            }
        }
        rows[p] = row;
    }
    Some(rows[0][0])
}
