//! The approvals service's deny and ask rules, applied by the gate (owner
//! decision G8, 28 Dec): as 0.5's approvals plugin did, a rule whose tool
//! and pattern match a request denies it or asks the user about it, even
//! where a kept rule would have allowed it. A hook may only narrow, so an
//! `allow` rule from the service is not applied here: allowing is the
//! kept rules' job ([`super::kept`]).
//!
//! A rule is `{tool, pattern, decision, folder}` (`approvals.toml`):
//!
//! - `tool` is a glob over the tool's name (`Bash`, `mcp__h7__*`). A Codex
//!   file change (`Patch`) is matched by Patch, Edit, MultiEdit and Write
//!   rules.
//! - `pattern` is a glob over the request's subjects; `*` or `**` alone
//!   matches every request of the tool. A command's subjects are the whole
//!   command, then each part split at `;`, `&`, `|` and line breaks; a file
//!   tool's, its path with `\` read as `/` (and lowercased on Windows), as
//!   given and as a full path from the thread's folder; a web fetch's, the
//!   URL's host, lowercased.
//! - In a pattern, `*` is any run of characters (in a path, within one
//!   folder), `**` any run across folders, `?` one character.
//! - A Codex change whose files are not known is asked about when a file
//!   rule could have matched it.
//!
//! [`rules_for`](RulesSource::rules_for) gives a folder's rules, most
//! specific folder first; every deny rule is tried before any ask rule.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use h7_kernel::store::BoxFuture;
use h7_services_api::pb::approvals::Rule as ServiceRule;

use super::gate::{ApprovalHooks, GateRequest, Narrow, OfferChoice, Verdicts};
use super::rules::PATCH;

/// The name the gate gives this hook's answers (a denial says it).
pub const BY: &str = "approvals";

/// Where the rules come from: the approvals service's log (server-06).
pub trait RulesSource: Send + Sync + 'static {
    /// The rules that apply in `folder`, most specific folder first. An
    /// error is no rules: the gate still asks or allows as without them.
    fn rules_for(&self, folder: &Path) -> BoxFuture<'static, Vec<ServiceRule>>;
}

/// The gate hook over a [`RulesSource`].
pub struct ApprovalRules {
    source: Arc<dyn RulesSource>,
    windows: bool,
}

