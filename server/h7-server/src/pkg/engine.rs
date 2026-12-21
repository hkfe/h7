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
use std::time::Duration;

use semver::{Version, VersionReq};
use sha2::{Digest, Sha256};

use super::index::{Build, Index};
use super::job::{Job, Step};
use super::keys::{self, Keys};
use super::resolve::{self, Installed, Pick, Want};
use super::tarball;
use crate::seed::{self, Entry, Lock};

/// Where H7 fetches the index from.
pub const INDEX_URL: &str = "https://h7.dev/plugins/";

/// What a lockfile entry of a registry install says it came from.
pub const FROM_REGISTRY: &str = "registry";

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

pub struct Engine {
    pub home: PathBuf,
    pub source: Box<dyn Source>,
    pub keys: Keys,
    /// The running H7: builds that need a newer one are skipped.
    pub h7: Version,
    pub reload: Reload,
}

impl Engine {
    pub fn new(home: &Path, source: Box<dyn Source>, keys: Keys) -> Engine {
        Engine {
            home: home.to_path_buf(),
            source,
            keys,
            h7: Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version::new(0, 0, 0)),
            reload: Box::new(|_| Ok(())),
        }
    }

    /// The index, its signature checked.
    pub fn index(&self) -> Result<Index, String> {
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
        self.finish(job, self.apply(want, job))
    }

    /// Updates `name` to its newest version this H7 and the other
    /// installed plugins allow.
    pub fn update(&self, name: &str, job: &Job) -> Result<Vec<String>, String> {
        let result = match seed::read_lock(&self.home) {
            Ok(lock) if !lock.plugins.contains_key(name) => Err(format!("{name} is not installed")),
            Ok(_) => self.apply(
                Want {
                    name: name.into(),
                    req: VersionReq::STAR,
                    upgrade: true,
                },
                job,
            ),
            Err(e) => Err(format!("cannot read the lockfile: {e}")),
        };
        self.finish(job, result)
    }

    /// The installed plugins with a newer version allowed: (name, from, to).
    pub fn updates(&self) -> Result<Vec<(String, Version, Version)>, String> {
        let index = self.index()?;
        let lock =
            seed::read_lock(&self.home).map_err(|e| format!("cannot read the lockfile: {e}"))?;
        let installed = installed(&lock);
        let mut found = Vec::new();
        for (name, have) in &installed {
            let want = [Want {
                name: name.clone(),
                req: VersionReq::STAR,
                upgrade: true,
            }];
            if let Ok(picks) = resolve::plan(&index, &installed, &want, &self.h7)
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
            if folder.exists() {
                let gone = self
                    .home
                    .join(".installing")
                    .join(format!("removed-{name}"));
                let _ = fs::remove_dir_all(&gone);
                fs::create_dir_all(self.home.join(".installing")).map_err(|e| e.to_string())?;
                seed::rename(&folder, &gone).map_err(|e| format!("cannot remove {name}: {e}"))?;
                let _ = fs::remove_dir_all(&gone);
                let _ = fs::remove_dir(self.home.join(".installing"));
            }
            lock.plugins.remove(name);
            if is_default(name, &entry) && !lock.removed.iter().any(|r| r == name) {
                lock.removed.push(name.into());
            }
            seed::write_lock(&self.home, &lock)
                .map_err(|e| format!("cannot write the lockfile: {e}"))?;
            Ok(vec![format!("removed {name}")])
        })();
        let result = result.and_then(|lines| {
            job.step(Step::Loading);
            (self.reload)(name)?;
            Ok(lines)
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

    fn apply(&self, want: Want, job: &Job) -> Result<Vec<String>, String> {
        job.step(Step::Fetching);
        let index = self.index()?;
        let lock = read_lock(&self.home)?;
        let have = installed(&lock);
        let picks: Vec<Pick> = resolve::plan(&index, &have, std::slice::from_ref(&want), &self.h7)?
            .into_iter()
            .filter(|p| have.get(&p.name).is_none_or(|h| h.version != p.version))
            .collect();
        if picks.is_empty() {
            let version = have
                .get(&want.name)
                .map(|h| h.version.to_string())
                .unwrap_or_default();
            let lines = if want.upgrade {
                vec![format!("{} {version} is the newest", want.name)]
            } else {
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
            check_manifest(pick, &files)?;
            unpacked.push(files);
        }
        job.step(Step::Installing);
        let mut lines = Vec::new();
        {
            let _one = h7_core::plugins_lock::exclusive(&self.home, LOCK_WAIT)
                .map_err(|e| e.to_string())?;
            let mut lock = read_lock(&self.home)?;
            for pick in &picks {
                self.check_replaceable(&lock, &pick.name)?;
            }
            for (pick, files) in picks.iter().zip(&unpacked) {
                let before = lock.plugins.get(&pick.name).map(|e| e.version.clone());
                lock.record(pick.name.clone(), self.entry(&lock, pick, files));
                lock.removed.retain(|r| r != &pick.name);
                lines.push(match before {
                    Some(old) => format!("updated {} {old} -> {}", pick.name, pick.version),
                    None => format!("installed {} {}", pick.name, pick.version),
                });
            }
            let named: Vec<(&str, &Files)> = (picks.iter().zip(&unpacked))
                .map(|(p, f)| (p.name.as_str(), f.as_slice()))
                .collect();
            place_all(&self.home, &named, || {
                seed::write_lock(&self.home, &lock)
                    .map_err(|e| format!("cannot write the lockfile: {e}"))
            })?;
        }
        job.step(Step::Loading);
        for pick in &picks {
            (self.reload)(&pick.name)?;
        }
        Ok(lines)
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

    fn entry(&self, lock: &Lock, pick: &Pick, files: &[(String, Vec<u8>)]) -> Entry {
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

/// The installed plugins, as the resolver sees them. Entries with a
/// version that does not parse are left out.
fn installed(lock: &Lock) -> BTreeMap<String, Installed> {
    let mut found = BTreeMap::new();
    for (name, entry) in &lock.plugins {
        let Ok(version) = Version::parse(&entry.version) else {
            continue;
        };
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
/// the index does.
fn check_manifest(pick: &Pick, files: &[(String, Vec<u8>)]) -> Result<(), String> {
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
    let deps: BTreeMap<String, VersionReq> = (manifest.dependencies.into_iter())
        .filter(|(_, d)| !d.optional)
        .map(|(n, d)| (n, d.req))
        .collect();
    if deps != pick.build.dependencies {
        return Err(format!("{what}: its dependencies differ from the index's"));
    }
    Ok(())
}

/// A build's files: (`/`-separated path, bytes).
type Files = [(String, Vec<u8>)];

/// The swaps done: each plugin folder, and where its old folder waits.
type Swapped = Vec<(PathBuf, Option<PathBuf>)>;

/// Writes every plugin's files into a fresh folder outside the plugin
/// folder, then swaps each in for `<home>/scripts/<name>`, then runs
/// `commit` (the lockfile write). The old folders are kept until all of
/// that succeeded: if any step fails, every folder swapped so far is put
/// back, so the plugin folder and `lock.json` never disagree, and the
/// server never loads half a plugin.
fn place_all(
    home: &Path,
    plugins: &[(&str, &Files)],
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let work = home
        .join(".installing")
        .join(std::process::id().to_string());
    let _ = fs::remove_dir_all(&work);
    let mut swapped: Swapped = Vec::new();
    let result = (|| {
        for (name, files) in plugins {
            stage(&work.join("new").join(name), files)
                .map_err(|e| format!("cannot install {name}: {e}"))?;
        }
        let dir = seed::plugins_dir(home);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(work.join("old")).map_err(|e| e.to_string())?;
        for (name, _) in plugins {
            let target = dir.join(name);
            let old = work.join("old").join(name);
            swap(
                &work.join("new").join(name),
                &target,
                &old,
                name,
                &mut swapped,
            )
            .map_err(|e| format!("cannot install {name}: {e}"))?;
        }
        commit()
    })();
    if result.is_err() {
        for (target, old) in swapped.iter().rev() {
            let _ = fs::remove_dir_all(target);
            if let Some(old) = old {
                let _ = seed::rename(old, target);
            }
        }
    }
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_dir(home.join(".installing"));
    result
}

fn stage(staged: &Path, files: &[(String, Vec<u8>)]) -> std::io::Result<()> {
    fs::create_dir_all(staged)?;
    for (rel, bytes) in files {
        let path = staged.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

/// Moves `target` (if there) to `old`, then `staged` to `target`,
/// recording the swap in `swapped` once `target` holds the new folder.
fn swap(
    staged: &Path,
    target: &Path,
    old: &Path,
    name: &str,
    swapped: &mut Swapped,
) -> std::io::Result<()> {
    let had = target.exists();
    if had {
        seed::rename(target, old)?;
    }
    let result = fail_point(name).and_then(|()| seed::rename(staged, target));
    match result {
        Ok(()) => {
            swapped.push((target.to_path_buf(), had.then(|| old.to_path_buf())));
            Ok(())
        }
        Err(e) => {
            if had {
                let _ = seed::rename(old, target);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The plugin whose swap the tests make fail.
    static FAIL_SWAP: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn fail_point(name: &str) -> std::io::Result<()> {
    match FAIL_SWAP.with(|f| f.borrow().as_deref() == Some(name)) {
        true => Err(std::io::Error::other("the test made it fail")),
        false => Ok(()),
    }
}

#[cfg(not(test))]
fn fail_point(_: &str) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests;
