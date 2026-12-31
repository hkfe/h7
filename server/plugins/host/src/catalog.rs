//! Which schema services a plugin may use (decision 5).

use std::collections::BTreeSet;

use h7_errors::{Code, Coded, codes};
use h7_services_api::registry::{EVENTS, METHODS};
use semver::Version;

use crate::manifest::Manifest;
use crate::manifest::v2_services::Scope;

/// One schema service: its `h7:GetService` name, its `[services]` key and
/// the version this H7 serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceDef {
    pub name: &'static str,
    pub key: &'static str,
    pub version: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/services.rs"));

/// Scopes whose approval 0.5 always asked for up front, by key and scope.
pub const FORCED_EAGER: &[(&str, &str)] = &[("approvals", "narrow")];

/// Tools no plugin grant ever holds (decision 5): 0.5 let only
/// official-tier plugins manage plugins, and tiers are parked (G7: still
/// so in 0.6.0); `logs:read` (all of server.log) and `server:stop`
/// (`h7 stop`) are only for the owner's own window, and `debug:tap`
/// (every client link's envelopes) for the owner's `h7 debug`; and the
/// vault is the person's: a plugin neither lists its names
/// (`secrets:read`) nor changes it (`secrets:write`). A plugin's own
/// secret settings need neither: `Secrets:Get` is the runtime's, and the
/// net service reads the value for the calling plugin. Of the thread
/// tools a plugin gets only what G4 approved: send and steer
/// (`thread:send`), interrupt, model, mode, effort and backend
/// (`thread:control`), rename and pin (`thread:edit`) and fork
/// (`thread:fork`). Never `thread:approve` (one that sends to a thread
/// could approve what it asked for), `thread:init`, `thread:spawn` or
/// `thread:close`. `gateway:deliver` sends intents to windows: only the
/// host and the commands service call it, until plan (c) makes it a scope
/// no grant can name. `catalog:follow` rewrites a thread's pick: only a
/// thread calls it (`catalog.follow_route`). `thread:account` moves a
/// thread to another account, whose login and plan pay for its turns: only
/// the person's own windows hold it (owner decision, 31 Dec).
pub const NEVER_GRANTED: &[&str] = &[
    "plugins:manage",
    "logs:read",
    "server:stop",
    "debug:tap",
    "secrets:read",
    "secrets:write",
    "thread:approve",
    "thread:init",
    "thread:spawn",
    "thread:close",
    "gateway:deliver",
    "catalog:follow",
    "thread:account",
];

/// 0.5 keys whose 0.6 table is local to the runtime (decision 3), not a
/// schema service: declaring one grants no tool and is not refused, so
/// plugins that declare `ui` or `settings` keep starting.
pub const LOCAL_KEYS: &[&str] = &["input", "settings", "tasks", "ui"];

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
    /// The first [`FORCED_EAGER`] scope it declared, as (name, scope).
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
}

pub const SERVICE_UNKNOWN: Code = codes::legacy::SERVICE_UNKNOWN;
pub const SERVICE_VERSION: Code = codes::legacy::SERVICE_VERSION;

impl Coded for UseError {
    fn code(&self) -> Code {
        match self {
            UseError::NoSuchService { .. } => SERVICE_UNKNOWN,
            UseError::Version { .. } => SERVICE_VERSION,
            UseError::Reserved => h7_plugins_runtime::error::SERVICE_UNDECLARED,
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
        })
    }
}

/// The names and tools `m` gets, or why it cannot start.
pub fn uses(m: &Manifest) -> Result<Uses, UseError> {
    let mut out = Uses::default();
    for (key, decl) in &m.services {
        if key == "plugin" {
            return Err(UseError::Reserved);
        }
        if LOCAL_KEYS.contains(&key.as_str()) {
            continue;
        }
        let def = by_key(key).ok_or_else(|| UseError::NoSuchService { key: key.clone() })?;
        // build.rs refuses a schema version that is not semver, so this
        // fallback is never taken.
        let have = Version::parse(def.version).unwrap_or(Version::new(0, 0, 0));
        if !decl.req.matches(&have) {
            return Err(UseError::Version {
                key: key.clone(),
                req: decl.req.to_string(),
                have: have.to_string(),
            });
        }
        out.names.insert(def.name.to_string());
        let scopes = crate::manifest::v2_services::get(key).map_or(&[][..], |d| d.scopes);
        let vocab: Vec<&str> = scopes.iter().map(|s| s.name).collect();
        let declared = with_implied(&decl.scopes, scopes);
        let calls = METHODS
            .iter()
            .filter(|i| i.service == def.key)
            .map(|i| i.requires.tool);
        out.tools.extend(tools_for(key, &declared, &vocab, calls));
        // Exec runs a program only when the grant names it too
        // (`exec:<program>`): the programs the manifest declares.
        if key == "exec" {
            out.tools.extend(
                decl.params
                    .get("programs")
                    .into_iter()
                    .flatten()
                    .map(|p| format!("exec:{p}")),
            );
        }
        if key == "net" {
            out.tools.extend(
                decl.params
                    .get("hosts")
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .filter_map(net_tool),
            );
        }
        if EVENTS.iter().any(|e| e.service == def.key) {
            out.tools.insert(format!("{key}:subscribe"));
        }
        if out.forced.is_none() {
            out.forced = forced_for(key, def.name, &decl.scopes);
        }
    }
    Ok(out)
}

/// `declared` and every scope they imply (`implies` in the service's
/// scopes, followed through): `git` `write` brings `read`, so a plugin that
/// declares `write` may still read the status it changes.
pub fn with_implied(declared: &[String], scopes: &[Scope]) -> Vec<String> {
    let mut out = declared.to_vec();
    let mut i = 0;
    while i < out.len() {
        if let Some(scope) = scopes.iter().find(|s| s.name == out[i]) {
            for implied in scope.implies {
                if !out.iter().any(|d| d == implied) {
                    out.push((*implied).to_string());
                }
            }
        }
        i += 1;
    }
    out
}

/// The tools `key`'s calls (`calls`, each call's required tool) grant when
/// the manifest declared `declared` scopes: every tool except
/// [`NEVER_GRANTED`] and `<key>:<scope>` for a scope the 0.5 vocabulary
/// (`vocab`) names and the manifest did not declare (decision 5).
pub fn tools_for<'a>(
    key: &str,
    declared: &[String],
    vocab: &[&str],
    calls: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    let prefix = format!("{key}:");
    calls
        .into_iter()
        .filter(|tool| !NEVER_GRANTED.contains(tool))
        .filter(|tool| {
            let scope = tool.strip_prefix(prefix.as_str()).unwrap_or(*tool);
            !vocab.contains(&scope) || declared.iter().any(|d| d == scope)
        })
        .map(str::to_string)
        .collect()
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

/// The first [`FORCED_EAGER`] scope `key` declared, as (`name`, scope).
pub fn forced_for(
    key: &str,
    name: &'static str,
    declared: &[String],
) -> Option<(&'static str, &'static str)> {
    FORCED_EAGER
        .iter()
        .find(|(k, s)| *k == key && declared.iter().any(|d| d == s))
        .map(|(_, s)| (name, *s))
}
