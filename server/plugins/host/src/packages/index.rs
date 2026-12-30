//! The registry index, `marketplace.json` (spec §14.1, `index.json`
//! before 0.6.1): every version of every plugin, each with its tarball's
//! SHA-256 and an ed25519 signature, and the whole file signed in
//! `marketplace.json.sig`.
//!
//! The format (CI writes it from `plugins/`, plan M9.1 and M9.3):
//!
//! ```json
//! { "format": 3,
//!   "plugins": {
//!     "git": {
//!       "description": "...",
//!       "categories": ["git"],
//!       "yanked": ["1.0.1"],
//!       "versions": {
//!         "1.2.0": {
//!           "tier": "official",
//!           "sha256": "<hex>",
//!           "key": "release-2026",
//!           "signature": "<hex>",
//!           "h7": ">=0.5.0",
//!           "dependencies": { "groups": "^1.0" },
//!           "services": { "Ui": "2.0" },
//!           "grants": {
//!             "services": { "ui": {},
//!                           "net": { "params": { "hosts": ["api.github.com"] },
//!                                    "why": "reads your PRs" } },
//!             "tools": { "status": { "read_only": true } } } } } } } }
//! ```
//!
//! The tarball is `builds/<sha256>.tar.gz` beside the index.
//! `marketplace.json.sig` is `{ "key": "<id>", "signature": "<hex>" }`.

use std::collections::BTreeMap;

use semver::{Version, VersionReq};
use serde::Deserialize;

use super::fetch::SIGNATURE;
use super::keys::{self, Keys, Tier};
use crate::manifest::printable;

/// The index format this H7 reads. 1 and 2 were the 0.4 registry's
/// `index.json` and `index.v2.json`.
pub const FORMAT: u32 = 3;

/// The index's file name under the registry's root; its signature is
/// `<FILE>.sig`.
pub const FILE: &str = "marketplace.json";

/// The same index under the name H7 0.6.0 and older read. The registry
/// publishes both until 0.6.2; a registry with only this one still works.
pub const OLD_FILE: &str = "index.json";

/// What a whole-index signature covers: this, then the file's bytes.
pub const INDEX_CONTEXT: &[u8] = b"h7-index\n";

#[derive(Debug, Clone, Deserialize)]
pub struct Index {
    pub format: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Plugin>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Plugin {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Versions that must not be installed.
    #[serde(default)]
    pub yanked: Vec<Version>,
    pub versions: BTreeMap<Version, Build>,
}

/// One signed build.
#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    pub tier: Tier,
    pub sha256: String,
    pub key: String,
    pub signature: String,
    /// The H7 versions it runs on.
    #[serde(default = "any")]
    pub h7: VersionReq,
    #[serde(default)]
    pub dependencies: BTreeMap<String, VersionReq>,
    /// The service versions it uses, for the install prompt. Not checked
    /// against the running H7, which has no table of the service versions
    /// it offers yet: CI (plan M9.1) must set `h7` to a range whose every
    /// H7 offers these, and [`Index::newest`] checks `h7`.
    #[serde(default)]
    pub services: BTreeMap<String, String>,
    /// What it declares, for the install and update prompts (Task 15's
    /// consent). Covered by the index's signature only. None
    /// when the index does not list it: that is not the same as asking
    /// for nothing, so no prompt is made for it.
    #[serde(default)]
    pub grants: Option<Grants>,
    /// This version's release notes (its CHANGELOG.md entry), as CI
    /// copies them; the registry's Updates tab shows their first line.
    #[serde(default)]
    pub notes: Option<String>,
}

