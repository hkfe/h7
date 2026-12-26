#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2 "one registry", plan 11a Decision 8): every `h7/<name>`
//! code is defined once, and the registry the server installs builds.
//!
//! - A definition is a `const` or `static` of type `&str` or `Code` set to
//!   a code literal (or `Code::new` of one). Each code is defined in one
//!   crate; other crates use its text or the owning crate's const. An
//!   array of codes (`Refusal::CODES`) or a code in a match, a table or a
//!   message is a use. `ErrorSpec` entries in `BUILTIN` register codes
//!   other crates define; a duplicate entry fails `Registry::from_parts`.
//! - `Registry::from_parts(&[BUILTIN, SPECS])` is Ok for the `SPECS` the
//!   generator emits from each schema.
//! - The codes the generated runtime raises itself (gen's
//!   `ir::BUILTIN_ERRORS`) are in `BUILTIN`.
//!
//! Codes are lower-case snake_case (`Code::parse`), so two codes cannot
//! differ only by case or `-`.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use h7_errors::{BUILTIN, Code, ErrorSpec, Registry};
use regex::Regex;
use support::{core_files, lintable, server_dir};

/// A `const`/`static` of a code type, up to the opening quote of its
/// value. Runs over [`lintable`] text, so comments, literals and test
/// code never match.
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\b(?:const|static)\s+(?:mut\s+)?[A-Za-z_]\w*\s*:\s*(?:&\s*(?:'static\s+)?str|(?:h7_errors::)?Code)\s*=\s*(?:(?:h7_errors::)?Code::new\s*\(\s*)?""#,
    )
    .unwrap()
});

/// A string that is a whole code, read from the original text.
static CODE_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^"(h7/[a-z][a-z0-9_]*)""#).unwrap());

/// The codes `text` defines, as (line of the item, code).
fn definitions(text: &str) -> Vec<(usize, String)> {
    let code = lintable(text);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(o, _)| o + 1))
        .collect();
    DEFINITION
        .find_iter(&code)
        .filter_map(|m| {
            // `lintable` keeps every offset, and a quote in it is a real
            // string's quote, so the literal starts here in `text` too.
            let literal = CODE_TEXT.captures(&text[m.end() - 1..])?;
            let line = starts.partition_point(|&s| s <= m.start());
            Some((line, literal[1].to_string()))
        })
        .collect()
}

/// The crate a file belongs to: the folder of its nearest Cargo.toml,
/// relative to `server/`.
fn crate_of(file: &Path, server: &Path) -> String {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("Cargo.toml").is_file() {
            return d
                .strip_prefix(server)
                .unwrap_or(d)
                .to_string_lossy()
                .replace('\\', "/");
        }
        dir = d.parent();
    }
    "?".to_string()
}

#[test]
fn every_code_is_defined_in_one_crate() {
    let server = server_dir();
    // code -> crate -> places
    let mut defs: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for file in core_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        let krate = crate_of(&file, &server);
        for (line, code) in definitions(&text) {
            defs.entry(code)
                .or_default()
                .entry(krate.clone())
                .or_default()
                .push(format!("{}:{line}", file.display()));
        }
    }
    // The check sees the core's real definitions.
    let defined_in =
        |code: &str, krate: &str| defs.get(code).is_some_and(|c| c.contains_key(krate));
    assert!(defined_in("h7/config_invalid", "config"), "{defs:#?}");
    assert!(defined_in("h7/registry_invalid", "errors"), "{defs:#?}");
    let mut report = String::new();
    for (code, crates) in &defs {
        if crates.len() > 1 {
            report.push_str(&format!("{code} is defined in {} crates:\n", crates.len()));
            for (krate, places) in crates {
                report.push_str(&format!("    {krate}: {}\n", places.join(", ")));
            }
        }
    }
    assert!(
        report.is_empty(),
        "error codes defined in more than one crate (keep one definition; other crates use \
         the code's text or the owning crate's const):\n{report}"
    );
}

