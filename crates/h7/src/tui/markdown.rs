//! Markdown for assistant text (spec §6): a line-oriented renderer into rows
//! of styled segs. Not CommonMark; just what chat answers use.

use unicode_segmentation::UnicodeSegmentation;

use super::glyphs::Glyphs;
use super::rows::Seg;
use super::theme::Tone;
use super::transcript::display_width;

/// Longest horizontal rule.
const RULE_MAX: usize = 80;
/// Below this width a table's fallback rows are left to the draw's clipping.
const FALLBACK_WRAP_MIN: usize = 8;

/// Rows of segs for `text` at `width` cells. With `streaming`, the last line
/// (after the last '\n') is plain text with `g.cursor` after it, and an
/// unclosed fence is labelled "streaming".
pub fn render(text: &str, width: usize, streaming: bool, g: &Glyphs) -> Vec<Vec<Seg>> {
    let text = text.replace('\t', "    ").replace('\r', "");
    let width = width.max(1);
    let mut lines: Vec<&str> = text.split('\n').collect();
    let partial = if streaming {
        lines.pop()
    } else {
        if text.ends_with('\n') {
            lines.pop();
        }
        None
    };
    let mut out: Vec<Vec<Seg>> = Vec::new();
    let mut in_fence = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let fence = line.trim_start().strip_prefix("```");
        if in_fence {
            if fence.is_some() {
                in_fence = false;
                out.push(vec![dim(format!("{}{}", g.bl, g.h))]);
            } else {
                code_rows(line, width, g, &mut out);
            }
            i += 1;
            continue;
        }
        if let Some(lang) = fence {
            in_fence = true;
            let closes = lines[i + 1..]
                .iter()
                .any(|l| l.trim_start().starts_with("```"));
            let mut head = format!("{}{}", g.tl, g.h);
            let lang = lang.trim();
            if !lang.is_empty() {
                head.push(' ');
                head.push_str(lang);
            }
            if streaming && !closes {
                head.push_str(if lang.is_empty() { " " } else { "  " });
                head.push_str("streaming");
            }
            out.push(vec![dim(head)]);
            i += 1;
            continue;
        }
        if line.trim_start().starts_with('|') && lines.get(i + 1).is_some_and(|l| is_separator(l)) {
            let mut end = i + 2;
            while end < lines.len() && lines[end].trim().contains('|') {
                end += 1;
            }
            table(line, &lines[i + 2..end], width, g, &mut out);
            i = end;
            continue;
        }
        block(line, width, g, &mut out);
        i += 1;
    }
    if let Some(partial) = partial {
        let segs = vec![
            Seg::new(partial, Tone::Text),
            Seg::new(g.cursor, Tone::Accent),
        ];
        if in_fence {
            let prefix = vec![dim(format!("{} ", g.v))];
            out.extend(wrap_segs(&segs, width, &prefix, &prefix, false));
        } else {
            out.extend(wrap_segs(&segs, width, &[], &[], true));
        }
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

fn dim(text: impl Into<String>) -> Seg {
    Seg::new(text, Tone::Dim)
}

/// A non-fence, non-table line: heading, rule, list item, quote or paragraph.
fn block(line: &str, width: usize, g: &Glyphs, out: &mut Vec<Vec<Seg>>) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        out.push(Vec::new());
        return;
    }
    if let Some((level, rest)) = heading(line) {
        let mut segs: Vec<Seg> = inline(rest)
            .into_iter()
            .map(|s| Seg { bold: true, ..s })
            .collect();
        let mut prefix = Vec::new();
        if level <= 2 {
            for s in &mut segs {
                if s.tone == Tone::Text {
                    s.tone = Tone::Accent;
                }
            }
        } else {
            prefix.push(dim(format!("{} ", "#".repeat(level))));
        }
        let hang = vec![Seg::new(" ".repeat(width_of(&prefix)), Tone::Text)];
        out.extend(wrap_segs(&segs, width, &prefix, &hang, true));
        return;
    }
    if is_rule(trimmed) {
        out.push(vec![dim(g.h.repeat(width.min(RULE_MAX)))]);
        return;
    }
    if let Some((indent, marker, rest)) = list_item(line, g) {
        let first = vec![
            Seg::new(" ".repeat(indent), Tone::Text),
            dim(format!("{marker} ")),
        ];
        let hang = vec![Seg::new(
            " ".repeat(indent + display_width(&marker) + 1),
            Tone::Text,
        )];
        out.extend(wrap_segs(&inline(rest), width, &first, &hang, true));
        return;
    }
    if let Some(rest) = trimmed.strip_prefix('>') {
        let bar = vec![dim(format!("{} ", g.thin_bar))];
        let segs: Vec<Seg> = inline(rest.trim_start())
            .into_iter()
            .map(|s| {
                if s.tone == Tone::Text {
                    Seg {
                        tone: Tone::Muted,
                        ..s
                    }
                } else {
                    s
                }
            })
            .collect();
        out.extend(wrap_segs(&segs, width, &bar, &bar, true));
        return;
    }
    // A paragraph line keeps its own indentation.
    let lead = line.len() - line.trim_start().len();
    let mut segs = inline(line.trim_start());
    if lead > 0 {
        segs.insert(0, Seg::new(" ".repeat(lead), Tone::Text));
    }
    out.extend(wrap_segs(&segs, width, &[], &[], true));
}

