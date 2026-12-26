#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2 "one registry", plan 11a Decision 8): every `"h7/<name>"`
//! code the 0.6 core uses is in the error registry: `h7_errors::BUILTIN`
//! plus the schema's parts (`h7_services_api::error_specs::SPECS`), as the
//! server installs it. The folder walk and the test-module rules are the
//! same as `plain_errors.rs`.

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
    "threads",
    "server-06",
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
/// skipped. An inline `#[cfg(test)]` module is skipped up to its closing
/// brace (other attributes may sit between the two); a `#[cfg(test)]` on a
/// single item or a `mod x;` declaration skips that line only.
fn codes_in(text: &str, re: &Regex) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut n = 0;
    while n < lines.len() {
        let trimmed = lines[n].trim_start();
        if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
            let rest = rest.trim_start();
            let mut at = n;
            let mut module = rest;
            if rest.is_empty() {
                // Skip further attributes to the item they decorate.
                at += 1;
                while lines
                    .get(at)
                    .is_some_and(|l| l.trim_start().starts_with("#["))
                {
                    at += 1;
                }
                module = lines.get(at).map_or("", |l| l.trim_start());
            }
            if is_mod(module) && !module.trim_end().ends_with(';') {
                n = skip_block(&lines, at);
            } else {
                n += 1;
            }
            continue;
        }
        if !trimmed.starts_with("//") {
            for c in re.captures_iter(lines[n]) {
                found.push((n + 1, c[1].to_string()));
            }
        }
        n += 1;
    }
    found
}

/// The index of the line after the block that opens at or after `start`.
fn skip_block(lines: &[&str], start: usize) -> usize {
    let mut depth = 0usize;
    let mut opened = false;
    for (i, line) in lines.iter().enumerate().skip(start) {
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        if opened && depth == 0 {
            return i + 1;
        }
    }
    lines.len()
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
    let registry =
        h7_errors::Registry::from_parts(&[h7_errors::BUILTIN, h7_services_api::error_specs::SPECS])
            .unwrap();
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