/// (what, text, the definitions it holds as (line, code)).
const DEFINITION_CASES: &[(&str, &str, &[(usize, &str)])] = &[
    (
        "a &str const",
        "pub const A: &str = \"h7/a_one\";\n",
        &[(1, "h7/a_one")],
    ),
    (
        "a &'static str static",
        "pub static B: &'static str = \"h7/b_two\";\n",
        &[(1, "h7/b_two")],
    ),
    (
        "a Code const that rustfmt splits",
        "pub(crate) const X: h7_errors::Code =\n    Code::new(\n        \"h7/split\",\n    );\n",
        &[(1, "h7/split")],
    ),
    (
        "an array or a table of codes is a use",
        "pub const CODES: [&'static str; 2] = [\"h7/a_one\", \"h7/b_two\"];\nconst V: &[(&str, &str)] = &[(\"h7/a_one\", \"x\")];\n",
        &[],
    ),
    (
        "a match arm or a message is a use",
        "fn f(c: &str) -> u8 { match c { \"h7/a_one\" => 1, _ => 0 } }\nconst STALE: &str = \"h7/a_one: config changed\";\n",
        &[],
    ),
    (
        "comments and literals are not code",
        "// const X: &str = \"h7/a_one\";\n/* const X: &str = \"h7/a_one\"; */\nconst S: &str = \"const X: &str = \\\"h7/a_one\\\";\";\nconst R: &str = r#\"const X: &str = \"h7/a_one\";\"#;\n",
        &[],
    ),
    (
        "test code is not checked; code after it is",
        "#[cfg(test)]\nmod tests {\n    const X: &str = \"h7/a_one\";\n}\nconst Y: &str = \"h7/b_two\";\n",
        &[(5, "h7/b_two")],
    ),
];

#[test]
fn definitions_are_found_and_uses_are_not() {
    let mut wrong = String::new();
    for (what, text, want) in DEFINITION_CASES {
        let got = definitions(text);
        let want: Vec<(usize, String)> = want.iter().map(|(l, c)| (*l, c.to_string())).collect();
        if got != want {
            wrong.push_str(&format!("{what}: want {want:?}, got {got:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// Each schema and the `SPECS` the generator emits for it, as
/// `ErrorSpec`s. `from_parts` keys on the code, so only the code is
/// filled; the test checks the emitted text names each code, so this
/// tracks the emitter. Built once and kept, so nothing leaks.
fn generated_parts() -> &'static [(PathBuf, &'static [ErrorSpec])] {
    static PARTS: OnceLock<Vec<(PathBuf, &'static [ErrorSpec])>> = OnceLock::new();
    PARTS.get_or_init(|| {
        let services = server_dir().join("services");
        [
            services.join("schema"),
            services
                .join("gen")
                .join("tests")
                .join("fixtures")
                .join("sample"),
        ]
        .into_iter()
        .map(|dir| {
            let ir = h7_services_gen::build::load_valid(&dir).unwrap_or_else(|e| {
                panic!(
                    "{}: {}",
                    dir.display(),
                    h7_services_gen::generate::render_error(&e)
                )
            });
            let emitted = h7_services_gen::emit::rust_registry::error_specs(&ir);
            let specs: Vec<ErrorSpec> = ir
                .errors
                .iter()
                .map(|e| {
                    assert!(
                        emitted.contains(&format!("h7_errors::Code::new({:?})", e.code)),
                        "the emitted SPECS do not name {}:\n{emitted}",
                        e.code
                    );
                    let text: &'static str = Box::leak(e.code.clone().into_boxed_str());
                    ErrorSpec {
                        code: Code::parse(text)
                            .unwrap_or_else(|err| panic!("{}: {err}", dir.display())),
                        title: "",
                        next: "",
                        doc: "",
                    }
                })
                .collect();
            let part: &'static [ErrorSpec] = Box::leak(specs.into_boxed_slice());
            (dir, part)
        })
        .collect()
    })
}

#[test]
fn the_registry_builds_from_builtin_and_each_generated_part() {
    let parts = generated_parts();
    // The real schema declares no errors yet; the gen sample does, so the
    // generator path is really exercised.
    assert!(
        parts.iter().any(|(_, p)| !p.is_empty()),
        "no schema declares errors"
    );
    for (dir, part) in parts {
        let registry = Registry::from_parts(&[BUILTIN, part])
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        assert_eq!(
            registry.len(),
            BUILTIN.len() + part.len(),
            "{}",
            dir.display()
        );
    }
}

#[test]
fn the_generator_runtime_codes_are_builtin() {
    // The generated runtime raises these itself; a schema may not declare
    // them, so h7-errors must.
    let builtin: BTreeSet<&str> = BUILTIN.iter().map(|s| s.code.as_str()).collect();
    let missing: Vec<&str> = h7_services_gen::ir::BUILTIN_ERRORS
        .iter()
        .map(|(code, _, _)| *code)
        .filter(|code| !builtin.contains(code))
        .collect();
    assert!(missing.is_empty(), "not in h7_errors::BUILTIN: {missing:?}");
}
