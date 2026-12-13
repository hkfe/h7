//! `/plugins`: install, approve, enable, disable, update and remove plugins
//! in the inline list. Two tabs: Installed (the server's `plugin.list`, with
//! versions and updates from `plugins.lock` and the cached registry indexes)
//! and Browse (every plugin in the configured registries).
//!
//! Core code, never a plugin: approving permissions is the user's own key
//! here, as `h7 plugin approve` is on the command line. The server writes the
//! approval (`plugin.approve`); the files are placed client-side with the
//! same library code the CLI uses (see `plugin_work`).

use std::collections::BTreeMap;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent};
use h7_protocol::plugin::{PermissionSet, PluginInfo, PluginState};

use super::glyphs::Glyphs;
use super::popup::{Entry, Lead, LeadStyle};
use super::theme::Tone;
use super::transcript::{display_width, sanitize};

/// A plugin installed from a registry, as `plugins.lock` has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockedPlugin {
    pub version: String,
    pub registry: String,
    pub source: String,
}

/// What an installed plugin's own `plugin.toml` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalManifest {
    pub description: Option<String>,
    pub version: Option<String>,
    pub permissions: PermissionSet,
}

/// A plugin in a registry's cached index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Available {
    pub registry: String,
    pub name: String,
    pub description: String,
    pub source: String,
    /// The newest version this h7 can run; `None` when every version needs a newer h7.
    pub latest: Option<String>,
    /// What that version asks for.
    pub permissions: PermissionSet,
}

/// What `/plugins` reads from disk on this machine (never fetched).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub locked: BTreeMap<String, LockedPlugin>,
    pub manifests: BTreeMap<String, LocalManifest>,
    /// Sorted by name, then registry.
    pub available: Vec<Available>,
    /// Configured registries never fetched.
    pub unfetched: Vec<String>,
    /// How many registries are configured.
    pub registries: usize,
}

impl Catalog {
    /// The registry's newest version of a plugin installed from it, when it
    /// is newer than the installed one.
    pub fn update_for(&self, name: &str) -> Option<&str> {
        let locked = self.locked.get(name)?;
        let latest = self
            .available
            .iter()
            .find(|a| a.name == name && a.registry == locked.registry)?
            .latest
            .as_deref()?;
        newer(latest, &locked.version).then_some(latest)
    }

    /// The installed version: the lock's, else the folder's `plugin.toml`.
    pub fn version_of(&self, name: &str) -> Option<&str> {
        self.locked
            .get(name)
            .map(|l| l.version.as_str())
            .or_else(|| self.manifests.get(name)?.version.as_deref())
    }
}

/// Whether version `a` is newer than `b` (`MAJOR.MINOR.PATCH`, numerically).
fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Option<(u64, u64, u64)> {
        let mut parts = v.split('.').map(|p| p.parse::<u64>().ok());
        let version = (parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    };
    matches!((parse(a), parse(b)), (Some(a), Some(b)) if a > b)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Installed,
    Browse,
}

/// A question waiting for y/n.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirm {
    /// Approve exactly these permissions (what the server listed).
    Approve {
        name: String,
        permissions: PermissionSet,
    },
    Remove(String),
}

/// Something `/plugins` asks the runtime to do; the answer comes back as
/// `Action::PluginOpDone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginOp {
    Approve {
        name: String,
        permissions: PermissionSet,
    },
    Enable(String),
    Disable(String),
    Install {
        registry: String,
        name: String,
    },
    Update(String),
    Remove(String),
    /// `h7 registry update`: fetch every registry's index again.
    RefreshRegistries,
}

impl PluginOp {
    /// The note line while it runs.
    pub fn progress(&self) -> String {
        match self {
            PluginOp::Approve { name, .. } => format!("approving {name}..."),
            PluginOp::Enable(name) => format!("enabling {name}..."),
            PluginOp::Disable(name) => format!("disabling {name}..."),
            PluginOp::Install { registry, name } => format!("installing {registry}/{name}..."),
            PluginOp::Update(name) => format!("updating {name}..."),
            PluginOp::Remove(name) => format!("removing {name}..."),
            PluginOp::RefreshRegistries => "fetching the registries...".to_owned(),
        }
    }
}

/// How an op ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginOutcome {
    /// What happened, or why it did not.
    pub result: Result<String, String>,
    /// A plugin now waiting for approval of these permissions: the approve
    /// question opens for it.
    pub approve: Option<(String, PermissionSet)>,
}

