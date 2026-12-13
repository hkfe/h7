//! The one list every popup and picker draws: the slash popup, argument
//! completion, the inline pickers and the session switcher.
//! A rounded `line` card with no fill; the selected row has an accent `›`
//! (ASCII `>`) and bold text, never a background.

use std::collections::VecDeque;
use std::path::Path;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::glyphs::Glyphs;
use super::rows::Seg;
use super::theme::{Theme, Tone};
use super::transcript::{display_width, truncate};
use super::view::{cells, one_line, put};

/// The most rows a popup shows before it says `N of M`.
pub const POPUP_ROWS: usize = 6;

/// Descriptions hide under this many columns.
pub const DETAIL_MIN_COLUMNS: u16 = 60;

/// The tag of a built-in command.
pub const BUILTIN_TAG: &str = "built-in";

/// The tag of the entry that is in effect now.
pub const CURRENT_TAG: &str = "(current)";

/// What a plugin's inline picker says first in its title, so that it is
/// never taken for one of H7's own.
pub const PLUGIN_TAG: &str = "[plugin]";

/// The width of an inline picker over `transcript`.
pub fn inline_width(transcript: Rect) -> u16 {
    transcript
        .width
        .saturating_sub(2)
        .min(cells(super::rows::READ_WIDTH + 3))
}

/// The inline picker every inline list uses (`/permissions`, `/model` and
/// plugin pickers): the shared list card over the bottom of the transcript,
/// just above the rule, so that it takes over the input area while it is
/// open. Nothing is drawn when it does not fit.
#[allow(clippy::too_many_arguments)]
pub fn draw_inline(
    buf: &mut Buffer,
    transcript: Rect,
    rule_y: u16,
    title: &[Seg],
    entries: &[Entry],
    ranked: &[(usize, Vec<usize>)],
    selected: usize,
    note: Option<&str>,
    theme: &Theme,
    g: &Glyphs,
) {
    let reserved = if note.is_some() { 6 } else { 4 };
    let room = usize::from(rule_y.saturating_sub(transcript.y)).saturating_sub(reserved);
    let list = ListView {
        entries,
        ranked,
        selected,
        max_rows: room.min(ranked.len()),
        show_detail: transcript.width >= DETAIL_MIN_COLUMNS,
        note,
        min_rows: 0,
    };
    let height = list.height();
    let width = inline_width(transcript);
    if height == 0 || width == 0 || rule_y < transcript.y + height {
        return;
    }
    let area = Rect::new(transcript.x + 1, rule_y - height, width, height);
    draw_list(buf, area, title, &list, theme, g);
}

/// One row of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub detail: String,
    pub tag: String,
    pub current: bool,
    /// Why the row cannot be picked; it draws dim and gets no `›`.
    pub disabled: Option<String>,
    /// The row is something that must not be picked by accident (bypass):
    /// label, detail and tag draw in the error colour.
    pub danger: bool,
    /// Styled text drawn before the label (an identity bar, a state glyph).
    pub lead: Vec<Lead>,
    /// The tag's own tone instead of dim.
    pub tag_tone: Option<Tone>,
}

/// A piece of an entry's lead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lead {
    pub text: String,
    pub style: LeadStyle,
}

/// How a lead piece is coloured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeadStyle {
    Tone(Tone),
    /// A tone in bold (a plugin's `title` token).
    Strong(Tone),
    /// The identity colour of this session id.
    Swatch(String),
}

/// Fuzzy subsequence match (case-insensitive): the char indices of `label`
/// the query matched, when every query char appears in order.
pub fn fuzzy(label: &str, query: &str) -> Option<Vec<usize>> {
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    let mut found = Vec::new();
    for (i, c) in label.chars().enumerate() {
        let Some(&next) = wanted.peek() else { break };
        if c.to_lowercase().next() == Some(next) {
            found.push(i);
            wanted.next();
        }
    }
    wanted.peek().is_none().then_some(found)
}

