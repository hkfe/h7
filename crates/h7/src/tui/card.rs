//! The approval card: one question in a sentence, a preview, the keys that
//! answer it and a visible guard (spec §4.7). It is docked above the status
//! rule and never sets a background: it clears the cells it covers.

use std::path::Path;
use std::time::Duration;

use h7_protocol::event::ToolKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::Value;

use super::app::{APPROVAL_GUARD, ApprovalPrompt, PluginPrompt};
use super::diff;
use super::glyphs::Glyphs;
use super::rows::{READ_WIDTH, Seg};
use super::theme::{Theme, Tone};
use super::tools;
use super::transcript::{display_width, sanitize, truncate, wrap_text};

pub const TITLE: &str = "Permission needed";
/// Steps of the bar that fills while the keys are locked.
pub const GUARD_STEPS: usize = 5;
/// The most diff rows the preview shows.
const MAX_DIFF_ROWS: usize = 8;
/// The most summary rows a non-edit preview shows.
const MAX_SUMMARY_ROWS: usize = 3;
/// Border plus two spaces on each side.
const SIDE: usize = 6;
/// Cells between two keys.
const KEY_GAP: usize = 5;

/// What a card shows, whoever asks.
struct Model {
    question: Vec<Vec<Seg>>,
    preview: Vec<Vec<Seg>>,
    /// A blank row between question and preview (a diff).
    separated: bool,
    /// (key, word, tone of the key)
    keys: Vec<(&'static str, String, Tone)>,
    /// What stays at the right edge once the keys are unlocked.
    right: &'static str,
    guard_left: Duration,
    /// (this one, how many) when several wait.
    of: Option<(usize, usize)>,
    /// Only the key row, no border: the full input is on show and needs the room.
    compact: bool,
}

impl Model {
    fn height(&self) -> usize {
        if self.compact {
            return 1;
        }
        let preview = if self.separated && !self.preview.is_empty() {
            self.preview.len() + 1
        } else {
            self.preview.len()
        };
        // border, blank, question, preview, blank, keys, blank, border
        6 + self.question.len() + preview
    }
}

/// The agent's display name: `claude` is `Claude`, `codex` is `Codex`,
/// any other name as given.
pub fn agent_name(backend: &str) -> String {
    match backend {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        other => sanitize(other).replace('\n', " "),
    }
}

/// The verb of the question for `kind`.
pub fn verb(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Shell => "run",
        ToolKind::Edit => "edit",
        ToolKind::Read => "read",
        ToolKind::Search => "search",
        ToolKind::Web => "fetch",
        ToolKind::Plugin => "call",
        ToolKind::Tunnel => "message",
        ToolKind::Other => "use",
    }
}

/// The verb of a receipt for `kind` (`running`, `using <tool>`).
pub fn verb_ing(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Shell => "running",
        ToolKind::Edit => "editing",
        ToolKind::Read => "reading",
        ToolKind::Search => "searching",
        ToolKind::Web => "fetching",
        ToolKind::Plugin => "calling",
        ToolKind::Tunnel => "messaging",
        ToolKind::Other => "using",
    }
}

/// What an approval is about: the command, the path (relative to `cwd`),
/// the URL, or for a tool of no known kind its own name.
pub fn target(kind: ToolKind, tool: &str, input: &Value, cwd: &Path) -> Vec<Seg> {
    match kind {
        ToolKind::Other | ToolKind::Tunnel => vec![Seg::new(sanitize(tool), Tone::Text)],
        ToolKind::Plugin => vec![Seg::new(sanitize(&tools::plugin_label(tool)), Tone::Text)],
        ToolKind::Edit => {
            let files = diff::from_input(tool, input);
            match files.as_slice() {
                [] => tools::subject(kind, input, cwd),
                [one] => {
                    let path = tools::relative_move(&one.path, cwd);
                    vec![Seg::new(sanitize(&path), Tone::Text)]
                }
                many => vec![Seg::new(format!("{} files", many.len()), Tone::Text)],
            }
        }
        _ => tools::subject(kind, input, cwd),
    }
}