/// What `/plugins` shows and where it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginsView {
    pub tab: Tab,
    /// From `plugin.list`.
    pub plugins: Vec<PluginInfo>,
    pub catalog: Catalog,
    /// An index into `plugins`.
    pub selected: usize,
    /// An index into `browse_rows()`.
    pub browse_selected: usize,
    /// Browse: the filter typed after `/`.
    pub filter: String,
    /// Browse: keys go to the filter.
    pub filtering: bool,
    /// Enter: the selected plugin's details instead of the list.
    pub detail: bool,
    /// The first detail row shown (↑↓ scroll the details).
    pub scroll: usize,
    pub confirm: Option<Confirm>,
    /// A `y` before this instant does not answer (a question that opened by
    /// itself, after an install, is never answered by a key typed ahead).
    pub guard_until: Option<Instant>,
    /// What runs now, for the note line.
    pub busy: Option<String>,
    /// What the last op did.
    pub message: Option<String>,
    /// What the last request (or key) could not do.
    pub error: Option<String>,
    /// The first `plugin.list` has arrived.
    pub loaded: bool,
    pub catalog_loaded: bool,
}

// `PluginInfo` is only `PartialEq` (no floats in it); the mode is compared whole.
impl Eq for PluginsView {}

/// What a key asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsStep {
    Stay,
    /// Esc on the list: back to the input.
    Close,
    Run(PluginOp),
}

impl PluginsView {
    /// A new list from the server; the selection stays on the same plugin.
    pub fn listed(&mut self, mut plugins: Vec<PluginInfo>) {
        let kept = self.selected_plugin().map(|p| p.name.clone());
        plugins.sort_by(|a, b| a.name.cmp(&b.name));
        self.selected = kept
            .and_then(|name| plugins.iter().position(|p| p.name == name))
            .unwrap_or(0)
            .min(plugins.len().saturating_sub(1));
        self.plugins = plugins;
        self.loaded = true;
    }

    /// The local catalog read again.
    pub fn catalogued(&mut self, catalog: Catalog) {
        let kept = self
            .selected_available()
            .map(|a| (a.registry.clone(), a.name.clone()));
        self.catalog = catalog;
        self.catalog_loaded = true;
        let rows = self.browse_rows();
        self.browse_selected = kept
            .and_then(|(registry, name)| {
                rows.iter().position(|&i| {
                    let a = &self.catalog.available[i];
                    a.registry == registry && a.name == name
                })
            })
            .unwrap_or(0)
            .min(rows.len().saturating_sub(1));
    }

