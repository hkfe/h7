//! The index of one registry: `registry.toml` and `plugins/<name>.toml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use h7_protocol::plugin::{PermissionSet, is_plugin_name};
use serde::{Deserialize, Serialize};

use crate::tree::validate_path;
use crate::version::Version;

pub const REGISTRY_FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The plugin's git repository.
    pub source: String,
    /// Its folder inside `source`; `""` = the root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub versions: Vec<IndexVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexVersion {
    pub version: String,
    pub commit: String,
    pub sha256: String,
    pub min_h7: String,
    #[serde(default)]
    pub permissions: PermissionSet,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    /// Valid entries, in file name order.
    pub entries: Vec<IndexEntry>,
    /// One line per skipped file.
    pub problems: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("{} has no registry.toml: not an h7 registry (or the wrong --path)", .0.display())]
    NotARegistry(PathBuf),
    #[error("registry format {0} needs a newer h7 (this one reads format {REGISTRY_FORMAT})")]
    TooNew(u32),
    #[error("{}: {message}", .path.display())]
    Invalid { path: PathBuf, message: String },
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Deserialize)]
struct RegistryToml {
    format: u32,
}

pub fn is_hex(text: &str, lengths: &[usize]) -> bool {
    lengths.contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A git URL H7 will hand to git: not empty, not an option, no control characters.
pub fn validate_url(url: &str) -> Result<(), String> {
    if crate::profile::url_ok(url) {
        Ok(())
    } else {
        Err(format!("{url:?} is not a git URL H7 accepts"))
    }
}

pub fn validate_entry(entry: &IndexEntry, file_stem: &str) -> Result<(), String> {
    if !is_plugin_name(&entry.name) {
        return Err(format!("{:?} is not a valid plugin name", entry.name));
    }
    if entry.name != file_stem {
        return Err(format!(
            "name {:?} does not match the file name",
            entry.name
        ));
    }
    validate_url(&entry.source)?;
    if !entry.path.is_empty() {
        validate_path(&entry.path).map_err(|e| format!("path: {e}"))?;
    }
    if entry.versions.is_empty() {
        return Err("no versions".to_owned());
    }
    let mut seen = BTreeSet::new();
    for v in &entry.versions {
        let version: Version = v.version.parse()?;
        if !seen.insert(version) {
            return Err(format!("version {version} appears twice"));
        }
        v.min_h7
            .parse::<Version>()
            .map_err(|e| format!("min_h7: {e}"))?;
        if !is_hex(&v.commit, &[40, 64]) {
            return Err(format!(
                "{version}: commit must be a full 40 or 64 character lowercase hex id"
            ));
        }
        if !is_hex(&v.sha256, &[64]) {
            return Err(format!(
                "{version}: sha256 must be 64 lowercase hex characters"
            ));
        }
    }
    Ok(())
}

fn read_entry(path: &Path) -> Result<IndexEntry, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let entry: IndexEntry = toml::from_str(&text).map_err(|e| e.to_string())?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    validate_entry(&entry, stem)?;
    Ok(entry)
}

/// Reads an index folder. A bad plugin file is skipped and named in `problems`.
pub fn read_index(root: &Path) -> Result<Index, IndexError> {
    let registry = root.join("registry.toml");
    let text = match std::fs::read_to_string(&registry) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(IndexError::NotARegistry(root.to_owned()));
        }
        Err(source) => {
            return Err(IndexError::Io {
                path: registry,
                source,
            });
        }
    };
    let parsed: RegistryToml = toml::from_str(&text).map_err(|e| IndexError::Invalid {
        path: registry.clone(),
        message: e.to_string(),
    })?;
    if parsed.format > REGISTRY_FORMAT {
        return Err(IndexError::TooNew(parsed.format));
    }
    if parsed.format == 0 {
        return Err(IndexError::Invalid {
            path: registry,
            message: "format must be 1".into(),
        });
    }
    let dir = root.join("plugins");
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "toml"))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(IndexError::Io { path: dir, source }),
    };
    files.sort();
    let mut index = Index::default();
    for path in files {
        match read_entry(&path) {
            Ok(entry) => index.entries.push(entry),
            Err(message) => index
                .problems
                .push(format!("{}: {message}", path.display())),
        }
    }
    Ok(index)
}

