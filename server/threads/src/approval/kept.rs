//! Rules kept with "don't ask again": session rules live in the thread's
//! log (`thread.rule_added`, folded by `ThreadState`), folder and global
//! rules in `<H7_HOME>/threads/rules.json` (the 0.5 `RulesFile` shape),
//! config rules come from `[approvals] allow` and are never written.
//! `load`, `rules_problem` and `add` are 0.5's `read_rules`,
//! `rules_problem` and `add_rule` (`server/h7-core/src/home.rs`), ported
//! with every safety check: a file with one bad rule, a newer format or a
//! relative global file rule is refused whole and copied aside once; a
//! rule H7 would not keep is never written.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::gate::{Eligible, Offer, RuleScope};
use super::rules::{PATCH, Rule, RuleError};
use crate::ThreadError;

pub const RULES_FILE: &str = "threads/rules.json";
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RulesFile {
    pub format: u32,
    #[serde(default)]
    pub folders: BTreeMap<String, Vec<Rule>>,
    #[serde(default)]
    pub global: Vec<Rule>,
}

impl RulesFile {
    /// Leaves out the rules only an earlier build kept ([`Rule::retired`]).
    pub fn drop_retired(&mut self) {
        for rules in self.folders.values_mut().chain([&mut self.global]) {
            rules.retain(|rule| !rule.retired());
        }
    }
}

/// The key a folder's rules are kept under: its resolved path, without
/// Windows' verbatim prefix, lower-cased on Windows (as 0.5).
pub fn folder_key(dir: &Path) -> String {
    let resolved = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let text = resolved.to_string_lossy().into_owned();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// True if `rule` means the same in every folder (so it may be global):
/// never a Patch rule, and a file rule only with an absolute folder.
pub fn everywhere_ok(rule: &Rule) -> bool {
    match rule {
        Rule::Files { tool, .. } if tool == PATCH => false,
        Rule::Files { dir, .. } => dir.is_absolute(),
        _ => true,
    }
}

enum Loaded {
    Ok(RulesFile),
    /// The file does not parse: its rules allow nothing and it is never
    /// written over (the person fixes or deletes it).
    Bad(String),
}

/// Why a rules file that was read cannot be used.
#[derive(Debug, thiserror::Error)]
enum Unreadable {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("format {0} is newer than this H7's")]
    Newer(u32),
    #[error("{0:?} is not a rule H7 keeps")]
    NotKept(Rule),
    #[error("{0} cannot apply everywhere")]
    NotEverywhere(String),
}

/// The reason a rules file is refused, as the source of `RuleSave`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct BadRulesFile(String);

/// `rules.json`, shared by every thread actor of the server. Writes are
/// rare (a click), reads are per approval; the lock never spans I/O but
/// the re-read and the atomic write of the file itself.
pub struct SharedRules {
    path: PathBuf,
    state: RwLock<Loaded>,
}

/// Why a parsed file cannot be used (0.5 `rules_problem`): a newer
/// format, a rule "don't ask again" could not have made, or a global file
/// rule that is not about one absolute folder.
fn rules_problem(file: &RulesFile) -> Option<Unreadable> {
    if file.format > FORMAT {
        return Some(Unreadable::Newer(file.format));
    }
    let folders = file.folders.values().flatten();
    if let Some(rule) = folders.chain(&file.global).find(|r| !r.is_valid()) {
        return Some(Unreadable::NotKept(rule.clone()));
    }
    file.global
        .iter()
        .find(|r| !everywhere_ok(r))
        .map(|rule| Unreadable::NotEverywhere(rule.label()))
}

/// Copies the bad file aside as `<name>.bad-<unix time>` next to it,
/// unless a copy of the same text is there already (0.5 `copy_aside_as`).
fn copy_aside(path: &Path, raw: &str) -> io::Result<PathBuf> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let prefix = format!("{name}.bad-");
    for entry in fs::read_dir(dir)?.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix)
            && fs::read(entry.path()).is_ok_and(|kept| kept == raw.as_bytes())
        {
            return Ok(entry.path());
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = dir.join(format!("{prefix}{stamp}"));
    fs::copy(path, &backup)?;
    Ok(backup)
}

