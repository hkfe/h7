//! Team packs (plugin API v3 spec 17.7).
//!
//! A repo may propose a pack: plugins at exact versions and build hashes
//! in `.h7/plugins.lock`, and deny and ask rules in the `[approvals]`
//! table of its `.h7/config.toml`. Both came with a clone, so both wait
//! for the person, in the same pack view as the folder's settings
//! ([`crate::folders`]), and the same trust file records the answer.
//!
//! An accepted plugin installs through the normal install path, with its
//! own consent and trust card, at the pack's version, and only if the
//! registry's build is the one the pack names. An accepted rule loads
//! as a folder approval rule and runs with the other rules before the
//! plugin chain; it is not a plugin and has no tier. A pack can only
//! narrow, so an allow rule is refused, and a rule names a tool kind or a
//! plugin tool, never one backend's tool name, so it holds on every
//! backend. Nothing applies or installs before the person answers.
//!
//! The lock:
//!
//! ```toml
//! [plugins.review]
//! version = "1.2.0"
//! sha256 = "<the registry build's sha256>"
//! ```
//!
//! The rules:
//!
//! ```toml
//! [approvals]
//! deny = ["run(git push --force*)", "edit(**/.env)"]
//! ask = ["run(npm publish*)", "web"]
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use h7_services_api::pb::approvals::Rule;
use semver::Version;

use crate::folders::{self, Answered, Item, ItemKind, Proposal};

/// The folder file's table that holds a pack's rules.
pub const RULES_TABLE: &str = "approvals";
/// The decisions a pack's rule may make.
pub const DECISIONS: [&str; 2] = ["deny", "ask"];
/// The pack view's heading over the plugins.
pub const PLUGINS_GROUP: &str = "plugins";
/// The pack view's heading over the rules.
pub const RULES_GROUP: &str = "approval rules";
/// The id prefix of a pack plugin in the pack view and the trust file.
pub const PLUGIN_ID: &str = "plugin:";
/// The tool kinds a rule may name: `thread.ToolKind`'s values, as the
/// gate's `narrow.rs` reads them.
pub const KINDS: [&str; 9] = [
    "run", "look", "edit", "create", "web", "agent", "plan", "mcp", "other",
];

/// What a repo's pack proposes, as written. Each entry is checked when it
/// is listed ([`review`]), so a bad one is shown greyed with its reason.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pack {
    /// `.h7/plugins.lock`'s plugins, by name.
    pub plugins: BTreeMap<String, toml::Value>,
    /// `[approvals]`, as (decision, rule): every key, so an allow rule or
    /// an unknown key is listed and refused.
    pub rules: Vec<(String, toml::Value)>,
}

impl Pack {
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.rules.is_empty()
    }
}

/// Why `.h7/plugins.lock` cannot be read: the folder's problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadLock {
    #[error(".h7/plugins.lock is not UTF-8")]
    NotUtf8,
    /// The parser's words, never the file's text.
    #[error(".h7/plugins.lock is not valid TOML: {0}")]
    NotToml(String),
    #[error(".h7/plugins.lock: plugins must be a table")]
    NotATable,
}

/// Why a pack may not do something: shown greyed in the pack view.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("a plugin name is lowercase letters, digits and -")]
    Name,
    #[error("an entry is a table with version and sha256")]
    Entry,
    #[error("it names no version")]
    NoVersion,
    #[error("{0} is not an exact version")]
    Version(String),
    #[error("it names no build (sha256)")]
    NoBuild,
    #[error("its sha256 is not 64 hex digits")]
    Build,
    #[error("a pack can only deny or ask, never allow")]
    Allow,
    #[error("{0} is not deny or ask")]
    Decision(String),
    #[error("a rule is text, such as run(git push*)")]
    NotText,
    #[error("a rule is tool(pattern)")]
    Form,
    #[error(
        "{0} is not a tool kind (run, look, edit, create, web, agent, plan, mcp, other) or a plugin tool (<plugin>.<tool>)"
    )]
    Tool(String),
}

