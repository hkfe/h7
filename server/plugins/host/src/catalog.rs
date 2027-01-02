//! Which schema services a plugin may use (decision 5), and the one
//! grant calculator on the schema's `GRANTS` (contract spec 7.3).

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::{Code, Coded, codes};
use h7_services_api::registry::{self, EVENTS};
use h7_services_api::rt::{self, ParamKind, ScopeDef, ServiceGrant};
use semver::Version;

use crate::manifest::Manifest;

/// One schema service: its `h7:GetService` name, its `[services]` key and
/// the version this H7 serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceDef {
    pub name: &'static str,
    pub key: &'static str,
    pub version: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/services.rs"));

pub fn by_key(key: &str) -> Option<&'static ServiceDef> {
    SERVICES
        .binary_search_by(|s| s.key.cmp(key))
        .ok()
        .map(|i| &SERVICES[i])
}

pub fn by_name(name: &str) -> Option<&'static ServiceDef> {
    SERVICES.iter().find(|s| s.name == name)
}

/// What a manifest's `[services]` gives the plugin.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Uses {
    /// The `h7:GetService` names it may ask for.
    pub names: BTreeSet<String>,
    /// The grant's tools.
    pub tools: BTreeSet<String>,
    /// The first scope it holds that loads it at start (`eager` in the
    /// schema), as (service name, scope).
    pub forced: Option<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UseError {
    #[error("[services] {key}: there is no such service")]
    NoSuchService { key: String },
    #[error("[services] {key} = {req}: this H7 has {key} {have}")]
    Version {
        key: String,
        req: String,
        have: String,
    },
    #[error("[services] plugin: plugins cannot use the plugin service")]
    Reserved,
    #[error("[services] {key}: {scope:?} is not a scope of {key}")]
    NoSuchScope {
        key: String,
        scope: String,
        choices: Vec<String>,
    },
    #[error("[services] {key}: no plugin may hold scope {scope:?}")]
    NotGrantable {
        key: String,
        scope: String,
        choices: Vec<String>,
    },
    #[error("[services] {key}: scope {scope:?} is only for {} plugins", tiers.join(", "))]
    Tier {
        key: String,
        scope: String,
        tiers: Vec<String>,
    },
    #[error("[services] hooks: a hook point's scope comes from its [hooks.<point>] table")]
    HooksListed,
    #[error("[hooks] {key}: there is no such hook point")]
    NoSuchHook { key: String },
}

pub const SERVICE_UNKNOWN: Code = codes::PLUGIN_SERVICE_UNKNOWN;
pub const SERVICE_VERSION: Code = codes::PLUGIN_SERVICE_VERSION;

impl Coded for UseError {
    fn code(&self) -> Code {
        match self {
            UseError::NoSuchService { .. } => SERVICE_UNKNOWN,
            UseError::Version { .. } => SERVICE_VERSION,
            UseError::Reserved => h7_plugins_runtime::error::SERVICE_UNDECLARED,
            UseError::NoSuchScope { .. }
            | UseError::NotGrantable { .. }
            | UseError::Tier { .. }
            | UseError::HooksListed
            | UseError::NoSuchHook { .. } => codes::MANIFEST_INVALID,
        }
    }

    fn next_step(&self) -> Option<String> {
        Some(match self {
            UseError::NoSuchService { key } => {
                format!("remove {key} from [services] in plugin.toml, or update H7")
            }
            UseError::Version { key, have, .. } => {
                format!("ask for {key} \"^{have}\" in plugin.toml, or update H7")
            }
            UseError::Reserved => {
                "remove plugin from [services]; Plugins:Get reaches other plugins".to_string()
            }
            UseError::NoSuchScope {
                key,
                scope,
                choices,
            }
            | UseError::NotGrantable {
                key,
                scope,
                choices,
            } => {
                format!(
                    "remove {scope:?} from scopes for {key} in plugin.toml; {}",
                    choices_text(key, choices)
                )
            }
            UseError::Tier { key, scope, .. } => {
                format!("remove {scope:?} from scopes for {key} in plugin.toml")
            }
            UseError::HooksListed => "remove hooks from [services] in plugin.toml; \
                                      [hooks.<point>] grants each point's scope"
                .to_string(),
            UseError::NoSuchHook { key } => {
                format!("remove [hooks.{key}] from plugin.toml, or update H7")
            }
        })
    }
}

