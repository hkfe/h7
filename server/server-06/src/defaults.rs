//! The default plugins (spec 12; `plugins/registry.toml` `default = true`):
//! `build.rs` embeds them, and [`install`] puts each one this H7 can start
//! into `<home>/plugins/<name>` when the server starts, recorded in
//! lock.json with `source = "default"`.
//!
//! - A default that does not fit this H7 (its schema, plugin API, H7
//!   version or `[services]`, see `plugin_cmd::fit`) is **held**: nothing is written, so a fresh home never
//!   gets a plugin that would only stop with an error. An older default
//!   already installed stays as it is.
//! - A default the person removed (lock.json `removed`, which the host's
//!   remove writes for a default) is never put back.
//! - A plugin the person installed from the registry, or a folder of their
//!   own with that name, is never replaced.
//! - A default this H7 installed earlier is replaced by a newer embedded
//!   version.

use std::fs;
use std::io;
use std::path::Path;

use h7_plugins_host::manifest;
use h7_plugins_host::packages::lockfile::{self, FROM_DEFAULTS};
use h7_plugins_host::packages::plugins_lock;
use semver::Version;

/// One embedded default plugin.
#[derive(Debug, Clone, Copy)]
pub struct Embedded {
    pub name: &'static str,
    /// `(path, bytes)`, `/`-separated paths.
    pub files: &'static [(&'static str, &'static [u8])],
}

include!(concat!(env!("OUT_DIR"), "/defaults.rs"));

/// What [`install`] did with one default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Installed {
        version: String,
    },
    Updated {
        from: String,
        to: String,
    },
    /// Installed already at this version or newer.
    Current,
    /// The person removed it, installed it from the registry, or has a
    /// folder of their own by that name.
    Theirs,
    /// This H7 cannot start it: the problems, one line each.
    Held {
        why: Vec<String>,
    },
}

/// Defaults whose plugin.toml fits this H7 but whose 0.5 code does not
/// load on it, with why. A port to 0.6 removes its row.
const NOT_PORTED: &[(&str, &str)] = &[(
    "working",
    "its 0.5 code calls UI:SetWorkingWords, which H7 0.6 does not have",
)];

/// Why this H7 (`h7`) cannot start default `d`, from its plugin.toml
/// (and [`NOT_PORTED`]); empty when it can.
pub fn held_why(d: &Embedded, h7: &Version) -> Vec<String> {
    if let Some((_, why)) = NOT_PORTED.iter().find(|(n, _)| *n == d.name) {
        return vec![format!("{}: {why}", d.name)];
    }
    let Some((_, text)) = d.files.iter().find(|(rel, _)| *rel == "plugin.toml") else {
        return vec!["it has no plugin.toml".into()];
    };
    let text = String::from_utf8_lossy(text);
    match manifest::parse(&text, "plugin.toml") {
        Ok(m) => crate::plugin_cmd::fit(&m, h7)
            .iter()
            .map(ToString::to_string)
            .collect(),
        Err(problems) => problems.iter().map(ToString::to_string).collect(),
    }
}

/// Installs `defaults` into `home` as the module docs say, and returns
/// what it did with each. Blocking. When another process holds the
/// plugins lock (an `h7 plugin` command), it does nothing this time.
pub fn install(
    home: &Path,
    defaults: &[Embedded],
    h7: &Version,
) -> io::Result<Vec<(String, Outcome)>> {
    let Some(_held) = plugins_lock::try_hold(home) else {
        tracing::info!("the plugins lock is busy: default plugins wait for the next start");
        return Ok(Vec::new());
    };
    install_held(home, defaults, h7)
}

/// `h7-server plugin defaults --reset`: forgets that the person removed
/// `names` (every default when empty), then installs those defaults as a
/// start would. Waits up to 10 s for the plugins lock. A default the
/// person installed from the registry, or a folder of their own, stays
/// theirs.
pub fn reset(
    home: &Path,
    names: &[String],
    defaults: &[Embedded],
    h7: &Version,
) -> io::Result<Vec<(String, Outcome)>> {
    let _held = plugins_lock::exclusive(home, std::time::Duration::from_secs(10))?;
    let chosen: Vec<Embedded> = defaults
        .iter()
        .filter(|d| names.is_empty() || names.iter().any(|n| n == d.name))
        .copied()
        .collect();
    let mut lock = lockfile::read(home)?;
    let before = lock.removed.len();
    lock.removed
        .retain(|r| !chosen.iter().any(|d| d.name == r.as_str()));
    if lock.removed.len() != before {
        lockfile::write(home, &lock)?;
    }
    install_held(home, &chosen, h7)
}

fn install_held(
    home: &Path,
    defaults: &[Embedded],
    h7: &Version,
) -> io::Result<Vec<(String, Outcome)>> {
    let dir = lockfile::plugins_dir(home);
    fs::create_dir_all(&dir)?;
    let mut lock = lockfile::read(home)?;
    let mut out = Vec::new();
    for d in defaults {
        let outcome = one(home, &dir, &mut lock, d, h7)?;
        out.push((d.name.to_string(), outcome));
    }
    Ok(out)
}

