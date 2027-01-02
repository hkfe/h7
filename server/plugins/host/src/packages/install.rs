//! Registry install, update and remove (spec 9.3), ported from 0.5's pkg
//! engine without its journal, seeding and v1 branches (decision 13).
//!
//! One change at a time: every command holds the plugins lock from the
//! first read to the last write, the consent prompt included. Nothing is
//! written before the person says yes, and every build is fetched and
//! checked before they are asked.
//!
//! The prompt can wait minutes, and other plugin commands fail after
//! `LOCK_WAIT` meanwhile. Whoever loads or restarts plugins while an
//! install may be asking (Task 16's host) must treat a busy plugins lock
//! (`plugins_lock::try_hold` giving `None`) as "try again later", never as
//! a failure.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_errors::{Code, Coded, codes};
use semver::{Version, VersionReq};

use super::index::{self, Index};
use super::keys::Keys;
use super::resolve::{Installed, Pick, Want, plan};
use super::{Source, builds, lockfile, plugins_lock, tarball, verify};
use crate::backends::{MODELS_SCOPE, PRESET_SCOPE, Shipped};
use crate::consent::{self, Ask, Asked, AskedPreset, Consent, Scope, Update};
use crate::grant_diff::{GrantDiff, Held};
use crate::manifest::Manifest;
use crate::trust_card::{Checks, Facts, TrustCard};
use crate::workspaces::Consents;

pub const PLUGIN_INSTALL: Code = codes::PLUGIN_INSTALL;
pub const PLUGIN_DECLINED: Code = codes::PLUGIN_DECLINED;
/// No such plugin. The plugin actor (Task 14) re-exports this one.
pub const PLUGIN_UNKNOWN: Code = codes::PLUGIN_UNKNOWN;
/// The registry says the plugin does not start on this H7.
pub const PLUGIN_INCOMPATIBLE: Code = codes::PLUGIN_INCOMPATIBLE;

/// How long a command waits for another one to end.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// What the installer writes in a lock entry's `source`.
const FROM_REGISTRY: &str = "registry";

/// The keys of a lock entry that come with a build: a rollback puts the
/// kept build's back, and keeps every other key.
const OF_THE_BUILD: &[&str] = &[
    "tier",
    "sha256",
    "dependencies",
    "registry",
    "commit",
    "api",
    Checks::KEY,
];

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("cannot install {name}: {why}")]
    Failed { name: String, why: String },
    /// Failed after some builds were placed: `installed` stays installed
    /// and the lock names it.
    #[error("cannot install {name}: {why} (installed so far: {})", .installed.join(", "))]
    Partial {
        name: String,
        why: String,
        installed: Vec<String>,
    },
    #[error("installing {name} was declined")]
    Declined { name: String },
    #[error("no plugin is named {name}")]
    // h7-lint: allow(plain-error) a coded variant (h7/plugin_unknown): the field is the plugin's name
    Unknown { name: String },
    /// The registry marks it as not starting on this H7; `why` is the
    /// registry's reason.
    #[error("{name} does not start on this H7: {why}")]
    Incompatible { name: String, why: String },
    /// A pin names a version other than the one installed.
    #[error("{name} {installed} is installed, not {asked}")]
    NotThatVersion {
        name: String,
        installed: String,
        asked: String,
    },
    /// Only a plugin from the registry is pinned: a default follows the
    /// H7 it came with.
    #[error("{name} is a default plugin; only plugins from the registry are pinned")]
    NotPinnable { name: String },
    /// No build older than the installed one is kept (plugin API v3 17.1).
    #[error("no older build of {name} is kept")]
    NoOlderBuild { name: String },
}

impl Coded for InstallError {
    fn code(&self) -> Code {
        match self {
            InstallError::Failed { .. } | InstallError::Partial { .. } => PLUGIN_INSTALL,
            InstallError::Declined { .. } => PLUGIN_DECLINED,
            InstallError::Unknown { .. } => PLUGIN_UNKNOWN,
            InstallError::Incompatible { .. } => PLUGIN_INCOMPATIBLE,
            InstallError::NotThatVersion { .. }
            | InstallError::NotPinnable { .. }
            | InstallError::NoOlderBuild { .. } => codes::BAD_ARGUMENT,
        }
    }

    fn next_step(&self) -> Option<String> {
        Some(match self {
            InstallError::Failed { .. } => {
                "nothing was changed; try again, or h7 bug --with-log if it keeps failing".into()
            }
            InstallError::Partial { installed, .. } => format!(
                "{} stayed installed; try again to finish",
                installed.join(", ")
            ),
            InstallError::Declined { name } => format!("/plugin install {name} asks again"),
            InstallError::Unknown { .. } => {
                "check the name; /plugin list shows what is installed".into()
            }
            InstallError::Incompatible { name, .. } => {
                format!("nothing was changed; /plugin remove {name} removes an installed copy")
            }
            InstallError::NotThatVersion { name, asked, .. } => format!(
                "nothing was changed; /plugin install {name} {asked} first, or leave the version out to pin what is installed"
            ),
            InstallError::NotPinnable { .. } => {
                "nothing was changed; defaults follow this H7's own version".into()
            }
            InstallError::NoOlderBuild { name } => format!(
                "nothing was changed; /plugin install {name} <version> moves to a version the registry still has"
            ),
        })
    }
}

