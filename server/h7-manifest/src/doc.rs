//! A parsed TOML file that remembers where each key is, so a problem can
//! name its line and column.

use std::collections::HashMap;

use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// A TOML document: its values, and the byte offset of each key path.
pub struct Doc {
    pub file: String,
    pub table: toml::Table,
    text: String,
    spans: HashMap<Vec<String>, usize>,
}

/// A file that does not parse: the message and where.
pub struct ParseError {
    pub message: String,
    pub at: (String, u32, u32),
}

impl Doc {
    pub fn parse(text: &str, file: &str) -> Result<Doc, ParseError> {
        let at = |offset: usize| {
            (
                file.to_string(),
                line_col(text, offset).0,
                line_col(text, offset).1,
            )
        };
        let spanned = DeTable::parse(text).map_err(|e| ParseError {
            message: e.message().to_string(),
            at: at(e.span().map_or(0, |s| s.start)),
        })?;
        let table: toml::Table = toml::from_str(text).map_err(|e| ParseError {
            message: e.message().to_string(),
            at: at(e.span().map_or(0, |s| s.start)),
        })?;
        let mut spans = HashMap::new();
        walk_table(spanned.get_ref(), &mut Vec::new(), &mut spans);
        Ok(Doc {
            file: file.to_string(),
            table,
            text: text.to_string(),
            spans,
        })
    }

    /// Where `path` is: the longest prefix of it that the file has.
    pub fn at(&self, path: &[String]) -> Option<(String, u32, u32)> {
        (0..=path.len()).rev().find_map(|n| {
            let offset = *self.spans.get(&path[..n])?;
            let (line, column) = line_col(&self.text, offset);
            Some((self.file.clone(), line, column))
        })
    }

    /// The byte offset of a key, to order keys as the file has them.
    /// The same file with `table` as its values: problems in it still
    /// name the file's lines.
    pub fn with_table(&self, table: toml::Table) -> Doc {
        Doc {
            file: self.file.clone(),
            table,
            text: self.text.clone(),
            spans: self.spans.clone(),
        }
    }

    pub fn offset(&self, path: &[String]) -> usize {
        self.spans.get(path).copied().unwrap_or(usize::MAX)
    }
}

/// Where the walk stops recording: a hostile file cannot make the index
/// large (each entry holds its whole key path).
const MAX_SPANS: usize = 10_000;
const MAX_PATH_BYTES: usize = 1024;

fn record(path: &[String], offset: usize, spans: &mut HashMap<Vec<String>, usize>) -> bool {
    if spans.len() >= MAX_SPANS || path.iter().map(String::len).sum::<usize>() > MAX_PATH_BYTES {
        return false;
    }
    spans.entry(path.to_vec()).or_insert(offset);
    true
}

fn walk_table(
    table: &DeTable<'_>,
    path: &mut Vec<String>,
    spans: &mut HashMap<Vec<String>, usize>,
) {
    for (key, value) in table.iter() {
        path.push(key.get_ref().to_string());
        if record(path, key.span().start, spans) {
            walk_value(value, path, spans);
        }
        path.pop();
    }
}

fn walk_value(
    value: &Spanned<DeValue<'_>>,
    path: &mut Vec<String>,
    spans: &mut HashMap<Vec<String>, usize>,
) {
    match value.get_ref() {
        DeValue::Table(table) => walk_table(table, path, spans),
        DeValue::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(i.to_string());
                if record(path, item.span().start, spans) {
                    walk_value(item, path, spans);
                }
                path.pop();
            }
        }
        _ => {}
    }
}

/// Line and column (both from 1, the column in characters) of a byte offset.
pub fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}
