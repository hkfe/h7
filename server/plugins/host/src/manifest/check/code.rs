//! The H7 lints (spec §13.2): what a plugin's code does, checked against
//! its manifest, without running it.
//!
//! - no raw colour (`"#rrggbb"`) outside `UI:Palette` (or 0.5's
//!   `Theme:Register`), and in a plugin
//!   with `ui`, every colour prop field written as a literal is a theme
//!   token (`h7/raw_colour`);
//! - `h7:GetService` only for declared services (`h7/service_undeclared`;
//!   the 0.6 local tables UI, Settings, Tasks and Input need no declaring),
//!   and every declared service is used (`h7/service_unused`, a warning).
//!   The local tables (Input, Settings, Tasks, UI) need no declaration, and
//!   a 0.6 schema service declared at its 1.x range skips the 0.5 member
//!   scopes.
//!   Reading a handle's `.Session` (an Invocation's, a Window's...) uses
//!   Sessions: H7 gives it only with sessions read;
//! - every `Handle:Method` on a schema service's handle is one of its
//!   calls in `registry::METHODS`, or a member the runtime adds
//!   (`h7/check_method_unknown`);
//! - every member called that needs a scope has it (`h7/scope_denied`);
//!   the problem names the scope to add;
//! - a `proposed` call is a warning and an `internal` one the plugin is
//!   not listed for an error (`h7/check_api_level`), and a call whose
//!   `since` is newer than the plugin API of `[h7] min` is an error
//!   (`h7/check_since`; plugin API v3 16.5);
//! - a parked call (`status = "parked"`) is a warning, an error from
//!   [`PARKED_REFUSES_FROM`](super::PARKED_REFUSES_FROM) on
//!   (`h7/check_parked`);
//! - each settings getter reads a declared setting of its type
//!   (`h7/setting_getter`);
//! - stores opened are declared, as the right kind (`h7/store_undeclared`),
//!   and a store's version has a migration from each older one
//!   (`h7/store_migration`);
//! - commands and keys registered (`Input:Command`, `Input:Key`) are
//!   declared (`h7/binding_undeclared`), and each declared one has a
//!   handler (`h7/lazy_undeclared`); a tool given a handler
//!   (`Tools:Handle`) is declared, and each declared one has one;
//! - each `Hooks:On("<point>", fn)` names a hook point the manifest
//!   declares as `[hooks.<key>]`, mapped through `registry::HOOKS`, and
//!   each declared point has a `Hooks:On` (`h7/check_binding_undeclared`,
//!   `h7/check_handler_missing`; plugin API v3 8.4);
//! - each `Schedule:On("<name>", fn)` and `Schedule:Set("<name>", ...)`
//!   names a job the manifest declares as `[schedule.<name>]`, and each
//!   declared job has a `Schedule:On` (a warning; plugin API v3 23.5);
//! - each `Context:Provide("<source>", handlers)` names a source the
//!   manifest declares as `[context.<source>]`, and each declared source
//!   has a `Context:Provide` (plugin API v3 23.3).
//!
//! The lints read names and literals: a handle is a local assigned from
//! `h7:GetService("<Name>")`. What they cannot see statically (a name built
//! at run time) they leave to the runtime, which checks again.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::{Code, codes};

use h7_services_api::registry::{self, METHODS};
use h7_services_api::rt;

use super::api::{
    BYPASS_MODE, COLOUR_PROPS, GETTERS, OBJECT_METHODS, RUNTIME_MEMBERS, TOKENS, raw_colour,
};
use super::lex::{Tok, Token, lex};
use crate::catalog;
use crate::manifest::parse::services;
use crate::manifest::problem::{Problem, Severity};
use crate::manifest::settings::{Kind, Setting};
use crate::manifest::{Manifest, Service};

/// How many missing store migrations one problem names.
const MIGRATIONS_SHOWN: usize = 5;

/// What a local name holds.
#[derive(Debug, Clone, PartialEq)]
enum Bound {
    /// A service handle, by the service's name in code.
    Service(&'static str),
    /// A schema service's handle, by its key: its members are the
    /// schema's calls (`registry::METHODS`).
    Schema(&'static str),
    /// `Settings:For(folder)`.
    SettingsView,
}

/// The kinds of binding a plugin registers in code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    Command,
    Key,
    Tool,
    Job,
    Source,
}

impl Binding {
    fn table(self) -> &'static str {
        match self {
            Binding::Command => "commands",
            Binding::Key => "keys",
            Binding::Tool => "tools",
            Binding::Job => "schedule",
            Binding::Source => "context",
        }
    }

    fn call(self) -> &'static str {
        match self {
            Binding::Command => "Input:Command",
            Binding::Key => "Input:Key",
            Binding::Tool => "Tools:Handle",
            Binding::Job => "Schedule:On",
            Binding::Source => "Context:Provide",
        }
    }
}

/// The lints over every file of a plugin.
pub(crate) struct Lints<'a> {
    m: &'a Manifest,
    out: Vec<Problem>,
    /// Declared services `GetService` asked for, by key.
    used: BTreeSet<&'static str>,
    /// Names registered in code, by kind.
    registered: BTreeMap<Binding, BTreeSet<String>>,
    /// Kinds registered with a name not known statically.
    dynamic: BTreeSet<Binding>,
    /// `Storage:Migrate(store, from)` calls.
    migrations: BTreeSet<(String, u32)>,
    /// The tools each declared schema service gives the plugin, by key
    /// (catalog::held). A service whose listed scopes are wrong is left
    /// out: another check reports it.
    tools: BTreeMap<String, BTreeSet<String>>,
    /// The level of a parked capability's problem on this H7.
    parked: Severity,
    /// The scopes the code's calls need that the grant does not hold, by
    /// service key: what `plugin migrate` adds.
    missing: BTreeMap<String, BTreeSet<String>>,
    /// The schema calls named on a schema service's handle, as
    /// `(service, call)`: the calls the check judged.
    calls: BTreeSet<(&'static str, &'static str)>,
    /// The hook points `Hooks:On` registers, by schema key.
    hooked: BTreeSet<&'static str>,
    /// A `Hooks:On` names its point with something other than a literal.
    hooked_dynamic: bool,
    /// The mount ids `UI:Mount` makes.
    mounts: BTreeSet<String>,
    /// A `UI:Mount` gives its id as something other than a literal.
    mounts_dynamic: bool,
}

