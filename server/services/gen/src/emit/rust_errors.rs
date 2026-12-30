//! `h7-errors`' generated files (error codes spec 7.3): `specs.rs` holds
//! `BUILTIN`, every live core code with its class keys, service codes
//! included, and `RENAMED` and `RETIRED` from `errors.lock`; `codes.rs`
//! holds one constant per code, and a `legacy` module with one per renamed
//! old name. They are committed under `server/errors/src/gen/`, written in
//! the form `rustfmt` keeps.

use std::fmt::Write as _;

use h7_errors_model::rules::holes;

use crate::emit::{HEADER_LINE, OutFile};
use crate::errlock::{ErrorsLock, release};
use crate::ir::{ErrorInfo, Ir};

/// Where the files go, from the repository root.
pub const DIR: &str = "server/errors/src/gen";

/// Both files, named as they sit in [`DIR`].
pub fn emit(ir: &Ir, lock: &ErrorsLock) -> Vec<OutFile> {
    vec![
        OutFile {
            path: "codes.rs".to_string(),
            contents: codes(ir, lock),
        },
        OutFile {
            path: "specs.rs".to_string(),
            contents: specs(ir, lock),
        },
    ]
}

/// Every classified code, sorted by code. Validation refuses a code
/// without its class keys, so none is left out of a valid schema.
fn classified(ir: &Ir) -> Vec<&ErrorInfo> {
    let mut all: Vec<&ErrorInfo> = ir.codes().filter(|e| e.class.is_some()).collect();
    all.sort_by(|a, b| a.code.cmp(&b.code));
    all
}