fn width_of(segs: &[Seg]) -> usize {
    segs.iter().map(|s| display_width(&s.text)).sum()
}

/// `#{1,6} text`: the level and the text.
fn heading(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    if rest.is_empty() {
        return Some((hashes, ""));
    }
    rest.strip_prefix(' ').map(|r| (hashes, r.trim()))
}

fn is_rule(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|&c| trimmed.chars().all(|x| x == c))
}

/// `[-*+] text` or `1. text`: the indentation (steps of 2), the marker and
/// the text.
fn list_item<'a>(line: &'a str, g: &Glyphs) -> Option<(usize, String, &'a str)> {
    let body = line.trim_start_matches(' ');
    let indent = (line.len() - body.len()) / 2 * 2;
    let first = body.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        let rest = body[1..].strip_prefix(' ')?;
        return Some((indent, g.bullet.to_owned(), rest));
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let after = &body[digits..];
    let mark = after.chars().next().filter(|c| matches!(c, '.' | ')'))?;
    let rest = after[1..].strip_prefix(' ')?;
    Some((indent, format!("{}{mark}", &body[..digits]), rest))
}

fn code_rows(line: &str, width: usize, g: &Glyphs, out: &mut Vec<Vec<Seg>>) {
    let prefix = vec![dim(format!("{} ", g.v))];
    out.extend(wrap_segs(&tint(line), width, &prefix, &prefix, false));
}

// ---- tables ----

fn split_row(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = vec![String::new()];
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '|' {
            cells.push(String::new());
            continue;
        }
        if c == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            if let Some(cell) = cells.last_mut() {
                cell.push('|');
            }
            continue;
        }
        if let Some(cell) = cells.last_mut() {
            cell.push(c);
        }
    }
    cells.into_iter().map(|c| c.trim().to_owned()).collect()
}

fn is_separator(line: &str) -> bool {
    line.contains('|')
        && line.contains('-')
        && split_row(line)
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|x| matches!(x, '-' | ':')))
}

