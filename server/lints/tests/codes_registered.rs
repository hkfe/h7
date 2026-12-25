#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2 "one registry", plan 11a Decision 8): every `"h7/<name>"`
//! code the 0.6 core uses is in the error registry: `h7_errors::BUILTIN`
//! until the Plan 5 generator emits the schema's parts (then build the
//! registry here from BUILTIN plus those parts). The folder walk and the
//! test-module rules are the same as `plain_errors.rs`.

use std::path::{Path, PathBuf};

use regex::Regex;

/// Folders under `server/` that hold 0.6 core crates (as in
/// `plain_errors.rs`). The old 0.5 crates (`server/h7-*`) are not checked.
const CORE_DIRS: &[&str] = &[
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
];

fn core_files() -> Vec<PathBuf> {
    let server = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("server");
    let mut out = Vec::new();
    for dir in CORE_DIRS {
        let root = server.join(dir);
        if !root.is_dir() {
            continue;
        }
        let walk = walkdir::WalkDir::new(&root).into_iter().filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some("tests" | "benches" | "examples" | "fixtures" | "target")
            )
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
    out
}

fn is_mod(line: &str) -> bool {
    ["mod ", "pub mod ", "pub(crate) mod "]
        .iter()
        .any(|p| line.starts_with(p))
}