/// A Rust string literal. Only `"`, `\` and control characters are
/// escaped, so the text reads as written.
pub fn lit(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `&[...]` of string literals.
fn list(items: &[&str]) -> String {
    let items: Vec<String> = items.iter().map(|i| lit(i)).collect();
    format!("&[{}]", items.join(", "))
}

/// The values a code's raise site passes: a service code's typed fields,
/// in field-number order, or the holes the texts of any other code use.
fn fields<'a>(ir: &'a Ir, e: &'a ErrorInfo) -> Vec<&'a str> {
    if let (Some(key), Some(details)) = (&e.service, &e.details) {
        return ir
            .message(key, details)
            .map(|m| m.fields.iter().map(|f| f.name.as_str()).collect())
            .unwrap_or_default();
    }
    let mut out: Vec<&str> = Vec::new();
    for text in [&e.message, &e.next, &e.fix] {
        for hole in holes(text).unwrap_or_default() {
            if !out.contains(&hole) {
                out.push(hole);
            }
        }
    }
    out
}

/// The name of a code's constant: its snake_case name in upper case.
pub fn const_name(code: &str) -> String {
    code.split_once('/')
        .map_or(code, |(_, name)| name)
        .to_ascii_uppercase()
}

pub fn specs(ir: &Ir, lock: &ErrorsLock) -> String {
    let release = release();
    let mut o = format!(
        "// {HEADER_LINE}\n//! Every core code (error codes spec 7.3), and the names that are no longer\n//! codes, from `server/services/schema` and its `errors.lock`.\n\nuse crate::{{Class, Code, ErrorSpec, Fixer, Link, Renamed, Retired, Retry, Severity, Show}};\n\n/// Every live core code, service codes included, sorted by code.\npub static BUILTIN: &[ErrorSpec] = &[\n"
    );
    for e in classified(ir) {
        let Some(c) = e.class else { continue };
        let link = e
            .link
            .map_or_else(|| "None".to_string(), |l| format!("Some(Link::{l:?})"));
        let deprecated = e
            .deprecated
            .as_deref()
            .map_or_else(|| "None".to_string(), |d| format!("Some({})", lit(d)));
        let once: Vec<&str> = e.once.iter().map(String::as_str).collect();
        let replaces: Vec<&str> = e.replaces.iter().map(String::as_str).collect();
        let since = e.since.as_deref().unwrap_or(&release);
        o.push_str("    ErrorSpec {\n");
        let _ = writeln!(o, "        code: Code::new({}),", lit(&e.code));
        let _ = writeln!(o, "        area: {},", lit(e.area.as_deref().unwrap_or("")));
        let _ = writeln!(o, "        title: {},", lit(&e.title));
        let _ = writeln!(o, "        message: {},", lit(&e.message));
        let _ = writeln!(o, "        next: {},", lit(&e.next));
        let _ = writeln!(o, "        fix: {},", lit(&e.fix));
        let _ = writeln!(o, "        doc: {},", lit(e.doc.trim()));
        let _ = writeln!(o, "        class: Class::{:?},", c.class);
        let _ = writeln!(o, "        severity: Severity::{:?},", c.severity);
        let _ = writeln!(o, "        fixer: Fixer::{:?},", c.fixer);
        let _ = writeln!(o, "        retry: Retry::{:?},", c.retry);
        let _ = writeln!(o, "        show: Show::{:?},", e.show);
        let _ = writeln!(o, "        caller_fault: {},", e.caller_fault);
        let _ = writeln!(o, "        link: {link},");
        let _ = writeln!(o, "        once: {},", list(&once));
        let _ = writeln!(o, "        fields: {},", list(&fields(ir, e)));
        let _ = writeln!(o, "        since: {},", lit(since));
        let _ = writeln!(o, "        deprecated: {deprecated},");
        let _ = writeln!(o, "        replaces: {},", list(&replaces));
        o.push_str("    },\n");
    }
    o.push_str("];\n\n/// Every name another code took over, sorted by the old name.\npub static RENAMED: &[Renamed] = &[\n");
    for (old, entry) in lock {
        let (Some(new), Some(until)) = (&entry.renamed, &entry.alias_until) else {
            continue;
        };
        o.push_str("    Renamed {\n");
        let _ = writeln!(o, "        old: {},", lit(old));
        let _ = writeln!(o, "        new: Code::new({}),", lit(new));
        let _ = writeln!(o, "        since: {},", lit(&entry.since));
        let _ = writeln!(o, "        alias_until: {},", lit(until));
        o.push_str("    },\n");
    }
    o.push_str("];\n\n/// Every code that is gone, sorted by code. A name in it is never used again.\npub static RETIRED: &[Retired] = &[\n");
    for (code, entry) in lock {
        let Some(when) = &entry.retired else {
            continue;
        };
        let replaced_by = entry.replaced_by.as_deref().map_or_else(
            || "None".to_string(),
            |r| format!("Some(Code::new({}))", lit(r)),
        );
        o.push_str("    Retired {\n");
        let _ = writeln!(o, "        code: {},", lit(code));
        let _ = writeln!(o, "        release: {},", lit(when));
        let _ = writeln!(o, "        replaced_by: {replaced_by},");
        let _ = writeln!(
            o,
            "        doc: {},",
            lit(entry.doc.as_deref().unwrap_or(""))
        );
        o.push_str("    },\n");
    }
    o.push_str("];\n");
    o
}

pub fn codes(ir: &Ir, lock: &ErrorsLock) -> String {
    let mut o = format!(
        "// {HEADER_LINE}\n//! One constant per error code (error codes spec 7.3), so a raise site names\n//! a code the schema declares: `codes::WIRE_BUSY`.\n\nuse crate::Code;\n"
    );
    for e in classified(ir) {
        o.push('\n');
        let _ = writeln!(o, "/// `{}`", e.code);
        if let Some(d) = &e.deprecated {
            let _ = writeln!(
                o,
                "#[deprecated(note = {})]",
                lit(&format!("{} goes in {d}", e.code))
            );
        }
        let _ = writeln!(
            o,
            "pub const {}: Code = Code::new({});",
            const_name(&e.code),
            lit(&e.code)
        );
    }
    o.push_str("\n/// The old names of renamed codes, each holding its old text. A raise site\n/// uses them until the wire sends the new name with the old one beside it\n/// (error codes spec 9.2). A name that was never `h7/<name>` has none.\npub mod legacy {\n    use crate::Code;\n");
    for (old, entry) in lock {
        let Some(new) = &entry.renamed else {
            continue;
        };
        if !is_code(old) {
            continue;
        }
        o.push('\n');
        let _ = writeln!(o, "    /// `{old}`, renamed to `{new}`.");
        let _ = writeln!(
            o,
            "    pub const {}: Code = Code::new({});",
            const_name(old),
            lit(old)
        );
    }
    o.push_str("}\n");
    o
}

/// `h7/` then snake_case: what `h7_errors::Code` holds.
fn is_code(text: &str) -> bool {
    text.strip_prefix("h7/").is_some_and(|name| {
        name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !name.contains("__")
            && !name.ends_with('_')
    })
}
