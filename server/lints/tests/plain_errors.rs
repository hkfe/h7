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

const RESULT_RULE: &str = "Result with a text or boxed error";
const ERR_RULE: &str = "Err built from text";
const TO_TEXT_RULE: &str = "error turned into text";
const REPLACED_RULE: &str = "error replaced by text";
const ANYHOW_RULE: &str = "anyhow or eyre";
const IO_RULE: &str = "io::Error from text";
const CATCH_ALL_RULE: &str = "catch-all text variant";
const ALIAS_RULE: &str = "text or boxed error alias";

/// Text errors written so a one-line scan might not see them: (rule, the
/// line it must be reported on, text). Every case is a real way to hand a
/// caller a `String` instead of a coded error.
const EVASIONS: &[(&str, usize, &str)] = &[
    // The error type on a later line of a multi-line signature.
    (RESULT_RULE, 3, "fn f(\n    path: &Path,\n) -> Result<Config, String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<\n    Config,\n    String,\n> {"),
    (RESULT_RULE, 1, "fn f() -> Result<Config,\n                 String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<\n    Config,\n    String\n> {"),
    // `where` clauses.
    (RESULT_RULE, 1, "fn f<T>(x: T) -> Result<T, String>\nwhere\n    T: Clone,\n{"),
    (RESULT_RULE, 2, "fn f<T>(x: T)\n-> Result<\n    T,\n    String,\n>\nwhere\n    T: Clone,\n{"),
    // `impl Trait` arguments and returns.
    (RESULT_RULE, 1, "fn f(x: impl Into<String>) -> Result<(), String> {"),
    (RESULT_RULE, 1, "fn f(cb: impl Fn(u8) -> Result<u8, String>) {"),
    (RESULT_RULE, 1, "fn f() -> impl Future<Output = Result<(), String>> {"),
    // `pub(crate)` and `async fn`.
    (RESULT_RULE, 1, "pub(crate) async fn f() -> Result<(), String> {"),
    (RESULT_RULE, 3, "pub(crate) async fn f(\n    &self,\n) -> Result<\n    Vec<u8>,\n    &'static str,\n> {"),
    // Trait method declarations.
    (RESULT_RULE, 2, "trait Load {\n    fn load(&self) -> Result<Config, String>;\n}"),
    (RESULT_RULE, 4, "trait Load {\n    fn load(\n        &self,\n    ) -> Result<\n        Config,\n        Box<dyn std::error::Error + Send + Sync + 'static>,\n    >;\n}"),
    // Boxed errors and other spellings of the text types.
    (RESULT_RULE, 1, "fn f() -> Result<(), Box<dyn Error + Send + Sync + 'static>> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), Box<dyn ::std::error::Error>> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), Box<dyn StdError + Send + Sync>> {"),
    (RESULT_RULE, 1, "fn f() -> Result<u8, &'a str> {"),
    (RESULT_RULE, 1, "fn f() -> Result<u8, alloc::string::String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), Cow<'static, str>> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), Box<str>> {"),
    (RESULT_RULE, 1, "fn f() -> std::result::Result<u8, String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), /* why */ String> {"),
    // Ok types the old pattern could not balance.
    (RESULT_RULE, 1, "fn f() -> Result<Vec<Vec<Vec<u8>>>, String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<HashMap<Vec<u8>, Vec<u8>>, String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<((u8, u8), u8), String> {"),
    (RESULT_RULE, 1, "fn f() -> Result<Box<dyn Fn() -> u8>, String> {"),
    // A turbofish, and an alias whose error defaults to text.
    (RESULT_RULE, 1, "let r = Result::<(), String>::Ok(());"),
    (RESULT_RULE, 1, "type Result<T, E = String> = std::result::Result<T, E>;"),
    // `Err(format!(..))` and `Err("..".into())` split over lines.
    (ERR_RULE, 1, "return Err(\n    format!(\"bad {x}\"),\n);"),
    (ERR_RULE, 1, "return Err(\n    \"nope\".into(),\n);"),
    (ERR_RULE, 1, "Err(\n    why.to_string(),\n)"),
    (ERR_RULE, 1, "Err(String::from(\"x\"))"),
    (ERR_RULE, 1, "Err(std::format!(\"x\"))"),
    (ERR_RULE, 1, "Err(concat!(\"a\", \"b\"))"),
    (ERR_RULE, 1, "Err::<(), String>(format!(\"x\"))"),
    (ERR_RULE, 1, "Err(r\"raw text\")"),
    (ERR_RULE, 1, "macro_rules! fail { ($m:expr) => { Err($m.to_string()) } }"),
    // An Option turned into a text error.
    (ERR_RULE, 1, "let v = opt.ok_or(\"missing\")?;"),
    (ERR_RULE, 1, "let v = opt.ok_or_else(|| format!(\"missing {k}\"))?;"),
    (ERR_RULE, 1, "let v = opt\n    .ok_or_else(|| \"no `}`\".to_string())?;"),
    // `.map_err(|e| e.to_string())` and `.map_err(|_| "x")` across lines.
    (TO_TEXT_RULE, 1, ".map_err(\n    |e| e.to_string(),\n)?;"),
    (TO_TEXT_RULE, 1, ".map_err(|e| {\n    e.to_string()\n})?;"),
    (TO_TEXT_RULE, 1, ".map_err(ToString::to_string)?;"),
    (TO_TEXT_RULE, 1, ".map_err(|e| e.to_string().into())?;"),
    (REPLACED_RULE, 1, ".map_err(|_| \"x\")?;"),
    (REPLACED_RULE, 1, ".map_err(\n    |_| \"x\",\n)?;"),
    (REPLACED_RULE, 1, ".map_err(|e| {\n    format!(\"read: {e}\")\n})?;"),
    (REPLACED_RULE, 1, ".map_err(|_| std::format!(\"x\"))?;"),
    // anyhow and eyre imports and aliases.
    (ANYHOW_RULE, 1, "use anyhow::Result;"),
    (ANYHOW_RULE, 1, "use anyhow::Result as R;"),
    (ANYHOW_RULE, 1, "use eyre::Result as R;"),
    (ANYHOW_RULE, 1, "use eyre::{Result, WrapErr};"),
    (ANYHOW_RULE, 1, "use ::anyhow::Error as Failure;"),
    (ANYHOW_RULE, 1, "pub type R<T> = anyhow::Result<T>;"),
    (ANYHOW_RULE, 1, "use {\n    anyhow::Context,\n    std::io,\n};"),
    (ANYHOW_RULE, 1, "extern crate anyhow as failure;"),
    // io::Error from text.
    (IO_RULE, 1, "Err(io::Error::other(format!(\"x {y}\")))"),
    (IO_RULE, 1, "io::Error::new(io::ErrorKind::Other, \"text\")"),
    (IO_RULE, 1, "std::io::Error::new(kind, \"text\")"),
    (IO_RULE, 1, "io::Error::new(\n    io::ErrorKind::InvalidData,\n    format!(\"bad {n}\"),\n)"),
    (IO_RULE, 1, "io::Error::other(\n    \"not open\",\n)"),
    (IO_RULE, 1, "io::Error::other(e.to_string())"),
    // Catch-all variants, with a doc comment or attribute in between.
    (CATCH_ALL_RULE, 2, "    /// Anything else.\n    Other(String),"),
    (CATCH_ALL_RULE, 3, "    #[error(\"{0}\")]\n    /// Anything else.\n    Message(String),"),
    (CATCH_ALL_RULE, 1, "    Other(\n        /// The text.\n        String,\n    ),"),
    (CATCH_ALL_RULE, 1, "    Other {\n        /// What went wrong.\n        message: String,\n    },"),
    (CATCH_ALL_RULE, 1, "    Custom(&'a str),"),
    (CATCH_ALL_RULE, 1, "    Other(Box<str>),"),
    (CATCH_ALL_RULE, 1, "    Other(Cow<'static, str>),"),
    (CATCH_ALL_RULE, 1, "    Internal(String),"),
    (CATCH_ALL_RULE, 1, "    Error(String),"),
    // Aliases.
    (ALIAS_RULE, 1, "pub type Error = String;"),
    (ALIAS_RULE, 1, "type BoxErr = Box<dyn std::error::Error>;"),
    (ALIAS_RULE, 1, "type Err = String;"),
    (ALIAS_RULE, 1, "pub(crate) type BoxError = Box<dyn ::std::error::Error + Send>;"),
    (ALIAS_RULE, 1, "type ErrorText<'a> = &'a str;"),
    (ALIAS_RULE, 1, "type DynError = Box<dyn StdError>;"),
    (ALIAS_RULE, 1, "pub type Error =\n    String;"),
];

