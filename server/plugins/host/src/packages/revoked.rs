//! The signed revocation feed (plugin API v3 spec 17.4), server side.
//!
//! The registry publishes `revoked.json` beside `marketplace.json`,
//! signed whole like the index: `revoked.json.sig` is
//! `{ "key": "<id>", "signature": "<hex>" }` over [`CONTEXT`] then the
//! file's bytes, by a key that may sign the index
//! (`devtools/registry/revoke.py` writes it):
//!
//! ```json
//! { "format": 1, "seq": 8,
//!   "published": "2026-12-30T06:17:00Z", "expires": "2027-01-06T06:17:00Z",
//!   "entries": [
//!     { "name": "notes", "versions": ">=1.0.0, <1.2.3", "floor": "1.2.3",
//!       "reason": "sends note text to a third-party host",
//!       "action": "disable", "since": "2026-12-30" } ] }
//! ```
//!
//! The host checks it at start and every [`EVERY`]. [`Revocations`] keeps
//! the last accepted feed and its `seq`, on disk too
//! (`<home>/plugins/revoked.json`), so it stays in force offline and
//! after a restart. A feed that does not verify is ignored. A validly
//! signed feed with a lower `seq` is refused, so a stale mirror cannot
//! hide a new revocation. A feed past `expires` stays in force and is
//! reported as stale.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use super::keys::{self, Keys, Unsigned};
use crate::manifest::printable;

/// What the feed's signature covers: this, then the file's bytes. Not the
/// index's, so an index signature never passes for a feed.
pub const CONTEXT: &[u8] = b"h7-revoked\n";

/// The feed format this H7 reads.
pub const FORMAT: u32 = 1;

/// How often the host checks the feed.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// The accepted feed's file in `<home>/plugins`.
const KEPT: &str = "revoked.json";

/// What an entry does to a matching installed plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Stop it and mark it broken. A dev plugin is only warned.
    Disable,
    /// Only show the reason.
    Warn,
}

/// One revoked range of one plugin.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Entry {
    pub name: String,
    /// The bad versions.
    pub versions: VersionReq,
    /// The first safe version, offered as the update.
    #[serde(default)]
    pub floor: Option<Version>,
    /// One line, shown to the person.
    #[serde(deserialize_with = "one_line")]
    pub reason: String,
    pub action: Action,
    /// The day it was revoked.
    #[serde(default)]
    pub since: String,
}

/// The registry's own text, with control characters escaped.
fn one_line<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    String::deserialize(d).map(|s| printable(&s))
}

impl Entry {
    /// Whether it names `version`. Plain semver, as
    /// `devtools/registry/revoke.py` checks the floor: a range names no
    /// pre-release unless it says one.
    pub fn matches(&self, version: &Version) -> bool {
        self.versions.matches(version)
    }

    /// What the person can do: take the floor as the update, else remove
    /// the plugin.
    pub fn next_step(&self) -> String {
        match &self.floor {
            Some(floor) => format!("update to {floor} or newer: /plugin update {}", self.name),
            None => format!(
                "no safe version yet; remove it with /plugin remove {}",
                self.name
            ),
        }
    }

    /// What the person can do for a dev plugin: the registry cannot
    /// update a folder, so load a fixed one.
    pub fn dev_next_step(&self) -> String {
        match &self.floor {
            Some(floor) => format!(
                "load a fixed version ({floor} or newer) of the folder: /plugin reload {}",
                self.name
            ),
            None => format!(
                "load a fixed version of the folder: /plugin reload {}",
                self.name
            ),
        }
    }
}

/// One published feed.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Feed {
    pub format: u32,
    /// Grows by one with each published feed.
    pub seq: u64,
    pub published: String,
    /// Past this time the feed is stale; it stays in force.
    pub expires: String,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// Why a fetched feed was not taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("{0}")]
    Unsigned(#[from] Unsigned),
    #[error("it is malformed: {0}")]
    Malformed(String),
    #[error("it has format {0}; this H7 reads format {FORMAT}")]
    Format(u32),
    #[error("its seq {got} is lower than the feed in force ({kept})")]
    Older { got: u64, kept: u64 },
}

