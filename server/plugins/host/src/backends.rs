//! Backends as data (plugin API v3 V2.8). A plugin may ship ACP presets,
//! `backends/<id>.toml`, and model lists, `models/<backend>.toml`. Both
//! are read with the backend contract's compiled-in parsers: a plugin
//! runs no code to add a backend, and `check` refuses any Luau file under
//! `backends/`.
//!
//! A preset runs a program, so it needs the scope `backends:preset`
//! (sensitive, asked at install). The lock records each preset agreed to
//! with a hash of its program and arguments (`presets` in the entry). A
//! preset whose hash changed is asked again by the install or update
//! that changes it, and does not run until the person says yes. A model
//! list only adds rows, so it needs no consent: the plugin declares the
//! `backends` service and holds its basic scope, `backends:read`.
//!
//! The server reads [`offered`] when it starts: the catalog lists each
//! preset with `source = "plugin:<name>"`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use h7_backend_contract::{BackendManifest, ManifestError, ModelList};
use sha2::{Digest, Sha256};

use crate::packages::keys::to_hex;
use crate::packages::lockfile;

/// The scope a plugin needs to ship a preset.
pub const PRESET_SCOPE: &str = "backends:preset";
/// The scope a plugin needs to ship a model list: the basic one of the
/// `backends` service.
pub const MODELS_SCOPE: &str = "backends:read";
/// The folder of a plugin's presets.
pub const PRESETS_DIR: &str = "backends";
/// The folder of a plugin's model lists.
pub const MODELS_DIR: &str = "models";

/// One preset a plugin ships: an ACP agent's `backend.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub manifest: BackendManifest,
    /// The hash of its program and arguments ([`run_hash`]).
    pub hash: String,
}

impl Preset {
    /// A preset from its file, with the contract's preset parser.
    pub fn parse(text: &str) -> Result<Preset, ManifestError> {
        let manifest = BackendManifest::parse_preset(text)?;
        let hash = run_hash(program_of(&manifest), args_of(&manifest));
        Ok(Preset { manifest, hash })
    }

    /// Its backend id.
    pub fn id(&self) -> &str {
        &self.manifest.backend.id
    }

    /// The program it runs.
    pub fn program(&self) -> &str {
        program_of(&self.manifest)
    }

    /// The arguments that start the program's ACP mode.
    pub fn args(&self) -> &[String] {
        args_of(&self.manifest)
    }
}

fn program_of(m: &BackendManifest) -> &str {
    match &m.install {
        Some(i) => i.program.as_str(),
        None => "",
    }
}

fn args_of(m: &BackendManifest) -> &[String] {
    match &m.install {
        Some(i) => i.args.as_slice(),
        None => &[],
    }
}

/// The hash the lock keeps for a preset: SHA-256 of the program, then
/// each argument, each ended by a NUL byte, in lowercase hex.
pub fn run_hash(program: &str, args: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(program.as_bytes());
    h.update([0]);
    for a in args {
        h.update(a.as_bytes());
        h.update([0]);
    }
    to_hex(&h.finalize())
}

/// One model list: the backend it adds to, and its models.
#[derive(Debug, Clone, PartialEq)]
pub struct Models {
    pub backend: String,
    pub list: ModelList,
}

/// What a plugin ships of backends, each sorted by file name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shipped {
    pub presets: Vec<Preset>,
    pub models: Vec<Models>,
}

impl Shipped {
    pub fn is_empty(&self) -> bool {
        self.presets.is_empty() && self.models.is_empty()
    }

