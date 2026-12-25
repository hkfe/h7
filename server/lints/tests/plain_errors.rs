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

/// Text error types: a `String`, a `&str` or a boxed `dyn Error`. Each
/// pattern runs over the whole file with comments and literal contents
/// blanked (see [`code_only`]), so a match may span lines: a signature,
/// call or variant split by rustfmt is one match, reported on its first
/// line.
const RULES: &[(&str, &str)] = &[
    (
        "Result with a text or boxed error",
        // `Result<T, E>` (or `Result::<..>`, or an alias with `E = ..`)
        // whose E is text. T may hold generics three deep and tuples two
        // deep; `;`, `{` and `}` end a match, so it never leaves the item.
        r"Result\s*(?:::\s*)?<\s*(?:[^,<>(){};]|<(?:[^<>{};]|<(?:[^<>{};]|<[^<>{};]*>)*>)*>|\((?:[^(){};]|\([^(){};]*\))*\))*,\s*(?:\w+\s*=\s*)?(?:(?:(?:::)?(?:std|alloc)::string::)?String|&\s*(?:'\w+\s+)?str|Box<\s*str\s*>|(?:(?:std|alloc)::borrow::)?Cow<\s*'\w+\s*,\s*str\s*>|Box<\s*dyn\s+(?:(?:::)?(?:std|core)::error::)?\w*Error\b[^>]*>)\s*,?\s*>",
    ),
    (
        "Err built from text",
        // `Err(text)`, `.ok_or(text)` and `.ok_or_else(|| text)`.
        r#"Err\s*(?:::\s*<[^;{}]*?>\s*)?\(\s*(?:(?:[\w:]*::)?(?:format|concat)!|"|(?:[\w:]*::)?String::from|[$a-z_][\w.]*\.to_string\(\))|\.ok_or\s*\(\s*(?:(?:[\w:]*::)?(?:format|concat)!|"|(?:[\w:]*::)?String::from|[$a-z_][\w.]*\.to_string\(\))|\.ok_or_else\s*\(\s*(?:move\s*)?\|\|\s*\{?\s*(?:(?:[\w:]*::)?(?:format|concat)!|"|(?:[\w:]*::)?String::from|[$a-z_][\w.]*\.to_string\(\))"#,
    ),
    (
        "error turned into text",
        r"map_err\s*\(\s*(?:(?:move\s*)?\|[^|]*\|\s*\{?\s*[$a-z_][\w.]*\.to_string\(\)(?:\.into\(\))?\s*\}?\s*,?\s*\)|(?:[\w:]*::)?to_string\s*,?\s*\))",
    ),
    (
        "error replaced by text",
        r#"map_err\s*\(\s*(?:move\s*)?\|[^|]*\|\s*\{?\s*(?:(?:[\w:]*::)?(?:format|concat)!|"|(?:[\w:]*::)?String::from)"#,
    ),
    (
        "anyhow or eyre",
        r"(\b|_)(anyhow|eyre)\s*(::|!)|\bcrate\s+(anyhow|eyre)\b",
    ),
    (
        "io::Error from text",
        r#"\bError::(other|new)\s*\([^);{}]*(?:(?:[\w:]*::)?(?:format|concat)!|"|[$a-z_][\w.]*\.to_string\(\))"#,
    ),
    (
        "catch-all text variant",
        r"(?m)^[ \t]*(?:Other|Message|Msg|Generic|Custom|Unknown|Internal|Error)\s*(?:\(\s*(?:(?:(?:::)?(?:std|alloc)::string::)?String|&\s*(?:'\w+\s+)?str|Box<\s*str\s*>|(?:(?:std|alloc)::borrow::)?Cow<\s*'\w+\s*,\s*str\s*>)\s*,?\s*\)|\{\s*\w+\s*:\s*(?:(?:(?:::)?(?:std|alloc)::string::)?String|&\s*(?:'\w+\s+)?str|Box<\s*str\s*>|(?:(?:std|alloc)::borrow::)?Cow<\s*'\w+\s*,\s*str\s*>)\s*,?\s*\})",
    ),
    (
        "text or boxed error alias",
        r"\btype\s+\w*Err(?:or)?\w*\s*(?:<[^>]*>)?\s*=\s*(?:(?:(?:::)?(?:std|alloc)::string::)?String\b|&\s*(?:'\w+\s+)?str\b|Box<\s*str\s*>|(?:(?:std|alloc)::borrow::)?Cow<\s*'\w+\s*,\s*str\s*>|Box<\s*dyn\s+(?:(?:::)?(?:std|core)::error::)?\w*Error\b)",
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

/// `text` with every comment and the inside of every string, raw string
/// and char literal turned into spaces. Newlines stay, so line numbers do
/// not move; the quotes of a string stay, so `Err("..")` still reads as
/// an `Err` built from a literal.
fn code_only(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let n = c.len();
    let at = |j: usize| c.get(j).copied().unwrap_or('\0');
    let word = |j: usize| c[j].is_alphanumeric() || c[j] == '_';
    let mut out = String::with_capacity(text.len());
    let blank = |out: &mut String, from: usize, to: usize| {
        for &ch in &c[from..to.min(n)] {
            out.push(if matches!(ch, '\n' | '\r') { ch } else { ' ' });
        }
    };
    let mut i = 0;
    while i < n {
        let ch = c[i];
        if ch == '/' && at(i + 1) == '/' {
            let end = (i..n).find(|&j| c[j] == '\n').unwrap_or(n);
            blank(&mut out, i, end);
            i = end;
            continue;
        }
        if ch == '/' && at(i + 1) == '*' {
            let (mut j, mut depth) = (i, 0);
            while j < n {
                if c[j] == '/' && at(j + 1) == '*' {
                    depth += 1;
                    j += 2;
                } else if c[j] == '*' && at(j + 1) == '/' {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
            continue;
        }
        // Raw strings: r"..", r#".."#, br"..", cr"..".
        let raw_at = if ch == 'r' {
            Some(i)
        } else if matches!(ch, 'b' | 'c') && at(i + 1) == 'r' {
            Some(i + 1)
        } else {
            None
        };
        if let Some(r) = raw_at.filter(|_| i == 0 || !word(i - 1)) {
            let mut open = r + 1;
            while at(open) == '#' {
                open += 1;
            }
            if at(open) == '"' {
                let hashes = open - r - 1;
                let close = (open + 1..n)
                    .find(|&k| c[k] == '"' && (1..=hashes).all(|h| at(k + h) == '#'))
                    .unwrap_or(n);
                blank(&mut out, i, open);
                out.push('"');
                blank(&mut out, open + 1, close);
                if close < n {
                    out.push('"');
                    blank(&mut out, close + 1, close + 1 + hashes);
                }
                i = close + 1 + hashes;
                continue;
            }
        }
        if ch == '"' {
            let mut k = i + 1;
            while k < n && c[k] != '"' {
                k += if c[k] == '\\' { 2 } else { 1 };
            }
            out.push('"');
            blank(&mut out, i + 1, k);
            if k < n {
                out.push('"');
            }
            i = k + 1;
            continue;
        }
        // A char literal ('x', '\n', '\u{..}'); a lifetime ('a) is code.
        if ch == '\'' {
            let close = if at(i + 1) == '\\' {
                (i + 3..n).find(|&k| c[k] == '\'' || c[k] == '\n')
            } else if at(i + 2) == '\'' && at(i + 1) != '\n' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(k) = close.filter(|&k| c[k] == '\'') {
                out.push('\'');
                blank(&mut out, i + 1, k);
                out.push('\'');
                i = k + 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// The line of the `mod` that the `#[cfg(test)]` on line `at` (followed
/// by `rest` there) applies to: on that line or below it, past other
/// attributes and blank or comment lines. `None` for any other item.
fn test_module_line(lines: &[String], at: usize, rest: &str) -> Option<usize> {
    let mut rest = rest.trim();
    while let Some(after) = rest.strip_prefix("#[") {
        rest = after.split_once(']').map_or("", |(_, r)| r).trim_start();
    }
    if is_mod(rest) {
        return Some(at);
    }
    if !rest.is_empty() {
        return None;
    }
    let below = (at + 1..lines.len()).find(|&j| {
        let t = lines[j].trim();
        !(t.is_empty() || (t.starts_with("#[") && t.ends_with(']')))
    })?;
    is_mod(lines[below].trim()).then_some(below)
}

/// The last line of the block that opens on line `from` (the line where
/// its braces balance again), or the last line if they never do.
fn block_end(lines: &[String], from: usize) -> usize {
    let mut depth = 0i64;
    let mut opened = false;
    for (l, line) in lines.iter().enumerate().skip(from) {
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if opened && depth <= 0 {
            return l;
        }
    }
    lines.len().saturating_sub(1)
}

/// Every hit in `text` as (line number, rule name), in line order.
/// Comments and literal contents never hit. A `#[cfg(test)]` inline test
/// module is skipped up to its closing brace, and the code after it is
/// still linted (other attributes may sit between `#[cfg(test)]` and the
/// `mod`); a `#[cfg(test)]` on a single item (`#[cfg(test)] use
/// ...`) or on a `mod x;` declaration skips only that line. A hit is
/// allowed by a mark on one of its lines or on a comment line just above.
fn scan(text: &str, rules: &[(&'static str, Regex)]) -> Vec<(usize, &'static str)> {
    let raw: Vec<&str> = text.split('\n').collect();
    let mut lines: Vec<String> = code_only(text).split('\n').map(str::to_owned).collect();
    let mut i = 0;
    while i < lines.len() {
        let Some(rest) = lines[i].trim_start().strip_prefix("#[cfg(test)]") else {
            i += 1;
            continue;
        };
        let module = test_module_line(&lines, i, rest);
        // An inline test module runs to its closing brace; a `mod x;`
        // declaration or a single item is one line.
        let last = match module {
            Some(m) if !lines[m].trim_end().ends_with(';') => block_end(&lines, m),
            _ => i,
        };
        for line in &mut lines[i..=last] {
            line.clear();
        }
        i = last + 1;
    }
    // `->` and `=>` are not brackets: blank them so `<` and `>` balance.
    let code = lines.join("\n").replace("->", "  ").replace("=>", "  ");
    let starts: Vec<usize> = std::iter::once(0)
        .chain(code.match_indices('\n').map(|(o, _)| o + 1))
        .collect();
    let line_of = |offset: usize| starts.partition_point(|&s| s <= offset) - 1;
    let marked = |l: usize| raw.get(l).is_some_and(|r| r.contains(ALLOW));
    let mark_above = |l: usize| l > 0 && raw[l - 1].trim_start().starts_with("//") && marked(l - 1);
    let mut found = Vec::new();
    for (index, (_, re)) in rules.iter().enumerate() {
        for m in re.find_iter(&code) {
            let first = line_of(m.start());
            let last = line_of(m.end().saturating_sub(1).max(m.start()));
            if !mark_above(first) && !(first..=last).any(marked) {
                found.push((first, index));
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
        .into_iter()
        .map(|(line, index)| (line + 1, rules[index].0))
        .collect()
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
    (
        RESULT_RULE,
        3,
        "fn f(\n    path: &Path,\n) -> Result<Config, String> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<\n    Config,\n    String,\n> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<Config,\n                 String> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<\n    Config,\n    String\n> {",
    ),
    // `where` clauses.
    (
        RESULT_RULE,
        1,
        "fn f<T>(x: T) -> Result<T, String>\nwhere\n    T: Clone,\n{",
    ),
    (
        RESULT_RULE,
        2,
        "fn f<T>(x: T)\n-> Result<\n    T,\n    String,\n>\nwhere\n    T: Clone,\n{",
    ),
    // `impl Trait` arguments and returns.
    (
        RESULT_RULE,
        1,
        "fn f(x: impl Into<String>) -> Result<(), String> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f(cb: impl Fn(u8) -> Result<u8, String>) {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> impl Future<Output = Result<(), String>> {",
    ),
    // `pub(crate)` and `async fn`.
    (
        RESULT_RULE,
        1,
        "pub(crate) async fn f() -> Result<(), String> {",
    ),
    (
        RESULT_RULE,
        3,
        "pub(crate) async fn f(\n    &self,\n) -> Result<\n    Vec<u8>,\n    &'static str,\n> {",
    ),
    // Trait method declarations.
    (
        RESULT_RULE,
        2,
        "trait Load {\n    fn load(&self) -> Result<Config, String>;\n}",
    ),
    (
        RESULT_RULE,
        4,
        "trait Load {\n    fn load(\n        &self,\n    ) -> Result<\n        Config,\n        Box<dyn std::error::Error + Send + Sync + 'static>,\n    >;\n}",
    ),
    // Boxed errors and other spellings of the text types.
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<(), Box<dyn Error + Send + Sync + 'static>> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<(), Box<dyn ::std::error::Error>> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<(), Box<dyn StdError + Send + Sync>> {",
    ),
    (RESULT_RULE, 1, "fn f() -> Result<u8, &'a str> {"),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<u8, alloc::string::String> {",
    ),
    (RESULT_RULE, 1, "fn f() -> Result<(), Cow<'static, str>> {"),
    (RESULT_RULE, 1, "fn f() -> Result<(), Box<str>> {"),
    (
        RESULT_RULE,
        1,
        "fn f() -> std::result::Result<u8, String> {",
    ),
    (RESULT_RULE, 1, "fn f() -> Result<(), /* why */ String> {"),
    // Ok types the old pattern could not balance.
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<Vec<Vec<Vec<u8>>>, String> {",
    ),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<HashMap<Vec<u8>, Vec<u8>>, String> {",
    ),
    (RESULT_RULE, 1, "fn f() -> Result<((u8, u8), u8), String> {"),
    (
        RESULT_RULE,
        1,
        "fn f() -> Result<Box<dyn Fn() -> u8>, String> {",
    ),
    // A turbofish, and an alias whose error defaults to text.
    (RESULT_RULE, 1, "let r = Result::<(), String>::Ok(());"),
    (
        RESULT_RULE,
        1,
        "type Result<T, E = String> = std::result::Result<T, E>;",
    ),
    // `Err(format!(..))` and `Err("..".into())` split over lines.
    (ERR_RULE, 1, "return Err(\n    format!(\"bad {x}\"),\n);"),
    (ERR_RULE, 1, "return Err(\n    \"nope\".into(),\n);"),
    (ERR_RULE, 1, "Err(\n    why.to_string(),\n)"),
    (ERR_RULE, 1, "Err(String::from(\"x\"))"),
    (ERR_RULE, 1, "Err(std::format!(\"x\"))"),
    (ERR_RULE, 1, "Err(concat!(\"a\", \"b\"))"),
    (ERR_RULE, 1, "Err::<(), String>(format!(\"x\"))"),
    (ERR_RULE, 1, "Err(r\"raw text\")"),
    (
        ERR_RULE,
        1,
        "macro_rules! fail { ($m:expr) => { Err($m.to_string()) } }",
    ),
    // An Option turned into a text error.
    (ERR_RULE, 1, "let v = opt.ok_or(\"missing\")?;"),
    (
        ERR_RULE,
        1,
        "let v = opt.ok_or_else(|| format!(\"missing {k}\"))?;",
    ),
    (
        ERR_RULE,
        2,
        "let v = opt\n    .ok_or_else(|| \"no `}`\".to_string())?;",
    ),
    // `.map_err(|e| e.to_string())` and `.map_err(|_| "x")` across lines.
    (TO_TEXT_RULE, 1, ".map_err(\n    |e| e.to_string(),\n)?;"),
    (TO_TEXT_RULE, 1, ".map_err(|e| {\n    e.to_string()\n})?;"),
    (TO_TEXT_RULE, 1, ".map_err(ToString::to_string)?;"),
    (TO_TEXT_RULE, 1, ".map_err(|e| e.to_string().into())?;"),
    (REPLACED_RULE, 1, ".map_err(|_| \"x\")?;"),
    (REPLACED_RULE, 1, ".map_err(\n    |_| \"x\",\n)?;"),
    (
        REPLACED_RULE,
        1,
        ".map_err(|e| {\n    format!(\"read: {e}\")\n})?;",
    ),
    (REPLACED_RULE, 1, ".map_err(|_| std::format!(\"x\"))?;"),
    // anyhow and eyre imports and aliases.
    (ANYHOW_RULE, 1, "use anyhow::Result;"),
    (ANYHOW_RULE, 1, "use anyhow::Result as R;"),
    (ANYHOW_RULE, 1, "use eyre::Result as R;"),
    (ANYHOW_RULE, 1, "use eyre::{Result, WrapErr};"),
    (ANYHOW_RULE, 1, "use ::anyhow::Error as Failure;"),
    (ANYHOW_RULE, 1, "pub type R<T> = anyhow::Result<T>;"),
    (
        ANYHOW_RULE,
        2,
        "use {\n    anyhow::Context,\n    std::io,\n};",
    ),
    (ANYHOW_RULE, 1, "extern crate anyhow as failure;"),
    // io::Error from text.
    (IO_RULE, 1, "Err(io::Error::other(format!(\"x {y}\")))"),
    (IO_RULE, 1, "io::Error::new(io::ErrorKind::Other, \"text\")"),
    (IO_RULE, 1, "std::io::Error::new(kind, \"text\")"),
    (
        IO_RULE,
        1,
        "io::Error::new(\n    io::ErrorKind::InvalidData,\n    format!(\"bad {n}\"),\n)",
    ),
    (IO_RULE, 1, "io::Error::other(\n    \"not open\",\n)"),
    (IO_RULE, 1, "io::Error::other(e.to_string())"),
    // Catch-all variants, with a doc comment or attribute in between.
    (
        CATCH_ALL_RULE,
        2,
        "    /// Anything else.\n    Other(String),",
    ),
    (
        CATCH_ALL_RULE,
        3,
        "    #[error(\"{0}\")]\n    /// Anything else.\n    Message(String),",
    ),
    (
        CATCH_ALL_RULE,
        1,
        "    Other(\n        /// The text.\n        String,\n    ),",
    ),
    (
        CATCH_ALL_RULE,
        1,
        "    Other {\n        /// What went wrong.\n        message: String,\n    },",
    ),
    (CATCH_ALL_RULE, 1, "    Custom(&'a str),"),
    (CATCH_ALL_RULE, 1, "    Other(Box<str>),"),
    (CATCH_ALL_RULE, 1, "    Other(Cow<'static, str>),"),
    (CATCH_ALL_RULE, 1, "    Internal(String),"),
    (CATCH_ALL_RULE, 1, "    Error(String),"),
    // Aliases.
    (ALIAS_RULE, 1, "pub type Error = String;"),
    (ALIAS_RULE, 1, "type BoxErr = Box<dyn std::error::Error>;"),
    (ALIAS_RULE, 1, "type Err = String;"),
    (
        ALIAS_RULE,
        1,
        "pub(crate) type BoxError = Box<dyn ::std::error::Error + Send>;",
    ),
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
fn attributes_between_cfg_test_and_the_module_are_skipped() {
    let rules = rules();
    for text in [
        "#[cfg(test)]\n#[allow(clippy::unwrap_used, clippy::expect_used)]\nmod tests {\n    fn t() -> Result<(), String> { Ok(()) }\n}\nfn bad() -> Result<(), String> { Ok(()) }\n",
        "#[cfg(test)]\n/// Tests.\nmod tests {\n    fn t() -> Result<(), String> { Ok(()) }\n}\nfn bad() -> Result<(), String> { Ok(()) }\n",
        "#[cfg(test)] #[allow(dead_code)] mod tests {\n    fn t() -> Result<(), String> { Ok(()) }\n}\nfn bad() -> Result<(), String> { Ok(()) }\n",
    ] {
        let line = text.lines().count();
        assert_eq!(scan(text, &rules), vec![(line, RESULT_RULE)], "{text}");
    }
    // An attribute then a non-module item: only the attribute line is skipped.
    let item = "#[cfg(test)]\n#[allow(dead_code)]\nfn helper() -> Result<(), String> { Ok(()) }\n";
    assert_eq!(scan(item, &rules), vec![(3, RESULT_RULE)]);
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
    (
        RESULT_RULE,
        "fn zz_planted() -> Result<(), String> { todo!() }",
    ),
    (
        ERR_RULE,
        "fn zz_planted() { drop(Err::<(), _>(format!(\"zz\"))) }",
    ),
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
                        state = if nest == 1 {
                            In::Code
                        } else {
                            In::Comment(nest - 1)
                        };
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
    RULES
        .iter()
        .position(|(name, _)| *name == rule)
        .unwrap_or(usize::MAX)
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
