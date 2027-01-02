//! Folder settings and repo trust (plugin API v3 spec 11.2 and 11.3).
//!
//! A repo's `.h7/config.toml` may set plugin settings for its folder in a
//! `[settings]` table, by namespaced id (`"autotitle/model" = "sonnet"`,
//! or `model = "sonnet"` under `[settings.autotitle]`). The file came with
//! a clone, so it is untrusted: its gated tables (`[settings]`, and the
//! team pack's `[approvals]` rules with `.h7/plugins.lock`, spec 17.7 and
//! [`crate::packs`]) apply only once the person accepts them. `[git]` and
//! unbind-only `[keys]` keep their documented rules and never ask. H7
//! never writes the folder file.
//!
//! What the person answered is kept in `<home>/trusted-folders.toml`, by
//! repo root: the hash of the gated tables in canonical form (keys
//! sorted, comments and whitespace dropped) and of `.h7/plugins.lock`,
//! and each value accepted or declined. A refused value is neither: it is
//! listed again once it could apply (its plugin installed, say). Only the
//! values not answered as they are now are asked.
//!
//! The watcher looks at each folder file every [`POLL`], so a change
//! reaches the plugins within a second.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use crate::host::{HostState, PluginHost};
use crate::manifest::{Setting, validate_value};
use crate::packages::keys::to_hex;
use crate::packs::{self, Pack};
use crate::settings::MAX_SETTINGS;

/// The folder file, under the repo root.
pub const FOLDER_FILE: [&str; 2] = [".h7", "config.toml"];
/// The team pack's plugin list, under the repo root (spec 17.7).
pub const PACK_LOCK: [&str; 2] = [".h7", "plugins.lock"];
/// What the person answered, under the H7 home.
pub const TRUST_FILE: &str = "trusted-folders.toml";
/// The tables of the folder file that apply only once accepted: the
/// settings and the team pack's rules (spec 17.7). The pack's lock is
/// gated too, by its own hash.
pub const GATED: [&str; 2] = ["settings", crate::packs::RULES_TABLE];
/// How often the watcher looks at each folder file.
pub const POLL: Duration = Duration::from_millis(250);
/// How long a pack view waits for the person. Unanswered, nothing is
/// recorded and the next thread opened in the folder asks again.
pub const PACK_WAIT: Duration = Duration::from_secs(600);

fn under(root: &Path, parts: [&str; 2]) -> PathBuf {
    root.join(parts[0]).join(parts[1])
}

/// The repo root of `dir`: the nearest folder at or above it that holds
/// `.git`. `None` outside a repo, so the H7 home's own `.h7/config.toml`
/// is never read as a folder file.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// What a folder file proposes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proposal {
    /// `[settings]`, by namespaced id.
    pub settings: BTreeMap<String, toml::Value>,
    /// The team pack: `.h7/plugins.lock`'s plugins and `[approvals]`.
    pub pack: Pack,
    /// The hash of the gated tables and `.h7/plugins.lock`; `None` when
    /// the file sets no gated table and there is no lock, so there is
    /// nothing to accept.
    pub hash: Option<String>,
    /// Why the file could not be read; it then proposes nothing.
    pub problem: Option<String>,
}

/// What the folder file at `root` proposes. Blocking: it reads the file.
/// A missing file proposes nothing; an unreadable one proposes nothing
/// and says why. The text is never repeated (a value could be a token).
pub fn read(root: &Path) -> Proposal {
    let text = match read_capped(&under(root, FOLDER_FILE)) {
        Ok(Some(t)) => t,
        // A pack may be a lock alone.
        Ok(None) if under(root, PACK_LOCK).exists() => String::new(),
        Ok(None) => return Proposal::default(),
        Err(why) => {
            return Proposal {
                problem: Some(format!(".h7/config.toml {why}")),
                ..Proposal::default()
            };
        }
    };
    let lock = match read_capped(&under(root, PACK_LOCK)) {
        Ok(lock) => lock,
        Err(why) => {
            return Proposal {
                problem: Some(format!(".h7/plugins.lock {why}")),
                ..Proposal::default()
            };
        }
    };
    parse(&text, lock.as_deref().map(str::as_bytes))
}

/// Why a folder file could not be read.
enum Unread {
    Io(std::io::Error),
    TooBig,
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unread::Io(e) => write!(f, "could not be read ({e})"),
            Unread::TooBig => write!(f, "is over the {MAX_SETTINGS} byte limit"),
        }
    }
}