    /// From a plugin's files, as (path in its folder with `/`, bytes). A
    /// file outside `backends/*.toml` and `models/*.toml` is not read
    /// here; the layout check judges it. Every bad file is a problem.
    pub fn from_files<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> Result<Shipped, Vec<String>> {
        let mut files: Vec<(&str, &[u8])> = files.into_iter().collect();
        files.sort_by(|a, b| a.0.cmp(b.0));
        let mut out = Shipped::default();
        let mut problems = Vec::new();
        for (rel, bytes) in files {
            let Some((dir, name)) = rel.split_once('/') else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".toml").filter(|s| !s.contains('/')) else {
                continue;
            };
            if dir != PRESETS_DIR && dir != MODELS_DIR {
                continue;
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                problems.push(format!("{rel} is not UTF-8 text"));
                continue;
            };
            if dir == PRESETS_DIR {
                match Preset::parse(text) {
                    Ok(p) if p.id() == stem => out.presets.push(p),
                    Ok(p) => problems.push(format!(
                        "{rel} declares the backend {:?}; the file is named after its id ({}.toml)",
                        p.id(),
                        p.id()
                    )),
                    Err(e) => problems.push(format!("{rel}: {}", with_cause(&e))),
                }
            } else if !slug(stem) {
                problems.push(format!(
                    "{rel}: a model list is named after its backend's id, lowercase letters, digits and dashes"
                ));
            } else {
                match ModelList::parse(text) {
                    Ok(list) => out.models.push(Models {
                        backend: stem.to_owned(),
                        list,
                    }),
                    Err(e) => problems.push(format!("{rel}: {}", with_cause(&e))),
                }
            }
        }
        if problems.is_empty() {
            Ok(out)
        } else {
            Err(problems)
        }
    }

    /// From the plugin folder `dir`: its `backends/` and `models/`, when
    /// it has them.
    pub fn read(dir: &Path) -> Result<Shipped, Vec<String>> {
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let mut problems = Vec::new();
        for sub in [PRESETS_DIR, MODELS_DIR] {
            let Ok(list) = std::fs::read_dir(dir.join(sub)) else {
                continue;
            };
            for e in list.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let plain = std::fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_file());
                if !plain || !name.ends_with(".toml") {
                    continue;
                }
                match std::fs::read(e.path()) {
                    Ok(bytes) => files.push((format!("{sub}/{name}"), bytes)),
                    Err(err) => problems.push(format!("cannot read {sub}/{name}: {err}")),
                }
            }
        }
        let shipped = Shipped::from_files(files.iter().map(|(r, b)| (r.as_str(), b.as_slice())));
        match (shipped, problems.is_empty()) {
            (Ok(s), true) => Ok(s),
            (Ok(_), false) => Err(problems),
            (Err(more), _) => {
                problems.extend(more);
                Err(problems)
            }
        }
    }

    /// Each preset's id with its hash, as the lock records them.
    pub fn hashes(&self) -> BTreeMap<String, String> {
        (self.presets.iter())
            .map(|p| (p.id().to_owned(), p.hash.clone()))
            .collect()
    }

    /// The presets the person is asked about: each not agreed to with
    /// the program and arguments it has now.
    pub fn to_ask(&self, agreed: &BTreeMap<String, String>) -> Vec<&Preset> {
        (self.presets.iter())
            .filter(|p| agreed.get(p.id()) != Some(&p.hash))
            .collect()
    }
}

/// An error and its cause, on one line.
fn with_cause(e: &ManifestError) -> String {
    match std::error::Error::source(e) {
        Some(cause) => format!("{e}: {}", cause.to_string().trim()),
        None => e.to_string(),
    }
}

fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// Whether a preset may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The person agreed to it as it is.
    Agreed,
    /// The person agreed to another program or other arguments: asked
    /// again.
    Changed,
    /// Never agreed to.
    New,
    /// The plugin does not hold `backends:preset`.
    NoScope,
}

/// Where `preset` stands, for a plugin with the grant `tools` and the
/// lock's `agreed` presets.
pub fn standing(
    preset: &Preset,
    tools: &BTreeSet<String>,
    agreed: &BTreeMap<String, String>,
) -> Standing {
    if !tools.contains(PRESET_SCOPE) {
        return Standing::NoScope;
    }
    match agreed.get(preset.id()) {
        Some(hash) if *hash == preset.hash => Standing::Agreed,
        Some(_) => Standing::Changed,
        None => Standing::New,
    }
}

/// What the installed plugins add to the backend list.
#[derive(Debug, Clone, Default)]
pub struct Offered {
    /// Each preset that may run, with the plugin that ships it.
    pub presets: Vec<(String, Preset)>,
    /// Each model list, with the plugin that ships it.
    pub models: Vec<(String, Models)>,
    /// Each preset that may not run yet: plugin, id and why.
    pub waiting: Vec<(String, String, Standing)>,
}

