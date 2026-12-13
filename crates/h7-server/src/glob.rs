//! Ignore globs for the watcher. `*` is any run of characters except `/`, `?` is one byte
//! except `/`, and `**` is any number of whole path components. A pattern without `/` matches
//! any single component (`target` ignores every `target` directory and everything inside it). A
//! pattern with `/` matches the path relative to the watched root, `/`-separated, from its start;
//! a match on a directory covers what is inside it. Matching runs on the notify thread for every
//! event, so it never backtracks more than once per star: at most pattern length times text
//! length steps, whatever the pattern.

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

/// `**` is any number of components; any other pattern component matches exactly one.
fn path_matches(pattern: &[&str], path: &[&str]) -> bool {
    wildcard(
        pattern,
        path,
        |p| *p == "**",
        |p, component| component_matches(p.as_bytes(), component.as_bytes()),
    )
}

fn component_matches(pattern: &[u8], text: &[u8]) -> bool {
    wildcard(pattern, text, |p| *p == b'*', |p, c| *p == b'?' || p == c)
}

/// Whether `pattern` matches all of `text`, where a star stands for any run of items (also none)
/// and every other pattern item matches one item. The classic greedy match: on a mismatch it
/// goes back only to the last star and lets it take one more item, which is enough because a
/// later star can take whatever an earlier one could.
fn wildcard<P, T>(
    pattern: &[P],
    text: &[T],
    is_star: impl Fn(&P) -> bool,
    one: impl Fn(&P, &T) -> bool,
) -> bool {
    let (mut p, mut t) = (0, 0);
    // The last star's position in the pattern, and where in the text its run ends now.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && is_star(&pattern[p]) {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && one(&pattern[p], &text[t]) {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(is_star)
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
    fn stars_backtrack_correctly() {
        assert!(matches("a*b*c", "aXbYbZc"));
        assert!(matches("*ab", "aab"));
        assert!(!matches("a*b*c", "aXbYcZ"));
        assert!(matches("**", "x/y"));
        assert!(matches("a/**/b/**/c", "a/b/x/b/c"));
        assert!(!matches("a/**/b/c", "a/b/x/c/d"));
        assert!(matches("*", "anything"));
        assert!(!matches("?", ""));
    }

    #[test]
    fn hostile_patterns_stay_fast() {
        // Exponential for a plain recursive matcher; a few thousand steps here.
        let pattern = "*a".repeat(120) + "b";
        let name = "a".repeat(250);
        let started = std::time::Instant::now();
        assert!(!matches(&pattern, &name));
        let path = format!("x/{}", ["**", "a"].repeat(60).join("/")) + "/b";
        let long = vec!["a"; 200].join("/");
        assert!(!matches(&path, &format!("x/{long}")));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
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
