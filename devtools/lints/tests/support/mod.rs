//! Shared by the lint tests: which files are core code, and their text as
//! the lints read it (comments, literal contents and `#[cfg(test)]` code
//! blanked, with every byte offset and line break kept).
#![allow(dead_code, clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

/// Folders under `server/` that hold 0.6 core crates.
pub const CORE_DIRS: &[&str] = &[
    "kernel",
    "wire",
    "identity",
    "warden",
    "store",
    "statetree",
    "services",
    "backends",
    "plugins",
    "gateway",
    "placement",
    "commands",
    "config",
    "errors",
    "trace",
    "threads",
    "accounts",
    "h7-server",
];

/// A table row of a scan test: (what, text, what the scan must report,
/// as (line, name)).
pub type Case = (&'static str, &'static str, &'static [(usize, &'static str)]);

/// The error registry as the server installs it: `h7_errors::BUILTIN`,
/// generated from the schema.
pub fn installed_registry() -> h7_errors::Registry {
    h7_errors::Registry::from_parts(&[h7_errors::BUILTIN]).unwrap()
}

pub fn repo_root() -> PathBuf {
    // devtools/lints -> the repository root.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

pub fn server_dir() -> PathBuf {
    repo_root().join("server")
}

/// Every `.rs` file of crate code under the core folders, sorted. Tests,
/// benches, examples, fixtures and build scripts are not crate code.
pub fn core_files() -> Vec<PathBuf> {
    let server = server_dir();
    let mut out = Vec::new();
    // `h7-errors`' generated files hold every code, written from the
    // schema the generator checks.
    let generated = server.join("errors").join("src").join("gen");
    for dir in CORE_DIRS {
        let root = server.join(dir);
        if !root.is_dir() {
            continue;
        }
        let walk = walkdir::WalkDir::new(&root).into_iter().filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some("tests" | "benches" | "examples" | "fixtures" | "target")
            ) && e.path() != generated
        });
        for entry in walk {
            let path = entry.unwrap().into_path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // `build.rs` beside a Cargo.toml is a build script, not crate
            // code; a `build.rs` module inside `src/` is checked.
            let build_script = name == "build.rs"
                && path
                    .parent()
                    .is_some_and(|d| d.join("Cargo.toml").is_file());
            if name.ends_with(".rs") && name != "tests.rs" && !build_script {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// `text` with every comment and the inside of every string, raw string
/// and char literal turned into spaces, byte for byte: offsets and line
/// numbers do not move. The quotes of a string stay, so `Err("..")` still
/// reads as an `Err` built from a literal, and a `"` in the result is
/// always the opening or closing quote of a real string.
pub fn code_only(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let n = c.len();
    let at = |j: usize| c.get(j).copied().unwrap_or('\0');
    let word = |j: usize| c[j].is_alphanumeric() || c[j] == '_';
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, from: usize, to: usize| {
        for &ch in &c[from.min(n)..to.min(n)] {
            if matches!(ch, '\n' | '\r') {
                out.push(ch);
            } else {
                out.push_str(&" ".repeat(ch.len_utf8()));
            }
        }
    };
    let mut i = 0;
    while i < n {
        let ch = c[i];
        if ch == '/' && at(i + 1) == '/' {
            let end = (i..n).find(|&j| c[j] == '\n').unwrap_or(n);
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        if ch == '/' && at(i + 1) == '*' {
            let (mut j, mut depth) = (i, 0);
            while j < n {
                if c[j] == '/' && at(j + 1) == '*' {
                    depth += 1;
                    j += 2;
                } else if c[j] == '*' && at(j + 1) == '/' {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
            continue;
        }
        // Raw strings: r"..", r#".."#, br"..", cr"..".
        let raw_at = if ch == 'r' {
            Some(i)
        } else if matches!(ch, 'b' | 'c') && at(i + 1) == 'r' {
            Some(i + 1)
        } else {
            None
        };
        if let Some(r) = raw_at.filter(|_| i == 0 || !word(i - 1)) {
            let mut open = r + 1;
            while at(open) == '#' {
                open += 1;
            }
            if at(open) == '"' {
                let hashes = open - r - 1;
                let close = (open + 1..n)
                    .find(|&k| c[k] == '"' && (1..=hashes).all(|h| at(k + h) == '#'))
                    .unwrap_or(n);
                blank(&mut out, i, open);
                out.push('"');
                blank(&mut out, open + 1, close);
                if close < n {
                    out.push('"');
                    blank(&mut out, close + 1, close + 1 + hashes);
                }
                i = close + 1 + hashes;
                continue;
            }
        }
        if ch == '"' {
            let mut k = i + 1;
            while k < n && c[k] != '"' {
                k += if c[k] == '\\' { 2 } else { 1 };
            }
            out.push('"');
            blank(&mut out, i + 1, k);
            if k < n {
                out.push('"');
            }
            i = k + 1;
            continue;
        }
        // A char literal ('x', '\n', '\u{..}'); a lifetime ('a) is code.
        if ch == '\'' {
            let close = if at(i + 1) == '\\' {
                (i + 3..n).find(|&k| c[k] == '\'' || c[k] == '\n')
            } else if at(i + 2) == '\'' && at(i + 1) != '\n' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(k) = close.filter(|&k| c[k] == '\'') {
                out.push('\'');
                blank(&mut out, i + 1, k);
                out.push('\'');
                i = k + 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn is_mod(line: &str) -> bool {
    ["mod ", "pub mod ", "pub(crate) mod "]
        .iter()
        .any(|p| line.starts_with(p))
}

/// The line of the `mod` that the `#[cfg(test)]` on line `at` (followed
/// by `rest` there) applies to: on that line or below it, past other
/// attributes and blank (or blanked comment) lines. `None` for any other
/// item.
fn test_module_line(lines: &[&str], at: usize, rest: &str) -> Option<usize> {
    let mut rest = rest.trim();
    while let Some(after) = rest.strip_prefix("#[") {
        rest = after.split_once(']').map_or("", |(_, r)| r).trim_start();
    }
    if is_mod(rest) {
        return Some(at);
    }
    if !rest.is_empty() {
        return None;
    }
    let below = (at + 1..lines.len()).find(|&j| {
        let t = lines[j].trim();
        !(t.is_empty() || (t.starts_with("#[") && t.ends_with(']')))
    })?;
    is_mod(lines[below].trim()).then_some(below)
}

/// The last line of the block that opens on line `from` (the line where
/// its braces balance again), or the last line if they never do. Braces
/// in literals and comments are already blanked.
fn block_end(lines: &[&str], from: usize) -> usize {
    let mut depth = 0i64;
    let mut opened = false;
    for (l, line) in lines.iter().enumerate().skip(from) {
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if opened && depth <= 0 {
            return l;
        }
    }
    lines.len().saturating_sub(1)
}

/// `text` as the lints read it: [`code_only`], then test code blanked. An
/// inline `#[cfg(test)]` module is blanked to its closing brace (other
/// attributes may sit between `#[cfg(test)]` and the `mod`) and the code
/// after it is still read; a `#[cfg(test)]` on a single item or on a
/// `mod x;` declaration blanks only the attribute's own line, so the item
/// itself is still linted. Same length and line breaks as `text`.
///
/// Known limit: an attribute split over several lines between
/// `#[cfg(test)]` and `mod tests` (`#[allow(\n    clippy::x,\n)]`) is
/// not seen past, so that test module is linted like other code. That
/// gives false hits, never missed ones.
pub fn lintable(text: &str) -> String {
    let code = code_only(text);
    let lines: Vec<&str> = code.split('\n').collect();
    let mut blanked = vec![false; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        let Some(rest) = lines[i].trim_start().strip_prefix("#[cfg(test)]") else {
            i += 1;
            continue;
        };
        let last = match test_module_line(&lines, i, rest) {
            Some(m) if !lines[m].trim_end().ends_with(';') => block_end(&lines, m),
            _ => i,
        };
        blanked[i..=last].fill(true);
        i = last + 1;
    }
    let out: Vec<String> = lines
        .iter()
        .zip(&blanked)
        .map(|(line, &b)| {
            if b {
                line.chars()
                    .map(|ch| {
                        if ch == '\r' {
                            "\r".to_string()
                        } else {
                            " ".repeat(ch.len_utf8())
                        }
                    })
                    .collect()
            } else {
                (*line).to_string()
            }
        })
        .collect();
    out.join("\n")
}