/// The scopes a plugin may list for `key`, said as a sentence.
pub fn choices_text(key: &str, choices: &[String]) -> String {
    if choices.is_empty() {
        format!("{key} has no scopes a plugin may list")
    } else {
        format!("the scopes of {key} are {}", choices.join(", "))
    }
}

/// The scopes of `grant` a plugin may list: the grantable ones.
pub fn choices(grant: &ServiceGrant) -> Vec<String> {
    (grant.scopes.iter())
        .filter(|s| s.grantable)
        .map(|s| s.name.to_string())
        .collect()
}

/// The names and tools `m` gets, or why it cannot start, when its tier
/// is not known (`plugin check`, a dev folder): tier limits are not
/// checked. See [`uses_for`].
pub fn uses(m: &Manifest, grants: &'static [ServiceGrant]) -> Result<Uses, UseError> {
    uses_for(m, grants, None)
}

/// The names and tools `m` gets from `grants` (contract spec 7.3), or why
/// it cannot start. Default-deny: a tool is granted only when a scope the
/// plugin holds holds it. For each declared service it holds the basic
/// scopes and the ones `scopes = [...]` lists, with what they imply. A
/// listed scope that is not there, not grantable or not open to `tier`
/// is an error. `<key>:subscribe` comes with the service when it has
/// events, and the param tools (`exec:<program>`, `net:<host>`) with the
/// scope that holds their calls. Each `[hooks.<key>]` adds its point's
/// scope (`hooks:check`), as a program adds `exec:<program>` (plugin API
/// v3 8.4); a `hooks` entry under `[services]` is refused. A
/// `[schedule.<name>]` adds the Schedule service, `schedule:jobs` and
/// `schedule:subscribe` (plugin API v3 23.5). A `[context.<source>]` adds
/// the Context service and `context:provide` (plugin API v3 23.3).
pub fn uses_for(
    m: &Manifest,
    grants: &'static [ServiceGrant],
    tier: Option<&str>,
) -> Result<Uses, UseError> {
    let mut out = Uses::default();
    for (key, decl) in &m.services {
        if key == "plugin" {
            return Err(UseError::Reserved);
        }
        if key == HOOKS {
            return Err(UseError::HooksListed);
        }
        let grant = (grants.iter())
            .find(|g| g.key == *key)
            .ok_or_else(|| UseError::NoSuchService { key: key.clone() })?;
        // One version space (contract spec 7.5): every service, local or
        // on the wire, is asked for at a range its schema version meets.
        let (major, minor, patch) = grant.version;
        let have = Version::new(major.into(), minor.into(), patch.into());
        if !decl.req.matches(&have) {
            return Err(UseError::Version {
                key: key.clone(),
                req: decl.req.to_string(),
                have: have.to_string(),
            });
        }
        // A local service (UI, Settings...) is the runtime's: nothing on
        // the wire, so no name to ask the host for.
        let name = if grant.local {
            grant.key
        } else {
            let def = by_key(key).ok_or_else(|| UseError::NoSuchService { key: key.clone() })?;
            out.names.insert(def.name.to_string());
            def.name
        };
        let held = held(grant, &decl.scopes, tier)?;
        for scope in &held {
            out.tools.insert(format!("{key}:{}", scope.name));
            if out.forced.is_none() && scope.eager {
                out.forced = Some((name, scope.name));
            }
        }
        out.tools.extend(param_tools(grant, &held, &decl.params));
        if EVENTS.iter().any(|e| e.service == grant.key) {
            out.tools.insert(format!("{key}:subscribe"));
        }
    }
    for key in m.hooks.keys() {
        let scope = hook_scope(key, grants, tier)?;
        out.tools.insert(format!("{HOOKS}:{}", scope.name));
        if out.forced.is_none() && scope.eager {
            out.forced = Some((HOOKS, scope.name));
        }
    }
    if !m.schedule.is_empty() {
        let no_such = || UseError::NoSuchService {
            key: SCHEDULE.to_string(),
        };
        let grant = (grants.iter())
            .find(|g| g.key == SCHEDULE)
            .ok_or_else(no_such)?;
        let scope = grant.scope(JOBS).ok_or_else(no_such)?;
        let def = by_key(SCHEDULE).ok_or_else(no_such)?;
        out.names.insert(def.name.to_string());
        out.tools.insert(format!("{SCHEDULE}:{}", scope.name));
        // The runtime opens the service's events when it builds the
        // table, as for a listed service.
        if EVENTS.iter().any(|e| e.service == grant.key) {
            out.tools.insert(format!("{SCHEDULE}:subscribe"));
        }
    }
    if !m.context.is_empty() {
        let no_such = || UseError::NoSuchService {
            key: CONTEXT.to_string(),
        };
        let grant = (grants.iter())
            .find(|g| g.key == CONTEXT)
            .ok_or_else(no_such)?;
        let scope = grant.scope(PROVIDE).ok_or_else(no_such)?;
        let def = by_key(CONTEXT).ok_or_else(no_such)?;
        out.names.insert(def.name.to_string());
        out.tools.insert(format!("{CONTEXT}:{}", scope.name));
        if out.forced.is_none() && scope.eager {
            out.forced = Some((def.name, scope.name));
        }
    }
    Ok(out)
}