/// The highest version whose `min_h7` this h7 meets.
pub fn best_version(entry: &IndexEntry, h7: Version) -> Option<&IndexVersion> {
    entry
        .versions
        .iter()
        .filter(|v| v.min_h7.parse::<Version>().is_ok_and(|min| min <= h7))
        .max_by_key(|v| v.version.parse::<Version>().ok())
}

pub struct Hit<'a> {
    pub registry: &'a str,
    pub entry: &'a IndexEntry,
    /// `None`: no version runs on this h7.
    pub latest: Option<&'a IndexVersion>,
}

/// Entries whose name or description contains `query`, ignoring case; by name, then registry.
pub fn search<'a>(indexes: &'a [(String, Index)], query: &str, h7: Version) -> Vec<Hit<'a>> {
    let query = query.to_lowercase();
    let mut hits: Vec<Hit<'a>> = indexes
        .iter()
        .flat_map(|(registry, index)| index.entries.iter().map(move |entry| (registry, entry)))
        .filter(|(_, entry)| {
            entry.name.to_lowercase().contains(&query)
                || entry.description.to_lowercase().contains(&query)
        })
        .map(|(registry, entry)| Hit {
            registry: registry.as_str(),
            entry,
            latest: best_version(entry, h7),
        })
        .collect();
    hits.sort_by(|a, b| (&a.entry.name, a.registry).cmp(&(&b.entry.name, b.registry)));
    hits
}

/// `[registry/]name[@version]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub registry: Option<String>,
    pub name: String,
    pub version: Option<Version>,
}

