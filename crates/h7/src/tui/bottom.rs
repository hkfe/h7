//! The bottom stack: the status rule, the input and the footer (spec §3, §6).
//! Nothing here sets a background.

use std::time::Duration;

use h7_protocol::event::SessionState;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};

use super::app::{App, Hint, INPUT_PROMPT_WIDTH, MAX_HINTS, Phase, input_width};
use super::glyphs::{Caps, Glyphs};
use super::modes;
use super::rows::Seg;
use super::theme::{Theme, Tone, Variant};
use super::tools::compact_duration;
use super::transcript::{display_width, truncate};
use super::view::{one_line, put};
use unicode_segmentation::UnicodeSegmentation;

pub const PLACEHOLDER: &str = "ask anything, or type / for commands";
pub const PLACEHOLDER_RUNNING: &str = "type to queue a message for after this turn";
pub const PLACEHOLDER_NO_SESSION: &str = "type a message to start a session here";

/// Footers narrower than this leave out the word `permissions:`.
const PERMISSIONS_WORD_COLUMNS: u16 = 100;

/// What the rule says on its left, in priority order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleLabel {
    None,
    /// The view is scrolled up: rows below it.
    Scrolled {
        below: usize,
    },
    /// The input is a command H7 runs.
    Command,
    /// Ctrl+R: searching the history for this query.
    Search {
        query: String,
    },
    /// The session on screen is working: spinner, phase and time.
    Working {
        phase: Phase,
        tick: u64,
        elapsed: Option<Duration>,
        caps: Caps,
    },
}

/// The status rule: `─` across in the line colour, the label from column 1
/// and `right` ending two columns from the edge.
pub fn draw_rule(
    buf: &mut Buffer,
    area: Rect,
    label: &RuleLabel,
    right: Option<&str>,
    theme: &Theme,
    g: &Glyphs,
) {
    if area.is_empty() {
        return;
    }
    let y = area.y;
    for x in area.x..area.right() {
        buf[(x, y)].reset();
        buf[(x, y)].set_symbol(g.h).set_style(theme.rule());
    }
    let mut left_end = area.x.saturating_add(1);
    let text = match label {
        RuleLabel::Working {
            phase,
            tick,
            elapsed,
            caps,
        } => {
            let rule = Working {
                phase,
                tick: *tick,
                elapsed: *elapsed,
                caps: *caps,
            };
            left_end = draw_working(buf, area, &rule, right.is_some(), theme, g);
            None
        }
        RuleLabel::None => None,
        RuleLabel::Scrolled { below } => Some(format!("{} {below} lines below", g.down)),
        RuleLabel::Command => Some("command".to_owned()),
        RuleLabel::Search { query } => Some(format!("history {} {query}", g.prompt)),
    };
    if let Some(text) = text {
        let x = area.x.saturating_add(2);
        let shown = format!(" {text} ");
        let tone = if matches!(label, RuleLabel::Search { .. }) {
            Tone::Accent
        } else {
            Tone::Muted
        };
        put(buf, area, x, y, &shown, theme.fg(tone));
        left_end = x.saturating_add(u16::try_from(display_width(&shown)).unwrap_or(0));
    }
    if let Some(right) = right {
        let shown = format!(" {right} ");
        let w = u16::try_from(display_width(&shown)).unwrap_or(u16::MAX);
        let x = area.right().saturating_sub(2).saturating_sub(w);
        if x > left_end {
            put(buf, area, x, y, &shown, theme.fg(Tone::Dim));
        }
    }
}

/// The queued messages above the rule: `↳ queued · <first line>` for the
/// first two, then `+N more`.
pub fn draw_queued(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    let queued = app.queued();
    let mut rows = area.y..area.bottom();
    for text in queued.iter().take(2) {
        let Some(y) = rows.next() else {
            return;
        };
        for x in area.x..area.right() {
            buf[(x, y)].reset();
        }
        let head = format!("{} queued {} ", g.queued, g.sep);
        let x = area.x.saturating_add(1);
        put(buf, area, x, y, &head, theme.fg(Tone::Dim));
        let used = u16::try_from(display_width(&head)).unwrap_or(0);
        let room = usize::from(area.right().saturating_sub(x.saturating_add(used)));
        let first = one_line(text.lines().next().unwrap_or(""));
        put(
            buf,
            area,
            x.saturating_add(used),
            y,
            &truncate(&first, room, g),
            theme.fg(Tone::Muted),
        );
    }
    if queued.len() > 2
        && let Some(y) = rows.next()
    {
        for x in area.x..area.right() {
            buf[(x, y)].reset();
        }
        let more = format!("+{} more", queued.len() - 2);
        put(
            buf,
            area,
            area.x.saturating_add(1),
            y,
            &more,
            theme.fg(Tone::Dim),
        );
    }
}