/// The `[services]` key of the context service, and the scope a
/// `[context.<source>]` grants (plugin API v3 23.3).
pub const CONTEXT: &str = "context";
pub const PROVIDE: &str = "provide";

/// The `[services]` key of the schedule service, and the scope a
/// `[schedule.<name>]` grants (plugin API v3 23.5).
pub const SCHEDULE: &str = "schedule";
pub const JOBS: &str = "jobs";

/// The `[services]` key of the hook scopes (`server/services/schema/local/hooks.toml`).
pub const HOOKS: &str = "hooks";

/// The scope that the hook point with schema key `key` needs, from
/// `grants`: `check` for `tool_check`. A scope only some tiers may hold
/// is refused to the others, as a listed scope is.
fn hook_scope(
    key: &str,
    grants: &'static [ServiceGrant],
    tier: Option<&str>,
) -> Result<&'static ScopeDef, UseError> {
    let no_such = || UseError::NoSuchHook {
        key: key.to_string(),
    };
    let point = registry::hook(key).ok_or_else(no_such)?;
    let (service, name) = point.scope.split_once(':').ok_or_else(no_such)?;
    let grant =
        (grants.iter())
            .find(|g| g.key == service)
            .ok_or_else(|| UseError::NoSuchService {
                key: service.to_string(),
            })?;
    let scope = grant.scope(name).ok_or_else(no_such)?;
    if let Some(tier) = tier
        && !scope.tiers.is_empty()
        && !scope.tiers.contains(&tier)
    {
        return Err(UseError::Tier {
            key: service.to_string(),
            scope: name.to_string(),
            tiers: scope.tiers.iter().map(ToString::to_string).collect(),
        });
    }
    Ok(scope)
}

/// The reason the person is shown for holding `tool`: its service's
/// `why`, for a hook scope (`hooks:check`) the `why` of the first
/// `[hooks.<point>]` that needs it, for `schedule:jobs` the `why` of the
/// first job, and for `context:provide` the `doc` of the first source.
pub fn why_of(m: &Manifest, tool: &str) -> Option<String> {
    let (key, scope) = tool.split_once(':')?;
    if key == SCHEDULE {
        return m.schedule.values().next().map(|d| d.why.clone());
    }
    if key == CONTEXT && scope == PROVIDE {
        return m.context.values().next().map(|d| d.doc.clone());
    }
    if key != HOOKS {
        return m.services.get(key).and_then(|s| s.why.clone());
    }
    (m.hooks.iter())
        .find(|(point, _)| registry::hook(point).is_some_and(|h| h.scope == tool))
        .map(|(_, d)| d.why.clone())
}

/// The scopes of `grant` a plugin holds when it lists `listed`: the
/// basic ones and the listed ones, closed over `implies`. A scope that is
/// not grantable is never held, even when implied.
pub fn held(
    grant: &'static ServiceGrant,
    listed: &[String],
    tier: Option<&str>,
) -> Result<Vec<&'static ScopeDef>, UseError> {
    let key = grant.key;
    let mut out: Vec<&'static ScopeDef> = (grant.scopes.iter())
        .filter(|s| s.basic && s.grantable)
        .collect();
    for name in listed {
        let Some(scope) = grant.scope(name) else {
            return Err(UseError::NoSuchScope {
                key: key.to_string(),
                scope: name.clone(),
                choices: choices(grant),
            });
        };
        if !scope.grantable {
            return Err(UseError::NotGrantable {
                key: key.to_string(),
                scope: name.clone(),
                choices: choices(grant),
            });
        }
        if let Some(tier) = tier
            && !scope.tiers.is_empty()
            && !scope.tiers.contains(&tier)
            && !implied_by_other(grant, listed, name)
        {
            return Err(UseError::Tier {
                key: key.to_string(),
                scope: name.clone(),
                tiers: scope.tiers.iter().map(ToString::to_string).collect(),
            });
        }
        if !out.iter().any(|s| s.name == scope.name) {
            out.push(scope);
        }
    }
    let mut i = 0;
    while i < out.len() {
        let scope = out[i];
        for implied in scope.implies {
            if let Some(scope) = grant.scope(implied)
                && scope.grantable
                && !out.iter().any(|s| s.name == scope.name)
            {
                out.push(scope);
            }
        }
        i += 1;
    }
    Ok(out)
}

