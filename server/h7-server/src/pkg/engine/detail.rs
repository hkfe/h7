//! What the `/plugins` manager reads from the registry and the plugin
//! folders (`Plugins:Registry` and `Plugins:Detail`, M6.3): H7 reads them
//! itself, so the manager needs neither Fs nor Net.
//!
//! - **Registry.** Every plugin of a fresh read of the signed index, at
//!   the newest version this H7 runs, with the version installed here and
//!   that version's one-line note.
//! - **Detail.** One plugin at one version: the newest the registry
//!   allows unless a version is asked for. The installed version is read
//!   from its folder; any other is read from its build in the registry,
//!   downloaded and checked as an install checks it (hash, signature,
//!   tier), but never unpacked to disk. A few builds stay in memory.
//!
//! Text from a plugin (README, captures, changelog) loses its control
//! characters but newlines and tabs, so it cannot drive the terminal.

use std::collections::VecDeque;

use serde::Serialize;

use super::*;
use crate::pkg::prompt::{Permission, PermissionChange, permission_diff, permissions};

/// The most bytes of a README, a capture or the notes Detail gives.
const MAX_TEXT: usize = 256 * 1024;
/// The most captures Detail gives.
const MAX_CAPTURES: usize = 32;
/// The most characters of a registry note.
const MAX_NOTE: usize = 200;
/// Builds read for Detail that stay in memory.
pub(super) const KEPT_BUILDS: usize = 8;

/// The files of one build Detail reads, by its SHA-256.
pub(super) type Kept = Mutex<VecDeque<(String, Vec<(String, Vec<u8>)>)>>;

/// `RegistryEntry` in `apis/plugins/Plugins.d.luau`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RegistryEntry {
    pub name: String,
    pub version: String,
    pub description: String,
    pub tier: String,
    pub categories: Vec<String>,
    pub services: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `Capture`: a text capture from `assets/*.txt`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Capture {
    pub name: String,
    pub text: String,
}

/// `PluginDetail`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PluginDetail {
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    pub captures: Vec<Capture>,
    pub permissions: Vec<Permission>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_diff: Option<Vec<PermissionChange>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_diff: Option<Vec<PermissionChange>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// No plugin, or no such version of it.
pub const UNKNOWN: &str = "h7/plugin_unknown";
/// The registry could not be read.
pub const UNAVAILABLE: &str = "h7/unavailable";

/// A plugin's files as Detail reads them: by path in its folder.
type Files = Vec<(String, Vec<u8>)>;

impl Engine {
    /// `Plugins:Registry()`: every plugin of a fresh read of the index
    /// that has a version this H7 runs, by name.
    pub fn registry(&self) -> Result<Vec<RegistryEntry>, String> {
        let index = (self.index()).map_err(|e| format!("{UNAVAILABLE}: {e}"))?;
        let lock = seed::read_lock(&self.home).unwrap_or_default();
        let mut out = Vec::new();
        for (name, plugin) in &index.plugins {
            let Ok((version, build)) = index.newest(name, &VersionReq::STAR, &[], &self.h7) else {
                continue;
            };
            out.push(RegistryEntry {
                name: name.clone(),
                version: version.to_string(),
                description: printable(&plugin.description),
                tier: build.tier.as_str().to_string(),
                categories: plugin.categories.iter().map(|c| printable(c)).collect(),
                services: (build.services.iter())
                    .map(|(k, v)| (printable(k), printable(v)))
                    .collect(),
                installed: self.installed_version(&lock, name).map(|v| v.to_string()),
                note: build.notes.as_deref().and_then(note),
            });
        }
        Ok(out)
    }

