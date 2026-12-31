#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint L4 (error codes spec 14): no `"h7/..."` code literal in core
//! crate code. A code is named by its `h7_errors::codes` constant, so an
//! unregistered code does not compile. Two places hold the text:
//! `server/errors/src/gen/` (not in `core_files`), which the generator
//! writes, and the generator's own codes in `server/services/gen/src/error.rs`
//! (spec 7.3). Tests, fuzz checks, comments and the inside of other
//! literals are not read (see `support::lintable`).
//!
//! Also here: the generated registry builds, what spec 7.5 deletes does
//! not come back, and no code outside `h7-errors` names a renamed code by
//! its old text (`codes::legacy`, error codes plan E-7).
//!
//! Known limit: a code built by `concat!("h7/", "name")` or
//! `format!("h7/{name}")` is never one literal, so it is not seen.

use crate::support;

use std::path::{Path, PathBuf};

use h7_errors::{BUILTIN, Registry};
use regex::Regex;
use support::{code_only, core_files, lintable, repo_root, server_dir};

/// The files that may hold code text, relative to `server/`.
const EXEMPT: &[&str] = &["services/gen/src/error.rs"];

/// A code starts a string: `"h7/name"` alone, or `"h7/name: ..."` at the
/// head of a message (`#[error("h7/x: {0}")]`). A dash or an upper-case
/// letter is still a code (`Code::parse` refuses it later). `"h7/wire/v1"`
/// paths, `b"h7/1"` and `"h7/{}"` are not codes.
fn code_literal() -> Regex {
    Regex::new(r#""(h7/[A-Za-z][A-Za-z0-9_-]*)(?:"|:)"#).unwrap()
}

/// Every code literal in `text` as (line number, code): a match whose
/// opening quote is a real string's (not in a comment, another literal or
/// test code).
fn literals(text: &str, re: &Regex) -> Vec<(usize, String)> {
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

/// The path of `file` under `server/`, with `/` separators.
fn under_server(file: &Path, server: &Path) -> String {
    file.strip_prefix(server)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

/// A core file the lint reads: not an exempt file, and not a fuzz check
/// (`server/wire/fuzz` is test code that cargo-fuzz and a test link).
fn checked(rel: &str) -> bool {
    !EXEMPT.contains(&rel) && !rel.split('/').any(|part| part == "fuzz")
}

#[test]
fn no_code_literal_in_the_core() {
    let re = code_literal();
    let server = server_dir();
    let mut found = String::new();
    for file in core_files() {
        if !checked(&under_server(&file, &server)) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (line, code) in literals(&text, &re) {
            found.push_str(&format!("{}:{line}: {code}\n", file.display()));
        }
    }
    assert!(
        found.is_empty(),
        "code literals in the core (use the h7_errors::codes constant; declare a new code \
         in server/services/schema and run regen):\n{found}"
    );
}

/// A use of the old names of renamed codes (`codes::BACKEND_LIMITED`).
fn legacy_use() -> Regex {
    Regex::new(r"\blegacy::[A-Z][A-Z0-9_]*").unwrap()
}

/// Renamed codes went live under their new names in one change (error
/// codes plan E-7): the server sends the old name beside the new one by
/// itself, so no raise site, and no test, names one by its old text. Only
/// `h7-errors` keeps the `legacy` constants, and its own tests read them.
#[test]
fn no_old_name_constant_outside_the_errors_crate() {
    let re = legacy_use();
    let server = server_dir();
    let errors = server.join("errors");
    let mut found = String::new();
    let walk = walkdir::WalkDir::new(&server)
        .into_iter()
        .filter_entry(|e| e.path() != errors && e.file_name() != "target");
    for entry in walk {
        let path = entry.unwrap().into_path();
        if path.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let code = code_only(&text);
        for (n, line) in code.lines().enumerate() {
            if let Some(m) = re.find(line) {
                found.push_str(&format!("{}:{}: {}\n", path.display(), n + 1, m.as_str()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "old names of renamed codes outside h7-errors (use the new constant):\n{found}"
    );
    assert!(re.is_match("let c = codes::legacy::LIMITED;"));
    assert!(!re.is_match("let c = codes::BACKEND_LIMITED;"));
}

/// (what, text, the literals the lint must see as (line, code)).
const CASES: &[support::Case] = &[
    (
        "a literal is caught",
        "const X: Code = Code::new(\"h7/plugin_error\");\nlet c = \"h7/thread_state\";\n",
        &[(1, "h7/plugin_error"), (2, "h7/thread_state")],
    ),
    (
        "a constant is not",
        "use h7_errors::codes;\nlet c = codes::THREAD_STATE;\nErr(H7Error::new(codes::BACKEND_HELPER_TIMEOUT, \"no reply\"))\n",
        &[],
    ),
    (
        "a test module is not; the code after it is",
        "#[cfg(test)]\nmod tests {\n    const T: &str = \"h7/test_only\";\n}\nconst A: &str = \"h7/after\";\n",
        &[(5, "h7/after")],
    ),
    (
        "a path, a byte string or a format hole is not",
        "const P: &str = \"h7/wire/v1\";\nconst ALPN: &[u8] = b\"h7/1\";\nlet ua = format!(\"h7/{}\", v);\nlet c = format!(\"h7/{name}\");\n",
        &[],
    ),
    (
        "a code at the head of a message is caught",
        "#[error(\"h7/x_y: {0}\")]\nlet m = format!(\"h7/bad_thing: {why}\");\n",
        &[(1, "h7/x_y"), (2, "h7/bad_thing")],
    ),
    (
        "a dash or an upper-case letter is still a code",
        "const E: &str = \"h7/backend-exited\";\nconst U: &str = \"h7/Backend_exited\";\n",
        &[(1, "h7/backend-exited"), (2, "h7/Backend_exited")],
    ),
    (
        "comments and the inside of other literals are not code; a raw string is",
        "// \"h7/in_a_comment\"\n/* \"h7/in_block\" */ let s = \"say \\\"h7/quoted: x\\\"\";\nlet r = r#\"h7/raw\"#;\n",
        &[(3, "h7/raw")],
    ),
];

#[test]
fn the_lint_sees_code_literals_and_nothing_else() {
    let re = code_literal();
    let mut wrong = String::new();
    for (what, text, want) in CASES {
        let got = literals(text, &re);
        let want: Vec<(usize, String)> = want.iter().map(|(l, c)| (*l, c.to_string())).collect();
        if got != want {
            wrong.push_str(&format!("{what}: want {want:?}, got {got:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn the_generator_errors_and_fuzz_checks_are_exempt() {
    let server = server_dir();
    let rel = |p: &str| under_server(&server.join(p), &server);
    assert!(!checked(&rel("services/gen/src/error.rs")));
    assert!(!checked(&rel("wire/fuzz/codec.rs")));
    assert!(checked(&rel("services/gen/src/ir.rs")));
    assert!(checked(&rel("wire/src/error.rs")));
    // The exempt file is real, and holds the generator's codes.
    let text = std::fs::read_to_string(server.join(EXEMPT[0])).unwrap();
    assert!(!literals(&text, &code_literal()).is_empty());
    // `core_files` leaves out what the generator writes.
    let generated = server.join("errors/src/gen");
    assert!(generated.join("codes.rs").is_file());
    assert!(!core_files().iter().any(|f| f.starts_with(&generated)));
}

#[test]
fn the_generated_registry_builds() {
    // `from_parts` refuses a code twice.
    let registry = Registry::from_parts(&[BUILTIN]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(registry.len(), BUILTIN.len());
    let no_doc: Vec<&str> = BUILTIN
        .iter()
        .filter(|s| s.doc.trim().is_empty())
        .map(|s| s.code.as_str())
        .collect();
    assert!(
        no_doc.is_empty(),
        "generated specs without a doc: {no_doc:?}"
    );
}

// Spec 7.5: what is deleted must not come back.

/// What a deleted thing looks like, and where.
struct Gone {
    what: &'static str,
    /// The places it is found, as `path:line` or a path.
    find: fn() -> Vec<String>,
}

/// Still there until the task named deletes it. When it goes, its entry
/// here goes too, and the test then keeps it out.
const NOT_YET_DELETED: &[&str] = &[
    // Error codes plan E-11 (the plugin host reads `h7_errors::global()`).
    "core_errors.toml",
    // Error codes plan E-9 (`H7Error.sdk` reads the generated `CODES`).
    "SDK_ERRORS",
];

const GONE: &[Gone] = &[
    Gone {
        what: "a hand BUILTIN list",
        find: hand_builtin,
    },
    Gone {
        what: "core_errors.toml",
        find: core_errors_toml,
    },
    Gone {
        what: "SDK_ERRORS",
        find: sdk_errors,
    },
    Gone {
        what: "error_specs.rs",
        find: error_specs,
    },
];

/// Each match of `re` in `text` as `file:line`.
fn places(file: &Path, text: &str, re: &Regex) -> Vec<String> {
    re.find_iter(text)
        .map(|m| {
            let line = text[..m.start()].matches('\n').count() + 1;
            format!("{}:{line}", file.display())
        })
        .collect()
}

/// The lines of `text` that define a `BUILTIN` (or `BUILTIN_ERRORS`) or a
/// list of `ErrorSpec`s, test code left out.
fn hand_lists(text: &str) -> Vec<usize> {
    let re = Regex::new(
        r"\b(?:const|static)\s+(?:BUILTIN(?:_ERRORS)?\b|\w+\s*:\s*(?:&\s*(?:'static\s+)?\[\s*(?:h7_errors::)?ErrorSpec\s*\]|\[\s*(?:h7_errors::)?ErrorSpec\s*;))",
    )
    .unwrap();
    let code = lintable(text);
    re.find_iter(&code)
        .map(|m| code[..m.start()].matches('\n').count() + 1)
        .collect()
}

/// A hand `BUILTIN` list in core crate code (the generated one is in
/// `server/errors/src/gen/`, not in `core_files`).
fn hand_builtin() -> Vec<String> {
    let mut out = Vec::new();
    for file in core_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        for line in hand_lists(&text) {
            out.push(format!("{}:{line}", file.display()));
        }
    }
    out
}

/// Every file named `name` under `root`, past `target` and
/// `node_modules`.
fn named(root: &Path, name: &str) -> Vec<PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| !matches!(e.file_name().to_str(), Some("target" | "node_modules")))
        .map(|e| e.unwrap().into_path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
        .collect()
}

fn core_errors_toml() -> Vec<String> {
    named(&server_dir(), "core_errors.toml")
        .iter()
        .map(|p| p.display().to_string())
        .collect()
}

/// A hand `SDK_ERRORS` table in the TS SDK (its codes are in `gen/`).
fn sdk_errors() -> Vec<String> {
    let src = repo_root().join("sdk/ts/src");
    let re = Regex::new(r"\b(?:const|let|var)\s+SDK_ERRORS\b").unwrap();
    walkdir::WalkDir::new(&src)
        .into_iter()
        .filter_entry(|e| e.path() != src.join("gen"))
        .map(|e| e.unwrap().into_path())
        .filter(|p| p.extension().is_some_and(|x| x == "ts"))
        .flat_map(|p| places(&p, &std::fs::read_to_string(&p).unwrap(), &re))
        .collect()
}

/// `error_specs.rs`, or the generator code that wrote it
/// (`rust_registry::error_specs`).
fn error_specs() -> Vec<String> {
    let mut out: Vec<String> = named(&server_dir(), "error_specs.rs")
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let re = Regex::new(r"\bfn\s+error_specs\b").unwrap();
    for file in core_files() {
        let code = lintable(&std::fs::read_to_string(&file).unwrap());
        out.extend(places(&file, &code, &re));
    }
    out
}

#[test]
fn what_spec_7_5_deletes_stays_deleted() {
    let mut wrong = String::new();
    for gone in GONE {
        let found = (gone.find)();
        let pending = NOT_YET_DELETED.contains(&gone.what);
        if pending && found.is_empty() {
            wrong.push_str(&format!(
                "{} is gone: take it out of NOT_YET_DELETED, so it stays gone\n",
                gone.what
            ));
        }
        if !pending && !found.is_empty() {
            wrong.push_str(&format!(
                "{} is back (spec 7.5 deleted it): {}\n",
                gone.what,
                found.join(", ")
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn a_hand_builtin_list_is_seen() {
    // (text, the lines reported).
    let cases: [(&str, &[usize]); 8] = [
        ("pub static BUILTIN: &[ErrorSpec] = &[\n];\n", &[1]),
        (
            "use x;\npub const BUILTIN_ERRORS: &[BuiltinError] = &[];\n",
            &[2],
        ),
        (
            "static MORE: &'static [h7_errors::ErrorSpec] = &[];\n",
            &[1],
        ),
        ("const SOME: [ErrorSpec; 2] = [A, B];\n", &[1]),
        ("let spec = ErrorSpec { code, ..BASE };\n", &[]),
        ("const BUILTIN_THEMES: &[&str] = &[];\n", &[]),
        (
            "#[cfg(test)]\nmod tests {\n    static DUP: &[ErrorSpec] = &[];\n}\n",
            &[],
        ),
        ("// pub static BUILTIN: &[ErrorSpec] = &[];\n", &[]),
    ];
    for (text, want) in cases {
        assert_eq!(hand_lists(text), want, "{text:?}");
    }
}
