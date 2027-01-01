//! Who this app is to h7-server: a client key in the home, paired with the
//! node, as the TUI does (clients/tui/src/connection/sdk/identity.ts and
//! `@h7/client/node` keyfile.ts, the same files and rules).
//!
//! The key's seed stays in this process: the page gets the public key, and
//! a signature of its link's own handshake transcript, never the seed.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};

use crate::error::OpenError;

/// The client name this app links as: `client/desktop` on the node.
pub const NAME: &str = "desktop";

/// The local owner's window pairs at I0, as the TUI's does
/// (LOCAL_ISOLATION): its threads may work in any folder it opens. The
/// server's own default is I1, where `threads.create` has no folder.
const ISOLATION: &str = "I0";

/// Every tool, and those that `*` leaves out: `/log`, and the server's stop and
/// a chat's account, which the gate asks the user about first (the TUI's
/// LOCAL_TOOLS).
const TOOLS: &str = "*,logs:read,server:stop,accounts:use";

/// How long `pair` may take before the app gives up on it.
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);

/// The key file: `<home>/identity/client/<name>.key`,
/// 32 raw seed bytes.
pub fn key_path(home: &Path) -> PathBuf {
    home.join("identity")
        .join("client")
        .join(format!("{NAME}.key"))
}

/// This app's key. No `Debug`: the seed must not reach a log.
pub struct Key(SigningKey);

impl Key {
    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn public_hex(&self) -> String {
        self.public().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.0.sign(msg).to_bytes()
    }
}

fn read_key(path: &Path) -> io::Result<Key> {
    let bytes = fs::read(path)?;
    let seed: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is {} bytes, a key is 32", path.display(), bytes.len()),
        )
    })?;
    Ok(Key(SigningKey::from_bytes(&seed)))
}

/// Reads the key, or makes one: a new random seed, written owner-only to a
/// private file and linked into place, so two windows starting at once see
/// no file or a whole one. A key file is never replaced.
pub fn ensure_key(home: &Path) -> io::Result<Key> {
    let path = key_path(home);
    match read_key(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        done => return done,
    }
    let dir = path.parent().unwrap_or(home);
    fs::create_dir_all(dir)?;
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| io::Error::other(e.to_string()))?;
    let tmp = dir.join(format!("{NAME}.key.tmp-{}", std::process::id()));
    let written = write_private(&tmp, &seed);
    seed.fill(0);
    written?;
    let linked = fs::hard_link(&tmp, &path);
    let _ = fs::remove_file(&tmp);
    if let Err(e) = linked
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    read_key(&path)
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Whether `<home>/clients.toml` has a `[[client]]` with this name and
/// this key: the server admits a key at its own name only. Read as TOML,
/// so an entry the user edited by hand (and narrowed) is found, and never
/// paired again with the defaults. One with every tool at I1, or without a
/// tool that `*` leaves out, is an older version's own pairing: it counts
/// as none, and is paired again.
pub fn is_paired(home: &Path, key_hex: &str) -> bool {
    let text = fs::read_to_string(home.join("clients.toml")).unwrap_or_default();
    let Some(table) = crate::wire::home::parse(&text) else {
        return false;
    };
    let Some(clients) = table.get("client").and_then(toml::Value::as_array) else {
        return false;
    };
    clients
        .iter()
        .filter_map(toml::Value::as_table)
        .find(|client| {
            crate::wire::home::text_of(Some(client), "name").as_deref() == Some(NAME)
                && crate::wire::home::text_of(Some(client), "key")
                    .is_some_and(|k| k.eq_ignore_ascii_case(key_hex))
        })
        .is_some_and(|client| !from_an_older_version(client))
}

/// Whether a pairing is what `pair` wrote before it asked for I0 (every
/// tool, at the server's default level) or for all of [`TOOLS`].
fn from_an_older_version(client: &toml::Table) -> bool {
    let tools: Vec<&str> = match client.get("tools") {
        Some(toml::Value::String(one)) => vec![one],
        Some(toml::Value::Array(names)) => names.iter().filter_map(toml::Value::as_str).collect(),
        _ => vec![],
    };
    let level = crate::wire::home::text_of(Some(client), "isolation");
    let at = |wanted: &str| {
        level
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(wanted))
    };
    let lacks = TOOLS.split(',').any(|tool| !tools.contains(&tool));
    tools.contains(&"*") && (level.is_none() || at("I1") || (at(ISOLATION) && lacks))
}