/// Columns of the card in a terminal `columns` wide: from column 1, as
/// wide as the reading column plus its gutter.
fn card_width(columns: u16) -> u16 {
    let most = u16::try_from(READ_WIDTH + 3).unwrap_or(u16::MAX);
    columns.saturating_sub(2).min(most)
}

fn inner_width(columns: u16) -> usize {
    usize::from(card_width(columns)).saturating_sub(SIDE).max(1)
}

fn segs_width(segs: &[Seg]) -> usize {
    segs.iter().map(|s| display_width(&s.text)).sum()
}

/// `segs` cut to `width` cells, the last kept one ending in `…`.
fn fit(segs: &[Seg], width: usize, g: &Glyphs) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut left = width;
    for seg in segs {
        if left == 0 {
            break;
        }
        let text = truncate(&seg.text, left, g);
        left = left.saturating_sub(display_width(&text));
        let cut = text != seg.text;
        out.push(Seg {
            text,
            ..seg.clone()
        });
        if cut {
            break;
        }
    }
    out
}

fn bold(text: impl Into<String>) -> Seg {
    Seg::new(text, Tone::Text).bold()
}

/// The subject as the question shows it: paths and URLs in the code tone.
fn coded(segs: &[Seg], kind: ToolKind, g: &Glyphs) -> Vec<Seg> {
    segs.iter()
        .map(|s| Seg {
            text: if kind == ToolKind::Edit {
                tools::spell_move(&s.text, g)
            } else {
                s.text.clone()
            },
            tone: if s.tone == Tone::Text {
                Tone::Code
            } else {
                s.tone
            },
            ..s.clone()
        })
        .collect()
}

/// "Allow Claude to run cargo test?" as rows of segments in `width` cells:
/// one row, or two when the subject does not fit: the sentence ending at
/// `this command?` and the subject on its own row.
pub fn question(agent: &str, prompt: &ApprovalPrompt, width: usize, g: &Glyphs) -> Vec<Vec<Seg>> {
    let verb = verb(prompt.kind);
    let subject = coded(&prompt.subject, prompt.kind, g);
    let mut one = vec![bold(format!("Allow {agent} to {verb} "))];
    one.extend(subject.iter().cloned());
    one.push(bold("?"));
    if segs_width(&one) <= width {
        return vec![one];
    }
    let this = match prompt.kind {
        ToolKind::Shell => "this command",
        ToolKind::Edit | ToolKind::Read => "this file",
        ToolKind::Web => "this page",
        ToolKind::Search => "this search",
        ToolKind::Plugin | ToolKind::Tunnel | ToolKind::Other => "this tool",
    };
    vec![
        vec![bold(format!("Allow {agent} to {verb} {this}?"))],
        fit(&subject, width, g),
    ]
}

/// The diff of an edit, at most `MAX_DIFF_ROWS` rows.
fn diff_preview(prompt: &ApprovalPrompt, width: usize, g: &Glyphs) -> Vec<Vec<Seg>> {
    let files = diff::from_input(prompt.tool, prompt.input);
    let mut out: Vec<Vec<Seg>> = Vec::new();
    for file in &files {
        let room = MAX_DIFF_ROWS.saturating_sub(out.len());
        if room == 0 {
            break;
        }
        let lines = diff::body_lines(file);
        if lines <= room {
            let rows = diff::rows(file, width, None, 0, g);
            out.extend(rows.into_iter().take(room).map(|r| r.segs));
        } else {
            let keep = room.saturating_sub(1);
            let mut rows: Vec<_> = diff::rows(file, width, Some(keep), 0, g)
                .into_iter()
                .map(|r| r.segs)
                .collect();
            // Drop the transcript's own "more" row: the card says how to see them.
            rows.pop();
            rows.truncate(keep);
            out.extend(rows);
            let hidden = lines - keep;
            let s = if hidden == 1 { "" } else { "s" };
            out.push(fit(
                &[Seg::new(
                    format!(
                        "{} {hidden} more changed line{s}   v shows full input",
                        g.fold
                    ),
                    Tone::Dim,
                )],
                width,
                g,
            ));
            break;
        }
    }
    out
}

