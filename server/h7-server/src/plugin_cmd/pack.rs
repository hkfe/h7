//! `h7-server plugin pack` and `plugin publish --dry-run` (design spec
//! 13.3 and 14.1), ported from the 0.5 server's `plugin_cmd/pack.rs`.
//!
//! `pack [dir]` builds a plugin folder's registry build: a `.tar.gz` of
//! the fixed layout (spec 13.1) named by its SHA-256. The same files give
//! the same hash on every machine: the files go in by path, every header
//! has the same mode, owner and time, and text files are packed with LF
//! line endings, so a Windows checkout packs what CI packs. The writer is
//! the host's (`h7_plugins_host::packages::tarball`), byte for byte 0.5's,
//! so a plugin that did not change packs to the build already published.
//!
//! `publish --dry-run` writes the build and the unsigned `marketplace.json`
//! entry CI makes for it (`devtools/plugins/sign_plugin.py` signs after the publish
//! gates). Opening the publish pull request (0.5's `--repo`) is not in
//! H7 0.6.

use std::fs;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::{self, Manifest, Severity};
use h7_plugins_host::packages::{index, keys, tarball};
use sha2::{Digest, Sha256};

use super::PluginCmdError;

/// The largest asset, and all of them together (spec 13.1).
const ASSET_BYTES: u64 = 2 << 20;
const ASSETS_BYTES: u64 = 8 << 20;
/// The longest path a build's ustar header holds.
const PATH_BYTES: usize = 100;

/// Tool files a plugin folder may hold that are never packed (spec 13.1),
/// and the folders of a plugin kept in its own repo: `.git` (a folder, or
/// a file in a worktree), the author's `.github` CI, the editor types
/// in `.h7-types` (0.5) and `types` (`h7 plugin types`), and the
/// upstream `h7 plugin fork` records in `.h7-fork.toml`.
const TOOL_FILES: &[&str] = &[
    ".luaurc",
    ".vscode",
    ".gitignore",
    ".stylua.toml",
    "selene.toml",
    ".git",
    ".github",
    ".h7-types",
    super::FORK_FILE,
    "types",
];

/// Files the OS writes into any folder (Finder, Explorer): skipped at
/// every level, never packed and never refused.
const OS_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

/// A packed plugin.
#[derive(Debug)]
pub struct Packed {
    pub name: String,
    pub version: semver::Version,
    pub manifest: Manifest,
    /// The files packed, by path, as packed.
    pub files: Vec<(String, Vec<u8>)>,
    /// The `.tar.gz`.
    pub build: Vec<u8>,
    /// Its SHA-256, lowercase hex.
    pub sha256: String,
}

impl Packed {
    /// The build's file name: its hash.
    pub fn file_name(&self) -> String {
        format!("{}.tar.gz", self.sha256)
    }
}

/// `dir` as the OS names it, without Windows' `\\?\` prefix.
pub(super) fn resolved(dir: &Path) -> std::io::Result<PathBuf> {
    let full = fs::canonicalize(dir)?;
    let text = full.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => match text.strip_prefix(r"\\?\") {
            Some(rest) => PathBuf::from(rest),
            None => full,
        },
    })
}

/// `dir`, resolved.
pub(super) fn folder(dir: &Path) -> Result<PathBuf, PluginCmdError> {
    resolved(dir).map_err(|e| PluginCmdError::read(dir, e))
}

/// Where a build goes without `--out`: see [`default_out_from`].
pub(super) fn default_out(dir: &Path) -> PathBuf {
    let here = std::env::current_dir()
        .ok()
        .and_then(|h| resolved(&h).ok())
        .unwrap_or_default();
    default_out_from(&here, dir)
}

/// Where a build of `dir` goes without `--out`, run from `here`: here,
/// unless here is in the plugin folder (a build there would not be part
/// of its layout), then beside the folder. When that is inside a git work
/// tree, such as `plugins/` of a checkout of hkfe/h7, the build would
/// leave the checkout unclean, so it goes to `h7-pack` in the temp folder
/// instead.
fn default_out_from(here: &Path, dir: &Path) -> PathBuf {
    let out = if here.as_os_str().is_empty() || here.starts_with(dir) {
        dir.parent().map(Path::to_path_buf).unwrap_or_default()
    } else {
        here.to_path_buf()
    };
    if out.ancestors().any(|a| a.join(".git").exists()) {
        std::env::temp_dir().join("h7-pack")
    } else {
        out
    }
}