/// Entries matching `query`, as (index into `entries`, matched char indices):
/// prefix matches first, then by where the match starts, then by label. An
/// empty query keeps the order given.
pub fn rank(entries: &[Entry], query: &str) -> Vec<(usize, Vec<usize>)> {
    if query.is_empty() {
        return (0..entries.len()).map(|i| (i, Vec::new())).collect();
    }
    let lower = query.to_lowercase();
    let mut hits: Vec<(bool, usize, usize, Vec<usize>)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let found = fuzzy(&entry.label, query)?;
            let prefix = entry
                .label
                .trim_start_matches('/')
                .to_lowercase()
                .starts_with(&lower);
            Some((!prefix, found.first().copied().unwrap_or(0), i, found))
        })
        .collect();
    hits.sort_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then_with(|| entries[a.2].label.cmp(&entries[b.2].label))
    });
    hits.into_iter().map(|(_, _, i, f)| (i, f)).collect()
}

/// What a list draws.
pub struct ListView<'a> {
    pub entries: &'a [Entry],
    /// From `rank`.
    pub ranked: &'a [(usize, Vec<usize>)],
    /// An index into `ranked`.
    pub selected: usize,
    pub max_rows: usize,
    pub show_detail: bool,
    /// A dim line under the entries (after a blank row).
    pub note: Option<&'a str>,
    /// Entry rows the card keeps when fewer are listed (at most `max_rows`).
    pub min_rows: usize,
}

impl ListView<'_> {
    fn shown(&self) -> usize {
        self.ranked.len().min(self.max_rows)
    }

    /// The first row drawn (an index into `ranked`) and how many rows.
    pub fn window(&self) -> (usize, usize) {
        let shown = self.shown();
        let selected = self.selected.min(self.ranked.len().saturating_sub(1));
        ((selected + 1).saturating_sub(shown), shown)
    }

    /// Rows the card takes: the entries, a blank row above and below them,
    /// the note with its own blank row, and the borders. 0 when nothing is
    /// listed.
    pub fn height(&self) -> u16 {
        match self.shown() {
            0 => 0,
            n => cells(
                n.max(self.min_rows.min(self.max_rows))
                    + 4
                    + if self.note.is_some() { 2 } else { 0 },
            ),
        }
    }
}

/// Clears `card` (cells reset, no fill) and draws the rounded `line` border.
/// Nothing when it is under 2 x 2.
pub fn draw_card_frame(buf: &mut Buffer, card: Rect, theme: &Theme, g: &Glyphs) {
    let card = card.intersection(buf.area);
    if card.width < 2 || card.height < 2 {
        return;
    }
    for y in card.y..card.bottom() {
        for x in card.x..card.right() {
            buf[(x, y)].reset();
        }
    }
    let border = theme.rule();
    let left = card.x;
    let right = card.right() - 1;
    let last = card.bottom() - 1;
    let line = g.h.repeat(usize::from(card.width) - 2);
    put(buf, card, left, card.y, g.tl, border);
    put(buf, card, left + 1, card.y, &line, border);
    put(buf, card, right, card.y, g.tr, border);
    put(buf, card, left, last, g.bl, border);
    put(buf, card, left + 1, last, &line, border);
    put(buf, card, right, last, g.br, border);
    for y in card.y + 1..last {
        put(buf, card, left, y, g.v, border);
        put(buf, card, right, y, g.v, border);
    }
}

