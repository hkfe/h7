#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2 "one registry", plan 11a Decision 8): every `"h7/<name>"`
//! code the 0.6 core uses is in the error registry: `h7_errors::BUILTIN`
//! until the Plan 5 generator emits the schema's parts (then build the
//! registry here from BUILTIN plus those parts). The files and the text
//! read are the same as `plain_errors.rs` (see `support`).
//!
//! Known limit: a code built by `concat!("h7/", "name")` is never one
//! literal, so it is not seen.

use crate::support;

use regex::Regex;
use support::{core_files, installed_registry, lintable};

/// Every code literal in `text` as (line number, code): a match whose
/// opening quote is a real string's (not in a comment, another literal or
/// test code).
fn codes_in(text: &str, re: &Regex) -> Vec<(usize, String)> {
    let code = lintable(text);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(o, _)| o + 1))
        .collect();
    re.captures_iter(text)
        .filter(|c| code.as_bytes()[c.get(0).unwrap().start()] == b'"')
        .map(|c| {
            let at = c.get(0).unwrap().start();
            (starts.partition_point(|&s| s <= at), c[1].to_string())
        })
        .collect()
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
    let registry = installed_registry();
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
         h7_errors::BUILTIN, or declare it in server/services/schema):\n{missing}"
    );
}

/// (what, text, the codes the check must see as (line, code)).
const CASES: &[support::Case] = &[
    (
        "a code literal; not a comment, a byte string or a test module",
        "const X: Code = Code::new(\"h7/plugin_error\");\n// \"h7/in_a_comment\"\nlet p = b\"h7/\";\n#[cfg(test)]\nmod tests { const T: &str = \"h7/test_only\"; }\n",
        &[(1, "h7/plugin_error")],
    ),
    (
        "a code at the head of a message; not a path",
        "#[error(\"h7/x_y: {0}\")]\nlet m = format!(\"h7/bad_thing: {why}\");\nconst P: &str = \"h7/wire/v1/frame\";\nconst Q: &str = \"proto/h7/svc/x.proto\";\n",
        &[(1, "h7/x_y"), (2, "h7/bad_thing")],
    ),
    (
        "a block comment or an escaped quote is not a literal; a raw string is",
        "/* \"h7/in_block\" */ let s = \"say \\\"h7/quoted: x\\\"\";\nlet r = r#\"h7/raw\"#;\n",
        &[(2, "h7/raw")],
    ),
    (
        "#[cfg(test)] on a mod declaration or one item does not end the check",
        "#[cfg(test)] mod test_util;\n#[cfg(test)]\nmod more;\n#[cfg(test)]\nuse std::fmt;\nconst A: Code = Code::new(\"h7/after\");\n",
        &[(6, "h7/after")],
    ),
    (
        "an inline test module is skipped, not the rest of the file",
        "#[cfg(test)]\n#[allow(dead_code)]\nmod tests {\n    fn f() { let _ = \"h7/test_only\"; }\n}\nconst A: Code = Code::new(\"h7/after\");\n#[cfg(test)] mod more { const T: &str = \"h7/also_test\"; }\nconst B: Code = Code::new(\"h7/last\");\n",
        &[(6, "h7/after"), (8, "h7/last")],
    ),
    (
        "braces in literals do not end the test module",
        "#[cfg(test)]\nmod tests {\n    const S: &str = \"}\";\n    const C: char = '{';\n    const T: &str = \"h7/test_only\";\n}\nconst A: Code = Code::new(\"h7/after\");\n",
        &[(7, "h7/after")],
    ),
];

#[test]
fn the_check_reads_code_literals_outside_comments_and_tests() {
    let re = code_literal();
    let mut wrong = String::new();
    for (what, text, want) in CASES {
        let got = codes_in(text, &re);
        let want: Vec<(usize, String)> = want.iter().map(|(l, c)| (*l, c.to_string())).collect();
        if got != want {
            wrong.push_str(&format!("{what}: want {want:?}, got {got:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

// Nightly: a planted code at the start, middle and end of every core file
// (`cargo test -- --ignored`).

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
#[ignore = "nightly"]
fn planted_codes_are_found_in_every_core_file() {
    let re = code_literal();
    let registry = installed_registry();
    let known = h7_errors::BUILTIN[0].code.as_str();
    assert!(registry.by_text("h7/zz_planted").is_none());
    let unknown_line = "const ZZ_PLANTED: Code = Code::new(\"h7/zz_planted\");".to_string();
    let known_line = format!("const ZZ_PLANTED: Code = Code::new(\"{known}\");");
    let mut files = core_files();
    files.sort();
    assert!(files.len() >= 20, "too few core files: {}", files.len());
    let mut failures = String::new();
    let mut planted = 0;
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        let base = unregistered(&text, &re, &registry);
        let before = test_module_start(&lines).unwrap_or(lines.len() - 1);
        // A plant goes where Rust code stands: the first line, the test
        // module's start (or the end), or before a line that starts an
        // item at the left margin. Not inside a literal: the Luau source in
        // a raw string (plugins/runtime/src/stdlib.rs) is not code, and a
        // code planted there is rightly not seen.
        let item = |l: &str| {
            [
                "pub ", "pub(", "fn ", "use ", "const ", "static ", "struct ", "enum ", "impl",
                "trait ", "type ", "mod ", "#[", "//",
            ]
            .iter()
            .any(|p| l.starts_with(p))
        };
        let ok = |k: usize| {
            (k == 0 || k == before || item(lines[k]))
                && (k == 0 || !lines[k - 1].trim().starts_with("#[cfg(test)]"))
        };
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
                let mut v: Vec<&str> = lines.to_vec();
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