/// Input rows left out above when only `height` of them fit on the screen,
/// so that the cursor's row is among those drawn.
pub fn input_skip(cursor_row: u16, height: u16) -> u16 {
    cursor_row.saturating_sub(height.saturating_sub(1))
}

/// The input: `›` in column 1, the text from column 3, or a dim placeholder
/// when empty. Returns where the cursor goes.
pub fn draw_input(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    theme: &Theme,
    g: &Glyphs,
) -> Option<Position> {
    if area.is_empty() {
        return None;
    }
    let width = input_width(area.width);
    let (_, cursor_row, cursor_column) = app.input_layout(width);
    let skip = input_skip(cursor_row, area.height);
    let prompt = if theme.color() {
        theme.fg(Tone::Accent).add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    put(
        buf,
        area,
        area.x.saturating_add(1),
        area.y,
        g.prompt,
        prompt,
    );
    let text_x = area.x.saturating_add(INPUT_PROMPT_WIDTH);
    if app.input_text().is_empty() {
        let placeholder = if app.active_session().is_none() {
            PLACEHOLDER_NO_SESSION
        } else if app.status_facts().state == Some(SessionState::Running) {
            PLACEHOLDER_RUNNING
        } else {
            PLACEHOLDER
        };
        let room = usize::from(area.right().saturating_sub(text_x));
        let style = theme.fg(Tone::Dim).add_modifier(Modifier::ITALIC);
        put(
            buf,
            area,
            text_x,
            area.y,
            &truncate(placeholder, room, g),
            style,
        );
    } else {
        let rows = app.input_rows(width);
        for (y, row) in (area.y..area.bottom()).zip(rows.iter().skip(usize::from(skip))) {
            put(buf, area, text_x, y, row, theme.fg(Tone::Text));
        }
    }
    let row = cursor_row.saturating_sub(skip);
    let x = text_x
        .saturating_add(cursor_column)
        .min(area.right().saturating_sub(1));
    let y = area.y.saturating_add(row).min(area.bottom() - 1);
    Some(Position::new(x, y))
}

/// The left half of the footer, field by field, each droppable or not.
struct Field {
    segs: Vec<Seg>,
    kind: FieldKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    State,
    Agent,
    Mode,
    Segment,
}

fn fields_width(fields: &[Field]) -> usize {
    let cells: usize = fields
        .iter()
        .map(|f| f.segs.iter().map(|s| display_width(&s.text)).sum::<usize>())
        .sum();
    cells + fields.len().saturating_sub(1) * 3
}

fn hints_width(hints: &[Hint]) -> usize {
    let cells: usize = hints
        .iter()
        .map(|h| display_width(h.key) + 1 + display_width(h.word))
        .sum();
    cells + hints.len().saturating_sub(1) * 3
}

/// The footer: state, agent and permission mode on the left; at most three
/// hints, or a message, on the right.
pub fn draw_footer(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    if area.is_empty() {
        return;
    }
    let facts = app.status_facts();
    let pending = app.pending_approval().is_some();
    let bold = |tone: Tone| theme.fg(tone).add_modifier(Modifier::BOLD);
    let (glyph, word, tone) = match (facts.session_id, facts.state) {
        (None, _) => (g.dot_off, "no session", Tone::Dim),
        _ if pending => (g.pending, "needs you", Tone::Warn),
        (_, Some(SessionState::Running)) => (g.spin(0, true), "working", Tone::Accent),
        (_, Some(SessionState::Idle)) => (g.dot_on, "idle", Tone::Ok),
        (_, Some(SessionState::Starting)) => (g.dot_start, "starting", Tone::Dim),
        (_, Some(SessionState::Exited)) => (g.dot_off, "exited", Tone::Dim),
        (_, None) => (g.dot_start, "starting", Tone::Dim),
    };
    let mut fields = vec![Field {
        segs: vec![Seg::new(format!("{glyph} {word}"), tone)],
        kind: FieldKind::State,
    }];
    if facts.session_id.is_some() {
        let backend = facts.backend.map(one_line).unwrap_or_default();
        let model = facts.model.map(one_line).filter(|m| !m.is_empty());
        let agent = match model {
            Some(model) if !backend.is_empty() => format!("{backend} {} {model}", g.sep),
            Some(model) => model,
            None => backend,
        };
        if !agent.is_empty() {
            fields.push(Field {
                segs: vec![Seg::new(agent, Tone::Muted)],
                kind: FieldKind::Agent,
            });
        }
        let mode = facts.mode.unwrap_or("default");
        let label = modes::footer_label(&one_line(mode), g);
        let bypass = modes::is_bypass(mode);
        let (word_tone, label_tone) = if bypass {
            (Tone::Err, Tone::Err)
        } else {
            (Tone::Dim, Tone::Muted)
        };
        let mut word = Seg::new("permissions: ", word_tone);
        let mut label = Seg::new(label, label_tone);
        if bypass {
            word = word.bold();
            label = label.bold();
        }
        fields.push(Field {
            segs: vec![word, label],
            kind: FieldKind::Mode,
        });
        for segment in facts.segments {
            fields.push(Field {
                segs: vec![Seg::new(one_line(&segment.text), Tone::Dim)],
                kind: FieldKind::Segment,
            });
        }
    }

    let message = app.status_message().map(one_line);
    let mut hints: Vec<Hint> = if message.is_some() {
        Vec::new()
    } else {
        let updown = app.glyphs().updown;
        app.hints()
            .into_iter()
            .take(MAX_HINTS)
            .map(|hint| match hint.key {
                "↑↓" => Hint {
                    key: updown,
                    ..hint
                },
                _ => hint,
            })
            .collect()
    };
    // One inset column each side.
    let room = usize::from(area.width).saturating_sub(2);
    let right_width = |hints: &[Hint]| {
        message
            .as_deref()
            .map_or_else(|| hints_width(hints), display_width)
    };
    let fits = |fields: &[Field], hints: &[Hint]| {
        let right = right_width(hints);
        fields_width(fields) + if right > 0 { 3 + right } else { 0 } <= room
    };
    // Footers under 100 columns leave out the word `permissions:`.
    let drop_word = |fields: &mut Vec<Field>| {
        for f in fields.iter_mut().filter(|f| f.kind == FieldKind::Mode) {
            if f.segs.len() == 2 {
                f.segs.remove(0);
            }
        }
    };
    if area.width < PERMISSIONS_WORD_COLUMNS {
        drop_word(&mut fields);
    }
    // Then hints down to the most important one, segments, the word, the
    // last hint and the model. The mode label is never dropped.
    while !fits(&fields, &hints) && hints.len() > 1 {
        hints.pop();
    }
    while !fits(&fields, &hints) && fields.iter().any(|f| f.kind == FieldKind::Segment) {
        if let Some(i) = fields.iter().rposition(|f| f.kind == FieldKind::Segment) {
            fields.remove(i);
        }
    }
    if !fits(&fields, &hints) {
        drop_word(&mut fields);
    }
    if !fits(&fields, &hints) {
        hints.clear();
    }
    if !fits(&fields, &hints) {
        fields.retain(|f| f.kind != FieldKind::Agent);
    }

    let y = area.y;
    let mut x = area.x.saturating_add(1);
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            x = x.saturating_add(3);
        }
        for seg in &field.segs {
            let mut style = theme.fg(seg.tone);
            if seg.bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if field.kind == FieldKind::State && tone == Tone::Warn {
                style = bold(Tone::Warn);
            }
            put(buf, area, x, y, &seg.text, style);
            x = x.saturating_add(u16::try_from(display_width(&seg.text)).unwrap_or(0));
        }
    }
    let left_end = x;
    let right_edge = area.right().saturating_sub(1);
    if let Some(message) = message {
        let room = usize::from(right_edge.saturating_sub(left_end.saturating_add(3)));
        let text = truncate(&message, room, g);
        let w = u16::try_from(display_width(&text)).unwrap_or(0);
        put(buf, area, right_edge - w, y, &text, theme.message);
        return;
    }
    let w = u16::try_from(hints_width(&hints)).unwrap_or(0);
    let mut x = right_edge.saturating_sub(w);
    for (i, hint) in hints.iter().enumerate() {
        if i > 0 {
            x = x.saturating_add(3);
        }
        let key_style = if hint.key == "ctrl+c" {
            bold(Tone::Warn)
        } else {
            bold(Tone::Muted)
        };
        put(buf, area, x, y, hint.key, key_style);
        x = x.saturating_add(u16::try_from(display_width(hint.key)).unwrap_or(0) + 1);
        put(buf, area, x, y, hint.word, theme.fg(Tone::Dim));
        x = x.saturating_add(u16::try_from(display_width(hint.word)).unwrap_or(0));
    }
}