/// Packs plugin folder `dir`: its manifest must check without errors and
/// its files must be the fixed layout (spec 13.1).
pub fn pack_dir(dir: &Path) -> Result<Packed, PluginCmdError> {
    let (files, build) = pack_files(dir)?;
    let errors: Vec<String> = (manifest::check_dir(dir).into_iter())
        .filter(|p| p.level == Severity::Error)
        .map(|p| p.to_string())
        .collect();
    if !errors.is_empty() {
        return Err(PluginCmdError::Problems {
            dir: dir.to_path_buf(),
            problems: errors,
        });
    }
    let manifest = manifest::parse_dir(dir).map_err(|problems| PluginCmdError::Problems {
        dir: dir.to_path_buf(),
        problems: problems.iter().map(ToString::to_string).collect(),
    })?;
    let sha256 = keys::to_hex(&Sha256::digest(&build));
    Ok(Packed {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        manifest,
        files,
        build,
        sha256,
    })
}

/// Files by path, as packed.
type Files = Vec<(String, Vec<u8>)>;

/// The files of plugin folder `dir` in the fixed layout, as packed, and
/// their `.tar.gz`. Its plugin.toml is not checked: [`pack_dir`] does.
fn pack_files(dir: &Path) -> Result<(Files, Vec<u8>), PluginCmdError> {
    let mut files = Vec::new();
    for rel in layout(dir)? {
        let path = dir.join(&rel);
        let bytes = fs::read(&path).map_err(|e| PluginCmdError::read(&path, e))?;
        let bytes = as_packed(&rel, bytes);
        files.push((rel, bytes));
    }
    let listed: Vec<(&str, &[u8])> = (files.iter())
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    let build = |why: String| PluginCmdError::Build {
        dir: dir.to_path_buf(),
        why,
    };
    let packed = tarball::pack(&listed).map_err(build)?;
    // What the installer reads must be what was packed.
    if tarball::unpack(&packed).map_err(build)? != files {
        return Err(build("the build does not read back as packed".into()));
    }
    Ok((files, packed))
}

/// A text file with LF line endings; other files as they are.
fn as_packed(rel: &str, bytes: Vec<u8>) -> Vec<u8> {
    let text = [".luau", ".toml", ".md", ".txt"]
        .iter()
        .any(|ext| rel.ends_with(ext));
    if !text || !bytes.contains(&b'\r') {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut it = bytes.iter().peekable();
    while let Some(&b) = it.next() {
        if b == b'\r' && it.peek() == Some(&&b'\n') {
            continue;
        }
        out.push(b);
    }
    out
}

/// The paths of the files `dir` packs, sorted, `/`-separated: the fixed
/// layout of spec 13.1. Anything else in the folder is refused, but for
/// the tool files, which are skipped.
fn layout(dir: &Path) -> Result<Vec<String>, PluginCmdError> {
    let mut found = Vec::new();
    let mut problems: Vec<String> = Vec::new();
    let mut assets = 0u64;
    for (name, kind) in entries(dir)? {
        if TOOL_FILES.contains(&name.as_str()) {
            continue;
        }
        match (name.as_str(), kind) {
            ("plugin.toml" | "README.md" | "CHANGELOG.md", Kind::File(_)) => found.push(name),
            ("init.luau", _) => problems.push(
                "init.luau is in the folder's root: move it to src/ (H7 0.5's h7 plugin migrate \
                 does it)"
                    .into(),
            ),
            ("src", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("src"))? {
                    match kind {
                        Kind::File(_) if file.ends_with(".luau") => {
                            found.push(format!("src/{file}"));
                        }
                        _ => problems.push(format!(
                            "src/{file}: src/ holds only .luau files, with no folders"
                        )),
                    }
                }
            }
            ("tests", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("tests"))? {
                    match (file.as_str(), kind) {
                        (f, Kind::File(_)) if f.ends_with(".spec.luau") => {
                            found.push(format!("tests/{file}"));
                        }
                        ("snapshots", Kind::Dir) => {
                            for (snap, kind) in entries(&dir.join("tests").join("snapshots"))? {
                                match kind {
                                    Kind::File(_) if snap.ends_with(".txt") => {
                                        found.push(format!("tests/snapshots/{snap}"));
                                    }
                                    _ => problems.push(format!(
                                        "tests/snapshots/{snap}: snapshots are .txt files"
                                    )),
                                }
                            }
                        }
                        _ => problems.push(format!(
                            "tests/{file}: tests/ holds *.spec.luau files and snapshots/"
                        )),
                    }
                }
            }
            ("assets", Kind::Dir) => {
                for (file, kind) in entries(&dir.join("assets"))? {
                    // Screenshots, and the text captures written beside them.
                    let asset = [".png", ".gif", ".txt"].iter().any(|e| file.ends_with(e));
                    match kind {
                        Kind::File(size) if asset => {
                            if size > ASSET_BYTES {
                                problems.push(format!(
                                    "assets/{file} is over {} MiB",
                                    ASSET_BYTES >> 20
                                ));
                            }
                            assets += size;
                            found.push(format!("assets/{file}"));
                        }
                        _ => problems.push(format!(
                            "assets/{file}: assets/ holds .png and .gif screenshots and .txt captures"
                        )),
                    }
                }
            }
            // Presets and model lists (plugin API v3 V2.8): data only.
            ("backends" | "models", Kind::Dir) => {
                for (file, kind) in entries(&dir.join(&name))? {
                    match kind {
                        Kind::File(_) if file.ends_with(".toml") => {
                            found.push(format!("{name}/{file}"));
                        }
                        _ => problems.push(format!(
                            "{name}/{file}: {name}/ holds only .toml files, with no folders"
                        )),
                    }
                }
            }
            _ => problems.push(format!("{name} is not part of a plugin folder (spec 13.1)")),
        }
    }
    if assets > ASSETS_BYTES {
        problems.push(format!("assets/ is over {} MiB in all", ASSETS_BYTES >> 20));
    }
    let old_layout = dir.join("init.luau").exists();
    for needed in ["plugin.toml", "src/init.luau", "README.md", "CHANGELOG.md"] {
        if !found.iter().any(|f| f == needed) && !(old_layout && needed == "src/init.luau") {
            problems.push(format!("{needed} is missing"));
        }
    }
    if !found
        .iter()
        .any(|f| f.starts_with("tests/") && f.ends_with(".spec.luau"))
    {
        problems.push("tests/ needs at least one *.spec.luau".into());
    }
    if let Some(long) = found.iter().find(|f| f.len() > PATH_BYTES) {
        problems.push(format!("{long}: a path may be at most {PATH_BYTES} bytes"));
    }
    if !problems.is_empty() {
        problems.sort();
        return Err(PluginCmdError::Layout {
            dir: dir.to_path_buf(),
            problems,
        });
    }
    found.sort();
    Ok(found)
}