fn any() -> VersionReq {
    VersionReq::STAR
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detached {
    key: String,
    signature: String,
}

impl Index {
    /// Checks `bytes` against its detached signature `sig` (the
    /// `index.json.sig` file), then reads it.
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    pub fn verified(bytes: &[u8], sig: &[u8], keys: &Keys) -> Result<Index, String> {
        let refused = |why: &str| format!("{SIGNATURE}: the plugin index is refused: {why}");
        let detached: Detached =
            serde_json::from_slice(sig).map_err(|_| refused("its signature file is malformed"))?;
        let key = (keys.usable(&detached.key))
            .ok_or_else(|| refused(&format!("key {} is not trusted", detached.key)))?;
        if !key.index {
            return Err(refused(&format!(
                "key {} may not sign the index",
                detached.key
            )));
        }
        let signature = keys::from_hex(&detached.signature)
            .ok_or_else(|| refused("the signature is not hex"))?;
        let mut message = INDEX_CONTEXT.to_vec();
        message.extend_from_slice(bytes);
        if !keys::signed_by(key, &message, &signature) {
            return Err(refused("the signature does not match"));
        }
        Index::parse(bytes)
    }

    /// Reads an index without checking its signature.
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    pub fn parse(bytes: &[u8]) -> Result<Index, String> {
        let index: Index = serde_json::from_slice(bytes)
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            .map_err(|e| format!("the plugin index is malformed: {e}"))?;
        if index.format != FORMAT {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!(
                "the plugin index has format {}; this H7 reads format {FORMAT}",
                index.format
            ));
        }
        if let Some(bad) = (index.plugins.keys()).find(|n| !crate::manifest::valid_name(n)) {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!("the plugin index names a bad plugin: {bad:?}"));
        }
        // The hash names the build's file: anything but hex could leave
        // the index's folder.
        for (name, plugin) in &index.plugins {
            for (version, build) in &plugin.versions {
                if build.sha256.len() != 64 || !build.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
                    return Err(format!(
                        "the plugin index gives {name} {version} a bad sha256: {:?}",
                        build.sha256
                    ));
                }
            }
        }
        Ok(index)
    }

    /// The newest version of `name` that is not yanked, matches `req` and
    /// every one of `also`, and runs on `h7`. When none does, why.
    /// "Runs on" is the build's `h7` range only (see [`Build::services`]).
    pub fn newest(
        &self,
        name: &str,
        req: &VersionReq,
        also: &[&VersionReq],
        h7: &Version,
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    ) -> Result<(&Version, &Build), String> {
        let plugin =
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            (self.plugins.get(name)).ok_or_else(|| format!("{name} is not in the plugin index"))?;
        let wanted = |v: &Version| req.matches(v) && also.iter().all(|r| r.matches(v));
        let candidates: Vec<(&Version, &Build)> = (plugin.versions.iter().rev())
            .filter(|(v, _)| !plugin.yanked.contains(v) && wanted(v))
            .collect();
        // A pre-release H7 (0.5.1-rc.1) counts as its release: semver
        // ranges never match a pre-release unless they name one.
        let release = Version::new(h7.major, h7.minor, h7.patch);
        if let Some(found) = candidates.iter().find(|(_, b)| b.h7.matches(&release)) {
            return Ok(*found);
        }
        match candidates.first() {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            Some((v, b)) => Err(format!("{name} {v} needs H7 {}; this is H7 {h7}", b.h7)),
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            None => Err(format!("no version of {name} matches {req}")),
        }
    }
}

// Grants as the index carries them (was 0.5's pkg/prompt.rs).

/// What a build declares, as the index carries it (CI copies it from the
/// plugin's `plugin.toml`, plan M9.1): its services with their scopes,
/// parameters and reasons, and its tools.
///
/// Every string is the plugin's own, so parsing escapes control
/// characters: a newline or an escape code in a host or a tool name
/// cannot add rows to the prompt or drive the terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "RawGrants")]
pub struct Grants {
    /// By service key: `net`, `sessions`.
    #[serde(default)]
    pub services: BTreeMap<String, Grant>,
    /// By tool name.
    #[serde(default)]
    pub tools: BTreeMap<String, ToolDecl>,
}

/// [`Grants`] as the index carries it, before escaping.
#[derive(Deserialize)]
struct RawGrants {
    #[serde(default)]
    services: BTreeMap<String, Grant>,
    #[serde(default)]
    tools: BTreeMap<String, ToolDecl>,
}

impl From<RawGrants> for Grants {
    fn from(raw: RawGrants) -> Grants {
        let all = |list: Vec<String>| list.iter().map(|t| printable(t)).collect::<Vec<_>>();
        let services = (raw.services.into_iter())
            .map(|(key, g)| {
                let grant = Grant {
                    scopes: all(g.scopes),
                    params: (g.params.into_iter())
                        .map(|(k, v)| (printable(&k), all(v)))
                        .collect(),
                    why: g.why.map(|w| printable(&w)),
                };
                (printable(&key), grant)
            })
            .collect();
        let tools = (raw.tools.into_iter())
            .map(|(name, t)| (printable(&name), t))
            .collect();
        Grants { services, tools }
    }
}

/// One declared service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Grant {
    /// Named scopes: `["read"]`.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Parameters: `{ "hosts": ["api.github.com"] }`.
    #[serde(default)]
    pub params: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub why: Option<String>,
}