/// 0.5 `read_rules`: a missing file is no rules; one that does not parse
/// or fails `rules_problem` is copied aside once and allows nothing, and
/// nothing is written over it. Retired rules are left out.
fn load(path: &Path) -> Loaded {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Loaded::Ok(RulesFile {
                format: FORMAT,
                ..RulesFile::default()
            });
        }
        Err(e) => {
            return Loaded::Bad(format!("{} could not be read ({e})", path.display()));
        }
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let parsed = serde_json::from_str::<RulesFile>(text)
        .map_err(Unreadable::from)
        .map(|mut file| {
            file.drop_retired();
            file
        });
    match parsed.and_then(|file| rules_problem(&file).map_or(Ok(file), Err)) {
        Ok(file) => Loaded::Ok(file),
        Err(why) => {
            let kept = match copy_aside(path, &raw) {
                Ok(backup) => format!("a copy is at {}", backup.display()),
                Err(copy) => format!("it could not be copied aside: {copy}"),
            };
            Loaded::Bad(format!(
                "{} could not be read ({why}); {kept}. Its rules allow nothing, and H7 will not change it until it is fixed or removed",
                path.display()
            ))
        }
    }
}

fn save_failed(e: impl std::error::Error + Send + Sync + 'static) -> ThreadError {
    ThreadError::RuleSave {
        source: ThreadError::source_of(e),
    }
}

impl SharedRules {
    /// Reads `path` once (see `load`); later reads use this copy.
    pub fn open(path: PathBuf) -> SharedRules {
        let state = load(&path);
        SharedRules {
            path,
            state: RwLock::new(state),
        }
    }

    /// Why the file could not be read, if it could not (shown once as a
    /// notice by the thread system).
    pub fn error(&self) -> Option<String> {
        match &*self.state.read().unwrap_or_else(|p| p.into_inner()) {
            Loaded::Bad(why) => Some(why.clone()),
            Loaded::Ok(_) => None,
        }
    }

    /// The folder's own rules, then the global ones.
    pub fn scoped(&self, cwd: &Path) -> (Vec<Rule>, Vec<Rule>) {
        match &*self.state.read().unwrap_or_else(|p| p.into_inner()) {
            Loaded::Ok(file) => (
                file.folders
                    .get(&folder_key(cwd))
                    .cloned()
                    .unwrap_or_default(),
                file.global.clone(),
            ),
            Loaded::Bad(_) => (Vec::new(), Vec::new()),
        }
    }

    /// Keeps `rule` for folder `cwd` or everywhere. Session and config
    /// scopes are refused (they are kept elsewhere). As 0.5 `add_rule`,
    /// the file is read again first, so a hand edit made while the server
    /// runs is kept, and a file that has turned bad is never written over.
    pub fn add(&self, scope: RuleScope, cwd: &Path, rule: Rule) -> Result<(), ThreadError> {
        if !rule.is_valid() {
            return Err(ThreadError::Rule {
                spec: rule.label(),
                why: "is not a rule H7 keeps".to_string(),
            });
        }
        if !matches!(scope, RuleScope::Folder | RuleScope::Global)
            || (scope == RuleScope::Global && !everywhere_ok(&rule))
        {
            return Err(ThreadError::Rule {
                spec: rule.label(),
                why: format!("cannot be kept in scope {}", scope.name()),
            });
        }
        let mut state = self.state.write().unwrap_or_else(|p| p.into_inner());
        if matches!(&*state, Loaded::Ok(_)) {
            *state = load(&self.path);
        }
        let file = match &mut *state {
            Loaded::Ok(file) => file,
            Loaded::Bad(why) => return Err(save_failed(BadRulesFile(why.clone()))),
        };
        let mut next = file.clone();
        let list = match scope {
            RuleScope::Folder => next.folders.entry(folder_key(cwd)).or_default(),
            _ => &mut next.global,
        };
        if !list.contains(&rule) {
            list.push(rule);
        }
        next.format = FORMAT;
        let bytes = serde_json::to_vec_pretty(&next).map_err(save_failed)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(save_failed)?;
        }
        h7_store::atomic::write(&self.path, &bytes).map_err(save_failed)?;
        *file = next;
        Ok(())
    }
}

/// Session rules (from the thread's log) and config rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptRules {
    pub session: Vec<Rule>,
    pub config: Vec<Rule>,
}

impl KeptRules {
    /// Config rules from `[approvals] allow` specs; the invalid ones are
    /// returned so the caller can raise `h7/rule_invalid` notices.
    pub fn from_config(specs: &[String]) -> (KeptRules, Vec<RuleError>) {
        let mut kept = KeptRules::default();
        let mut bad = Vec::new();
        for spec in specs {
            match Rule::parse_spec(spec) {
                Ok(rule) => kept.config.push(rule),
                Err(e) => bad.push(e),
            }
        }
        (kept, bad)
    }
}