fn table(header: &str, body: &[&str], width: usize, g: &Glyphs, out: &mut Vec<Vec<Seg>>) {
    let head: Vec<Vec<Seg>> = split_row(header)
        .iter()
        .map(|c| {
            inline(c)
                .into_iter()
                .map(|s| Seg { bold: true, ..s })
                .collect()
        })
        .collect();
    let cols = head.len();
    let rows: Vec<Vec<Vec<Seg>>> = body
        .iter()
        .map(|line| {
            let mut cells: Vec<Vec<Seg>> = split_row(line).iter().map(|c| inline(c)).collect();
            cells.resize(cols, Vec::new());
            cells
        })
        .collect();
    let mut widths: Vec<usize> = head.iter().map(|c| width_of(c)).collect();
    for row in &rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(width_of(cell));
        }
    }
    let total = widths.iter().sum::<usize>() + 3 * cols.saturating_sub(1);
    if total <= width {
        let join = |cells: &[Vec<Seg>]| -> Vec<Seg> {
            let mut segs = Vec::new();
            for (c, cell) in cells.iter().enumerate() {
                if c > 0 {
                    segs.push(dim(format!(" {} ", g.v)));
                }
                segs.extend(cell.iter().cloned());
                if c + 1 < cols {
                    let pad = widths[c].saturating_sub(width_of(cell));
                    if pad > 0 {
                        segs.push(Seg::new(" ".repeat(pad), Tone::Text));
                    }
                }
            }
            segs
        };
        out.push(join(&head));
        let rule: Vec<String> = widths
            .iter()
            .enumerate()
            .map(|(c, w)| {
                let sides = usize::from(c > 0) + usize::from(c + 1 < cols);
                g.h.repeat(w + sides)
            })
            .collect();
        out.push(vec![dim(rule.join(g.cross))]);
        for row in &rows {
            out.push(join(row));
        }
        return;
    }
    if rows.is_empty() {
        let mut segs = Vec::new();
        for (c, cell) in head.iter().enumerate() {
            if c > 0 {
                segs.push(dim(", "));
            }
            segs.extend(cell.iter().cloned());
        }
        out.extend(wrap_segs(&segs, width, &[], &[], true));
        return;
    }
    // Too wide: one `header: cell` row per cell.
    for row in &rows {
        for (h, cell) in head.iter().zip(row) {
            let mut segs: Vec<Seg> = h
                .iter()
                .map(|s| Seg {
                    bold: false,
                    tone: Tone::Muted,
                    ..s.clone()
                })
                .collect();
            segs.push(dim(": "));
            segs.extend(cell.iter().cloned());
            if width >= FALLBACK_WRAP_MIN {
                let hang = vec![Seg::new("  ", Tone::Text)];
                out.extend(wrap_segs(&segs, width, &[], &hang, true));
            } else {
                out.push(segs);
            }
        }
    }
}

// ---- wrapping ----

/// Byte ranges of `text` cut to `width` cells: at spaces when `words`, else
/// between graphemes. Spaces at a cut are dropped; a first line keeps its
/// leading spaces.
fn wrap_ranges(text: &str, width: usize, words: bool) -> Vec<(usize, usize)> {
    let width = width.max(1);
    let mut out = Vec::new();
    let (mut start, mut used) = (0, 0);
    // The last run of spaces on this line: (where it starts, where it ends).
    let mut brk: Option<(usize, usize)> = None;
    for (off, gr) in text.grapheme_indices(true) {
        let w = display_width(gr);
        let space = words && gr == " ";
        let mut dropped = false;
        while used > 0 && used + w > width {
            if space {
                out.push((start, off));
                (start, used, brk) = (off + 1, 0, None);
                dropped = true;
                break;
            }
            if let Some((end, next)) = brk.take() {
                out.push((start, end));
                start = next;
                used = display_width(&text[next..off]);
            } else {
                out.push((start, off));
                (start, used) = (off, 0);
            }
        }
        if dropped {
            continue;
        }
        if space {
            if used == 0 && !out.is_empty() {
                start = off + 1;
                continue;
            }
            if used > 0 {
                brk = match brk {
                    Some((from, to)) if to == off => Some((from, off + 1)),
                    _ => Some((off, off + 1)),
                };
            }
        }
        used += w;
    }
    out.push((start, text.len()));
    out
}

/// The part of `segs` in bytes `range` of their concatenation.
fn slice_segs(segs: &[Seg], range: (usize, usize)) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut at = 0;
    for seg in segs {
        let (from, to) = (at, at + seg.text.len());
        at = to;
        let (lo, hi) = (range.0.max(from), range.1.min(to));
        if lo < hi {
            out.push(Seg {
                text: seg.text[lo - from..hi - from].to_owned(),
                ..seg.clone()
            });
        }
    }
    out
}

/// `segs` wrapped to `width` cells behind `first` and then `cont` (both the
/// same width). Always at least one row.
fn wrap_segs(
    segs: &[Seg],
    width: usize,
    first: &[Seg],
    cont: &[Seg],
    words: bool,
) -> Vec<Vec<Seg>> {
    let room = width
        .saturating_sub(width_of(first).max(width_of(cont)))
        .max(1);
    let text: String = segs.iter().map(|s| s.text.as_str()).collect();
    wrap_ranges(&text, room, words)
        .into_iter()
        .enumerate()
        .map(|(i, range)| {
            let mut row = if i == 0 { first } else { cont }.to_vec();
            row.extend(slice_segs(segs, range));
            row
        })
        .collect()
}

// ---- inline ----

#[derive(Clone, Copy, Default)]
struct Flags {
    bold: bool,
    italic: bool,
    strike: bool,
    link: bool,
}

