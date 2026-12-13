//! Inline diffs for edit tools: a line diff, the diffs a tool's input can
//! describe, word-level emphasis and the rows that draw them, as a tinted
//! block (each changed line on a faint add or del background).

use serde_json::Value;

use super::glyphs::Glyphs;
use super::rows::{Row, Seg};
use super::theme::{Surface, Tone};
use super::transcript::{fit_segs, sanitize};

/// Rows of a diff shown under its tool row until expanded.
pub const PREVIEW_ROWS: usize = 8;
/// Context rows around a change.
const CONTEXT: usize = 2;
/// Inputs over this many lines (after trimming what they share at both ends)
/// are shown as all removed, all added: the LCS table stays small.
const MAX_LCS_LINES: usize = 2000;
/// Words per line the word diff will compare.
const MAX_WORDS: usize = 256;
/// Rows an expanded diff shows before folding its middle, and the halves kept.
const EXPANDED_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Del(String),
    Add(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: Option<usize>,
    pub new_start: Option<usize>,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
}

impl FileDiff {
    fn new(path: String, hunks: Vec<Hunk>) -> FileDiff {
        let (mut added, mut removed) = (0, 0);
        for line in hunks.iter().flat_map(|h| &h.lines) {
            match line {
                DiffLine::Add(_) => added += 1,
                DiffLine::Del(_) => removed += 1,
                DiffLine::Same(_) => {}
            }
        }
        FileDiff {
            path,
            hunks,
            added,
            removed,
        }
    }
}

/// LCS line diff with `context` rows around each change.
pub fn diff_lines(old: &str, new: &str, context: usize) -> Vec<Hunk> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let ops = line_ops(&old, &new);
    hunks_of(&ops, context)
}

fn line_ops(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (mid_old, mid_new) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    fn same<'a>(s: &'a [&str]) -> impl Iterator<Item = DiffLine> + 'a {
        s.iter().map(|l| DiffLine::Same((*l).to_owned()))
    }
    let mut ops: Vec<DiffLine> = same(&old[..prefix]).collect();
    if mid_old.len() > MAX_LCS_LINES || mid_new.len() > MAX_LCS_LINES {
        ops.extend(mid_old.iter().map(|l| DiffLine::Del((*l).to_owned())));
        ops.extend(mid_new.iter().map(|l| DiffLine::Add((*l).to_owned())));
    } else {
        lcs_ops(mid_old, mid_new, &mut ops);
    }
    ops.extend(same(&old[old.len() - suffix..]));
    ops
}

