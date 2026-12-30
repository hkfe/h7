//! The docs check (spec §13.2): the README names every command, action
//! and setting the manifest declares, and the CHANGELOG has a heading for
//! the manifest's version (`h7/docs`).
//!
//! A name counts when it stands as a word: `/wt`, `` `wt` `` or "wt," name
//! the command `wt`; `wtx` and `wt-view` do not.

use std::path::Path;

use h7_errors::codes;

use crate::manifest::Manifest;
use crate::manifest::problem::Problem;

/// The largest README or CHANGELOG the check reads.
const MAX_DOC: u64 = 1 << 20;

/// Every docs problem of the plugin in `dir`. A missing or unreadable
/// file is the layout check's to report.
pub(crate) fn check(dir: &Path, m: &Manifest) -> Vec<Problem> {
    let mut out = Vec::new();
    if let Some(readme) = read(&dir.join("README.md")) {
        let declared = (m.commands.keys().map(|n| ("commands", "command", n)))
            .chain(m.keys.keys().map(|n| ("keys", "action", n)))
            .chain(m.settings.iter().map(|s| ("settings", "setting", &s.key)));
        for (table, what, name) in declared {
            if !mentions(&readme, name) {
                out.push(
                    Problem::core(
                        &m.name,
                        codes::legacy::DOCS,
                        format!("README.md does not mention the {what} {name}"),
                    )
                    .with_key(vec![table.into(), name.clone()]),
                );
            }
        }
    }
    if let Some(changelog) = read(&dir.join("CHANGELOG.md")) {
        let version = m.version.to_string();
        if !has_heading(&changelog, &version) {
            out.push(
                Problem::core(
                    &m.name,
                    codes::legacy::DOCS,
                    format!(
                        "CHANGELOG.md has no heading for version {version}, such as `## {version}`"
                    ),
                )
                .with_key(vec!["version".into()]),
            );
        }
    }
    out
}

fn read(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_DOC {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// A byte that may be part of a name: names are letters, digits, `-` and
/// `_`.
fn name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Whether `name` stands in `text` as a word.
fn mentions(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    text.match_indices(name).any(|(at, _)| {
        let end = at + name.len();
        (at == 0 || !name_byte(bytes[at - 1])) && (end == bytes.len() || !name_byte(bytes[end]))
    })
}

/// Whether a Markdown heading of `text` names `version`: `## 0.1.0`,
/// `## [0.1.0] - 2026-12-20`, `# v0.1.0`.
fn has_heading(text: &str, version: &str) -> bool {
    text.lines()
        .filter(|line| line.trim_start().starts_with('#'))
        .any(|line| {
            line.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')))
                .any(|word| word == version || word.strip_prefix('v') == Some(version))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_counts_only_as_a_word() {
        assert!(mentions("Run `/wt` to open one", "wt"));
        assert!(mentions("wt", "wt"));
        assert!(mentions("keys: threads.", "threads"));
        assert!(!mentions("wtx and wt-view and my_wt", "wt"));
        assert!(!mentions("", "wt"));
    }

    #[test]
    fn a_version_counts_only_in_a_heading() {
        assert!(has_heading("# Changelog\n\n## 0.1.0\n", "0.1.0"));
        assert!(has_heading("## [0.1.0] - 2026-12-20\n", "0.1.0"));
        assert!(has_heading("  ### v0.1.0\n", "0.1.0"));
        assert!(!has_heading("- ready for 0.1.0\n", "0.1.0"));
        assert!(!has_heading("## 0.1.0-beta\n", "0.1.0"));
        assert!(!has_heading("## 10.1.0\n", "0.1.0"));
    }
}
