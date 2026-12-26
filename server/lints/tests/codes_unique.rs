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
//!   generator emits from the schema (`h7_services_api::error_specs`).
//! - The codes the generated runtime raises itself (gen's
//!   `ir::BUILTIN_ERRORS`) are in `BUILTIN`.
//! - Every defined code is in that registry. Most core codes are `&str`
//!   consts that nothing parses, so a definition is read for any
//!   one-segment `"h7/..."` text: a code with a `-` or an upper-case
//!   letter (which `Code::parse` refuses and the registry cannot hold) is
//!   reported, so two codes cannot differ only by case or `-`.
//!
//! The rule stops named duplicates only: a crate that writes another
//! crate's code inline (`"h7/config_invalid"` in a `match` or a `code()`
//! body) uses that code, it does not define it.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use h7_errors::{BUILTIN, Registry};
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

/// A string that is one `h7/` segment, read from the original text. It
/// is wider than a valid code on purpose: a `-` or an upper-case letter is
/// still a definition, and [`unregistered_definitions`] reports it.
static CODE_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"(h7/[^"/\s]+)""#).unwrap());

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

/// The definitions in `text` the registry does not hold, as (line, code):
/// a code no `ErrorSpec` registers, or a text `Code::parse` refuses.
fn unregistered_definitions(text: &str, registry: &Registry) -> Vec<(usize, String)> {
    definitions(text)
        .into_iter()
        .filter(|(_, code)| registry.by_text(code).is_none())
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
const DEFINITION_CASES: &[support::Case] = &[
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
    (
        "a code with a dash or an upper-case letter is still a definition",
        "pub const EXITED: &str = \"h7/backend-exited\";\npub const LOUD: &str = \"h7/Backend_exited\";\n",
        &[(1, "h7/backend-exited"), (2, "h7/Backend_exited")],
    ),
    (
        "a path or a message is not a definition",
        "const P: &str = \"h7/wire/v1\";\nconst M: &str = \"h7/a_one: why\";\n",
        &[],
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

#[test]
fn every_code_the_core_defines_is_in_the_registry() {
    let registry = support::installed_registry();
    let mut report = String::new();
    for file in core_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        for (line, code) in unregistered_definitions(&text, &registry) {
            report.push_str(&format!("{}:{line}: {code}\n", file.display()));
        }
    }
    assert!(
        report.is_empty(),
        "codes defined in the core but not in the registry (a code is h7/ then lower-case \
         snake_case; register it in h7_errors::BUILTIN or the schema):\n{report}"
    );
}

#[test]
fn a_definition_the_registry_does_not_hold_is_reported() {
    let registry = support::installed_registry();
    let known = BUILTIN[0].code.as_str();
    // (text, the definitions reported as (line, code)).
    let cases: [(String, Vec<(usize, String)>); 4] = [
        (format!("pub const K: &str = \"{known}\";\n"), vec![]),
        (
            "pub const E: &str = \"h7/backend-exited\";\n".to_string(),
            vec![(1, "h7/backend-exited".to_string())],
        ),
        (
            "pub const U: &str = \"h7/Backend_exited\";\n".to_string(),
            vec![(1, "h7/Backend_exited".to_string())],
        ),
        (
            "pub const N: &str = \"h7/zz_never_registered\";\n".to_string(),
            vec![(1, "h7/zz_never_registered".to_string())],
        ),
    ];
    for (text, want) in &cases {
        assert_eq!(&unregistered_definitions(text, &registry), want, "{text}");
    }
}

#[test]
fn the_registry_builds_from_builtin_and_the_generated_specs() {
    // `from_parts` refuses a code twice, in one part or across both.
    let specs = h7_services_api::error_specs::SPECS;
    let registry = Registry::from_parts(&[BUILTIN, specs]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(registry.len(), BUILTIN.len() + specs.len());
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
