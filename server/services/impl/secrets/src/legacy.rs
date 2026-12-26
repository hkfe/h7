//! A guard for the 0.5 vault file. 0.5 kept plugin secrets in the same
//! `secrets.toml` as `[plugins.<plugin>] key = "value"`. The Warden's
//! vault reads only `[secrets]`, so rewriting such a file would drop them.
//! A write is refused while the file holds anything outside `[secrets]`.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use zeroize::Zeroizing;

/// Why a write was refused.
pub(crate) const FOREIGN: &str =
    "secrets.toml has entries outside [secrets] (0.5 plugin secrets?); the 0.5 import moves them";

/// Whether the file at `path` holds a table other than `[secrets]` or a
/// key before any table. A missing file holds nothing. The bytes are
/// read into a zeroed buffer and never quoted.
pub(crate) fn has_foreign(path: &Path, max: usize) -> io::Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut bytes = Zeroizing::new(Vec::new());
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(foreign_in(&bytes))
}

/// The line scan behind [`has_foreign`]. Conservative: a line it cannot
/// place (a multi-line string, say) may count as foreign, which only
/// blocks a write.
pub(crate) fn foreign_in(bytes: &[u8]) -> bool {
    let mut in_secrets = false;
    for line in bytes.split(|b| *b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        if line.starts_with(b"[") {
            if !is_secrets_header(line) {
                return true;
            }
            in_secrets = true;
        } else if !in_secrets {
            return true;
        }
    }
    false
}

/// `[secrets]`, spaces inside the brackets and a trailing comment allowed.
fn is_secrets_header(line: &[u8]) -> bool {
    let Some(inner) = line.strip_prefix(b"[") else {
        return false;
    };
    let Some(end) = inner.iter().position(|b| *b == b']') else {
        return false;
    };
    let (name, after) = inner.split_at(end);
    let after = after.get(1..).unwrap_or_default().trim_ascii();
    name.trim_ascii() == b"secrets" && (after.is_empty() || after.starts_with(b"#"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_files_pass() {
        assert!(!foreign_in(b""));
        assert!(!foreign_in(b"[secrets]\n"));
        assert!(!foreign_in(b"# note\n\n[secrets]\r\n\"A\" = \"fake\"\r\nB = \"x\"\n"));
        assert!(!foreign_in(b"[ secrets ] # mine\nA = \"fake\"\n"));
        assert!(!foreign_in(b"  [secrets]\n  A = \"fake\"\n"));
    }

    #[test]
    fn plugin_tables_are_foreign() {
        assert!(foreign_in(b"[plugins.w]\nkey = \"fake\"\n"));
        assert!(foreign_in(b"[secrets]\nA = \"fake\"\n[plugins.w]\nkey = \"fake\"\n"));
        assert!(foreign_in(b"[[secrets]]\n"));
        assert!(foreign_in(b"[secrets.more]\n"));
        assert!(foreign_in(b"[secrets] extra\n"));
    }

    #[test]
    fn top_level_keys_are_foreign() {
        assert!(foreign_in(b"A = \"fake\"\n[secrets]\n"));
        assert!(foreign_in(b"plugins = { w = { key = \"fake\" } }\n"));
    }
}
