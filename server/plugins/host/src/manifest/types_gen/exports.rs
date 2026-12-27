//! `Exports_<dep>`: a provider's `src/exports.luau` (spec 8.1), copied into
//! the consumer's `deps.d.luau` with each type it declares renamed, so two
//! providers' `Exports` (and their other types) never clash.

use std::collections::BTreeSet;

use super::ident;

#[derive(Debug, PartialEq)]
enum Tok {
    Name,
    /// Strings: copied as they are; a type can end with one.
    Str,
    /// Comments: copied as they are.
    Text,
    Space,
    Punct,
}

/// `src` as tokens: kind and text. Refused when a long bracket or a quoted
/// string is not closed.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn lex(src: &str) -> Result<Vec<(Tok, &str)>, String> {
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
                Some(level) => i = long_end(src, i, level)?,
                None => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            Tok::Text
        } else if let Some(level) = (c == b'[').then(|| long_bracket(b, i)).flatten() {
            i = long_end(src, i, level)?;
            Tok::Str
        } else if matches!(c, b'"' | b'\'' | b'`') {
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            if b.get(i) != Some(&c) {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err("a quoted string is not closed".into());
            }
            i += 1;
            Tok::Str
        } else if src[i..].starts_with("->") {
            // One token, so its `>` never reads as the end of a type.
            i += 2;
            Tok::Punct
        } else {
            // One character, whole (UTF-8 continuation bytes are never
            // names, spaces or quotes).
            i += src[i..].chars().next().map_or(1, char::len_utf8);
            Tok::Punct
        };
        out.push((tok, &src[start..i]));
    }
    Ok(out)
}

/// The level of a long bracket (`[[`, `[=[`, ...) opening at `i`.
fn long_bracket(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&b'[') {
        return None;
    }
    let level = b[i + 1..].iter().take_while(|c| **c == b'=').count();
    (b.get(i + 1 + level) == Some(&b'[')).then_some(level)
}

/// Just past the long bracket opened at `i`; refused when it is not closed.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn long_end(src: &str, i: usize, level: usize) -> Result<usize, String> {
    let close = format!("]{}]", "=".repeat(level));
    let body = i + level + 2;
    src[body..]
        .find(&close)
        .map(|at| body + at + close.len())
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        .ok_or_else(|| "a long comment or string is not closed".into())
}

/// Whether a type can end with this token, so that a name (or a `(`)
/// after it at the top level starts a new statement. `export` and `type`
/// at the start of a statement do not end one (`header`).
fn ends_type(tok: &Tok, text: &str, header: bool) -> bool {
    match tok {
        Tok::Name => !header,
        Tok::Str => true,
        _ => matches!(text, ")" | "}" | "]" | "?" | ">"),
    }
}

/// `src` (a provider's `src/exports.luau`) as `deps.d.luau` text for
/// dependency `dep`: `Exports` becomes `Exports_<dep>` and every other type
/// it declares `T` becomes `Exports_<dep>_T`, where it is used as a type.
/// Field and parameter names, strings, comments and qualified names are
/// left alone; `--!` directive lines are dropped. Refused (the reason)
/// unless every top-level statement is a type alias (`type` or
/// `export type`) and one is `export type Exports`; `typeof` and
/// `function` are refused too, and so are unclosed brackets, strings and
/// comments. Line ends come out as `\n`.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub fn exports_types(dep: &str, src: &str) -> Result<String, String> {
    renamed(dep, src).map(|(text, _)| text)
}

/// [`exports_types`], and the type names the text declares.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub(super) fn renamed(dep: &str, src: &str) -> Result<(String, BTreeSet<String>), String> {
    let src = src.replace("\r\n", "\n");
    let toks = lex(&src)?;
    let significant: Vec<usize> = (0..toks.len())
        .filter(|&k| matches!(toks[k].0, Tok::Name | Tok::Punct | Tok::Str))
        .collect();
    let mut declared = BTreeSet::new();
    let mut exported = BTreeSet::new();
    let mut depth = 0i32;
    // The current top-level statement: how many top-level tokens it has had
    // and whether it starts with `export`.
    let mut pos = 0usize;
    let mut exporting = false;
    // The token before, and whether it was `export` or `type` heading a
    // statement.
    let mut prev: Option<(&Tok, &str, bool)> = None;
    for (n, &k) in significant.iter().enumerate() {
        let (tok, text) = (&toks[k].0, toks[k].1);
        let next = significant.get(n + 1).map(|&j| toks[j].1);
        match (tok, text) {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            (Tok::Name, "function") => return Err("it may hold only types, not functions".into()),
            (Tok::Name, "typeof") if next == Some("(") => {
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                return Err("typeof needs values, and the file has only types".into());
            }
            _ => {}
        }
        let mut header = false;
        if depth == 0 {
            let starts = match prev {
                None => true,
                Some((_, ";", _)) => true,
                Some((ptok, ptext, pheader)) => {
                    ends_type(ptok, ptext, pheader)
                        && (*tok == Tok::Name || (text == "(" && ptext != ">"))
                }
            };
            if starts {
                pos = 0;
                exporting = false;
            }
            let name_at = if exporting { 2 } else { 1 };
            match pos {
                0 if text == "export" => exporting = true,
                0 if text == "type" => {}
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                0 => return Err(format!("it may hold only types; {text:?} starts code")),
                1 if exporting && text != "type" => {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!(
                        "it may hold only types; \"export {text}\" is not one"
                    ));
                }
                p if p == name_at => {
                    if *tok != Tok::Name {
                        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                        return Err(format!(
                            "it may hold only types; \"type {text}\" names no type"
                        ));
                    }
                    declared.insert(text);
                    if exporting {
                        exported.insert(text);
                    }
                }
                p if p == name_at + 1 && !matches!(text, "=" | "<") => {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!(
                        "it may hold only types; a type's name is followed by = or <, not {text:?}"
                    ));
                }
                _ => {}
            }
            header = pos < name_at;
            pos += 1;
        }
        match text {
            "(" | "{" | "[" if *tok == Tok::Punct => depth += 1,
            ")" | "}" | "]" if *tok == Tok::Punct => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("{text:?} closes nothing"));
        }
        prev = Some((tok, text, header));
    }
    if depth != 0 {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err("a bracket is not closed".into());
    }
    if !exported.contains("Exports") {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err("it declares no `export type Exports`".into());
    }
    let base = format!("Exports_{}", ident(dep));
    // A name is a type unless a single `.` comes before it (`Mod.T`; the
    // `...` of a variadic is three) or a `:` after it (a field or
    // parameter name).
    let mut is_type = vec![false; toks.len()];
    for (n, &k) in significant.iter().enumerate() {
        let back = |d: usize| n.checked_sub(d).map(|m| toks[significant[m]].1);
        let qualified = back(1) == Some(".") && back(2) != Some(".");
        let after = significant.get(n + 1).map(|&j| toks[j].1);
        is_type[k] = toks[k].0 == Tok::Name
            && declared.contains(toks[k].1)
            && !qualified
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
    let names = declared
        .iter()
        .map(|t| match *t {
            "Exports" => base.clone(),
            t => format!("{base}_{t}"),
        })
        .collect();
    Ok((format!("{}\n", out.trim()), names))
}