    /// `Plugins:Detail(name, version?)`.
    pub fn detail(&self, name: &str, version: Option<&Version>) -> Result<PluginDetail, String> {
        let lock = seed::read_lock(&self.home).unwrap_or_default();
        let installed = self.installed_version(&lock, name);
        let folder = seed::plugins_dir(&self.home).join(name);
        // The installed version asked for needs no registry.
        let index = match (version, &installed) {
            (Some(v), Some(have)) if v == have => None,
            _ => Some(self.index_now()),
        };
        let unknown = || format!("{UNKNOWN}: no plugin is named {name}");
        // The version described, and its build when it is not the
        // installed one.
        let (target, build) = match (version, &installed, &index) {
            (Some(v), Some(have), _) if v == have => (v.clone(), None),
            (Some(v), _, Some(Ok(index))) => {
                let build = (index.plugins.get(name))
                    .and_then(|p| p.versions.get(v))
                    .ok_or_else(|| format!("{UNKNOWN}: the registry has no {name} {v}"))?;
                (v.clone(), Some(build.clone()))
            }
            (Some(_), _, Some(Err(e))) => return Err(format!("{UNAVAILABLE}: {e}")),
            (None, have, Some(Ok(index))) => {
                let newest = index.newest(name, &VersionReq::STAR, &[], &self.h7).ok();
                match (newest, have) {
                    (Some((v, b)), Some(have)) if v > have => (v.clone(), Some(b.clone())),
                    (_, Some(have)) => (have.clone(), None),
                    (Some((v, b)), None) => (v.clone(), Some(b.clone())),
                    (None, None) if index.plugins.contains_key(name) => {
                        return Err(format!(
                            "{UNKNOWN}: no version of {name} runs on this H7 {}",
                            self.h7
                        ));
                    }
                    (None, None) => return Err(unknown()),
                }
            }
            // The registry cannot be read: the installed version, if any.
            (None, Some(have), Some(Err(_))) => (have.clone(), None),
            (None, None, Some(Err(e))) => {
                return Err(match folder.exists() {
                    true => unknown(),
                    false => format!("{UNAVAILABLE}: {e}"),
                });
            }
            (_, _, None) => return Err(unknown()),
        };
        let mine = installed.as_ref().map(|_| self.folder_permissions(&folder));
        let (files, perms) = match &build {
            None => (folder_files(&folder), mine.clone().unwrap_or_default()),
            Some(build) => (
                self.build_files(name, &target, build)?,
                build.grants.as_ref().map(permissions).unwrap_or_default(),
            ),
        };
        let previous = (lock.plugins.get(name))
            .filter(|_| installed.is_some())
            .and_then(|e| e.other.get(PREVIOUS))
            .and_then(|v| v.as_str())
            .and_then(|v| Version::parse(v).ok());
        let previous_diff = previous.as_ref().and_then(|prev| {
            let index = index.as_ref().and_then(|i| i.as_ref().ok());
            let old = (index?.plugins.get(name))
                .and_then(|p| p.versions.get(prev))
                .and_then(|b| b.grants.as_ref())
                .map(permissions)?;
            Some(permission_diff(&old, mine.as_deref().unwrap_or_default()))
        });
        let notes = match (&build, &installed) {
            (Some(_), Some(have)) => {
                text_of(&files, "CHANGELOG.md").and_then(|log| notes_between(&log, have, &target))
            }
            _ => None,
        };
        Ok(PluginDetail {
            name: name.to_string(),
            version: target.to_string(),
            installed: installed.as_ref().map(Version::to_string),
            readme: text_of(&files, "README.md"),
            captures: captures(&files),
            permission_diff: match (&build, &mine) {
                (Some(_), Some(mine)) => Some(permission_diff(mine, &perms)),
                _ => None,
            },
            permissions: perms,
            previous: previous.as_ref().map(Version::to_string),
            previous_diff,
            notes,
        })
    }

    /// The newest index read, else a fresh read.
    fn index_now(&self) -> Result<Index, String> {
        let last = self.last.lock().unwrap_or_else(|p| p.into_inner()).clone();
        match last {
            Some(Ok(index)) => Ok(index),
            _ => self.index(),
        }
    }

    /// The version of `name` installed here: the lockfile's, while its
    /// folder is there, else its folder's `plugin.toml` (a local or dev
    /// plugin).
    fn installed_version(&self, lock: &Lock, name: &str) -> Option<Version> {
        if let Some(found) = installed(&self.home, lock).remove(name) {
            return Some(found.version);
        }
        let text = fs::read_to_string(seed::plugins_dir(&self.home).join(name).join("plugin.toml"));
        let manifest: toml::Table = toml::from_str(&text.ok()?).ok()?;
        Version::parse(manifest.get("version")?.as_str()?).ok()
    }

    /// What the installed folder may do, as its install prompt said it.
    fn folder_permissions(&self, folder: &Path) -> Vec<Permission> {
        match crate::plugins_v2::parse_manifest(folder) {
            Ok(manifest) => permissions(&crate::plugins_v2::consent::prompt_grants(&manifest)),
            Err(_) => Vec::new(),
        }
    }

    /// The files of `name` `version`'s build that Detail reads,
    /// downloaded and checked as an install checks them.
    fn build_files(&self, name: &str, version: &Version, build: &Build) -> Result<Files, String> {
        let sha = build.sha256.to_ascii_lowercase();
        {
            let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((_, files)) = kept.iter().find(|(s, _)| *s == sha) {
                return Ok(files.clone());
            }
        }
        let bytes = (self.source.get(&format!("builds/{sha}.tar.gz")))
            .map_err(|e| format!("{UNAVAILABLE}: {name} {version}: {e}"))?;
        verify(&self.keys, name, version, build, &bytes)?;
        let files: Files = (tarball::unpack(&bytes))
            .map_err(|e| format!("{name} {version}: {e}"))?
            .into_iter()
            .filter(|(path, _)| read_by_detail(path))
            .collect();
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        if kept.len() >= KEPT_BUILDS {
            kept.pop_front();
        }
        kept.push_back((sha, files.clone()));
        Ok(files)
    }
}

