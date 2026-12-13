//! Ignore globs for the watcher. `*` is any run of characters except `/`, `?` is one byte
//! except `/`, and `**` is any number of whole path components. A pattern without `/` matches
//! any single component (`target` ignores every `target` directory and everything inside it). A
//! pattern with `/` matches the path relative to the watched root, `/`-separated, from its start;
//! a match on a directory covers what is inside it. Patterns are short (the plugin API caps them
//! at 256 bytes and 32 patterns), so the plain recursive match is fast enough.

use std::path::Path;

pub(crate) fn matches(pattern: &str, relative: &str) -> bool {
    if !pattern.contains('/') {
        return relative
            .split('/')
            .any(|component| component_matches(pattern.as_bytes(), component.as_bytes()));
    }
    let pattern: Vec<&str> = pattern.trim_matches('/').split('/').collect();
    let path: Vec<&str> = relative.split('/').collect();
    (1..=path.len()).any(|n| path_matches(&pattern, &path[..n]))
}

/// `relative` is a path below the watched root.
pub(crate) fn ignored(patterns: &[String], relative: &Path) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let joined = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    patterns.iter().any(|p| matches(p, &joined))
}

fn path_matches(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| path_matches(rest, &path[skip..])),
        Some((first, rest)) => path.split_first().is_some_and(|(head, tail)| {
            component_matches(first.as_bytes(), head.as_bytes()) && path_matches(rest, tail)
        }),
    }
}

fn component_matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|skip| component_matches(rest, &text[skip..])),
        Some((b'?', rest)) => !text.is_empty() && component_matches(rest, &text[1..]),
        Some((c, rest)) => text.first() == Some(c) && component_matches(rest, &text[1..]),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn bare_names_match_any_component() {
        assert!(matches(".git", ".git"));
        assert!(matches(".git", ".git/objects/ab"));
        assert!(matches("target", "crates/x/target/debug/foo"));
        assert!(!matches("target", "targets/x"));
        assert!(matches("*.log", "logs/today.log"));
        assert!(matches("?.tmp", "a.tmp") && !matches("?.tmp", "ab.tmp"));
        assert!(!matches("*.log", "logs/today.log.gz"));
    }

    #[test]
    fn patterns_with_a_slash_match_from_the_root() {
        assert!(matches("build/out", "build/out"));
        assert!(matches("build/out", "build/out/x.o")); // inside an ignored directory
        assert!(!matches("build/out", "src/build/out"));
        assert!(matches("**/node_modules", "a/b/node_modules/c"));
        assert!(matches("docs/**/*.png", "docs/a/b/c.png"));
        assert!(matches("docs/**/*.png", "docs/c.png"));
        assert!(!matches("docs/*.png", "docs/a/c.png"));
        assert!(matches("/build", "build/x")); // a leading slash means the same
    }

    #[test]
    fn ignored_takes_os_paths() {
        let patterns = vec![".git".to_owned(), "target".to_owned()];
        assert!(ignored(&patterns, &Path::new(".git").join("HEAD")));
        assert!(ignored(&patterns, &Path::new("a").join("target").join("b")));
        assert!(!ignored(&patterns, &Path::new("src").join("main.rs")));
        assert!(!ignored(&[], Path::new("anything")));
    }
}
