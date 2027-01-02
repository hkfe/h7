//! Asking the person before an install (spec 9.3: the server never blocks
//! on a client, so asking is a Prompt node any client answers, first answer
//! wins, with a timeout; Task 16 implements [`Consent`] over the prompt
//! desk).
//!
//! What is asked comes from the schema (contract spec 7.4): a scope with
//! `consent = "install"` is asked at install, one with `"first_use"` the
//! first time the plugin calls into it. A default plugin is never
//! installed through a prompt, so it is asked both kinds on first use.
//!
//! A preset a plugin ships (`backends/<id>.toml`, plugin API v3 V2.8) is
//! asked with its program and arguments, and asked again whenever they
//! change: the lock keeps a hash of them per preset.

use std::future::Future;
use std::pin::Pin;

use h7_services_api::{registry, rt};
use semver::Version;

use crate::catalog::Uses;
use crate::grant_diff::GrantDiff;
use crate::trust_card::TrustCard;

/// A boxed future that may cross threads.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The prompt's answers, in the order a client shows them.
pub const CHOICES: [&str; 2] = ["install", "cancel"];

/// A scope the person is asked to agree to: its `consent` is not `none`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    /// The service's key.
    pub key: &'static str,
    pub def: &'static rt::ScopeDef,
}

impl Scope {
    /// Its tool, `<key>:<scope>`.
    pub fn tool(&self) -> String {
        format!("{}:{}", self.key, self.def.name)
    }

    /// Asked at install (else on first use).
    pub fn at_install(&self) -> bool {
        self.def.consent == rt::Consent::Install
    }
}

/// The scope `tool` (`<key>:<scope>`) names, when the person is asked
/// before a plugin uses it.
pub fn scope(tool: &str) -> Option<Scope> {
    let (key, name) = tool.split_once(':')?;
    let grant = registry::grant(key)?;
    let def = grant.scope(name)?;
    (def.consent != rt::Consent::None).then_some(Scope {
        key: grant.key,
        def,
    })
}

/// The scope that holds `service.method`, when the person is asked before
/// a plugin calls it.
pub fn scope_of(service: &str, method: &str) -> Option<Scope> {
    scope(registry::method(service, method)?.requires.tool)
}

/// Whether the switch for the grant tool `tool` starts off in an agent
/// install request (plugin API v3 17.5): a sensitive scope (the three hook
/// scopes are), one asked at install, a program (`exec:<program>`) or a
/// host (`net:<host>`), which name no scope. Events (`<key>:subscribe`)
/// come with their service and start on, as every other scope does.
pub fn starts_off(tool: &str) -> bool {
    if tool.ends_with(":subscribe") {
        return false;
    }
    crate::catalog::scope_of_tool(tool)
        .is_none_or(|s| s.sensitive || s.consent == rt::Consent::Install)
}

/// The scopes a plugin with these tools is asked to agree to, by tool.
pub fn held(uses: &Uses) -> Vec<Scope> {
    uses.tools.iter().filter_map(|t| scope(t)).collect()
}

/// One scope an install asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The plugin that would hold it.
    pub plugin: String,
    /// The scope's tool, `<key>:<scope>`.
    pub tool: String,
    /// What the person agrees to (the scope's `doc`).
    pub doc: String,
    /// The plugin's reason, from its `[services]` entry.
    pub why: Option<String>,
}

/// What one install asks about: the plugin asked for, and what comes
/// with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub name: String,
    pub version: Version,
    pub tier: String,
    /// The tools its grant would hold, over every build installed.
    pub tools: Vec<String>,
    /// The new dependencies installed with it, as `name version (tier)`.
    /// A plugin it updates is in `updates` instead.
    pub dependencies: Vec<String>,
    /// The `consent = "install"` scopes of every build installed. Saying
    /// install agrees to each, and the lock records it until the person
    /// takes it back. For an update, only the ones it adds.
    pub scopes: Vec<Asked>,
    /// The presets a yes lets run: new ones, and ones whose program or
    /// arguments changed since the person agreed.
    pub presets: Vec<AskedPreset>,
    /// The installed plugins it updates (plugin API v3 17.2): the
    /// question shows only what each adds and drops. When the plugin
    /// asked for adds nothing sensitive, `name` is the first update that
    /// does, so the question leads with what needs the yes.
    pub updates: Vec<Update>,
    /// The trust card of the plugin the question leads with (plugin API
    /// v3 17.3). The question ends with its author, checks and labels;
    /// the rest of the card is what the question already says.
    pub card: Option<TrustCard>,
}