fn read_capped(file: &Path) -> Result<Option<String>, Unread> {
    let opened = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Unread::Io(e)),
    };
    let mut text = String::new();
    if let Err(e) = opened.take(MAX_SETTINGS + 1).read_to_string(&mut text) {
        return Err(Unread::Io(e));
    }
    if text.len() as u64 > MAX_SETTINGS {
        return Err(Unread::TooBig);
    }
    Ok(Some(text))
}

/// What the folder file `text` proposes, with `lock` the bytes of
/// `.h7/plugins.lock` when there is one.
pub fn parse(text: &str, lock: Option<&[u8]>) -> Proposal {
    let table = match text.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) => {
            return Proposal {
                problem: Some(format!(
                    ".h7/config.toml is not valid TOML: {}",
                    e.message()
                )),
                ..Proposal::default()
            };
        }
    };
    let mut settings = BTreeMap::new();
    let mut problem = None;
    match table.get("settings") {
        None => {}
        Some(toml::Value::Table(t)) => {
            for (k, v) in t {
                match v {
                    // `[settings.autotitle]` with `model = ...` is
                    // `"autotitle/model"`.
                    toml::Value::Table(inner) if !k.contains('/') => {
                        for (ik, iv) in inner {
                            settings.insert(format!("{k}/{ik}"), iv.clone());
                        }
                    }
                    _ => {
                        settings.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        Some(_) => problem = Some(".h7/config.toml: settings must be a table".to_string()),
    }
    let mut pack = Pack {
        rules: packs::rules_of(&table),
        ..Pack::default()
    };
    if let Some(bytes) = lock {
        match packs::parse_lock(bytes) {
            Ok(plugins) => pack.plugins = plugins,
            Err(why) => {
                problem = Some(match problem {
                    Some(p) => format!("{p}; {why}"),
                    None => why.to_string(),
                });
            }
        }
    }
    let gated: Vec<(&str, &toml::Value)> = GATED
        .iter()
        .filter_map(|g| table.get(*g).map(|v| (*g, v)))
        .collect();
    let hash = (!gated.is_empty() || lock.is_some()).then(|| {
        let mut h = Sha256::new();
        for (name, v) in &gated {
            h.update(name.as_bytes());
            h.update(b"=");
            h.update(canonical(v).as_bytes());
            h.update(b"\n");
        }
        if let Some(lock) = lock {
            h.update(b"plugins.lock=");
            h.update(to_hex(&Sha256::digest(lock)).as_bytes());
        }
        to_hex(&h.finalize())
    });
    Proposal {
        settings,
        pack,
        hash,
        problem,
    }
}

/// `v` as one line of text with its keys sorted, so two files that differ
/// only in comments, whitespace or key order give the same text.
pub fn canonical(v: &toml::Value) -> String {
    match v {
        toml::Value::Table(t) => {
            let sorted: BTreeMap<&String, &toml::Value> = t.iter().collect();
            let items: Vec<String> = sorted
                .into_iter()
                .map(|(k, v)| format!("{}={}", quoted(k), canonical(v)))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        toml::Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        toml::Value::String(s) => quoted(s),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => format!("{f:?}"),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(d) => d.to_string(),
    }
}

fn quoted(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

/// What the person answered for one folder.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    /// The proposal's hash when they answered.
    pub hash: String,
    /// The values accepted, by id.
    #[serde(default)]
    pub accepted: BTreeMap<String, toml::Value>,
    /// The values declined, by id: not asked again while they stay.
    #[serde(default)]
    pub declined: BTreeMap<String, toml::Value>,
}

/// `<home>/trusted-folders.toml`: what the person answered, by repo root.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Trust {
    #[serde(default)]
    pub folders: BTreeMap<String, Answered>,
}

/// The key of `root` in the trust file.
fn key_of(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/")
}

impl Trust {
    /// The trust file of `home`. A missing file trusts nothing, and so
    /// does one that cannot be read: each folder then asks again.
    pub fn load(home: &Path) -> Trust {
        match read_capped(&home.join(TRUST_FILE)) {
            Ok(Some(text)) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "{TRUST_FILE} is not valid; every folder asks again");
                Trust::default()
            }),
            Ok(None) => Trust::default(),
            Err(why) => {
                tracing::warn!("{TRUST_FILE} {why}; every folder asks again");
                Trust::default()
            }
        }
    }

    /// Writes the trust file of `home` whole.
    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        h7_store::atomic::write(&home.join(TRUST_FILE), text.as_bytes())
    }

    pub fn get(&self, root: &Path) -> Option<&Answered> {
        self.folders.get(&key_of(root))
    }

    /// Records the person's answer to `asked` (from [`review`]) for the
    /// folder at `root`: each id in `accepted` is accepted, every other one
    /// declined. A refused value is not recorded, so it is asked again once
    /// it could apply. Values not asked keep their answer.
    pub fn record(
        &mut self,
        root: &Path,
        p: &Proposal,
        asked: &[Item],
        accepted: &BTreeSet<String>,
    ) {
        let a = self.folders.entry(key_of(root)).or_default();
        a.hash = p.hash.clone().unwrap_or_default();
        for item in asked.iter().filter(|i| i.refused.is_none()) {
            if accepted.contains(&item.id) {
                a.declined.remove(&item.id);
                a.accepted.insert(item.id.clone(), item.value.clone());
            } else {
                a.accepted.remove(&item.id);
                a.declined.insert(item.id.clone(), item.value.clone());
            }
        }
    }

    /// Moves `id` of the folder at `root` from accepted to declined, as it
    /// was accepted: a pack plugin the person said no to at its own
    /// install. It is not asked again while the pack holds it so.
    pub fn decline(&mut self, root: &Path, id: &str) {
        let Some(a) = self.folders.get_mut(&key_of(root)) else {
            return;
        };
        if let Some(v) = a.accepted.remove(id) {
            a.declined.insert(id.to_string(), v);
        }
    }

    /// Notes that the folder at `root` now has `p` and nothing to ask: a
    /// value went, or only refused values changed. Those stay unanswered.
    pub fn seen(&mut self, root: &Path, p: &Proposal) {
        let a = self.folders.entry(key_of(root)).or_default();
        a.hash = p.hash.clone().unwrap_or_default();
    }
}

