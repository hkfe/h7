//! The trust card (plugin API v3 17.3): one card on every listing,
//! install and update. The host builds it from the manifest, the grant,
//! the grant diff and the index entry. `devtools/registry/build_index.py`
//! builds the same card into `marketplace.json` for the site.
//!
//! Every line and badge comes from something checked: the grant the host
//! computes, the index the registry signs, the revocation feed. None comes
//! from a form the author fills in. The manifest's own words (a hook's
//! `why`, a tool's `description`) are shown as its words, next to what the
//! grant lets it do.

use std::collections::BTreeSet;

use h7_services_api::pb::plugins as pb;
use serde::{Deserialize, Serialize};

use crate::backends::Shipped;
use crate::catalog;
use crate::grant_diff::{GrantDiff, Held};
use crate::manifest::Manifest;
use crate::packages::index::Build;

/// The label of a plugin that starts nothing outside the sandbox.
pub const SANDBOXED: &str = "sandboxed";
/// The label of a plugin loaded from a dev folder.
pub const DEV: &str = "dev";
/// The label of a plugin whose version the revocation feed lists.
pub const REVOKED: &str = "revoked";
/// The label of a plugin the agent wrote and the person installed (plugin
/// API v3 17.5). It stays for as long as the plugin is installed, kept or not.
pub const AGENT: &str = "agent-written";

/// What the registry checked of a build (plugin API v3 17.8), as its
/// index entry says. The installer keeps it in the lock entry, under
/// [`Checks::KEY`], so the card of an installed plugin needs no index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    /// `passed`, or `failed: <reason>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan: Option<String>,
    /// bronze, silver or gold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// The H7 versions its specs passed on, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub works_with: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
    /// The commit H7 CI built it from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

impl Checks {
    /// The lock entry key it is kept under.
    pub const KEY: &'static str = "checks";

    /// What the index says of `build`.
    pub fn of(build: &Build) -> Checks {
        Checks {
            scan: build.scan.clone(),
            quality: build.quality.clone(),
            works_with: build.works_with.clone(),
            attestation: build.attestation.clone(),
            commit: build.commit.clone(),
        }
    }

    /// Nothing checked.
    pub fn is_empty(&self) -> bool {
        *self == Checks::default()
    }

    /// As a lock entry value.
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// From a lock entry value; none when it cannot be read.
    pub fn from_value(value: Option<&serde_json::Value>) -> Checks {
        value
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
}

/// What a card is built from.
pub struct Facts<'a> {
    pub manifest: &'a Manifest,
    /// What its grant holds ([`Held::of`], with its presets).
    pub held: &'a Held,
    /// Its presets, for the programs they run.
    pub shipped: &'a Shipped,
    /// For an update: the installed version and the grant diff from it.
    pub since: Option<(&'a str, &'a GrantDiff)>,
    /// The index tier: official, verified or community. Empty for a
    /// plugin not from the registry.
    pub tier: &'a str,
    pub checks: &'a Checks,
    /// Loaded from a dev folder.
    pub dev: bool,
    /// The revocation feed lists its version.
    pub revoked: bool,
}

/// One entry of a line: a hook point, a tool or a job, with the plugin's
/// own words on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub detail: String,
}

/// The card. Each list is in a fixed order, so two hosts draw the same
/// card for the same plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustCard {
    pub name: String,
    pub version: String,
    /// Each granted scope's `doc`.
    pub can_do: Vec<String>,
    pub network: Vec<String>,
    pub programs: Vec<String>,
    pub outside_sandbox: Vec<String>,
    pub hooks: Vec<Entry>,
    pub tools: Vec<Entry>,
    pub jobs: Vec<Entry>,
    /// The installed version an update's adds and drops are from.
    pub since: String,
    pub adds: Vec<String>,
    pub drops: Vec<String>,
    pub authors: Vec<String>,
    pub verified: bool,
    pub checks: Checks,
    pub labels: Vec<String>,
}