/// The classic table of suffix LCS lengths, walked forwards (removals first).
fn lcs_ops(old: &[&str], new: &[&str], ops: &mut Vec<DiffLine>) {
    let (n, m) = (old.len(), new.len());
    let w = m + 1;
    let mut t = vec![0u16; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * w + j] = if old[i] == new[j] {
                t[(i + 1) * w + j + 1] + 1
            } else {
                t[(i + 1) * w + j].max(t[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            ops.push(DiffLine::Same(old[i].to_owned()));
            i += 1;
            j += 1;
        } else if j >= m || (i < n && t[(i + 1) * w + j] >= t[i * w + j + 1]) {
            ops.push(DiffLine::Del(old[i].to_owned()));
            i += 1;
        } else {
            ops.push(DiffLine::Add(new[j].to_owned()));
            j += 1;
        }
    }
}

/// Cuts `ops` into hunks of the changes and `context` lines around them,
/// merging those whose context touches.
fn hunks_of(ops: &[DiffLine], context: usize) -> Vec<Hunk> {
    let changed: Vec<usize> = (0..ops.len())
        .filter(|&i| !matches!(ops[i], DiffLine::Same(_)))
        .collect();
    let mut hunks = Vec::new();
    let mut k = 0;
    while k < changed.len() {
        let mut end = changed[k];
        let start = changed[k].saturating_sub(context);
        k += 1;
        while k < changed.len() && changed[k] <= end + 2 * context + 1 {
            end = changed[k];
            k += 1;
        }
        let stop = (end + context + 1).min(ops.len());
        let (mut old_no, mut new_no) = (1, 1);
        for op in &ops[..start] {
            match op {
                DiffLine::Same(_) => {
                    old_no += 1;
                    new_no += 1;
                }
                DiffLine::Del(_) => old_no += 1,
                DiffLine::Add(_) => new_no += 1,
            }
        }
        hunks.push(Hunk {
            old_start: Some(old_no),
            new_start: Some(new_no),
            lines: ops[start..stop].to_vec(),
        });
    }
    hunks
}

/// Diffs an edit tool's input can describe: Claude Edit/MultiEdit/Write, a
/// unified patch or a Codex patch (apply_patch).
pub fn from_input(name: &str, input: &Value) -> Vec<FileDiff> {
    let Some(map) = input.as_object() else {
        return Vec::new();
    };
    // A patch only in the keys that carry one, and only when the input is not
    // an edit or a write (an edited text may itself begin with `--- `).
    let edit_like = ["old_string", "new_string", "content", "file_text", "edits"]
        .iter()
        .any(|k| map.contains_key(*k));
    if !edit_like {
        for key in ["input", "patch", "diff", "command"] {
            let joined;
            let text = match map.get(key) {
                Some(Value::String(s)) => s.as_str(),
                Some(Value::Array(words)) => {
                    // A command made of words: the patch is the last one.
                    match words.iter().rev().find_map(Value::as_str) {
                        Some(last) => {
                            joined = last;
                            joined
                        }
                        None => continue,
                    }
                }
                _ => continue,
            };
            let files = if text.contains("*** Begin Patch") {
                codex_patch(text)
            } else if text.starts_with("--- ") || text.starts_with("diff --git") {
                unified_patch(text)
            } else {
                continue;
            };
            if !files.is_empty() {
                return files;
            }
        }
    }
    let path = ["file_path", "path", "notebook_path"]
        .iter()
        .find_map(|k| map.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let text = |key: &str| map.get(key).and_then(Value::as_str);
    let lower = name.to_ascii_lowercase();
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    if let Some(edits) = map.get("edits").and_then(Value::as_array) {
        for edit in edits {
            let get = |k: &str| edit.get(k).and_then(Value::as_str);
            if let (Some(old), Some(new)) = (get("old_string"), get("new_string")) {
                pairs.push((old, new));
            }
        }
    } else if let Some(new) = text("new_string") {
        pairs.push((text("old_string").unwrap_or(""), new));
    }
    if !pairs.is_empty() {
        let mut hunks = Vec::new();
        for (old, new) in pairs {
            for mut hunk in diff_lines(old, new, CONTEXT) {
                (hunk.old_start, hunk.new_start) = (None, None);
                hunks.push(hunk);
            }
        }
        return vec![FileDiff::new(path, hunks)];
    }
    let content = text("content").or_else(|| text("file_text"));
    if let Some(content) = content
        && (matches!(lower.as_str(), "write" | "create" | "create_file") || !path.is_empty())
    {
        let lines: Vec<DiffLine> = content
            .lines()
            .map(|l| DiffLine::Add(l.to_owned()))
            .collect();
        let hunks = if lines.is_empty() {
            Vec::new()
        } else {
            vec![Hunk {
                old_start: None,
                new_start: Some(1),
                lines,
            }]
        };
        return vec![FileDiff::new(path, hunks)];
    }
    Vec::new()
}

/// The files of a diff a plugin sent (`Widget::Diff`, a custom event's
/// diff): a Codex patch, a unified diff (with or without its `---`/`+++`
/// header), else bare `+`, `-` and ` ` lines as one hunk without numbers.
pub fn parse(text: &str) -> Vec<FileDiff> {
    if text.contains("*** Begin Patch") {
        let files = codex_patch(text);
        if !files.is_empty() {
            return files;
        }
    }
    let files = unified_patch(text);
    if !files.is_empty() {
        return files;
    }
    if text.lines().any(|l| hunk_header(l).is_some()) {
        return unified_patch(&format!("--- \n{text}"));
    }
    let lines: Vec<DiffLine> = text
        .lines()
        .filter_map(|line| match line.chars().next() {
            Some('+') => Some(DiffLine::Add(line[1..].to_owned())),
            Some('-') => Some(DiffLine::Del(line[1..].to_owned())),
            Some(' ') => Some(DiffLine::Same(line[1..].to_owned())),
            None => Some(DiffLine::Same(String::new())),
            _ => None,
        })
        .collect();
    if lines.iter().all(|l| matches!(l, DiffLine::Same(_))) {
        return Vec::new();
    }
    vec![FileDiff::new(
        String::new(),
        vec![Hunk {
            old_start: None,
            new_start: None,
            lines,
        }],
    )]
}

/// `*** Add File:` / `*** Update File:` (+ `*** Move to:`) / `*** Delete File:`.
fn codex_patch(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<(String, Vec<Hunk>)> = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            files.push((
                path.trim().to_owned(),
                vec![Hunk {
                    old_start: None,
                    new_start: Some(1),
                    lines: Vec::new(),
                }],
            ));
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            files.push((path.trim().to_owned(), Vec::new()));
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            files.push((path.trim().to_owned(), Vec::new()));
        } else if let Some(to) = line.strip_prefix("*** Move to: ") {
            if let Some((path, _)) = files.last_mut() {
                *path = format!("{path}{}{}", super::tools::MOVE, to.trim());
            }
        } else if line.starts_with("*** ") {
            // Begin, End, End of File.
        } else if let Some((_, hunks)) = files.last_mut() {
            if line.starts_with("@@") {
                hunks.push(Hunk {
                    old_start: None,
                    new_start: None,
                    lines: Vec::new(),
                });
                continue;
            }
            let parsed = match line.chars().next() {
                Some('+') => Some(DiffLine::Add(line[1..].to_owned())),
                Some('-') => Some(DiffLine::Del(line[1..].to_owned())),
                Some(' ') => Some(DiffLine::Same(line[1..].to_owned())),
                None => Some(DiffLine::Same(String::new())),
                _ => None,
            };
            if let Some(parsed) = parsed {
                if hunks.is_empty() {
                    hunks.push(Hunk {
                        old_start: None,
                        new_start: None,
                        lines: Vec::new(),
                    });
                }
                if let Some(hunk) = hunks.last_mut() {
                    hunk.lines.push(parsed);
                }
            }
        }
    }
    files
        .into_iter()
        .map(|(path, hunks)| {
            let hunks = hunks.into_iter().filter(|h| !h.lines.is_empty()).collect();
            FileDiff::new(path, hunks)
        })
        .collect()
}