/// The local table hook handlers are registered on (plugin API v3 8.4).
const HOOKS: &str = "Hooks";

/// One file's tokens and the names bound in it.
struct File<'a> {
    path: &'a str,
    t: Vec<Token>,
    /// For each opening bracket, the index of the bracket closing it (the
    /// end of the file when it is not closed); built once by [`pairs`].
    pairs: Vec<usize>,
    names: BTreeMap<String, Bound>,
    /// The `)` closing a call that gives a handle, such as
    /// `h7:GetService("UI")`, so a chained `:Method` resolves.
    closes: BTreeMap<usize, Bound>,
    /// Token ranges inside `UI:Palette(...)` or `Theme:Register(...)`.
    palettes: Vec<(usize, usize)>,
}

impl File<'_> {
    fn op(&self, i: usize, op: &str) -> bool {
        matches!(self.t.get(i), Some(Token { tok: Tok::Op(o), .. }) if o == op)
    }

    fn name(&self, i: usize) -> Option<&str> {
        match self.t.get(i) {
            Some(Token {
                tok: Tok::Name(n), ..
            }) => Some(n.as_str()),
            _ => None,
        }
    }

    fn string(&self, i: usize) -> Option<&str> {
        match self.t.get(i) {
            Some(Token {
                tok: Tok::Str(s), ..
            }) => Some(s.as_str()),
            _ => None,
        }
    }

    fn integer(&self, i: usize) -> Option<u32> {
        match self.t.get(i) {
            Some(Token {
                tok: Tok::Num(n), ..
            }) => n.parse().ok(),
            _ => None,
        }
    }

    /// +1 for an opening bracket at `i`, -1 for a closing one.
    fn bracket(&self, i: usize) -> isize {
        match self.t.get(i).map(|t| &t.tok) {
            Some(Tok::Op(o)) if matches!(o.as_str(), "(" | "{" | "[") => 1,
            Some(Tok::Op(o)) if matches!(o.as_str(), ")" | "}" | "]") => -1,
            _ => 0,
        }
    }

    /// The index of the bracket closing the one at `open` (the end of the
    /// file when it is not closed).
    fn close(&self, open: usize) -> usize {
        self.pairs.get(open).copied().unwrap_or(self.t.len())
    }

    /// What the expression ending at `i` holds: a bound local (not a
    /// field, `a.Settings`) or a call that gives a handle.
    fn receiver(&self, i: usize) -> Option<Bound> {
        if let Some(b) = self.closes.get(&i) {
            return Some(b.clone());
        }
        let name = self.name(i)?;
        if i > 0 && (self.op(i - 1, ".") || self.op(i - 1, ":")) {
            return None;
        }
        self.names.get(name).cloned()
    }

    /// The local a value at `i` is assigned to: `local x = <i>` or
    /// `local x: T = <i>`. Only a single local: in `local a, b = <i>, ...`
    /// the value's target is not followed.
    fn assigned(&self, i: usize) -> Option<String> {
        if i < 3 || !self.op(i - 1, "=") {
            return None;
        }
        if i >= 5 && self.op(i - 3, ":") && self.name(i - 2).is_some() {
            return (self.name(i - 5) == Some("local"))
                .then(|| self.name(i - 4).map(String::from))
                .flatten();
        }
        (self.name(i - 3) == Some("local"))
            .then(|| self.name(i - 2).map(String::from))
            .flatten()
    }

    /// The string literal at `i` when it is the whole value, so the token
    /// after it is one of `ends` (`"a" .. b` is not a literal).
    fn literal(&self, i: usize, ends: &[&str]) -> Option<&str> {
        let s = self.string(i)?;
        ends.iter().any(|e| self.op(i + 1, e)).then_some(s)
    }

    /// The token ending the call whose arguments start at `open`: the `)`
    /// of `f(...)`, the `}` of `f{...}`, or the string of `f"..."`. `None`
    /// when `open` starts no call.
    fn call_end(&self, open: usize) -> Option<usize> {
        if self.op(open, "(") || self.op(open, "{") {
            Some(self.close(open))
        } else {
            self.string(open).map(|_| open)
        }
    }

    /// The string literal that is the first argument of the call whose
    /// arguments start at `open`: `f("x")` (followed by one of `ends`) or
    /// `f"x"`.
    fn first_literal(&self, open: usize, ends: &[&str]) -> Option<&str> {
        if self.op(open, "(") {
            self.literal(open + 1, ends)
        } else {
            self.string(open)
        }
    }

    /// The table constructor that is the first argument of the call whose
    /// arguments start at `open`: `f({...})` or `f{...}`.
    fn first_table(&self, open: usize) -> Option<usize> {
        if self.op(open, "{") {
            Some(open)
        } else {
            (self.op(open, "(") && self.op(open + 1, "{")).then_some(open + 1)
        }
    }

    /// Whether the token at `k` follows a table separator or the opening `{`.
    fn starts_field(&self, k: usize) -> bool {
        k > 0 && (self.op(k - 1, "{") || self.op(k - 1, ",") || self.op(k - 1, ";"))
    }

    /// In the table constructor opening at `open`, the string given to
    /// `field`: `Some(Some(name))`, `Some(None)` when it is not a literal,
    /// `None` when the field is not there.
    fn field(&self, open: usize, field: &str) -> Option<Option<String>> {
        let end = self.close(open);
        let mut k = open + 1;
        while k < end {
            // `["<field>"] = value`
            let bracketed = self.op(k, "[")
                && self.string(k + 1) == Some(field)
                && self.op(k + 2, "]")
                && self.op(k + 3, "=")
                && self.starts_field(k);
            if bracketed {
                return Some(self.literal(k + 4, &[",", ";", "}"]).map(String::from));
            }
            // Skip a nested bracket whole: only top-level keys count.
            if self.bracket(k) > 0 {
                k = self.close(k) + 1;
                continue;
            }
            let key = self.name(k) == Some(field) && self.op(k + 1, "=") && self.starts_field(k);
            if key {
                return Some(self.literal(k + 2, &[",", ";", "}"]).map(String::from));
            }
            k += 1;
        }
        None
    }

    /// Whether the `:` at `i` names a method in a definition:
    /// `function a.b:Send(...)`.
    fn defines(&self, i: usize) -> bool {
        let mut k = i;
        while k >= 2 && self.name(k - 1).is_some() {
            if self.name(k - 2) == Some("function") {
                return true;
            }
            if !self.op(k - 2, ".") {
                return false;
            }
            k -= 2;
        }
        false
    }

    /// For each token, whether it is inside a `Theme:Register(...)`.
    fn in_palette(&self) -> Vec<bool> {
        let mut delta = vec![0isize; self.t.len() + 2];
        for &(a, b) in &self.palettes {
            delta[a] += 1;
            delta[b.min(self.t.len()) + 1] -= 1;
        }
        let mut depth = 0;
        (0..self.t.len())
            .map(|k| {
                depth += delta[k];
                depth > 0
            })
            .collect()
    }
}