/// The plugins `.h7/plugins.lock` names.
pub fn parse_lock(bytes: &[u8]) -> Result<BTreeMap<String, toml::Value>, BadLock> {
    let text = std::str::from_utf8(bytes).map_err(|_| BadLock::NotUtf8)?;
    let table = (text.parse::<toml::Table>()).map_err(|e| BadLock::NotToml(e.message().into()))?;
    match table.get("plugins") {
        None => Ok(BTreeMap::new()),
        Some(toml::Value::Table(t)) => Ok(t.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
        Some(_) => Err(BadLock::NotATable),
    }
}

/// The `[approvals]` table of a folder file, as (decision, rule): deny
/// rules first, then ask rules, then any other key by name, each list in
/// its order.
pub fn rules_of(table: &toml::Table) -> Vec<(String, toml::Value)> {
    let Some(toml::Value::Table(t)) = table.get(RULES_TABLE) else {
        return Vec::new();
    };
    let mut entries: Vec<(&String, &toml::Value)> = t.iter().collect();
    let order = |k: &str| {
        DECISIONS
            .iter()
            .position(|d| *d == k)
            .unwrap_or(DECISIONS.len())
    };
    entries.sort_by_key(|(k, _)| (order(k.as_str()), k.as_str()));
    let mut out = Vec::new();
    for (decision, v) in entries {
        match v {
            toml::Value::Array(items) => {
                out.extend(items.iter().map(|r| (decision.clone(), r.clone())));
            }
            other => out.push((decision.clone(), other.clone())),
        }
    }
    out
}

/// A pack plugin as checked: its name, version and build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackPlugin {
    pub name: String,
    pub version: Version,
    pub sha256: String,
}

/// `name`'s lock entry as a plugin to install.
pub fn plugin_of(name: &str, entry: &toml::Value) -> Result<PackPlugin, Refused> {
    let name_ok = name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !name_ok {
        return Err(Refused::Name);
    }
    let toml::Value::Table(t) = entry else {
        return Err(Refused::Entry);
    };
    let Some(version) = t.get("version").and_then(|v| v.as_str()) else {
        return Err(Refused::NoVersion);
    };
    let version = Version::parse(version).map_err(|_| Refused::Version(version.into()))?;
    let Some(sha256) = t.get("sha256").and_then(|v| v.as_str()) else {
        return Err(Refused::NoBuild);
    };
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Refused::Build);
    }
    Ok(PackPlugin {
        name: name.to_string(),
        version,
        sha256: sha256.to_ascii_lowercase(),
    })
}

/// A rule as `(tool, pattern)`: `run(git push*)` is `("run", "git push*")`
/// and `web` is `("web", "*")`.
pub fn rule_of(decision: &str, rule: &toml::Value) -> Result<(String, String), Refused> {
    if decision == "allow" {
        return Err(Refused::Allow);
    }
    if !DECISIONS.contains(&decision) {
        return Err(Refused::Decision(decision.into()));
    }
    let Some(text) = rule.as_str().map(str::trim) else {
        return Err(Refused::NotText);
    };
    let (tool, pattern) = match text.split_once('(') {
        Some((tool, rest)) => match rest.strip_suffix(')') {
            Some(pattern) => (tool.trim(), pattern.trim()),
            None => return Err(Refused::Form),
        },
        None => (text, "*"),
    };
    let pattern = if pattern.is_empty() { "*" } else { pattern };
    if KINDS.contains(&tool) || plugin_tool(tool) {
        Ok((tool.to_string(), pattern.to_string()))
    } else {
        Err(Refused::Tool(tool.into()))
    }
}

/// `<plugin>.<tool>` or `<plugin>.*`: an H7 plugin tool.
fn plugin_tool(tool: &str) -> bool {
    let Some((plugin, name)) = tool.split_once('.') else {
        return false;
    };
    let plugin_ok = plugin.starts_with(|c: char| c.is_ascii_lowercase())
        && (plugin.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let name_ok = !name.is_empty()
        && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || b"_-*?".contains(&b));
    plugin_ok && name_ok
}

/// A rule's id in the pack view and the trust file: `deny:run(git push*)`.
fn rule_id(decision: &str, rule: &toml::Value) -> String {
    match rule.as_str() {
        Some(text) => format!("{decision}:{}", text.trim()),
        None => format!("{decision}:{rule}"),
    }
}

/// What is installed of a pack plugin, for the pack view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Have {
    /// Nothing by that name.
    None,
    /// This version, from the registry.
    Registry(String),
    /// A plugin of the person's own (a dev folder, or one the lock does
    /// not name): a pack never replaces it.
    Own,
}