/// `@@ -a,b +c,d @@` as (a, b, c, d).
fn hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let new = rest.split(' ').next()?;
    let span = |s: &str| -> Option<(usize, usize)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (a, b) = span(old)?;
    let (c, d) = span(new)?;
    Some((a, b, c, d))
}

fn unified_patch(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<(String, Vec<Hunk>)> = Vec::new();
    let (mut old_left, mut new_left) = (0usize, 0usize);
    let mut git_header = false;
    let strip = |p: &str| {
        let p = p.split('\t').next().unwrap_or(p).trim();
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(p)
            .to_owned()
    };
    for line in text.lines() {
        if (old_left > 0 || new_left > 0)
            && let Some(hunk) = files.last_mut().and_then(|(_, h)| h.last_mut())
        {
            match line.chars().next() {
                Some('+') => {
                    new_left = new_left.saturating_sub(1);
                    hunk.lines.push(DiffLine::Add(line[1..].to_owned()));
                }
                Some('-') => {
                    old_left = old_left.saturating_sub(1);
                    hunk.lines.push(DiffLine::Del(line[1..].to_owned()));
                }
                Some('\\') => {}
                _ => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                    hunk.lines
                        .push(DiffLine::Same(line.get(1..).unwrap_or("").to_owned()));
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.split(" b/").last().unwrap_or(rest);
            files.push((strip(path), Vec::new()));
            git_header = true;
        } else if let Some(path) = line.strip_prefix("--- ") {
            // After a `diff --git` line the `---` only repeats the name.
            if !git_header {
                files.push((strip(path), Vec::new()));
            }
            git_header = false;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            if path.trim() != "/dev/null"
                && let Some((name, _)) = files.last_mut()
            {
                *name = strip(path);
            }
        } else if let Some((a, b, c, d)) = hunk_header(line)
            && let Some((_, hunks)) = files.last_mut()
        {
            (old_left, new_left) = (b, d);
            hunks.push(Hunk {
                old_start: Some(a),
                new_start: Some(c),
                lines: Vec::new(),
            });
        }
    }
    files
        .into_iter()
        .map(|(path, hunks)| FileDiff::new(path, hunks))
        .collect()
}

/// Words, spaces and single punctuation marks of `text` with their byte
/// offsets; `.` stays inside a word so `4.5` is one.
fn tokens(text: &str) -> Vec<(usize, &str)> {
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' || c == '.' {
            1
        } else if c.is_whitespace() {
            2
        } else {
            0
        }
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<u8> = None;
    for (i, c) in text.char_indices() {
        let k = class(c);
        if prev.is_some_and(|p| p != k || k == 0) {
            out.push((start, &text[start..i]));
            start = i;
        }
        prev = Some(k);
    }
    if start < text.len() {
        out.push((start, &text[start..]));
    }
    out
}