/// Draws the rows of a list without a frame inside `area`: the window of
/// `view` around its selection, the selected one (when `marked`) with an
/// accent `›` and bold text, tags at the right edge, everything cut to fit.
/// The one painter of every list: cards and plugin panels alike.
pub fn draw_rows(
    buf: &mut Buffer,
    area: Rect,
    view: &ListView,
    marked: bool,
    theme: &Theme,
    g: &Glyphs,
) {
    let area = area.intersection(buf.area);
    let shown = view.shown().min(usize::from(area.height));
    if shown == 0 || area.width < 3 {
        return;
    }
    let selected = view.selected.min(view.ranked.len() - 1);
    let (top, _) = view.window();
    let label_width = view
        .ranked
        .iter()
        .map(|(i, _)| display_width(&one_line(&view.entries[*i].label)))
        .max()
        .unwrap_or(0);
    let lead_width = view
        .ranked
        .iter()
        .map(|(i, _)| {
            view.entries[*i]
                .lead
                .iter()
                .map(|l| display_width(&one_line(&l.text)))
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0);
    let lead_x = area.x + 2;
    let label_x = lead_x.saturating_add(cells(lead_width));
    let detail_x = label_x.saturating_add(cells(label_width + 2));
    let tag_end = area.right();
    let bold = Modifier::BOLD;
    for (row, (index, matched)) in view.ranked.iter().enumerate().skip(top).take(shown) {
        let y = area.y + cells(row - top);
        if y >= area.bottom() {
            break;
        }
        let entry = &view.entries[*index];
        let on = marked && row == selected && entry.disabled.is_none();
        if on {
            put(
                buf,
                area,
                area.x,
                y,
                g.prompt,
                theme.fg(Tone::Accent).add_modifier(bold),
            );
        }
        let (text_tone, detail_tone) = if entry.disabled.is_some() {
            (Tone::Dim, Tone::Dim)
        } else if entry.danger {
            (Tone::Err, Tone::Err)
        } else if on {
            (Tone::Text, Tone::Text)
        } else {
            (Tone::Text, Tone::Muted)
        };
        let (tag, mut tag_style) = if entry.current {
            (CURRENT_TAG.to_owned(), theme.fg(Tone::Ok))
        } else {
            let tone = entry
                .tag_tone
                .unwrap_or(if entry.danger { Tone::Err } else { Tone::Dim });
            (one_line(&entry.tag), theme.fg(tone))
        };
        if on && entry.tag_tone.is_some() {
            tag_style = tag_style.add_modifier(bold);
        }
        let mut lead_at = lead_x;
        for piece in &entry.lead {
            let text = one_line(&piece.text);
            let mut style = match &piece.style {
                LeadStyle::Tone(tone) => theme.fg(*tone),
                LeadStyle::Strong(tone) => theme.fg(*tone).add_modifier(bold),
                LeadStyle::Swatch(id) => theme.swatch(id),
            };
            if on {
                style = style.add_modifier(bold);
            }
            put(buf, area, lead_at, y, &text, style);
            lead_at = lead_at.saturating_add(cells(display_width(&text)));
        }
        let tag_width = display_width(&tag);
        let tag_x = tag_end.saturating_sub(cells(tag_width));
        let label_room = usize::from(
            (if tag_width > 0 {
                tag_x.saturating_sub(1)
            } else {
                tag_end
            })
            .saturating_sub(label_x),
        );
        let mut at = label_x;
        let mut used = 0;
        for (i, c) in one_line(&entry.label).chars().enumerate() {
            let w = display_width(c.encode_utf8(&mut [0; 4]));
            if used + w > label_room {
                break;
            }
            let hit = matched.contains(&i);
            let mut style: Style = theme.fg(if hit && on { Tone::Accent } else { text_tone });
            if on || hit {
                style = style.add_modifier(bold);
            }
            put(buf, area, at, y, c.encode_utf8(&mut [0; 4]), style);
            at = at.saturating_add(cells(w));
            used += w;
        }
        if view.show_detail && !entry.detail.is_empty() {
            let end = if tag_width > 0 {
                tag_x.saturating_sub(2)
            } else {
                tag_end
            };
            let room = usize::from(end.saturating_sub(detail_x));
            let mut style = theme.fg(detail_tone);
            if on {
                style = style.add_modifier(bold);
            }
            if room > 0 {
                put(
                    buf,
                    area,
                    detail_x,
                    y,
                    &truncate(&one_line(&entry.detail), room, g),
                    style,
                );
            }
        }
        if tag_width > 0 && tag_x > label_x {
            put(buf, area, tag_x, y, &tag, tag_style);
        }
    }
}

/// Draws a rounded `line` card from the top of `area` (its cells reset, no
/// fill) with the entries inside; the selected one has an accent `›` and a
/// bold label and detail. Returns the rows used.
pub fn draw_list(
    buf: &mut Buffer,
    area: Rect,
    title: &[Seg],
    view: &ListView,
    theme: &Theme,
    g: &Glyphs,
) -> u16 {
    let shown = view.shown();
    let area = area.intersection(buf.area);
    let card = Rect::new(area.x, area.y, area.width, view.height().min(area.height));
    if shown == 0 || card.width < 12 || card.height < 3 {
        return 0;
    }
    draw_card_frame(buf, card, theme, g);
    let border = theme.rule();
    let left = card.x;
    let right = card.right() - 1;
    let last = card.bottom() - 1;
    let mut x = left + 2;
    put(buf, card, left + 1, card.y, " ", border);
    for seg in title {
        let text = one_line(&seg.text);
        put(buf, card, x, card.y, &text, seg.style(theme));
        x = x.saturating_add(cells(display_width(&text)));
    }
    put(buf, card, x, card.y, " ", border);
    if view.ranked.len() > shown {
        let text = format!(
            " {} of {} ",
            view.selected.min(view.ranked.len() - 1) + 1,
            view.ranked.len()
        );
        let at = right.saturating_sub(cells(display_width(&text)) + 1);
        put(buf, card, at, last, &text, theme.fg(Tone::Dim));
    }

    // Rows start two columns in from the border, two rows down.
    let rows = Rect::new(
        left + 2,
        card.y + 2,
        card.width.saturating_sub(5),
        last.saturating_sub(card.y + 2),
    );
    draw_rows(buf, rows, view, true, theme, g);
    if let Some(note) = view.note {
        let room = usize::from(card.width.saturating_sub(6));
        put(
            buf,
            card,
            left + 2,
            last - 1,
            &truncate(&one_line(note), room, g),
            theme.fg(Tone::Dim),
        );
    }
    card.height
}

/// The most paths `walk` lists.
pub const WALK_LIMIT: usize = 20_000;
/// How many directories deep `walk` goes (the root's children are depth 1).
pub const WALK_DEPTH: usize = 8;
/// Directories `walk` never enters (names starting with `.` are skipped too).
pub const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];