fn failed(name: &str, why: impl Display) -> InstallError {
    InstallError::Failed {
        name: name.to_string(),
        why: why.to_string(),
    }
}

/// A coded error as `<code>: <message>`, so the code survives in `why`.
fn coded(e: &impl Coded) -> String {
    format!("{}: {e}", e.code())
}

/// A checked build, ready to place.
struct Fetched {
    pick: Pick,
    files: Vec<(String, Vec<u8>)>,
    /// The install scopes a yes agrees to: every one it holds, or for an
    /// update only the ones it adds.
    scopes: Vec<Scope>,
    /// The presets it ships, by id, with the hash of each one's program
    /// and arguments: a yes agrees to run each as it is.
    presets: BTreeMap<String, String>,
}

/// A plugin an update moved to a new version, with what changed in its
/// grant (plugin API v3 17.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Updated {
    pub name: String,
    pub version: Version,
    /// From the installed build's grant; `None` when that build could not
    /// be read, so the update was asked as an install.
    pub diff: Option<GrantDiff>,
}

impl Updated {
    /// The update notice's line: what it adds and drops, or `None` when
    /// the grant did not change.
    pub fn notice(&self) -> Option<String> {
        let diff = self.diff.as_ref().filter(|d| !d.is_empty())?;
        Some(format!("updated to {}; it {}", self.version, diff.text()))
    }
}

/// A plugin moved back to an older kept build (plugin API v3 17.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rolled {
    pub name: String,
    pub from: String,
    pub to: String,
    /// The failed version failed before: the plugin is now pinned at `to`.
    pub pinned: bool,
}

/// The builds a change placed, dependencies first, and each updated
/// plugin's grant diff by name.
type Applied = (Vec<(String, Version)>, BTreeMap<String, GrantDiff>);

/// What the first, read-only half of a change found.
struct Prepared {
    lock: lockfile::Lock,
    fetched: Vec<Fetched>,
    /// `None` when nothing needs a yes: no new plugin, and no update that
    /// adds anything sensitive.
    ask: Option<Ask>,
    /// Each installed plugin's grant diff, by name.
    diffs: BTreeMap<String, GrantDiff>,
    /// An install (the picks asked for become the person's own); `false`
    /// for an update, which never changes who asked for a plugin.
    mark_explicit: bool,
}

/// Installs, updates and removes registry plugins in `<home>/plugins`.
pub struct Installer {
    home: PathBuf,
    source: Arc<dyn Source>,
    keys: Keys,
    h7: Version,
}

impl Installer {
    /// Also finishes a swap a crash interrupted, unless another command
    /// holds the plugins lock now (it finishes its own).
    pub fn new(home: &Path, source: Arc<dyn Source>, keys: Keys, h7: Version) -> Installer {
        let me = Installer {
            home: home.to_path_buf(),
            source,
            keys,
            h7,
        };
        if let Some(_held) = plugins_lock::try_hold(&me.home) {
            recover(&me.home);
        }
        me
    }

    /// The lock: what is installed.
    pub fn installed(&self) -> io::Result<lockfile::Lock> {
        lockfile::read(&self.home)
    }

    /// Installs `name` and what it needs; the installed builds,
    /// dependencies first. Empty when it is already there. With no
    /// version, a pinned plugin is passed over, as `update` does; asked
    /// for by version, it moves and is held at the version placed, and
    /// may move to an older version (plugin API v3 17.1).
    pub async fn install(
        &self,
        name: &str,
        req: &VersionReq,
        consent: &dyn Consent,
    ) -> Result<Vec<(String, Version)>, InstallError> {
        if *req == VersionReq::STAR {
            let lock = self.installed().map_err(|e| failed(name, e))?;
            if lock.plugins.get(name).is_some_and(|e| e.pinned().is_some()) {
                return Ok(Vec::new());
            }
        }
        let wants = vec![Want {
            name: name.into(),
            req: req.clone(),
            upgrade: true,
            older: *req != VersionReq::STAR,
        }];
        let (done, _) = self.apply(name, wants, true, false, None, consent).await?;
        Ok(done)
    }

    /// Installs `name` at exactly `version`, and only if the registry's
    /// build of it is `sha256`: a team pack's plugin (plugin API v3 17.7).
    /// Otherwise as [`Installer::install`] by version, with the same
    /// consent.
    pub async fn install_build(
        &self,
        name: &str,
        version: &Version,
        sha256: &str,
        consent: &dyn Consent,
    ) -> Result<Vec<(String, Version)>, InstallError> {
        let req = VersionReq::parse(&format!("={version}")).map_err(|e| failed(name, e))?;
        let wants = vec![Want {
            name: name.into(),
            req,
            upgrade: true,
            older: true,
        }];
        let (done, _) = self
            .apply(name, wants, true, false, Some(sha256), consent)
            .await?;
        Ok(done)
    }