/// Byte ranges `(start, end)` of changed words.
pub type Ranges = Vec<(usize, usize)>;

/// Changed byte ranges of a one-for-one replaced line pair, word-wise,
/// ignoring the shared indent.
pub fn word_changes(old: &str, new: &str) -> (Ranges, Ranges) {
    let indent = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b && a.is_whitespace())
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let (a, b) = (tokens(&old[indent..]), tokens(&new[indent..]));
    if a.len() > MAX_WORDS || b.len() > MAX_WORDS {
        return (Vec::new(), Vec::new());
    }
    let (n, m) = (a.len(), b.len());
    let w = m + 1;
    let mut t = vec![0u16; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * w + j] = if a[i].1 == b[j].1 {
                t[(i + 1) * w + j + 1] + 1
            } else {
                t[(i + 1) * w + j].max(t[i * w + j + 1])
            };
        }
    }
    let (mut keep_a, mut keep_b) = (vec![false; n], vec![false; m]);
    let (mut i, mut j) = (0, 0);
    let mut shared_word = false;
    while i < n && j < m {
        if a[i].1 == b[j].1 {
            keep_a[i] = true;
            keep_b[j] = true;
            shared_word |= !a[i].1.trim().is_empty();
            i += 1;
            j += 1;
        } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    if !shared_word {
        return (Vec::new(), Vec::new());
    }
    let ranges = |toks: &[(usize, &str)], keep: &[bool]| {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (k, (at, text)) in toks.iter().enumerate() {
            if keep[k] {
                continue;
            }
            let (s, e) = (indent + at, indent + at + text.len());
            match out.last_mut() {
                Some(last) if last.1 == s => last.1 = e,
                _ => out.push((s, e)),
            }
        }
        // A trailing or leading space alone is not worth marking.
        out.retain(|&(s, e)| s < e);
        out
    };
    (ranges(&a, &keep_a), ranges(&b, &keep_b))
}

/// One drawn slot of a file's diff.
enum Slot<'a> {
    Gap,
    Line {
        hunk: &'a Hunk,
        index: usize,
        number: Option<usize>,
    },
}

/// The lines of a file's hunks, changed and kept, which `rows` counts
/// against its limit.
pub fn body_lines(file: &FileDiff) -> usize {
    file.hunks.iter().map(|h| h.lines.len()).sum()
}