/// For each token, the index of the bracket closing it when it opens one
/// (`tokens.len()` when not closed), else its own index. Any closing
/// bracket closes the innermost open one, as a depth count would.
pub(super) fn pairs(tokens: &[Token]) -> Vec<usize> {
    let mut out: Vec<usize> = (0..tokens.len()).collect();
    let mut open = Vec::new();
    for (k, t) in tokens.iter().enumerate() {
        match &t.tok {
            Tok::Op(o) if matches!(o.as_str(), "(" | "{" | "[") => {
                out[k] = tokens.len();
                open.push(k);
            }
            Tok::Op(o) if matches!(o.as_str(), ")" | "}" | "]") => {
                if let Some(start) = open.pop() {
                    out[start] = k;
                }
            }
            _ => {}
        }
    }
    out
}

/// Why `getter` may not read `s`, as services/settings.rs refuses it at
/// run time; `None` when it may. The base getter must match the kind; a
/// `Maybe` getter reads any setting of its kind, the plain one only a
/// setting that cannot be unset (not optional, or with a default).
fn getter_problem(s: &Setting, getter: &str) -> Option<String> {
    let key = &s.key;
    if s.secret {
        return Some(format!(
            "the setting {key:?} is a secret; read it with Secrets:Get"
        ));
    }
    let maybe = getter.starts_with("Maybe");
    let base = getter.strip_prefix("Maybe").unwrap_or(getter);
    if base != s.kind.getter() {
        let want = if maybe {
            format!("Maybe{}", s.kind.getter())
        } else {
            s.getter()
        };
        return Some(format!(
            "the setting {key:?} is {}{}; read it with Settings:{want}",
            if s.optional { "an optional " } else { "" },
            kind_name(s),
        ));
    }
    (!maybe && s.needs_maybe()).then(|| {
        format!(
            "the setting {key:?} is an optional {} with no default; read it with Settings:{}",
            kind_name(s),
            s.getter()
        )
    })
}

fn kind_name(s: &Setting) -> &'static str {
    match &s.kind {
        Kind::Bool => "bool",
        Kind::Int { .. } => "int",
        Kind::Float { .. } => "float",
        Kind::String { .. } => "string",
        Kind::Enum { .. } => "enum",
        Kind::List { .. } => "list",
        Kind::Path { .. } => "path",
        Kind::Model => "model",
    }
}

/// Whether a declared service grants `scope`: a named scope it holds, or a
/// parameter it lists something in.
fn grants(service: &Service, scope: &str) -> bool {
    service.scopes.iter().any(|s| s == scope)
        || service.params.get(scope).is_some_and(|v| !v.is_empty())
}