/// The paths under `root`, relative with `/`, directories ending in `/`:
/// breadth first, at most `limit` of them and `WALK_DEPTH` deep. Hidden
/// names and `SKIP_DIRS` are left out and symlinks are not followed. File
/// contents are never read. This blocks on the disk: run it off the UI thread.
pub fn walk(root: &Path, limit: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut queue = VecDeque::from([(root.to_path_buf(), String::new(), 1usize)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        // Reads no more of a huge directory than the limit still allows.
        let room = limit.saturating_sub(found.len());
        if room == 0 {
            break;
        }
        let mut children: Vec<(String, bool)> = read
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let kind = entry.file_type().ok()?;
                // `file_type` does not follow a symlink: it is neither.
                let is_dir = kind.is_dir();
                let skip = name.starts_with('.') || (is_dir && SKIP_DIRS.contains(&name.as_str()));
                (!skip && (is_dir || kind.is_file())).then_some((name, is_dir))
            })
            .take(room)
            .collect();
        children.sort();
        for (name, is_dir) in children {
            if found.len() >= limit {
                return found;
            }
            let rel = format!("{prefix}{name}");
            if is_dir {
                found.push(format!("{rel}/"));
                if depth < WALK_DEPTH {
                    queue.push_back((dir.join(&name), format!("{rel}/"), depth + 1));
                }
            } else {
                found.push(rel);
            }
        }
    }
    found
}

/// What the input asks to complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    /// `/pre`: a command name.
    Commands { query: String },
    /// `/name a b pre`: the argument at `index`.
    Arg {
        command: String,
        index: usize,
        query: String,
    },
    /// `@pre`: a path under the session's directory.
    Path { query: String },
}