/// Each item once, in the order first seen.
fn once(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !item.is_empty() && !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

impl TrustCard {
    pub fn build(f: &Facts<'_>) -> TrustCard {
        let m = f.manifest;
        let can_do = once(
            (f.held.scopes.iter())
                .filter_map(|t| catalog::scope_of_tool(t))
                .map(|s| s.doc.trim().to_string()),
        );
        // A program the grant holds is `<key>:<program>`.
        let mut programs: BTreeSet<String> = (f.held.programs.iter())
            .map(|p| p.split_once(':').map_or(p.as_str(), |(_, v)| v).to_string())
            .collect();
        programs.extend(f.shipped.presets.iter().map(|p| p.program().to_string()));
        let entries = |items: Vec<(String, String)>| {
            (items.into_iter())
                .map(|(label, detail)| Entry { label, detail })
                .collect::<Vec<_>>()
        };
        let mut labels = Vec::new();
        if f.held.outside_sandbox.is_empty() {
            labels.push(SANDBOXED.to_string());
        }
        if f.dev {
            labels.push(DEV.to_string());
        }
        if f.revoked {
            labels.push(REVOKED.to_string());
        }
        let (since, adds, drops) = match f.since {
            Some((from, diff)) => (from.to_string(), diff.additions(), diff.removals()),
            None => (String::new(), Vec::new(), Vec::new()),
        };
        TrustCard {
            name: m.name.clone(),
            version: m.version.to_string(),
            can_do,
            network: f.held.hosts.iter().cloned().collect(),
            programs: programs.into_iter().filter(|p| !p.is_empty()).collect(),
            outside_sandbox: f.held.outside_sandbox.iter().cloned().collect(),
            hooks: entries(
                (m.hooks.iter())
                    .map(|(k, h)| (k.clone(), h.why.clone()))
                    .collect(),
            ),
            tools: entries(
                (m.tools.iter())
                    .map(|(k, t)| (k.clone(), t.description.clone()))
                    .collect(),
            ),
            jobs: entries(
                (m.schedule.iter())
                    .map(|(k, j)| (k.clone(), j.why.clone()))
                    .collect(),
            ),
            since,
            adds,
            drops,
            authors: m.authors.clone(),
            verified: f.tier == "official" || f.tier == "verified",
            checks: f.checks.clone(),
            labels,
        }
    }

    /// What the checks found, in words: `scan passed; gold; works with H7
    /// 0.6.0, 0.6.1; built by H7 CI from abc1234`. Empty when nothing was
    /// checked.
    pub fn checks_text(&self) -> String {
        let c = &self.checks;
        let mut parts = Vec::new();
        if let Some(scan) = &c.scan {
            parts.push(format!("scan {scan}"));
        }
        if let Some(q) = &c.quality {
            parts.push(q.clone());
        }
        if !c.works_with.is_empty() {
            parts.push(format!("works with H7 {}", c.works_with.join(", ")));
        }
        if let Some(commit) = &c.commit {
            let short: String = commit.chars().take(12).collect();
            parts.push(format!("built by H7 CI from {short}"));
        }
        parts.join("; ")
    }

    /// Its lines, in the spec's order, each as (title, words); a line with
    /// nothing to say is left out.
    pub fn lines(&self) -> Vec<(&'static str, String)> {
        let each = |items: &[Entry]| {
            (items.iter())
                .map(|e| {
                    if e.detail.is_empty() {
                        e.label.clone()
                    } else {
                        format!("{} ({})", e.label, e.detail)
                    }
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        let mut out = vec![
            ("What it can do", self.can_do.join(" ")),
            ("Network", self.network.join(", ")),
            ("Programs", self.programs.join(", ")),
            ("Outside the sandbox", self.outside_sandbox.join("; ")),
            ("Hooks", each(&self.hooks)),
            ("Model tools", each(&self.tools)),
            ("Jobs", each(&self.jobs)),
        ];
        if !self.since.is_empty() {
            let mut parts = Vec::new();
            if !self.adds.is_empty() {
                parts.push(format!("adds: {}", self.adds.join("; ")));
            }
            if !self.drops.is_empty() {
                parts.push(format!("drops: {}", self.drops.join("; ")));
            }
            let words = if parts.is_empty() {
                "no change".to_string()
            } else {
                parts.join(". ")
            };
            out.push(("Since your version", format!("{}: {words}", self.since)));
        }
        let author = match (self.authors.is_empty(), self.verified) {
            (true, true) => "verified".to_string(),
            (true, false) => String::new(),
            (false, true) => format!("{}, verified", self.authors.join(", ")),
            (false, false) => self.authors.join(", "),
        };
        out.push(("Author", author));
        out.push(("Checks", self.checks_text()));
        out.push(("Labels", self.labels.join(", ")));
        out.retain(|(_, words)| !words.is_empty());
        out
    }

    /// The card as text, a line each.
    pub fn text(&self) -> String {
        (self.lines().into_iter())
            .map(|(title, words)| format!("{title}: {words}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What an install question adds to what it already says (the scopes
    /// and the diff): the author, the checks and the labels, as
    /// sentences. Empty when there is none.
    pub fn badges(&self) -> String {
        (self.lines().into_iter())
            .filter(|(title, _)| matches!(*title, "Author" | "Checks" | "Labels"))
            .map(|(title, words)| format!(" {title}: {words}."))
            .collect()
    }

    /// As the plugins schema's `TrustCard`.
    pub fn to_pb(&self) -> pb::TrustCard {
        let entries = |items: &[Entry]| -> Vec<pb::TrustEntry> {
            (items.iter())
                .map(|e| pb::TrustEntry {
                    label: e.label.clone(),
                    detail: e.detail.clone(),
                })
                .collect()
        };
        let c = &self.checks;
        pb::TrustCard {
            name: self.name.clone(),
            version: self.version.clone(),
            can_do: self.can_do.clone(),
            network: self.network.clone(),
            programs: self.programs.clone(),
            outside_sandbox: self.outside_sandbox.clone(),
            hooks: entries(&self.hooks),
            tools: entries(&self.tools),
            jobs: entries(&self.jobs),
            since: self.since.clone(),
            adds: self.adds.clone(),
            drops: self.drops.clone(),
            authors: self.authors.clone(),
            verified: self.verified,
            scan: c.scan.clone().unwrap_or_default(),
            quality: c.quality.clone().unwrap_or_default(),
            works_with: c.works_with.clone(),
            commit: c.commit.clone().unwrap_or_default(),
            attestation: c.attestation.clone().unwrap_or_default(),
            labels: self.labels.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn checks_round_trip_through_the_lock() {
        let c = Checks {
            scan: Some("passed".into()),
            quality: Some("gold".into()),
            works_with: vec!["0.6.0".into()],
            attestation: Some("1".into()),
            commit: Some("abc".into()),
        };
        assert_eq!(Checks::from_value(Some(&c.to_value())), c);
        assert_eq!(
            Checks::default().to_value(),
            serde_json::json!({}),
            "nothing checked writes an empty table"
        );
        assert!(Checks::from_value(None).is_empty());
        assert!(Checks::from_value(Some(&serde_json::json!("bad"))).is_empty());
    }

    #[test]
    fn the_checks_in_words() {
        let card = TrustCard {
            checks: Checks {
                scan: Some("passed".into()),
                quality: Some("silver".into()),
                works_with: vec!["0.6.0".into(), "0.6.1".into()],
                attestation: Some("9".into()),
                commit: Some("0123456789abcdef0123".into()),
            },
            ..TrustCard::default()
        };
        assert_eq!(
            card.checks_text(),
            "scan passed; silver; works with H7 0.6.0, 0.6.1; built by H7 CI from 0123456789ab"
        );
        assert_eq!(TrustCard::default().checks_text(), "");
    }

    #[test]
    fn an_empty_card_says_only_what_it_has() {
        let card = TrustCard {
            labels: vec![SANDBOXED.into()],
            ..TrustCard::default()
        };
        assert_eq!(card.text(), "Labels: sandboxed");
        assert_eq!(card.badges(), " Labels: sandboxed.");
    }
}
