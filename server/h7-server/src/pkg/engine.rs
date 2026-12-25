//! Install, update and remove registry plugins, in Rust (spec §9.1, plan
//! M6.1). Each runs as a [`Job`]: fetching (the signed index, then each
//! build), verifying (the hash, then the ed25519 signature, then that the
//! key may sign the tier claimed), checking (the archive and its
//! `plugin.toml` against the index), installing (swapped into
//! `<home>/scripts/<name>` and recorded in `lock.json`, under the plugin
//! folder's lock), loading (the server's reload hook), done.
//!
//! Any failure refuses the whole change: nothing is written until every
//! build has passed. Signature failures read `h7/signature: ...`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use h7_manifest::printable;
use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};

use super::index::{Build, Index};
use super::job::{Job, Step};
use super::keys::{self, Keys};
use super::prompt::{self, Asked, Grants, Kind, Plan, Prompt};
use super::resolve::{self, Installed, Pick, Want};
use super::tarball;
use crate::seed::{self, Entry, Lock};
use place::{Change, Files, place_all, recover};

/// Where H7 fetches the index from.
pub const INDEX_URL: &str = "https://h7.adam.lol/plugins/";

/// What a lockfile entry of a registry install says it came from.
pub const FROM_REGISTRY: &str = "registry";

/// The lockfile key of the version an update replaced.
pub const PREVIOUS: &str = "previous";

/// How long an install waits for another plugin command to end.
const LOCK_WAIT: Duration = Duration::from_secs(60);

/// Where the index and its builds come from.
pub trait Source: Send + Sync {
    /// The file at `rel` (`index.json`, `index.json.sig`,
    /// `builds/<sha256>.tar.gz`) under the index's root.
    fn get(&self, rel: &str) -> Result<Vec<u8>, String>;
    /// Where it is, for the lockfile.
    fn describe(&self) -> String;
}

/// An index on the web: `base` ends with `/`.
pub struct Web(pub String);

impl Source for Web {
    fn get(&self, rel: &str) -> Result<Vec<u8>, String> {
        let url = format!("{}{rel}", self.0);
        crate::toolchain::download(&url).map_err(|e| format!("cannot fetch {url}: {e}"))
    }

    fn describe(&self) -> String {
        self.0.clone()
    }
}

/// An index in a folder (a mirror, or the tests' fake one).
pub struct Folder(pub PathBuf);

impl Source for Folder {
    fn get(&self, rel: &str) -> Result<Vec<u8>, String> {
        if rel.split('/').any(|p| p == ".." || p.is_empty()) {
            return Err(format!("cannot fetch {rel}"));
        }
        let path = self.0.join(rel);
        fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    }

    fn describe(&self) -> String {
        self.0.display().to_string()
    }
}

/// Called with a plugin's name once its folder changed: the server loads,
/// reloads or unloads it there (the Plugins service, plan M6.3).
pub type Reload = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// An update [`Engine::updates`] found: (name, from, to).
pub type Found = (String, Version, Version);

pub struct Engine {
    pub home: PathBuf,
    pub source: Box<dyn Source>,
    pub keys: Keys,
    /// The running H7: builds that need a newer one are skipped.
    pub h7: Version,
    pub reload: Reload,
    /// The newest index read: the index, signature checked, or why it
    /// failed. Every read sets it, so a good read clears an old error.
    last: Mutex<Option<Result<Index, String>>>,
    /// Builds Detail read lately, by SHA-256 ([`detail::KEPT_BUILDS`]).
    kept: detail::Kept,
}