#[test]
fn evasion_corpus_is_caught() {
    let rules = rules();
    let mut missed = String::new();
    for (rule, line, text) in EVASIONS {
        let hits = scan(text, &rules);
        if !hits.contains(&(*line, *rule)) {
            missed.push_str(&format!("{rule} @ line {line}: {text:?} -> {hits:?}\n"));
        }
    }
    assert!(missed.is_empty(), "missed evasions:\n{missed}");
}

/// Typed errors and text that only looks like a violation: none may hit.
const LOOKALIKES: &[&str] = &[
    "fn f() -> Result<String, H7Error> {",
    "fn f() -> Result<Vec<String>, ConfigError> {",
    "fn f() -> Result<(), ConfigError> {\n    Err(ConfigError::Bad { key: key.to_string(), why: String::new() })\n}",
    "pub enum ConfigError {\n    Bad { key: String, why: String },\n    Rate { at: Source, key: String, problem: &'static str },\n    UnknownField(String),\n    Read(std::io::Error),\n}",
    "type Source = Box<dyn StdError + Send + Sync + 'static>;",
    "pub type Source = Box<dyn std::error::Error + Send + Sync>;",
    "type ErrorCode = u16;",
    "fn f<'a>(s: &'a str) -> Result<&'a str, H7Error> {",
    "fn f<E>() -> Result<(), E>\nwhere\n    E: From<String>,\n{",
    "fn to_string(&self) -> String {",
    ".ok_or(ConfigError::Missing)?;",
    ".ok_or_else(|| ConfigError::Missing { key: key.to_string() })?;",
    ".map_err(|e| { tracing::warn!(?e); ConfigError::Io })?;",
    "Err(e.into())",
    "enum Kind {\n    Message(MessageId),\n    Other(Code),\n}",
    // Strings and comments that hold the patterns.
    "let help = \"return Result<(), String> or anyhow::bail!\";",
    "#[error(\"Err(format!(..)) is not allowed\")]",
    "let s = \"a \\\"quoted\\\" Result<(), String> here\";",
    "let x = 1; // returns Result<(), String> in 0.5",
    "/* fn f() -> Result<(), String> */",
    "/*\n * fn f() -> Result<(), String>\n * Err(format!(\"x\"))\n */",
    "/* outer /* inner */ Result<(), String> */",
    "/// Never `Other(String)`:\n/// type Error = String;",
    // Raw strings, byte strings and char literals.
    "let t = r#\"fn f() -> Result<(), String> { Err(\"x\".into()) }\"#;",
    "let t = r\"\n    Other(String),\n    type Error = String;\n\";",
    "let t = r##\"a \"# b Result<(), String>\"##;",
    "let b = b\"anyhow::bail!\";",
    "let q = '\"'; fn f() -> Result<(), ConfigError> { Err(ConfigError::X) }",
    "let q = '\\''; let r = \"Err(format!(x))\";",
];

