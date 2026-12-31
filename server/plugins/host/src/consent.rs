//! Asking the person before an install (spec 9.3: the server never blocks
//! on a client, so asking is a Prompt node any client answers, first answer
//! wins, with a timeout; Task 16 implements [`Consent`] over the prompt
//! desk).
//!
//! What is asked comes from the schema (contract spec 7.4): a scope with
//! `consent = "install"` is asked at install, one with `"first_use"` the
//! first time the plugin calls into it. A default plugin is never
//! installed through a prompt, so it is asked both kinds on first use.

use std::future::Future;
use std::pin::Pin;

use h7_services_api::{registry, rt};
use semver::Version;

use crate::catalog::Uses;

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
    /// The dependencies installed with it, as `name version (tier)`.
    pub dependencies: Vec<String>,
    /// The `consent = "install"` scopes of every build installed. Saying
    /// install agrees to each, and the lock records it until the person
    /// takes it back.
    pub scopes: Vec<Asked>,
}

impl Ask {
    /// The prompt's text.
    pub fn question(&self) -> String {
        let mut q = format!("Install {} {} ({})?", self.name, self.version, self.tier);
        if self.tools.is_empty() {
            q.push_str(" It uses no services.");
        } else {
            q.push_str(&format!(" It may use: {}.", self.tools.join(", ")));
        }
        if !self.dependencies.is_empty() {
            q.push_str(&format!(
                " It also installs: {}.",
                self.dependencies.join(", ")
            ));
        }
        for s in &self.scopes {
            let who = if s.plugin == self.name {
                "It"
            } else {
                s.plugin.as_str()
            };
            q.push_str(&format!(" {who} asks for {}: {}", s.tool, s.doc));
            q.push_str(&reason(s.why.as_deref()));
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