impl<'a> Lints<'a> {
    pub(crate) fn new(m: &'a Manifest) -> Lints<'a> {
        Lints {
            m,
            out: Vec::new(),
            used: BTreeSet::new(),
            registered: BTreeMap::new(),
            dynamic: BTreeSet::new(),
            migrations: BTreeSet::new(),
            tools: held_tools(m),
            parked: super::parked_level(&super::this_h7()),
            missing: BTreeMap::new(),
            calls: BTreeSet::new(),
            hooked: BTreeSet::new(),
            hooked_dynamic: false,
            mounts: BTreeSet::new(),
            mounts_dynamic: false,
        }
    }

    /// The scopes the files read so far call for that the grant does not
    /// hold, by service key.
    pub(crate) fn missing_scopes(&self) -> BTreeMap<String, BTreeSet<String>> {
        self.missing.clone()
    }

    /// The mount ids the files read so far make with `UI:Mount`; `None`
    /// when one is not a literal, so the set may be short.
    pub(crate) fn mounts(&self) -> Option<BTreeSet<String>> {
        (!self.mounts_dynamic).then(|| self.mounts.clone())
    }

    /// The schema calls the files read so far name, `(service, call)`.
    pub(crate) fn calls(&self) -> BTreeSet<(&'static str, &'static str)> {
        self.calls.clone()
    }

    fn at(&mut self, f: &File<'_>, i: usize, code: Code, message: String) -> &mut Problem {
        let mut p = Problem::core(&self.m.name, code, message);
        if let Some(t) = f.t.get(i) {
            p.at = Some((f.path.to_string(), t.line, t.col));
        }
        self.out.push(p);
        let last = self.out.len() - 1;
        &mut self.out[last]
    }

    fn key(&mut self, key: Vec<String>, code: Code, message: String) {
        self.out
            .push(Problem::core(&self.m.name, code, message).with_key(key));
    }

    /// Lints one source file; `path` names it in problems.
    pub(crate) fn file(&mut self, path: &str, src: &str) {
        let t = lex(src);
        let mut f = File {
            path,
            pairs: pairs(&t),
            t,
            names: BTreeMap::new(),
            closes: BTreeMap::new(),
            palettes: Vec::new(),
        };
        for i in 0..f.t.len() {
            // `h7:GetService("Name")` or `h7:GetService"Name"`.
            if f.name(i) == Some("h7")
                && f.op(i + 1, ":")
                && f.name(i + 2) == Some("GetService")
                && let Some(name) = f.first_literal(i + 3, &[")"]).map(String::from)
                && let Some(end) = f.call_end(i + 3)
            {
                self.get_service(&mut f, i, end, &name);
            }
            // `inv.Session`, `win.Session`: nil without sessions read, so
            // reading one uses the service.
            if f.op(i, ".")
                && f.name(i + 1) == Some("Session")
                && let Some(def) = services::by_key("sessions")
                && self.m.services.contains_key(def.key)
            {
                self.used.insert(def.key);
            }
            let dot = f.op(i, ":") || f.op(i, ".");
            if let (true, Some(member)) = (dot, f.name(i + 1).map(String::from)) {
                match (i > 0).then(|| f.receiver(i - 1)).flatten() {
                    Some(Bound::Service(svc)) => self.member(&mut f, i, svc, &member),
                    Some(Bound::Schema(key)) => self.schema_member(&f, i, key, &member),
                    Some(Bound::SettingsView) => self.getter(&f, i, &member),
                    None if f.op(i, ":") => self.object_method(&f, i, &member),
                    None => {}
                }
            }
        }
        self.colours(&f);
    }

    /// `h7:GetService(name)` at `i`, its call ending at `end`.
    fn get_service(&mut self, f: &mut File<'_>, i: usize, end: usize, name: &str) {
        // A 0.6 schema service declared at a range its schema version
        // matches (`plugins = "^1.0"`): its members are the schema's calls,
        // which the grant must hold (`schema_member`).
        if let Some(def) = crate::catalog::by_name(name)
            && let Some(decl) = self.m.services.get(def.key)
            && semver::Version::parse(def.version).is_ok_and(|v| decl.req.matches(&v))
        {
            self.used.insert(def.key);
            f.closes.insert(end, Bound::Schema(def.key));
            if let Some(local) = f.assigned(i) {
                f.names.insert(local, Bound::Schema(def.key));
            }
            return;
        }
        // Schedule comes with the jobs a plugin declares under [schedule],
        // never from [services] (plugin API v3 23.5).
        if let Some(def) = crate::catalog::by_name(name)
            && def.key == catalog::SCHEDULE
            && !self.m.schedule.is_empty()
        {
            f.closes.insert(end, Bound::Schema(def.key));
            if let Some(local) = f.assigned(i) {
                f.names.insert(local, Bound::Schema(def.key));
            }
            return;
        }
        // Context comes with the sources a plugin declares under
        // [context], without [services] (plugin API v3 23.3).
        if let Some(def) = crate::catalog::by_name(name)
            && def.key == catalog::CONTEXT
            && !self.m.context.is_empty()
        {
            f.closes.insert(end, Bound::Schema(def.key));
            if let Some(local) = f.assigned(i) {
                f.names.insert(local, Bound::Schema(def.key));
            }
            return;
        }
        // Hooks is the runtime's own table: a plugin declares the points it
        // uses under [hooks], never the service.
        if name == HOOKS {
            f.closes.insert(end, Bound::Service(HOOKS));
            if let Some(local) = f.assigned(i) {
                f.names.insert(local, Bound::Service(HOOKS));
            }
            return;
        }
        // UI, Settings, Tasks, Input and Log are the runtime's own tables on
        // 0.6 (local services in the schema): every plugin has them,
        // declared or not.
        // So is Plugins' Export and Get (the plugin's own exports and its
        // dependencies'); only its generated calls need it declared.
        let declared = services::by_name(name).filter(|d| {
            self.m.services.contains_key(d.key)
                || h7_services_api::registry::grant(d.key).is_some_and(|g| g.local)
                || d.key == "plugins"
        });
        // A 0.6 schema service the 0.5 vocabulary does not know (Notices,
        // say): declared, it is used; its members are the generated
        // tables', which this check does not know.
        if declared.is_none()
            && let Some(def) = crate::catalog::by_name(name)
            && self.m.services.contains_key(def.key)
        {
            self.used.insert(def.key);
            return;
        }
        let Some(def) = declared else {
            let message = match services::by_name(name) {
                Some(d) => format!(
                    "h7:GetService({name:?}) asks for a service plugin.toml does not declare; \
                     add {} to [services]",
                    d.key
                ),
                None => format!("h7:GetService({name:?}): there is no service {name:?}"),
            };
            self.at(f, i, codes::PLUGIN_SERVICE_UNDECLARED, message);
            return;
        };
        self.used.insert(def.key);
        f.closes.insert(end, Bound::Service(def.name));
        if let Some(local) = f.assigned(i) {
            f.names.insert(local, Bound::Service(def.name));
        }
    }

    /// `<handle>:<member>` on a schema service's handle at `i`: the
    /// schema call it names needs a tool the grant holds (contract spec
    /// 7.3). A member the runtime adds (`Plugins:Export`) is the runtime's,
    /// and the runtime checks it. Any other `:` member is no call at all.
    fn schema_member(&mut self, f: &File<'_>, i: usize, key: &'static str, member: &str) {
        let colon = f.op(i, ":") && !f.defines(i);
        let name = crate::catalog::by_key(key).map_or(key, |d| d.name);
        // `Thread:At(thread)`: the handle's only member; the calls are on
        // what it returns.
        if h7_plugins_runtime::bridge::ADDRESSED
            .iter()
            .any(|(_, k)| *k == key)
        {
            if colon && member != "At" {
                let message =
                    format!("{name} calls go to one actor: call {name}:At(address):{member}(..)");
                self.at(f, i + 1, codes::CHECK_METHOD_UNKNOWN, message);
            }
            return;
        }
        // `Tools:Handle("name", fn)` gives a declared tool its handler
        // (plugin API v3 14.1).
        if colon && key == "tools" && member == "Handle" {
            self.binding(f, i, Binding::Tool, "Name");
        }
        // `Schedule:On("name", fn)` gives a declared job its handler, and
        // `Schedule:Set("name", spec)` sets one (plugin API v3 23.5).
        if colon && key == catalog::SCHEDULE && member == "On" {
            self.binding(f, i, Binding::Job, "Name");
        }
        if colon && key == catalog::SCHEDULE && member == "Set" {
            self.job_set(f, i);
        }
        // `Context:Provide("source", handlers)` serves a declared source
        // (plugin API v3 23.3).
        if colon && key == catalog::CONTEXT && member == "Provide" {
            self.binding(f, i, Binding::Source, "Name");
        }
        let Some(info) = METHODS
            .iter()
            .find(|m| m.service == key && pascal(m.method) == member)
        else {
            let added = RUNTIME_MEMBERS
                .iter()
                .any(|(k, members)| *k == key && members.contains(&member));
            if colon && !added {
                self.unknown_member(f, i, key, name, member);
            }
            return;
        };
        self.calls.insert((info.service, info.method));
        self.levels(f, i, &format!("{name}:{member}"), info);
        if info.status == rt::Status::Parked {
            let message =
                format!("{name}:{member} is not active in this H7 yet; the call fails until it is");
            let level = self.parked;
            self.at(f, i + 1, codes::CHECK_PARKED, message).level = level;
        }
        let tool = info.requires.tool;
        let (owner, _) = tool.split_once(':').unwrap_or((key, ""));
        if self.m.services.contains_key(owner) && !self.tools.contains_key(owner) {
            return;
        }
        if self.tools.values().any(|tools| tools.contains(tool)) {
            return;
        }
        let message = match catalog::scope_of_tool(tool) {
            Some(scope) if scope.grantable => {
                (self.missing.entry(owner.to_string()).or_default()).insert(scope.name.to_string());
                format!(
                    "{name}:{member} needs scope {:?} of {owner}; add scopes = [\"{}\"] to {owner} in [services]",
                    scope.name, scope.name
                )
            }
            _ => format!("{name}:{member} needs {tool}, which no plugin may hold"),
        };
        self.at(f, i + 1, codes::CHECK_SCOPE_MISSING, message);
    }

    /// The call `what` at `i`, against its level and `since` (plugin API
    /// v3 spec 16.5). A `proposed` call is a warning: it runs only from a
    /// dev folder, and the registry refuses it. An `internal` one the
    /// plugin is not listed for is an error, and so is a call newer than
    /// the plugin API of the plugin's `[h7] min`.
    fn levels(&mut self, f: &File<'_>, i: usize, what: &str, info: &rt::MethodInfo) {
        if let Some(why) = crate::host::level_refusal(info, &self.m.name, false) {
            let (level, message) = match info.level {
                rt::Level::Proposed => (
                    Severity::Warn,
                    format!("{why}; the registry refuses a plugin that calls it"),
                ),
                _ => (Severity::Error, why),
            };
            self.at(f, i + 1, codes::CHECK_API_LEVEL, message).level = level;
        }
        let min = self.m.h7.min.as_ref();
        if let Some(why) = info
            .since
            .and_then(|since| crate::host::since_refusal(what, since, min))
        {
            self.at(f, i + 1, codes::CHECK_SINCE, why);
        }
    }

    /// `<handle>:<member>` at `i` names no call of the service `key`
    /// (`Git:Statuss`): the problem lists its calls.
    fn unknown_member(&mut self, f: &File<'_>, i: usize, key: &str, name: &str, member: &str) {
        let mut calls: Vec<String> = METHODS
            .iter()
            .filter(|m| m.service == key)
            .map(|m| pascal(m.method))
            .collect();
        calls.extend(
            (RUNTIME_MEMBERS.iter())
                .filter(|(k, _)| *k == key)
                .flat_map(|(_, members)| members.iter().map(ToString::to_string)),
        );
        calls.sort();
        calls.dedup();
        let message = if calls.is_empty() {
            format!("{name}:{member} is not a call of {name}, which has no calls")
        } else {
            format!(
                "{name}:{member} is not a call of {name}; its calls are {}",
                calls.join(", ")
            )
        };
        self.at(f, i + 1, codes::CHECK_METHOD_UNKNOWN, message);
    }

    /// `<handle>:<member>` or `<handle>.<member>` at `i`.
    fn member(&mut self, f: &mut File<'_>, i: usize, svc: &'static str, member: &str) {
        // `f(...)`, `f{...}` or `f"..."`.
        let end = f.call_end(i + 2);
        let call = end.is_some();
        let end = end.unwrap_or(i + 2);
        match (svc, member) {
            ("Settings", "For") if call => {
                f.closes.insert(end, Bound::SettingsView);
                if let Some(local) = f.assigned(i - 1) {
                    f.names.insert(local, Bound::SettingsView);
                }
            }
            ("Settings", _) => self.getter(f, i, member),
            ("Storage", "GetStore" | "GetRecord") if call => self.open_store(f, i, member),
            ("Storage", "Migrate") if f.op(i + 2, "(") => self.migrate(f, i),
            ("Input", "Command") if call => self.binding(f, i, Binding::Command, "Name"),
            ("Input", "Key" | "Map") if call => self.binding(f, i, Binding::Key, "Action"),
            ("Input", "Complete") if call => self.completer(f, i),
            ("Tools", "Handle") if call => self.binding(f, i, Binding::Tool, "Name"),
            (HOOKS, "On") if call => self.hook_on(f, i),
            ("UI", "Mount") if call => match f.first_table(i + 2).and_then(|t| f.field(t, "Id")) {
                Some(Some(id)) => {
                    self.mounts.insert(id);
                }
                _ => self.mounts_dynamic = true,
            },
            // Starting an agent with approvals off also needs Sessions bypass.
            ("Agents", "Start")
                if f.first_table(i + 2).and_then(|t| f.field(t, "Mode"))
                    == Some(Some(BYPASS_MODE.into())) =>
            {
                self.scope(
                    f,
                    i + 1,
                    "sessions",
                    "Agents:Start",
                    "bypass",
                    Severity::Error,
                );
            }
            // A palette accent (spec 9.6) is where a 0.6 plugin's raw
            // colours belong, as Theme:Register was for 0.5.
            ("Theme", "Register") | ("UI", "Palette") if call => {
                f.palettes.push((i + 2, end));
            }
            _ => {}
        }
    }

    /// Checks that `svc` (by name in code) is declared with `scope`. A
    /// declared service needed for a scope counts as used.
    fn scope(
        &mut self,
        f: &File<'_>,
        i: usize,
        svc: &str,
        what: &str,
        scope: &str,
        level: Severity,
    ) {
        let Some(def) = services::by_name(svc).or_else(|| services::by_key(svc)) else {
            return;
        };
        if self.m.services.contains_key(def.key) {
            self.used.insert(def.key);
        }
        match self.m.services.get(def.key) {
            Some(service) if grants(service, scope) => {}
            Some(_) => {
                let message = format!(
                    "{what} needs {} scope {scope:?}; add it to [services] {}",
                    def.name, def.key
                );
                self.at(f, i, codes::CHECK_SCOPE_MISSING, message).level = level;
            }
            None => {
                let message = format!(
                    "{what} needs the {} service with scope {scope:?}; add {} to [services]",
                    def.name, def.key
                );
                self.at(f, i, codes::CHECK_SCOPE_MISSING, message).level = level;
            }
        }
    }

    /// `x:<method>(...)` on an object that is not a handle: a Session or a
    /// Window method needs its service's scope. A warning, as the object's
    /// type is not known here.
    fn object_method(&mut self, f: &File<'_>, i: usize, method: &str) {
        let Some((_, key, scope)) = OBJECT_METHODS.iter().find(|(m, _, _)| *m == method) else {
            return;
        };
        if f.call_end(i + 2).is_none() || f.defines(i) {
            return;
        }
        // `Notify:Send` on a handle the lints cannot follow.
        if method == "Send" && self.m.services.contains_key("notify") {
            return;
        }
        // `Thread:At(thread):SetModel(..)`: a 0.6 thread call, which the
        // Warden checks against the `thread` service's tools (G4).
        if *key == "sessions" && self.m.services.contains_key("thread") {
            return;
        }
        let bypass = f.first_literal(i + 2, &[")", ","]) == Some(BYPASS_MODE);
        let scope = if method == "SetMode" && bypass {
            "bypass"
        } else {
            *scope
        };
        self.scope(f, i + 1, key, &format!(":{method}"), scope, Severity::Warn);
    }

    /// `Settings:<getter>("key")` at `i`.
    fn getter(&mut self, f: &File<'_>, i: usize, getter: &str) {
        if !GETTERS.contains(&getter) {
            return;
        }
        let Some(key) = f.first_literal(i + 2, &[")"]) else {
            return;
        };
        let message = match self.m.settings.iter().find(|s| s.key == key) {
            None => {
                format!("Settings:{getter}({key:?}) reads a setting plugin.toml does not declare")
            }
            Some(s) => match getter_problem(s, getter) {
                Some(message) => message,
                None => return,
            },
        };
        self.at(f, i + 1, codes::CHECK_SETTING_GETTER, message);
    }

    /// `Storage:GetStore(name)` or `Storage:GetRecord(name)` at `i`.
    fn open_store(&mut self, f: &File<'_>, i: usize, method: &str) {
        let Some(name) = f.first_literal(i + 2, &[")"]) else {
            return;
        };
        let store = self.m.storage.as_ref().and_then(|s| s.stores.get(name));
        let message = match store {
            None => format!(
                "Storage:{method}({name:?}) opens a store plugin.toml does not declare \
                 ([storage.stores.{name}])"
            ),
            Some(s) if s.record && method == "GetStore" => {
                format!(
                    "the store {name:?} is declared record = true; open it with Storage:GetRecord"
                )
            }
            Some(s) if !s.record && method == "GetRecord" => format!(
                "the store {name:?} is not declared record = true; open it with Storage:GetStore"
            ),
            Some(_) => return,
        };
        self.at(f, i + 1, codes::CHECK_STORE_UNDECLARED, message);
    }

    /// `Storage:Migrate(name, from, fn)` at `i`.
    fn migrate(&mut self, f: &File<'_>, i: usize) {
        let name = f.literal(i + 3, &[","]);
        let from = f
            .integer(i + 5)
            .filter(|_| f.op(i + 6, ",") || f.op(i + 6, ")"));
        let (Some(name), Some(from)) = (name, from) else {
            let message =
                "Storage:Migrate takes the store's name and the version it migrates from \
                           as literals, so `h7 plugin check` can see them"
                    .to_string();
            self.at(f, i + 1, codes::CHECK_STORE_MIGRATION, message);
            return;
        };
        let store = self.m.storage.as_ref().and_then(|s| s.stores.get(name));
        match store {
            None => {
                let message = format!(
                    "Storage:Migrate({name:?}, ...) migrates a store plugin.toml does not declare"
                );
                self.at(f, i + 1, codes::CHECK_STORE_UNDECLARED, message);
            }
            // From 0 takes in what a 0.4 home kept (spec 20.1), as the
            // host allows (services/storage.rs `migrate`).
            Some(s) if from >= s.version => {
                let message = format!(
                    "Storage:Migrate({name:?}, {from}, ...): the store is at version {}; \
                     a migration is from an older version (0 to {})",
                    s.version,
                    s.version.saturating_sub(1)
                );
                self.at(f, i + 1, codes::CHECK_STORE_MIGRATION, message);
            }
            Some(_) => {
                self.migrations.insert((name.to_string(), from));
            }
        }
    }

    /// `Input:Command("name", run)`, `Input:Key("name", run)`,
    /// `Tools:Handle("name", fn)`, `Schedule:On("name", fn)`,
    /// `Context:Provide("name", handlers)`, or 0.5's `Input:Command({...})` or
    /// `Input:Map({...})`, whose name is the table's `field`.
    fn binding(&mut self, f: &File<'_>, i: usize, kind: Binding, field: &str) {
        // A source's handlers are a table, not its name.
        let table = match kind {
            Binding::Source => None,
            _ => f.first_table(i + 2),
        };
        let found = match table {
            Some(t) => f.field(t, field).flatten(),
            None => f.first_literal(i + 2, &[","]).map(String::from),
        };
        let Some(name) = found else {
            self.dynamic.insert(kind);
            return;
        };
        let declared = match kind {
            Binding::Command => self.m.commands.contains_key(&name),
            Binding::Key => self.m.keys.contains_key(&name),
            Binding::Tool => self.m.tools.contains_key(&name),
            Binding::Job => self.m.schedule.contains_key(&name),
            Binding::Source => self.m.context.contains_key(&name),
        };
        if !declared {
            let message = format!(
                "{} registers {name:?}, which plugin.toml does not declare; add [{}.{name}]",
                kind.call(),
                kind.table()
            );
            self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message);
        }
        if let (Binding::Key, Some(t), Some(decl)) = (kind, table, self.m.keys.get(&name)) {
            self.map_differs(f, i, t, &name, decl);
        }
        self.registered.entry(kind).or_default().insert(name);
    }

