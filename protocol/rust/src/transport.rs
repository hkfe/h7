//! Where the server listens. Both sides derive it from the H7 home the same
//! way, whether `H7_HOME` is set or not:
//!
//! - Windows: the named pipe `\\.\pipe\h7-<hash>`, `<hash>` being the first
//!   12 hex characters of the SHA-256 of the home's canonical path,
//!   lowercased.
//! - Unix: the socket `<home>/h7.sock`.
//!
//! The name can be guessed, and on Windows any local user can create a
//! pipe of that name before the server does. So a client checks whom it
//! reached: it sends a random `nonce` in `hello`, and the server answers
//! with [`proof`] of the home's [`server_key`], a secret only the home's
//! owner can read.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// H7's folder: `$H7_HOME` if set and not empty, otherwise `~/.h7`.
pub fn resolve_home() -> PathBuf {
    std::env::var_os("H7_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".h7"))
}

/// Creates `home` if needed (on Unix, for its owner only) and returns its
/// canonical path: symlinks resolved, and on Windows without the `\\?\`
/// prefix (`C:\Users\me\.h7`, `\\server\share\h7`).
pub fn canonical_home(home: &Path) -> io::Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(home)?;
    Ok(strip_verbatim(fs::canonicalize(home)?))
}

/// The address to listen on or connect to for a canonical home.
pub fn endpoint(canonical_home: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(pipe_name(&canonical_home.to_string_lossy()))
    } else {
        canonical_home.join("h7.sock")
    }
}

/// The file in the home that holds the server key.
pub const KEY_FILE: &str = "server-key";

/// The home's server key (64 hex characters): read from [`KEY_FILE`], or
/// made the first time, by whichever of the server and a client comes
/// first. On Unix the file is readable by its owner only; on Windows it
/// takes the home's permissions (the user's profile by default).
pub fn server_key(canonical_home: &Path) -> io::Result<String> {
    let path = canonical_home.join(KEY_FILE);
    if !path.exists() {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        let tmp = canonical_home.join(format!("{KEY_FILE}.{}.tmp", std::process::id()));
        write_private(&tmp, &hex(&bytes))?;
        // A link appears whole and fails if another made the key first.
        let linked = fs::hard_link(&tmp, &path);
        let _ = fs::remove_file(&tmp);
        match linked {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let key = fs::read_to_string(&path)?.trim().to_string();
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a server key; delete it", path.display()),
        ));
    }
    Ok(key)
}

/// A fresh `nonce` for a `hello`: 32 random hex characters.
pub fn nonce() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex(&bytes))
}

/// What a server answers to a client's `nonce`: the SHA-256, in hex, of
/// `h7-server-proof`, the key and the nonce, each followed by a newline.
pub fn proof(key: &str, nonce: &str) -> String {
    hex(&Sha256::digest(
        format!("h7-server-proof\n{key}\n{nonce}\n").as_bytes(),
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)
}

/// `\\.\pipe\h7-<hash>` for a canonical home path.
pub fn pipe_name(canonical_home: &str) -> String {
    let digest = Sha256::digest(canonical_home.to_lowercase().as_bytes());
    format!(r"\\.\pipe\h7-{}", &hex(&digest)[..12])
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_name_hashes_the_lowercased_path() {
        // sha256("c:\users\me\.h7") starts with c48c9deae24f.
        let name = pipe_name(r"C:\Users\me\.h7");
        assert_eq!(name, r"\\.\pipe\h7-c48c9deae24f");
        assert_ne!(name, pipe_name(r"C:\Users\me\.h8"));
    }

    #[test]
    fn verbatim_prefixes_are_removed() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\Users\me")),
            PathBuf::from(r"C:\Users\me")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share\h7")),
            PathBuf::from(r"\\srv\share\h7")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/home/me/.h7")),
            PathBuf::from("/home/me/.h7")
        );
    }

    #[test]
    fn the_endpoint_comes_from_the_canonical_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = canonical_home(&dir.path().join("h7")).unwrap();
        assert!(home.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&home).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "only the owner may use the home");
        }
        let endpoint = endpoint(&home);
        if cfg!(windows) {
            assert!(!home.to_string_lossy().starts_with(r"\\?\"));
            assert_eq!(endpoint, PathBuf::from(pipe_name(&home.to_string_lossy())));
        } else {
            assert_eq!(endpoint, home.join("h7.sock"));
        }
    }

    #[test]
    fn the_server_key_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let home = canonical_home(&dir.path().join("h7")).unwrap();
        let key = server_key(&home).unwrap();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(server_key(&home).unwrap(), key);
        assert_eq!(fs::read_to_string(home.join(KEY_FILE)).unwrap(), key);
        // Nothing else is left in the home.
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(home.join(KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the owner may read the key");
        }
        let other = canonical_home(&dir.path().join("h8")).unwrap();
        assert_ne!(server_key(&other).unwrap(), key);
    }

    #[test]
    fn the_proof_hashes_the_key_and_the_nonce() {
        // sha256("h7-server-proof\nk\nn\n"); the TUI checks the same
        // value (clients/tui/test/connection.test.ts).
        assert_eq!(
            proof("k", "n"),
            "eeb742228baf2de9ddb5f27076ff202201ac1deb482573362256b0fd7bba1ed3"
        );
        assert_ne!(proof("k", "n"), proof("k", "m"));
        assert_ne!(proof("k", "n"), proof("j", "n"));
    }
}