impl FromStr for Wanted {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (rest, version) = match text.split_once('@') {
            Some((rest, version)) => (rest, Some(version.parse::<Version>()?)),
            None => (text, None),
        };
        let (registry, name) = match rest.split_once('/') {
            Some((registry, name)) => (Some(registry.to_owned()), name),
            None => (None, rest),
        };
        if registry.as_deref().is_some_and(|r| !is_plugin_name(r)) || !is_plugin_name(name) {
            return Err(format!(
                "{text:?} is not [registry/]name[@MAJOR.MINOR.PATCH]"
            ));
        }
        Ok(Wanted {
            registry,
            name: name.to_owned(),
            version,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub registry: String,
    pub entry: IndexEntry,
    pub version: IndexVersion,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ResolveError {
    #[error(
        "no plugin named {0} in the cached registries (`h7 registry update` fetches them again)"
    )]
    NotFound(String),
    #[error("{name} is in several registries ({}); name one: <registry>/{name}", .registries.join(", "))]
    Ambiguous {
        name: String,
        registries: Vec<String>,
    },
    #[error("{name} has no version {version}")]
    NoSuchVersion { name: String, version: Version },
    #[error("{name} {version} needs h7 {min} or newer (this is {current})")]
    NeedsNewerH7 {
        name: String,
        version: Version,
        min: String,
        current: Version,
    },
    #[error("no version of {name} runs on h7 {current}")]
    NoCompatible { name: String, current: Version },
}

pub fn resolve(
    indexes: &[(String, Index)],
    wanted: &Wanted,
    h7: Version,
) -> Result<Resolved, ResolveError> {
    let found: Vec<(&String, &IndexEntry)> = indexes
        .iter()
        .filter(|(registry, _)| wanted.registry.as_ref().is_none_or(|w| w == registry))
        .filter_map(|(registry, index)| {
            index
                .entries
                .iter()
                .find(|e| e.name == wanted.name)
                .map(|e| (registry, e))
        })
        .collect();
    let (registry, entry) = match found.as_slice() {
        [] => return Err(ResolveError::NotFound(wanted.name.clone())),
        [one] => *one,
        many => {
            return Err(ResolveError::Ambiguous {
                name: wanted.name.clone(),
                registries: many.iter().map(|(r, _)| (*r).clone()).collect(),
            });
        }
    };
    let version = match wanted.version {
        Some(want) => {
            let v = entry
                .versions
                .iter()
                .find(|v| v.version.parse::<Version>().ok() == Some(want))
                .ok_or_else(|| ResolveError::NoSuchVersion {
                    name: entry.name.clone(),
                    version: want,
                })?;
            if !v.min_h7.parse::<Version>().is_ok_and(|min| min <= h7) {
                return Err(ResolveError::NeedsNewerH7 {
                    name: entry.name.clone(),
                    version: want,
                    min: v.min_h7.clone(),
                    current: h7,
                });
            }
            v
        }
        None => best_version(entry, h7).ok_or_else(|| ResolveError::NoCompatible {
            name: entry.name.clone(),
            current: h7,
        })?,
    };
    Ok(Resolved {
        registry: registry.clone(),
        entry: entry.clone(),
        version: version.clone(),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::plugin::PermissionSet;

    use super::*;

    const C1: &str = "1111111111111111111111111111111111111111";
    const S1: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn version(v: &str, min: &str) -> IndexVersion {
        IndexVersion {
            version: v.into(),
            commit: C1.into(),
            sha256: S1.into(),
            min_h7: min.into(),
            permissions: PermissionSet::default(),
        }
    }

    fn entry(name: &str, versions: Vec<IndexVersion>) -> IndexEntry {
        IndexEntry {
            name: name.into(),
            description: format!("{name} does things"),
            source: "https://example.invalid/p.git".into(),
            path: String::new(),
            versions,
        }
    }

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn entry_rules() {
        let good = entry("hello", vec![version("1.0.0", "0.1.0")]);
        assert_eq!(validate_entry(&good, "hello"), Ok(()));
        assert!(
            validate_entry(&good, "other").is_err(),
            "name must match the file"
        );
        let mut e = good.clone();
        e.name = "Bad Name".into();
        assert!(validate_entry(&e, "Bad Name").is_err());
        let mut e = good.clone();
        e.source = "--upload-pack=x".into();
        assert!(validate_entry(&e, "hello").is_err());
        let mut e = good.clone();
        e.path = "../x".into();
        assert!(validate_entry(&e, "hello").is_err());
        let mut e = good.clone();
        e.versions[0].commit = "abc".into();
        assert!(validate_entry(&e, "hello").is_err(), "short commit");
        let mut e = good.clone();
        e.versions[0].sha256 = "ab".repeat(32).to_uppercase();
        assert!(validate_entry(&e, "hello").is_err(), "uppercase hex");
        let mut e = good.clone();
        e.versions.push(version("1.0.0", "0.1.0"));
        assert!(validate_entry(&e, "hello").is_err(), "duplicate version");
        let e = entry("hello", vec![]);
        assert!(validate_entry(&e, "hello").is_err(), "no versions");
    }

    #[test]
    fn read_index_skips_a_bad_file_and_names_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("registry.toml"), "format = 1\n").unwrap();
        std::fs::create_dir(dir.path().join("plugins")).unwrap();
        let good = toml::to_string(&entry("hello", vec![version("1.0.0", "0.1.0")])).unwrap();
        std::fs::write(dir.path().join("plugins").join("hello.toml"), good).unwrap();
        std::fs::write(dir.path().join("plugins").join("broken.toml"), "name = 3\n").unwrap();
        std::fs::write(dir.path().join("plugins").join("README.md"), "ignored").unwrap();
        let index = read_index(dir.path()).unwrap();
        assert_eq!(index.entries.len(), 1);
        assert_eq!(index.entries[0].name, "hello");
        assert_eq!(index.problems.len(), 1);
        assert!(
            index.problems[0].contains("broken.toml"),
            "{:?}",
            index.problems
        );
    }

    #[test]
    fn read_index_needs_a_known_format() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            read_index(dir.path()),
            Err(IndexError::NotARegistry(_))
        ));
        std::fs::write(dir.path().join("registry.toml"), "format = 2\n").unwrap();
        assert!(matches!(read_index(dir.path()), Err(IndexError::TooNew(2))));
        std::fs::write(dir.path().join("registry.toml"), "format = 1\n").unwrap();
        assert!(
            read_index(dir.path()).unwrap().entries.is_empty(),
            "no plugins/ is fine"
        );
    }

    #[test]
    fn resolve_picks_the_newest_version_this_h7_can_run() {
        let e = entry(
            "hello",
            vec![
                version("1.0.0", "0.1.0"),
                version("1.2.0", "0.1.0"),
                version("2.0.0", "9.0.0"),
            ],
        );
        let indexes = vec![(
            "default".to_owned(),
            Index {
                entries: vec![e],
                problems: vec![],
            },
        )];
        let wanted: Wanted = "hello".parse().unwrap();
        let r = resolve(&indexes, &wanted, v("0.1.0")).unwrap();
        assert_eq!(
            (r.registry.as_str(), r.version.version.as_str()),
            ("default", "1.2.0")
        );
        let pinned: Wanted = "default/hello@1.0.0".parse().unwrap();
        assert_eq!(
            resolve(&indexes, &pinned, v("0.1.0"))
                .unwrap()
                .version
                .version,
            "1.0.0"
        );
        let too_new: Wanted = "hello@2.0.0".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &too_new, v("0.1.0")),
            Err(ResolveError::NeedsNewerH7 { .. })
        ));
        let none: Wanted = "hello@3.0.0".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &none, v("0.1.0")),
            Err(ResolveError::NoSuchVersion { .. })
        ));
        let missing: Wanted = "nope".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &missing, v("0.1.0")),
            Err(ResolveError::NotFound(_))
        ));
    }

    #[test]
    fn a_name_in_two_registries_must_be_qualified() {
        let make = || Index {
            entries: vec![entry("hello", vec![version("1.0.0", "0.1.0")])],
            problems: vec![],
        };
        let indexes = vec![("a".to_owned(), make()), ("b".to_owned(), make())];
        let wanted: Wanted = "hello".parse().unwrap();
        assert!(matches!(
            resolve(&indexes, &wanted, v("0.1.0")),
            Err(ResolveError::Ambiguous { .. })
        ));
        let qualified: Wanted = "b/hello".parse().unwrap();
        assert_eq!(
            resolve(&indexes, &qualified, v("0.1.0")).unwrap().registry,
            "b"
        );
    }

    #[test]
    fn wanted_parsing() {
        let w: Wanted = "reg/name@1.2.3".parse().unwrap();
        assert_eq!(w.registry.as_deref(), Some("reg"));
        assert_eq!(w.name, "name");
        assert_eq!(w.version, Some(v("1.2.3")));
        for bad in ["", "Name", "a/b/c", "x@1.2", "/x", "x@"] {
            assert!(bad.parse::<Wanted>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn search_matches_name_or_description_case_insensitively() {
        let mut quiet = entry("quiet", vec![version("1.0.0", "0.1.0")]);
        quiet.description = "Mutes the BELL".into();
        let indexes = vec![(
            "default".to_owned(),
            Index {
                entries: vec![entry("hello", vec![version("1.0.0", "0.1.0")]), quiet],
                problems: vec![],
            },
        )];
        let names = |q: &str| -> Vec<String> {
            search(&indexes, q, v("0.1.0"))
                .iter()
                .map(|h| h.entry.name.clone())
                .collect()
        };
        assert_eq!(names("bell"), ["quiet"]);
        assert_eq!(names("HEL"), ["hello"]);
        assert_eq!(names(""), ["hello", "quiet"]);
    }
}