/// The node's own public key, as `<home>/identity/known.toml` lists it
/// (`[[key]]` of kind `node` whose petname is the node's name): the key
/// the server must prove it holds. `node` is `h7://<owner>/<node>`.
pub fn node_key(home: &Path, node: &str) -> io::Result<[u8; 32]> {
    let path = home.join("identity").join("known.toml");
    let text = fs::read_to_string(&path)?;
    let bad = |why: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {why}", path.display()),
        )
    };
    let table = crate::wire::home::parse(&text).ok_or_else(|| bad("not TOML"))?;
    let name = node.rsplit('/').next().unwrap_or_default();
    let keys = table.get("key").and_then(toml::Value::as_array);
    let entry = keys
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
        .find(|key| {
            crate::wire::home::text_of(Some(key), "kind").as_deref() == Some("node")
                && crate::wire::home::text_of(Some(key), "petname").as_deref() == Some(name)
        })
        .ok_or_else(|| bad(&format!("no node key named {name}")))?;
    let hex = crate::wire::home::text_of(Some(entry), "public").unwrap_or_default();
    unhex32(&hex).ok_or_else(|| bad("the node's public key is not 64 hex characters"))
}

fn unhex32(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        let pair = std::str::from_utf8(pair).ok()?;
        out[i] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// `<server> pair desktop <key> --tools <TOOLS> --isolation I0 --home <home>`, hidden, at most 30 s.
pub fn pair(server: &Path, home: &Path, key_hex: &str) -> Result<(), OpenError> {
    let mut command = Command::new(server);
    command
        .args(["pair", NAME, key_hex, "--tools", TOOLS])
        .args(["--isolation", ISOLATION, "--home"])
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    }
    let shown = server.display();
    let mut child = command
        .spawn()
        .map_err(|e| OpenError::failed(format!("cannot run {shown} pair: {e}")))?;
    let deadline = Instant::now() + PAIR_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let mut said = String::new();
                if let Some(mut err) = child.stderr.take() {
                    let _ = io::Read::read_to_string(&mut err, &mut said);
                }
                let tail: String = said.trim().chars().rev().take(4096).collect();
                let tail: String = tail.chars().rev().collect();
                return Err(OpenError::failed(format!(
                    "{shown} pair {NAME} failed ({status}): {tail}"
                )));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OpenError::failed(format!(
                    "{shown} pair {NAME} did not finish in {} s (is another server holding {}?)",
                    PAIR_TIMEOUT.as_secs(),
                    home.display()
                )));
            }
            Err(e) => {
                return Err(OpenError::failed(format!(
                    "cannot wait for {shown} pair: {e}"
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_key_is_made_once_and_kept() {
        let temp = tempfile::tempdir().unwrap();
        let first = ensure_key(temp.path()).unwrap();
        let again = ensure_key(temp.path()).unwrap();
        assert_eq!(first.public(), again.public());
        assert_eq!(fs::read(key_path(temp.path())).unwrap().len(), 32);
        // Nothing but the key is left behind.
        let names: Vec<_> = fs::read_dir(key_path(temp.path()).parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("desktop.key")]);
    }

    #[test]
    fn a_key_file_of_the_wrong_size_is_an_error_not_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let path = key_path(temp.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"short").unwrap();
        assert_eq!(
            ensure_key(temp.path()).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&path).unwrap(), b"short");
    }

    #[test]
    fn a_signature_verifies_with_the_public_key() {
        let temp = tempfile::tempdir().unwrap();
        let key = ensure_key(temp.path()).unwrap();
        let sig = ed25519_dalek::Signature::from_bytes(&key.sign(b"transcript"));
        let public = ed25519_dalek::VerifyingKey::from_bytes(&key.public()).unwrap();
        assert!(public.verify_strict(b"transcript", &sig).is_ok());
        assert_eq!(key.public_hex().len(), 64);
    }

    #[test]
    fn paired_means_this_name_with_this_key() {
        let temp = tempfile::tempdir().unwrap();
        let key = "ab".repeat(32);
        assert!(!is_paired(temp.path(), &key));
        let other = format!("[[client]]\nname = \"tui-1\"\nkey = \"{key}\"\n");
        fs::write(temp.path().join("clients.toml"), &other).unwrap();
        assert!(!is_paired(temp.path(), &key));
        let both = format!(
            "{other}\n[[client]]\nname = \"desktop\"\nkey = \"{}\"\n",
            key.to_uppercase()
        );
        fs::write(temp.path().join("clients.toml"), both).unwrap();
        assert!(is_paired(temp.path(), &key));
        assert!(!is_paired(temp.path(), &"cd".repeat(32)));
    }

    #[test]
    fn an_entry_edited_by_hand_is_still_paired() {
        let temp = tempfile::tempdir().unwrap();
        let key = "ab".repeat(32);
        for text in [
            format!(
                "[[client]]\nname = \"desktop\" # my mac\nkey = \"{key}\"\ntools = [\"threads:read\"]\n"
            ),
            format!("[[client]]\nname = 'desktop'\nkey = '{key}'\n"),
            format!(
                "[websocket]\nport = 1\n\n[[client]]\nkey = \"{key}\"\n  name   =   \"desktop\"\n"
            ),
        ] {
            fs::write(temp.path().join("clients.toml"), &text).unwrap();
            assert!(is_paired(temp.path(), &key), "{text}");
        }
        fs::write(temp.path().join("clients.toml"), "not [ toml").unwrap();
        assert!(!is_paired(temp.path(), &key));
    }

    #[test]
    fn a_pairing_of_an_older_version_is_made_again_and_a_narrowed_one_kept() {
        let temp = tempfile::tempdir().unwrap();
        let key = "ab".repeat(32);
        for (lines, paired) in [
            // What `h7-server pair` wrote for this app before it asked for I0.
            ("tools = \"*\"\nisolation = \"I1\"", false),
            ("tools = [\"*\", \"logs:read\"]\nisolation = \"i1\"", false),
            ("tools = \"*\"", false),
            // Before it asked for the tools that `*` leaves out.
            ("tools = \"*\"\nisolation = \"I0\"", false),
            (
                "tools = [\"*\", \"logs:read\", \"server:stop\"]\nisolation = \"I0\"",
                false,
            ),
            // What it writes now.
            (
                "tools = [\"*\", \"logs:read\", \"server:stop\", \"accounts:use\"]\nisolation = \"I0\"",
                true,
            ),
            // Narrowed by hand: the user's choice.
            ("tools = \"*\"\nisolation = \"I2\"", true),
            ("tools = [\"threads:read\"]\nisolation = \"I1\"", true),
        ] {
            let text = format!("[[client]]\nname = \"desktop\"\nkey = \"{key}\"\n{lines}\n");
            fs::write(temp.path().join("clients.toml"), &text).unwrap();
            assert_eq!(is_paired(temp.path(), &key), paired, "{lines}");
        }
    }

    #[test]
    fn the_node_key_is_the_keyrings_node_entry() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            node_key(temp.path(), "h7://ann/box").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let dir = temp.path().join("identity");
        fs::create_dir_all(&dir).unwrap();
        let text = format!(
            "[[key]]\npetname = \"box\"\nkind = \"client\"\npublic = \"{}\"\n\n\
             [[key]]\npetname = \"box\"\nkind = \"node\"\npublic = \"{}\"\n",
            "01".repeat(32),
            "0a".repeat(32)
        );
        fs::write(dir.join("known.toml"), text).unwrap();
        assert_eq!(node_key(temp.path(), "h7://ann/box").unwrap(), [10; 32]);
        assert!(node_key(temp.path(), "h7://ann/other").is_err());
    }
}