impl Feed {
    /// Checks `bytes` against its detached signature `sig`, then reads it.
    pub fn verified(bytes: &[u8], sig: &[u8], keys: &Keys) -> Result<Feed, Refused> {
        keys::detached(keys, CONTEXT, bytes, sig)?;
        let feed: Feed =
            serde_json::from_slice(bytes).map_err(|e| Refused::Malformed(e.to_string()))?;
        if feed.format != FORMAT {
            return Err(Refused::Format(feed.format));
        }
        if unix(&feed.expires).is_none() {
            return Err(Refused::Malformed(format!(
                "expires {:?} is not a time such as 2026-12-30T06:17:00Z",
                feed.expires
            )));
        }
        if let Some(bad) = (feed.entries.iter()).find(|e| !crate::manifest::valid_name(&e.name)) {
            return Err(Refused::Malformed(format!(
                "it names a bad plugin: {:?}",
                bad.name
            )));
        }
        Ok(feed)
    }

    /// The entry that names `name` at `version`: a `disable` one before a
    /// `warn` one.
    pub fn find(&self, name: &str, version: &Version) -> Option<&Entry> {
        let mut hits = (self.entries.iter()).filter(|e| e.name == name && e.matches(version));
        let first = hits.next()?;
        if first.action == Action::Disable {
            return Some(first);
        }
        Some(hits.find(|e| e.action == Action::Disable).unwrap_or(first))
    }
}

/// What [`Revocations::offer`] did with a fetched feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offered {
    /// It is the feed in force now.
    Taken,
    /// It has the `seq` of the feed in force, which stays.
    Same,
    /// It was not taken; the feed in force stays.
    Refused(Refused),
}

/// The feed and its signature as `<home>/plugins/revoked.json` keeps them.
#[derive(Serialize, Deserialize)]
struct Kept {
    feed: String,
    sig: String,
}

/// The feed in force, and why the last fetched one was refused.
#[derive(Debug, Default)]
pub struct Revocations {
    feed: Option<Feed>,
    refused: Option<Refused>,
    /// Where the accepted feed is kept. None in tests with no home.
    kept_at: Option<PathBuf>,
}

impl Revocations {
    /// The feed kept in `home`, when it still verifies with `keys`, else
    /// none. Blocking: it reads the file.
    pub fn load(home: Option<&Path>, keys: &Keys) -> Revocations {
        let kept_at = home.map(|h| super::lockfile::plugins_dir(h).join(KEPT));
        let feed = kept_at.as_deref().and_then(|p| read_kept(p, keys));
        Revocations {
            feed,
            refused: None,
            kept_at,
        }
    }

    /// Takes a fetched feed when it verifies and its `seq` is not lower
    /// than the one in force. Blocking: a taken feed is written to disk.
    pub fn offer(&mut self, bytes: &[u8], sig: &[u8], keys: &Keys) -> Offered {
        let feed = match Feed::verified(bytes, sig, keys) {
            Ok(feed) => feed,
            Err(why) => return self.refuse(why),
        };
        if let Some(kept) = &self.feed {
            if feed.seq < kept.seq {
                let (got, kept) = (feed.seq, kept.seq);
                return self.refuse(Refused::Older { got, kept });
            }
            if feed.seq == kept.seq {
                self.refused = None;
                return Offered::Same;
            }
        }
        if let Some(path) = &self.kept_at
            && let Err(e) = write_kept(path, bytes, sig)
        {
            tracing::warn!(error = %e, "the revocation feed could not be kept on disk");
        }
        self.feed = Some(feed);
        self.refused = None;
        Offered::Taken
    }

    fn refuse(&mut self, why: Refused) -> Offered {
        self.refused = Some(why.clone());
        Offered::Refused(why)
    }

    /// The feed in force.
    pub fn feed(&self) -> Option<&Feed> {
        self.feed.as_ref()
    }

    /// Why the last fetched feed was refused, until one is taken again.
    pub fn refused(&self) -> Option<&Refused> {
        self.refused.as_ref()
    }

    /// Whether the feed in force is past its `expires` at `now_s` (Unix
    /// seconds).
    pub fn stale_at(&self, now_s: u64) -> bool {
        (self.feed.as_ref())
            .and_then(|f| unix(&f.expires))
            .is_some_and(|expires| now_s >= expires)
    }