/// What a pack view item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A `[settings]` value.
    Setting,
    /// A plugin of `.h7/plugins.lock` to install.
    Plugin,
    /// A deny or ask rule of `[approvals]`.
    Rule,
}

/// One value a folder proposes, as the pack view lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// A setting's namespaced id (`<plugin>/<key>`), a pack plugin's
    /// `plugin:<name>`, a rule's `<decision>:<rule>`.
    pub id: String,
    pub kind: ItemKind,
    /// The heading it is listed under: a setting's plugin, or the pack's
    /// plugins or rules.
    pub plugin: String,
    /// A setting's key, a pack plugin's name, a rule as written.
    pub key: String,
    pub value: toml::Value,
    /// What the person answered for this id before; `None` when new.
    pub was: Option<toml::Value>,
    /// Why it is never applied (shown greyed); `None` when it may be.
    pub refused: Option<String>,
    /// Refused only because it is already in place (a pack plugin
    /// installed at the pack's version): nothing to warn about.
    pub in_place: bool,
    /// The line the view shows, when not `key = value`.
    pub label: Option<String>,
    /// The detail the view shows, when not the setting's.
    pub note: Option<String>,
}

/// Why the folder may not set `id` to `value`, given the setting a plugin
/// declares for it (`None` when no installed plugin does). The reason may
/// quote the value: only the pack view, which shows the value, uses it.
pub fn refusal(id: &str, value: &toml::Value, setting: Option<&Setting>) -> Option<String> {
    if let Some(why) = rule_refusal(id, setting) {
        return Some(why);
    }
    let s = setting?;
    validate_value(s, value)
        .err()
        .map(|e| format!("the value {e}"))
}

/// [`refusal`] in words that never hold the value, for the plugin log
/// and the notice (a value could be a token).
pub fn quiet_refusal(id: &str, value: &toml::Value, setting: Option<&Setting>) -> Option<String> {
    if let Some(why) = rule_refusal(id, setting) {
        return Some(why);
    }
    let s = setting?;
    validate_value(s, value)
        .is_err()
        .then(|| format!("the value is not a valid {}", s.kind.name()))
}

/// Why the folder may not set `id` at all, whatever the value.
fn rule_refusal(id: &str, setting: Option<&Setting>) -> Option<String> {
    if !id.contains('/') {
        return Some("a folder setting is named <plugin>/<key>".to_string());
    }
    let Some(s) = setting else {
        return Some("no installed plugin declares it".to_string());
    };
    s.folder_refuses().map(str::to_string)
}

