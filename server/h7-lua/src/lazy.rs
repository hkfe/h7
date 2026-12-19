//! Lazy plugins: a schema-2 plugin with `[load] lazy = true` does not load
//! at start. Until it does, H7 lists the commands and keys its manifest
//! declares as if they were there, and listens for the events it names.
//! The first of these (a declared command or key, an event in
//! `load.events`, a session opening in a folder whose root matches
//! `load.files`, or `h7.require`) loads it into the running runtime, under
//! its own load budget, and then the command, key or event goes on to it.

use std::fs;
use std::path::Path;

use h7_manifest::Manifest;

/// The most entries of one folder a `load.files` pattern looks at.
const MAX_ENTRIES: usize = 2000;

/// Whether `pattern` (`*` any run of characters but `/`, `?` one) matches
/// the whole of `name`.
pub(crate) fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // The classic two-pointer match with one star to go back to.
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == '*' {
        i += 1;
    }
    i == p.len()
}

/// Whether something at `root` matches `pattern`, a path relative to it
/// whose parts may hold `*` and `?` (`**` counts as `*`). Matching is
/// case-sensitive, as on Linux; a pattern never leaves `root`.
pub(crate) fn matches_at(root: &Path, pattern: &str) -> bool {
    let parts: Vec<&str> = (pattern.split(['/', '\\']))
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return false;
    }
    walk(root, &parts)
}

fn walk(dir: &Path, parts: &[&str]) -> bool {
    let Some((first, rest)) = parts.split_first() else {
        return true;
    };
    if !first.contains(['*', '?']) {
        let next = dir.join(first);
        return match rest.is_empty() {
            true => next.symlink_metadata().is_ok(),
            false => next.is_dir() && walk(&next, rest),
        };
    }
    let pattern = first.replace("**", "*");
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten().take(MAX_ENTRIES) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !glob(&pattern, name) {
            continue;
        }
        if rest.is_empty() {
            return true;
        }
        let path = entry.path();
        if path.is_dir() && walk(&path, rest) {
            return true;
        }
    }
    false
}

/// Whether a session opening in `root` loads plugin `m`: one of its
/// `load.files` patterns matches there.
pub(crate) fn opens_at(m: &Manifest, root: &Path) -> bool {
    m.load.files.iter().any(|p| matches_at(root, p))
}

/// Whether event `kind` (or its other name, `alias`) loads plugin `m`.
pub(crate) fn hears(m: &Manifest, kind: &str, alias: Option<&str>) -> bool {
    (m.load.events.iter()).any(|e| e == kind || Some(e.as_str()) == alias)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn globs_match_whole_names() {
        assert!(glob("*.rs", "main.rs"));
        assert!(glob("Cargo.toml", "Cargo.toml"));
        assert!(glob("?at", "cat"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXXbYc"));
        assert!(!glob("*.rs", "main.rsx"));
        assert!(!glob("cat", "cats"));
        assert!(!glob("a*b", "acd"));
    }

    #[test]
    fn patterns_look_in_the_folder_and_below() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src").join("main.rs"), "").unwrap();
        assert!(matches_at(dir.path(), "Cargo.toml"));
        assert!(matches_at(dir.path(), "*.toml"));
        assert!(matches_at(dir.path(), "src/*.rs"));
        assert!(matches_at(dir.path(), "**/main.rs"));
        assert!(!matches_at(dir.path(), "package.json"));
        assert!(!matches_at(dir.path(), "*.json"));
        assert!(!matches_at(dir.path(), "src/*.ts"));
        assert!(!matches_at(dir.path(), "../*"));
        assert!(!matches_at(dir.path(), ""));
    }
}