impl Offered {
    /// Adds what `plugin` ships, by the grant `tools` and the lock's
    /// `agreed` presets.
    pub fn take(
        &mut self,
        plugin: &str,
        shipped: Shipped,
        tools: &BTreeSet<String>,
        agreed: &BTreeMap<String, String>,
    ) {
        for preset in shipped.presets {
            match standing(&preset, tools, agreed) {
                Standing::Agreed => self.presets.push((plugin.to_owned(), preset)),
                other => self
                    .waiting
                    .push((plugin.to_owned(), preset.id().to_owned(), other)),
            }
        }
        if !shipped.models.is_empty() && !tools.contains(MODELS_SCOPE) {
            tracing::warn!(
                plugin = %plugin,
                "a plugin ships model lists without the backends service; they are left out"
            );
            return;
        }
        for models in shipped.models {
            self.models.push((plugin.to_owned(), models));
        }
    }

    /// The presets whose id no backend in `taken` has, nor an earlier
    /// preset: a build's own backend, then the first plugin, wins.
    pub fn presets_without<'a>(&'a self, taken: &[&str]) -> Vec<(&'a str, &'a Preset)> {
        let mut seen: BTreeSet<&str> = taken.iter().copied().collect();
        let mut out = Vec::new();
        for (plugin, preset) in &self.presets {
            if seen.insert(preset.id()) {
                out.push((plugin.as_str(), preset));
            } else {
                tracing::warn!(
                    plugin = %plugin,
                    backend = %preset.id(),
                    "a preset's id is taken by another backend; it is left out"
                );
            }
        }
        out
    }

    /// The model lists for `backend`, with the plugin of each, in plugin
    /// order.
    pub fn lists_for<'a>(
        &'a self,
        backend: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a ModelList)> {
        (self.models.iter())
            .filter(move |(_, m)| m.backend == backend)
            .map(|(plugin, m)| (plugin.as_str(), &m.list))
    }

    /// Adds every model list for `manifest`'s backend to it, in plugin
    /// order, and returns each plugin with the model ids it added. A list
    /// that does not fit the backend is left out.
    pub fn add_models<'a>(&'a self, manifest: &mut BackendManifest) -> Vec<(&'a str, Vec<String>)> {
        let id = manifest.backend.id.clone();
        let mut added = Vec::new();
        for (plugin, m) in self.models.iter().filter(|(_, m)| m.backend == id) {
            let (plugin, list) = (plugin.as_str(), &m.list);
            match manifest.add_models(list) {
                Ok(skipped) => {
                    let ids = (list.models.iter())
                        .map(|m| m.id.clone())
                        .filter(|m| !skipped.contains(m))
                        .collect();
                    added.push((plugin, ids));
                }
                Err(e) => not_added(plugin, &id, &e),
            }
        }
        added
    }
}

/// Logs a model list its backend does not take.
pub fn not_added(plugin: &str, backend: &str, e: &ManifestError) {
    tracing::warn!(
        plugin = %plugin,
        backend = %backend,
        error = %with_cause(e),
        "a model list does not fit its backend; it is left out"
    );
}

/// What the plugins installed under `home` add to the backend list: the
/// lock names them, and what the person agreed to. A plugin folder the
/// lock does not name adds nothing.
pub fn offered(home: &Path) -> Offered {
    let mut out = Offered::default();
    let lock = match lockfile::read(home) {
        Ok(lock) => lock,
        Err(e) => {
            tracing::warn!(error = %e, "lock.json could not be read: no plugin adds a backend");
            return out;
        }
    };
    let dir = lockfile::plugins_dir(home);
    for (name, entry) in &lock.plugins {
        let folder = dir.join(name);
        let shipped = match Shipped::read(&folder) {
            Ok(s) if s.is_empty() => continue,
            Ok(s) => s,
            Err(problems) => {
                tracing::warn!(
                    plugin = %name,
                    problems = %problems.join("; "),
                    "a plugin's presets or model lists are not valid; it adds no backend"
                );
                continue;
            }
        };
        let tier = entry.other.get("tier").and_then(|t| t.as_str());
        let tools = tools_of(&folder, tier);
        out.take(name, shipped, &tools, &entry.presets());
    }
    out
}

/// The grant's tools of the plugin in `folder`; none when its manifest
/// cannot be read or it cannot start.
fn tools_of(folder: &Path, tier: Option<&str>) -> BTreeSet<String> {
    let Ok(text) = std::fs::read_to_string(folder.join("plugin.toml")) else {
        return BTreeSet::new();
    };
    let Ok(m) = crate::manifest::parse(&text, "plugin.toml") else {
        return BTreeSet::new();
    };
    crate::catalog::uses_for(&m, h7_services_api::registry::GRANTS, tier)
        .map(|u| u.tools)
        .unwrap_or_default()
}