    /// Whether the feed in force is past its `expires` now.
    pub fn stale(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.stale_at(now)
    }

    /// The entry of the feed in force that names `name` at `version`.
    pub fn find(&self, name: &str, version: &Version) -> Option<&Entry> {
        self.feed.as_ref()?.find(name, version)
    }
}

/// The kept feed at `path`, if it is there and still verifies.
fn read_kept(path: &Path, keys: &Keys) -> Option<Feed> {
    let text = std::fs::read(path).ok()?;
    let kept: Kept = serde_json::from_slice(&text).ok()?;
    match Feed::verified(kept.feed.as_bytes(), kept.sig.as_bytes(), keys) {
        Ok(feed) => Some(feed),
        Err(why) => {
            tracing::warn!(error = %why, "the kept revocation feed no longer verifies");
            None
        }
    }
}

/// Keeps a taken feed and its signature in one file, replaced whole.
fn write_kept(path: &Path, bytes: &[u8], sig: &[u8]) -> std::io::Result<()> {
    let text = |b: &[u8]| String::from_utf8(b.to_vec()).map_err(std::io::Error::other);
    let kept = Kept {
        feed: text(bytes)?,
        sig: text(sig)?,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut out = serde_json::to_vec(&kept).map_err(std::io::Error::other)?;
    out.push(b'\n');
    h7_store::atomic::write(path, &out)
}

/// A time such as `2026-12-30T06:17:00Z`, as Unix seconds. None for any
/// other text.
pub fn unix(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let marks = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'Z'),
    ];
    if b.len() != 20 || marks.iter().any(|&(i, c)| b[i] != c) {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<u64> {
        let s = text.get(from..to)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // Days since 1970-01-01, by Howard Hinnant's days_from_civil: the
    // year starts in March, so a leap day ends it.
    let (y, m) = if mo <= 2 {
        (y.checked_sub(1)?, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    Some(days * 86_400 + h * 3_600 + mi * 60 + s)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    /// A signing key the returned keys trust for the index.
    fn signer() -> (Ed25519KeyPair, Keys) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public = keys::to_hex(key.public_key().as_ref());
        let keys = Keys::parse(&format!(
            "[[key]]\nid = \"ci\"\npublic = \"{public}\"\ntiers = [\"community\"]\nindex = true\n"
        ))
        .unwrap();
        (key, keys)
    }

    /// A feed with `seq` and `entries`, expiring at `expires`, and its
    /// signature by `key`.
    fn feed(
        key: &Ed25519KeyPair,
        seq: u64,
        expires: &str,
        entries: serde_json::Value,
    ) -> (Vec<u8>, Vec<u8>) {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "format": 1, "seq": seq, "published": "2026-12-30T06:17:00Z",
            "expires": expires, "entries": entries,
        }))
        .unwrap();
        let mut message = CONTEXT.to_vec();
        message.extend_from_slice(&bytes);
        let sig = serde_json::json!({ "key": "ci", "signature": keys::to_hex(key.sign(&message).as_ref()) });
        (bytes, serde_json::to_vec(&sig).unwrap())
    }

    fn notes() -> serde_json::Value {
        serde_json::json!([
            { "name": "notes", "versions": ">=1.0.0, <1.2.3", "floor": "1.2.3",
              "reason": "sends note text away", "action": "disable", "since": "2026-12-30" },
            { "name": "todo", "versions": "<2.0.0", "reason": "slow\nstart",
              "action": "warn", "since": "2026-12-30" },
        ])
    }

    const LATER: &str = "2099-01-01T00:00:00Z";

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn a_range_and_a_floor_match_as_the_registry_wrote_them() {
        let (key, keys) = signer();
        let (bytes, sig) = feed(&key, 8, LATER, notes());
        let feed = Feed::verified(&bytes, &sig, &keys).unwrap();
        let hit = feed.find("notes", &v("1.2.0")).unwrap();
        assert_eq!(hit.action, Action::Disable);
        assert_eq!(hit.floor, Some(v("1.2.3")));
        assert_eq!(
            hit.next_step(),
            "update to 1.2.3 or newer: /plugin update notes"
        );
        assert!(
            feed.find("notes", &v("1.2.3")).is_none(),
            "the floor is safe"
        );
        assert!(feed.find("notes", &v("0.9.0")).is_none());
        assert!(
            feed.find("notes", &v("1.1.0-rc.1")).is_none(),
            "plain semver, as revoke.py reads it: no pre-release"
        );
        let warn = feed.find("todo", &v("1.0.0")).unwrap();
        assert_eq!(warn.action, Action::Warn);
        assert_eq!(warn.reason, "slow\\nstart", "the reason stays one line");
        assert!(warn.next_step().contains("/plugin remove todo"));
        assert_eq!(
            hit.dev_next_step(),
            "load a fixed version (1.2.3 or newer) of the folder: /plugin reload notes"
        );
    }

    #[test]
    fn a_disable_entry_wins_over_a_warn_entry_for_the_same_version() {
        let (key, keys) = signer();
        let entries = serde_json::json!([
            { "name": "a", "versions": "<2.0.0", "reason": "w", "action": "warn" },
            { "name": "a", "versions": "=1.0.0", "reason": "d", "action": "disable" },
        ]);
        let (bytes, sig) = feed(&key, 1, LATER, entries);
        let feed = Feed::verified(&bytes, &sig, &keys).unwrap();
        assert_eq!(feed.find("a", &v("1.0.0")).unwrap().reason, "d");
        assert_eq!(feed.find("a", &v("1.5.0")).unwrap().reason, "w");
    }

    #[test]
    fn a_bad_signature_is_refused_and_the_feed_in_force_stays() {
        let (key, keys) = signer();
        let mut r = Revocations::default();
        let (bytes, sig) = feed(&key, 8, LATER, notes());
        assert_eq!(r.offer(&bytes, &sig, &keys), Offered::Taken);
        let (mut other, sig2) = feed(&key, 9, LATER, serde_json::json!([]));
        other.push(b' ');
        let got = r.offer(&other, &sig2, &keys);
        assert_eq!(got, Offered::Refused(Refused::Unsigned(Unsigned::Mismatch)));
        assert_eq!(r.feed().unwrap().seq, 8);
        assert!(r.refused().is_some());
        // An index signature never passes for a feed.
        let mut message = super::super::index::INDEX_CONTEXT.to_vec();
        message.extend_from_slice(&bytes);
        let index_sig = serde_json::json!({ "key": "ci", "signature": keys::to_hex(key.sign(&message).as_ref()) });
        let got = r.offer(&bytes, &serde_json::to_vec(&index_sig).unwrap(), &keys);
        assert!(matches!(got, Offered::Refused(_)), "{got:?}");
        // A feed that verifies again clears the report.
        assert_eq!(r.offer(&bytes, &sig, &keys), Offered::Same);
        assert!(r.refused().is_none());
    }

    #[test]
    fn a_key_that_may_not_sign_the_index_is_refused() {
        let (key, _) = signer();
        let public = keys::to_hex(key.public_key().as_ref());
        let keys = Keys::parse(&format!(
            "[[key]]\nid = \"ci\"\npublic = \"{public}\"\ntiers = [\"community\"]\n"
        ))
        .unwrap();
        let (bytes, sig) = feed(&key, 1, LATER, notes());
        assert_eq!(
            Feed::verified(&bytes, &sig, &keys).unwrap_err(),
            Refused::Unsigned(Unsigned::NotIndex("ci".into()))
        );
    }

    #[test]
    fn a_lower_seq_is_refused_and_a_higher_one_is_taken() {
        let (key, keys) = signer();
        let mut r = Revocations::default();
        let (b8, s8) = feed(&key, 8, LATER, notes());
        let (b7, s7) = feed(&key, 7, LATER, serde_json::json!([]));
        let (b9, s9) = feed(&key, 9, LATER, serde_json::json!([]));
        assert_eq!(r.offer(&b8, &s8, &keys), Offered::Taken);
        assert_eq!(
            r.offer(&b7, &s7, &keys),
            Offered::Refused(Refused::Older { got: 7, kept: 8 })
        );
        assert!(
            r.find("notes", &v("1.0.0")).is_some(),
            "seq 8 stays in force"
        );
        assert_eq!(r.offer(&b9, &s9, &keys), Offered::Taken);
        assert!(r.find("notes", &v("1.0.0")).is_none());
    }

    #[test]
    fn an_expired_feed_stays_in_force_and_is_stale() {
        let (key, keys) = signer();
        let mut r = Revocations::default();
        let (bytes, sig) = feed(&key, 1, "2027-01-06T06:17:00Z", notes());
        assert_eq!(r.offer(&bytes, &sig, &keys), Offered::Taken);
        let expires = unix("2027-01-06T06:17:00Z").unwrap();
        assert!(!r.stale_at(expires - 1));
        assert!(r.stale_at(expires));
        assert!(r.find("notes", &v("1.0.0")).is_some());
        assert!(
            !Revocations::default().stale_at(u64::MAX),
            "no feed is not stale"
        );
    }

    #[test]
    fn the_taken_feed_is_kept_across_a_restart_and_keeps_its_seq() {
        let home = tempfile::tempdir().unwrap();
        let (key, keys) = signer();
        let (b8, s8) = feed(&key, 8, LATER, notes());
        let mut r = Revocations::load(Some(home.path()), &keys);
        assert!(r.feed().is_none());
        assert_eq!(r.offer(&b8, &s8, &keys), Offered::Taken);
        let mut again = Revocations::load(Some(home.path()), &keys);
        assert_eq!(again.feed().unwrap().seq, 8);
        let (b7, s7) = feed(&key, 7, LATER, serde_json::json!([]));
        assert!(matches!(again.offer(&b7, &s7, &keys), Offered::Refused(_)));
        // Kept by another key's feed: it no longer verifies, so none.
        let other = Keys::parse(&format!(
            "[[key]]\nid = \"ci\"\npublic = \"{}\"\nindex = true\n",
            "11".repeat(32)
        ))
        .unwrap();
        assert!(
            Revocations::load(Some(home.path()), &other)
                .feed()
                .is_none()
        );
    }

    #[test]
    fn a_feed_of_another_format_or_a_bad_time_is_refused() {
        let (key, keys) = signer();
        let sign = |value: serde_json::Value| {
            let bytes = serde_json::to_vec(&value).unwrap();
            let mut message = CONTEXT.to_vec();
            message.extend_from_slice(&bytes);
            let sig = serde_json::json!({ "key": "ci", "signature": keys::to_hex(key.sign(&message).as_ref()) });
            (bytes, serde_json::to_vec(&sig).unwrap())
        };
        let (b, s) =
            sign(serde_json::json!({ "format": 2, "seq": 1, "published": "", "expires": LATER }));
        assert_eq!(
            Feed::verified(&b, &s, &keys).unwrap_err(),
            Refused::Format(2)
        );
        let (b, s) =
            sign(serde_json::json!({ "format": 1, "seq": 1, "published": "", "expires": "soon" }));
        assert!(matches!(
            Feed::verified(&b, &s, &keys),
            Err(Refused::Malformed(_))
        ));
        let bad = serde_json::json!([{ "name": "Bad Name", "versions": "*", "reason": "r", "action": "warn" }]);
        let (b, s) = feed(&key, 1, LATER, bad);
        assert!(matches!(
            Feed::verified(&b, &s, &keys),
            Err(Refused::Malformed(_))
        ));
        let bad = serde_json::json!([{ "name": "a", "versions": "*", "reason": "r", "action": "delete" }]);
        let (b, s) = feed(&key, 1, LATER, bad);
        assert!(matches!(
            Feed::verified(&b, &s, &keys),
            Err(Refused::Malformed(_))
        ));
    }

    #[test]
    fn times_read_as_unix_seconds() {
        assert_eq!(unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(unix("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(unix("2026-12-30T06:17:00Z"), Some(1_798_611_420));
        for bad in [
            "",
            "2026-12-30",
            "2026-12-30T06:17:00",
            "2026-13-01T00:00:00Z",
            "+026-12-30T06:17:00Z",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(unix(bad), None, "{bad}");
        }
    }
}