/// The words of a phase, and the tone its spinner has.
fn phase_text(phase: &Phase, g: &Glyphs) -> (String, Tone) {
    match phase {
        Phase::Idle => (String::new(), Tone::Dim),
        Phase::Starting => ("starting".to_owned(), Tone::Accent),
        Phase::Thinking => ("thinking".to_owned(), Tone::Accent),
        Phase::Writing => ("writing".to_owned(), Tone::Accent),
        Phase::Tool { verb, subject } if subject.is_empty() => (verb.clone(), Tone::Accent),
        Phase::Tool { verb, subject } => (format!("{verb} {}", g.text(subject)), Tone::Accent),
        Phase::Waiting => ("waiting for you".to_owned(), Tone::Warn),
        Phase::Stopping => ("stopping".to_owned(), Tone::Accent),
    }
}

/// Draws ` <spin> <phase>  <time> ` from column 1 of the rule and returns
/// the column after it. No keys and no tokens (spec 0.1). With colour and
/// motion a four-cell band of the phase text sweeps across in white (black
/// on light backgrounds) every two seconds.
struct Working<'a> {
    phase: &'a Phase,
    tick: u64,
    elapsed: Option<Duration>,
    caps: Caps,
}

fn draw_working(
    buf: &mut Buffer,
    area: Rect,
    rule: &Working,
    has_right: bool,
    theme: &Theme,
    g: &Glyphs,
) -> u16 {
    let Working {
        phase,
        tick,
        elapsed,
        caps,
    } = *rule;
    let y = area.y;
    let (text, tone) = phase_text(phase, g);
    let waiting = *phase == Phase::Waiting;
    let glyph = if waiting {
        g.pending
    } else {
        g.spin(tick, caps.reduced_motion)
    };
    let time = elapsed.map(compact_duration);
    let time_width = time.as_deref().map_or(0, |t| display_width(t) + 2);
    // ` ⠋ ` before, ` ` after, and room for the sessions count on the right.
    let reserved = 5 + time_width + if has_right { 24 } else { 0 };
    let room = usize::from(area.width).saturating_sub(reserved).max(1);
    let text = one_line(&text);
    let text = truncate(&text, room, g);
    let blank = Style::new();
    put(buf, area, area.x.saturating_add(1), y, " ", blank);
    let mut x = area.x.saturating_add(2);
    put(buf, area, x, y, glyph, theme.fg(tone));
    put(buf, area, x.saturating_add(1), y, " ", blank);
    x = x.saturating_add(2);
    let base = theme
        .fg(if waiting { Tone::Warn } else { Tone::Text })
        .add_modifier(Modifier::BOLD);
    let len = display_width(&text);
    let shimmer = theme.color() && caps.truecolor && !caps.reduced_motion && !waiting;
    let band_start = if shimmer {
        let phase_ms = (tick % 20) as i64 * 100;
        Some(phase_ms * (len as i64 + 4) / 2000 - 4)
    } else {
        None
    };
    let white = match theme.variant() {
        Variant::Dark => ratatui::style::Color::Rgb(255, 255, 255),
        Variant::Light => ratatui::style::Color::Rgb(0, 0, 0),
    };
    let mut at = 0usize;
    for ch in text.graphemes(true) {
        let mut style = base;
        if let Some(start) = band_start
            && (at as i64) >= start
            && (at as i64) < start + 4
        {
            style = style.fg(white);
        }
        put(buf, area, x, y, ch, style);
        let w = display_width(ch);
        x = x.saturating_add(u16::try_from(w).unwrap_or(1));
        at += w;
    }
    if let Some(time) = time {
        put(buf, area, x, y, "  ", blank);
        x = x.saturating_add(2);
        put(buf, area, x, y, &time, theme.fg(Tone::Dim));
        x = x.saturating_add(u16::try_from(display_width(&time)).unwrap_or(0));
    }
    put(buf, area, x, y, " ", blank);
    x.saturating_add(1)
}