    /// An op ended: its message (or error), and the approve question when
    /// a plugin now waits for one.
    pub fn finished(&mut self, outcome: PluginOutcome, now: Instant, guard: std::time::Duration) {
        self.busy = None;
        match outcome.result {
            Ok(message) => {
                self.message = Some(message);
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error);
                self.message = None;
            }
        }
        if let Some((name, permissions)) = outcome.approve {
            self.tab = Tab::Installed;
            self.detail = false;
            self.filtering = false;
            if let Some(i) = self.plugins.iter().position(|p| p.name == name) {
                self.selected = i;
            }
            self.scroll = 0;
            self.confirm = Some(Confirm::Approve { name, permissions });
            self.guard_until = Some(now + guard);
        }
    }

    pub fn selected_plugin(&self) -> Option<&PluginInfo> {
        self.plugins.get(self.selected)
    }

    /// Browse's rows: indexes into `catalog.available` that match the filter.
    pub fn browse_rows(&self) -> Vec<usize> {
        let query = self.filter.to_lowercase();
        self.catalog
            .available
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                query.is_empty()
                    || a.name.to_lowercase().contains(&query)
                    || a.description.to_lowercase().contains(&query)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn selected_available(&self) -> Option<&Available> {
        let rows = self.browse_rows();
        rows.get(self.browse_selected)
            .and_then(|&i| self.catalog.available.get(i))
    }

    /// Whether a plugin of this name is installed.
    fn installed(&self, name: &str) -> bool {
        self.plugins.iter().any(|p| p.name == name) || self.catalog.locked.contains_key(name)
    }

    fn rows(&self) -> usize {
        match self.tab {
            Tab::Installed => self.plugins.len(),
            Tab::Browse => self.browse_rows().len(),
        }
    }

    fn cursor(&mut self) -> &mut usize {
        match self.tab {
            Tab::Installed => &mut self.selected,
            Tab::Browse => &mut self.browse_selected,
        }
    }

    /// What `key` does here, at `now`.
    pub fn key(&mut self, key: &KeyEvent, now: Instant) -> PluginsStep {
        let typed = super::keys::typed_char(key);
        if let Some(confirm) = self.confirm.take() {
            if self.guard_until.is_some_and(|until| now < until) {
                // Typed ahead of the question: nothing is answered.
                self.confirm = Some(confirm);
                return PluginsStep::Stay;
            }
            self.guard_until = None;
            self.scroll = 0;
            // Only `y` goes on; any other key keeps things as they are.
            let yes = typed.map(|c| c.to_ascii_lowercase()) == Some('y');
            if !yes {
                // ↑↓ scroll a long permission list without answering.
                if matches!(key.code, KeyCode::Up | KeyCode::Down) {
                    self.scroll = if key.code == KeyCode::Up {
                        self.scroll.saturating_sub(1)
                    } else {
                        self.scroll + 1
                    };
                    self.confirm = Some(confirm);
                    return PluginsStep::Stay;
                }
                self.message = Some(match &confirm {
                    Confirm::Approve { name, .. } => {
                        format!("{name} not approved; it stays off (a approves it later)")
                    }
                    Confirm::Remove(name) => format!("kept {name}"),
                });
                return PluginsStep::Stay;
            }
            let op = match confirm {
                Confirm::Approve { name, permissions } => PluginOp::Approve { name, permissions },
                Confirm::Remove(name) => PluginOp::Remove(name),
            };
            self.busy = Some(op.progress());
            self.error = None;
            self.message = None;
            return PluginsStep::Run(op);
        }
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Up => self.browse_selected = self.browse_selected.saturating_sub(1),
                KeyCode::Down => {
                    self.browse_selected =
                        (self.browse_selected + 1).min(self.rows().saturating_sub(1));
                }
                _ => {
                    if let Some(c) = typed {
                        self.filter.push(c);
                        self.browse_selected = 0;
                    }
                }
            }
            return PluginsStep::Stay;
        }
        match (key.code, typed) {
            (KeyCode::Esc, _) if self.detail => {
                self.detail = false;
                self.scroll = 0;
            }
            (KeyCode::Esc, _) => return PluginsStep::Close,
            (KeyCode::Tab | KeyCode::BackTab, _) => {
                self.tab = match self.tab {
                    Tab::Installed => Tab::Browse,
                    Tab::Browse => Tab::Installed,
                };
                self.detail = false;
                self.scroll = 0;
            }
            (KeyCode::Enter, _) => {
                self.detail = !self.detail && self.rows() > 0;
                self.scroll = 0;
            }
            (KeyCode::Up, _) if self.detail => self.scroll = self.scroll.saturating_sub(1),
            (KeyCode::Down, _) if self.detail => self.scroll += 1,
            (KeyCode::Up, _) => {
                let cursor = self.cursor();
                *cursor = cursor.saturating_sub(1);
            }
            (KeyCode::Down, _) => {
                let last = self.rows().saturating_sub(1);
                let cursor = self.cursor();
                *cursor = (*cursor + 1).min(last);
            }
            (_, Some('R')) => return self.start(PluginOp::RefreshRegistries),
            (_, Some('/')) if self.tab == Tab::Browse => {
                self.filtering = true;
                self.detail = false;
            }
            (_, Some(c)) => return self.letter(c.to_ascii_lowercase()),
            _ => {}
        }
        PluginsStep::Stay
    }

    /// An op, unless another one still runs.
    fn start(&mut self, op: PluginOp) -> PluginsStep {
        if let Some(busy) = &self.busy {
            self.error = Some(format!("wait: {busy}"));
            return PluginsStep::Stay;
        }
        self.error = None;
        self.message = None;
        self.busy = Some(op.progress());
        PluginsStep::Run(op)
    }

    fn refuse(&mut self, why: String) -> PluginsStep {
        self.error = Some(why);
        self.message = None;
        PluginsStep::Stay
    }

    fn letter(&mut self, c: char) -> PluginsStep {
        if let Some(busy) = &self.busy
            && "aedrui".contains(c)
        {
            return self.refuse(format!("wait: {busy}"));
        }
        if self.tab == Tab::Browse {
            if c != 'i' {
                return PluginsStep::Stay;
            }
            let Some(a) = self.selected_available().cloned() else {
                return PluginsStep::Stay;
            };
            if self.installed(&a.name) {
                return self.refuse(format!("{} is already installed (u updates it)", a.name));
            }
            if a.latest.is_none() {
                return self.refuse(format!("{} needs a newer h7", a.name));
            }
            return self.start(PluginOp::Install {
                registry: a.registry,
                name: a.name,
            });
        }
        let Some(p) = self.selected_plugin().cloned() else {
            return PluginsStep::Stay;
        };
        let name = p.name.clone();
        match c {
            'a' => match (p.state, p.permissions) {
                (PluginState::NeedsApproval, Some(permissions)) => {
                    self.error = None;
                    self.message = None;
                    self.scroll = 0;
                    self.confirm = Some(Confirm::Approve { name, permissions });
                    PluginsStep::Stay
                }
                (state, _) => self.refuse(format!(
                    "{name} is {}; nothing to approve",
                    state_word(state)
                )),
            },
            'e' if p.state == PluginState::Loaded => {
                self.refuse(format!("{name} is already enabled"))
            }
            'e' => self.start(PluginOp::Enable(name)),
            'd' if p.state == PluginState::Disabled => {
                self.refuse(format!("{name} is already disabled"))
            }
            'd' => self.start(PluginOp::Disable(name)),
            'u' | 'r' if !self.catalog.locked.contains_key(&name) => self.refuse(format!(
                "{name} was not installed from a registry; it is a folder of your own"
            )),
            'u' => self.start(PluginOp::Update(name)),
            'r' => {
                self.error = None;
                self.message = None;
                self.confirm = Some(Confirm::Remove(name));
                PluginsStep::Stay
            }
            _ => PluginsStep::Stay,
        }
    }

    /// The Installed rows: a state glyph, the name, its commands (or why it
    /// failed), and version, update and state on the right.
    pub fn installed_entries(&self, g: &Glyphs) -> Vec<Entry> {
        self.plugins
            .iter()
            .map(|p| {
                let (glyph, tone) = state_mark(p.state, g);
                let detail = match (p.state, &p.detail) {
                    (PluginState::Failed | PluginState::Blocked, Some(why)) => sanitize(why),
                    _ => commands_text(&p.commands),
                };
                let mut tag = Vec::new();
                if let Some(version) = self.catalog.version_of(&p.name) {
                    tag.push(sanitize(version));
                }
                if let Some(latest) = self.catalog.update_for(&p.name) {
                    tag.push(format!("update {}", sanitize(latest)));
                }
                tag.push(state_word(p.state).to_owned());
                Entry {
                    label: sanitize(&p.name),
                    detail,
                    tag: tag.join(&format!(" {} ", g.sep)),
                    current: false,
                    disabled: None,
                    danger: false,
                    lead: vec![Lead {
                        text: format!("{glyph} "),
                        style: LeadStyle::Tone(tone),
                    }],
                    tag_tone: Some(tone),
                }
            })
            .collect()
    }

    /// The Browse rows: name, description, latest version; installed ones marked.
    pub fn browse_entries(&self, g: &Glyphs) -> Vec<Entry> {
        self.browse_rows()
            .into_iter()
            .map(|i| {
                let a = &self.catalog.available[i];
                let installed = self.installed(&a.name);
                let version = a
                    .latest
                    .as_deref()
                    .map_or_else(|| "needs a newer h7".to_owned(), sanitize);
                let tag = if installed {
                    format!("{version} {} installed", g.sep)
                } else {
                    version
                };
                let (glyph, tone) = if installed {
                    (g.done, Tone::Ok)
                } else {
                    (g.dot_off, Tone::Dim)
                };
                Entry {
                    label: sanitize(&a.name),
                    detail: sanitize(&a.description),
                    tag,
                    current: false,
                    disabled: None,
                    danger: false,
                    lead: vec![Lead {
                        text: format!("{glyph} "),
                        style: LeadStyle::Tone(tone),
                    }],
                    tag_tone: installed.then_some(Tone::Ok),
                }
            })
            .collect()
    }

    /// The details card's title.
    pub fn detail_title(&self) -> String {
        match &self.confirm {
            Some(Confirm::Approve { name, .. }) => format!("Approve {name}"),
            Some(Confirm::Remove(name)) => format!("Remove {name}"),
            None => match self.tab {
                Tab::Installed => self
                    .selected_plugin()
                    .map_or_else(String::new, |p| format!("Plugin {}", p.name)),
                Tab::Browse => self
                    .selected_available()
                    .map_or_else(String::new, |a| format!("Plugin {}/{}", a.registry, a.name)),
            },
        }
    }

    /// Whether the card (details or the approve question) is shown instead of the list.
    pub fn shows_card(&self) -> bool {
        self.detail || matches!(self.confirm, Some(Confirm::Approve { .. }))
    }

    /// The card's rows, `width` columns wide: the approve question's full
    /// permission list, else the selected plugin's details.
    pub fn card_lines(&self, width: usize) -> Vec<String> {
        let width = width.max(20);
        if let Some(Confirm::Approve { name, permissions }) = &self.confirm {
            let mut lines = vec![format!("plugin {} asks to:", sanitize(name))];
            let asks = permissions.describe();
            if asks.is_empty() {
                lines.push("  (nothing)".to_owned());
            }
            for ask in asks {
                lines.extend(wrap(&format!("- {}", sanitize(&ask)), width, "  ", "    "));
            }
            if let Some(note) = net_note(name, permissions) {
                lines.push(String::new());
                lines.extend(wrap(&note, width, "", ""));
            }
            return lines;
        }
        let fields = match self.tab {
            Tab::Installed => self.installed_fields(),
            Tab::Browse => self.browse_fields(),
        };
        let mut lines = Vec::new();
        for (name, value) in fields {
            let first = format!("{name:<10}");
            lines.extend(wrap(&value, width, &first, &" ".repeat(10)));
        }
        lines
    }

    fn installed_fields(&self) -> Vec<(&'static str, String)> {
        let Some(p) = self.selected_plugin() else {
            return Vec::new();
        };
        let manifest = self.catalog.manifests.get(&p.name);
        let locked = self.catalog.locked.get(&p.name);
        let mut fields = vec![("plugin", sanitize(&p.name))];
        let mut state = state_word(p.state).to_owned();
        if let Some(why) = &p.detail {
            state.push_str(&format!(": {}", sanitize(why)));
        }
        fields.push(("state", state));
        if let Some(version) = self.catalog.version_of(&p.name) {
            let mut text = sanitize(version);
            if let Some(latest) = self.catalog.update_for(&p.name) {
                text.push_str(&format!(" ({} available, u updates)", sanitize(latest)));
            }
            fields.push(("version", text));
        }
        let about = manifest.and_then(|m| m.description.clone()).or_else(|| {
            self.catalog
                .available
                .iter()
                .find(|a| a.name == p.name)
                .map(|a| a.description.clone())
        });
        if let Some(about) = about.filter(|a| !a.is_empty()) {
            fields.push(("about", sanitize(&about)));
        }
        fields.push(("commands", commands_text(&p.commands)));
        fields.push((
            "tools",
            if p.tools.is_empty() {
                "-".to_owned()
            } else {
                sanitize(&p.tools.join(", "))
            },
        ));
        fields.push((
            "source",
            match locked {
                Some(l) => format!(
                    "{} registry, {}",
                    sanitize(&l.registry),
                    sanitize(&l.source)
                ),
                None => "a folder of your own in plugins/".to_owned(),
            },
        ));
        let permissions = p
            .permissions
            .clone()
            .or_else(|| manifest.map(|m| m.permissions.clone()))
            .unwrap_or_default();
        permission_fields(&mut fields, &permissions);
        fields
    }

    fn browse_fields(&self) -> Vec<(&'static str, String)> {
        let Some(a) = self.selected_available() else {
            return Vec::new();
        };
        let mut fields = vec![
            ("plugin", sanitize(&a.name)),
            ("registry", sanitize(&a.registry)),
            (
                "latest",
                a.latest
                    .as_deref()
                    .map_or_else(|| "none runs on this h7".to_owned(), sanitize),
            ),
        ];
        if let Some(version) = self.catalog.version_of(&a.name) {
            fields.push(("installed", sanitize(version)));
        } else if self.installed(&a.name) {
            fields.push(("installed", "yes".to_owned()));
        }
        if !a.description.is_empty() {
            fields.push(("about", sanitize(&a.description)));
        }
        fields.push(("source", sanitize(&a.source)));
        permission_fields(&mut fields, &a.permissions);
        fields
    }

    /// The dim line under the list or card: the question, what runs, the
    /// last error or message, else the keys.
    pub fn note(&self, g: &Glyphs) -> String {
        let s = g.sep;
        match &self.confirm {
            Some(Confirm::Approve { name, .. }) => return format!("approve {name}? y/n"),
            Some(Confirm::Remove(name)) => {
                return format!("remove {name}? its data in plugin-data/ stays. y/n");
            }
            None => {}
        }
        if let Some(busy) = &self.busy {
            return busy.clone();
        }
        if let Some(error) = &self.error {
            return sanitize(error);
        }
        if let Some(message) = &self.message {
            return sanitize(message);
        }
        if self.filtering {
            return format!("filter: {}_  {s} enter done {s} esc clear", self.filter);
        }
        match (self.tab, self.detail) {
            (Tab::Installed, true) => {
                format!("esc back {s} a approve {s} e/d enable/disable {s} u update {s} r remove")
            }
            (Tab::Browse, true) => format!("esc back {s} i install"),
            (Tab::Installed, false) => {
                let waiting = self
                    .plugins
                    .iter()
                    .filter(|p| p.state == PluginState::NeedsApproval)
                    .count();
                let mut text = format!("{} installed", self.plugins.len());
                match waiting {
                    0 => {}
                    1 => text.push_str(&format!(" {s} 1 needs approval")),
                    n => text.push_str(&format!(" {s} {n} need approval")),
                }
                text.push_str(&format!(
                    " {s} a approve {s} e/d on/off {s} u update {s} r remove {s} R refresh"
                ));
                text
            }
            (Tab::Browse, false) => {
                if self.catalog_loaded && self.catalog.registries == 0 {
                    return "no registries: `h7 registry add <name> <url>` adds one".to_owned();
                }
                if let Some(first) = self.catalog.unfetched.first() {
                    return format!("registry {first} was never fetched {s} R fetches it");
                }
                let mut text = format!("{} in the registries", self.catalog.available.len());
                if !self.filter.is_empty() {
                    text.push_str(&format!(" {s} filter {}", self.filter));
                }
                text.push_str(&format!(" {s} / filter {s} i install {s} R refresh"));
                text
            }
        }
    }
}