/// What the input asks to complete at `cursor` (a byte offset), if anything.
/// `/path/x` is plain text, and so is `//text`.
pub fn completion_at(input: &str, cursor: usize) -> Option<Completion> {
    let mut end = cursor.min(input.len());
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    let before = &input[..end];
    if let Some(rest) = before.strip_prefix('/') {
        if before.contains('\n') {
            return None;
        }
        let Some(split) = rest.find(char::is_whitespace) else {
            return (!rest.contains('/')).then(|| Completion::Commands {
                query: rest.to_owned(),
            });
        };
        let (name, args) = rest.split_at(split);
        if name.contains('/') {
            return None;
        }
        let trailing = args.ends_with(char::is_whitespace);
        let words: Vec<&str> = args.split_whitespace().collect();
        let (index, query) = match (trailing, words.split_last()) {
            (false, Some((last, done))) => (done.len(), (*last).to_owned()),
            _ => (words.len(), String::new()),
        };
        return Some(Completion::Arg {
            command: name.to_owned(),
            index,
            query,
        });
    }
    let token = before.rsplit(char::is_whitespace).next().unwrap_or("");
    token.strip_prefix('@').map(|query| Completion::Path {
        query: query.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_subsequences() {
        assert_eq!(fuzzy("/model", "mo"), Some(vec![1, 2]));
        assert_eq!(fuzzy("/memo", "mo"), Some(vec![1, 4]));
        assert_eq!(fuzzy("/help", "mo"), None);
    }

    fn e(l: &str) -> Entry {
        Entry {
            label: l.into(),
            detail: String::new(),
            tag: String::new(),
            current: false,
            disabled: None,
            danger: false,
            lead: Vec::new(),
            tag_tone: None,
        }
    }

    #[test]
    fn prefix_matches_rank_first() {
        let entries = [e("/memo"), e("/timeout"), e("/model"), e("/permissions")];
        let order: Vec<&str> = rank(&entries, "mo")
            .iter()
            .map(|(i, _)| entries[*i].label.as_str())
            .collect();
        assert_eq!(order, ["/model", "/memo", "/timeout", "/permissions"]);
    }

    #[test]
    fn an_empty_query_keeps_the_given_order() {
        let entries = [e("opus"), e("sonnet"), e("haiku")];
        let order: Vec<usize> = rank(&entries, "").iter().map(|(i, _)| *i).collect();
        assert_eq!(order, [0, 1, 2]);
    }

    #[test]
    fn completion_knows_commands_arguments_and_paths() {
        assert_eq!(
            completion_at("/mo", 3),
            Some(Completion::Commands { query: "mo".into() })
        );
        assert_eq!(
            completion_at("/model so", 9),
            Some(Completion::Arg {
                command: "model".into(),
                index: 0,
                query: "so".into()
            })
        );
        assert_eq!(
            completion_at("look at @src/ma", 15),
            Some(Completion::Path {
                query: "src/ma".into()
            })
        );
        assert_eq!(completion_at("//literal", 9), None);
        assert_eq!(completion_at("hello", 5), None);
        assert_eq!(completion_at("/usr/bin", 8), None);
        assert_eq!(
            completion_at("/", 1),
            Some(Completion::Commands {
                query: String::new()
            })
        );
        assert_eq!(
            completion_at("/x a b", 6),
            Some(Completion::Arg {
                command: "x".into(),
                index: 1,
                query: "b".into()
            })
        );
        assert_eq!(
            completion_at("/model ", 7),
            Some(Completion::Arg {
                command: "model".into(),
                index: 0,
                query: String::new()
            })
        );
    }

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for p in files {
            let path = dir.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        dir
    }

    #[test]
    fn walk_skips_heavy_and_hidden_dirs_and_respects_the_limit() {
        let dir = tree(&[
            "src/main.rs",
            "src/tui/view.rs",
            "target/debug/x",
            ".git/HEAD",
            ".cache/y",
            "README.md",
        ]);
        let mut got = walk(dir.path(), WALK_LIMIT);
        got.sort();
        assert_eq!(
            got,
            [
                "README.md",
                "src/",
                "src/main.rs",
                "src/tui/",
                "src/tui/view.rs"
            ]
        );
        assert_eq!(walk(dir.path(), 2).len(), 2);
    }

    #[test]
    fn walk_stops_reading_a_flat_directory_at_the_limit() {
        let names: Vec<String> = (0..50).map(|i| format!("f{i}.txt")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let dir = tree(&refs);
        assert_eq!(walk(dir.path(), 7).len(), 7);
    }

    #[test]
    fn walk_is_bounded_in_depth() {
        let deep = ["d"; WALK_DEPTH + 3].join("/") + "/f.txt";
        let dir = tree(&[deep.as_str()]);
        let got = walk(dir.path(), WALK_LIMIT);
        assert_eq!(got.len(), WALK_DEPTH);
        assert!(got.iter().all(|p| !p.ends_with("f.txt")));
    }
}
