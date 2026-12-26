#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2, 18): no plain-string errors in the 0.6 core crates.
//! Errors are coded `thiserror` enums or `h7_errors::H7Error`, never a
//! `String`, a `&str`, a boxed `dyn Error` or anyhow/eyre.

use std::path::{Path, PathBuf};

use regex::Regex;

/// Folders under `server/` that hold 0.6 core crates. The old 0.5 crates
/// (`server/h7-*`) are not checked.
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

const ALLOW: &str = "h7-lint: allow(plain-error)";

/// Text error types: a `String`, a `&str` or a boxed `dyn Error`.
const RULES: &[(&str, &str)] = &[
    (
        "Result with a text or boxed error",
        r"Result<(\([^()]*\)|[^,<>()]*(<[^<>]*(<[^<>]*>)?[^<>]*>)?[^,<>]*),\s*((std::string::)?String|&'static str|&str|Box<dyn\s+((std|core)::error::)?Error[^>]*>)\s*>",
    ),
    (
        "Err built from text",
        r#"Err\(\s*(format!|"|String::from|[a-z_][\w.]*\.to_string\(\))"#,
    ),
    (
        "error turned into text",
        r"map_err\(\s*\|[^|]*\|\s*[a-z_][\w.]*\.to_string\(\)\s*\)",
    ),
    (
        "error replaced by text",
        r#"map_err\(\s*\|[^|]*\|\s*(format!|"|String::from)"#,
    ),
    ("anyhow or eyre", r"(\b|_)(anyhow|eyre)\s*(::|!)"),
    (
        "io::Error from text",
        r#"\bError::(other|new)\([^)]*(format!|")"#,
    ),
    (
        "catch-all text variant",
        r"^\s*(Other|Message|Msg|Generic|Custom|Unknown)\s*(\(\s*(String|&'static str|&str)\s*\)|\{\s*\w+\s*:\s*(String|&'static str|&str)\s*,?\s*\})",
    ),
    (
        "text or boxed error alias",
        r"\btype\s+\w*Err(or)?\w*\s*(<[^>]*>)?\s*=\s*((std::string::)?String|&'static str|&str|Box<dyn\s+((std|core)::error::)?Error\b)",
    ),
];

fn rules() -> Vec<(&'static str, Regex)> {
    RULES
        .iter()
        .map(|(name, pattern)| (*name, Regex::new(pattern).unwrap()))
        .collect()
}

fn is_mod(line: &str) -> bool {
    ["mod ", "pub mod ", "pub(crate) mod "]
        .iter()
        .any(|p| line.starts_with(p))
}