#[test]
fn lookalikes_pass() {
    let rules = rules();
    let mut hit = String::new();
    for text in LOOKALIKES {
        let hits = scan(text, &rules);
        if !hits.is_empty() {
            hit.push_str(&format!("{text:?} -> {hits:?}\n"));
        }
    }
    assert!(hit.is_empty(), "false hits:\n{hit}");
}

#[test]
fn code_after_a_test_module_is_still_linted() {
    let rules = rules();
    for (text, line) in [
        (
            "#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n\nfn bad() -> Result<(), String> { Ok(()) }\n",
            6,
        ),
        (
            "#[cfg(test)] mod tests {}\nfn bad() -> Result<(), String> { Ok(()) }\n",
            2,
        ),
        (
            "#[cfg(test)]\nmod tests {\n    const S: &str = \"}\";\n    const C: char = '{';\n    fn t() -> Result<(), String> { Ok(()) }\n}\nfn bad() -> Result<(), String> { Ok(()) }\n",
            7,
        ),
    ] {
        assert_eq!(scan(text, &rules), vec![(line, RESULT_RULE)], "{text}");
    }
    // Test code inside the module is still skipped.
    let inside = "#[cfg(test)]\nmod tests {\n    fn t() -> Result<(), String> { Ok(()) }\n    mod deeper {\n        fn u() -> Result<(), String> { Ok(()) }\n    }\n}\n";
    assert!(scan(inside, &rules).is_empty());
}