impl ApprovalRules {
    pub fn new(source: Arc<dyn RulesSource>) -> ApprovalRules {
        ApprovalRules {
            source,
            windows: cfg!(windows),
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
        Box::pin(async move {
            let rules = rules.await;
            let answer = narrow(&rules, &req.tool, &req.input, &req.cwd, windows);
            Verdicts {
                answers: vec![(BY.to_string(), answer, OfferChoice::default())],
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

/// Tools whose rules a Codex change is checked against.
const PATCH_AS: [&str; 4] = ["Patch", "Edit", "MultiEdit", "Write"];
const SHELLS: [&str; 2] = ["Bash", "PowerShell"];
const FILE_TOOLS: [&str; 5] = ["Read", "Edit", "MultiEdit", "Write", "NotebookEdit"];

/// A request as rules see it.
struct Call<'a> {
    tool: &'a str,
    /// Its subjects are paths (`*` stops at `/`).
    path: bool,
    /// Its subjects are a host (patterns are read lowercased).
    web: bool,
    subjects: Vec<String>,
}

impl<'a> Call<'a> {
    fn of(tool: &'a str, input: &Value, cwd: &Path, windows: bool) -> Call<'a> {
        let text = |key: &str| input[key].as_str().map(str::to_string);
        let mut call = Call {
            tool,
            path: false,
            web: false,
            subjects: Vec::new(),
        };
        if SHELLS.contains(&tool) {
            if let Some(command) = text("command") {
                call.subjects = command_subjects(&command);
            }
        } else if tool == PATCH {
            call.path = true;
            call.subjects = patch_files(input)
                .iter()
                .flat_map(|f| with_full(f, cwd, windows))
                .collect();
        } else if FILE_TOOLS.contains(&tool) {
            call.path = true;
            let key = if tool == "NotebookEdit" {
                "notebook_path"
            } else {
                "file_path"
            };
            if let Some(file) = text(key) {
                call.subjects = with_full(&file, cwd, windows);
            }
        } else if tool == "WebFetch" {
            call.web = true;
            call.subjects = text("url").and_then(|u| url_host(&u)).into_iter().collect();
        }
        call
    }

    /// Whether `rule` matches: `None` when it may have (a Codex change
    /// whose files are not known, and a rule with a real pattern).
    fn matches(&self, rule: &ServiceRule, windows: bool) -> Option<bool> {
        let named = if self.tool == PATCH {
            PATCH_AS.iter().any(|t| glob(&rule.tool, t, false))
        } else {
            glob(&rule.tool, self.tool, false)
        };
        if !named {
            return Some(false);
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
        if self.subjects.iter().any(|s| glob(&pattern, s, self.path)) {
            return Some(true);
        }
        if self.tool == PATCH && self.subjects.is_empty() {
            return None;
        }
        Some(false)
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

/// Every file a Codex change names: each `changes[].path`, and each file
/// it moves one to.
fn patch_files(input: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for change in input["changes"].as_array().into_iter().flatten() {
        if let Some(p) = change["path"].as_str() {
            out.push(p.to_string());
        }
        moved_to(&change["kind"], &mut out);
    }
    out
}

fn moved_to(kind: &Value, out: &mut Vec<String>) {
    match kind {
        Value::Object(map) => {
            for (key, value) in map {
                if key == "move_path" || key == "movePath" {
                    if let Some(to) = value.as_str() {
                        out.push(to.to_string());
                    }
                } else {
                    moved_to(value, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|i| moved_to(i, out)),
        _ => {}
    }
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

/// A URL's host, lowercased, with its port if it has one.
fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?.to_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Whether all of `text` matches glob `pat`. In a path, `*` and `?` stop
/// at `/`, and a `**/` folder also matches no folder at all. Each
/// (pattern, text) position is tried once, so many stars stay quick.
pub fn glob(pat: &str, text: &str, path: bool) -> bool {
    let pat: Vec<char> = pat.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let mut memo = vec![None; (pat.len() + 1) * (text.len() + 2)];
    Glob {
        pat: &pat,
        text: &text,
        path,
        memo: &mut memo,
    }
    .from(0, 0)
}

struct Glob<'a> {
    pat: &'a [char],
    text: &'a [char],
    path: bool,
    memo: &'a mut [Option<bool>],
}

impl Glob<'_> {
    fn from(&mut self, p: usize, t: usize) -> bool {
        let key = p * (self.text.len() + 2) + t;
        if let Some(known) = self.memo[key] {
            return known;
        }
        let got = self.step(p, t);
        self.memo[key] = Some(got);
        got
    }

    fn step(&mut self, p: usize, t: usize) -> bool {
        let (pat, text) = (self.pat, self.text);
        let Some(&c) = pat.get(p) else {
            return t == text.len();
        };
        let slash = |k: usize| text.get(k) == Some(&'/');
        match c {
            '*' if pat.get(p + 1) == Some(&'*') => {
                let rest = p + 2;
                let whole =
                    self.path && (p == 0 || pat[p - 1] == '/') && pat.get(rest) == Some(&'/');
                if whole && self.from(rest + 1, t) {
                    return true;
                }
                (t..=text.len()).any(|k| self.from(rest, k))
            }
            '*' => {
                for k in t..=text.len() {
                    if self.from(p + 1, k) {
                        return true;
                    }
                    if self.path && slash(k) {
                        return false;
                    }
                }
                false
            }
            '?' => t < text.len() && !(self.path && slash(t)) && self.from(p + 1, t + 1),
            c => text.get(t) == Some(&c) && self.from(p + 1, t + 1),
        }
    }
}