fn summary_preview(summary: &str, width: usize) -> Vec<Vec<Seg>> {
    wrap_text(summary, width)
        .into_iter()
        .take(MAX_SUMMARY_ROWS)
        .map(|line| vec![Seg::new(line, Tone::Muted)])
        .collect()
}

fn approval_model(prompt: &ApprovalPrompt, columns: u16, g: &Glyphs) -> Model {
    let inner = inner_width(columns);
    let (preview, separated) = if prompt.kind == ToolKind::Edit {
        let rows = diff_preview(prompt, inner, g);
        if rows.is_empty() {
            (summary_preview(&prompt.summary, inner), false)
        } else {
            (rows, true)
        }
    } else if matches!(prompt.kind, ToolKind::Shell | ToolKind::Read) {
        (Vec::new(), false)
    } else {
        (summary_preview(&prompt.summary, inner), false)
    };
    let view = if prompt.show_full {
        "hide full input"
    } else {
        "show full input"
    };
    Model {
        question: question(&prompt.agent, prompt, inner, g),
        preview,
        separated,
        keys: vec![
            ("y", "allow".to_owned(), Tone::Ok),
            ("n", "deny".to_owned(), Tone::Err),
            ("v", view.to_owned(), Tone::Accent),
        ],
        right: "enter never allows",
        guard_left: prompt.guard_left,
        of: (prompt.count > 1).then_some((prompt.index, prompt.count)),
        compact: prompt.compact,
    }
}

fn plugin_model(prompt: &PluginPrompt, columns: u16, g: &Glyphs) -> Model {
    let inner = inner_width(columns);
    let name = sanitize(prompt.name).replace('\n', " ");
    let first = vec![
        bold("Allow plugin "),
        Seg::new(name, Tone::Code),
        bold(" these permissions?"),
    ];
    let question = if segs_width(&first) <= inner {
        vec![first]
    } else {
        vec![
            vec![bold("Allow this plugin these permissions?")],
            fit(&first[1..2], inner, g),
        ]
    };
    let preview = prompt
        .asks
        .split("; ")
        .filter(|a| !a.is_empty())
        .take(MAX_SUMMARY_ROWS)
        .map(|a| {
            fit(
                &[Seg::new(format!("{} {a}", g.bullet), Tone::Muted)],
                inner,
                g,
            )
        })
        .collect();
    Model {
        question,
        preview,
        separated: false,
        keys: vec![
            ("a", "approve".to_owned(), Tone::Ok),
            ("d", "deny".to_owned(), Tone::Err),
        ],
        right: "esc later",
        guard_left: prompt.guard_left,
        of: None,
        compact: false,
    }
}

/// Rows the card needs for `prompt` at `width` (border included), before
/// layout clamps it.
pub fn card_height(prompt: &ApprovalPrompt, width: u16, g: &Glyphs) -> u16 {
    u16::try_from(approval_model(prompt, width, g).height()).unwrap_or(u16::MAX)
}

/// Rows the plugin card needs at `width`.
pub fn plugin_card_height(prompt: &PluginPrompt, width: u16, g: &Glyphs) -> u16 {
    u16::try_from(plugin_model(prompt, width, g).height()).unwrap_or(u16::MAX)
}

/// Draws the card for `prompt` in `area` (the layout's card rows).
pub fn draw_card(buf: &mut Buffer, area: Rect, prompt: &ApprovalPrompt, theme: &Theme, g: &Glyphs) {
    draw(buf, area, &approval_model(prompt, area.width, g), theme, g);
}

/// Draws the plugin approval card in `area`.
pub fn draw_plugin_card(
    buf: &mut Buffer,
    area: Rect,
    prompt: &PluginPrompt,
    theme: &Theme,
    g: &Glyphs,
) {
    draw(buf, area, &plugin_model(prompt, area.width, g), theme, g);
}

