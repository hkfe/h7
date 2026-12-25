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

/// Every hit in `text` as (line number, rule name). Stops at a
/// `#[cfg(test)]` that opens an inline test module; a `#[cfg(test)]` on a
/// single item (`#[cfg(test)] use ...`) or on a `mod x;` declaration skips
/// only that item.
fn scan(text: &str, rules: &[(&'static str, Regex)]) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut allowed_by_previous = false;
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
            // An inline test module runs to the end of the file; a
            // `mod x;` declaration is one line, and the file goes on.
            if module.is_some_and(|m| !m.trim_end().ends_with(';')) {
                break;
            }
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
    let rules = rules();
    for (rule, bad) in [
        ("Result with a text or boxed error", "fn f() -> Result<(), String> {"),
        ("Result with a text or boxed error", "pub fn g() -> Result<Vec<u8>, &'static str> {"),
        ("Result with a text or boxed error", "fn h() -> Result<u8, Box<dyn std::error::Error>> {"),
        ("Result with a text or boxed error", "fn i() -> io::Result<u8>; fn j() -> Result<T, Box<dyn Error + Send + Sync>>"),
        ("Result with a text or boxed error", "fn k() -> Result<(u8, u16), String> {"),
        ("Result with a text or boxed error", "fn l() -> Result<Vec<Vec<u8>>, String> {"),
        ("Result with a text or boxed error", "fn m() -> Result<T, std::string::String> {"),
        ("Result with a text or boxed error", "fn n() -> Result<T, Box<dyn core::error::Error>> {"),
        ("Result with a text or boxed error", "fn o() -> Result<HashMap<u32, String>, String> {"),
        ("Err built from text", r#"return Err("nope".into());"#),
        ("Err built from text", r#"Err(format!("bad {x}"))"#),
        ("Err built from text", "Err(why.to_string())"),
        ("Err built from text", "Err(self.name.to_string())"),
        ("error turned into text", ".map_err(|e| e.to_string())?;"),
        ("error turned into text", ".map_err(|e| e.source.to_string())?;"),
        ("error replaced by text", r#".map_err(|_| "no")?;"#),
        ("error replaced by text", r#".map_err(|e| format!("read: {e}"))?;"#),
        ("error replaced by text", r#".map_err(|_| String::from("x"))?;"#),
        ("anyhow or eyre", r#"anyhow::bail!("x")"#),
        ("anyhow or eyre", r#"let e = anyhow!("x");"#),
        ("anyhow or eyre", "use color_eyre::Result;"),
        ("io::Error from text", r#"return Err(std::io::Error::other(format!("x")));"#),
        ("io::Error from text", r#".ok_or_else(|| io::Error::other("not open"))?;"#),
        ("io::Error from text", r#"return Err(Error::other("x"));"#),
        ("catch-all text variant", "    Other(String),"),
        ("catch-all text variant", "    Message(String),"),
        ("catch-all text variant", "    Unknown(String),"),
        ("catch-all text variant", "    Other(&'static str),"),
        ("catch-all text variant", "    Other { message: String },"),
        ("text or boxed error alias", "type BoxError = Box<dyn std::error::Error + Send + Sync>;"),
        ("text or boxed error alias", "type ErrMsg = String;"),
        ("text or boxed error alias", "pub type Error = std::string::String;"),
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
