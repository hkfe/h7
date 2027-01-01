//! Strict mode (spec §13.2): every `src/*.luau` and `tests/*.spec.luau`
//! starts with `--!strict`, no file turns it off later with `--!nonstrict`
//! or `--!nocheck`, and a `.luaurc` sets no other `languageMode`. The
//! plugin does not choose how strictly its types are checked.
//!
//! In the same files, no comment turns off a check: `-- selene: allow(...)`
//! (h7/check_lint) and `-- stylua: ignore` (h7/check_style) are refused.

use std::path::Path;
use std::sync::OnceLock;

use h7_errors::{Code, codes};
use regex_lite::Regex;

use super::{layout, lex};
use crate::manifest::Manifest;
use crate::manifest::problem::Problem;

/// Every strict-mode problem of the plugin folder `dir`.
pub(crate) fn check(dir: &Path, m: &Manifest) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut files = luau(dir, "src", layout::module_name);
    files.extend(luau(dir, "tests", |n| n.ends_with(".spec.luau")));
    for (rel, path) in files {
        // A file that is not UTF-8 is reported by the layout check (src/)
        // or the tools (tests/).
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        out.extend(file(&m.name, &rel, &text));
    }
    if let Some(p) = luaurc(&m.name, dir) {
        out.push(p);
    }
    out
}

/// The problems of one file's text; `rel` names it.
fn file(plugin: &str, rel: &str, text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let first = text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .unwrap_or("");
    if first.trim_end() != "--!strict" {
        out.push(at(
            plugin,
            codes::CHECK_TYPES,
            rel,
            1,
            format!("{rel} does not start with --!strict; every plugin file is strict"),
        ));
    }
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim_end();
        if let Some(mode) = ["--!nonstrict", "--!nocheck"]
            .into_iter()
            .find(|m| line.starts_with(m))
        {
            out.push(at(
                plugin,
                codes::CHECK_TYPES,
                rel,
                i + 1,
                format!("{mode} turns strict mode off; every plugin file is strict"),
            ));
        }
    }
    for (first, body) in lex::comments(text) {
        // Each line of a block comment can hold a directive.
        for (n, part) in (first as usize..).zip(body.lines()) {
            if let Some((code, tool)) = suppression(part) {
                out.push(at(
                    plugin,
                    code,
                    rel,
                    n,
                    format!("a `{tool}:` comment turns {tool} off; a plugin cannot silence {code}"),
                ));
            }
        }
    }
    out
}

/// The check and tool a comment line `body` (without `--`) turns off:
/// `selene: allow(...)` or `# selene: ...` (lint), `stylua: ignore` and its
/// `start`/`end` forms (style).
fn suppression(body: &str) -> Option<(Code, &'static str)> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE
        .get_or_init(|| Regex::new(r"^\s*#?\s*(?:(selene)\s*:|(stylua)\s*:\s*ignore)").ok())
        .as_ref()?;
    let c = re.captures(body)?;
    if c.get(1).is_some() {
        Some((codes::CHECK_LINT, "selene"))
    } else {
        Some((codes::CHECK_STYLE, "stylua"))
    }
}

fn at(plugin: &str, code: Code, rel: &str, line: usize, message: String) -> Problem {
    let mut p = Problem::core(plugin, code, message);
    p.at = Some((rel.to_string(), u32::try_from(line).unwrap_or(u32::MAX), 1));
    p
}

/// A problem when `.luaurc` sets a `languageMode` other than `strict`.
fn luaurc(plugin: &str, dir: &Path) -> Option<Problem> {
    static MODE: OnceLock<Option<Regex>> = OnceLock::new();
    let path = dir.join(".luaurc");
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mode = MODE
        .get_or_init(|| Regex::new(r#""languageMode"\s*:\s*"([^"]*)""#).ok())
        .as_ref()?;
    let bad: Vec<&str> = mode
        .captures_iter(&text)
        .filter_map(|c| c.get(1))
        .map(|g| g.as_str())
        .filter(|v| *v != "strict")
        .collect();
    let first = bad.first()?;
    Some(
        Problem::core(
            plugin,
            codes::CHECK_TYPES,
            format!(".luaurc sets languageMode \"{first}\"; a plugin's languageMode is \"strict\""),
        )
        .with_key(vec![".luaurc".into(), "languageMode".into()]),
    )
}

/// The plain files in `dir/<sub>` whose names `keep` accepts, up to the
/// largest source size, sorted: `(relative path, path)`.
fn luau(dir: &Path, sub: &str, keep: impl Fn(&str) -> bool) -> Vec<(String, std::path::PathBuf)> {
    let folder = dir.join(sub);
    // A linked folder is a layout problem; never read through it.
    if !std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut out: Vec<_> = entries
        .flatten()
        .filter(|e| {
            std::fs::symlink_metadata(e.path())
                .is_ok_and(|m| m.is_file() && m.len() <= layout::MAX_SOURCE)
        })
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| keep(name))
        .map(|(name, path)| (format!("{sub}/{name}"), path))
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::file;

    #[test]
    fn a_file_is_strict_only_from_its_first_line_on() {
        assert!(file("p", "src/a.luau", "--!strict\nlocal x = 1\n").is_empty());
        assert!(file("p", "src/a.luau", "\u{feff}--!strict\r\n").is_empty());
        for text in ["", "local x = 1\n", "-- hi\n--!strict\n", "--!nocheck\n"] {
            assert!(!file("p", "src/a.luau", text).is_empty(), "{text:?}");
        }
        let later = file("p", "src/a.luau", "--!strict\n--!nonstrict\n");
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].at.as_ref().map(|a| a.1), Some(2));
    }

    #[test]
    fn selene_and_stylua_comments_are_refused() {
        let code = |text: &str| -> Vec<String> {
            file("p", "src/a.luau", &format!("--!strict\n{text}\n"))
                .iter()
                .map(|p| p.code.to_string())
                .collect()
        };
        for text in [
            "-- selene: allow(unused_variable)",
            "--# selene: allow(shadowing)",
            "local x = 1 --selene:allow(global_usage)",
            "--[[\n# selene: allow(x)\n]]",
        ] {
            assert_eq!(code(text), ["h7/check_lint"], "{text:?}");
        }
        for text in [
            "-- stylua: ignore",
            "-- stylua: ignore start",
            "--[[ stylua: ignore ]]",
            "--[==[\nstylua: ignore\n]==]",
        ] {
            assert_eq!(code(text), ["h7/check_style"], "{text:?}");
        }
        let multi = file(
            "p",
            "src/a.luau",
            "--!strict\n--[[\n  selene: allow(shadowing)\n]]\n",
        );
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].code.to_string(), "h7/check_lint");
        assert_eq!(multi[0].at.as_ref().map(|a| a.1), Some(3));
        for text in [
            "local s = \"-- selene: allow(x)\"",
            "--[[ see the selene: docs ]]",
            "-- selene is a linter",
            "-- stylua formats this",
            "local s = 1",
        ] {
            assert!(code(text).is_empty(), "{text:?}");
        }
    }
}