/// How many of `GUARD_STEPS` have filled with `left` of the guard to go.
fn filled(left: Duration) -> usize {
    let total = APPROVAL_GUARD.as_millis().max(1);
    let elapsed = total.saturating_sub(left.as_millis());
    let steps = (elapsed * GUARD_STEPS as u128).div_ceil(total);
    usize::try_from(steps)
        .unwrap_or(GUARD_STEPS)
        .min(GUARD_STEPS)
}

fn put(buf: &mut Buffer, bounds: Rect, x: u16, y: u16, text: &str, style: ratatui::style::Style) {
    if y < bounds.y || y >= bounds.bottom() || x >= bounds.right() {
        return;
    }
    let _ = buf.set_stringn(x, y, text, usize::from(bounds.right() - x), style);
}

fn put_segs(buf: &mut Buffer, bounds: Rect, mut x: u16, y: u16, segs: &[Seg], theme: &Theme) {
    for seg in segs {
        put(buf, bounds, x, y, &seg.text, seg.style(theme));
        x = x.saturating_add(u16::try_from(display_width(&seg.text)).unwrap_or(u16::MAX));
    }
}

fn draw(buf: &mut Buffer, area: Rect, m: &Model, theme: &Theme, g: &Glyphs) {
    let width = card_width(area.width);
    if m.compact {
        if area.height > 0 && width >= 8 {
            let row = Rect::new(area.x, area.y, area.width, 1).intersection(buf.area);
            for x in row.x..row.right() {
                buf[(x, row.y)].reset();
            }
            let inner = usize::from(width).saturating_sub(2);
            draw_keys(buf, row, row.x.saturating_add(2), inner, row.y, m, theme, g);
        }
        return;
    }
    let height = u16::try_from(m.height())
        .unwrap_or(u16::MAX)
        .min(area.height);
    if height == 0 || width < 8 {
        return;
    }
    if height < 4 {
        // No room for a border: the question, then the key row.
        let rows = Rect::new(area.x, area.y, area.width, height).intersection(buf.area);
        for y in rows.y..rows.bottom() {
            for x in rows.x..rows.right() {
                buf[(x, y)].reset();
            }
        }
        let inner = usize::from(width).saturating_sub(2);
        let x = rows.x.saturating_add(2);
        let room = usize::from(height) - 1;
        for (i, row) in m.question.iter().take(room).enumerate() {
            put_segs(
                buf,
                rows,
                x,
                rows.y + u16::try_from(i).unwrap_or(0),
                &fit(row, inner, g),
                theme,
            );
        }
        draw_keys(buf, rows, x, inner, rows.bottom() - 1, m, theme, g);
        return;
    }
    let card = Rect::new(area.x.saturating_add(1), area.y, width, height).intersection(buf.area);
    if card.is_empty() {
        return;
    }
    for y in card.y..card.bottom() {
        for x in card.x..card.right() {
            buf[(x, y)].reset();
        }
    }
    let border = theme.fg(Tone::Warn);
    let title = Seg::new(format!(" {TITLE} "), Tone::Warn).bold();
    let left = card.x;
    let right = card.right() - 1;
    let last = card.bottom() - 1;

    // Top edge: title at the left, `1 of N` at the right.
    put(buf, card, left, card.y, g.tl, border);
    let mut line = String::new();
    for _ in left + 1..right {
        line.push_str(g.h);
    }
    put(buf, card, left + 1, card.y, &line, border);
    put(buf, card, right, card.y, g.tr, border);
    put_segs(buf, card, left + 1, card.y, &[title], theme);
    if let Some((index, count)) = m.of {
        let text = format!(" {index} of {count} ");
        let at = right.saturating_sub(u16::try_from(display_width(&text)).unwrap_or(0));
        put(buf, card, at, card.y, &text, theme.fg(Tone::Dim));
    }
    // Bottom edge.
    put(buf, card, left, last, g.bl, border);
    put(buf, card, left + 1, last, &line, border);
    put(buf, card, right, last, g.br, border);
    for y in card.y + 1..last {
        put(buf, card, left, y, g.v, border);
        put(buf, card, right, y, g.v, border);
    }

    // Spread the rows between the edges: the question and the keys first,
    // then a blank above and below them, then the preview.
    let q = m.question.len();
    let mut spare = usize::from(height).saturating_sub(3 + q);
    let take = |spare: &mut usize| {
        let one = usize::from(*spare > 0);
        *spare -= one;
        one
    };
    let pad_top = take(&mut spare);
    let pad_keys = take(&mut spare);
    let (sep, shown) = if m.separated {
        if spare >= 2 {
            let n = (spare - 1).min(m.preview.len());
            (1, n)
        } else {
            (0, 0)
        }
    } else {
        (0, spare.min(m.preview.len()))
    };
    let x = card.x + 3;
    let mut y = card.y + 1 + u16::try_from(pad_top).unwrap_or(0);
    for row in m
        .question
        .iter()
        .take(usize::from(height).saturating_sub(3))
    {
        put_segs(buf, card, x, y, row, theme);
        y += 1;
    }
    y += u16::try_from(sep).unwrap_or(0);
    for row in m.preview.iter().take(shown) {
        put_segs(buf, card, x, y, row, theme);
        y += 1;
    }
    y += u16::try_from(pad_keys).unwrap_or(0);
    if y < card.bottom() - 1 {
        let inner = usize::from(card.width).saturating_sub(SIDE);
        draw_keys(buf, card, card.x + 3, inner, y, m, theme, g);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_keys(
    buf: &mut Buffer,
    bounds: Rect,
    x: u16,
    inner: usize,
    y: u16,
    m: &Model,
    theme: &Theme,
    g: &Glyphs,
) {
    let guarded = !m.guard_left.is_zero();
    let keys = |short: bool| {
        let mut segs = Vec::new();
        for (i, (key, word, tone)) in m.keys.iter().enumerate() {
            if i > 0 {
                let gap = if short { 2 } else { KEY_GAP };
                segs.push(Seg::new(" ".repeat(gap), Tone::Text));
            }
            let (key_tone, word_tone) = if guarded {
                (Tone::Dim, Tone::Dim)
            } else {
                (*tone, Tone::Text)
            };
            segs.push(Seg::new(*key, key_tone).bold());
            if !short {
                segs.push(Seg::new(format!(" {word}"), word_tone));
            }
        }
        segs
    };
    let tail = if guarded {
        let on = filled(m.guard_left);
        let mut bar = String::from("keys unlock ");
        for _ in 0..on {
            bar.push_str(g.guard_on);
        }
        for _ in on..GUARD_STEPS {
            bar.push_str(g.guard_off);
        }
        Seg::new(bar, Tone::Warn)
    } else {
        Seg::new(m.right, Tone::Dim)
    };
    let tail_width = display_width(&tail.text);
    let mut segs = keys(false);
    // The guard must show without colour: the key words give way to it.
    if guarded && segs_width(&segs) + 2 + tail_width > inner {
        segs = keys(true);
    }
    if guarded && segs_width(&segs) + 2 + tail_width > inner {
        segs.clear();
    }
    if segs_width(&segs) + 2 + tail_width <= inner {
        let at = x + u16::try_from(inner - tail_width).unwrap_or(0);
        put_segs(buf, bounds, at, y, &[tail], theme);
    }
    put_segs(buf, bounds, x, y, &fit(&segs, inner, g), theme);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::glyphs::ASCII;
    use serde_json::json;

    fn prompt<'a>(kind: ToolKind, input: &'a Value, left: Duration) -> ApprovalPrompt<'a> {
        ApprovalPrompt {
            id: "a1",
            tool: "Bash",
            summary: crate::tui::transcript::summarize(input),
            full_input: input.to_string(),
            show_full: false,
            kind,
            input,
            subject: target(kind, "Bash", input, Path::new("/work/project")),
            agent: "Claude".into(),
            index: 1,
            count: 1,
            guard_left: left,
            compact: false,
        }
    }

    fn text(rows: &[Vec<Seg>]) -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|s| s.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn the_question_names_the_agent_the_verb_and_the_subject() {
        let input = json!({"command": "cargo test -p h7"});
        let p = prompt(ToolKind::Shell, &input, Duration::ZERO);
        assert_eq!(
            text(&question("Claude", &p, 60, &crate::tui::glyphs::UNICODE)),
            ["Allow Claude to run cargo test -p h7?"]
        );
        let q = question("Claude", &p, 60, &crate::tui::glyphs::UNICODE);
        assert!(q[0][0].bold && q[0][0].tone == Tone::Text);
        assert_eq!(q[0][1].tone, Tone::Code, "the command is in code colour");
    }

    #[test]
    fn a_subject_too_wide_for_the_row_goes_below_the_sentence() {
        let input = json!({"command": "cargo test -p h7"});
        let p = prompt(ToolKind::Shell, &input, Duration::ZERO);
        assert_eq!(
            text(&question("Codex", &p, 30, &crate::tui::glyphs::UNICODE)),
            ["Allow Codex to run this command?", "cargo test -p h7"]
        );
        let input =
            json!({"file_path": "/work/project/src/lib.rs", "old_string": "a", "new_string": "b"});
        let p = prompt(ToolKind::Edit, &input, Duration::ZERO);
        assert_eq!(
            text(&question("Claude", &p, 20, &crate::tui::glyphs::UNICODE)),
            ["Allow Claude to edit this file?", "src/lib.rs"]
        );
    }

    #[test]
    fn verbs_follow_the_kind() {
        let input = json!({});
        for (kind, word) in [
            (ToolKind::Shell, "run"),
            (ToolKind::Edit, "edit"),
            (ToolKind::Read, "read"),
            (ToolKind::Web, "fetch"),
            (ToolKind::Plugin, "call"),
            (ToolKind::Other, "use"),
        ] {
            let p = prompt(kind, &input, Duration::ZERO);
            assert!(
                text(&question("Claude", &p, 80, &crate::tui::glyphs::UNICODE))[0]
                    .starts_with(&format!("Allow Claude to {word} "))
            );
        }
    }

    #[test]
    fn the_guard_fills_a_step_every_fifth_of_a_second() {
        assert_eq!(filled(APPROVAL_GUARD), 0);
        assert_eq!(filled(Duration::from_millis(600)), 2);
        assert_eq!(filled(Duration::from_millis(1)), 5);
        assert_eq!(filled(Duration::ZERO), 5);
    }

    #[test]
    fn heights_follow_the_preview() {
        let shell = json!({"command": "ls"});
        assert_eq!(
            card_height(
                &prompt(ToolKind::Shell, &shell, Duration::ZERO),
                100,
                &crate::tui::glyphs::UNICODE
            ),
            7
        );
        let edit = json!({"file_path": "a.rs", "old_string": "x", "new_string": "y"});
        // question + blank + two diff rows more than a shell card
        assert_eq!(
            card_height(
                &prompt(ToolKind::Edit, &edit, Duration::ZERO),
                100,
                &crate::tui::glyphs::UNICODE
            ),
            10
        );
        let other = json!({"query": "q"});
        assert_eq!(
            card_height(
                &prompt(ToolKind::Other, &other, Duration::ZERO),
                100,
                &crate::tui::glyphs::UNICODE
            ),
            8
        );
    }

    #[test]
    fn the_ascii_card_is_ascii() {
        let input = json!({"command": "ls"});
        let p = prompt(ToolKind::Shell, &input, Duration::from_millis(500));
        let area = Rect::new(0, 0, 60, 8);
        let mut buf = Buffer::empty(area);
        draw_card(&mut buf, area, &p, &Theme::for_hour(12.0, true), &ASCII);
        for y in 0..area.height {
            for x in 0..area.width {
                assert!(
                    buf[(x, y)]
                        .symbol()
                        .chars()
                        .all(|c| (' '..='~').contains(&c)),
                    "{:?} at {x},{y}",
                    buf[(x, y)].symbol()
                );
            }
        }
    }
}
