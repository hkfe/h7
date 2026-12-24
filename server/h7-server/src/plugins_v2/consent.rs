//! The install consent record (spec 4.5): what the user agreed to when a
//! v2 plugin was installed or updated, kept in `<home>/consent.toml`.
//!
//! Declaring a service in `plugin.toml` is the permission, but only once
//! the install prompt showed it and the user said yes. The record keeps
//! each item the prompt listed, by plugin:
//!
//! ```toml
//! [plugins.themes]
//! version = "0.5.0"
//! items = ["theme:define", "settings"]
//! ```
//!
//! An item is a service's key (`notify`), a scope of one
//! (`sessions:bypass`), or a parameter value of one that is not basic
//! (`exec(programs=git)`). Which items need it ([`needs_consent`]):
//! every service that is not `basic` (Sessions, Notify, Exec, ...) and
//! each of its parameter values, and every named scope (Theme's
//! `define`). A basic service with no scope (UI, Input, Log, Tasks,
//! Settings, Storage) is in the "Basic" line of the prompt and needs
//! nothing here. So is Secrets for a plugin with no `secret = true`
//! setting: all it can do then is Redact and NamesIn, on the machine
//! ([`needs_consent_in`]).
//!
//! A parameter value the record lacks (a program added to `exec` by an
//! edit of `plugin.toml`) leaves the whole service out: its parameters
//! are read at every load, so granting the service would widen it.
//!
//! A record is for the version it names: a plugin of another version in
//! the folder (put there by hand) has none. An update the user was not
//! asked about keeps the record and moves it to the new version
//! ([`carry`]); a remove deletes it ([`forget`]).
//!
//! H7's own default plugins, as this H7 ships them, need no record: the
//! user agreed to them by installing H7 (as v1's defaults). An edited
//! default, or one of the same name from a registry, needs one.
//!
//! A path parameter's token that the plugin's tier may not use (`$home`
//! for a Community plugin: `token_tiers` in the service's
//! `service.toml`, spec 9.2) leaves the whole service out too, whatever
//! the record says ([`refused`]); the package engine refuses to install
//! such a build in the first place.
//!
//! A plugin gets only the items it has a record for ([`grant`]); the
//! rest are left out of its grant, with a line in `server.log`, so a call
//! that needs one is `h7/service_undeclared` or `h7/scope_denied`. An
//! update that adds an item has no record for it until the update prompt
//! asked. The package engine writes the record with [`record`] after the
//! prompt was answered yes. Nothing in the running server builds the
//! engine yet (the `/plugins` manager, M6), so for now only tests and a
//! hand-written file make a record.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use h7_api::registry::{self, Sensitivity, Service, Tier};
use h7_api::{Grant, token_allowed};
use h7_manifest::Manifest;
use serde::{Deserialize, Serialize};

/// The record's file in the H7 home.
pub const FILE: &str = "consent.toml";

/// The record: what the user agreed to, by plugin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub plugins: BTreeMap<String, Agreed>,
}

/// What the user agreed to for one plugin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Agreed {
    /// The version the prompt was for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `notify`, `sessions:bypass`, ...
    #[serde(default)]
    pub items: BTreeSet<String>,
}

impl Record {
    /// Whether the user agreed to `item` for `plugin` at `version`. A
    /// record that names no version (written by hand) is for any.
    pub fn agreed(&self, plugin: &str, version: &str, item: &str) -> bool {
        (self.plugins.get(plugin)).is_some_and(|a| {
            a.version.as_deref().is_none_or(|v| v == version) && a.items.contains(item)
        })
    }
}