/// Inline spans of one line: **bold**, *italic*/_italic_, ~~strike~~, `code`,
/// [text](url).
pub fn inline(line: &str) -> Vec<Seg> {
    let mut out = Vec::new();
    parse(line, Flags::default(), &mut out);
    let mut merged: Vec<Seg> = Vec::new();
    for seg in out {
        match merged.last_mut() {
            Some(last) if same_style(last, &seg) => last.text.push_str(&seg.text),
            _ => merged.push(seg),
        }
    }
    merged
}

fn same_style(a: &Seg, b: &Seg) -> bool {
    a.tone == b.tone
        && a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.strike == b.strike
}

fn emit(out: &mut Vec<Seg>, text: &str, tone: Tone, f: Flags) {
    if text.is_empty() {
        return;
    }
    out.push(Seg {
        text: text.to_owned(),
        tone: if f.link { Tone::Accent } else { tone },
        bold: f.bold,
        italic: f.italic,
        underline: f.link,
        strike: f.strike,
    });
}

/// Parses `s` under the flags `f`. Markers without a partner stay literal.
fn parse(s: &str, f: Flags, out: &mut Vec<Seg>) {
    let mut plain = String::new();
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let Some(c) = rest.chars().next() else { break };
        // A span: its flags, its inner text and the bytes it takes.
        let mut span: Option<(Flags, &str, usize)> = None;
        match c {
            '\\' => {
                if let Some(n) = rest[1..]
                    .chars()
                    .next()
                    .filter(|n| "\\`*_~[]()#|".contains(*n))
                {
                    plain.push(n);
                    i += 1 + n.len_utf8();
                    continue;
                }
            }
            '`' => {
                if let Some(j) = rest[1..].find('`').filter(|&j| j > 0) {
                    emit(out, &plain, Tone::Text, f);
                    plain.clear();
                    emit(out, &rest[1..1 + j], Tone::Code, f);
                    i += j + 2;
                    continue;
                }
            }
            '*' if rest.starts_with("***") => {
                if let Some(j) = rest[3..].find("***").filter(|&j| j > 0) {
                    let inner = Flags {
                        bold: true,
                        italic: true,
                        ..f
                    };
                    span = Some((inner, &rest[3..3 + j], j + 6));
                }
            }
            '*' | '~' if rest.starts_with("**") || rest.starts_with("~~") => {
                if let Some(j) = rest[2..].find(&rest[..2]).filter(|&j| j > 0) {
                    let mut inner = f;
                    if c == '*' {
                        inner.bold = true;
                    } else {
                        inner.strike = true;
                    }
                    span = Some((inner, &rest[2..2 + j], j + 4));
                }
            }
            '*' | '_' => {
                let prev = s[..i].chars().next_back();
                let opens = rest[1..].chars().next().is_some_and(|n| !n.is_whitespace())
                    && (c == '*' || prev.is_none_or(|p| !p.is_alphanumeric()));
                if opens && let Some(j) = italic_end(rest, c) {
                    span = Some((Flags { italic: true, ..f }, &rest[1..1 + j], j + 2));
                }
            }
            '[' => {
                if let Some(j) = rest.find(']')
                    && rest[j..].starts_with("](")
                    && !rest[1..j].contains('[')
                    && let Some(k) = rest[j + 2..].find(')')
                {
                    let (label, url) = (&rest[1..j], &rest[j + 2..j + 2 + k]);
                    if !label.is_empty() && !url.is_empty() {
                        emit(out, &plain, Tone::Text, f);
                        plain.clear();
                        parse(label, Flags { link: true, ..f }, out);
                        let flat = Flags { link: false, ..f };
                        emit(out, " ", Tone::Dim, flat);
                        emit(out, url, Tone::Dim, flat);
                        i += j + 3 + k;
                        continue;
                    }
                }
            }
            _ => {}
        }
        if let Some((inner, text, used)) = span {
            emit(out, &plain, Tone::Text, f);
            plain.clear();
            parse(text, inner, out);
            i += used;
        } else {
            plain.push(c);
            i += c.len_utf8();
        }
    }
    emit(out, &plain, Tone::Text, f);
}

