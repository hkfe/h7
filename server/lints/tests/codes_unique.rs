#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Lint (spec 10.2 "one registry", plan 11a Decision 8): every `h7/<name>`
//! code is defined once.
//!
//! - A named definition (`const`/`static` of type `&str` or `Code`, set
//!   to a code literal or `Code::new("h7/..")`) lives in exactly one
//!   crate. An array of codes (`Refusal::CODES`, `TreeError::CODES`) pins
//!   the codes an enum returns; it is a use, not a definition.
//! - A code has at most one `ErrorSpec` entry in the core. `BUILTIN` in
//!   h7-errors registers codes other crates define, so a named definition
//!   in one crate plus its one `ErrorSpec` entry in h7-errors is the
//!   intended shape, not a duplicate.
//! - `Registry::from_parts(&[BUILTIN, <every generated SPECS>])` is Ok,
//!   no two codes in that union differ only by case or `-` vs `_`, every
//!   code parses as a `Code`, and every spec is complete.
//!
//! Plain uses of a code (a match on its text, an `#[error("h7/..")]`
//! message, a code in a format string) are allowed anywhere. The folder
//! walk and the test-module rules are copied from `codes_registered.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use h7_errors::{BUILTIN, Code, ErrorSpec, Registry, RegistryError};
use regex::Regex;

/// Folders under `server/` that hold 0.6 core crates (as in
/// `codes_registered.rs`). The old 0.5 crates (`server/h7-*`) are not
/// checked.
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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn server_dir() -> PathBuf {
    repo_root().join("server")
}