/// What to ask the person about `p` at `root`: each value not answered as
/// it is now, with what was answered before. A matching hash does not
/// skip this, so a value refused before is listed again. Empty when the
/// file sets no gated table. `setting` finds the setting a plugin
/// declares by plugin and key.
pub fn review(
    p: &Proposal,
    answered: Option<&Answered>,
    setting: &dyn Fn(&str, &str) -> Option<Setting>,
) -> Vec<Item> {
    if p.hash.is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (id, value) in &p.settings {
        let was = answered.and_then(|a| a.accepted.get(id).or_else(|| a.declined.get(id)));
        if was == Some(value) {
            continue;
        }
        let (plugin, key) = id.split_once('/').unwrap_or(("", id.as_str()));
        let declared = setting(plugin, key);
        out.push(Item {
            id: id.clone(),
            kind: ItemKind::Setting,
            plugin: plugin.to_string(),
            key: key.to_string(),
            value: value.clone(),
            was: was.cloned(),
            refused: refusal(id, value, declared.as_ref()),
            in_place: false,
            label: None,
            note: None,
        });
    }
    out
}

/// Whether `items` hold a value the person could accept: only then is the
/// pack view shown.
pub fn worth_asking(items: &[Item]) -> bool {
    items.iter().any(|i| i.refused.is_none())
}

/// The values of `plugin`'s settings the folder sets and the person
/// accepted as they are now, by key. The caller still checks each one
/// against its setting ([`refusal`]).
pub fn accepted_for(
    p: &Proposal,
    answered: Option<&Answered>,
    plugin: &str,
) -> BTreeMap<String, toml::Value> {
    let Some(a) = answered else {
        return BTreeMap::new();
    };
    p.settings
        .iter()
        .filter(|(id, v)| a.accepted.get(*id) == Some(*v))
        .filter_map(|(id, v)| {
            let (owner, key) = id.split_once('/')?;
            (owner == plugin).then(|| (key.to_string(), v.clone()))
        })
        .collect()
}

/// The pack view's line for `item`: `key = value`, with what it was.
pub fn label_of(item: &Item) -> String {
    match &item.label {
        Some(label) => label.clone(),
        None => format!("{} = {}", item.key, item.value),
    }
}

/// The pack view's detail for `item`: why it is refused, else what it
/// was, else that it is new.
pub fn detail_of(item: &Item) -> String {
    if let Some(note) = &item.note {
        return note.clone();
    }
    match (&item.refused, &item.was) {
        (Some(why), _) => format!("not applied: {why}"),
        (None, Some(was)) => format!("was {was}"),
        (None, None) => "new".to_string(),
    }
}

/// One watched folder: its two files' times and sizes when last seen.
struct Watched {
    root: PathBuf,
    seen: u64,
}

/// A fingerprint of the folder file and the pack lock: their times and
/// sizes.
fn fingerprint(root: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    for parts in [FOLDER_FILE, PACK_LOCK] {
        match std::fs::metadata(under(root, parts)) {
            Ok(m) => {
                m.len().hash(&mut h);
                m.modified()
                    .ok()
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .hash(&mut h);
            }
            Err(_) => 0u8.hash(&mut h),
        }
    }
    h.finish()
}

/// Watches the folders the host knows ([`PluginHost::open_folder`]) until
/// the host is gone: a change to a folder file calls
/// [`PluginHost::folder_changed`].
pub(crate) fn spawn_watch(state: Weak<HostState>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut watched: Vec<Watched> = Vec::new();
        loop {
            tokio::time::sleep(POLL).await;
            let Some(state) = state.upgrade() else { return };
            let host = PluginHost(state);
            let roots = host.folder_roots();
            watched.retain(|w| roots.contains(&w.root));
            for root in roots {
                if !watched.iter().any(|w| w.root == root) {
                    let seen = fingerprint(&root);
                    watched.push(Watched { root, seen });
                }
            }
            let mut changed = Vec::new();
            for w in &mut watched {
                let now = fingerprint(&w.root);
                if now != w.seen {
                    w.seen = now;
                    changed.push(w.root.clone());
                }
            }
            for root in changed {
                host.folder_changed(&root).await;
            }
        }
    })
}