    /// Updates `name`, or every plugin asked for; a pinned one is passed
    /// over either way. The plugins updated, with what changed in each
    /// grant. Only an update that adds something sensitive asks (plugin
    /// API v3 17.2).
    pub async fn update(
        &self,
        name: Option<&str>,
        consent: &dyn Consent,
    ) -> Result<Vec<Updated>, InstallError> {
        let label = name.unwrap_or("plugins");
        let lock = self.installed().map_err(|e| failed(label, e))?;
        let names: Vec<String> = match name {
            Some(n) if !lock.plugins.contains_key(n) => {
                return Err(InstallError::Unknown { name: n.into() });
            }
            Some(n) if lock.plugins[n].pinned().is_some() => Vec::new(),
            Some(n) => vec![n.into()],
            None => (lock.plugins.iter())
                .filter(|(_, e)| e.source == FROM_REGISTRY && explicit(e))
                .filter(|(_, e)| e.pinned().is_none())
                .map(|(n, _)| n.clone())
                .collect(),
        };
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let wants = (names.into_iter())
            .map(|name| Want {
                name,
                req: VersionReq::STAR,
                upgrade: true,
                older: false,
            })
            .collect();
        // Updating everything passes over a plugin that no longer starts
        // on this H7; naming one says why.
        let (done, mut diffs) = self
            .apply(label, wants, false, name.is_none(), None, consent)
            .await?;
        Ok((done.into_iter())
            .map(|(name, version)| Updated {
                diff: diffs.remove(&name),
                name,
                version,
            })
            .collect())
    }

    /// Resolve, fetch and check every build, ask once when something needs
    /// a yes, then place each build, dependencies first; with each updated
    /// plugin's grant diff. With `pass_over`, a plugin the registry says
    /// does not start on this H7 is left out, not refused. With `build`,
    /// the build placed for `label` must have that sha256.
    async fn apply(
        &self,
        label: &str,
        wants: Vec<Want>,
        mark_explicit: bool,
        pass_over: bool,
        build: Option<&str>,
        consent: &dyn Consent,
    ) -> Result<Applied, InstallError> {
        let home = self.home.clone();
        let source = Arc::clone(&self.source);
        let keys = self.keys.clone();
        let h7 = self.h7.clone();
        let who = label.to_string();
        let build = build.map(str::to_string);
        // Downloads take up to a minute each: off the async workers.
        let (held, prepared) = tokio::task::spawn_blocking(move || {
            let held = plugins_lock::exclusive(&home, LOCK_WAIT).map_err(|e| failed(&who, e))?;
            let prepared = prepare(
                &home,
                &*source,
                &keys,
                &h7,
                &who,
                wants,
                mark_explicit,
                pass_over,
                build.as_deref(),
            )?;
            Ok::<_, InstallError>((held, prepared))
        })
        .await
        .map_err(|e| failed(label, e))??;
        if prepared.fetched.is_empty() {
            return Ok((Vec::new(), BTreeMap::new()));
        }
        if let Some(ask) = prepared.ask.clone()
            && !consent.ask(ask.clone()).await
        {
            return Err(InstallError::Declined { name: ask.name });
        }
        let diffs = prepared.diffs.clone();
        let home = self.home.clone();
        let registry = self.source.describe();
        let done = tokio::task::spawn_blocking(move || {
            let done = commit(&home, &registry, prepared);
            drop(held);
            done
        })
        .await
        .map_err(|e| failed(label, e))??;
        Ok((done, diffs))
    }

    /// Removes `name`, unless another plugin needs it. Blocking: call it
    /// off the async workers.
    pub fn remove(&self, name: &str) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        if !lock.plugins.contains_key(name) {
            return Err(InstallError::Unknown { name: name.into() });
        }
        let needs = installed_map(&lock);
        if let Some(who) = (lock.plugins.iter())
            .filter(|(n, _)| n.as_str() != name)
            .find(|(n, e)| {
                e.requires.iter().any(|r| r == name)
                    || needs
                        .get(n.as_str())
                        .is_some_and(|i| i.dependencies.contains_key(name))
            })
            .map(|(n, _)| n.clone())
        {
            return Err(failed(
                name,
                format!("{who} needs {name}; remove {who} first"),
            ));
        }
        let dir = lockfile::plugins_dir(&self.home);
        let target = dir.join(name);
        let trash = dir.join(".trash").join(name);
        // The lock never names a folder that is half gone: move it aside,
        // write the lock, then delete it.
        let moved = target.exists();
        if moved {
            move_aside(&target, &trash).map_err(|e| failed(name, e))?;
        }
        // A default the person removes stays removed: the server would
        // otherwise install it again at its next start.
        if lock
            .plugins
            .remove(name)
            .is_some_and(|e| e.source == lockfile::FROM_DEFAULTS)
            && !lock.removed.iter().any(|r| r == name)
        {
            lock.removed.push(name.to_string());
        }
        if let Err(e) = lockfile::write(&self.home, &lock) {
            if moved {
                let _ = std::fs::rename(&trash, &target);
            }
            return Err(failed(name, e));
        }
        let _ = std::fs::remove_dir_all(dir.join(".trash"));
        // Its kept builds go with it: there is nothing to roll back.
        builds::forget(&self.home, name);
        Ok(())
    }
}