/// What an item names, as [`items`] writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item<'a> {
    /// `notify`
    Service(&'a str),
    /// `sessions:bypass`
    Scope(&'a str, &'a str),
    /// `exec(programs=git)`: service, parameter, value.
    Param(&'a str, &'a str, &'a str),
}

impl<'a> Item<'a> {
    pub fn parse(item: &'a str) -> Item<'a> {
        if let Some((service, rest)) = item.split_once('(')
            && let Some(inner) = rest.strip_suffix(')')
            && let Some((param, value)) = inner.split_once('=')
        {
            return Item::Param(service, param, value);
        }
        match item.split_once(':') {
            Some((service, scope)) => Item::Scope(service, scope),
            None => Item::Service(item),
        }
    }
}

fn param_item(service: &str, param: &str, value: &str) -> String {
    format!("{service}({param}={value})")
}

fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// The record in `home`: empty when there is none. A file that does not
/// parse grants nothing, and says why in the log.
pub fn read(home: &Path) -> Record {
    let text = match std::fs::read_to_string(path(home)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Record::default(),
        Err(e) => {
            crate::log::write(format!("plugins v2: {FILE}: {e}; no consent is read"));
            return Record::default();
        }
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        crate::log::write(format!("plugins v2: {FILE}: {e}; no consent is read"));
        Record::default()
    })
}

/// Records that the user agreed to the items `manifest` asks for that
/// the prompt showed (`shown`): what an install or update calls once the
/// user said yes. It replaces what was agreed for the plugin before.
pub fn record(home: &Path, manifest: &Manifest, shown: impl Fn(&str) -> bool) -> io::Result<()> {
    let mut all = read(home);
    let agreed = Agreed {
        version: Some(manifest.version.to_string()),
        items: (items(manifest).into_iter()).filter(|i| shown(i)).collect(),
    };
    all.plugins.insert(manifest.name.clone(), agreed);
    write(home, &all)
}

/// Moves `plugin`'s record, if it has one, to `version`: an update the
/// user was not asked about (it added nothing) keeps what was agreed.
pub fn carry(home: &Path, plugin: &str, version: &str) -> io::Result<()> {
    let mut all = read(home);
    match all.plugins.get_mut(plugin) {
        Some(agreed) if agreed.version.as_deref() != Some(version) => {
            agreed.version = Some(version.to_string());
        }
        _ => return Ok(()),
    }
    write(home, &all)
}

/// Deletes `plugin`'s record: it was removed, and one installed later
/// under the name is asked again.
pub fn forget(home: &Path, plugin: &str) -> io::Result<()> {
    let mut all = read(home);
    if all.plugins.remove(plugin).is_none() {
        return Ok(());
    }
    write(home, &all)
}

fn write(home: &Path, all: &Record) -> io::Result<()> {
    let text = toml::to_string(all).map_err(io::Error::other)?;
    h7_core::atomic::write(&path(home), text.as_bytes())
}

/// Whether a service, or one of its named scopes, needs the user's
/// consent: a service that is not basic does, and so does any named
/// scope.
pub fn needs_consent(service: &Service, scope: Option<&str>) -> bool {
    match scope {
        None => service.sensitivity != Sensitivity::Basic,
        Some(_) => true,
    }
}

/// [`needs_consent`] for a service `manifest` declares, with no scope.
/// Secrets is basic for a plugin with no `secret = true` setting: its
/// Get then refuses every key, and Redact and NamesIn only scrub text on
/// the machine. The install prompt shows it so too (pkg/prompt.rs).
pub fn needs_consent_in(manifest: &Manifest, service: &Service) -> bool {
    if service.key == "secrets" && !manifest.settings.iter().any(|s| s.secret) {
        return false;
    }
    needs_consent(service, None)
}

/// Every item of `manifest` that needs consent, as the record writes it.
pub fn items(manifest: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    for (key, decl) in &manifest.services {
        let Some(service) = registry::by_key(key) else {
            continue;
        };
        if needs_consent_in(manifest, service) {
            out.push(service.key.to_string());
            out.extend(params(service.key, decl));
        }
        for scope in declared(service, &decl.scopes) {
            out.push(format!("{}:{scope}", service.key));
        }
    }
    out
}

/// The scopes of `scopes` that no other one of them implies: what the
/// manifest declared, as the install prompt showed it. The manifest
/// lists the implied scopes too; the grant adds them back.
fn declared<'a>(service: &Service, scopes: &'a [String]) -> Vec<&'a String> {
    (scopes.iter())
        .filter(|s| !(scopes.iter()).any(|other| other != *s && implies(service, other, s)))
        .collect()
}

/// Whether scope `from` of `service` implies scope `to`, at any depth.
fn implies(service: &Service, from: &str, to: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<&str> = (service.scope(from))
        .map_or(&[][..], |s| s.implies)
        .to_vec();
    while let Some(name) = todo.pop() {
        if name == to {
            return true;
        }
        if seen.insert(name) {
            todo.extend(service.scope(name).map_or(&[][..], |s| s.implies));
        }
    }
    false
}