/// What to ask the person about `p`'s pack: each plugin and rule not
/// answered as it is now, with what was answered before. A plugin
/// installed at the pack's version is listed, greyed, as installed.
/// `have` says what is installed of a plugin.
pub fn review(p: &Proposal, answered: Option<&Answered>, have: &dyn Fn(&str) -> Have) -> Vec<Item> {
    if p.hash.is_none() {
        return Vec::new();
    }
    let was_of =
        |id: &str| answered.and_then(|a| a.accepted.get(id).or_else(|| a.declined.get(id)));
    let mut out = Vec::new();
    for (name, entry) in &p.pack.plugins {
        let id = format!("{PLUGIN_ID}{name}");
        let was = was_of(&id);
        if was == Some(entry) {
            continue;
        }
        let checked = plugin_of(name, entry);
        let version = match &checked {
            Ok(pp) => pp.version.to_string(),
            Err(_) => String::new(),
        };
        // What the pack held when the person last answered.
        let held = was
            .and_then(|w| w.get("version"))
            .and_then(|v| v.as_str())
            .map(|v| format!("the pack held {v}; "))
            .unwrap_or_default();
        let mut in_place = false;
        let (refused, note) = match (&checked, have(name)) {
            (Err(why), _) => (Some(why.to_string()), None),
            (Ok(_), Have::Own) => (
                Some("a plugin of your own has this name; a pack never replaces it".into()),
                None,
            ),
            (Ok(pp), Have::Registry(v)) if v == pp.version.to_string() => {
                in_place = true;
                (
                    Some(format!("{v} is installed")),
                    Some(format!("{held}installed {v}")),
                )
            }
            (Ok(pp), Have::Registry(v)) => (
                None,
                Some(format!(
                    "{held}installed {v}; moves to {}. Its install asks with its trust card",
                    pp.version
                )),
            ),
            (Ok(_), Have::None) => (
                None,
                Some(if held.is_empty() {
                    "new. Its install asks with its trust card".to_string()
                } else {
                    format!("{held}its install asks with its trust card")
                }),
            ),
        };
        out.push(Item {
            id,
            kind: ItemKind::Plugin,
            plugin: PLUGINS_GROUP.to_string(),
            key: name.clone(),
            value: entry.clone(),
            was: was.cloned(),
            refused,
            in_place,
            label: Some(if version.is_empty() {
                format!("install {name}")
            } else {
                format!("install {name} {version}")
            }),
            note,
        });
    }
    let mut seen = std::collections::BTreeSet::new();
    for (decision, rule) in &p.pack.rules {
        let id = rule_id(decision, rule);
        if !seen.insert(id.clone()) {
            continue;
        }
        let was = was_of(&id);
        if was == Some(rule) {
            continue;
        }
        let text = rule
            .as_str()
            .map_or_else(|| rule.to_string(), |t| t.trim().to_string());
        out.push(Item {
            id,
            kind: ItemKind::Rule,
            plugin: RULES_GROUP.to_string(),
            key: text.clone(),
            value: rule.clone(),
            was: None,
            refused: rule_of(decision, rule).err().map(|e| e.to_string()),
            in_place: false,
            label: Some(format!("{decision} {text}")),
            note: None,
        });
    }
    out
}

/// The plugins of `p`'s pack the person accepted as they are now, each
/// one a valid entry. The host installs each one not in place at the
/// pack's version, on every look at the folder, so one that did not
/// install (no answer, a failed fetch, removed since) is tried again.
pub fn accepted_plugins(p: &Proposal, answered: Option<&Answered>) -> Vec<PackPlugin> {
    let Some(a) = answered else {
        return Vec::new();
    };
    (p.pack.plugins.iter())
        .filter(|(name, entry)| a.accepted.get(&format!("{PLUGIN_ID}{name}")) == Some(*entry))
        .filter_map(|(name, entry)| plugin_of(name, entry).ok())
        .collect()
}

/// The rules of `p`'s pack the person accepted as they are now, as the
/// gate's rules for the folder at `root`. A rule not accepted, or one a
/// pack may not make, is left out.
pub fn accepted_rules(p: &Proposal, answered: Option<&Answered>, root: &Path) -> Vec<Rule> {
    let Some(a) = answered else {
        return Vec::new();
    };
    let folder = root.to_string_lossy().replace('\\', "/");
    let mut out: Vec<Rule> = Vec::new();
    for (decision, rule) in &p.pack.rules {
        let id = rule_id(decision, rule);
        if a.accepted.get(&id) != Some(rule) || out.iter().any(|r| r.id == format!("pack:{id}")) {
            continue;
        }
        let Ok((tool, pattern)) = rule_of(decision, rule) else {
            continue;
        };
        out.push(Rule {
            id: format!("pack:{id}"),
            tool,
            pattern,
            decision: decision.clone(),
            folder: Some(folder.clone()),
            ..Rule::default()
        });
    }
    out
}

/// The pack rules the person accepted for the repo `dir` is in, read from
/// its files and the trust file of `home` now. Empty outside a repo.
/// Blocking: it reads the files.
pub fn rules_for(home: &Path, dir: &Path) -> Vec<Rule> {
    let Some(root) = folders::repo_root(dir) else {
        return Vec::new();
    };
    let p = folders::read(&root);
    if p.pack.rules.is_empty() {
        return Vec::new();
    }
    let trust = folders::Trust::load(home);
    accepted_rules(&p, trust.get(&root), &root)
}