/// As in `plain_errors.rs`: `text` with every comment and the inside of
/// every string, raw string and char literal turned into spaces. Newlines stay, so line numbers do
/// not move; the quotes of a string stay, so `Err("..")` still reads as
/// an `Err` built from a literal.
fn code_only(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let n = c.len();
    let at = |j: usize| c.get(j).copied().unwrap_or('\0');
    let word = |j: usize| c[j].is_alphanumeric() || c[j] == '_';
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, from: usize, to: usize| {
        for &ch in &c[from..to.min(n)] {
            out.push(if matches!(ch, '\n' | '\r') { ch } else { ' ' });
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

/// The line of the `mod` that the `#[cfg(test)]` on line `at` (followed
/// by `rest` there) applies to: on that line or below it, past other
/// attributes and blank or comment lines. `None` for any other item.
fn test_module_line(lines: &[String], at: usize, rest: &str) -> Option<usize> {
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
/// its braces balance again), or the last line if they never do.
fn block_end(lines: &[String], from: usize) -> usize {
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

/// Every code literal in `text` as (line number, code). Comment lines are
/// skipped. A `#[cfg(test)]` inline test module is skipped up to its
/// closing brace (braces counted outside literals and comments; other
/// attributes may sit between it and the `mod`), and the code after it is
/// still checked; one on a single item or a `mod x;`
/// declaration skips that line.
fn codes_in(text: &str, re: &Regex) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let code: Vec<String> = code_only(text).split('\n').map(str::to_owned).collect();
    let mut found = Vec::new();
    let mut resume = 0;
    for (n, line) in lines.iter().enumerate() {
        if n < resume {
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = code[n].trim_start().strip_prefix("#[cfg(test)]") {
            let module = test_module_line(&code, n, rest);
            if let Some(m) = module.filter(|&m| !code[m].trim_end().ends_with(';')) {
                resume = block_end(&code, m) + 1;
            }
            continue;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        for c in re.captures_iter(line) {
            found.push((n + 1, c[1].to_string()));
        }
    }
    found
}

/// A code starts a string: `"h7/name"` alone, or `"h7/name: ..."` at the
/// head of a message (`#[error("h7/x: {0}")]`). `"h7/wire/v1"`-style paths
/// are not codes.
fn code_literal() -> Regex {
    Regex::new(r#""(h7/[a-z][a-z0-9_]*)(?:"|:)"#).unwrap()
}

#[test]
fn every_code_in_the_core_is_registered() {
    let re = code_literal();
    let registry = h7_errors::Registry::builtin();
    let mut missing = String::new();
    for file in core_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        for (line, code) in codes_in(&text, &re) {
            if registry.by_text(&code).is_none() {
                missing.push_str(&format!("{}:{line}: {code}\n", file.display()));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "error codes used in the core but not in the registry (add an ErrorSpec to \
         h7_errors::BUILTIN, or declare it in the schema once Plan 5 lands):\n{missing}"
    );
}

#[test]
fn the_check_sees_the_core_crates() {
    let files = core_files();
    let has = |end: &str| files.iter().any(|p| p.ends_with(Path::new(end)));
    assert!(has("errors/src/registry.rs"), "{files:?}");
    assert!(has("config/src/error.rs"), "{files:?}");
    assert!(!has("errors/tests/registry.rs"), "{files:?}");
}

#[test]
fn the_check_finds_code_literals_only() {
    let text = "const X: Code = Code::new(\"h7/plugin_error\");\n\
                // \"h7/in_a_comment\"\n\
                let p = b\"h7/\";\n\
                #[cfg(test)]\n\
                mod tests { const T: &str = \"h7/test_only\"; }\n";
    assert_eq!(
        codes_in(text, &code_literal()),
        vec![(1, "h7/plugin_error".to_string())]
    );
}

#[test]
fn a_test_module_declaration_does_not_end_the_check() {
    for text in [
        "#[cfg(test)] mod test_util;\nconst A: Code = Code::new(\"h7/after\");\n",
        "#[cfg(test)]\nmod test_util;\nconst A: Code = Code::new(\"h7/after\");\n",
        "#[cfg(test)]\nuse std::fmt;\nconst A: Code = Code::new(\"h7/after\");\n",
    ] {
        let line = text.lines().count();
        assert_eq!(
            codes_in(text, &code_literal()),
            vec![(line, "h7/after".to_string())],
            "{text}"
        );
    }
}

#[test]
fn the_check_finds_codes_at_the_head_of_a_message() {
    let text = "#[error(\"h7/x_y: {0}\")]\n\
                let m = format!(\"h7/bad_thing: {why}\");\n\
                const P: &str = \"h7/wire/v1/frame\";\n\
                const Q: &str = \"proto/h7/svc/x.proto\";\n";
    assert_eq!(
        codes_in(text, &code_literal()),
        vec![(1, "h7/x_y".to_string()), (2, "h7/bad_thing".to_string())]
    );
}

#[test]
fn an_inline_test_module_is_skipped_not_the_rest_of_the_file() {
    let text = "#[cfg(test)]\n\
                #[allow(dead_code)]\n\
                mod tests {\n\
                    fn f() { let _ = \"h7/test_only\"; }\n\
                }\n\
                const A: Code = Code::new(\"h7/after\");\n\
                #[cfg(test)] mod more { const T: &str = \"h7/also_test\"; }\n\
                const B: Code = Code::new(\"h7/last\");\n";
    assert_eq!(
        codes_in(text, &code_literal()),
        vec![(6, "h7/after".to_string()), (8, "h7/last".to_string())]
    );
}

#[test]
fn codes_after_a_test_module_are_still_checked() {
    let re = code_literal();
    for (text, line) in [
        (
            "#[cfg(test)]\nmod tests {\n    const T: &str = \"h7/test_only\";\n}\nconst A: Code = Code::new(\"h7/after\");\n",
            5,
        ),
        (
            "#[cfg(test)] mod tests {}\nconst A: Code = Code::new(\"h7/after\");\n",
            2,
        ),
        (
            "#[cfg(test)]\nmod tests {\n    const S: &str = \"}\";\n    const C: char = '{';\n    const T: &str = \"h7/test_only\";\n}\nconst A: Code = Code::new(\"h7/after\");\n",
            7,
        ),
    ] {
        assert_eq!(
            codes_in(text, &re),
            vec![(line, "h7/after".to_string())],
            "{text}"
        );
    }
}

#[test]
fn attributes_between_cfg_test_and_the_module_are_skipped() {
    let text = "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {\n    const T: &str = \"h7/test_only\";\n}\nconst A: Code = Code::new(\"h7/after\");\n";
    assert_eq!(
        codes_in(text, &code_literal()),
        vec![(6, "h7/after".to_string())]
    );
}

/// The first line of the file's test module, found without `codes_in`:
/// `#[cfg(test)]` then `mod x {` (rustfmt's layout), or both on one line.
fn test_module_start(lines: &[&str]) -> Option<usize> {
    let opens = |l: &str| {
        let l = l.trim();
        (l.starts_with("mod ") || l.starts_with("pub mod ") || l.starts_with("pub(crate) mod "))
            && l.ends_with('{')
    };
    (0..lines.len()).find(|&i| {
        let t = lines[i].trim();
        t.strip_prefix("#[cfg(test)]").is_some_and(|rest| {
            opens(rest) || (rest.trim().is_empty() && lines.get(i + 1).is_some_and(|n| opens(n)))
        })
    })
}

fn unregistered(text: &str, re: &Regex, registry: &h7_errors::Registry) -> Vec<(usize, String)> {
    codes_in(text, re)
        .into_iter()
        .filter(|(_, code)| registry.by_text(code).is_none())
        .collect()
}

/// Plants a code literal at the start, the middle and the end (before the
/// test module) of every core file: an unregistered code must be reported
/// on exactly that line, a registered one must be seen and not reported.
#[test]
fn planted_codes_are_found_in_every_core_file() {
    let re = code_literal();
    let registry = h7_errors::Registry::builtin();
    let known = h7_errors::BUILTIN[0].code.as_str();
    assert!(registry.by_text("h7/zz_planted").is_none());
    let unknown_line = "const ZZ_PLANTED: Code = Code::new(\"h7/zz_planted\");".to_string();
    let known_line = format!("const ZZ_PLANTED: Code = Code::new(\"{known}\");");
    let mut files = core_files();
    files.sort();
    files.truncate(200);
    assert!(files.len() >= 20, "too few core files: {}", files.len());
    let mut failures = String::new();
    let mut planted = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        let base = unregistered(&text, &re, &registry);
        let before = test_module_start(&lines).unwrap_or(lines.len() - 1);
        let ok = |k: usize| k == 0 || !lines[k - 1].trim().starts_with("#[cfg(test)]");
        let points: Vec<usize> = (0..=before).filter(|&k| ok(k)).collect();
        let (Some(&start), Some(&end)) = (points.first(), points.last()) else {
            failures.push_str(&format!("{}: no place to plant\n", file.display()));
            continue;
        };
        let mid = *points
            .iter()
            .min_by_key(|&&k| k.abs_diff(before / 2))
            .unwrap_or(&start);
        for k in [start, mid, end] {
            let shift = |hits: &[(usize, String)]| -> Vec<(usize, String)> {
                hits.iter()
                    .map(|(l, c)| (if *l > k { l + 1 } else { *l }, c.clone()))
                    .collect()
            };
            let plant = |line: &str| {
                let mut v: Vec<&str> = lines.iter().copied().collect();
                v.insert(k, line);
                v.join("\n")
            };
            // Unregistered: reported on the planted line, nothing else moves.
            let got = unregistered(&plant(&unknown_line), &re, &registry);
            let mut want = shift(&base);
            want.push((k + 1, "h7/zz_planted".to_string()));
            want.sort();
            if got != want {
                failures.push_str(&format!(
                    "{} unregistered at line {}: want {want:?}, got {got:?}\n",
                    file.display(),
                    k + 1
                ));
            }
            // Registered: seen on the planted line, not reported.
            let text = plant(&known_line);
            let seen = codes_in(&text, &re).contains(&(k + 1, known.to_string()));
            let got = unregistered(&text, &re, &registry);
            if !seen || got != shift(&base) {
                failures.push_str(&format!(
                    "{} registered at line {}: seen {seen}, reported {got:?}\n",
                    file.display(),
                    k + 1
                ));
            }
            planted += 1;
        }
    }
    assert!(failures.is_empty(), "{failures}");
    assert!(planted >= 60, "only {planted} plants");
}

#[test]
#[ignore = "needs const evaluation: a code built by `concat!(\"h7/\", \"name\")` is never one literal"]
fn ignored_code_built_by_concat() {
    let text = "const A: Code = Code::new(concat!(\"h7/\", \"zz_planted\"));\n";
    assert!(!codes_in(text, &code_literal()).is_empty());
}