/// Whether a scope in `listed` other than `name` implies `name`, directly
/// or through other scopes. A parsed manifest lists implied scopes too,
/// and only the ones the author wrote are checked against the tier.
fn implied_by_other(grant: &ServiceGrant, listed: &[String], name: &str) -> bool {
    let mut seen: Vec<&str> = Vec::new();
    let mut todo: Vec<&str> = (listed.iter())
        .filter(|s| *s != name)
        .filter_map(|s| grant.scope(s))
        .flat_map(|s| s.implies.iter().copied())
        .collect();
    while let Some(s) = todo.pop() {
        if s == name {
            return true;
        }
        if !seen.contains(&s) {
            seen.push(s);
            todo.extend(
                grant
                    .scope(s)
                    .into_iter()
                    .flat_map(|d| d.implies.iter().copied()),
            );
        }
    }
    false
}

/// The param tools a plugin holding `held` gets: `<key>:<program>` for
/// each program it declares and `net:<host>` for each host, when one of
/// its scopes holds a call of the service. Paths and lists grant no tool.
fn param_tools(
    grant: &ServiceGrant,
    held: &[&ScopeDef],
    params: &BTreeMap<String, Vec<String>>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let own = format!("{}.", grant.key);
    if !held
        .iter()
        .any(|s| s.methods.iter().any(|m| m.starts_with(&own)))
    {
        return out;
    }
    for p in grant.params {
        let values = params.get(p.name).into_iter().flatten();
        match p.kind {
            ParamKind::Programs => out.extend(values.map(|v| format!("{}:{v}", grant.key))),
            ParamKind::Hosts => out.extend(values.map(String::as_str).filter_map(net_tool)),
            ParamKind::Paths | ParamKind::EnumList | ParamKind::ToolList => {}
        }
    }
    out
}

/// The first scope of `key` among `scopes` (with the basic ones) that
/// loads the plugin at start, if any.
pub fn eager_scope(key: &str, scopes: &[String]) -> Option<&'static str> {
    let grant = registry::grant(key)?;
    (grant.scopes.iter())
        .find(|s| s.eager && s.grantable && (s.basic || scopes.iter().any(|n| n == s.name)))
        .map(|s| s.name)
}

/// Whether `service.method` writes in a workspace: its schema says
/// `workspace = "write"`, or it is a workspace call in a scope that asks
/// for consent (`threads.create` asks only to read its folder, but a new
/// thread works there).
pub fn writes_in_workspace(service: &str, method: &str) -> bool {
    let Some(info) = registry::method(service, method) else {
        return false;
    };
    match info.requires.workspace {
        rt::Workspace::Write => true,
        rt::Workspace::None => false,
        rt::Workspace::Read => scope_of_tool(info.requires.tool)
            .is_some_and(|s| !matches!(s.consent, rt::Consent::None)),
    }
}

/// The scope a tool (`<key>:<scope>`) names, if the schema has it.
pub fn scope_of_tool(tool: &str) -> Option<&'static ScopeDef> {
    let (key, scope) = tool.split_once(':')?;
    registry::grant(key)?.scope(scope)
}

/// The grant tool (`net:<host>`, the name the net service checks) for a
/// normalized `[services] net` `hosts` entry: a bare host or an origin's
/// host (the net service checks the host, not the scheme or port). A
/// wildcard (`*.example.com`) gives `net:*.example.com`, which the net
/// service matches for names under the domain only (as in 0.5).
pub fn net_tool(entry: &str) -> Option<String> {
    let host = match entry.split_once("://") {
        Some((_, rest)) => {
            if let Some(v6) = rest.strip_prefix('[') {
                let end = v6.find(']')?;
                format!("[{}]", &v6[..end])
            } else {
                rest.rsplit_once(':').map_or(rest, |(h, _)| h).to_string()
            }
        }
        None => entry.to_string(),
    };
    (!host.is_empty()).then(|| format!("net:{host}"))
}
