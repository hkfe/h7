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
];

const ALLOW: &str = "h7-lint: allow(plain-error)";

/// `Unknown(String)` is not a catch-all: in a typed enum it names the
/// thing that was not known (`TypeError::Unknown(name)`), so it passes.
const RULES: &[(&str, &str)] = &[
    (
        "Result with a text or boxed error",
        r"Result<[^,<>]*(<[^<>]*>)?[^,<>]*,\s*(String|&'static str|&str|Box<dyn\s+(std::error::)?Error[^>]*>)\s*>",
    ),
    (
        "Err built from text",
        r#"Err\(\s*(format!|"|String::from|[a-z_]+\.to_string\(\))"#,
    ),
    (
        "error turned into text",
        r"map_err\(\s*\|[^|]*\|\s*[a-z_]+\.to_string\(\)\s*\)",
    ),
    (
        "error replaced by text",
        r#"map_err\(\s*\|[^|]*\|\s*(format!|")"#,
    ),
    ("anyhow or eyre", r"\b(anyhow|eyre)\s*(::|!)"),
    (
        "io::Error from text",
        r#"io::Error::(other|new)\([^)]*(format!|")"#,
    ),
    (
        "catch-all text variant",
        r"^\s*(Other|Message|Msg|Generic|Custom)\s*\(\s*String\s*\)",
    ),
    (
        "text or boxed error alias",
        r"\btype\s+\w*Err(or)?\w*\s*(<[^>]*>)?\s*=\s*(String|&'static str|&str|Box<dyn\s+(std::error::)?Error\b)",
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

/// Every hit in `text` as (line number, rule name). Stops at a
/// `#[cfg(test)]` that opens a test module; a `#[cfg(test)]` on a single
/// item (`#[cfg(test)] use ...`) skips only its own line.
fn scan(text: &str, rules: &[(&'static str, Regex)]) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut allowed_by_previous = false;
    for (n, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("#[cfg(test)]") {
            let next = lines.get(n + 1).map_or("", |l| l.trim_start());
            if is_mod(rest.trim_start()) || is_mod(next) {
                break;
            }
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
    }
    found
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
            if name.ends_with(".rs") && name != "tests.rs" && name != "build.rs" {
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
    // Integration tests are not core code.
    assert!(!has("errors/tests/code.rs"), "{files:?}");
    assert!(!has("errors/tests/registry.rs"), "{files:?}");
}

#[test]
fn each_rule_catches_its_pattern() {
    let rules = rules();
    for bad in [
        "fn f() -> Result<(), String> {",
        "pub fn g() -> Result<Vec<u8>, &'static str> {",
        "fn h() -> Result<u8, Box<dyn std::error::Error>> {",
        "fn i() -> io::Result<u8>; fn j() -> Result<T, Box<dyn Error + Send + Sync>>",
        r#"return Err("nope".into());"#,
        r#"Err(format!("bad {x}"))"#,
        "Err(why.to_string())",
        ".map_err(|e| e.to_string())?;",
        r#".map_err(|_| "no")?;"#,
        r#".map_err(|e| format!("read: {e}"))?;"#,
        r#"anyhow::bail!("x")"#,
        r#"let e = anyhow!("x");"#,
        r#"return Err(std::io::Error::other(format!("x")));"#,
        r#".ok_or_else(|| io::Error::other("not open"))?;"#,
        "    Other(String),",
        "    Message(String),",
        "type BoxError = Box<dyn std::error::Error + Send + Sync>;",
        "pub type Result<T> = std::result::Result<T, String>;",
    ] {
        assert!(!scan(bad, &rules).is_empty(), "missed: {bad}");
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
        "    Unknown(String),",
        "    Rate { at: Source, key: String, problem: &'static str },",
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
}