enum Kind {
    /// A regular file, and its size.
    File(u64),
    Dir,
    /// A link or anything else: never packed.
    Other,
}

/// The entries of `dir`, by name, but for the OS files. A name that is
/// not Unicode is refused.
fn entries(dir: &Path) -> Result<Vec<(String, Kind)>, PluginCmdError> {
    let read = fs::read_dir(dir).map_err(|e| PluginCmdError::read(dir, e))?;
    let mut out = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| PluginCmdError::read(dir, e))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err(PluginCmdError::Layout {
                dir: dir.to_path_buf(),
                problems: vec![format!(
                    "a file name is not Unicode: {:?}",
                    entry.file_name()
                )],
            });
        };
        if OS_FILES.contains(&name.as_str()) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|e| PluginCmdError::read(&entry.path(), e))?;
        let kind = if meta.is_file() {
            Kind::File(meta.len())
        } else if meta.is_dir() {
            Kind::Dir
        } else {
            Kind::Other
        };
        out.push((name, kind));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The `marketplace.json` CI makes for `packed` alone (spec 14.1, format 3),
/// unsigned: `key` and `signature` stay empty until CI signs the build.
pub fn index_entry(packed: &Packed) -> serde_json::Value {
    let m = &packed.manifest;
    let h7 = (m.h7.min.as_ref()).map_or_else(|| "*".to_string(), |min| format!(">={min}"));
    let dependencies: serde_json::Map<String, serde_json::Value> = (m.dependencies.iter())
        .filter(|(_, d)| !d.optional)
        .map(|(n, d)| (n.clone(), d.req.to_string().into()))
        .collect();
    serde_json::json!({
        "format": index::FORMAT,
        "plugins": {
            &packed.name: {
                "description": m.description,
                "categories": m.keywords,
                "versions": {
                    packed.version.to_string(): {
                        "tier": keys::Tier::Community.as_str(),
                        "sha256": packed.sha256,
                        "key": "",
                        "signature": "",
                        "h7": h7,
                        "dependencies": dependencies,
                    }
                }
            }
        }
    })
}

/// A dry run: `out/marketplace.json` and `out/builds/<sha256>.tar.gz`, as the
/// index and its builds lie on h7.adam.lol.
pub(super) fn dry_run(packed: &Packed, out: &Path) -> Result<(), PluginCmdError> {
    let mut index =
        serde_json::to_string_pretty(&index_entry(packed)).unwrap_or_else(|_| "{}".to_string());
    index.push('\n');
    write_file(&out.join("builds").join(packed.file_name()), &packed.build)?;
    write_file(&out.join(index::FILE), index.as_bytes())
}

pub(super) fn write_file(path: &Path, bytes: &[u8]) -> Result<(), PluginCmdError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| PluginCmdError::write(parent, e))?;
    }
    fs::write(path, bytes).map_err(|e| PluginCmdError::write(path, e))
}

#[cfg(test)]
mod tests;