fn permission_fields(fields: &mut Vec<(&'static str, String)>, permissions: &PermissionSet) {
    let asks = permissions.describe();
    if asks.is_empty() {
        fields.push(("asks", "nothing".to_owned()));
    }
    for (i, ask) in asks.iter().enumerate() {
        fields.push((if i == 0 { "asks to" } else { "" }, sanitize(ask)));
    }
}

/// `/a /b`, or `-`.
fn commands_text(commands: &[String]) -> String {
    if commands.is_empty() {
        return "-".to_owned();
    }
    commands
        .iter()
        .map(|c| format!("/{}", sanitize(c)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a state is called on screen.
pub fn state_word(state: PluginState) -> &'static str {
    match state {
        PluginState::Loaded => "loaded",
        PluginState::NeedsApproval => "needs approval",
        PluginState::Disabled => "disabled",
        PluginState::Failed => "failed",
        PluginState::Blocked => "blocked",
        PluginState::Unknown => "unknown",
    }
}

fn state_mark(state: PluginState, g: &Glyphs) -> (&'static str, Tone) {
    match state {
        PluginState::Loaded => (g.done, Tone::Ok),
        PluginState::NeedsApproval => (g.pending, Tone::Warn),
        PluginState::Disabled => (g.dot_off, Tone::Dim),
        PluginState::Failed | PluginState::Blocked => (g.failed, Tone::Err),
        PluginState::Unknown => (g.pending, Tone::Dim),
    }
}

/// The CLI's note under a network permission (`h7 plugin approve` prints it too).
fn net_note(name: &str, asked: &PermissionSet) -> Option<String> {
    if asked.net.is_empty() {
        return None;
    }
    Some(format!(
        "note: H7 has no secrets store. A token in config.toml travels with your profile; \
         keep tokens for {name} in a file in plugin-data/{name}/, which never leaves this machine."
    ))
}

/// Word-wraps `text` to `width` columns, `first` before the first line and
/// `rest` before the others.
fn wrap(text: &str, width: usize, first: &str, rest: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = first.to_owned();
    let mut empty = true;
    for word in text.split_whitespace() {
        let room = width.saturating_sub(display_width(&line));
        let needed = display_width(word) + usize::from(!empty);
        if !empty && needed > room {
            lines.push(std::mem::replace(&mut line, rest.to_owned()));
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crossterm::event::KeyModifiers;
    use std::time::Duration;

    pub fn plugin(name: &str, state: PluginState) -> PluginInfo {
        PluginInfo {
            name: name.into(),
            state,
            detail: None,
            commands: vec![format!("{name}-cmd")],
            tools: Vec::new(),
            status: false,
            permissions: None,
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        }
    }

    fn git() -> PermissionSet {
        PermissionSet {
            exec: vec!["git".into()],
            ..Default::default()
        }
    }

    fn catalog() -> Catalog {
        let mut locked = BTreeMap::new();
        locked.insert(
            "notes".to_owned(),
            LockedPlugin {
                version: "1.0.0".into(),
                registry: "default".into(),
                source: "https://example.invalid/notes.git".into(),
            },
        );
        let available = |name: &str, latest: Option<&str>| Available {
            registry: "default".into(),
            name: name.into(),
            description: format!("{name} does things"),
            source: format!("https://example.invalid/{name}.git"),
            latest: latest.map(str::to_owned),
            permissions: git(),
        };
        Catalog {
            locked,
            manifests: BTreeMap::new(),
            available: vec![
                available("gitstat", Some("0.3.0")),
                available("new-h7-only", None),
                available("notes", Some("1.2.0")),
            ],
            unfetched: Vec::new(),
            registries: 1,
        }
    }

    fn view() -> PluginsView {
        let mut view = PluginsView::default();
        let mut waiting = plugin("gitstat", PluginState::NeedsApproval);
        waiting.permissions = Some(git());
        view.listed(vec![plugin("notes", PluginState::Loaded), waiting]);
        view.catalogued(catalog());
        view
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ch(c: char) -> KeyEvent {
        press(KeyCode::Char(c))
    }

    fn g() -> &'static Glyphs {
        &crate::tui::glyphs::UNICODE
    }

    #[test]
    fn installed_rows_show_state_version_and_updates() {
        let view = view();
        let rows = view.installed_entries(g());
        assert_eq!(rows[0].label, "gitstat");
        assert_eq!(rows[0].tag, "needs approval");
        assert_eq!(rows[0].tag_tone, Some(Tone::Warn));
        assert_eq!(rows[1].label, "notes");
        assert_eq!(rows[1].detail, "/notes-cmd");
        assert_eq!(
            rows[1].tag,
            format!("1.0.0 {s} update 1.2.0 {s} loaded", s = g().sep)
        );
    }

    #[test]
    fn a_failed_plugin_says_why() {
        let mut view = PluginsView::default();
        let mut broken = plugin("broken", PluginState::Failed);
        broken.detail = Some("init.luau:1: oops".into());
        view.listed(vec![broken]);
        let rows = view.installed_entries(g());
        assert_eq!(rows[0].detail, "init.luau:1: oops");
        assert_eq!(rows[0].tag, "failed");
    }

    #[test]
    fn browse_marks_installed_ones_and_filters() {
        let mut view = view();
        let now = Instant::now();
        view.key(&press(KeyCode::Tab), now);
        assert_eq!(view.tab, Tab::Browse);
        let rows = view.browse_entries(g());
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].tag, format!("0.3.0 {} installed", g().sep));
        assert_eq!(rows[1].tag, "needs a newer h7");
        view.key(&ch('/'), now);
        for c in "NOTE".chars() {
            view.key(&ch(c), now);
        }
        assert_eq!(view.browse_rows().len(), 1);
        assert_eq!(view.selected_available().unwrap().name, "notes");
        view.key(&press(KeyCode::Enter), now);
        assert!(!view.filtering);
        assert_eq!(view.filter, "NOTE");
        view.key(&ch('/'), now);
        view.key(&press(KeyCode::Esc), now);
        assert_eq!(view.browse_rows().len(), 3);
    }

    #[test]
    fn install_only_what_is_not_installed_and_runs_here() {
        let mut view = view();
        let now = Instant::now();
        view.key(&press(KeyCode::Tab), now);
        assert_eq!(view.key(&ch('i'), now), PluginsStep::Stay);
        assert_eq!(
            view.error.as_deref(),
            Some("gitstat is already installed (u updates it)")
        );
        view.key(&press(KeyCode::Down), now);
        view.key(&ch('i'), now);
        assert_eq!(view.error.as_deref(), Some("new-h7-only needs a newer h7"));
        let mut fresh = view.catalog.clone();
        fresh.available.push(Available {
            registry: "default".into(),
            name: "zz".into(),
            latest: Some("1.0.0".into()),
            ..Default::default()
        });
        view.catalogued(fresh);
        view.key(&press(KeyCode::Down), now);
        view.key(&press(KeyCode::Down), now);
        assert_eq!(
            view.key(&ch('i'), now),
            PluginsStep::Run(PluginOp::Install {
                registry: "default".into(),
                name: "zz".into()
            })
        );
        assert_eq!(view.note(g()), "installing default/zz...");
        // One op at a time.
        assert_eq!(view.key(&ch('R'), now), PluginsStep::Stay);
        assert_eq!(
            view.error.as_deref(),
            Some("wait: installing default/zz...")
        );
    }

    #[test]
    fn a_shows_every_permission_and_only_y_approves() {
        let mut view = view();
        let now = Instant::now();
        assert_eq!(view.key(&ch('a'), now), PluginsStep::Stay);
        assert!(view.shows_card());
        assert_eq!(view.detail_title(), "Approve gitstat");
        assert_eq!(
            view.card_lines(60),
            ["plugin gitstat asks to:", "  - run git"]
        );
        assert_eq!(view.note(g()), "approve gitstat? y/n");
        view.key(&ch('n'), now);
        assert_eq!(view.confirm, None);
        view.key(&ch('a'), now);
        assert_eq!(
            view.key(&ch('y'), now),
            PluginsStep::Run(PluginOp::Approve {
                name: "gitstat".into(),
                permissions: git()
            })
        );
        view.busy = None;
        // Nothing to approve on a loaded plugin.
        view.key(&press(KeyCode::Down), now);
        view.key(&ch('a'), now);
        assert_eq!(view.confirm, None);
        assert_eq!(
            view.error.as_deref(),
            Some("notes is loaded; nothing to approve")
        );
    }

    #[test]
    fn an_approval_after_an_install_ignores_keys_typed_ahead() {
        let mut view = view();
        let now = Instant::now();
        view.tab = Tab::Browse;
        view.finished(
            PluginOutcome {
                result: Ok("installed gitstat 0.3.0 (needs approval)".into()),
                approve: Some(("gitstat".into(), git())),
            },
            now,
            Duration::from_secs(1),
        );
        assert_eq!(view.tab, Tab::Installed);
        assert_eq!(view.selected_plugin().unwrap().name, "gitstat");
        assert_eq!(view.key(&ch('y'), now), PluginsStep::Stay);
        assert!(view.confirm.is_some());
        let later = now + Duration::from_secs(2);
        assert!(matches!(
            view.key(&ch('y'), later),
            PluginsStep::Run(PluginOp::Approve { .. })
        ));
    }

    #[test]
    fn enable_disable_update_and_remove() {
        let mut view = view();
        let now = Instant::now();
        view.key(&press(KeyCode::Down), now); // notes, loaded
        view.key(&ch('e'), now);
        assert_eq!(view.error.as_deref(), Some("notes is already enabled"));
        assert_eq!(
            view.key(&ch('d'), now),
            PluginsStep::Run(PluginOp::Disable("notes".into()))
        );
        view.finished(
            PluginOutcome {
                result: Ok("disabled notes".into()),
                approve: None,
            },
            now,
            Duration::ZERO,
        );
        assert_eq!(view.note(g()), "disabled notes");
        assert_eq!(
            view.key(&ch('u'), now),
            PluginsStep::Run(PluginOp::Update("notes".into()))
        );
        view.busy = None;
        assert_eq!(view.key(&ch('r'), now), PluginsStep::Stay);
        assert_eq!(
            view.note(g()),
            "remove notes? its data in plugin-data/ stays. y/n"
        );
        assert_eq!(
            view.key(&ch('y'), now),
            PluginsStep::Run(PluginOp::Remove("notes".into()))
        );
        assert_eq!(view.note(g()), "removing notes...");
        view.busy = None;
        // A plugin of the user's own is neither updated nor removed here.
        view.key(&press(KeyCode::Up), now); // gitstat: not in the lock
        view.key(&ch('r'), now);
        assert_eq!(view.confirm, None);
        assert!(
            view.error
                .as_deref()
                .unwrap()
                .contains("folder of your own")
        );
    }

    #[test]
    fn enter_shows_details_and_esc_goes_back_then_closes() {
        let mut view = view();
        let now = Instant::now();
        view.key(&press(KeyCode::Down), now);
        view.key(&press(KeyCode::Enter), now);
        assert!(view.detail);
        let lines = view.card_lines(70);
        assert!(lines.contains(&"plugin    notes".to_owned()), "{lines:?}");
        assert!(
            lines.contains(&"version   1.0.0 (1.2.0 available, u updates)".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"commands  /notes-cmd".to_owned()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"about     notes does things".to_owned()),
            "{lines:?}"
        );
        assert_eq!(view.key(&press(KeyCode::Esc), now), PluginsStep::Stay);
        assert!(!view.detail);
        assert_eq!(view.key(&press(KeyCode::Esc), now), PluginsStep::Close);
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("x", "1.0.0"));
    }

    #[test]
    fn wrap_keeps_words_and_indents() {
        assert_eq!(
            wrap("one two three four", 12, "- ", "  "),
            ["- one two", "  three four"]
        );
    }
}