impl Installer {
    /// Records the person's answer when a plugin was asked for `scope` on
    /// first use: yes as an install consent is, with every call the scope
    /// holds now; no as a refusal that holds until the plugin is reset.
    /// Blocking: call it off the async workers.
    pub fn first_use(&self, name: &str, scope: &Scope, yes: bool) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        let mut c = consents_of(entry);
        if yes {
            c.allow(scope);
        } else {
            c.refuse(scope);
        }
        entry.set_consents(&c.scopes, &c.refused);
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))
    }

    /// Holds `name` at `version`, or at the installed version when none is
    /// given (plugin API v3 17.1): `update` passes over it until
    /// [`Installer::unpin`]. The version held. Only a plugin from the
    /// registry is pinned: `update` never moves a default either. Blocking:
    /// call it off the async workers.
    pub fn pin(&self, name: &str, version: Option<&str>) -> Result<String, InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        if entry.source != FROM_REGISTRY {
            return Err(InstallError::NotPinnable { name: name.into() });
        }
        let held = entry.version.clone();
        if let Some(asked) = version.map(str::trim).filter(|v| !v.is_empty())
            && !same_version(asked, &held)
        {
            return Err(InstallError::NotThatVersion {
                name: name.into(),
                installed: held,
                asked: asked.into(),
            });
        }
        entry.set_pin(Some(held.as_str()));
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))?;
        Ok(held)
    }

    /// Lets `name` go: the next `update` moves it again. Unpinning one
    /// that is not pinned changes nothing. Blocking: call it off the async
    /// workers.
    pub fn unpin(&self, name: &str) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        if entry.pinned().is_none() {
            return Ok(());
        }
        entry.set_pin(None);
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))
    }

    /// Whether `name` has a build older than the installed one kept, to
    /// roll back to. Blocking: call it off the async workers.
    pub fn can_roll_back(&self, name: &str) -> bool {
        let Ok(lock) = self.installed() else {
            return false;
        };
        (lock.plugins.get(name))
            .filter(|e| e.source == FROM_REGISTRY)
            .is_some_and(|e| builds::before(&self.home, name, e.sha256()).is_some())
    }

    /// Moves `name` back to the build kept before the installed one
    /// (`plugins.rollback`, plugin API v3 17.1). A pinned plugin is held
    /// at the version it moves to. Blocking: call it off the async
    /// workers.
    pub fn rollback(&self, name: &str) -> Result<Rolled, InstallError> {
        self.roll_back(name, None)
    }

    /// Rolls `name` back after its update to `failed` failed (plugin API
    /// v3 17.1). The first failure of a version is recorded; a second one
    /// also pins the version it moves to. Refused when `name` is no longer
    /// at `failed`: the person moved it meanwhile. Blocking: call it off
    /// the async workers.
    pub fn roll_back_failed(&self, name: &str, failed: &str) -> Result<Rolled, InstallError> {
        self.roll_back(name, Some(failed))
    }

    fn roll_back(&self, name: &str, failed_at: Option<&str>) -> Result<Rolled, InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        if let Some(at) = failed_at
            && !same_version(at, &entry.version)
        {
            return Err(failed(
                name,
                format!("it is at {}, no longer at {at}", entry.version),
            ));
        }
        let kept = (entry.source == FROM_REGISTRY)
            .then(|| builds::before(&self.home, name, entry.sha256()))
            .flatten()
            .ok_or_else(|| InstallError::NoOlderBuild { name: name.into() })?;
        let from = entry.version.clone();
        let was_pinned = entry.pinned().is_some();
        let files = builds::files(&self.home, name, &kept.sha256).map_err(|e| failed(name, e))?;
        place(&lockfile::plugins_dir(&self.home), name, &files).map_err(|e| failed(name, e))?;
        // What the entry says of its files is the kept build's; who asked
        // for it, the consents, the pin and the failures stay.
        let mut fresh = kept.entry.clone();
        fresh
            .other
            .retain(|k, _| OF_THE_BUILD.contains(&k.as_str()));
        lock.record(name.to_string(), fresh);
        let mut pinned = false;
        if let Some(e) = lock.plugins.get_mut(name) {
            e.other
                .insert("installed_at".into(), lockfile::now_rfc3339().into());
            // The presets as the person agreed to them for the kept build,
            // so its presets run again without a new question.
            let mut presets = e.presets();
            presets.extend(kept.entry.presets());
            e.set_presets(&presets);
            if let Some(at) = failed_at {
                pinned = e.rolled_back().iter().any(|v| same_version(v, at));
                e.note_rolled_back(at);
            }
            // The pin survives the file replace: at the old version after
            // a second failure, else where the plugin went.
            if pinned || was_pinned {
                e.set_pin(Some(&kept.version));
            }
        }
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))?;
        Ok(Rolled {
            name: name.to_string(),
            from,
            to: kept.version,
            pinned,
        })
    }

    /// Takes back everything the person agreed to for `name`, and every
    /// no they said: it reads their workspaces, and is asked again the
    /// next time it needs more. Blocking: call it off the async workers.
    pub fn read_only(&self, name: &str) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        entry.clear_consents();
        // Its presets too: none runs until the person agrees again.
        entry.set_presets(&BTreeMap::new());
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))
    }
}