/// One line per rule family that a planted-violation sweep can insert at
/// any item boundary. Each hits exactly one rule.
const PLANTS: &[(&str, &str)] = &[
    (RESULT_RULE, "fn zz_planted() -> Result<(), String> { todo!() }"),
    (ERR_RULE, "fn zz_planted() { drop(Err::<(), _>(format!(\"zz\"))) }"),
    (ALIAS_RULE, "type ZzPlantedError = String;"),
    (ANYHOW_RULE, "use anyhow::Result as ZzPlanted;"),
    (
        TO_TEXT_RULE,
        "fn zz_planted() { drop(\"1\".parse::<u8>().map_err(|e| e.to_string())) }",
    ),
];

#[test]
fn each_plant_hits_one_rule() {
    let rules = rules();
    for (rule, line) in PLANTS {
        assert_eq!(scan(line, &rules), vec![(1, *rule)], "{line}");
    }
}

/// The first line of the file's test module, found without the scanner:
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

/// What a line starts inside, for [`plant_points`].
#[derive(Clone, Copy, PartialEq)]
enum In {
    Code,
    Str,
    RawStr(usize),
    Comment(usize),
}

/// Where a planted line sits between items: the previous code line ends an
/// item (`}` or `;`) or there is none, no bracket is open, the line does
/// not start inside a literal or block comment, and the line above is not
/// an attribute or an allow mark. Brackets and literals come from a small
/// counter of its own, independent of `scan`.
fn plant_points(lines: &[&str], before: usize) -> Vec<usize> {
    let mut points = Vec::new();
    let mut depth = 0i64;
    let mut last_code_end: Option<char> = None;
    let mut state = In::Code;
    for (k, line) in lines.iter().enumerate().take(before + 1) {
        let prev = if k == 0 { "" } else { lines[k - 1].trim() };
        let after_item = matches!(last_code_end, None | Some('}' | ';'));
        if state == In::Code
            && depth == 0
            && after_item
            && !prev.starts_with("#[")
            && !prev.contains(ALLOW)
        {
            points.push(k);
        }
        let c: Vec<char> = line.chars().collect();
        let at = |j: usize| c.get(j).copied().unwrap_or('\0');
        let mut i = 0;
        while i < c.len() {
            match state {
                In::Str => {
                    match c[i] {
                        '\\' => i += 1,
                        '"' => state = In::Code,
                        _ => {}
                    }
                    i += 1;
                }
                In::RawStr(hashes) => {
                    if c[i] == '"' && (1..=hashes).all(|h| at(i + h) == '#') {
                        state = In::Code;
                        i += hashes;
                    }
                    i += 1;
                }
                In::Comment(nest) => {
                    if c[i] == '*' && at(i + 1) == '/' {
                        state = if nest == 1 { In::Code } else { In::Comment(nest - 1) };
                        i += 1;
                    } else if c[i] == '/' && at(i + 1) == '*' {
                        state = In::Comment(nest + 1);
                        i += 1;
                    }
                    i += 1;
                }
                In::Code => {
                    let ch = c[i];
                    let word = |j: usize| c[j].is_alphanumeric() || c[j] == '_';
                    // `r"..."`, or `br"..."` / `cr"..."`, not the end of a name.
                    let word_before = i > 0
                        && word(i - 1)
                        && !(matches!(c[i - 1], 'b' | 'c') && (i < 2 || !word(i - 2)));
                    if ch == '/' && at(i + 1) == '/' {
                        break;
                    }
                    if ch == '/' && at(i + 1) == '*' {
                        state = In::Comment(1);
                        i += 2;
                        continue;
                    }
                    if ch == 'r' && !word_before && matches!(at(i + 1), '"' | '#') {
                        let mut j = i + 1;
                        while at(j) == '#' {
                            j += 1;
                        }
                        if at(j) == '"' {
                            state = In::RawStr(j - i - 1);
                            last_code_end = Some('"');
                            i = j + 1;
                            continue;
                        }
                    }
                    match ch {
                        '"' => state = In::Str,
                        '\'' if at(i + 1) == '\\' => {
                            i += 2;
                            while i + 1 < c.len() && c[i + 1] != '\'' {
                                i += 1;
                            }
                            i += 1;
                        }
                        '\'' if at(i + 2) == '\'' => i += 2,
                        '{' | '(' | '[' => depth += 1,
                        '}' | ')' | ']' => depth -= 1,
                        _ => {}
                    }
                    if !ch.is_whitespace() {
                        last_code_end = Some(ch);
                    }
                    i += 1;
                }
            }
        }
    }
    points
}

