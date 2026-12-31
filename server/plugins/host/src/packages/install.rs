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
use super::{Source, lockfile, plugins_lock, tarball, verify};
use crate::consent::{Ask, Consent};
use crate::manifest::Manifest;
use crate::workspaces::{Consents, Leave};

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
}

impl Coded for InstallError {
    fn code(&self) -> Code {
        match self {
            InstallError::Failed { .. } | InstallError::Partial { .. } => PLUGIN_INSTALL,
            InstallError::Declined { .. } => PLUGIN_DECLINED,
            InstallError::Unknown { .. } => PLUGIN_UNKNOWN,
            InstallError::Incompatible { .. } => PLUGIN_INCOMPATIBLE,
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
    /// What it would be let do beyond reading the person's workspaces.
    consents: Consents,
}

/// What the first, read-only half of a change found.
struct Prepared {
    lock: lockfile::Lock,
    fetched: Vec<Fetched>,
    ask: Option<Ask>,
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
    /// dependencies first. Empty when it is already there.
    pub async fn install(
        &self,
        name: &str,
        req: &VersionReq,
        consent: &dyn Consent,
    ) -> Result<Vec<(String, Version)>, InstallError> {
        let wants = vec![Want {
            name: name.into(),
            req: req.clone(),
            upgrade: true,
        }];
        self.apply(name, wants, true, false, consent).await
    }

    /// Updates `name`, or every plugin asked for that is not pinned; the
    /// names updated.
    pub async fn update(
        &self,
        name: Option<&str>,
        consent: &dyn Consent,
    ) -> Result<Vec<String>, InstallError> {
        let label = name.unwrap_or("plugins");
        let lock = self.installed().map_err(|e| failed(label, e))?;
        let names: Vec<String> = match name {
            Some(n) if !lock.plugins.contains_key(n) => {
                return Err(InstallError::Unknown { name: n.into() });
            }
            Some(n) => vec![n.into()],
            None => (lock.plugins.iter())
                .filter(|(_, e)| e.source == FROM_REGISTRY && explicit(e) && !e.pinned())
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
            })
            .collect();
        // Updating everything passes over a plugin that no longer starts
        // on this H7; naming one says why.
        let done = self
            .apply(label, wants, false, name.is_none(), consent)
            .await?;
        Ok(done.into_iter().map(|(n, _)| n).collect())
    }

    /// Resolve, fetch and check every build, ask once, then place each
    /// build, dependencies first. With `pass_over`, a plugin the registry
    /// says does not start on this H7 is left out, not refused.
    async fn apply(
        &self,
        label: &str,
        wants: Vec<Want>,
        mark_explicit: bool,
        pass_over: bool,
        consent: &dyn Consent,
    ) -> Result<Vec<(String, Version)>, InstallError> {
        let home = self.home.clone();
        let source = Arc::clone(&self.source);
        let keys = self.keys.clone();
        let h7 = self.h7.clone();
        let who = label.to_string();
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
            )?;
            Ok::<_, InstallError>((held, prepared))
        })
        .await
        .map_err(|e| failed(label, e))??;
        let Some(ask) = prepared.ask.clone() else {
            return Ok(Vec::new());
        };
        if !consent.ask(ask.clone()).await {
            return Err(InstallError::Declined { name: ask.name });
        }
        let home = self.home.clone();
        let registry = self.source.describe();
        tokio::task::spawn_blocking(move || {
            let done = commit(&home, &registry, prepared);
            drop(held);
            done
        })
        .await
        .map_err(|e| failed(label, e))?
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
        Ok(())
    }
}

