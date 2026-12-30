//! `server/services/schema/gen/errors.json` (error codes spec 7.3): every
//! live code with the keys of spec 6.1, and the renamed and retired names
//! from `errors.lock`, for devtools, `gates.py` and `plugin check`. It also
//! holds each code's record, which the TS and Python tables write too, so
//! the three tables say the same thing.

use std::fmt::Write as _;

use crate::emit::HEADER_LINE;
use crate::emit::rust_errors::{classified, fields, since};
use crate::errlock::release;
use crate::ir::{ErrorInfo, Ir};

/// Where the file goes, from the repository root.
pub const PATH: &str = "server/services/schema/gen/errors.json";

/// One value of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value<'a> {
    Text(&'a str),
    Bool(bool),
    List(Vec<&'a str>),
    Null,
}

/// How a language writes the values that are not strings or lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words {
    pub null: &'static str,
    pub yes: &'static str,
    pub no: &'static str,
}

/// JSON's words, which TS shares.
pub const JSON: Words = Words {
    null: "null",
    yes: "true",
    no: "false",
};

/// Python's words.
pub const PYTHON: Words = Words {
    null: "None",
    yes: "True",
    no: "False",
};

impl Value<'_> {
    /// The value in the language of `words`. Strings and lists are written
    /// as JSON writes them, which TS and Python read as they are.
    pub fn render(&self, words: &Words) -> String {
        match self {
            Self::Text(t) => text(t),
            Self::Bool(true) => words.yes.to_string(),
            Self::Bool(false) => words.no.to_string(),
            Self::List(items) => {
                let items: Vec<String> = items.iter().map(|i| text(i)).collect();
                format!("[{}]", items.join(", "))
            }
            Self::Null => words.null.to_string(),
        }
    }
}

/// A JSON string. Its escapes are also valid in TS and Python.
pub fn text(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// Every key of a code (spec 6.1), in the order `ErrorSpec` holds them.
pub fn record<'a>(
    ir: &'a Ir,
    e: &'a ErrorInfo,
    release: &'a str,
) -> Vec<(&'static str, Value<'a>)> {
    let Some(c) = e.class else {
        return Vec::new();
    };
    let opt = |v: Option<&'a str>| v.map_or(Value::Null, Value::Text);
    vec![
        ("area", Value::Text(e.area.as_deref().unwrap_or(""))),
        ("title", Value::Text(&e.title)),
        ("message", Value::Text(&e.message)),
        ("next", Value::Text(&e.next)),
        ("fix", Value::Text(&e.fix)),
        ("doc", Value::Text(e.doc.trim())),
        ("class", Value::Text(c.class.as_str())),
        ("severity", Value::Text(c.severity.as_str())),
        ("fixer", Value::Text(c.fixer.as_str())),
        ("retry", Value::Text(c.retry.as_str())),
        ("show", Value::Text(e.show.as_str())),
        ("caller_fault", Value::Bool(e.caller_fault)),
        ("link", opt(e.link.map(|l| l.as_str()))),
        (
            "once",
            Value::List(e.once.iter().map(String::as_str).collect()),
        ),
        ("fields", Value::List(fields(ir, e))),
        ("since", Value::Text(since(&ir.errors_lock, e, release))),
        ("deprecated", opt(e.deprecated.as_deref())),
        (
            "replaces",
            Value::List(e.replaces.iter().map(String::as_str).collect()),
        ),
    ]
}

/// A row of a table: its key (a code or an old name) and its record.
pub type Row<'a> = (&'a str, Vec<(&'static str, Value<'a>)>);

/// Every live code and its record, sorted by code.
pub fn codes<'a>(ir: &'a Ir, release: &'a str) -> Vec<Row<'a>> {
    classified(ir)
        .into_iter()
        .map(|e| (e.code.as_str(), record(ir, e, release)))
        .collect()
}

/// Every name another code took over, sorted by the old name.
pub fn renamed(ir: &Ir) -> Vec<Row<'_>> {
    let mut out = Vec::new();
    for (old, entry) in &ir.errors_lock {
        let (Some(new), Some(until)) = (&entry.renamed, &entry.alias_until) else {
            continue;
        };
        out.push((
            old.as_str(),
            vec![
                ("new", Value::Text(new)),
                ("since", Value::Text(&entry.since)),
                ("alias_until", Value::Text(until)),
            ],
        ));
    }
    out
}

/// Every code that is gone, sorted by code.
pub fn retired(ir: &Ir) -> Vec<Row<'_>> {
    let mut out = Vec::new();
    for (code, entry) in &ir.errors_lock {
        let Some(when) = &entry.retired else {
            continue;
        };
        out.push((
            code.as_str(),
            vec![
                ("release", Value::Text(when)),
                (
                    "replaced_by",
                    entry
                        .replaced_by
                        .as_deref()
                        .map_or(Value::Null, Value::Text),
                ),
                ("doc", Value::Text(entry.doc.as_deref().unwrap_or(""))),
            ],
        ));
    }
    out
}

/// `"key": {` and one `"field": value` line a field: rows at `indent`
/// spaces, fields `step` deeper. The form of a JSON table and of Python's.
pub fn table(o: &mut String, rows: &[Row<'_>], indent: usize, step: usize, words: &Words) {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + step);
    for (n, (key, record)) in rows.iter().enumerate() {
        let _ = writeln!(o, "{pad}{}: {{", text(key));
        for (m, (field, value)) in record.iter().enumerate() {
            let comma = if m + 1 < record.len() { "," } else { "" };
            let _ = writeln!(o, "{inner}{}: {}{comma}", text(field), value.render(words));
        }
        let comma = if n + 1 < rows.len() { "," } else { "" };
        let _ = writeln!(o, "{pad}}}{comma}");
    }
}

/// The file: the generated mark, then `codes`, `renamed` and `retired`,
/// two spaces an indent.
pub fn emit(ir: &Ir) -> String {
    let release = release();
    let mut o = format!("{{\n  \"@generated\": {},\n", text(HEADER_LINE));
    let parts = [
        ("codes", codes(ir, &release)),
        ("renamed", renamed(ir)),
        ("retired", retired(ir)),
    ];
    for (n, (name, rows)) in parts.iter().enumerate() {
        let comma = if n + 1 < parts.len() { "," } else { "" };
        if rows.is_empty() {
            let _ = writeln!(o, "  {}: {{}}{comma}", text(name));
            continue;
        }
        let _ = writeln!(o, "  {}: {{", text(name));
        table(&mut o, rows, 4, 2, &JSON);
        let _ = writeln!(o, "  }}{comma}");
    }
    o.push_str("}\n");
    o
}