fn shifted(hits: &[(usize, &'static str)], at: usize) -> Vec<(usize, &'static str)> {
    hits.iter()
        .map(|&(line, rule)| (if line > at { line + 1 } else { line }, rule))
        .collect()
}

fn rule_order(rule: &str) -> usize {
    RULES.iter().position(|(name, _)| *name == rule).unwrap_or(usize::MAX)
}

#[test]
fn planted_violations_are_found_in_every_core_file() {
    let rules = rules();
    let mut files = core_files();
    files.sort();
    files.truncate(200);
    assert!(files.len() >= 20, "too few core files: {}", files.len());
    let mut failures = String::new();
    let mut planted = 0;
    for (n, file) in files.iter().enumerate() {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        let base = scan(&text, &rules);
        let before = test_module_start(&lines).unwrap_or(lines.len() - 1);
        let points = plant_points(&lines, before);
        let (Some(&start), Some(&end)) = (points.first(), points.last()) else {
            failures.push_str(&format!("{}: no place to plant\n", file.display()));
            continue;
        };
        let mid = *points
            .iter()
            .min_by_key(|&&k| k.abs_diff(before / 2))
            .unwrap_or(&start);
        let (rule, plant) = PLANTS[n % PLANTS.len()];
        for k in [start, mid, end] {
            let mut planted_lines = lines.clone();
            planted_lines.insert(k, plant);
            let got = scan(&planted_lines.join("\n"), &rules);
            let mut want = shifted(&base, k);
            want.push((k + 1, rule));
            want.sort_by_key(|&(line, rule)| (line, rule_order(rule)));
            want.dedup();
            if got != want {
                failures.push_str(&format!(
                    "{} planted at line {}: want {want:?}, got {got:?}\n",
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
#[ignore = "needs types: an alias with a plain name (`type Failure = String`) looks like `type Name = String`; a regex cannot tell an error alias from a text alias"]
fn ignored_plain_named_text_alias() {
    let text = "type Failure = String;\nfn f() -> Result<(), Failure> {";
    assert!(!scan(text, &rules()).is_empty());
}

#[test]
#[ignore = "needs types: `Err(msg.into())` is text only when `msg` is a &str or String; `.into()` on a typed error is the common, good case"]
fn ignored_err_from_text_variable() {
    let text = "let msg = \"bad\";\nreturn Err(msg.into());";
    assert!(scan(text, &rules()).iter().any(|(l, _)| *l == 2));
}

#[test]
#[ignore = "needs types: `io::Error::new(kind, msg)` with `msg: String` is text; with a typed error it is the right way to wrap one"]
fn ignored_io_error_from_text_variable() {
    let text = "let msg = format!(\"x\");\nio::Error::new(io::ErrorKind::Other, msg)";
    assert!(scan(text, &rules()).iter().any(|(l, _)| *l == 2));
}

#[test]
#[ignore = "needs data flow: a closure or helper that builds the text (`let whole = || format!(..); Err(whole())`, as in services/gen/src/types.rs) hides the text from the Err site"]
fn ignored_text_built_by_a_closure() {
    let text = "let whole = || format!(\"x\");\nreturn Err(whole());";
    assert!(scan(text, &rules()).iter().any(|(l, _)| *l == 2));
}

#[test]
#[ignore = "needs macro expansion: a macro that writes the type (`text_result!(String)`) never spells `Result<_, String>`"]
fn ignored_type_written_by_a_macro() {
    let text = "macro_rules! text_result { ($t:ty) => { Result<(), $t> } }\nfn f() -> text_result!(String) {";
    assert!(scan(text, &rules()).iter().any(|(l, _)| *l == 2));
}