/// Whether two version strings name the same version: as semver when
/// both parse (so `v1.2.0` and `1.2.0` agree), else as text.
fn same_version(a: &str, b: &str) -> bool {
    let parse = |v: &str| Version::parse(v.trim_start_matches('v')).ok();
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

/// Whether the person asked for this plugin (not only a dependency).
fn explicit(e: &lockfile::Entry) -> bool {
    e.other.get("explicit").and_then(|v| v.as_bool()) == Some(true)
}

/// A crash mid-swap leaves `.trash/<name>` (the old folder) and maybe
/// `.staging/<name>`. The lock decides: a folder it still names goes back
/// where none is (an update or remove that never wrote the lock); one it
/// no longer names was removed, so it is deleted, never brought back as a
/// plugin of the person's own. A lock that cannot be read leaves the trash
/// alone.
fn recover(home: &Path) {
    let dir = lockfile::plugins_dir(home);
    let trash = dir.join(".trash");
    let _ = std::fs::remove_dir_all(dir.join(".staging"));
    let Ok(lock) = lockfile::read(home) else {
        return;
    };
    if let Ok(entries) = std::fs::read_dir(&trash) {
        for e in entries.flatten() {
            let to = dir.join(e.file_name());
            let named = (e.file_name().to_str()).is_some_and(|n| lock.plugins.contains_key(n));
            if named && !to.exists() {
                let _ = std::fs::rename(e.path(), to);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&trash);
}

/// The lock's plugins as the resolver sees them. A dependency listed only
/// in `requires` (a lock 0.5 wrote) takes any version.
fn installed_map(lock: &lockfile::Lock) -> BTreeMap<String, Installed> {
    (lock.plugins.iter())
        .filter_map(|(name, e)| {
            let version = Version::parse(&e.version).ok()?;
            let mut dependencies: BTreeMap<String, VersionReq> = (e.other.get("dependencies"))
                .and_then(|d| d.as_object())
                .map(|m| {
                    (m.iter())
                        .filter_map(|(k, v)| {
                            Some((k.clone(), VersionReq::parse(v.as_str()?).ok()?))
                        })
                        .collect()
                })
                .unwrap_or_default();
            for r in &e.requires {
                dependencies.entry(r.clone()).or_insert(VersionReq::STAR);
            }
            Some((
                name.clone(),
                Installed {
                    version,
                    dependencies,
                },
            ))
        })
        .collect()
}

/// A plugin folder the lock does not name is the person's own: H7 never
/// replaces it.
// h7-lint: allow(plain-error) the text is the reason; callers code it as InstallError::Failed (h7/plugin_install)
fn own_folder(home: &Path, lock: &lockfile::Lock, name: &str) -> Result<(), String> {
    let target = lockfile::plugins_dir(home).join(name);
    if target.exists() && !lock.plugins.contains_key(name) {
        // h7-lint: allow(plain-error) the text is the reason; callers code it as InstallError::Failed (h7/plugin_install)
        return Err(format!(
            "{} is a plugin of your own; H7 does not replace it (move it to install {name})",
            target.display()
        ));
    }
    Ok(())
}

/// The verified index: `marketplace.json`, or `index.json` (the name
/// before 0.6.1) when the registry has no `marketplace.json`.
// h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer codes it
fn read_index(source: &dyn Source, keys: &Keys) -> Result<Index, String> {
    let (bytes, name) = match source.get(index::FILE) {
        Ok(bytes) => (bytes, index::FILE),
        Err(first) => match source.get(index::OLD_FILE) {
            Ok(bytes) => (bytes, index::OLD_FILE),
            Err(_) => return Err(first),
        },
    };
    Index::verified(&bytes, &source.get(&format!("{name}.sig"))?, keys)
}

/// The read-only half, under the plugins lock: the verified index, the
/// plan, and every build fetched, verified, unpacked and checked.
#[allow(clippy::too_many_arguments)]
fn prepare(
    home: &Path,
    source: &dyn Source,
    keys: &Keys,
    h7: &Version,
    label: &str,
    mut wants: Vec<Want>,
    mark_explicit: bool,
    pass_over: bool,
    build: Option<&str>,
) -> Result<Prepared, InstallError> {
    let index = read_index(source, keys).map_err(|e| failed(label, e))?;
    let mut lock = lockfile::read(home).map_err(|e| failed(label, e))?;
    // Checked again under the plugins lock: a remove may have run since
    // `update` looked.
    if let Some(w) = wants.iter().find(|w| {
        (!mark_explicit && !lock.plugins.contains_key(&w.name))
            || !index.plugins.contains_key(&w.name)
    }) {
        return Err(InstallError::Unknown {
            name: w.name.clone(),
        });
    }
    // What does not start on this H7 is never installed: the registry's
    // reason says why.
    if pass_over {
        wants.retain(|w| index.refusal(&w.name, h7).is_none());
    } else if let Some((name, why)) =
        (wants.iter()).find_map(|w| Some((w.name.clone(), index.refusal(&w.name, h7)?)))
    {
        return Err(InstallError::Incompatible { name, why });
    }
    let wants = wants.as_slice();
    let installed = installed_map(&lock);
    let picks: Vec<Pick> = (plan(&index, &installed, wants, h7).map_err(|e| failed(label, e))?)
        .into_iter()
        .filter(|p| {
            installed
                .get(&p.name)
                .is_none_or(|i| i.version != p.version)
        })
        .collect();
    let Some(first) = picks.iter().find(|p| p.explicit).or(picks.first()).cloned() else {
        // Already there: asking for it makes it the person's own pick.
        if mark_explicit {
            let mut changed = false;
            for w in wants {
                if let Some(e) = lock.plugins.get_mut(&w.name).filter(|e| !explicit(e)) {
                    e.other.insert("explicit".into(), true.into());
                    changed = true;
                }
            }
            if changed {
                lockfile::write(home, &lock).map_err(|e| failed(label, e))?;
            }
        }
        return Ok(Prepared {
            lock,
            fetched: Vec::new(),
            ask: None,
            diffs: BTreeMap::new(),
            mark_explicit,
        });
    };
    let mut fetched = Vec::new();
    let mut tools = BTreeSet::new();
    let mut asked = Vec::new();
    let mut presets = Vec::new();
    let mut updates = Vec::new();
    let mut diffs = BTreeMap::new();
    let mut cards = BTreeMap::new();
    // A new plugin always asks; an update only when it adds something
    // sensitive (plugin API v3 17.2).
    let mut needs_yes = false;
    for pick in picks {
        let name = pick.name.clone();
        own_folder(home, &lock, &name).map_err(|e| failed(&name, e))?;
        // A team pack names the build it holds: another one is not it.
        if let Some(want) = build.filter(|_| name == label)
            && !pick.build.sha256.eq_ignore_ascii_case(want)
        {
            return Err(failed(
                &name,
                format!(
                    "the registry's build of {} is {}, not the {want} the pack holds",
                    pick.version, pick.build.sha256
                ),
            ));
        }
        let rel = format!("builds/{}.tar.gz", pick.build.sha256.to_ascii_lowercase());
        let gz = source.get(&rel).map_err(|e| failed(&name, e))?;
        verify(keys, &name, &pick.version, &pick.build, &gz).map_err(|e| failed(&name, e))?;
        let files = tarball::unpack(&gz).map_err(|e| failed(&name, e))?;
        let manifest = check_manifest(&pick, &files, h7).map_err(|e| failed(&name, e))?;
        let tier = Some(pick.build.tier.as_str());
        let uses = crate::catalog::uses_for(&manifest, h7_services_api::registry::GRANTS, tier)
            .map_err(|e| failed(&name, coded(&e)))?;
        let before = (lock.plugins.get(&name)).and_then(|e| {
            Some((
                Version::parse(&e.version).ok()?,
                installed_grant(home, &name)?,
            ))
        });
        // Its presets and model lists (plugin API v3 V2.8), read with the
        // backend contract's parsers. A preset runs outside the sandbox,
        // so the diff lists it.
        let shipped = Shipped::from_files(files.iter().map(|(r, b)| (r.as_str(), b.as_slice())))
            .map_err(|problems| failed(&name, problems.join("; ")))?;
        let held = Held::of(&manifest, &uses).with_presets(&shipped);
        let diff = (before.as_ref()).map(|(_, old)| GrantDiff::between(old, &held));
        // Its trust card (plugin API v3 17.3), for the question.
        let from = before.as_ref().map(|(v, _)| v.to_string());
        let checks = Checks::of(&pick.build);
        let card = TrustCard::build(&Facts {
            manifest: &manifest,
            held: &held,
            shipped: &shipped,
            since: from.as_deref().zip(diff.as_ref()),
            tier: pick.build.tier.as_str(),
            checks: &checks,
            dev: false,
            revoked: false,
        });
        cards.insert(name.clone(), card);
        let scopes: Vec<Scope> = (consent::held(&uses).into_iter())
            .filter(Scope::at_install)
            .filter(|s| {
                diff.as_ref()
                    .is_none_or(|d| d.added_scopes.contains(&s.tool()))
            })
            .collect();
        asked.extend(scopes.iter().map(|s| Asked {
            plugin: name.clone(),
            tool: s.tool(),
            doc: s.def.doc.to_string(),
            why: crate::catalog::why_of(&manifest, &s.tool()),
        }));
        // A preset not agreed to as it is now (new, or another program or
        // other arguments) needs the yes.
        if !shipped.presets.is_empty() && !uses.tools.contains(PRESET_SCOPE) {
            return Err(failed(
                &name,
                "it ships presets in backends/ without the scope backends:preset",
            ));
        }
        if !shipped.models.is_empty() && !uses.tools.contains(MODELS_SCOPE) {
            return Err(failed(
                &name,
                "it ships model lists in models/ without declaring the backends service",
            ));
        }
        let agreed = (lock.plugins.get(&name))
            .map(lockfile::Entry::presets)
            .unwrap_or_default();
        let to_ask = shipped.to_ask(&agreed);
        needs_yes |= !to_ask.is_empty();
        presets.extend(to_ask.into_iter().map(|p| AskedPreset {
            plugin: name.clone(),
            id: p.id().to_owned(),
            name: p.manifest.backend.name.clone(),
            program: p.program().to_owned(),
            args: p.args().to_vec(),
            changed: agreed.contains_key(p.id()),
        }));
        match (before, diff) {
            (Some((from, _)), Some(diff)) => {
                needs_yes |= diff.sensitive;
                updates.push(Update {
                    plugin: name.clone(),
                    from,
                    to: pick.version.clone(),
                    tier: pick.build.tier.as_str().into(),
                    diff: diff.clone(),
                });
                diffs.insert(name.clone(), diff);
            }
            _ => {
                needs_yes = true;
                tools.extend(uses.tools);
            }
        }
        fetched.push(Fetched {
            pick,
            files,
            scopes,
            presets: shipped.hashes(),
        });
    }
    // The question leads with the plugin asked for, unless it is an
    // update that adds nothing sensitive and another update does.
    let lead = match updates.iter().find(|u| u.plugin == first.name) {
        Some(u) if !u.diff.sensitive => updates.iter().find(|u| u.diff.sensitive),
        _ => None,
    };
    let (lead_name, lead_version, lead_tier) = match lead {
        Some(u) => (u.plugin.clone(), u.to.clone(), u.tier.clone()),
        None => (
            first.name.clone(),
            first.version.clone(),
            first.build.tier.as_str().into(),
        ),
    };
    let ask = Ask {
        tools: tools.into_iter().collect(),
        // Each with its own tier: a dependency may be trusted less than
        // the plugin asked for. An updated plugin is worded from its
        // diff instead.
        dependencies: (fetched.iter())
            .filter(|f| f.pick.name != lead_name)
            .filter(|f| !diffs.contains_key(&f.pick.name))
            .map(|f| {
                format!(
                    "{} {} ({})",
                    f.pick.name,
                    f.pick.version,
                    f.pick.build.tier.as_str()
                )
            })
            .collect(),
        scopes: asked,
        presets,
        updates,
        card: cards.remove(&lead_name),
        name: lead_name,
        version: lead_version,
        tier: lead_tier,
    };
    Ok(Prepared {
        lock,
        fetched,
        ask: needs_yes.then_some(ask),
        diffs,
        mark_explicit,
    })
}

/// What the installed build of `name` may do, from its `plugin.toml` and
/// its presets; `None` when it cannot be read or no longer starts on this
/// H7, so the update is asked as an install. Presets that cannot be read
/// count as none, so the new build's are listed as added.
fn installed_grant(home: &Path, name: &str) -> Option<Held> {
    let folder = lockfile::plugins_dir(home).join(name);
    let text = std::fs::read_to_string(folder.join("plugin.toml")).ok()?;
    let m = crate::manifest::parse(&text, "plugin.toml").ok()?;
    if crate::manifest::api_old(&m).is_some() {
        return None;
    }
    let uses = crate::catalog::uses(&m, h7_services_api::registry::GRANTS).ok()?;
    let shipped = Shipped::read(&folder).unwrap_or_default();
    Some(Held::of(&m, &uses).with_presets(&shipped))
}

/// The writing half, after a yes: place each build and record it, one at a
/// time, dependencies first.
fn commit(
    home: &Path,
    registry: &str,
    prepared: Prepared,
) -> Result<Vec<(String, Version)>, InstallError> {
    let Prepared {
        mut lock,
        fetched,
        mark_explicit,
        ..
    } = prepared;
    let mut done: Vec<(String, Version)> = Vec::new();
    // Once a build is placed and recorded, a later failure must say so.
    let fail = |name: &str, why: String, done: &[(String, Version)]| {
        if done.is_empty() {
            failed(name, why)
        } else {
            InstallError::Partial {
                name: name.to_string(),
                why,
                installed: done.iter().map(|(n, v)| format!("{n} {v}")).collect(),
            }
        }
    };
    for Fetched {
        pick,
        files,
        scopes,
        presets,
    } in fetched
    {
        let name = pick.name.clone();
        own_folder(home, &lock, &name).map_err(|e| fail(&name, e, &done))?;
        // The build it replaces is kept first, in case it was installed
        // before builds were kept (plugin API v3 17.1). A build that
        // cannot be kept only means no rollback to it.
        if let Some(old) = lock
            .plugins
            .get(&name)
            .filter(|e| e.source == FROM_REGISTRY)
        {
            let _ = builds::keep_folder(home, &name, old, &lockfile::plugins_dir(home).join(&name));
        }
        place(&lockfile::plugins_dir(home), &name, &files)
            .map_err(|e| fail(&name, e.to_string(), &done))?;
        // The yes agrees to each install scope, with the calls it holds
        // now; what the person agreed to or refused before stays.
        let mut c = lock.plugins.get(&name).map(consents_of).unwrap_or_default();
        for s in &scopes {
            c.allow(s);
        }
        let entry = entry(&lock, &pick, registry, mark_explicit);
        let _ = builds::keep(home, &name, &entry, &files);
        builds::prune(home, &name, entry.sha256());
        lock.record(name.clone(), entry);
        if let Some(e) = lock.plugins.get_mut(&name) {
            e.set_consents(&c.scopes, &c.refused);
            // The yes agrees to run each preset as this build has it.
            e.set_presets(&presets);
            // The person moved a pinned plugin by hand: it is held where
            // it went. A file replace alone keeps the old pin.
            if mark_explicit && pick.explicit && e.pinned().is_some() {
                e.set_pin(Some(&pick.version.to_string()));
            }
        }
        lockfile::write(home, &lock).map_err(|e| fail(&name, e.to_string(), &done))?;
        done.push((name, pick.version));
    }
    Ok(done)
}

/// Moves `from` to `to`, replacing whatever `to` was.
fn move_aside(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_dir_all(to);
    std::fs::rename(from, to)
}

/// Unpacks into `.staging/<name>`, moves the old folder to `.trash`,
/// renames staging into place, then deletes the trash.
fn place(dir: &Path, name: &str, files: &[(String, Vec<u8>)]) -> io::Result<()> {
    let staging = dir.join(".staging").join(name);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    for (rel, bytes) in files {
        let path = staging.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    let target = dir.join(name);
    let trash = dir.join(".trash").join(name);
    let replaced = target.exists();
    if replaced {
        move_aside(&target, &trash)?;
    }
    if let Err(e) = std::fs::rename(&staging, &target) {
        if replaced {
            let _ = std::fs::rename(&trash, &target);
        }
        let _ = std::fs::remove_dir_all(dir.join(".staging"));
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(dir.join(".trash"));
    let _ = std::fs::remove_dir_all(dir.join(".staging"));
    Ok(())
}

/// What a lock entry says the person agreed to and refused.
pub fn consents_of(entry: &lockfile::Entry) -> Consents {
    Consents {
        scopes: entry.consented(),
        refused: entry.refused(),
        may_ask: true,
    }
}

/// The lock entry, as 0.5's engine wrote it (`Entry::other` keys). Only an
/// install makes a plugin the person's own: `update git` keeps a dependency
/// a dependency.
fn entry(lock: &lockfile::Lock, p: &Pick, registry: &str, mark_explicit: bool) -> lockfile::Entry {
    let was_explicit = lock.plugins.get(&p.name).is_some_and(explicit);
    let deps: serde_json::Map<String, serde_json::Value> = (p.build.dependencies.iter())
        .map(|(n, r)| (n.clone(), r.to_string().into()))
        .collect();
    let mut other = BTreeMap::new();
    other.insert(
        "explicit".into(),
        ((p.explicit && mark_explicit) || was_explicit).into(),
    );
    other.insert("tier".into(), p.build.tier.as_str().into());
    other.insert("sha256".into(), p.build.sha256.to_ascii_lowercase().into());
    other.insert("dependencies".into(), deps.into());
    other.insert("registry".into(), registry.into());
    other.insert("installed_at".into(), lockfile::now_rfc3339().into());
    // What the index checked of the build, for the trust card of the
    // installed plugin (plugin API v3 17.3).
    let checks = Checks::of(&p.build);
    if !checks.is_empty() {
        other.insert(Checks::KEY.into(), checks.to_value());
    }
    lockfile::Entry {
        version: p.version.to_string(),
        hash: String::new(),
        source: FROM_REGISTRY.into(),
        requires: p.build.dependencies.keys().cloned().collect(),
        other,
    }
}

/// 0.5's `check_manifest`, minus the consent tier check and the v1 branch:
/// the build is the plugin the index says, for plugin API 3, for this H7.
// h7-lint: allow(plain-error) the text is the reason; callers code it as InstallError::Failed (h7/plugin_install)
fn check_manifest(p: &Pick, files: &[(String, Vec<u8>)], h7: &Version) -> Result<Manifest, String> {
    let what = format!("{} {}", p.name, p.version);
    let text = (files.iter())
        .find(|(f, _)| f == "plugin.toml")
        .and_then(|(_, b)| String::from_utf8(b.clone()).ok())
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        .ok_or_else(|| format!("{what}: the build has no plugin.toml"))?;
    let m = crate::manifest::parse(&text, "plugin.toml").map_err(|problems| {
        let first = problems
            .first()
            .map(|p| p.message.clone())
            .unwrap_or_default();
        format!("{what}: its plugin.toml has errors: {first}")
    })?;
    if m.name != p.name || m.version != p.version {
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        return Err(format!(
            "{what}: its plugin.toml says {} {}",
            m.name, m.version
        ));
    }
    if m.schema < 3 {
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        return Err(format!("{what}: needs plugin API 3 (plugin.toml schema 4)"));
    }
    if let Some(old) = crate::manifest::api_old(&m) {
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        return Err(format!("{what}: {}", old.message));
    }
    // As the host decides: 0.6.0-dev meets a floor of 0.6.0.
    if let Some(min) =
        (m.h7.min.as_ref()).filter(|min| crate::manifest::cmp_release(h7, min).is_lt())
    {
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        return Err(format!("{what} needs H7 {min} or newer; this is {h7}"));
    }
    let deps: BTreeMap<String, VersionReq> = (m.dependencies.iter())
        .filter(|(_, d)| !d.optional)
        .map(|(n, d)| (n.clone(), d.req.clone()))
        .collect();
    if deps != p.build.dependencies {
        // h7-lint: allow(plain-error) the text is the reason; check_manifest's caller codes it
        return Err(format!("{what}: its dependencies differ from the index's"));
    }
    Ok(m)
}

#[cfg(test)]
mod check_manifest_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    fn pick() -> Pick {
        let build = r#"{"tier": "community", "sha256": "", "key": "k", "signature": "00"}"#;
        Pick {
            name: "p".into(),
            version: Version::new(1, 0, 0),
            build: serde_json::from_str(build).unwrap(),
            explicit: true,
        }
    }

    fn check(min: &str, h7: &str) -> Result<Manifest, String> {
        let text = format!(
            "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n\n[h7]\nmin = \"{min}\"\n"
        );
        let files = vec![("plugin.toml".to_string(), text.into_bytes())];
        check_manifest(&pick(), &files, &Version::parse(h7).unwrap())
    }

    #[test]
    fn a_dev_build_meets_its_own_release_as_a_floor() {
        assert!(check("0.6.0", "0.6.0-dev").is_ok());
        assert!(check("0.6.0", "0.6.0").is_ok());
        assert!(check("0.5.0", "0.6.0-dev").is_ok());
    }

    #[test]
    fn a_plugin_api_2_build_is_refused_with_the_migrate_step() {
        let text = "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n";
        let files = vec![("plugin.toml".to_string(), text.as_bytes().to_vec())];
        let e = check_manifest(&pick(), &files, &Version::parse("0.6.0-dev").unwrap()).unwrap_err();
        assert!(e.contains("plugin API 2"), "{e}");
        assert!(e.contains("plugin migrate"), "{e}");
    }

    #[test]
    fn a_floor_above_the_release_still_refuses() {
        let e = check("0.6.1", "0.6.0-dev").unwrap_err();
        assert!(e.contains("needs H7 0.6.1 or newer"), "{e}");
    }
}