    /// `Schedule:Set("name", spec)` at `i`: `name` is a job the manifest
    /// declares, or the service refuses it (`h7/schedule_undeclared`).
    fn job_set(&mut self, f: &File<'_>, i: usize) {
        let Some(name) = f.first_literal(i + 2, &[","]).map(String::from) else {
            return;
        };
        if !self.m.schedule.contains_key(&name) {
            let message = format!(
                "Schedule:Set sets {name:?}, which plugin.toml does not declare; add [schedule.{name}] with why = \"...\""
            );
            self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message);
        }
    }

    /// `Input:Complete("name", complete)` (plugin API v3 10.1): `name` is
    /// a declared command with an argument that has `complete = true`, or
    /// the completer is never called.
    fn completer(&mut self, f: &File<'_>, i: usize) {
        let Some(name) = f.first_literal(i + 2, &[","]).map(String::from) else {
            return;
        };
        match self.m.commands.get(&name) {
            None => {
                let message = format!(
                    "Input:Complete registers a completer for {name:?}, which plugin.toml does not declare; add [commands.{name}]"
                );
                self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message);
            }
            Some(decl) if !decl.args.iter().any(|a| a.complete) => {
                let message = format!(
                    "Input:Complete registers a completer for {name:?}, but no argument of [commands.{name}] has complete = true, so it is never called"
                );
                self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message)
                    .level = Severity::Warn;
            }
            Some(_) => {}
        }
    }

    /// `Hooks:On("<point>", fn)` at `i`: the point is one of the schema's,
    /// by its dotted name, and the manifest declares it by its key.
    fn hook_on(&mut self, f: &File<'_>, i: usize) {
        let Some(name) = f.first_literal(i + 2, &[","]) else {
            self.hooked_dynamic = true;
            return;
        };
        let Some(point) = registry::hook_named(name) else {
            let names: Vec<&str> = registry::HOOKS.iter().map(|h| h.name).collect();
            let message = format!(
                "Hooks:On({name:?}): there is no hook point {name:?}; the points are {}",
                names.join(", ")
            );
            self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message);
            return;
        };
        if !self.m.hooks.contains_key(point.key) {
            let message = format!(
                "Hooks:On({name:?}) uses a hook point plugin.toml does not declare; \
                 add [hooks.{}] with why = \"...\"",
                point.key
            );
            self.at(f, i + 1, codes::CHECK_BINDING_UNDECLARED, message);
        }
        self.hooked.insert(point.key);
    }

    /// `Input:Map{...}` whose literal Keys or Mode differ from the
    /// action's `[keys.<action>]`: H7 binds the manifest's (so a lazy
    /// plugin binds before it loads), and the call's are only hints.
    fn map_differs(
        &mut self,
        f: &File<'_>,
        i: usize,
        t: usize,
        name: &str,
        decl: &crate::manifest::KeyDecl,
    ) {
        if let Some(Some(keys)) = f.field(t, "Keys")
            && !decl.keys.iter().any(|k| k.trim() == keys.trim())
        {
            let message = format!(
                "Input:Map gives {name:?} Keys = {keys:?}, but H7 binds [keys.{name}] keys = {:?} from plugin.toml",
                decl.keys
            );
            self.at(f, i + 1, codes::CHECK_BINDING_DIFFERS, message);
        }
        let declared = decl.mode.as_deref().unwrap_or("global");
        if let Some(Some(mode)) = f.field(t, "Mode")
            && mode != declared
        {
            let message = format!(
                "Input:Map gives {name:?} Mode = {mode:?}, but H7 binds it in [keys.{name}] mode {declared:?} from plugin.toml"
            );
            self.at(f, i + 1, codes::CHECK_BINDING_DIFFERS, message);
        }
    }

    fn colours(&mut self, f: &File<'_>) {
        let ui = self.m.services.contains_key("ui");
        let palette = f.in_palette();
        for k in 0..f.t.len() {
            let Some(text) = f.string(k) else {
                continue;
            };
            if palette.get(k) == Some(&true) {
                continue;
            }
            if raw_colour(text) {
                let message = format!(
                    "{text:?} is a raw colour; use a tone (raw colours belong in UI:Palette)"
                );
                self.at(f, k, codes::CHECK_RAW_COLOUR, message);
                continue;
            }
            // A colour prop is a table field: `{ Color = "accent" }` or
            // `{ ["Color"] = "accent" }`.
            let named = (k >= 2 && f.op(k - 1, "=") && f.starts_field(k - 2))
                .then(|| f.name(k - 2))
                .flatten();
            let bracketed = (k >= 4
                && f.op(k - 1, "=")
                && f.op(k - 2, "]")
                && f.op(k - 4, "[")
                && f.starts_field(k - 4))
            .then(|| f.string(k - 3))
            .flatten();
            let prop = (named.or(bracketed))
                .filter(|_| ui)
                .filter(|p| COLOUR_PROPS.contains(p));
            if let Some(prop) = prop
                && !TOKENS.contains(&text)
            {
                let message = format!("{prop} = {text:?} is not a theme token");
                self.at(f, k, codes::CHECK_RAW_COLOUR, message);
            }
        }
    }

    /// The checks that need every file: unused services, unregistered
    /// bindings and missing migrations. Returns every problem.
    pub(crate) fn finish(mut self) -> Vec<Problem> {
        let m = self.m;
        for key in m.services.keys() {
            if !self.used.contains(key.as_str()) {
                let name = services::by_key(key).map_or(key.as_str(), |d| d.name);
                let message = format!(
                    "the service {key} is declared but never asked for (h7:GetService({name:?})); \
                     remove it from [services]"
                );
                self.key(
                    vec!["services".into(), key.clone()],
                    codes::CHECK_SERVICE_UNUSED,
                    message,
                );
            }
        }
        let kinds = [
            Binding::Command,
            Binding::Key,
            Binding::Tool,
            Binding::Job,
            Binding::Source,
        ];
        for kind in kinds {
            if self.dynamic.contains(&kind) {
                continue;
            }
            let declared: Vec<String> = match kind {
                Binding::Command => m.commands.keys().cloned().collect(),
                Binding::Key => m.keys.keys().cloned().collect(),
                Binding::Tool => m.tools.keys().cloned().collect(),
                Binding::Job => m.schedule.keys().cloned().collect(),
                Binding::Source => m.context.keys().cloned().collect(),
            };
            let registered = self.registered.get(&kind).cloned().unwrap_or_default();
            // A command, key, tool or source with no handler does nothing
            // when the person or the agent uses it. A job with none does
            // nothing when it comes due, which the plugin's log says.
            let level = match kind {
                Binding::Job => Severity::Warn,
                _ => Severity::Error,
            };
            for name in declared.into_iter().filter(|n| !registered.contains(n)) {
                let message = format!(
                    "[{}.{name}] is declared but the code never registers it with {}",
                    kind.table(),
                    kind.call()
                );
                self.key(
                    vec![kind.table().into(), name],
                    codes::CHECK_HANDLER_MISSING,
                    message,
                );
                if let Some(p) = self.out.last_mut() {
                    p.level = level;
                }
            }
        }
        if !self.hooked_dynamic {
            for key in m.hooks.keys() {
                // An unknown point is the manifest check's problem.
                let Some(point) = registry::hook(key) else {
                    continue;
                };
                if self.hooked.contains(point.key) {
                    continue;
                }
                let message = format!(
                    "[hooks.{key}] is declared but the code never registers it with \
                     Hooks:On({:?}, fn)",
                    point.name
                );
                self.key(
                    vec!["hooks".into(), key.clone()],
                    codes::CHECK_HANDLER_MISSING,
                    message,
                );
            }
        }
        if let Some(storage) = &m.storage {
            for (name, store) in &storage.stores {
                // One problem per store, and never a walk over every version:
                // the version comes from an untrusted manifest and may be huge.
                if store.version <= 1 {
                    continue;
                }
                let have = self
                    .migrations
                    .range((name.clone(), 1)..(name.clone(), store.version))
                    .count();
                let missing = u64::from(store.version - 1) - have as u64;
                if missing == 0 {
                    continue;
                }
                let shown: Vec<String> = (1..store.version)
                    .filter(|from| !self.migrations.contains(&(name.clone(), *from)))
                    .take(MIGRATIONS_SHOWN)
                    .map(|from| from.to_string())
                    .collect();
                let more = missing - shown.len() as u64;
                let more = if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                };
                let message = format!(
                    "the store {name:?} is at version {}; it needs \
                     Storage:Migrate({name:?}, from, fn) for from = {}{more}",
                    store.version,
                    shown.join(", ")
                );
                let key = vec![
                    "storage".into(),
                    "stores".into(),
                    name.clone(),
                    "version".into(),
                ];
                self.key(key, codes::CHECK_STORE_MIGRATION, message);
            }
        }
        self.out
    }
}