impl Installer {
    /// Records the person's answer to a default plugin's first-use prompt
    /// (`first_use`): yes as an install consent is (with write, which the
    /// calls need), no as a refusal that holds until the plugin is reset.
    /// Blocking: call it off the async workers.
    pub fn first_use(&self, name: &str, leave: Leave, yes: bool) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        let (key, value) = match leave {
            Leave::Exec => (EXEC, EXEC_RUN),
            Leave::Git => (GIT, GIT_REMOTE),
        };
        if yes {
            entry.other.insert(key.into(), value.into());
            entry.other.insert(WORKSPACE.into(), WRITE.into());
        } else {
            entry.other.insert(key.into(), REFUSED.into());
        }
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))
    }

    /// Takes back what the person let `name` do: its lock entry says
    /// `read` for workspaces (G6) and no longer lets it run commands or
    /// fetch from git remotes. Blocking: call it off
    /// the async workers.
    pub fn read_only(&self, name: &str) -> Result<(), InstallError> {
        let _held = plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| failed(name, e))?;
        let mut lock = self.installed().map_err(|e| failed(name, e))?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Err(InstallError::Unknown { name: name.into() });
        };
        entry.other.insert(WORKSPACE.into(), "read".into());
        entry.other.remove(EXEC);
        entry.other.remove(GIT);
        lockfile::write(&self.home, &lock).map_err(|e| failed(name, e))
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
            mark_explicit,
        });
    };
    let mut fetched = Vec::new();
    let mut tools = BTreeSet::new();
    for pick in picks {
        let name = pick.name.clone();
        own_folder(home, &lock, &name).map_err(|e| failed(&name, e))?;
        let rel = format!("builds/{}.tar.gz", pick.build.sha256.to_ascii_lowercase());
        let gz = source.get(&rel).map_err(|e| failed(&name, e))?;
        verify(keys, &name, &pick.version, &pick.build, &gz).map_err(|e| failed(&name, e))?;
        let files = tarball::unpack(&gz).map_err(|e| failed(&name, e))?;
        let manifest = check_manifest(&pick, &files, h7).map_err(|e| failed(&name, e))?;
        let uses = crate::catalog::uses(&manifest).map_err(|e| failed(&name, coded(&e)))?;
        let consents = Consents::asked(&uses);
        tools.extend(uses.tools);
        fetched.push(Fetched {
            pick,
            files,
            consents,
        });
    }
    let ask = Ask {
        name: first.name.clone(),
        version: first.version.clone(),
        tier: first.build.tier.as_str().into(),
        tools: tools.into_iter().collect(),
        // Each with its own tier: a dependency may be trusted less than
        // the plugin asked for.
        dependencies: (fetched.iter())
            .filter(|f| f.pick.name != first.name)
            .map(|f| {
                format!(
                    "{} {} ({})",
                    f.pick.name,
                    f.pick.version,
                    f.pick.build.tier.as_str()
                )
            })
            .collect(),
        writes: asked(&fetched, |c| c.write),
        runs: asked(&fetched, |c| c.exec),
        git_remotes: asked(&fetched, |c| c.git),
    };
    Ok(Prepared {
        lock,
        fetched,
        ask: Some(ask),
        mark_explicit,
    })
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
        consents,
    } in fetched
    {
        let name = pick.name.clone();
        own_folder(home, &lock, &name).map_err(|e| fail(&name, e, &done))?;
        place(&lockfile::plugins_dir(home), &name, &files)
            .map_err(|e| fail(&name, e.to_string(), &done))?;
        let mut entry = entry(&lock, &pick, registry, mark_explicit);
        if consents.write {
            entry.other.insert(WORKSPACE.into(), WRITE.into());
        }
        if consents.exec {
            entry.other.insert(EXEC.into(), EXEC_RUN.into());
        }
        if consents.git {
            entry.other.insert(GIT.into(), GIT_REMOTE.into());
        }
        lock.record(name.clone(), entry);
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

/// The lock entry key that records the person let the plugin change files
/// in their workspaces (G6): [`WRITE`], or `"read"` once they took it back.
pub const WORKSPACE: &str = "workspace";
pub const WRITE: &str = "write";
/// The lock entry key that records the person let the plugin run the
/// programs it declares (`consent:exec`): [`EXEC_RUN`]; gone once they
/// took it back.
pub const EXEC: &str = "exec";
pub const EXEC_RUN: &str = "run";
/// The lock entry key that records the person let the plugin fetch from
/// git remotes and add worktrees (`consent:git`): [`GIT_REMOTE`]; gone
/// once they took it back.
pub const GIT: &str = "git";
pub const GIT_REMOTE: &str = "remote";
/// What [`EXEC`] or [`GIT`] says when the person said no to a default
/// plugin's first-use prompt.
pub const REFUSED: &str = "refused";

/// The plugins of an install asked for one consent.
fn asked(fetched: &[Fetched], which: impl Fn(Consents) -> bool) -> Vec<String> {
    fetched
        .iter()
        .filter(|f| which(f.consents))
        .map(|f| f.pick.name.clone())
        .collect()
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
    lockfile::Entry {
        version: p.version.to_string(),
        hash: String::new(),
        source: FROM_REGISTRY.into(),
        requires: p.build.dependencies.keys().cloned().collect(),
        other,
    }
}

/// 0.5's `check_manifest`, minus the consent tier check and the v1 branch:
/// the build is the plugin the index says, for plugin API v2, for this H7.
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
        return Err(format!(
            "{what}: needs plugin API v2 (plugin.toml schema 3)"
        ));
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
            "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n\n[h7]\nmin = \"{min}\"\n"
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
    fn a_floor_above_the_release_still_refuses() {
        let e = check("0.6.1", "0.6.0-dev").unwrap_err();
        assert!(e.contains("needs H7 0.6.1 or newer"), "{e}");
    }
}