impl Engine {
    pub fn new(home: &Path, source: Box<dyn Source>, keys: Keys) -> Engine {
        Engine {
            home: home.to_path_buf(),
            source,
            keys,
            h7: Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version::new(0, 0, 0)),
            reload: Box::new(|_| Ok(())),
            last: Mutex::new(None),
            kept: Mutex::default(),
        }
    }

    /// The index, its signature checked.
    pub fn index(&self) -> Result<Index, String> {
        let read = self.read_index();
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = Some(read.clone());
        read
    }

    fn read_index(&self) -> Result<Index, String> {
        let bytes = self.source.get("index.json")?;
        let sig = self.source.get("index.json.sig")?;
        Index::verified(&bytes, &sig, &self.keys)
    }

    /// Installs `name` (and what it needs). The lines say what changed.
    pub fn install(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        let want = Want {
            name: name.into(),
            req: VersionReq::STAR,
            upgrade: false,
        };
        self.finish(job, self.apply(want, None, job))
    }

    /// [`Engine::install`] after the user said yes to `asked`, from
    /// [`Engine::install_prompt`]: refused unless the index still gives
    /// the very prompt the user saw (the same builds, and the same
    /// grants).
    pub fn install_asked(
        &self,
        name: &str,
        asked: &Prompt,
        job: &Job,
    ) -> Result<Vec<String>, String> {
        let want = Want {
            name: name.into(),
            req: VersionReq::STAR,
            upgrade: false,
        };
        self.finish(job, self.apply(want, Some(asked), job))
    }

    /// Updates `name` to its newest version this H7 and the other
    /// installed plugins allow.
    pub fn update(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        self.update_inner(name, None, job)
    }

    /// [`Engine::update`] after the user said yes to `asked`, from
    /// [`Engine::update_prompt`]: refused unless the index still gives
    /// the very prompt the user saw (the same builds, and the same grants
    /// on both sides of the diff).
    pub fn update_asked(
        &self,
        name: &str,
        asked: &Prompt,
        job: &Job,
    ) -> Result<Vec<String>, String> {
        self.update_inner(name, Some(asked), job)
    }

    fn update_inner(
        &self,
        name: &str,
        asked: Option<&Prompt>,
        job: &Job,
    ) -> Result<Vec<String>, String> {
        let result = match seed::read_lock(&self.home) {
            Ok(lock) if !lock.plugins.contains_key(name) => Err(format!("{name} is not installed")),
            Ok(_) => self.apply(
                Want {
                    name: name.into(),
                    req: VersionReq::STAR,
                    upgrade: true,
                },
                asked,
                job,
            ),
            Err(e) => Err(format!("cannot read the lockfile: {e}")),
        };
        self.finish(job, result)
    }

    /// What [`Engine::install`] would ask (spec §4.5): `name` and the
    /// dependencies it would install or update. None when nothing would
    /// change.
    pub fn install_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        let want = Want {
            name: name.into(),
            req: VersionReq::STAR,
            upgrade: false,
        };
        self.prompt(want, Kind::Install)
    }

    /// What [`Engine::update`] would ask: what changed since the
    /// installed version. None when it is the newest allowed.
    pub fn update_prompt(&self, name: &str) -> Result<Option<Prompt>, String> {
        if !read_lock(&self.home)?.plugins.contains_key(name) {
            return Err(format!("{name} is not installed"));
        }
        let want = Want {
            name: name.into(),
            req: VersionReq::STAR,
            upgrade: true,
        };
        self.prompt(want, Kind::Update)
    }

    fn prompt(&self, want: Want, kind: Kind) -> Result<Option<Prompt>, String> {
        self.prompt_for(&self.plan(&want)?, kind)
    }

    /// The prompt for what `planned` would change.
    fn prompt_for(&self, planned: &Planned, kind: Kind) -> Result<Option<Prompt>, String> {
        let Planned {
            index,
            lock,
            have,
            picks,
        } = planned;
        if picks.is_empty() {
            return Ok(None);
        }
        // The installed version's grants: from the index only when the
        // installed copy came from it (a local folder may declare less
        // than the registry's build of the same version), and only if the
        // index still has that version. Otherwise everything shows as
        // added.
        let was = |p: &Pick| {
            let h = have.get(&p.name)?;
            let from_index = (lock.plugins.get(&p.name))
                .is_some_and(|e| e.source == FROM_REGISTRY || e.source == seed::FROM_DEFAULTS);
            let old = (index.plugins.get(&p.name))
                .filter(|_| from_index)
                .and_then(|i| i.versions.get(&h.version))
                .and_then(|b| b.grants.as_ref());
            Some((&h.version, old))
        };
        let mut plans = Vec::new();
        for p in picks {
            // A build that does not list what it may do cannot be asked
            // about; showing it as asking for nothing would fail open.
            let grants = p.build.grants.as_ref().ok_or_else(|| {
                format!(
                    "{} {} does not list its permissions in the plugin index, \
                     so H7 cannot show what it may do; nothing was changed",
                    p.name, p.version
                )
            })?;
            agrees(p, grants)?;
            plans.push(Plan {
                name: &p.name,
                version: &p.version,
                tier: Some(p.build.tier),
                grants,
                explicit: p.explicit,
                from: was(p),
            });
        }
        let mut prompt = prompt::prompt(kind, &plans);
        prompt.asked = picks.iter().map(asked).collect();
        Ok(Some(prompt))
    }

    /// What `want` would change, as both [`Engine::prompt`] and
    /// [`Engine::apply`] see it: the index, the lockfile, the installed
    /// plugins, and the builds that differ from them.
    fn plan(&self, want: &Want) -> Result<Planned, String> {
        let index = self.index()?;
        let lock = read_lock(&self.home)?;
        let have = installed(&self.home, &lock);
        let picks: Vec<Pick> = resolve::plan(&index, &have, std::slice::from_ref(want), &self.h7)?
            .into_iter()
            .filter(|p| have.get(&p.name).is_none_or(|h| h.version != p.version))
            .collect();
        // The resolver never picks an older version; this keeps it so.
        if let Some(p) =
            (picks.iter()).find(|p| have.get(&p.name).is_some_and(|h| p.version < h.version))
        {
            return Err(format!(
                "{} {} is older than the installed one; H7 does not move a plugin to an older version",
                p.name, p.version
            ));
        }
        Ok(Planned {
            index,
            lock,
            have,
            picks,
        })
    }

    /// The registry plugins with a newer version allowed: (name, from,
    /// to). A pinned one is left out (naming it to [`Engine::update`]
    /// still updates it), and so is a default as H7 shipped it (it
    /// updates with H7).
    pub fn updates(&self) -> Result<Vec<Found>, String> {
        self.updates_in(&self.index()?)
    }

    /// [`Engine::updates`] from the newest index read, without fetching;
    /// None: none was read yet. Err if that read failed, even when an
    /// older one worked: its list may no longer be true.
    pub fn known_updates(&self) -> Option<Result<Vec<Found>, String>> {
        let last = self
            .last
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()?;
        Some(match last {
            Ok(index) => self.updates_in(&index),
            Err(e) => Err(format!("could not read the registry: {e}")),
        })
    }

    fn updates_in(&self, index: &Index) -> Result<Vec<Found>, String> {
        let lock = read_lock(&self.home)?;
        let installed = installed(&self.home, &lock);
        let mut found = Vec::new();
        for (name, have) in &installed {
            if (lock.plugins.get(name)).is_none_or(|e| e.source != FROM_REGISTRY || e.pinned()) {
                continue;
            }
            let want = [Want {
                name: name.clone(),
                req: VersionReq::STAR,
                upgrade: true,
            }];
            if let Ok(picks) = resolve::plan(index, &installed, &want, &self.h7)
                && let Some(pick) = picks.iter().find(|p| &p.name == name)
                && pick.version > have.version
            {
                found.push((name.clone(), have.version.clone(), pick.version.clone()));
            }
        }
        Ok(found)
    }

    /// Removes `name`, unless an installed plugin needs it. Its data
    /// (`plugin-data/`) stays.
    pub fn remove(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        let result = (|| {
            job.step(Step::Checking);
            let _one = h7_core::plugins_lock::exclusive(&self.home, LOCK_WAIT)
                .map_err(|e| e.to_string())?;
            let mut lock = read_lock(&self.home)?;
            let mut lines = recover(&self.home, &lock)?;
            let folder = seed::plugins_dir(&self.home).join(name);
            let Some(entry) = lock.plugins.get(name).cloned() else {
                if folder.exists() {
                    return Err(format!(
                        "{name} is a plugin of your own in {}; H7 does not delete it",
                        folder.display()
                    ));
                }
                return Err(format!("{name} is not installed"));
            };
            let needed_by: Vec<&String> = (lock.plugins.iter())
                .filter(|(other, e)| *other != name && e.requires.iter().any(|r| r == name))
                .map(|(other, _)| other)
                .collect();
            if let Some(first) = needed_by.first() {
                return Err(format!("{first} needs {name}; remove {first} first"));
            }
            if folder.exists() && seed::hash_dir(&folder).ok().as_ref() != Some(&entry.hash) {
                return Err(format!(
                    "{name} was changed by hand since it was installed; H7 does not delete it"
                ));
            }
            job.step(Step::Installing);
            lock.plugins.remove(name);
            if is_default(name, &entry) && !lock.removed.iter().any(|r| r == name) {
                lock.removed.push(name.into());
            }
            // The folder moves aside, the lockfile is written, and only
            // then is the folder deleted.
            let change = Change { name, files: None };
            place_all(&self.home, "remove", &[change], || {
                write_lock(&self.home, &lock)
            })?;
            lines.push(format!("removed {name}"));
            // One installed later under the name is asked again.
            if let Err(e) = crate::plugins_v2::consent::forget(&self.home, name) {
                lines.push(format!(
                    "what you agreed to for {name} was not deleted ({e})"
                ));
            }
            Ok(lines)
        })();
        let result = result.map(|mut lines| {
            self.load(job, &[name], &mut lines);
            lines
        });
        self.finish(job, result)
    }

    fn finish(
        &self,
        job: &Job,
        result: Result<Vec<String>, String>,
    ) -> Result<Vec<String>, String> {
        match &result {
            Ok(_) => job.step(Step::Done),
            Err(e) => job.fail(e.clone()),
        }
        result
    }

    fn apply(&self, want: Want, asked: Option<&Prompt>, job: &Job) -> Result<Vec<String>, String> {
        job.step(Step::Fetching);
        let planned = self.plan(&want)?;
        // What the user said yes to must be what is installed: the index
        // may have changed since the prompt was made. The prompt is made
        // again and compared whole, so a change to only the grants (of a
        // build, or of the installed version an update is shown against)
        // is caught too, not only a change of build.
        if let Some(asked) = asked {
            let kind = if want.upgrade {
                Kind::Update
            } else {
                Kind::Install
            };
            if self.prompt_for(&planned, kind)?.as_ref() != Some(asked) {
                return Err(
                    "the plugin index changed since you were asked; nothing was changed, ask again"
                        .into(),
                );
            }
        }
        let Planned {
            index,
            lock: seen,
            have,
            picks,
        } = planned;
        if picks.is_empty() {
            let version = have.get(&want.name).map(|h| h.version.clone());
            let yanked = (version.as_ref())
                .zip(index.plugins.get(&want.name))
                .is_some_and(|(v, p)| p.yanked.contains(v));
            let version = version.map(|v| v.to_string()).unwrap_or_default();
            let lines = if want.upgrade && yanked {
                // Moving off a yanked version to an older one is a choice
                // the user makes, not something update does.
                vec![format!(
                    "{name} {version} was yanked and has no newer version; \
                     to go back to an older one, remove {name} and install it again",
                    name = want.name
                )]
            } else if want.upgrade {
                vec![
                    self.held_back(&index, &have, &want.name)
                        .unwrap_or_else(|| format!("{} {version} is the newest", want.name)),
                ]
            } else {
                self.mark_explicit(&want.name)?;
                vec![format!("{} {version} is already installed", want.name)]
            };
            return Ok(lines);
        }
        let mut downloads = Vec::new();
        for pick in &picks {
            let rel = format!("builds/{}.tar.gz", pick.build.sha256.to_ascii_lowercase());
            downloads.push(self.source.get(&rel)?);
        }
        job.step(Step::Verifying);
        for (pick, bytes) in picks.iter().zip(&downloads) {
            verify(&self.keys, &pick.name, &pick.version, &pick.build, bytes)?;
        }
        job.step(Step::Checking);
        let mut unpacked = Vec::new();
        for (pick, bytes) in picks.iter().zip(&downloads) {
            let files = tarball::unpack(bytes)
                .map_err(|e| format!("{} {}: {e}", pick.name, pick.version))?;
            check_manifest(pick, &files, &self.h7)?;
            unpacked.push(files);
        }
        job.step(Step::Installing);
        let mut lines;
        {
            let _one = h7_core::plugins_lock::exclusive(&self.home, LOCK_WAIT)
                .map_err(|e| e.to_string())?;
            let mut lock = read_lock(&self.home)?;
            lines = recover(&self.home, &lock)?;
            // The plan was made from the lockfile as it was before the
            // downloads; another install may have changed it since.
            if installed(&self.home, &lock) != have {
                return Err(
                    "the installed plugins changed while this ran; nothing was changed, run it again"
                        .into(),
                );
            }
            // The prompt shows an update against the installed copy's
            // source; a copy swapped for one of the same version from
            // elsewhere would make that diff wrong.
            let origin = |l: &Lock, name: &str| {
                l.plugins
                    .get(name)
                    .map(|e| (e.source.clone(), e.hash.clone()))
            };
            if (picks.iter()).any(|p| origin(&lock, &p.name) != origin(&seen, &p.name)) {
                return Err(
                    "the installed plugins changed while this ran; nothing was changed, run it again"
                        .into(),
                );
            }
            for pick in &picks {
                self.check_replaceable(&lock, &pick.name)?;
            }
            for (pick, files) in picks.iter().zip(&unpacked) {
                let before = lock.plugins.get(&pick.name).map(|e| e.version.clone());
                lock.record(pick.name.clone(), self.entry(&lock, pick, files));
                lock.removed.retain(|r| r != &pick.name);
                lines.push(
                    match before.filter(|old| *old != pick.version.to_string()) {
                        Some(old) => format!("updated {} {old} -> {}", pick.name, pick.version),
                        None => format!("installed {} {}", pick.name, pick.version),
                    },
                );
            }
            let changes: Vec<Change> = (picks.iter().zip(&unpacked))
                .map(|(p, f)| Change {
                    name: &p.name,
                    files: Some(f.as_slice()),
                })
                .collect();
            place_all(&self.home, "install", &changes, || {
                write_lock(&self.home, &lock)
            })?;
        }
        // Only a prompt the user had to say yes to is consent: one that
        // needed no yes (an update that adds nothing) was never shown.
        // Without one, what was agreed before moves to the new version.
        let consented = asked.is_some_and(|p| p.needed);
        for (pick, files) in picks.iter().zip(&unpacked) {
            if consented {
                self.record_consent(pick, files, &mut lines);
            } else if let Err(e) =
                crate::plugins_v2::consent::carry(&self.home, &pick.name, &pick.version.to_string())
            {
                lines.push(format!(
                    "{}: what you agreed to was not moved to {} ({e}); \
                     it gets only its basic services until it is asked again",
                    pick.name, pick.version
                ));
            }
        }
        for pick in &picks {
            let loose = format!("{}.luau", pick.name);
            if seed::plugins_dir(&self.home).join(&loose).is_file() {
                lines.push(format!(
                    "note: your script {loose} replaces the {} plugin while it exists",
                    pick.name
                ));
            }
        }
        let names: Vec<&str> = picks.iter().map(|p| p.name.as_str()).collect();
        self.load(job, &names, &mut lines);
        Ok(lines)
    }

    /// Why an update kept `name` when the index has a newer version: it
    /// needs a newer H7, or another installed plugin does not allow it.
    fn held_back(
        &self,
        index: &Index,
        have: &BTreeMap<String, Installed>,
        name: &str,
    ) -> Option<String> {
        let at = &have.get(name)?.version;
        let plugin = index.plugins.get(name)?;
        let (newer, build) = (plugin.versions.iter().rev())
            .find(|(v, _)| !plugin.yanked.contains(v))
            .filter(|(v, _)| *v > at)?;
        let release = Version::new(self.h7.major, self.h7.minor, self.h7.patch);
        if !build.h7.matches(&release) {
            return Some(format!(
                "{name} {at} is the newest this H7 allows ({name} {newer} needs H7 {}; this is H7 {})",
                build.h7, self.h7
            ));
        }
        let (who, req) =
            (have.iter())
                .filter(|(other, _)| *other != name)
                .find_map(|(other, p)| {
                    (p.dependencies.get(name))
                        .filter(|r| !r.matches(newer))
                        .map(|r| (other, r))
                })?;
        Some(format!(
            "{name} {at} is the newest {who} allows ({who} needs {name} {req}; {name} {newer} is in the index)"
        ))
    }

    /// Records what the user agreed to for a plugin API v2 build the
    /// prompt asked about: the items of its `plugin.toml` that the
    /// index's grants (what the prompt showed) list. The v2 runtime
    /// grants a plugin only what this record holds (spec 4.5).
    fn record_consent(&self, pick: &Pick, files: &[(String, Vec<u8>)], lines: &mut Vec<String>) {
        let Some(grants) = pick.build.grants.as_ref() else {
            return;
        };
        let manifest = (files.iter())
            .find(|(p, _)| p == "plugin.toml")
            .and_then(|(_, b)| std::str::from_utf8(b).ok())
            .and_then(|text| h7_manifest::parse(text, "plugin.toml").ok())
            .filter(|m| m.schema >= 3);
        let Some(manifest) = manifest else { return };
        let shown = |item: &str| {
            use crate::plugins_v2::consent::Item;
            let service = match Item::parse(item) {
                Item::Service(s) | Item::Scope(s, _) | Item::Param(s, _, _) => s,
            };
            let Some((_, g)) =
                (grants.services.iter()).find(|(k, _)| k.eq_ignore_ascii_case(service))
            else {
                return false;
            };
            match Item::parse(item) {
                Item::Service(_) => true,
                Item::Scope(_, scope) => g.scopes.iter().any(|x| x == scope),
                Item::Param(_, param, value) => {
                    (g.params.get(param)).is_some_and(|vs| vs.iter().any(|v| v == value))
                }
            }
        };
        if let Err(e) = crate::plugins_v2::consent::record(&self.home, &manifest, shown) {
            lines.push(format!(
                "{} was installed, but what you agreed to was not saved ({e}); \
                 it gets only its basic services until it is asked again",
                pick.name
            ));
        }
    }

    /// Has the server load (or unload) each of `names`. The change is
    /// already made, so a plugin that fails to load is a note in `lines`,
    /// not a failed job.
    fn load(&self, job: &Job, names: &[&str], lines: &mut Vec<String>) {
        job.step(Step::Loading);
        let failed: Vec<String> = (names.iter())
            .filter_map(|n| (self.reload)(n).err().map(|e| format!("{n} ({e})")))
            .collect();
        if !failed.is_empty() {
            lines.push(format!(
                "the files are in place, but these did not load: {}",
                failed.join("; ")
            ));
        }
    }

    /// Records `name`, asked for by name, as wanted for itself rather than
    /// only as a dependency, so removing what needed it does not leave it
    /// looking unused.
    fn mark_explicit(&self, name: &str) -> Result<(), String> {
        let _one =
            h7_core::plugins_lock::exclusive(&self.home, LOCK_WAIT).map_err(|e| e.to_string())?;
        let mut lock = read_lock(&self.home)?;
        let Some(entry) = lock.plugins.get_mut(name) else {
            return Ok(());
        };
        if entry.other.get("explicit").and_then(|v| v.as_bool()) == Some(true) {
            return Ok(());
        }
        entry.other.insert("explicit".into(), true.into());
        write_lock(&self.home, &lock)
    }

    /// Refuses to write over a folder of the user's own, or one they
    /// edited since H7 installed it.
    fn check_replaceable(&self, lock: &Lock, name: &str) -> Result<(), String> {
        let folder = seed::plugins_dir(&self.home).join(name);
        if !folder.exists() {
            return Ok(());
        }
        let Some(entry) = lock.plugins.get(name) else {
            return Err(format!(
                "{} is a plugin of your own; H7 does not replace it",
                folder.display()
            ));
        };
        match seed::hash_dir(&folder) {
            Ok(hash) if hash == entry.hash => Ok(()),
            _ => Err(format!(
                "{name} was changed by hand since it was installed; H7 does not replace it"
            )),
        }
    }

    fn entry(&self, lock: &Lock, pick: &Pick, files: &Files) -> Entry {
        let was_explicit = (lock.plugins.get(&pick.name))
            .and_then(|e| e.other.get("explicit"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let deps: serde_json::Map<String, serde_json::Value> = (pick.build.dependencies.iter())
            .map(|(n, r)| (n.clone(), r.to_string().into()))
            .collect();
        let mut other = BTreeMap::new();
        other.insert("explicit".into(), (pick.explicit || was_explicit).into());
        other.insert("tier".into(), pick.build.tier.as_str().into());
        other.insert(
            "sha256".into(),
            pick.build.sha256.to_ascii_lowercase().into(),
        );
        other.insert("dependencies".into(), deps.into());
        other.insert("registry".into(), self.source.describe().into());
        // The version it replaces, for the detail page's "since 0.4.0".
        if let Some(old) = (lock.plugins.get(&pick.name))
            .map(|e| e.version.clone())
            .filter(|old| !old.is_empty() && *old != pick.version.to_string())
        {
            other.insert(PREVIOUS.into(), old.into());
        }
        if lock
            .plugins
            .get(&pick.name)
            .is_some_and(|e| is_default(&pick.name, e))
        {
            other.insert(DEFAULT_FLAG.into(), true.into());
        }
        Entry {
            version: pick.version.to_string(),
            hash: seed::hash_files(files),
            source: FROM_REGISTRY.into(),
            requires: pick.build.dependencies.keys().cloned().collect(),
            other,
        }
    }
}

/// What [`Engine::plan`] found.
struct Planned {
    index: Index,
    lock: Lock,
    have: BTreeMap<String, Installed>,
    picks: Vec<Pick>,
}

/// The build `pick` installs, as a prompt records it.
fn asked(pick: &Pick) -> Asked {
    Asked {
        name: pick.name.clone(),
        version: pick.version.clone(),
        sha256: pick.build.sha256.to_ascii_lowercase(),
    }
}

/// Marks the entry of a default updated from the registry: its source
/// reads `registry` from then on, and removing it must still keep it
/// removed.
const DEFAULT_FLAG: &str = "default";

/// A default plugin: seeding would bring it back unless `lock.removed`
/// names it.
fn is_default(name: &str, entry: &Entry) -> bool {
    entry.source == seed::FROM_DEFAULTS
        || entry.other.get(DEFAULT_FLAG).and_then(|v| v.as_bool()) == Some(true)
        || seed::DEFAULTS.iter().any(|d| d.name == name)
}

fn read_lock(home: &Path) -> Result<Lock, String> {
    seed::read_lock(home).map_err(|e| format!("cannot read the lockfile: {e}"))
}

fn write_lock(home: &Path, lock: &Lock) -> Result<(), String> {
    place::fail_point("<lock>")
        .and_then(|()| seed::write_lock(home, lock))
        .map_err(|e| format!("cannot write the lockfile: {e}"))
}

/// The installed plugins, as the resolver sees them. Entries with a
/// version that does not parse, or whose folder is gone, are left out.
fn installed(home: &Path, lock: &Lock) -> BTreeMap<String, Installed> {
    let mut found = BTreeMap::new();
    for (name, entry) in &lock.plugins {
        let Ok(version) = Version::parse(&entry.version) else {
            continue;
        };
        if !seed::plugins_dir(home).join(name).is_dir() {
            continue;
        }
        let recorded = entry.other.get("dependencies").and_then(|d| d.as_object());
        let mut dependencies: BTreeMap<String, VersionReq> = (entry.requires.iter())
            .map(|r| (r.clone(), VersionReq::STAR))
            .collect();
        for (dep, req) in recorded.into_iter().flatten() {
            if let Some(req) = req.as_str().and_then(|r| VersionReq::parse(r).ok()) {
                dependencies.insert(dep.clone(), req);
            }
        }
        found.insert(
            name.clone(),
            Installed {
                version,
                dependencies,
            },
        );
    }
    found
}

/// What a build's signature covers.
/// Refuses a build whose index entry lists a service it uses
/// (`services`) that its grants leave out, or tools without the Tools
/// service: the prompt shows only the grants, so either would hide what
/// the build may do. This catches an inconsistent index, not a hostile
/// one (plan M2.1 checks the manifest).
fn agrees(p: &Pick, grants: &Grants) -> Result<(), String> {
    let has = |key: &str| (grants.services.keys()).any(|k| k.eq_ignore_ascii_case(key));
    let missing = (p.build.services.keys())
        .find(|k| !has(k))
        .map(|k| k.as_str())
        .or_else(|| (!grants.tools.is_empty() && !has("tools")).then_some("tools"));
    match missing {
        Some(key) => Err(format!(
            "{} {} uses the {} service but its permissions in the plugin index \
             leave it out, so H7 cannot show what it may do; nothing was changed",
            p.name,
            p.version,
            printable(key)
        )),
        None => Ok(()),
    }
}

pub fn build_message(name: &str, version: &Version, build: &Build, sha256: &str) -> String {
    format!(
        "h7-build\n{name}\n{version}\n{}\n{sha256}\n",
        build.tier.as_str()
    )
}

/// Checks a downloaded build: its hash, then its signature, then that its
/// key may sign the tier it claims.
pub fn verify(
    keys: &Keys,
    name: &str,
    version: &Version,
    build: &Build,
    bytes: &[u8],
) -> Result<(), String> {
    let refused = |why: String| format!("h7/signature: {name} {version} is refused: {why}");
    let sha256 = keys::to_hex(&Sha256::digest(bytes));
    if sha256 != build.sha256.to_ascii_lowercase() {
        return Err(refused("the download does not match its hash".into()));
    }
    let key = (keys.usable(&build.key))
        .ok_or_else(|| refused(format!("key {} is not trusted", build.key)))?;
    let signature = keys::from_hex(&build.signature)
        .ok_or_else(|| refused("the signature is not hex".into()))?;
    if !keys::signed_by(
        key,
        build_message(name, version, build, &sha256).as_bytes(),
        &signature,
    ) {
        return Err(refused("the signature does not match".into()));
    }
    if !key.tiers.contains(&build.tier) {
        return Err(refused(format!(
            "it claims tier {}, which key {} may not sign",
            build.tier.as_str(),
            key.id
        )));
    }
    Ok(())
}

/// The build's `plugin.toml` names the plugin, version and dependencies
/// the index does, and its `[h7]` table allows this H7 (the index's `h7`
/// range is signed with the index but not with the build, and the loader
/// reads `[h7]`, so a mismatch would install a plugin that never loads).
/// Its paths use no token its tier may not use (`$home` in a community
/// build: spec 9.2), which the runtime would leave out of its grant.
fn check_manifest(pick: &Pick, files: &[(String, Vec<u8>)], h7: &Version) -> Result<(), String> {
    let what = format!("{} {}", pick.name, pick.version);
    let text = (files.iter())
        .find(|(p, _)| p == "plugin.toml")
        .and_then(|(_, b)| String::from_utf8(b.clone()).ok())
        .ok_or_else(|| format!("{what}: the build has no plugin.toml"))?;
    let manifest = h7_manifest::parse(&text, "plugin.toml").map_err(|problems| {
        let first = problems
            .first()
            .map(|p| p.message.clone())
            .unwrap_or_default();
        format!("{what}: its plugin.toml has errors: {first}")
    })?;
    if manifest.name != pick.name || manifest.version != pick.version {
        return Err(format!(
            "{what}: its plugin.toml says {} {}",
            manifest.name, manifest.version
        ));
    }
    let tier = match pick.build.tier {
        keys::Tier::Official => h7_api::registry::Tier::Official,
        keys::Tier::Verified => h7_api::registry::Tier::Verified,
        keys::Tier::Community => h7_api::registry::Tier::Community,
    };
    if let Some(why) = crate::plugins_v2::consent::refused(&manifest, tier).first() {
        return Err(format!("{what}: {why}"));
    }
    let deps: BTreeMap<String, VersionReq> = (manifest.dependencies.into_iter())
        .filter(|(_, d)| !d.optional)
        .map(|(n, d)| (n, d.req))
        .collect();
    if deps != pick.build.dependencies {
        return Err(format!("{what}: its dependencies differ from the index's"));
    }
    // A schema 3 plugin is for plugin API v2, which the v2 runtime runs
    // (its services' ranges are checked there).
    let api = if manifest.schema >= 3 {
        Version::new(2, 0, 0)
    } else {
        Version::parse(h7_lua::API_VERSION).unwrap_or(Version::new(1, 0, 0))
    };
    if !manifest.h7.api.matches(&api) {
        return Err(format!(
            "{what} needs plugin API {}; this H7 has {api}",
            manifest.h7.api
        ));
    }
    let release = Version::new(h7.major, h7.minor, h7.patch);
    if let Some(min) = manifest
        .h7
        .min
        .filter(|min| release < Version::new(min.major, min.minor, min.patch))
    {
        return Err(format!("{what} needs H7 {min} or newer; this is H7 {h7}"));
    }
    Ok(())
}

pub mod detail;
pub(crate) mod place;

#[cfg(test)]
mod tests;
