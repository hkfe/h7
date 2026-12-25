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