/// One declared tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ToolDecl {
    #[serde(default)]
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn index(json: &str) -> Index {
        Index::parse(json.as_bytes()).unwrap()
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789ABCDEF0123456789abcdef";

    fn build(h7: &str) -> String {
        format!(
            r#"{{"tier": "community", "sha256": "{SHA}", "key": "k", "signature": "00", "h7": "{h7}"}}"#
        )
    }

    #[test]
    fn the_newest_matching_version_wins_skipping_yanked_ones() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"yanked": ["1.2.0"], "versions": {{
                "1.0.0": {b}, "1.1.0": {b}, "1.2.0": {b}, "2.0.0": {b} }} }} }} }}"#,
            b = build("*")
        ));
        let h7 = Version::new(0, 5, 0);
        let caret1 = VersionReq::parse("^1").unwrap();
        let (v, _) = i.newest("a", &caret1, &[], &h7).unwrap();
        assert_eq!(v, &Version::new(1, 1, 0));
        let (v, _) = i.newest("a", &VersionReq::STAR, &[], &h7).unwrap();
        assert_eq!(v, &Version::new(2, 0, 0));
        let below = VersionReq::parse("<1.1").unwrap();
        let (v, _) = i.newest("a", &VersionReq::STAR, &[&below], &h7).unwrap();
        assert_eq!(v, &Version::new(1, 0, 0));
        let err = i.newest("a", &VersionReq::parse("^3").unwrap(), &[], &h7);
        assert_eq!(err.unwrap_err(), "no version of a matches ^3");
        assert!(
            i.newest("b", &caret1, &[], &h7)
                .unwrap_err()
                .contains("not in")
        );
    }

    #[test]
    fn a_version_for_a_newer_h7_is_skipped_and_named() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"versions": {{"1.0.0": {}, "1.1.0": {} }} }} }} }}"#,
            build(">=0.4.0"),
            build(">=0.6.0")
        ));
        let (v, _) = (i.newest("a", &VersionReq::STAR, &[], &Version::new(0, 5, 0))).unwrap();
        assert_eq!(v, &Version::new(1, 0, 0));
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"versions": {{"1.1.0": {} }} }} }} }}"#,
            build(">=0.6.0")
        ));
        let err = i.newest("a", &VersionReq::STAR, &[], &Version::new(0, 5, 0));
        assert_eq!(
            err.unwrap_err(),
            "a 1.1.0 needs H7 >=0.6.0; this is H7 0.5.0"
        );
    }

    #[test]
    fn a_plugin_for_an_older_h7_is_refused_and_named() {
        // registry.toml's `h7 = "<0.6.0"`, as the signer writes it.
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"versions": {{"1.0.0": {}, "1.1.0": {} }} }} }} }}"#,
            build("<0.6.0"),
            build(">=0.5.0, <0.6.0")
        ));
        let (v, _) = (i.newest("a", &VersionReq::STAR, &[], &Version::new(0, 5, 3))).unwrap();
        assert_eq!(v, &Version::new(1, 1, 0));
        let err = i.newest("a", &VersionReq::STAR, &[], &Version::new(0, 6, 0));
        assert_eq!(
            err.unwrap_err(),
            "a 1.1.0 needs H7 >=0.5.0, <0.6.0; this is H7 0.6.0"
        );
    }

    #[test]
    fn a_pre_release_h7_counts_as_its_release() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"versions": {{"1.0.0": {}, "1.1.0": {} }} }} }} }}"#,
            build(">=0.5.0"),
            build(">=0.6.0")
        ));
        let rc = Version::parse("0.5.1-rc.1").unwrap();
        let (v, _) = i.newest("a", &VersionReq::STAR, &[], &rc).unwrap();
        assert_eq!(v, &Version::new(1, 0, 0));
    }

    #[test]
    fn what_the_manager_shows_is_read() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"description": "A", "categories": ["git"],
                "versions": {{"1.0.0": {{"tier": "verified", "sha256": "{SHA}", "key": "k",
                "signature": "00", "services": {{"Ui": "2.0"}}}}}}}}}}}}"#
        ));
        let a = &i.plugins["a"];
        assert_eq!(
            (a.description.as_str(), a.categories.as_slice()),
            ("A", &["git".to_string()][..])
        );
        let build = &a.versions[&Version::new(1, 0, 0)];
        assert_eq!(build.tier, Tier::Verified);
        assert_eq!(build.services["Ui"], "2.0");
        assert_eq!(build.h7, VersionReq::STAR);
    }

    #[test]
    fn another_format_a_bad_name_or_a_bad_hash_is_refused() {
        let old = Index::parse(br#"{"format": 2, "plugins": {}}"#).unwrap_err();
        assert!(old.contains("format 2"), "{old}");
        let bad = Index::parse(br#"{"format": 3, "plugins": {"../x": {"versions": {}}}}"#);
        assert!(bad.unwrap_err().contains("bad plugin"));
        let bad = [
            "00".to_string(),
            r"..\..\x".to_string(),
            "g".repeat(64),
            format!("{}/", &SHA[1..]),
        ];
        for sha in bad {
            let json = format!(
                r#"{{"format": 3, "plugins": {{"a": {{"versions": {{"1.0.0": {{
                    "tier": "community", "sha256": {sha:?}, "key": "k", "signature": "00"}}}}}}}}}}"#
            );
            let err = Index::parse(json.as_bytes()).unwrap_err();
            assert!(err.contains("a 1.0.0 a bad sha256"), "{sha}: {err}");
        }
    }
}