fn one(
    home: &Path,
    dir: &Path,
    lock: &mut lockfile::Lock,
    d: &Embedded,
    h7: &Version,
) -> io::Result<Outcome> {
    let name = d.name;
    let version = match embedded_version(d) {
        Some(v) => v,
        None => {
            return Ok(Outcome::Held {
                why: held_why(d, h7),
            });
        }
    };
    let before = match lock.plugins.get(name) {
        _ if lock.removed.iter().any(|r| r == name) => return Ok(Outcome::Theirs),
        Some(e) if e.source != FROM_DEFAULTS => return Ok(Outcome::Theirs),
        Some(e) => match Version::parse(&e.version) {
            Ok(had) if had >= version => return Ok(Outcome::Current),
            _ => Some(e.version.clone()),
        },
        None if dir.join(name).exists() => return Ok(Outcome::Theirs),
        None => None,
    };
    let why = held_why(d, h7);
    if !why.is_empty() {
        return Ok(Outcome::Held { why });
    }
    // Written beside the plugins first, then swapped in with one rename.
    let staging = dir.join(".staging").join(name);
    let _ = fs::remove_dir_all(&staging);
    for (rel, bytes) in d.files {
        let path = rel.split('/').fold(staging.clone(), |p, part| p.join(part));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    let target = dir.join(name);
    let trash = dir.join(".trash").join(name);
    let replaced = target.exists();
    if replaced {
        if let Some(parent) = trash.parent() {
            fs::create_dir_all(parent)?;
        }
        let _ = fs::remove_dir_all(&trash);
        fs::rename(&target, &trash)?;
    }
    if let Err(e) = fs::rename(&staging, &target) {
        if replaced {
            let _ = fs::rename(&trash, &target);
        }
        let _ = fs::remove_dir_all(dir.join(".staging"));
        return Err(e);
    }
    lock.record(name.to_string(), entry(d, &version));
    if let Err(e) = lockfile::write(home, lock) {
        // The lock never names a folder it did not record: take it back out.
        let _ = fs::remove_dir_all(&target);
        if replaced {
            let _ = fs::rename(&trash, &target);
        }
        return Err(e);
    }
    let _ = fs::remove_dir_all(dir.join(".trash"));
    let _ = fs::remove_dir_all(dir.join(".staging"));
    Ok(match before {
        Some(from) => Outcome::Updated {
            from,
            to: version.to_string(),
        },
        None => Outcome::Installed {
            version: version.to_string(),
        },
    })
}

fn embedded_version(d: &Embedded) -> Option<Version> {
    let (_, text) = d.files.iter().find(|(rel, _)| *rel == "plugin.toml")?;
    manifest::parse(&String::from_utf8_lossy(text), "plugin.toml")
        .ok()
        .map(|m| m.version)
}

fn entry(d: &Embedded, version: &Version) -> lockfile::Entry {
    let requires = d
        .files
        .iter()
        .find(|(rel, _)| *rel == "plugin.toml")
        .and_then(|(_, text)| manifest::parse(&String::from_utf8_lossy(text), "plugin.toml").ok())
        .map(|m| {
            (m.dependencies.iter())
                .filter(|(_, dep)| !dep.optional)
                .map(|(n, _)| n.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut other = std::collections::BTreeMap::new();
    other.insert("tier".into(), "official".into());
    other.insert("explicit".into(), false.into());
    lockfile::Entry {
        version: version.to_string(),
        hash: String::new(),
        source: FROM_DEFAULTS.into(),
        requires,
        other,
    }
}

/// One log line for what [`install`] did, naming the held defaults.
pub fn log(done: &[(String, Outcome)]) {
    let installed = names(done, |o| {
        matches!(o, Outcome::Installed { .. } | Outcome::Updated { .. })
    });
    let held = names(done, |o| matches!(o, Outcome::Held { .. }));
    if installed.is_empty() && held.is_empty() {
        return;
    }
    tracing::info!(
        installed = %installed.join(", "),
        held = %held.join(", "),
        "default plugins (held: this H7 cannot start them; h7-server plugin defaults says why)"
    );
}

fn names(done: &[(String, Outcome)], pick: fn(&Outcome) -> bool) -> Vec<&str> {
    done.iter()
        .filter(|(_, o)| pick(o))
        .map(|(n, _)| n.as_str())
        .collect()
}

/// One line for what [`install`] or [`reset`] did with a default.
pub fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Installed { version } => format!("installed {version}"),
        Outcome::Updated { from, to } => format!("updated {from} to {to}"),
        Outcome::Current => "already installed".into(),
        Outcome::Theirs => "left alone: installed from the registry or a folder of your own".into(),
        Outcome::Held { why } => format!(
            "held: this H7 cannot start it ({})",
            why.first().map(String::as_str).unwrap_or("no reason given")
        ),
    }
}
