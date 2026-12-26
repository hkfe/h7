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
/// read into one zeroed buffer (no reallocation) and never quoted.
pub(crate) fn has_foreign(path: &Path, max: usize) -> io::Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    // Allocate once, so `read_to_end` never reallocates and leaves a freed
    // copy of the secret bytes behind: room for the file plus one byte to
    // see EOF, capped at the read limit.
    let len = file.metadata().map(|m| m.len()).unwrap_or(limit).min(limit);
    let cap = usize::try_from(len).unwrap_or(max).saturating_add(1);
    let mut bytes = Zeroizing::new(Vec::with_capacity(cap));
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
        assert!(!foreign_in(
            b"# note\n\n[secrets]\r\n\"A\" = \"fake\"\r\nB = \"x\"\n"
        ));
        assert!(!foreign_in(b"[ secrets ] # mine\nA = \"fake\"\n"));
        assert!(!foreign_in(b"  [secrets]\n  A = \"fake\"\n"));
    }

    #[test]
    fn plugin_tables_are_foreign() {
        assert!(foreign_in(b"[plugins.w]\nkey = \"fake\"\n"));
        assert!(foreign_in(
            b"[secrets]\nA = \"fake\"\n[plugins.w]\nkey = \"fake\"\n"
        ));
        assert!(foreign_in(b"[[secrets]]\n"));
        assert!(foreign_in(b"[secrets.more]\n"));
        assert!(foreign_in(b"[secrets] extra\n"));
    }

    #[test]
    fn top_level_keys_are_foreign() {
        assert!(foreign_in(b"A = \"fake\"\n[secrets]\n"));
        assert!(foreign_in(b"plugins = { w = { key = \"fake\" } }\n"));
    }

    fn temp_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "h7-svc-secrets-legacy-{tag}-{}",
            std::process::id()
        ));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn has_foreign_reads_the_file_once_within_the_limit() {
        let missing =
            std::env::temp_dir().join(format!("h7-svc-secrets-legacy-none-{}", std::process::id()));
        assert!(!has_foreign(&missing, 1024).unwrap());
        let own = temp_file("own", b"[secrets]\nA = \"fake-own\"\n");
        assert!(!has_foreign(&own, 1024).unwrap());
        let foreign = temp_file(
            "foreign",
            b"[secrets]\nA = \"fake-a\"\n[plugins.w]\nkey = \"fake-k\"\n",
        );
        assert!(has_foreign(&foreign, 1024).unwrap());
        // Past the limit only `max + 1` bytes are read: a foreign table
        // after the limit is not seen, and the read never fails on size.
        let long = temp_file("long", b"[secrets]\nA = \"fake-long\"\n[plugins.w]\n");
        assert!(!has_foreign(&long, 10).unwrap());
        for p in [own, foreign, long] {
            std::fs::remove_file(p).unwrap();
        }
    }
}