/// Rows for one file's hunks, at most `limit` diff rows (None = all; the
/// first and last halves around `⋮ N more` past 200).
pub fn rows(
    file: &FileDiff,
    width: usize,
    limit: Option<usize>,
    item: usize,
    g: &Glyphs,
) -> Vec<Row> {
    let mut slots: Vec<Slot> = Vec::new();
    let mut top = 0;
    for (h, hunk) in file.hunks.iter().enumerate() {
        if h > 0 {
            slots.push(Slot::Gap);
        }
        let (mut old_no, mut new_no) = (hunk.old_start, hunk.new_start);
        for (index, line) in hunk.lines.iter().enumerate() {
            let number = match line {
                DiffLine::Del(_) => old_no,
                _ => new_no,
            };
            match line {
                DiffLine::Same(_) => {
                    old_no = old_no.map(|n| n + 1);
                    new_no = new_no.map(|n| n + 1);
                }
                DiffLine::Del(_) => old_no = old_no.map(|n| n + 1),
                DiffLine::Add(_) => new_no = new_no.map(|n| n + 1),
            }
            top = top.max(number.unwrap_or(0));
            slots.push(Slot::Line {
                hunk,
                index,
                number,
            });
        }
    }
    let digits = top.to_string().len().max(1);
    let lines = slots
        .iter()
        .filter(|s| matches!(s, Slot::Line { .. }))
        .count();
    let pad = " ".repeat(digits + 1);
    let draw = |slot: &Slot| -> Row {
        let Slot::Line {
            hunk,
            index,
            number,
        } = slot
        else {
            let num = format!("{:>digits$}", g.gap);
            return Row::new(item, None, vec![Seg::new(num, Tone::Dim)]);
        };
        diff_row(hunk, *index, *number, digits, width, item, g)
    };
    let mut out = Vec::new();
    let more = |text: String, hidden_lines: bool| -> Row {
        if hidden_lines {
            Row::new(
                item,
                None,
                fit_segs(
                    vec![
                        Seg::new(format!("{pad}{text}"), Tone::Dim),
                        Seg::new("ctrl+o", Tone::Muted).bold(),
                        Seg::new(" shows them", Tone::Dim),
                    ],
                    width,
                    g,
                ),
            )
        } else {
            Row::new(item, None, vec![Seg::new(text, Tone::Dim)])
        }
    };
    match limit {
        Some(limit) if lines > limit => {
            let mut shown = 0;
            for slot in &slots {
                if matches!(slot, Slot::Line { .. }) {
                    if shown == limit {
                        break;
                    }
                    shown += 1;
                }
                out.push(draw(slot));
            }
            // The limit fell on a hunk boundary: no gap above the fold.
            if matches!(slots.get(out.len().saturating_sub(1)), Some(Slot::Gap)) {
                out.pop();
            }
            let hidden = lines - limit;
            let s = if hidden == 1 { "" } else { "s" };
            out.push(more(
                format!("{} {hidden} more changed line{s}   ", g.fold),
                true,
            ));
        }
        None if slots.len() > EXPANDED_MAX => {
            let half = EXPANDED_MAX / 2;
            out.extend(slots[..half].iter().map(draw));
            let hidden = slots.len() - EXPANDED_MAX;
            out.push(more(format!("{:>digits$} {hidden} more", g.gap), false));
            out.extend(slots[slots.len() - half..].iter().map(draw));
        }
        _ => out.extend(slots.iter().map(draw)),
    }
    out
}

