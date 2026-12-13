//! The bottom stack: the status rule and the input (spec §3, §6). The status
//! line under them is the plugins' (`widgets::draw_bar`). Nothing here sets
//! a background but the bypass tag.

use h7_protocol::event::SessionState;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};

use super::app::{App, INPUT_PROMPT_WIDTH, Phase};
use super::glyphs::{Caps, Glyphs};
use super::modes;
use super::theme::{Theme, Tone, Variant};
use super::transcript::{display_width, truncate};
use super::view::{one_line, put};
use unicode_segmentation::UnicodeSegmentation;

pub const PLACEHOLDER: &str = "ask anything, or type / for commands";
pub const PLACEHOLDER_RUNNING: &str = "type to queue a message for after this turn";
pub const PLACEHOLDER_NO_SESSION: &str = "type a message to start a session here";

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
    /// The session on screen is working: spinner and phase.
    Working {
        phase: Phase,
        tick: u64,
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
        RuleLabel::Working { phase, tick, caps } => {
            let rule = Working {
                phase,
                tick: *tick,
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
        // Cut to what is left between the label and the edge (a message can
        // be long); nothing when too little is left.
        let room = usize::from(area.right().saturating_sub(left_end.saturating_add(5)));
        if room >= 4 {
            let shown = format!(" {} ", truncate(right, room, g));
            let w = u16::try_from(display_width(&shown)).unwrap_or(u16::MAX);
            let x = area.right().saturating_sub(2).saturating_sub(w);
            if x > left_end {
                put(buf, area, x, y, &shown, theme.fg(Tone::Dim));
            }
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
/// when empty; while the mode is bypass, a red `bypass` tag at the right of
/// its first row, whatever plugins draw. Returns where the cursor goes.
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
    let width = app.input_cols(area.width);
    let (_, cursor_row, cursor_column) = app.input_layout(width);
    if app.bypass() {
        draw_bypass_tag(buf, area, theme);
    }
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
    let text_end = text_x.saturating_add(width).min(area.right());
    if app.input_text().is_empty() {
        let placeholder = if app.active_session().is_none() {
            PLACEHOLDER_NO_SESSION
        } else if app.status_facts().state == Some(SessionState::Running) {
            PLACEHOLDER_RUNNING
        } else {
            PLACEHOLDER
        };
        let room = usize::from(text_end.saturating_sub(text_x));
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
    // The tag keeps its cells: the cursor never lands on it.
    let x = text_x
        .saturating_add(cursor_column)
        .min(area.right().saturating_sub(1));
    let y = area.y.saturating_add(row).min(area.bottom() - 1);
    Some(Position::new(x, y))
}

/// ` bypass ` in bold on the error colour at the right of the input's first
/// row, one column in; reversed where there is no colour, so it still stands
/// out.
fn draw_bypass_tag(buf: &mut Buffer, area: Rect, theme: &Theme) {
    let text = modes::BYPASS_TAG;
    let w = u16::try_from(display_width(text)).unwrap_or(0);
    let x = area.right().saturating_sub(w + 1);
    if x <= area.x.saturating_add(INPUT_PROMPT_WIDTH) {
        return;
    }
    let style = if theme.color() {
        theme.fg(Tone::Err).add_modifier(Modifier::BOLD)
    } else {
        Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
    };
    put(buf, area, x, area.y, text, style);
}

/// `42s`, `2m`, `1h`: how long an ask has waited, coarsely.
fn short_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        _ => format!("{}h", secs / 3600),
    }
}

/// The words of a phase, and the tone its spinner has.
fn phase_text(phase: &Phase) -> (String, Tone) {
    match phase {
        Phase::Idle => (String::new(), Tone::Dim),
        Phase::Starting => ("starting".to_owned(), Tone::Accent),
        Phase::Thinking => ("thinking".to_owned(), Tone::Accent),
        Phase::Writing => ("writing".to_owned(), Tone::Accent),
        Phase::Tool { verb, subject } if subject.is_empty() => (verb.clone(), Tone::Accent),
        Phase::Tool { verb, subject } => (format!("{verb} {subject}"), Tone::Accent),
        Phase::Asking { peer, secs: None } => (format!("waiting on {peer}"), Tone::Accent),
        Phase::Asking {
            peer,
            secs: Some(secs),
        } => (
            format!("waiting on {peer} ({})", short_duration(*secs)),
            Tone::Accent,
        ),
        Phase::Waiting => ("waiting for you".to_owned(), Tone::Warn),
        Phase::Stopping => ("stopping".to_owned(), Tone::Accent),
        Phase::Resuming => ("resuming".to_owned(), Tone::Accent),
        Phase::Reconnecting => ("reconnecting".to_owned(), Tone::Warn),
    }
}

/// Draws ` <spin> <phase> ` from column 1 of the rule and returns the
/// column after it. No keys, no time and no tokens. With colour and
/// motion a four-cell band of the phase text sweeps across in white (black
/// on light backgrounds) every two seconds.
struct Working<'a> {
    phase: &'a Phase,
    tick: u64,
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
    let Working { phase, tick, caps } = *rule;
    let y = area.y;
    let (text, tone) = phase_text(phase);
    let waiting = *phase == Phase::Waiting;
    let glyph = if waiting {
        g.pending
    } else if matches!(phase, Phase::Asking { .. }) {
        if g.is_ascii() { "<>" } else { "\u{21c4}" }
    } else {
        g.spin(tick, caps.reduced_motion)
    };
    // ` ⠋ ` before, ` ` after, and room for the sessions count on the right.
    let reserved = 5 + if has_right { 24 } else { 0 };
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
    put(buf, area, x, y, " ", blank);
    x.saturating_add(1)
}