/// One preset an install asks about: the agent a plugin adds and the
/// program it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedPreset {
    /// The plugin that ships it.
    pub plugin: String,
    /// Its backend id.
    pub id: String,
    /// Its name, as the backend list shows it.
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    /// The person agreed to another program or other arguments before.
    pub changed: bool,
}

impl AskedPreset {
    /// The sentence the question adds for it.
    pub fn text(&self) -> String {
        let who = &self.plugin;
        let run = if self.args.is_empty() {
            format!("`{}`", self.program)
        } else {
            format!("`{} {}`", self.program, self.args.join(" "))
        };
        if self.changed {
            format!(
                " {who} changed the agent {} ({}): it now runs {run}.",
                self.name, self.id
            )
        } else {
            format!(
                " {who} adds the agent {} ({}), which runs {run}.",
                self.name, self.id
            )
        }
    }
}

/// An installed plugin a change moves to a new build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub plugin: String,
    /// The version installed now.
    pub from: Version,
    /// The version it moves to.
    pub to: Version,
    pub tier: String,
    pub diff: GrantDiff,
}

impl Ask {
    /// The prompt's text.
    pub fn question(&self) -> String {
        let update = self.updates.iter().find(|u| u.plugin == self.name);
        let mut q = match update {
            Some(u) => format!(
                "Update {} {} to {} ({})?",
                self.name, u.from, self.version, self.tier
            ),
            None => format!("Install {} {} ({})?", self.name, self.version, self.tier),
        };
        // An update shows its diff; the tools are the new plugins' own.
        match (update, self.tools.is_empty()) {
            (None, true) => q.push_str(" It uses no services."),
            (None, false) => q.push_str(&format!(" It may use: {}.", self.tools.join(", "))),
            (Some(_), true) => {}
            (Some(_), false) => q.push_str(&format!(
                " The plugins it installs may use: {}.",
                self.tools.join(", ")
            )),
        }
        for u in &self.updates {
            let text = u.diff.text();
            if u.plugin == self.name {
                if !text.is_empty() {
                    q.push_str(&format!(" It {text}"));
                }
            } else if text.is_empty() {
                q.push_str(&format!(
                    " {} {} to {} ({}) keeps what it may do.",
                    u.plugin, u.from, u.to, u.tier
                ));
            } else {
                q.push_str(&format!(
                    " {} {} to {} ({}) {text}",
                    u.plugin, u.from, u.to, u.tier
                ));
            }
            // Its reason for each install scope it adds, as on install.
            let mut whys: Vec<&str> = Vec::new();
            for s in self.scopes.iter().filter(|s| s.plugin == u.plugin) {
                if let Some(w) = s.why.as_deref().filter(|w| !whys.contains(w)) {
                    whys.push(w);
                }
            }
            for w in whys {
                q.push_str(&reason(Some(w)));
            }
        }
        if !self.dependencies.is_empty() {
            q.push_str(&format!(
                " It also installs: {}.",
                self.dependencies.join(", ")
            ));
        }
        // An update's scopes are in its diff already.
        let updated = |p: &str| self.updates.iter().any(|u| u.plugin == p);
        for s in self.scopes.iter().filter(|s| !updated(&s.plugin)) {
            let who = if s.plugin == self.name {
                "It"
            } else {
                s.plugin.as_str()
            };
            q.push_str(&format!(" {who} asks for {}: {}", s.tool, s.doc));
            q.push_str(&reason(s.why.as_deref()));
        }
        for p in &self.presets {
            q.push_str(&p.text());
        }
        if let Some(card) = &self.card {
            q.push_str(&card.badges());
        }
        q
    }
}

/// " Its reason: <why>." for a reason the plugin gave, else nothing.
pub fn reason(why: Option<&str>) -> String {
    match why.map(str::trim).filter(|w| !w.is_empty()) {
        None => String::new(),
        Some(w) if w.ends_with(['.', '!', '?']) => format!(" Its reason: {w}"),
        Some(w) => format!(" Its reason: {w}."),
    }
}

/// Who answers an [`Ask`].
pub trait Consent: Send + Sync {
    /// `true` to install; `false` when declined or not answered in time.
    fn ask<'a>(&'a self, ask: Ask) -> BoxFuture<'a, bool>;
}
