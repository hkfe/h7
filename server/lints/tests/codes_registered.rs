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

/// Every code literal in `text` as (line number, code). Comment lines are
/// skipped. A `#[cfg(test)]` that opens an inline test module ends the
/// scan; one on a single item or a `mod x;` declaration skips that line.
fn codes_in(text: &str, re: &Regex) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
            let next = lines.get(n + 1).map_or("", |l| l.trim_start());
            let rest = rest.trim_start();
            let module = if is_mod(rest) {
                Some(rest)
            } else if rest.is_empty() && is_mod(next) {
                Some(next)
            } else {
                None
            };
            if module.is_some_and(|m| !m.trim_end().ends_with(';')) {
                break;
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

fn code_literal() -> Regex {
    Regex::new(r#""(h7/[a-z][a-z0-9_]*)""#).unwrap()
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
                let mut v = lines.clone();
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
