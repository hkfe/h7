//! `Exports_<dep>`: a provider's `src/exports.luau` (spec 8.1), copied into
//! the consumer's `deps.d.luau` with each type it declares renamed, so two
//! providers' `Exports` (and their other types) never clash.

use std::collections::BTreeSet;

use super::ident;

/// Statements that are code, not types, at the top level.
const CODE: &[&str] = &["local", "return", "if", "for", "while", "repeat", "do"];

#[derive(Debug, PartialEq)]
enum Tok {
    Name,
    /// Strings and comments: copied as they are.
    Text,
    Space,
    Punct,
}

/// `src` as tokens: kind and text.
fn lex(src: &str) -> Vec<(Tok, &str)> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        let tok = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            Tok::Name
        } else if c.is_ascii_whitespace() {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            Tok::Space
        } else if src[i..].starts_with("--") {
            i += 2;
            match long_bracket(b, i) {
                Some(level) => i = long_end(src, i, level),
                None => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            Tok::Text
        } else if let Some(level) = (c == b'[').then(|| long_bracket(b, i)).flatten() {
            i = long_end(src, i, level);
            Tok::Text
        } else if matches!(c, b'"' | b'\'' | b'`') {
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
            Tok::Text
        } else {
            // One character, whole (UTF-8 continuation bytes are never
            // names, spaces or quotes).
            i += src[i..].chars().next().map_or(1, char::len_utf8);
            Tok::Punct
        };
        out.push((tok, &src[start..i]));
    }
    out
}

/// The level of a long bracket (`[[`, `[=[`, ...) opening at `i`.
fn long_bracket(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&b'[') {
        return None;
    }
    let level = b[i + 1..].iter().take_while(|c| **c == b'=').count();
    (b.get(i + 1 + level) == Some(&b'[')).then_some(level)
}

/// Just past the long bracket opened at `i` (the end of `src` if unclosed).
fn long_end(src: &str, i: usize, level: usize) -> usize {
    let close = format!("]{}]", "=".repeat(level));
    let body = i + level + 2;
    src[body..]
        .find(&close)
        .map_or(src.len(), |at| body + at + close.len())
}

/// `src` (a provider's `src/exports.luau`) as `deps.d.luau` text for
/// dependency `dep`: `Exports` becomes `Exports_<dep>` and every other type
/// it declares `T` becomes `Exports_<dep>_T`, where it is used as a type.
/// Field and parameter names, strings, comments and qualified names are
/// left alone; `--!` directive lines are dropped. Refused (the reason) when
/// the file holds code, uses `typeof`, or declares no `Exports`. Line
/// ends come out as `\n`.
pub fn exports_types(dep: &str, src: &str) -> Result<String, String> {
    let src = src.replace("\r\n", "\n");
    let toks = lex(&src);
    let significant: Vec<usize> = (0..toks.len())
        .filter(|&k| matches!(toks[k].0, Tok::Name | Tok::Punct))
        .collect();
    let mut declared = BTreeSet::new();
    let mut depth = 0i32;
    for (n, &k) in significant.iter().enumerate() {
        let text = toks[k].1;
        let next = significant.get(n + 1).map(|&j| toks[j].1);
        match (&toks[k].0, text) {
            (Tok::Punct, "(" | "{" | "[") => depth += 1,
            (Tok::Punct, ")" | "}" | "]") => depth -= 1,
            (Tok::Name, "function") => return Err("it may hold only types, not functions".into()),
            (Tok::Name, "typeof") if next == Some("(") => {
                return Err("typeof needs values, and the file has only types".into());
            }
            (Tok::Name, w) if depth == 0 && CODE.contains(&w) => {
                return Err(format!("it may hold only types; {w:?} starts code"));
            }
            (Tok::Name, "type") if depth == 0 => {
                if let Some(&j) = significant.get(n + 1).filter(|&&j| toks[j].0 == Tok::Name) {
                    declared.insert(toks[j].1);
                }
            }
            _ => {}
        }
    }
    if !declared.contains("Exports") {
        return Err("it declares no `export type Exports`".into());
    }
    let base = format!("Exports_{}", ident(dep));
    // A name is a type unless a `.` comes before it (`Mod.T`) or a `:`
    // after it (a field or parameter name).
    let mut is_type = vec![false; toks.len()];
    for (n, &k) in significant.iter().enumerate() {
        let before = n.checked_sub(1).map(|m| toks[significant[m]].1);
        let after = significant.get(n + 1).map(|&j| toks[j].1);
        is_type[k] = toks[k].0 == Tok::Name
            && declared.contains(toks[k].1)
            && before != Some(".")
            && after != Some(":");
    }
    let mut out = String::new();
    for (k, (tok, text)) in toks.iter().enumerate() {
        let renamed = is_type[k];
        match tok {
            Tok::Text if text.starts_with("--!") => {}
            _ if renamed && *text == "Exports" => out.push_str(&base),
            _ if renamed => {
                out.push_str(&base);
                out.push('_');
                out.push_str(text);
            }
            _ => out.push_str(text),
        }
    }
    Ok(format!("{}\n", out.trim()))
}
