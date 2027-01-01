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
//!       "incompatible": "0.7.0",
//!       "reason": "uses the 0.6 sessions API",
//!       "starts_on": ">=0.5.0, <0.7.0",
//!       "versions": {
//!         "1.2.0": {
//!           "tier": "official",
//!           "sha256": "<hex>",
//!           "key": "release-2026",
//!           "signature": "<hex>",
//!           "h7": ">=0.5.0",
//!           "starts_on": "<0.7.0",
//!           "dependencies": { "groups": "^1.0" },
//!           "services": { "Ui": "2.0" },
//!           "grants": {
//!             "services": { "ui": {},
//!                           "net": { "params": { "hosts": ["api.github.com"] },
//!                                    "why": "reads your PRs" } },
//!             "tools": { "status": { "read_only": true } } } } } } } }
//! ```
//!
//! `incompatible`, `reason` and both `starts_on` are optional (contract
//! spec 9.3). A plugin marked incompatible from an H7 does not start on
//! that H7 or a newer one; `reason` says why. The plugin's `starts_on` is
//! the H7 versions its newest build starts on; a build's own `starts_on`
//! wins over it. Search, listings and installs leave out what does not
//! start ([`Index::listed`], [`Index::refusal`]).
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
    /// The first H7 it does not start on, when the registry marks it.
    #[serde(default)]
    pub incompatible: Option<Version>,
    /// Why it is incompatible, in one line, for search, install and the
    /// Plugins panel.
    #[serde(default, deserialize_with = "one_line")]
    pub reason: String,
    /// The H7 versions its newest build starts on. None: the builds
    /// decide alone.
    #[serde(default)]
    pub starts_on: Option<VersionReq>,
    pub versions: BTreeMap<Version, Build>,
}

/// The plugin's own text, with control characters escaped.
fn one_line<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    String::deserialize(d).map(|s| printable(&s))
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
    /// The H7 versions it starts on, when the registry says. None: the
    /// plugin's `starts_on` for its newest build, else `h7` alone.
    #[serde(default)]
    pub starts_on: Option<VersionReq>,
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
    /// What the registry checked of it (plugin API v3 17.8), for the trust
    /// card (17.3). The scan: `passed`, or `failed: <reason>`. None when
    /// it was not scanned.
    #[serde(default, deserialize_with = "some_line")]
    pub scan: Option<String>,
    /// Its quality tier: bronze, silver or gold.
    #[serde(default, deserialize_with = "some_line")]
    pub quality: Option<String>,
    /// The H7 versions its specs passed on in the compat matrix, oldest
    /// first.
    #[serde(default, deserialize_with = "lines")]
    pub works_with: Vec<String>,
    /// The id of its GitHub build attestation and the commit H7 CI built
    /// it from. Publishing sets both or neither.
    #[serde(default, deserialize_with = "some_line")]
    pub attestation: Option<String>,
    #[serde(default, deserialize_with = "some_line")]
    pub commit: Option<String>,
}

/// The registry's text, when set, with control characters escaped.
fn some_line<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d).map(|s| s.map(|s| printable(&s)))
}

/// A list of the registry's words, each with control characters escaped.
fn lines<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Option::<Vec<String>>::deserialize(d).map(|list| {
        list.unwrap_or_default()
            .iter()
            .map(|s| printable(s))
            .collect()
    })
}

fn any() -> VersionReq {
    VersionReq::STAR
}

/// A pre-release H7 (0.5.1-rc.1) counts as its release: semver ranges
/// never match a pre-release unless they name one.
fn release(h7: &Version) -> Version {
    Version::new(h7.major, h7.minor, h7.patch)
}

impl Plugin {
    /// Whether its build `version` starts on `h7`: by the build's own
    /// `starts_on`, else, for the newest build, by the plugin's.
    pub fn starts(&self, version: &Version, build: &Build, h7: &Version) -> bool {
        let newest = self.versions.keys().next_back() == Some(version);
        let range =
            (build.starts_on.as_ref()).or_else(|| self.starts_on.as_ref().filter(|_| newest));
        range.is_none_or(|r| r.matches(&release(h7)))
    }

    /// Why it does not start on `h7`, or None when it does: the
    /// registry's reason when it is marked incompatible, else when every
    /// build it offers names other H7 versions in `starts_on`.
    pub fn refusal(&self, h7: &Version) -> Option<String> {
        if let Some(from) = (self.incompatible.as_ref())
            .filter(|from| crate::manifest::cmp_release(h7, from).is_ge())
        {
            return Some(if self.reason.is_empty() {
                format!("the registry marks it as not starting on H7 {from} or newer")
            } else {
                self.reason.clone()
            });
        }
        let offered: Vec<(&Version, &Build)> = (self.versions.iter())
            .filter(|(v, _)| !self.yanked.contains(v))
            .collect();
        if !offered.is_empty() && !offered.iter().any(|(v, b)| self.starts(v, b, h7)) {
            return Some(format!("no build of it starts on H7 {h7}"));
        }
        None
    }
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

