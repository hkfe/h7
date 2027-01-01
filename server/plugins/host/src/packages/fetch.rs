//! Where the registry comes from, and the check every build passes
//! (decision 13): its hash, then its ed25519 signature, then that the key
//! may sign the tier it claims. Signature failures read
//! `h7/registry_signature: ...`. Ported from 0.5's `server/h7-server/src/pkg/engine.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use h7_errors::{Code, codes};
use semver::Version;
use sha2::{Digest, Sha256};

use super::index::Build;
use super::keys::{self, Keys};

/// Where H7 fetches the index from.
pub const INDEX_URL: &str = "https://h7.adam.lol/plugins/";

/// The code every refused index or build carries.
pub const SIGNATURE: Code = codes::REGISTRY_SIGNATURE;

/// The most one download may be.
const MAX_BYTES: u64 = 64 << 20;

/// How long one download may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Where the index and its builds come from.
pub trait Source: Send + Sync {
    /// The file at `rel` (`index.json`, `index.json.sig`,
    /// `builds/<sha256>.tar.gz`) under the index's root.
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    fn get(&self, rel: &str) -> Result<Vec<u8>, String>;
    /// Where it is, for the lockfile.
    fn describe(&self) -> String;
}

/// A path under the index's root that stays there: `/`-separated
/// segments, none empty, `.` or `..`, and no `\\`, `:` (a Windows drive
/// or a URL scheme), `?`, `#` or `%` (which a URL reads as a query, a
/// fragment or an escape).
fn inside(rel: &str) -> bool {
    !rel.contains(['\\', ':', '?', '#', '%'])
        && !rel
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
}

/// An index on the web, over HTTPS only.
pub struct Web {
    base: String,
}

impl Web {
    /// `base` is the index's root; a missing trailing `/` is added.
    pub fn new(base: &str) -> Web {
        let mut base = base.to_string();
        if !base.ends_with('/') {
            base.push('/');
        }
        Web { base }
    }
}

impl Source for Web {
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    fn get(&self, rel: &str) -> Result<Vec<u8>, String> {
        if !inside(rel) {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!("cannot fetch {rel}"));
        }
        let url = format!("{}{rel}", self.base);
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
        get_https(&url).map_err(|e| format!("cannot fetch {url}: {e}"))
    }

    fn describe(&self) -> String {
        self.base.clone()
    }
}

/// An index in a folder: a mirror, or the tests' fake one. It reads only
/// files under that folder.
pub struct Folder {
    dir: PathBuf,
}

impl Folder {
    pub fn new(dir: &Path) -> Folder {
        Folder {
            dir: dir.to_path_buf(),
        }
    }
}

impl Source for Folder {
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    fn get(&self, rel: &str) -> Result<Vec<u8>, String> {
        if !inside(rel) {
            // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
            return Err(format!("cannot fetch {rel}"));
        }
        let path = self.dir.join(rel);
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
        fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    }

    fn describe(&self) -> String {
        self.dir.display().to_string()
    }
}

/// The revocation feed's file under the index's root (plugin API v3
/// spec 17.4); its signature is `<FEED>.sig`.
pub const FEED: &str = "revoked.json";

/// The revocation feed and its signature, as `source` has them. The error
/// is why they could not be fetched: the last good feed stays in force.
// h7-lint: allow(plain-error) a Source's error is its reason; the feed reader keeps it as offline
pub fn feed(source: &dyn Source) -> Result<(Vec<u8>, Vec<u8>), String> {
    Ok((source.get(FEED)?, source.get(&format!("{FEED}.sig"))?))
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
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
) -> Result<(), String> {
    let refused = |why: String| format!("{SIGNATURE}: {name} {version} is refused: {why}");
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

/// HTTPS only, at most 64 MiB, 60 s; rustls on ring, and the proxy from
/// the environment (ALL_PROXY, HTTPS_PROXY; SOCKS too), as 0.5's
/// `toolchain::download` (server/h7-server/src/toolchain.rs) does.
// h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
fn get_https(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
        return Err(format!("{url}: only https is allowed"));
    }
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crypto())
        .build();
    let config = ureq::config::Config::builder()
        .https_only(true)
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("h7/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    (response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec())
    // h7-lint: allow(plain-error) ported 0.5 registry code: the text is the reason; the installer (Task 15) codes it
    .map_err(|e| e.to_string())
}

/// The TLS library's cryptography, chosen once (0.5's `net::crypto`).
/// rustls deprecates ring's provider for lacking post-quantum key
/// exchange; aws-lc-rs has it but needs a heavier C toolchain on every
/// platform H7 builds for.
#[allow(deprecated)]
fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Paths that would leave the index's root, on any system or as a URL.
    const OUTSIDE: [&str; 14] = [
        "../index.json",
        "builds//x",
        "",
        "/etc/passwd",
        "./index.json",
        "builds/./x",
        "C:/Windows/win.ini",
        "C:",
        r"..\..\x",
        r"builds\x",
        "index.json?x=1",
        "index.json#x",
        "%2e%2e/index.json",
        "https://elsewhere.invalid/index.json",
    ];

    #[test]
    fn the_web_refuses_plain_http_and_paths_outside_the_index_without_a_request() {
        let err = Web::new("http://example.invalid").get("index.json");
        assert!(err.unwrap_err().contains("only https is allowed"));
        let web = Web::new("https://example.invalid/plugins");
        assert_eq!(web.describe(), "https://example.invalid/plugins/");
        for rel in OUTSIDE {
            assert_eq!(web.get(rel).unwrap_err(), format!("cannot fetch {rel}"));
        }
    }

    #[test]
    fn a_folder_reads_only_under_itself() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("builds")).unwrap();
        fs::write(dir.path().join("builds").join("a.tar.gz"), b"x").unwrap();
        let folder = Folder::new(dir.path());
        assert_eq!(folder.get("builds/a.tar.gz").unwrap(), b"x");
        for rel in OUTSIDE {
            assert_eq!(folder.get(rel).unwrap_err(), format!("cannot fetch {rel}"));
        }
        // What the index names is still fetched.
        assert!(inside("index.json.sig"));
        assert!(inside(&format!("builds/{}.tar.gz", "a".repeat(64))));
        assert!(
            folder
                .get("builds/missing")
                .unwrap_err()
                .contains("cannot read")
        );
    }

    #[test]
    fn the_signature_code_is_the_registry_one() {
        assert_eq!(SIGNATURE.to_string(), "h7/registry_signature");
    }
}