/// Where the italic opened by the marker `m` at the start of `rest` closes
/// (bytes into `rest[1..]`).
fn italic_end(rest: &str, m: char) -> Option<usize> {
    let inner = &rest[1..];
    let mut prev: Option<char> = None;
    let mut iter = inner.char_indices().peekable();
    while let Some((k, c)) = iter.next() {
        let next = iter.peek().map(|&(_, n)| n);
        if c == m
            && prev.is_some_and(|p| !p.is_whitespace() && p != m)
            && next != Some(m)
            && (m == '*' || next.is_none_or(|n| !n.is_alphanumeric()))
        {
            return Some(k);
        }
        prev = Some(c);
    }
    None
}

// ---- code tint ----

/// Lexical tint for a code line: strings Ok, comments Dim italic, numbers
/// Warn.
pub fn tint(line: &str) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, out: &mut Vec<Seg>| {
        if !plain.is_empty() {
            out.push(Seg::new(std::mem::take(plain), Tone::Text));
        }
    };
    let mut prev: Option<char> = None;
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let Some(c) = rest.chars().next() else { break };
        let after_space = prev.is_none_or(char::is_whitespace);
        let starts_comment = (rest.starts_with("//") && prev != Some(':'))
            || (rest.starts_with("--")
                && after_space
                && rest[2..].chars().next().is_none_or(char::is_whitespace))
            || (c == '#' && prev.is_none_or(char::is_whitespace));
        if starts_comment {
            flush(&mut plain, &mut out);
            out.push(Seg::new(rest, Tone::Dim).italic());
            return out;
        }
        let token = if c == '"' || c == '\'' {
            string_end(rest, c).map(|n| (n, Tone::Ok))
        } else if c.is_ascii_digit() && prev.is_none_or(|p| !(p.is_alphanumeric() || p == '_')) {
            let n = rest
                .find(|x: char| !(x.is_ascii_hexdigit() || matches!(x, '_' | '.' | 'x')))
                .unwrap_or(rest.len());
            Some((n, Tone::Warn))
        } else {
            None
        };
        if let Some((n, tone)) = token {
            flush(&mut plain, &mut out);
            out.push(Seg::new(&rest[..n], tone));
            prev = rest[..n].chars().next_back();
            i += n;
        } else {
            plain.push(c);
            prev = Some(c);
            i += c.len_utf8();
        }
    }
    flush(&mut plain, &mut out);
    out
}