/// `[approvals]` in `<H7_HOME>/config.toml` (Decision 16). Plan 11a's
/// `Config` reads only `[limits]` and `[isolation]` and leaves other
/// top-level tables to their owners; the thread system owns this one.
/// `allow` holds rule specs (0.5's shape); a table entry with `by`
/// (a plugin's install rule, 0.5 `config_allow`) is Plan 10's and is
/// skipped here. `prompt_timeout_s` (1 to 86,400, default 600) bounds an
/// approval prompt (spec 9.3 "with a timeout"); past it the tool is denied.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalsConfig {
    pub allow: Vec<String>,
    pub prompt_timeout: Duration,
}

impl Default for ApprovalsConfig {
    fn default() -> ApprovalsConfig {
        ApprovalsConfig {
            allow: Vec::new(),
            prompt_timeout: ApprovalsConfig::DEFAULT_PROMPT_TIMEOUT,
        }
    }
}

impl ApprovalsConfig {
    pub const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

    pub fn from_toml(text: &str) -> Result<ApprovalsConfig, ThreadError> {
        let bad = |why: String| ThreadError::Rule {
            spec: "[approvals]".to_string(),
            why,
        };
        let table: toml::Table = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
        let Some(section) = table.get("approvals") else {
            return Ok(ApprovalsConfig::default());
        };
        let section = section
            .as_table()
            .ok_or_else(|| bad("is not a table".to_string()))?;
        let mut out = ApprovalsConfig::default();
        if let Some(allow) = section.get("allow") {
            let list = allow
                .as_array()
                .ok_or_else(|| bad("allow is not a list".to_string()))?;
            for item in list {
                match item {
                    toml::Value::String(spec) => out.allow.push(spec.clone()),
                    toml::Value::Table(t) if t.contains_key("by") => {}
                    _ => return Err(bad("allow holds something that is not a rule".to_string())),
                }
            }
        }
        if let Some(secs) = section.get("prompt_timeout_s") {
            let secs = secs
                .as_integer()
                .filter(|s| (1..=86_400).contains(s))
                .ok_or_else(|| bad("prompt_timeout_s must be 1 to 86400".to_string()))?;
            out.prompt_timeout = Duration::from_secs(secs.unsigned_abs());
        }
        Ok(out)
    }

    /// Reads `<home>/config.toml`; a missing file is the defaults.
    pub fn load(home: &Path) -> Result<ApprovalsConfig, ThreadError> {
        match fs::read_to_string(home.join("config.toml")) {
            Ok(text) => ApprovalsConfig::from_toml(text.strip_prefix('\u{feff}').unwrap_or(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ApprovalsConfig::default()),
            Err(e) => Err(ThreadError::Rule {
                spec: "[approvals]".to_string(),
                why: e.to_string(),
            }),
        }
    }
}

/// Every kept rule that allows this call, with its scope.
pub fn eligible(
    kept: &KeptRules,
    shared: &SharedRules,
    cwd: &Path,
    tool: &str,
    input: &Value,
) -> Vec<Eligible> {
    let (folder, global) = shared.scoped(cwd);
    let all = kept
        .session
        .iter()
        .map(|r| (r.clone(), RuleScope::Session))
        .chain(folder.into_iter().map(|r| (r, RuleScope::Folder)))
        .chain(global.into_iter().map(|r| (r, RuleScope::Global)))
        .chain(kept.config.iter().map(|r| (r.clone(), RuleScope::Config)));
    all.filter(|(rule, _)| rule.allows(tool, input))
        .map(|(rule, scope)| Eligible {
            label: rule.label(),
            rule,
            scope,
        })
        .collect()
}

/// Core's "don't ask again" offer: session always; folder and global only
/// when the server has a home to keep them in, and global only for rules
/// that mean the same everywhere, never one made for a Codex patch (as
/// 0.5). The rule is offered in the kind form, so it holds on every
/// backend (plugin API v3 14.3).
pub fn offer(tool: &str, input: &Value, keep_beyond_session: bool) -> Option<Offer> {
    Rule::for_request(tool, input).map(|rule| {
        let rule = rule.in_kind_form(input);
        let scopes = RuleScope::OFFERABLE
            .into_iter()
            .filter(|scope| match scope {
                RuleScope::Session => true,
                RuleScope::Folder => keep_beyond_session,
                _ => keep_beyond_session && tool != PATCH && everywhere_ok(&rule),
            })
            .collect();
        Offer {
            label: rule.label(),
            rule,
            scopes,
        }
    })
}