/// The tools each declared schema service's scopes give, by key: one
/// service at a time, so a 0.5 key next to them does not hide the rest.
fn held_tools(m: &Manifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for (key, decl) in &m.services {
        let Some(grant) = h7_services_api::registry::grant(key) else {
            continue;
        };
        let Ok(scopes) = catalog::held(grant, &decl.scopes, None) else {
            continue;
        };
        let tools = scopes.iter().map(|s| format!("{key}:{}", s.name)).collect();
        out.insert(key.clone(), tools);
    }
    // A `[schedule.<name>]` grants `schedule:jobs` (plugin API v3 23.5).
    if !m.schedule.is_empty() {
        let tool = format!("{}:{}", catalog::SCHEDULE, catalog::JOBS);
        out.insert(catalog::SCHEDULE.to_string(), BTreeSet::from([tool]));
    }
    // A `[context.<source>]` grants `context:provide` (plugin API v3 23.3).
    if !m.context.is_empty() {
        let tool = format!("{}:{}", catalog::CONTEXT, catalog::PROVIDE);
        out.entry(catalog::CONTEXT.to_string())
            .or_default()
            .insert(tool);
    }
    out
}

/// A schema call's name as Luau calls it: `add_worktree` is `AddWorktree`.
fn pascal(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().chain(chars).collect::<String>()
            })
        })
        .collect()
}