/// Copied from `codes_registered.rs`.
fn core_files() -> Vec<PathBuf> {
    let server = server_dir();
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

/// Copied from `codes_registered.rs`.
fn is_mod(line: &str) -> bool {
    ["mod ", "pub mod ", "pub(crate) mod "]
        .iter()
        .any(|p| line.starts_with(p))
}

/// One core source file: its path from the repo root (forward slashes),
/// its crate (the folder of the nearest Cargo.toml, under `server/`) and
/// its text.
#[derive(Clone)]
struct Source {
    rel: String,
    krate: String,
    text: String,
}

fn crate_of(file: &Path, server: &Path) -> String {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d.join("Cargo.toml").is_file() {
            return slashes(d.strip_prefix(server).unwrap_or(d));
        }
        dir = d.parent();
    }
    "?".to_string()
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn core_sources() -> Vec<Source> {
    let server = server_dir();
    core_files()
        .into_iter()
        .map(|path| Source {
            rel: format!("server/{}", slashes(path.strip_prefix(&server).unwrap())),
            krate: crate_of(&path, &server),
            text: std::fs::read_to_string(&path).unwrap(),
        })
        .collect()
}

/// The text the check reads, with line numbers kept: an inline
/// `#[cfg(test)]` module ends it, and a `#[cfg(test)]` line on a single
/// item or a `mod x;` is blanked (the rule of `codes_registered.rs`).
fn scan_text(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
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
            out.push("");
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

/// A light lexer: which bytes are code (not in a comment or a string),
/// and every string literal as (offset of its first byte, its contents).
struct Lexed {
    code: Vec<bool>,
    strs: Vec<(usize, String)>,
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn mark(code: &mut [bool], from: usize, to: usize) {
    let to = to.min(code.len());
    if from < to {
        code[from..to].fill(false);
    }
}

fn lex(src: &str) -> Lexed {
    let b = src.as_bytes();
    let n = b.len();
    let mut code = vec![true; n];
    let mut strs = Vec::new();
    let mut i = 0;
    while i < n {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = src[i..].find('\n').map_or(n, |e| i + e);
                mark(&mut code, i, end);
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let end = src[i + 2..].find("*/").map_or(n, |e| i + 2 + e + 2);
                mark(&mut code, i, end);
                i = end;
            }
            b'r' if (i == 0 || !is_ident(b[i - 1]))
                && matches!(b.get(i + 1), Some(b'"' | b'#')) =>
            {
                let hashes = b[i + 1..].iter().take_while(|&&c| c == b'#').count();
                let open = i + 1 + hashes;
                if b.get(open) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let close_pat = format!("\"{}", "#".repeat(hashes));
                let body = open + 1;
                let close = src[body..].find(&close_pat).map_or(n, |e| body + e);
                let end = (close + close_pat.len()).min(n);
                strs.push((i, src[body..close.min(n)].to_string()));
                mark(&mut code, i, end);
                i = end;
            }
            b'"' => {
                let mut j = i + 1;
                while j < n && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let close = j.min(n);
                strs.push((i, src[i + 1..close].to_string()));
                mark(&mut code, i, close + 1);
                i = close + 1;
            }
            b'\'' => {
                // A char literal ('x', '\n', '"'); otherwise a lifetime.
                let Some(c) = src[i + 1..].chars().next() else {
                    break;
                };
                // An escape: the closing quote comes after the escaped char.
                let end = if c == '\\' {
                    src.get(i + 3..)
                        .and_then(|r| r.find('\''))
                        .map(|e| i + 3 + e + 1)
                } else {
                    let after = i + 1 + c.len_utf8();
                    (b.get(after) == Some(&b'\'')).then_some(after + 1)
                };
                match end {
                    Some(end) => {
                        mark(&mut code, i, end);
                        i = end;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    Lexed { code, strs }
}

/// The first byte at or after `from` that is code and closes depth 0
/// with one of `stops`, counting `(`, `[` and `{` in code only.
fn find_at_depth0(src: &str, lx: &Lexed, from: usize, stops: &[u8]) -> Option<usize> {
    let b = src.as_bytes();
    let mut depth: i32 = 0;
    for (i, &byte) in b.iter().enumerate().skip(from) {
        if !lx.code[i] {
            continue;
        }
        match byte {
            c if depth == 0 && stops.contains(&c) => return Some(i),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn line_of(src: &str, at: usize) -> usize {
    src[..at].bytes().filter(|&c| c == b'\n').count() + 1
}

/// A string that looks like an error code (case and `-` allowed, so the
/// near-duplicate check sees them); not a path such as `h7/svc/x.proto`.
fn code_like() -> Regex {
    Regex::new(r"^h7/[A-Za-z0-9_\-]+$").unwrap()
}

/// One place a code is defined.
#[derive(Clone, Debug)]
struct Def {
    code: String,
    /// The item's name (named definitions only).
    name: String,
    rel: String,
    line: usize,
    krate: String,
}

/// What one file defines.
#[derive(Default)]
struct Found {
    named: Vec<Def>,
    entries: Vec<Def>,
    /// `ErrorSpec` entries whose code the check could not read.
    unread: Vec<String>,
}

fn scan(src: &Source) -> Found {
    let text = scan_text(&src.text);
    let lx = lex(&text);
    let like = code_like();
    let mut found = Found::default();
    let def = |code: &str, name: &str, at: usize| Def {
        code: code.to_string(),
        name: name.to_string(),
        rel: src.rel.clone(),
        line: line_of(&text, at),
        krate: src.krate.clone(),
    };
    // Code strings in `from..to` (opening quote in that range).
    let codes_in = |from: usize, to: usize| -> Vec<(usize, String)> {
        lx.strs
            .iter()
            .filter(|(at, s)| *at >= from && *at < to && like.is_match(s))
            .map(|(at, s)| (*at, s.clone()))
            .collect()
    };

    // Named definitions.
    let item = Regex::new(
        r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:const|static)[ \t]+(?:mut[ \t]+)?([A-Za-z_][A-Za-z0-9_]*)[ \t]*:",
    )
    .unwrap();
    let single = ["&str", "&'staticstr", "Code", "h7_errors::Code"];
    for m in item.captures_iter(&text) {
        let whole = m.get(0).unwrap();
        let kw = whole.start() + whole.as_str().len() - whole.as_str().trim_start().len();
        if !lx.code[kw] {
            continue;
        }
        let Some(eq) = find_at_depth0(&text, &lx, whole.end(), b"=;") else {
            continue;
        };
        if text.as_bytes()[eq] != b'=' {
            continue;
        }
        let ty: String = text[whole.end()..eq]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if !single.contains(&ty.as_str()) {
            continue;
        }
        let end = find_at_depth0(&text, &lx, eq + 1, b";").unwrap_or(text.len());
        for (at, code) in codes_in(eq + 1, end) {
            found.named.push(def(&code, &m[1], at));
        }
    }

    // `ErrorSpec { code: .. }` entries, wherever they are.
    let entry = Regex::new(r"ErrorSpec\s*\{").unwrap();
    let field = Regex::new(
        r"(?s)^\s*code\s*:\s*(?:(?:[A-Za-z_][A-Za-z0-9_]*::)*Code::(?:new|parse)\(\s*()|((?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Za-z_][A-Za-z0-9_]*)))",
    )
    .unwrap();
    let code_field = Regex::new(r"\bcode\s*:").unwrap();
    let local: BTreeMap<String, String> = found
        .named
        .iter()
        .map(|d| (d.name.clone(), d.code.clone()))
        .collect();
    for m in entry.find_iter(&text) {
        if !lx.code[m.start()] {
            continue;
        }
        let before = text[..m.start()].trim_end();
        if ["struct", "impl", "for", "enum", "->"]
            .iter()
            .any(|k| before.ends_with(k))
        {
            continue;
        }
        let open = m.end() - 1;
        let close = find_at_depth0(&text, &lx, open + 1, b"}").unwrap_or(text.len());
        let body = &text[open + 1..close];
        let Some(c) = field.captures(body) else {
            // `ErrorSpec { code, .. }` in a pattern, or `code` not first.
            if code_field.is_match(body) {
                found.unread.push(format!(
                    "{}:{}: ErrorSpec entry with a `code` field the check cannot read",
                    src.rel,
                    line_of(&text, m.start())
                ));
            }
            continue;
        };
        if let Some(lit) = c.get(1) {
            let at = open + 1 + lit.start();
            match lx.strs.iter().find(|(s, _)| *s == at) {
                Some((_, code)) => found.entries.push(def(code, "", at)),
                None => found.unread.push(format!(
                    "{}:{}: ErrorSpec code is not a string literal",
                    src.rel,
                    line_of(&text, at)
                )),
            }
        } else {
            let at = open + 1 + c.get(2).unwrap().start();
            match local.get(&c[3]) {
                Some(code) => found.entries.push(def(code, "", at)),
                None => found.unread.push(format!(
                    "{}:{}: ErrorSpec code `{}` is not a code const of this file",
                    src.rel,
                    line_of(&text, at),
                    &c[2]
                )),
            }
        }
    }
    found
}

/// Everything the tree defines: (named, entries, unread).
fn scan_all(sources: &[Source]) -> Found {
    let mut all = Found::default();
    for s in sources {
        let f = scan(s);
        all.named.extend(f.named);
        all.entries.extend(f.entries);
        all.unread.extend(f.unread);
    }
    all
}

fn by_code(defs: &[Def]) -> BTreeMap<&str, Vec<&Def>> {
    let mut map: BTreeMap<&str, Vec<&Def>> = BTreeMap::new();
    for d in defs {
        map.entry(d.code.as_str()).or_default().push(d);
    }
    map
}

fn places(defs: &[&Def]) -> String {
    defs.iter()
        .map(|d| format!("    {}:{} ({})\n", d.rel, d.line, d.krate))
        .collect()
}

/// The duplicate report for these sources; empty when every code is
/// defined in one crate and has at most one `ErrorSpec` entry.
fn duplicate_report(sources: &[Source]) -> String {
    let found = scan_all(sources);
    let mut report = String::new();
    for (code, defs) in by_code(&found.named) {
        let crates: BTreeSet<&str> = defs.iter().map(|d| d.krate.as_str()).collect();
        if crates.len() > 1 {
            report.push_str(&format!(
                "{code} is defined in {} crates:\n{}",
                crates.len(),
                places(&defs)
            ));
        }
    }
    for (code, defs) in by_code(&found.entries) {
        if defs.len() > 1 {
            report.push_str(&format!(
                "{code} has {} ErrorSpec entries:\n{}",
                defs.len(),
                places(&defs)
            ));
        }
    }
    for u in &found.unread {
        report.push_str(u);
        report.push('\n');
    }
    report
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

/// The `SPECS` the generator emits for a schema folder, built the way
/// `rust_registry::error_specs` writes them (code, message as title,
/// next, trimmed doc). Checks that the emitted text names each code, so
/// this mapping tracks the emitter.
fn generated_specs(schema_dir: &Path) -> &'static [ErrorSpec] {
    let ir = h7_services_gen::build::load_valid(schema_dir).unwrap_or_else(|e| {
        panic!(
            "{}: {}",
            schema_dir.display(),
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
            ErrorSpec {
                code: Code::parse(leak(&e.code))
                    .unwrap_or_else(|err| panic!("{}: {err}", schema_dir.display())),
                title: leak(&e.message),
                next: leak(&e.next),
                doc: leak(e.doc.trim()),
            }
        })
        .collect();
    Box::leak(specs.into_boxed_slice())
}

/// The real schema folder. It holds only `schema.json` (the editor hint
/// for schema files) and `fields.lock` until services declare errors.
fn real_schema() -> PathBuf {
    server_dir().join("services").join("schema")
}

fn gen_sample_schema() -> PathBuf {
    server_dir()
        .join("services")
        .join("gen")
        .join("tests")
        .join("fixtures")
        .join("sample")
}

/// Every registry part the server installs: BUILTIN plus each generated
/// SPECS (today only the real schema's).
fn real_parts() -> Vec<&'static [ErrorSpec]> {
    vec![BUILTIN, generated_specs(&real_schema())]
}

/// Codes that differ only by case or `-` vs `_`, one line per group.
fn near_duplicates<'a>(codes: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut groups: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for c in codes {
        groups
            .entry(c.to_lowercase().replace('-', "_"))
            .or_default()
            .insert(c);
    }
    groups
        .into_values()
        .filter(|g| g.len() > 1)
        .map(|g| g.into_iter().collect::<Vec<_>>().join(" ~ "))
        .collect()
}

/// The `{hole}` names of a next step, or why `next_with` cannot fill it:
/// braces only wrap a snake_case name.
fn holes(next: &str) -> Result<Vec<&str>, String> {
    let name = Regex::new(r"^[a-z][a-z0-9_]*$").unwrap();
    let mut out = Vec::new();
    let mut rest = next;
    while let Some(i) = rest.find(['{', '}']) {
        if rest[i..].starts_with('}') {
            return Err("a `}` without `{`".to_string());
        }
        let after = &rest[i + 1..];
        let end = after.find('}').ok_or("a `{` without `}`")?;
        let hole = &after[..end];
        if !name.is_match(hole) {
            return Err(format!("`{{{hole}}}` is not a snake_case hole name"));
        }
        out.push(hole);
        rest = &after[end + 1..];
    }
    Ok(out)
}

/// What is wrong with one spec, if anything.
fn spec_problems(spec: &ErrorSpec) -> Vec<String> {
    let mut out = Vec::new();
    if spec.title.trim().is_empty() {
        out.push("empty title".to_string());
    }
    if spec.doc.trim().is_empty() {
        out.push("empty doc".to_string());
    } else if spec.doc != spec.doc.trim() {
        out.push("doc has leading or trailing whitespace".to_string());
    }
    match holes(spec.next) {
        Err(why) => out.push(format!("next {:?}: {why}", spec.next)),
        Ok(names) => {
            let args: Vec<(&str, &str)> = names.iter().map(|n| (*n, "VALUE")).collect();
            let filled = spec.next_with(&args);
            if filled.contains(['{', '}']) {
                out.push(format!(
                    "next {:?} is {filled:?} after next_with",
                    spec.next
                ));
            }
        }
    }
    out
}

fn spec_report(parts: &[&'static [ErrorSpec]]) -> String {
    let mut report = String::new();
    for spec in parts.iter().flat_map(|p| p.iter()) {
        for p in spec_problems(spec) {
            report.push_str(&format!("{}: {p}\n", spec.code));
        }
    }
    report
}

// (1) One crate per code.

#[test]
fn every_code_is_defined_in_one_crate() {
    let report = duplicate_report(&core_sources());
    assert!(
        report.is_empty(),
        "error codes defined more than once (keep one definition; other crates use \
         the code's text or the owning crate's const):\n{report}"
    );
}

#[test]
fn the_check_sees_the_core_definitions() {
    let found = scan_all(&core_sources());
    let named = |code: &str, krate: &str| {
        found
            .named
            .iter()
            .any(|d| d.code == code && d.krate == krate)
    };
    assert!(named("h7/config_invalid", "config"), "{:?}", found.named);
    assert!(named("h7/backend_turn_failed", "backends/contract"));
    assert!(named("h7/registry_invalid", "errors"));
    let entries = by_code(&found.entries);
    // BUILTIN's `code: INTERNAL` resolves through the file's const.
    assert_eq!(entries.get("h7/internal").map(Vec::len), Some(1));
    assert_eq!(
        entries
            .get("h7/config_invalid")
            .map(|d| d[0].krate.as_str()),
        Some("errors")
    );
    let builtin: BTreeSet<&str> = BUILTIN.iter().map(|s| s.code.as_str()).collect();
    let scanned: BTreeSet<&str> = found.entries.iter().map(|d| d.code.as_str()).collect();
    let missed: Vec<&&str> = builtin.difference(&scanned).collect();
    assert!(
        missed.is_empty(),
        "the text scan missed BUILTIN entries: {missed:?}"
    );
}

// (2) The registry the server installs builds.

#[test]
fn the_registry_builds_from_builtin_and_every_generated_part() {
    let parts = real_parts();
    let total: usize = parts.iter().map(|p| p.len()).sum();
    let registry = Registry::from_parts(&parts).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(registry.len(), total);
}

#[test]
fn the_gen_sample_specs_join_builtin() {
    // The real schema declares no errors yet, so the generator path is
    // also run on its sample schema.
    let sample = generated_specs(&gen_sample_schema());
    assert!(!sample.is_empty(), "the gen sample declares errors");
    Registry::from_parts(&[BUILTIN, sample]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(spec_report(&[sample]), "");
    assert!(near_duplicates(BUILTIN.iter().chain(sample).map(|s| s.code.as_str())).is_empty());
}

#[test]
fn the_generator_runtime_codes_are_builtin() {
    // The generated runtime raises these itself (gen's `BUILTIN_ERRORS`);
    // a schema may not declare them, so h7-errors must.
    let registry = Registry::builtin();
    for (code, _, _) in h7_services_gen::ir::BUILTIN_ERRORS {
        assert!(registry.by_text(code).is_some(), "{code} is not in BUILTIN");
    }
}

// (3) No near-duplicates; every code is a valid `Code`.

#[test]
fn no_two_codes_differ_only_by_case_or_dash() {
    let found = scan_all(&core_sources());
    let parts = real_parts();
    let codes: Vec<&str> = parts
        .iter()
        .flat_map(|p| p.iter().map(|s| s.code.as_str()))
        .chain(found.named.iter().map(|d| d.code.as_str()))
        .chain(found.entries.iter().map(|d| d.code.as_str()))
        .collect();
    let near = near_duplicates(codes);
    assert!(
        near.is_empty(),
        "near-duplicate codes:\n{}",
        near.join("\n")
    );
}

#[test]
fn every_defined_code_parses() {
    let found = scan_all(&core_sources());
    let mut bad = String::new();
    for d in found.named.iter().chain(&found.entries) {
        if let Err(e) = Code::parse(leak(&d.code)) {
            bad.push_str(&format!("{}:{}: {e}\n", d.rel, d.line));
        }
    }
    for spec in real_parts().iter().flat_map(|p| p.iter()) {
        assert!(Code::parse(spec.code.as_str()).is_ok(), "{}", spec.code);
    }
    assert!(bad.is_empty(), "{bad}");
}

// (4) Every spec is complete.

#[test]
fn every_spec_is_complete() {
    let report = spec_report(&real_parts());
    assert!(report.is_empty(), "incomplete error specs:\n{report}");
}

// (5) Negative controls: the same checkers on planted mistakes.

fn plant(sources: &[Source], rel: &str, f: impl Fn(&str) -> String) -> Vec<Source> {
    let mut out = sources.to_vec();
    let s = out
        .iter_mut()
        .find(|s| s.rel == rel)
        .unwrap_or_else(|| panic!("{rel} is not a core file"));
    s.text = f(&s.text);
    out
}

const STORE_LIB: &str = "server/store/src/lib.rs";

#[test]
fn a_planted_duplicate_definition_is_reported() {
    let real = core_sources();
    for planted in [
        "const X: &str = \"h7/config_invalid\";\n",
        "pub(crate) const X: Code =\n    Code::new(\n        \"h7/config_invalid\",\n    );\n",
        "pub static X: &'static str = \"h7/config_invalid\";\n",
    ] {
        let sources = plant(&real, STORE_LIB, |t| format!("{planted}{t}"));
        let report = duplicate_report(&sources);
        assert!(
            report.contains("h7/config_invalid is defined in 2 crates:")
                && report.contains("server/store/src/lib.rs:")
                && report.contains("(store)")
                && report.contains("server/config/src/error.rs:")
                && report.contains("(config)"),
            "{planted}\n{report}"
        );
    }
}

#[test]
fn a_planted_second_error_spec_entry_is_reported() {
    let real = core_sources();
    let planted = "pub static SPECS: &[h7_errors::ErrorSpec] = &[\n    h7_errors::ErrorSpec { \
                   code: h7_errors::Code::new(\"h7/config_invalid\"), title: \"t\", next: \"n\", \
                   doc: \"d\" },\n];\n";
    let sources = plant(&real, STORE_LIB, |t| format!("{planted}{t}"));
    let report = duplicate_report(&sources);
    assert!(
        report.contains("h7/config_invalid has 2 ErrorSpec entries:")
            && report.contains("server/errors/src/registry.rs:"),
        "{report}"
    );
}

#[test]
fn uses_comments_strings_and_test_modules_are_not_definitions() {
    let real = core_sources();
    let planted = "// const X: &str = \"h7/config_invalid\";\n\
                   /// const X: Code = Code::new(\"h7/config_invalid\");\n\
                   /* const X: &str = \"h7/config_invalid\"; */\n\
                   const S: &str = \"const X: &str = \\\"h7/config_invalid\\\";\";\n\
                   const R: &str = r#\"const X: &str = \"h7/config_invalid\";\"#;\n\
                   const C: char = '\"';\n\
                   fn f(c: &str) -> u8 { match c { \"h7/config_invalid\" => 1, _ => 0 } }\n\
                   const V: &[(&str, &str)] = &[(\"h7/config_invalid\", \"x\")];\n\
                   pub const CODES: [&'static str; 2] = [\"h7/store_a\", \"h7/config_invalid\"];\n";
    let test_mod = "#[cfg(test)]\nmod tests { const X: &str = \"h7/config_invalid\"; }\n";
    let sources = plant(&real, STORE_LIB, |t| format!("{planted}{t}\n{test_mod}"));
    assert_eq!(duplicate_report(&sources), duplicate_report(&real));
}

#[test]
fn a_part_that_repeats_a_builtin_code_fails_from_parts() {
    let first = BUILTIN[0];
    let part: &'static [ErrorSpec] = Box::leak(Box::new([ErrorSpec {
        title: "again",
        ..first
    }]));
    let mut parts = real_parts();
    parts.push(part);
    assert_eq!(
        Registry::from_parts(&parts).unwrap_err(),
        RegistryError::Duplicate(first.code)
    );
}

#[test]
fn near_duplicates_are_caught() {
    assert_eq!(
        near_duplicates(["h7/config_invalid", "h7/Config-Invalid", "h7/other"]),
        vec!["h7/Config-Invalid ~ h7/config_invalid".to_string()]
    );
    assert!(near_duplicates(["h7/a_b", "h7/ab"]).is_empty());
    assert!(Code::parse("h7/Config-Invalid").is_err());
}

#[test]
fn incomplete_specs_are_caught() {
    let good = ErrorSpec {
        code: Code::new("h7/x"),
        title: "t",
        next: "run {cmd} then {other_one}",
        doc: "d",
    };
    assert!(spec_problems(&good).is_empty());
    for (bad, want) in [
        (ErrorSpec { title: " ", ..good }, "empty title"),
        (ErrorSpec { doc: "", ..good }, "empty doc"),
        (
            ErrorSpec {
                doc: " d\n",
                ..good
            },
            "whitespace",
        ),
        (
            ErrorSpec {
                next: "run {}",
                ..good
            },
            "hole name",
        ),
        (
            ErrorSpec {
                next: "run {Cmd}",
                ..good
            },
            "hole name",
        ),
        (
            ErrorSpec {
                next: "run {cmd",
                ..good
            },
            "without `}`",
        ),
        (
            ErrorSpec {
                next: "run cmd}",
                ..good
            },
            "without `{`",
        ),
        (
            ErrorSpec {
                next: "run {a{b}",
                ..good
            },
            "hole name",
        ),
    ] {
        let problems = spec_problems(&bad).join("; ");
        assert!(problems.contains(want), "{bad:?}: {problems}");
    }
}

#[test]
fn the_lexer_keeps_strings_chars_and_comments_apart() {
    let src = "let a = '\\''; let b = '\"'; const X: &str = \"h7/a\\\"b\"; \
               let l: &'static str = r##\"x\"# \"##; // \"h7/c\"\n/* \"h7/d\" */ let e = \"h7/e\";\n";
    let lx = lex(src);
    let strs: Vec<&str> = lx.strs.iter().map(|(_, s)| s.as_str()).collect();
    assert_eq!(strs, vec!["h7/a\\\"b", "x\"# ", "h7/e"]);
}