/// Every hit in `text` as (line number, rule name). An inline
/// `#[cfg(test)]` module is skipped up to its closing brace (other
/// attributes may sit between the two); a `#[cfg(test)]` on a single item
/// (`#[cfg(test)] use ...`) or on a `mod x;` declaration skips only that
/// item.
fn scan(text: &str, rules: &[(&'static str, Regex)]) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut allowed_by_previous = false;
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n];
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
            let rest = rest.trim_start();
            let mut at = n;
            let mut module = rest;
            if rest.is_empty() {
                at += 1;
                while lines
                    .get(at)
                    .is_some_and(|l| l.trim_start().starts_with("#["))
                {
                    at += 1;
                }
                module = lines.get(at).map_or("", |l| l.trim_start());
            }
            n = if is_mod(module) && !module.trim_end().ends_with(';') {
                skip_block(&lines, at)
            } else {
                n + 1
            };
            // The skipped item uses up any allow mark above it.
            allowed_by_previous = false;
            continue;
        }
        let comment = trimmed.starts_with("//");
        let allows = line.contains(ALLOW);
        if !comment && !allows && !allowed_by_previous {
            for (name, re) in rules {
                if re.is_match(line) {
                    found.push((n + 1, *name));
                }
            }
        }
        allowed_by_previous = comment && allows;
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

fn repo_root() -> PathBuf {
    // server/lints -> the repository root.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn core_files() -> Vec<PathBuf> {
    let server = repo_root().join("server");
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
            // code; a `build.rs` module inside `src/` is linted.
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

#[test]
fn core_crates_have_no_plain_string_errors() {
    let rules = rules();
    let mut report = String::new();
    for file in core_files() {
        let text = std::fs::read_to_string(&file).unwrap();
        for (line, rule) in scan(&text, &rules) {
            report.push_str(&format!("{}:{line}: {rule}\n", file.display()));
        }
    }
    assert!(
        report.is_empty(),
        "plain-string errors in the core (return a coded thiserror enum or h7_errors::H7Error; \
         mark a real exception with `// {ALLOW} <why>`):\n{report}"
    );
}

#[test]
fn the_lint_sees_the_core_crates() {
    let files = core_files();
    let has = |end: &str| files.iter().any(|p| p.ends_with(Path::new(end)));
    assert!(has("errors/src/lib.rs"), "{files:?}");
    assert!(has("trace/src/logfile.rs"), "{files:?}");
    // A library module named build.rs is crate code, not a build script.
    assert!(has("services/gen/src/build.rs"), "{files:?}");
    // Integration tests are not core code.
    assert!(!has("errors/tests/code.rs"), "{files:?}");
    assert!(!has("errors/tests/registry.rs"), "{files:?}");
}

#[test]
fn each_rule_catches_its_pattern() {
    const RESULT: &str = "Result with a text or boxed error";
    const ERR: &str = "Err built from text";
    const TO_TEXT: &str = "error turned into text";
    const REPLACED: &str = "error replaced by text";
    const ANYHOW: &str = "anyhow or eyre";
    const IO: &str = "io::Error from text";
    const CATCH_ALL: &str = "catch-all text variant";
    const ALIAS: &str = "text or boxed error alias";
    let rules = rules();
    for (rule, bad) in [
        (RESULT, "fn f() -> Result<(), String> {"),
        (RESULT, "pub fn g() -> Result<Vec<u8>, &'static str> {"),
        (RESULT, "fn h() -> Result<u8, Box<dyn std::error::Error>> {"),
        (
            RESULT,
            "fn i() -> io::Result<u8>; fn j() -> Result<T, Box<dyn Error + Send + Sync>>",
        ),
        (RESULT, "fn k() -> Result<(u8, u16), String> {"),
        (RESULT, "fn l() -> Result<Vec<Vec<u8>>, String> {"),
        (RESULT, "fn m() -> Result<T, std::string::String> {"),
        (RESULT, "fn n() -> Result<T, Box<dyn core::error::Error>> {"),
        (RESULT, "fn o() -> Result<HashMap<u32, String>, String> {"),
        (ERR, r#"return Err("nope".into());"#),
        (ERR, r#"Err(format!("bad {x}"))"#),
        (ERR, "Err(why.to_string())"),
        (ERR, "Err(self.name.to_string())"),
        (TO_TEXT, ".map_err(|e| e.to_string())?;"),
        (TO_TEXT, ".map_err(|e| e.source.to_string())?;"),
        (REPLACED, r#".map_err(|_| "no")?;"#),
        (REPLACED, r#".map_err(|e| format!("read: {e}"))?;"#),
        (REPLACED, r#".map_err(|_| String::from("x"))?;"#),
        (ANYHOW, r#"anyhow::bail!("x")"#),
        (ANYHOW, r#"let e = anyhow!("x");"#),
        (ANYHOW, "use color_eyre::Result;"),
        (IO, r#"return Err(std::io::Error::other(format!("x")));"#),
        (IO, r#".ok_or_else(|| io::Error::other("not open"))?;"#),
        (IO, r#"return Err(Error::other("x"));"#),
        (CATCH_ALL, "    Other(String),"),
        (CATCH_ALL, "    Message(String),"),
        (CATCH_ALL, "    Unknown(String),"),
        (CATCH_ALL, "    Other(&'static str),"),
        (CATCH_ALL, "    Other { message: String },"),
        (
            ALIAS,
            "type BoxError = Box<dyn std::error::Error + Send + Sync>;",
        ),
        (ALIAS, "type ErrMsg = String;"),
        (ALIAS, "pub type Error = std::string::String;"),
    ] {
        assert!(
            scan(bad, &rules).iter().any(|(_, r)| *r == rule),
            "{rule} missed: {bad}"
        );
    }
}

#[test]
fn typed_errors_pass() {
    let rules = rules();
    for good in [
        "fn f() -> Result<(), ConfigError> {",
        "fn g() -> Result<HashMap<u32, String>, H7Error> {",
        "Err(ConfigError::NotATable { at: at.clone(), section: name })",
        ".map_err(|error| ConfigError::Toml { at: at.clone(), error })?;",
        "Err(e.into())",
        r#"let s: String = format!("x");"#,
        "// returns Result<(), String> in 0.5",
        "type Source = Box<dyn StdError + Send + Sync + 'static>;",
        "Err(serde::de::Error::custom(format_args!(\"x\")))",
        "Err(TraceError::UnknownExporter(item.to_string()))",
        ".ok_or_else(|| io::Error::other(LogFileError::NotOpen))?;",
        "    Read(std::io::Error),",
        "    Rate { at: Source, key: String, problem: &'static str },",
        "    UnknownField(String),",
        r#"H7Error::new(Code::new("cfg.bad"), "no such key")"#,
        "fn ok() -> Result<(u8, String), H7Error> {",
    ] {
        assert!(scan(good, &rules).is_empty(), "false hit: {good}");
    }
}

#[test]
fn allow_marks_and_test_modules_are_skipped() {
    let text = "// h7-lint: allow(plain-error) clap wants a String\n\
                fn parse(s: &str) -> Result<u8, String> { todo!() }\n\
                fn x() -> Result<(), String> { Ok(()) } // h7-lint: allow(plain-error) same\n\
                fn y() -> u8 { 1 }\n\
                #[cfg(test)]\n\
                mod tests { fn z() -> Result<(), String> { Ok(()) } }\n";
    assert!(scan(text, &rules()).is_empty());
    let after_mark = "// h7-lint: allow(plain-error) one line only\nfn a() {}\nfn b() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(
        scan(after_mark, &rules()),
        vec![(3, "Result with a text or boxed error")]
    );
    // A #[cfg(test)] on one item does not switch the lint off for the rest.
    let early = "#[cfg(test)]\nuse std::fmt;\nfn late() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(
        scan(early, &rules()),
        vec![(3, "Result with a text or boxed error")]
    );
    let same_line = "#[cfg(test)] use std::fmt;\nfn late() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(
        scan(same_line, &rules()),
        vec![(2, "Result with a text or boxed error")]
    );
    // A mark above a #[cfg(test)] item is used up by that item.
    let mark_then_item = "// h7-lint: allow(plain-error) x\n\
                          #[cfg(test)] use std::fmt;\n\
                          fn bad() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(
        scan(mark_then_item, &rules()),
        vec![(3, "Result with a text or boxed error")]
    );
    // A #[cfg(test)] `mod x;` declaration does not end the scan.
    for decl in [
        "#[cfg(test)] mod test_util;\nfn bad() -> Result<(), String> { Ok(()) }\n",
        "#[cfg(test)]\npub(crate) mod test_util;\n\nfn bad() -> Result<(), String> { Ok(()) }\n",
    ] {
        let line = decl.lines().count();
        assert_eq!(
            scan(decl, &rules()),
            vec![(line, "Result with a text or boxed error")],
            "{decl}"
        );
    }
}

#[test]
fn an_inline_test_module_is_skipped_to_its_end() {
    let rules = rules();
    let text = "#[cfg(test)]\n\
                #[allow(clippy::unwrap_used)]\n\
                mod tests {\n\
                    fn f() -> std::io::Result<()> { Err(std::io::Error::other(\"x\")) }\n\
                }\n\
                fn g() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(
        scan(text, &rules),
        vec![(6, "Result with a text or boxed error")]
    );
}
