//! Where the server listens. Both sides derive it from the H7 home the same
//! way, whether `H7_HOME` is set or not:
//!
//! - Windows: the named pipe `\\.\pipe\h7-<hash>`, `<hash>` being the first
//!   12 hex characters of the SHA-256 of the home's canonical path,
//!   lowercased.
//! - Unix: the socket `<home>/h7.sock`.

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

/// Creates `home` if needed and returns its canonical path: symlinks
/// resolved, and on Windows without the `\\?\` prefix (`C:\Users\me\.h7`,
/// `\\server\share\h7`).
pub fn canonical_home(home: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(home)?;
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

/// `\\.\pipe\h7-<hash>` for a canonical home path.
pub fn pipe_name(canonical_home: &str) -> String {
    let digest = Sha256::digest(canonical_home.to_lowercase().as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!(r"\\.\pipe\h7-{}", &hex[..12])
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
        let endpoint = endpoint(&home);
        if cfg!(windows) {
            assert!(!home.to_string_lossy().starts_with(r"\\?\"));
            assert_eq!(endpoint, PathBuf::from(pipe_name(&home.to_string_lossy())));
        } else {
            assert_eq!(endpoint, home.join("h7.sock"));
        }
    }
}