    /// The plugins search and listings show on `h7`: every one but those
    /// that do not start on it.
    pub fn listed<'a>(&'a self, h7: &'a Version) -> impl Iterator<Item = (&'a String, &'a Plugin)> {
        (self.plugins.iter()).filter(|(_, p)| p.refusal(h7).is_none())
    }

    /// Why `name` does not start on `h7`, or None when it does or the
    /// index does not have it.
    pub fn refusal(&self, name: &str, h7: &Version) -> Option<String> {
        self.plugins.get(name)?.refusal(h7)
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
        if let Some(why) = plugin.refusal(h7) {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!("{name} does not start on H7 {h7}: {why}"));
        }
        let wanted = |v: &Version| req.matches(v) && also.iter().all(|r| r.matches(v));
        let candidates: Vec<(&Version, &Build)> = (plugin.versions.iter().rev())
            .filter(|(v, b)| !plugin.yanked.contains(v) && wanted(v) && plugin.starts(v, b, h7))
            .collect();
        let on = release(h7);
        if let Some(found) = candidates.iter().find(|(_, b)| b.h7.matches(&on)) {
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
    fn what_the_trust_card_shows_is_read() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"versions": {{
                "1.0.0": {{"tier": "official", "sha256": "{SHA}", "key": "k", "signature": "00",
                           "scan": "passed", "quality": "gold", "works_with": ["0.6.0", "0.6.1"],
                           "attestation": "123", "commit": "abc"}},
                "1.1.0": {{"tier": "community", "sha256": "{SHA}", "key": "k", "signature": "00",
                           "scan": "failed: a\nb", "quality": null}} }} }} }} }}"#
        ));
        let a = &i.plugins["a"];
        let old = &a.versions[&Version::new(1, 0, 0)];
        assert_eq!(old.scan.as_deref(), Some("passed"));
        assert_eq!(old.quality.as_deref(), Some("gold"));
        assert_eq!(old.works_with, ["0.6.0", "0.6.1"]);
        assert_eq!(old.attestation.as_deref(), Some("123"));
        assert_eq!(old.commit.as_deref(), Some("abc"));
        let new = &a.versions[&Version::new(1, 1, 0)];
        assert!(!new.scan.as_deref().unwrap().contains('\n'));
        assert_eq!(new.quality, None);
        assert!(new.works_with.is_empty() && new.commit.is_none());
    }

    #[test]
    fn a_plugin_marked_incompatible_is_not_listed_and_says_why() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{
                "old": {{"incompatible": "0.6.0", "reason": "uses the 0.5 sessions API",
                         "starts_on": "<0.6.0",
                         "versions": {{"1.0.0": {b}}}}},
                "new": {{"versions": {{"1.0.0": {b}}}}} }} }}"#,
            b = build("*")
        ));
        let h7 = Version::new(0, 6, 0);
        let listed: Vec<&String> = i.listed(&h7).map(|(n, _)| n).collect();
        assert_eq!(listed, ["new"]);
        assert_eq!(
            i.refusal("old", &h7).as_deref(),
            Some("uses the 0.5 sessions API")
        );
        let err = i.newest("old", &VersionReq::STAR, &[], &h7).unwrap_err();
        assert_eq!(
            err,
            "old does not start on H7 0.6.0: uses the 0.5 sessions API"
        );
        // A dev build counts as its release; an older H7 still lists it.
        let dev = Version::parse("0.6.0-dev").unwrap();
        assert!(i.refusal("old", &dev).is_some());
        let older = Version::new(0, 5, 3);
        assert_eq!(i.listed(&older).count(), 2);
        assert!(i.newest("old", &VersionReq::STAR, &[], &older).is_ok());
        assert_eq!(i.refusal("new", &h7), None);
        assert_eq!(i.refusal("absent", &h7), None);
    }

    #[test]
    fn a_build_starts_only_where_its_starts_on_says() {
        let starts = |on: &str| {
            format!(
                r#"{{"tier": "community", "sha256": "{SHA}", "key": "k", "signature": "00", "starts_on": "{on}"}}"#
            )
        };
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{
                "a": {{"versions": {{"1.0.0": {}, "1.1.0": {} }} }},
                "b": {{"versions": {{"1.0.0": {} }} }} }} }}"#,
            starts(">=0.6.0"),
            starts("<0.6.0"),
            starts("<0.6.0")
        ));
        let h7 = Version::new(0, 6, 0);
        // The newest build that starts here, not the newest build.
        let (v, _) = i.newest("a", &VersionReq::STAR, &[], &h7).unwrap();
        assert_eq!(v, &Version::new(1, 0, 0));
        let listed: Vec<&String> = i.listed(&h7).map(|(n, _)| n).collect();
        assert_eq!(listed, ["a"]);
        assert_eq!(
            i.refusal("b", &h7).as_deref(),
            Some("no build of it starts on H7 0.6.0")
        );
    }

    #[test]
    fn the_plugins_starts_on_is_its_newest_builds() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{
                "a": {{"starts_on": ">=0.7.0", "versions": {{"1.0.0": {b}, "1.1.0": {b} }} }},
                "b": {{"starts_on": ">=0.7.0", "versions": {{"1.0.0": {b} }} }} }} }}"#,
            b = build("*")
        ));
        let h7 = Version::new(0, 6, 0);
        // The older build has no starts_on of its own: `h7` decides.
        let (v, _) = i.newest("a", &VersionReq::STAR, &[], &h7).unwrap();
        assert_eq!(v, &Version::new(1, 0, 0));
        assert_eq!(
            i.refusal("b", &h7).as_deref(),
            Some("no build of it starts on H7 0.6.0")
        );
        assert_eq!(i.refusal("b", &Version::new(0, 7, 0)), None);
    }

    #[test]
    fn an_incompatible_reason_is_made_printable() {
        let i = index(&format!(
            r#"{{"format": 3, "plugins": {{"a": {{"incompatible": "0.6.0", "reason": "old\nrow",
                "versions": {{"1.0.0": {} }} }} }} }}"#,
            build("*")
        ));
        let why = i.refusal("a", &Version::new(0, 6, 0)).unwrap();
        assert!(!why.contains('\n'), "{why}");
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