fn diff_row(
    hunk: &Hunk,
    index: usize,
    number: Option<usize>,
    digits: usize,
    width: usize,
    item: usize,
    g: &Glyphs,
) -> Row {
    let line = &hunk.lines[index];
    // The sign in the add or del colour, the code in normal text (kept
    // lines muted), the changed words in the sign's colour.
    let (sign, tone, code, bg, text) = match line {
        DiffLine::Del(t) => (g.minus, Tone::Del, Tone::Text, Some(Surface::Del), t),
        DiffLine::Add(t) => ("+", Tone::Add, Tone::Text, Some(Surface::Add), t),
        DiffLine::Same(t) => (" ", Tone::Muted, Tone::Muted, None, t),
    };
    let text = sanitize(text);
    let num = match number {
        Some(n) => format!("{n:>digits$}"),
        None => " ".repeat(digits),
    };
    let mut segs = vec![
        Seg::new(num, Tone::Dim),
        Seg::new(" ", Tone::Dim),
        Seg::new(sign, tone),
        Seg::new(" ", tone),
    ];
    // A single removed line followed by a single added one, or the reverse
    // side of that pair, get their changed words marked.
    let pair = match line {
        DiffLine::Del(_) => hunk
            .lines
            .get(index + 1)
            .filter(|n| matches!(n, DiffLine::Add(_))),
        DiffLine::Add(_) => index
            .checked_sub(1)
            .and_then(|p| hunk.lines.get(p))
            .filter(|p| matches!(p, DiffLine::Del(_))),
        DiffLine::Same(_) => None,
    };
    let single = pair.is_some()
        && match line {
            DiffLine::Del(_) => {
                !matches!(
                    index.checked_sub(1).and_then(|p| hunk.lines.get(p)),
                    Some(DiffLine::Del(_))
                ) && !matches!(hunk.lines.get(index + 2), Some(DiffLine::Add(_)))
            }
            _ => {
                !matches!(
                    index.checked_sub(2).and_then(|p| hunk.lines.get(p)),
                    Some(DiffLine::Del(_))
                ) && !matches!(hunk.lines.get(index + 1), Some(DiffLine::Add(_)))
            }
        };
    let ranges = match (line, pair) {
        (DiffLine::Del(_), Some(DiffLine::Add(other))) if single => {
            word_changes(&sanitize(&text), &sanitize(other)).0
        }
        (DiffLine::Add(_), Some(DiffLine::Del(other))) if single => {
            word_changes(&sanitize(other), &sanitize(&text)).1
        }
        _ => Vec::new(),
    };
    let mut at = 0;
    for (s, e) in ranges {
        if s > at {
            segs.push(Seg::new(&text[at..s], code));
        }
        let mut seg = Seg::new(&text[s..e], tone).bold();
        seg.underline = true;
        segs.push(seg);
        at = e;
    }
    if at < text.len() {
        segs.push(Seg::new(&text[at..], code));
    }
    let mut row = Row::new(item, None, fit_segs(segs, width, g));
    row.bg = bg;
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::glyphs::UNICODE;
    use crate::tui::rows::Seg;
    use crate::tui::theme::Tone;
    use serde_json::json;

    #[test]
    fn a_one_line_change_is_one_hunk_with_context() {
        let h = diff_lines("a\nb\nc\nd\ne\n", "a\nb\nC\nd\ne\n", 1);
        assert_eq!(h.len(), 1);
        assert_eq!(
            h[0].lines,
            vec![
                DiffLine::Same("b".into()),
                DiffLine::Del("c".into()),
                DiffLine::Add("C".into()),
                DiffLine::Same("d".into()),
            ]
        );
        assert_eq!((h[0].old_start, h[0].new_start), (Some(2), Some(2)));
    }

    #[test]
    fn a_plugin_diff_parses_as_git_output_a_bare_hunk_a_patch_or_signed_lines() {
        let git = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,2 +3,2 @@\n keep\n-old\n+new\n";
        let files = parse(git);
        assert_eq!(files.len(), 1);
        assert_eq!(
            (files[0].path.as_str(), files[0].added, files[0].removed),
            ("src/a.rs", 1, 1)
        );
        assert_eq!(files[0].hunks[0].new_start, Some(3));

        let bare = parse("@@ -1,1 +1,1 @@\n-a\n+b\n");
        assert_eq!((bare.len(), bare[0].path.as_str()), (1, ""));
        assert_eq!((bare[0].added, bare[0].removed), (1, 1));

        let patch =
            parse("*** Begin Patch\n*** Update File: s.rs\n@@\n-old\n+new\n*** End Patch\n");
        assert_eq!(patch[0].path, "s.rs");

        let signed = parse("+one\n two\n-three\nnot a diff line\n");
        assert_eq!((signed[0].added, signed[0].removed), (1, 1));
        assert_eq!(signed[0].hunks[0].lines.len(), 3);

        assert!(parse("just some text\n").is_empty());
        assert!(parse("").is_empty());
    }

    #[test]
    fn distant_changes_make_separate_hunks() {
        let old: String = (0..20).map(|i| format!("{i}\n")).collect();
        let new = old.replace("2\n", "two\n").replace("17\n", "seventeen\n");
        assert_eq!(diff_lines(&old, &new, 2).len(), 2);
    }

    #[test]
    fn huge_inputs_fall_back_to_all_removed_all_added() {
        let old: String = (0..3000).map(|i| format!("a{i}\n")).collect();
        let new: String = (0..3000).map(|i| format!("b{i}\n")).collect();
        let h = diff_lines(&old, &new, 2);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].lines.len(), 6000);
        assert!(matches!(h[0].lines[0], DiffLine::Del(_)));
        assert!(matches!(h[0].lines[3000], DiffLine::Add(_)));
    }

    #[test]
    fn claude_edit_write_and_unified_patches_become_file_diffs() {
        let e = from_input(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "x = 1", "new_string": "x = 2"}),
        );
        assert_eq!(
            (e[0].path.as_str(), e[0].added, e[0].removed),
            ("a.rs", 1, 1)
        );
        let w = from_input("Write", &json!({"file_path": "n.rs", "content": "a\nb\n"}));
        assert_eq!((w[0].added, w[0].removed), (2, 0));
        let patch = "*** Begin Patch\n*** Update File: s.rs\n@@\n-old\n+new\n*** End Patch\n";
        let p = from_input("apply_patch", &json!({"input": patch}));
        assert_eq!(
            (p[0].path.as_str(), p[0].added, p[0].removed),
            ("s.rs", 1, 1)
        );
        let u = "--- a/t.rs\n+++ b/t.rs\n@@ -41,2 +41,2 @@\n ctx\n-a\n+b\n";
        let p = from_input("apply_patch", &json!({"patch": u}));
        assert_eq!(p[0].path, "t.rs");
        assert_eq!(p[0].hunks[0].old_start, Some(41));
        assert_eq!(p[0].hunks[0].new_start, Some(41));
    }

    #[test]
    fn multi_edits_codex_adds_moves_and_unknown_inputs() {
        let m = from_input(
            "MultiEdit",
            &json!({"file_path": "a.rs", "edits": [
                {"old_string": "a", "new_string": "b"},
                {"old_string": "c\nd", "new_string": "c"}
            ]}),
        );
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].hunks.len(), m[0].added, m[0].removed), (2, 1, 2));
        assert_eq!(m[0].hunks[0].old_start, None);
        let patch = "*** Begin Patch\n*** Add File: n.rs\n+one\n+two\n*** Update File: o.rs\n*** Move to: p.rs\n@@\n x\n-y\n*** Delete File: z.rs\n*** End Patch";
        let p = from_input("apply_patch", &json!({"input": patch}));
        let paths: Vec<&str> = p.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["n.rs", "o.rs \u{2192} p.rs", "z.rs"]);
        assert_eq!((p[0].added, p[1].removed), (2, 1));
        assert!(from_input("Bash", &json!({"command": "ls"})).is_empty());
        assert!(from_input("Edit", &json!("nonsense")).is_empty());
    }

    #[test]
    fn word_changes_mark_only_what_differs() {
        let (del, add) = word_changes("    const X: f64 = 4.5;", "    const X: f64 = 4.6;");
        assert_eq!(del, vec![(19, 22)]);
        assert_eq!(add, vec![(19, 22)]);
        // Nothing in common: no emphasis. Huge lines: no emphasis.
        assert_eq!(word_changes("abc", "xyz"), (vec![], vec![]));
        let long = "w ".repeat(2000);
        assert_eq!(word_changes(&long, &format!("{long}x")), (vec![], vec![]));
    }

    #[test]
    fn rows_colour_sign_and_text_with_numbers_and_a_preview_limit() {
        let file = FileDiff {
            path: "a.rs".into(),
            added: 12,
            removed: 0,
            hunks: vec![Hunk {
                old_start: Some(1),
                new_start: Some(1),
                lines: (0..12).map(|i| DiffLine::Add(format!("l{i}"))).collect(),
            }],
        };
        let r = rows(&file, 60, Some(PREVIEW_ROWS), 0, &UNICODE);
        assert_eq!(r.len(), PREVIEW_ROWS + 1);
        assert_eq!(r[0].text().trim_start(), "1 + l0");
        let tones: Vec<Tone> = r[0]
            .segs
            .iter()
            .filter(|s| !s.text.trim().is_empty())
            .map(|s| s.tone)
            .collect();
        assert_eq!(
            tones,
            [Tone::Dim, Tone::Add, Tone::Text],
            "a dim number, the sign in the add colour, the code in normal text"
        );
        assert_eq!(r[0].bg, Some(Surface::Add), "an added line is tinted");
        assert_eq!(r.last().unwrap().bg, None, "the fold row is not");
        assert!(
            r.last()
                .unwrap()
                .text()
                .contains("⋯ 4 more changed lines   ctrl+o shows them")
        );
        // Expanded: everything.
        assert_eq!(rows(&file, 60, None, 0, &UNICODE).len(), 12);
    }

    #[test]
    fn hunks_are_separated_by_a_gap_and_long_diffs_fold_in_the_middle() {
        let old: String = (0..20).map(|i| format!("{i}\n")).collect();
        let new = old.replace("2\n", "two\n").replace("17\n", "seventeen\n");
        let file = FileDiff {
            path: "a".into(),
            added: 2,
            removed: 2,
            hunks: diff_lines(&old, &new, 1),
        };
        let r = rows(&file, 60, None, 0, &UNICODE);
        assert!(r.iter().any(|row| row.text().trim() == "⋮"), "{r:?}");
        let big = FileDiff {
            path: "b".into(),
            added: 500,
            removed: 0,
            hunks: vec![Hunk {
                old_start: None,
                new_start: None,
                lines: (0..500).map(|i| DiffLine::Add(i.to_string())).collect(),
            }],
        };
        let r = rows(&big, 60, None, 0, &UNICODE);
        assert_eq!(r.len(), 201);
        assert!(r[100].text().contains("⋮ 300 more"));
    }

    #[test]
    fn an_edited_text_that_looks_like_a_patch_is_still_an_edit() {
        let e = from_input(
            "Edit",
            &json!({"file_path": "a.lua", "old_string": "--- Returns x\nlocal a = 1", "new_string": "--- Returns y\nlocal a = 1"}),
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].path, "a.lua");
        assert_eq!((e[0].added, e[0].removed), (1, 1));
    }

    #[test]
    fn no_gap_row_sits_above_the_fold_row() {
        let hunk = |n: usize| Hunk {
            old_start: None,
            new_start: None,
            lines: (0..n).map(|i| DiffLine::Add(i.to_string())).collect(),
        };
        let file = FileDiff {
            path: "a".into(),
            added: 10,
            removed: 0,
            hunks: vec![hunk(PREVIEW_ROWS), hunk(2)],
        };
        let r = rows(&file, 60, Some(PREVIEW_ROWS), 0, &UNICODE);
        assert_eq!(r.len(), PREVIEW_ROWS + 1);
        assert!(r[PREVIEW_ROWS].text().contains("2 more changed lines"));
        assert!(!r[PREVIEW_ROWS - 1].text().contains('⋮'));
    }

    #[test]
    fn changed_words_are_bold_and_underlined_not_tinted() {
        let file = from_input(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "x = 4.5;", "new_string": "x = 4.6;"}),
        )
        .remove(0);
        let r = rows(&file, 60, None, 0, &UNICODE);
        let emph: Vec<&Seg> = r
            .iter()
            .flat_map(|row| &row.segs)
            .filter(|s| s.bold && s.underline)
            .collect();
        assert_eq!(
            emph.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            ["4.5", "4.6"]
        );
        assert_eq!((emph[0].tone, emph[1].tone), (Tone::Del, Tone::Add));
        let bgs: Vec<Option<Surface>> = r.iter().map(|row| row.bg).collect();
        assert_eq!(bgs, [Some(Surface::Del), Some(Surface::Add)]);
    }

    #[test]
    fn kept_lines_are_muted_and_untinted() {
        let h = diff_lines("a\nb\nc\n", "a\nB\nc\n", 1);
        let file = FileDiff::new("x".into(), h);
        let r = rows(&file, 60, None, 0, &UNICODE);
        assert_eq!(r[0].bg, None);
        assert!(r[0].segs.iter().skip(1).all(|s| s.tone != Tone::Text));
    }

    #[test]
    fn ascii_rows_stay_ascii_and_in_width() {
        use crate::tui::glyphs::ASCII;
        let file = from_input(
            "Edit",
            &json!({"file_path": "a.rs", "old_string": "a long old line here", "new_string": "a long new line here"}),
        )
        .remove(0);
        for row in rows(&file, 12, None, 0, &ASCII) {
            assert!(row.text().is_ascii(), "{}", row.text());
            assert!(row.width() <= 12, "{}", row.text());
        }
    }
}