/// The parameter items of a service declaration.
fn params<'a>(key: &'a str, decl: &'a h7_manifest::Service) -> impl Iterator<Item = String> + 'a {
    (decl.params.iter()).flat_map(move |(param, values)| {
        (values.iter()).map(move |value| param_item(key, param, value))
    })
}

/// The parameter values of `manifest`'s `[services]` that start with a
/// token tier `tier` may not use (`$home` below Verified), as items with
/// the reason: `fs(read=$home/x): a community plugin may not use $home`.
pub fn refused(manifest: &Manifest, tier: Tier) -> Vec<String> {
    (manifest.services.iter())
        .filter_map(|(key, decl)| Some((registry::by_key(key)?, decl)))
        .flat_map(|(service, decl)| refused_in(service, decl, tier))
        .collect()
}

fn refused_in(service: &Service, decl: &h7_manifest::Service, tier: Tier) -> Vec<String> {
    let mut out = Vec::new();
    for (name, values) in &decl.params {
        let Some(param) = service.param(name) else {
            continue;
        };
        for value in values.iter().filter(|v| !token_allowed(param, v, tier)) {
            let token = value.split(['/', '\\']).next().unwrap_or(value);
            out.push(format!(
                "{}: a {} plugin may not use {token}",
                param_item(service.key, name, value),
                tier.as_str()
            ));
        }
    }
    out
}

/// Why plugin `manifest`, of tier `tier`, may not have what it declares:
/// a scope whose `tiers` (apis/<svc>/service.toml) leave its tier out,
/// such as Plugins `manage`, which only Official plugins may hold. Such
/// a plugin is not loaded. None: every scope it declares is allowed.
pub fn tier_refusal(manifest: &Manifest, tier: Tier) -> Option<String> {
    for (key, decl) in &manifest.services {
        let Some(service) = registry::by_key(key) else {
            continue;
        };
        for scope in &decl.scopes {
            let Some(found) = service.scope(scope) else {
                continue;
            };
            if !found.tiers.is_empty() && !found.tiers.contains(&tier) {
                let allowed: Vec<&str> = found.tiers.iter().map(|t| t.as_str()).collect();
                return Some(format!(
                    "the {scope} scope of {key} is only for {} plugins, and {} is {}",
                    allowed.join(" or "),
                    manifest.name,
                    tier.as_str()
                ));
            }
        }
    }
    None
}