/// The files of a build or folder Detail reads.
fn read_by_detail(path: &str) -> bool {
    path == "README.md" || path == "CHANGELOG.md" || capture_name(path).is_some()
}

/// `dirty.txt` for `assets/dirty.txt`; None for any other path.
fn capture_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix("assets/")?;
    (name.ends_with(".txt") && !name.contains('/') && name.len() > 4).then_some(name)
}

/// The files of an installed folder Detail reads.
fn folder_files(folder: &Path) -> Files {
    let mut out = Vec::new();
    for rel in ["README.md", "CHANGELOG.md"] {
        if let Ok(bytes) = fs::read(folder.join(rel)) {
            out.push((rel.to_string(), bytes));
        }
    }
    let mut assets: Vec<PathBuf> = fs::read_dir(folder.join("assets"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    assets.sort();
    for path in assets {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let rel = format!("assets/{name}");
        if capture_name(&rel).is_some()
            && let Ok(bytes) = fs::read(&path)
        {
            out.push((rel, bytes));
        }
    }
    out
}

/// The file at `rel` as text, if there.
fn text_of(files: &Files, rel: &str) -> Option<String> {
    let (_, bytes) = files.iter().find(|(p, _)| p == rel)?;
    Some(clean(bytes))
}

/// The captures, by name.
fn captures(files: &Files) -> Vec<Capture> {
    let mut out: Vec<Capture> = (files.iter())
        .filter_map(|(path, bytes)| {
            Some(Capture {
                name: capture_name(path)?.to_string(),
                text: clean(bytes),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.truncate(MAX_CAPTURES);
    out
}

/// A plugin's text, at most [`MAX_TEXT`] bytes, with no control
/// characters but newlines and tabs.
fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len().min(MAX_TEXT));
    for c in text.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            continue;
        }
        if out.len() + c.len_utf8() > MAX_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

/// The first line of release notes, for the Updates tab.
fn note(notes: &str) -> Option<String> {
    let line = (notes.lines())
        .map(|l| l.trim().trim_start_matches(['-', '*', '#']).trim())
        .find(|l| !l.is_empty())?;
    let line = printable(line);
    Some(match line.char_indices().nth(MAX_NOTE) {
        Some((at, _)) => format!("{}...", &line[..at]),
        None => line,
    })
}

/// The entries of a CHANGELOG.md newer than `have`, up to `to`, newest
/// first. An entry is a `## [1.2.0]` (or `## 1.2.0`) heading and what
/// follows it.
fn notes_between(log: &str, have: &Version, to: &Version) -> Option<String> {
    let mut entries: Vec<(Version, String)> = Vec::new();
    let mut current: Option<(Version, String)> = None;
    for line in log.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            entries.extend(current.take());
            let token = heading.trim().trim_start_matches('[');
            let token = token.split([']', ' ', '\t']).next().unwrap_or_default();
            let token = token.trim_start_matches('v');
            current = Version::parse(token).ok().map(|v| (v, format!("{line}\n")));
            continue;
        }
        if let Some((_, text)) = current.as_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    entries.extend(current);
    entries.retain(|(v, _)| v > have && v <= to);
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    let text: Vec<&str> = entries.iter().map(|(_, t)| t.trim_end()).collect();
    (!text.is_empty()).then(|| text.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_the_entries_newer_than_the_installed_version() {
        let log = "# Changelog\n\n## [Unreleased]\n- next\n\n## [1.2.0] - 2026-12-01\n- two\n\n\
                   ## 1.1.0\n- one\n\n## [1.0.0]\n- first\n";
        let v = |s: &str| Version::parse(s).unwrap_or(Version::new(0, 0, 0));
        assert_eq!(
            notes_between(log, &v("1.0.0"), &v("1.2.0")).as_deref(),
            Some("## [1.2.0] - 2026-12-01\n- two\n\n## 1.1.0\n- one")
        );
        assert_eq!(notes_between(log, &v("1.2.0"), &v("1.2.0")), None);
        assert_eq!(
            notes_between(log, &v("1.0.0"), &v("1.1.0")).as_deref(),
            Some("## 1.1.0\n- one")
        );
    }

    #[test]
    fn a_note_is_the_first_line_and_text_loses_control_characters() {
        assert_eq!(
            note("\n- Faster status\n- more").as_deref(),
            Some("Faster status")
        );
        assert_eq!(note("  \n"), None);
        assert_eq!(clean(b"a\x1b[31mb\r\n\tc"), "a[31mb\n\tc");
        assert_eq!(capture_name("assets/dirty.txt"), Some("dirty.txt"));
        assert_eq!(capture_name("assets/x/dirty.txt"), None);
        assert_eq!(capture_name("assets/.txt"), None);
        assert_eq!(capture_name("src/a.txt"), None);
    }
}