/// Length of the string starting with the quote `q`, if it closes on this
/// line.
fn string_end(rest: &str, q: char) -> Option<usize> {
    let mut escaped = false;
    for (k, c) in rest.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            c if c == q => return Some(k + 1),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::glyphs::{ASCII, UNICODE};
    use crate::tui::rows::Seg;
    use crate::tui::theme::Tone;
    use crate::tui::transcript::display_width;

    fn plain(rows: &[Vec<Seg>]) -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|s| s.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn inline_styles_drop_their_markers() {
        let segs = inline("a **b** *c* `d` ~~e~~ [f](https://x.y)");
        let text: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "a b c d e f https://x.y");
        assert!(segs.iter().any(|s| s.text == "b" && s.bold));
        assert!(segs.iter().any(|s| s.text == "c" && s.italic));
        assert!(segs.iter().any(|s| s.text == "d" && s.tone == Tone::Code));
        assert!(segs.iter().any(|s| s.text == "e" && s.strike));
        assert!(
            segs.iter()
                .any(|s| s.text == "f" && s.underline && s.tone == Tone::Accent)
        );
    }

    #[test]
    fn headings_lists_quotes_and_rules() {
        let rows = render(
            "# Title\n### Deep\n- one\n  - two\n1. first\n> quoted\n---",
            40,
            false,
            &UNICODE,
        );
        assert_eq!(
            plain(&rows),
            [
                "Title",
                "### Deep",
                "• one",
                "  • two",
                "1. first",
                "▏ quoted",
                "─".repeat(40).as_str()
            ]
        );
        assert!(rows[0][0].bold && rows[0][0].tone == Tone::Accent);
    }

    #[test]
    fn code_fences_are_open_frames_with_a_tint() {
        let rows = render("```rust\nlet s = \"x\"; // hi\n```", 40, false, &UNICODE);
        assert_eq!(plain(&rows), ["╭─ rust", "│ let s = \"x\"; // hi", "╰─"]);
        assert!(
            rows[1]
                .iter()
                .any(|s| s.text == "\"x\"" && s.tone == Tone::Ok)
        );
        assert!(
            rows[1]
                .iter()
                .any(|s| s.text == "// hi" && s.tone == Tone::Dim && s.italic)
        );
    }

    #[test]
    fn streaming_keeps_the_partial_line_plain_and_labels_an_open_fence() {
        let rows = render("**done**\nhalf **writ", 40, true, &UNICODE);
        assert_eq!(plain(&rows), ["done", "half **writ▍"]);
        let rows = render("```py\nx = 1\n", 40, true, &UNICODE);
        assert_eq!(plain(&rows)[0], "╭─ py  streaming");
    }

    #[test]
    fn tables_box_when_they_fit_and_fall_back_when_not() {
        let md = "| a | b |\n|---|---|\n| 1 | 2 |";
        assert_eq!(
            plain(&render(md, 40, false, &UNICODE)),
            ["a │ b", "──┼──", "1 │ 2"]
        );
        assert_eq!(plain(&render(md, 3, false, &UNICODE)), ["a: 1", "b: 2"]);
    }

    #[test]
    fn wrapped_list_items_hang_and_long_code_breaks_inside_the_frame() {
        let rows = render("- aaa bbb ccc", 8, false, &UNICODE);
        assert_eq!(plain(&rows), ["• aaa", "  bbb", "  ccc"]);
        let rows = render("```\nabcdefgh\n```", 6, false, &UNICODE);
        assert_eq!(plain(&rows), ["╭─", "│ abcd", "│ efgh", "╰─"]);
    }

    #[test]
    fn styles_survive_wrapping_and_ascii_uses_ascii_frames() {
        let rows = render("aa **bb cc** dd", 5, false, &UNICODE);
        assert_eq!(plain(&rows), ["aa bb", "cc dd"]);
        assert!(rows[0].iter().any(|s| s.text == "bb" && s.bold));
        assert!(rows[1].iter().any(|s| s.text == "cc" && s.bold));
        let rows = render("- x\n```\ny\n```", 20, false, &ASCII);
        assert!(plain(&rows).iter().all(|r| r.is_ascii()), "{rows:?}");
    }

    #[test]
    fn fallback_rows_stay_within_the_width_when_they_wrap() {
        let md = "| name | note |\n|---|---|\n| x | one two three four five |";
        for width in 8..=14 {
            let rows = render(md, width, false, &UNICODE);
            for r in plain(&rows) {
                assert!(display_width(&r) <= width, "{width}: {r:?}");
            }
            assert!(rows.len() > 2, "{width}: wrapped");
        }
    }

    #[test]
    fn only_a_real_link_is_a_link() {
        let segs = inline("see [1] and [x](y)");
        let text: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "see [1] and x y");
        assert!(segs.iter().any(|s| s.text == "x" && s.underline));
        assert!(!segs.iter().any(|s| s.text.contains("[1]") && s.underline));
    }

    #[test]
    fn triple_stars_are_bold_italic() {
        let segs = inline("***both*** z");
        assert_eq!(segs[0].text, "both");
        assert!(segs[0].bold && segs[0].italic);
        let text: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "both z");
    }

    #[test]
    fn tint_finds_numbers_hash_comments_and_ignores_urls_and_flags() {
        let find =
            |segs: &[Seg], t: &str, tone: Tone| segs.iter().any(|s| s.text == t && s.tone == tone);
        let segs = tint("x = 0x1F + 2.5_0");
        assert!(find(&segs, "0x1F", Tone::Warn) && find(&segs, "2.5_0", Tone::Warn));
        let segs = tint("a # note");
        assert!(find(&segs, "# note", Tone::Dim));
        let segs = tint("curl http://h.test/x");
        assert_eq!(segs.len(), 1, "{segs:?}");
        let segs = tint("cmd --flag -- tail");
        assert!(find(&segs, "-- tail", Tone::Dim));
        assert!(
            !segs
                .iter()
                .any(|s| s.text.contains("--flag") && s.tone == Tone::Dim)
        );
        let segs = tint("-- sql");
        assert!(find(&segs, "-- sql", Tone::Dim));
    }

    #[test]
    fn snake_case_and_stray_markers_stay_literal() {
        let text = |s: &str| -> String { inline(s).iter().map(|s| s.text.as_str()).collect() };
        assert_eq!(
            text("my_var_name and 2 * 3 * 4"),
            "my_var_name and 2 * 3 * 4"
        );
        assert_eq!(text("**open"), "**open");
        assert_eq!(text("\\*lit\\*"), "*lit*");
    }
}