/// The grant plugin `manifest` of tier `tier` gets: its `[services]`,
/// less each item that needs consent `agreed` does not give, and less
/// each service with a path token the tier may not use ([`refused`]).
/// The items left out, for the log. An error is a `[services]` entry the
/// registry refuses.
pub fn grant(
    manifest: &Manifest,
    tier: Tier,
    agreed: impl Fn(&str) -> bool,
) -> Result<(Grant, Vec<String>), String> {
    let mut grant = Grant::new(manifest.name.clone());
    grant.set_tier(tier);
    let mut left_out = Vec::new();
    for (key, decl) in &manifest.services {
        let service = registry::by_key(key).ok_or_else(|| format!("{key} is not a service"))?;
        let no_token = refused_in(service, decl, tier);
        if !no_token.is_empty() {
            left_out.extend(no_token);
            continue;
        }
        if needs_consent_in(manifest, service) {
            if !agreed(service.key) {
                left_out.push(service.key.to_string());
                continue;
            }
            let missing: Vec<String> = params(service.key, decl).filter(|i| !agreed(i)).collect();
            if !missing.is_empty() {
                left_out.extend(missing);
                continue;
            }
        }
        // A scope is granted when agreed to (or it needs no consent); the
        // grant adds what those imply. Only a declared scope none of them
        // covers is left out.
        let scopes: Vec<&str> = (decl.scopes.iter())
            .map(String::as_str)
            .filter(|scope| {
                !needs_consent(service, Some(*scope)) || agreed(&format!("{}:{scope}", service.key))
            })
            .collect();
        for scope in declared(service, &decl.scopes) {
            let covered = (scopes.iter())
                .any(|granted| *granted == scope.as_str() || implies(service, granted, scope));
            if !covered {
                left_out.push(format!("{}:{scope}", service.key));
            }
        }
        grant.declare(key, &decl.req.to_string(), &scopes)?;
    }
    Ok((grant, left_out))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn manifest(dir: &Path, services: &str) -> Manifest {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/init.luau"), "").unwrap();
        let name = dir.file_name().unwrap().to_string_lossy();
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                "schema = 3\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\
                 [h7]\nmin = \"0.5.0\"\n[services]\n{services}"
            ),
        )
        .unwrap();
        h7_manifest::parse_dir(dir).unwrap()
    }

    #[test]
    fn only_an_official_plugin_may_declare_plugins_manage() {
        let dir = tempfile::tempdir().unwrap();
        let manage = manifest(
            &dir.path().join("mgr"),
            "plugins = { version = \"^2.0\", scopes = [\"manage\"] }\n",
        );
        assert_eq!(tier_refusal(&manage, Tier::Official), None);
        for tier in [Tier::Verified, Tier::Community, Tier::Unverified] {
            let why = tier_refusal(&manage, tier).expect("refused");
            assert!(why.contains("manage scope of plugins"), "{why}");
            assert!(why.contains(tier.as_str()), "{why}");
        }
        // Plugins without manage, and a scope open to every tier, pass.
        let plain = manifest(
            &dir.path().join("plain"),
            "plugins = \"^2.0\"\ntheme = { version = \"^2.0\", scopes = [\"define\"] }\n",
        );
        assert_eq!(tier_refusal(&plain, Tier::Unverified), None);
    }

    #[test]
    fn a_basic_service_needs_no_consent_but_a_scope_or_a_sensitive_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(
            &dir.path().join("p"),
            "ui = \"^2.0\"\ntheme = { version = \"^2.0\", scopes = [\"define\"] }\n\
             sessions = { version = \"^2.0\", scopes = [\"bypass\"] }\nnotify = \"^2.0\"\n",
        );
        assert_eq!(
            items(&m),
            ["notify", "sessions", "sessions:bypass", "theme:define"]
        );
        let (g, left_out) = grant(&m, Tier::Unverified, |_| false).unwrap();
        assert!(g.declares("UI") && g.declares("Theme"));
        assert!(!g.has("Theme", "define"));
        assert!(!g.declares("Sessions") && !g.declares("Notify"));
        // A service left out takes its scopes with it.
        assert_eq!(left_out, ["notify", "sessions", "theme:define"]);
    }

    #[test]
    fn secrets_needs_consent_only_with_a_secret_setting() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(&dir.path().join("p"), "secrets = \"^2.0\"\n");
        assert!(items(&m).is_empty());
        let (g, left_out) = grant(&m, Tier::Unverified, |_| false).unwrap();
        assert!(g.declares("Secrets"));
        assert!(left_out.is_empty());

        let m = manifest(
            &dir.path().join("q"),
            "secrets = \"^2.0\"\n\
             net = { version = \"^2.0\", hosts = [\"api.example.com\"] }\n\
             [settings.token]\ntype = \"string\"\nsecret = true\noptional = true\n\
             hosts = [\"api.example.com\"]\n",
        );
        assert_eq!(items(&m), ["net", "net(hosts=api.example.com)", "secrets"]);
        let (g, left_out) = grant(&m, Tier::Unverified, |i| i.starts_with("net")).unwrap();
        assert!(!g.declares("Secrets"));
        assert_eq!(left_out, ["secrets"]);
    }

    #[test]
    fn a_recorded_item_is_granted_and_one_added_later_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let m = manifest(
            &home.join("p"),
            "sessions = { version = \"^2.0\", scopes = [\"drive\"] }\n",
        );
        record(home, &m, |_| true).unwrap();
        let rec = read(home);
        let agreed = |i: &str| rec.agreed("p", "1.0.0", i);
        assert!(agreed("sessions") && agreed("sessions:drive"));
        let (g, left_out) = grant(&m, Tier::Unverified, agreed).unwrap();
        assert!(g.has("Sessions", "drive") && g.has("Sessions", "read"));
        assert!(left_out.is_empty());
        // An update asks for bypass: not agreed to, so drive stays and
        // bypass is left out.
        let m = manifest(
            &home.join("p"),
            "sessions = { version = \"^2.0\", scopes = [\"drive\", \"bypass\"] }\n",
        );
        let (g, left_out) = grant(&m, Tier::Unverified, agreed).unwrap();
        assert!(g.has("Sessions", "drive") && !g.has("Sessions", "bypass"));
        assert_eq!(left_out, ["sessions:bypass"]);
    }

    #[test]
    fn only_what_the_prompt_showed_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let m = manifest(
            &home.join("p"),
            "sessions = { version = \"^2.0\", scopes = [\"bypass\"] }\nnotify = \"^2.0\"\n",
        );
        record(home, &m, |i| i != "sessions:bypass").unwrap();
        let rec = read(home);
        let agreed = |i: &str| rec.agreed("p", "1.0.0", i);
        assert!(agreed("sessions") && agreed("notify"));
        assert!(!agreed("sessions:bypass"));
    }

    #[test]
    fn an_exec_program_added_after_the_prompt_leaves_exec_out() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let m = manifest(
            &home.join("p"),
            "exec = { version = \"^2.0\", programs = [\"git\"] }\n",
        );
        assert_eq!(items(&m), ["exec", "exec(programs=git)"]);
        record(home, &m, |_| true).unwrap();
        let rec = read(home);
        let (g, left_out) = grant(&m, Tier::Unverified, |i| rec.agreed("p", "1.0.0", i)).unwrap();
        assert!(g.declares("Exec") && left_out.is_empty());
        // plugin.toml edited by hand: rm is not what the user agreed to.
        let m = manifest(
            &home.join("p"),
            "exec = { version = \"^2.0\", programs = [\"git\", \"rm\"] }\n",
        );
        let (g, left_out) = grant(&m, Tier::Unverified, |i| rec.agreed("p", "1.0.0", i)).unwrap();
        assert!(!g.declares("Exec"));
        assert_eq!(left_out, ["exec(programs=rm)"]);
    }

    #[test]
    fn a_home_path_leaves_fs_out_for_a_community_plugin_whatever_was_agreed() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(
            &dir.path().join("p"),
            "fs = { version = \"^2.0\", read = [\"$workspace\", \"$home/.config/p\"] }\n\
             notify = \"^2.0\"\n",
        );
        let why = "fs(read=$home/.config/p): a community plugin may not use $home";
        assert_eq!(refused(&m, Tier::Community), [why]);
        let (g, left_out) = grant(&m, Tier::Community, |_| true).unwrap();
        assert!(!g.declares("Fs") && g.declares("Notify"));
        assert_eq!(g.tier(), Tier::Community);
        assert_eq!(left_out, [why]);
        for tier in [Tier::Official, Tier::Verified, Tier::Unverified] {
            assert!(refused(&m, tier).is_empty());
            let (g, left_out) = grant(&m, tier, |_| true).unwrap();
            assert!(g.declares("Fs") && left_out.is_empty(), "{tier:?}");
            assert_eq!(g.tier(), tier);
        }
        // $workspace and $data are every tier's.
        let m = manifest(
            &dir.path().join("q"),
            "fs = { version = \"^2.0\", read = [\"$workspace\"], write = [\"$data\"] }\n",
        );
        let (g, _) = grant(&m, Tier::Community, |_| true).unwrap();
        assert!(g.declares("Fs"));
    }

    #[test]
    fn items_parse_back() {
        assert_eq!(Item::parse("notify"), Item::Service("notify"));
        assert_eq!(
            Item::parse("sessions:bypass"),
            Item::Scope("sessions", "bypass")
        );
        assert_eq!(
            Item::parse("exec(programs=git)"),
            Item::Param("exec", "programs", "git")
        );
    }

    #[test]
    fn a_record_is_for_its_version_carried_by_an_update_and_gone_on_remove() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let m = manifest(&home.join("p"), "notify = \"^2.0\"\n");
        record(home, &m, |_| true).unwrap();
        assert!(read(home).agreed("p", "1.0.0", "notify"));
        // Another version in the folder (put there by hand) has none.
        assert!(!read(home).agreed("p", "2.0.0", "notify"));
        carry(home, "p", "2.0.0").unwrap();
        assert!(read(home).agreed("p", "2.0.0", "notify"));
        // No record: nothing to carry.
        carry(home, "q", "1.0.0").unwrap();
        assert!(!read(home).plugins.contains_key("q"));
        forget(home, "p").unwrap();
        assert_eq!(read(home), Record::default());
        // A record written by hand names no version: it is for any.
        std::fs::write(home.join(FILE), "[plugins.p]\nitems = [\"notify\"]\n").unwrap();
        assert!(read(home).agreed("p", "9.9.9", "notify"));
    }

    #[test]
    fn a_record_that_does_not_parse_grants_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), "plugins = [").unwrap();
        assert_eq!(read(dir.path()), Record::default());
    }
}
