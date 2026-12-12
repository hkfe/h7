# UI Overhaul ("Horizon") Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the interactive TUI's look and input to the Horizon design. That covers the gutter-glyph transcript grammar, a status rule with the working indicator, a tinted input band, contextual footer hints, tool rows with previews and diffs, an approval card with a visible guard, a slash popup with argument completion, a redesigned switcher, and token-based dark and light themes driven by the hour accent. Every safety rule and fallback mode stays as it is.

**Architecture:** This is a view and input change inside `crates/h7/src/tui/` only. The model (`app.rs`) gains the facts the view needs: phase, hints, timings, expanded items and popup state. `transcript.rs` stops producing `(LineKind, String)` and produces styled `Row`s made of semantic *tones*, so that `theme.rs` alone maps meaning to colour. That keeps `--no-color` exact and keeps tests colour-free. Region placement stays M8's `layout::compute`, extended with the status rule, the approval card and the queued preview. Each task is one PR into `staging`.

**Tech Stack:** Rust 2024, ratatui 0.30 (`TestBackend` for render tests), crossterm 0.29, `unicode-width` 0.2, `unicode-segmentation` 1.12. No new dependency.

Spec: `docs/superpowers/specs/2026-12-12-h7-ui-overhaul.md` (all sections). Mockups: `docs/superpowers/specs/ui-mockups/*.svg`.

## Global Constraints

- **Start only after M8 (`docs/superpowers/plans/2026-12-12-m8-ui-api.md`) has merged into `staging`.** Before Task 1, check every M8 name this plan consumes (listed under each task's *Consumes*) against the merged code. If M8 renamed something, use the merged name and note it in the PR.
- Each task is one branch and one PR into `staging`, named `ui/<nn>-<slug>` (for example `ui/01-glyphs`). Merge in task order; Tasks 16 and 17 are optional.
- Rust edition 2024. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at the end of every task. CI runs on ubuntu-latest, windows-latest and macos-latest.
- `ratatui = { version = "0.30", default-features = false, features = ["crossterm"] }` and `crossterm = "0.29"`. Do not change their features. **No new third-party dependency.**
- Theme: every *text* tone meets **≥ 4.6:1** (WCAG 2) against every surface it is drawn on, at every hour, in both variants (`MIN_CONTRAST` in `theme.rs`). `fg.dim` is never drawn on `bg.select`.
- With `--no-color` or `NO_COLOR` every style is `Style::default()`. Selection then shows as `›` (ASCII `>`), never by colour alone.
- Approval safety, word for word as today: only `y` allows; `n` or Esc deny; `v` shows or hides the details; Enter never allows; `y`, `n`, Esc and `v` do nothing until 1 s after the last keystroke since the request appeared or was replaced; letters typed during the guard go into the input. The existing approval tests in `app.rs`, `keys.rs`, `view.rs` and `tests.rs` must keep passing unchanged except for the asserted screen text. Where a test asserts a drawn string (`[y] allow`), update only the string.
- The UI works at 80x24 and up. Under 40x8 it shows only `terminal too small` (`view::MIN_COLUMNS`, `MIN_ROWS`, `TOO_SMALL` unchanged).
- `render.rs` (the plain text of `run`/`attach`/`send`) is not touched, except where M8 already changed it.
- No emoji. Every glyph has an ASCII form in `glyphs.rs`, and the ASCII screen test asserts every cell is in 0x20..=0x7E.
- The multi-session switcher, help, screensaver, transcript cap (`MAX_ITEMS`), M8 focus order and plugin key resolution keep their behaviour.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible, with a comment saying why.
- TDD: write the failing test, see it fail, implement, see it pass, commit. Make at least one commit per task.
- Commit messages are plain. Do not add `Co-Authored-By` lines or mention tools or assistants.

## Interfaces consumed (from M8 and earlier; verify before Task 1)

- `crates/h7/src/tui/layout.rs` (M8 Task 7): `Demand`, `Layout { transcript, sidebar, bottom, approval, input, status }`, `compute(area, input_rows, approval, &Demand)`, plus constants `SIDEBAR_MIN_COLUMNS = 80`, `SIDEBAR_MIN = 16`, `PANEL_MIN_ROWS = 3`, `MIN_TRANSCRIPT_ROWS = 3`.
- `crates/h7/src/tui/widgets.rs` (M8): `PanelView`, `draw_panel`, `draw_overlay`, `draw_toasts`, `filter`, `natural_rows`, `PICKER_ROWS`.
- `crates/h7/src/tui/ui.rs` (M8): `UiState`, `ShownToast`.
- `h7_protocol::ui::{StyleToken, Span, Line as UiLine, Widget, PanelSpec, Block}` (M8 Task 1).
- `Theme::token(StyleToken) -> Style` (M8).
- `transcript::Item::{User, Assistant, Tool, Approval, Error, Exited, Notice, Context, Relay, Custom}` (M3 and M5 and M8). `Transcript::apply`, `wrap_tail`, `prefixed`, `wrap_text`, `truncate`, `display_width`, `sanitize`. Test helpers `applied`, `texts`.
- `app::{App, Action, Effect, Mode, StatusFacts, ApprovalPrompt, input_height, input_width, transcript_width, MAX_INPUT_LINES, APPROVAL_GUARD}`, `App::{key, update, input_layout, status_facts, pending_approval, commands, mode}`.
- `view::{draw, put, draw_box, centered, cells, one_line, pad}` (`pub(super)` since M8). Test helpers in `view.rs` tests: `render_with`, `render`, `resized`, `attached`, `info`, `past_guard`, `Screen::{text, has, row_with, last}`.
- M5: `CommandInfo` with declared `args` (`ArgSpec { name, kind: ArgKind::{String, Enum(Vec<String>), Session, Path, Rest}, description }`), `SessionInfo.mode`, `BackendInfo { models, modes }`, and the built-in `/model` and `/mode`.
- `palette::{Palette, palette_at}`.

## File Structure

```
crates/h7/src/tui/
  glyphs.rs      (new)  Caps (ascii, truecolor, reduced_motion), Glyphs UNICODE/ASCII, spinner
  rows.rs        (new)  Seg, Row, Gutter: styled transcript rows in tones; draw_row; Row::text
  markdown.rs    (new)  line-oriented markdown -> Vec<Row> (headings, emphasis, code, lists,
                        quotes, rules, tables, fenced code with lexical tint)
  diff.rs        (new)  line diff (LCS), hunks, word emphasis; sources from tool inputs
  tools.rs       (new)  verb/tense per kind, subjects, previews, failure_reason, exploring groups
  bottom.rs      (new)  status rule, input band, queued preview, footer (facts + hints)
  card.rs        (new)  approval card
  popup.rs       (new)  shared ListView (popups, switcher, M8 pickers), slash/arg/@ completion
  theme.rs              Tone, Surface, Variant; token tables; hour accent; contrast tests
  transcript.rs         items keep output and timings; wrap_tail -> Vec<Row>; grammar
  layout.rs             Bottom { input_rows, card_rows, queued_rows }; rule and footer rects
  app.rs                Phase, hints, turn timing, expanded/browse, popup, history search,
                        paste tokens, queued preview
  keys.rs               new commands (Ctrl+O, Ctrl+Up, Alt+Up/Down, Ctrl+R, readline, Shift+Tab)
  view.rs               draws through rows/bottom/card/popup; switcher and help redesign
  widgets.rs            M8 panels in the new look
  mod.rs                fast tick while working; keyboard enhancement; caps detection
  tests.rs              end-to-end checks of the new screens
crates/h7/src/main.rs   --ascii and --theme flags
README.md               "The interactive UI" rewritten to the new look
```

---

### Task 1: Glyphs and terminal capabilities

**Files:**
- Create: `crates/h7/src/tui/glyphs.rs`
- Modify: `crates/h7/src/tui/mod.rs` (`pub mod glyphs;`, add `caps: Caps` to `Options`, detect in `run`), `crates/h7/src/main.rs` (`--ascii` flag on the TUI args)
- Test: unit tests in `glyphs.rs`

**Interfaces:**
- Consumes: `TuiArgs`, `Options` in `mod.rs`.
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps { pub ascii: bool, pub truecolor: bool, pub reduced_motion: bool }
impl Caps {
    /// `var` reads an environment variable; `windows` is cfg!(windows).
    pub fn detect(var: impl Fn(&str) -> Option<String>, ascii_flag: bool, windows: bool) -> Caps;
}
#[derive(Debug, PartialEq, Eq)]
pub struct Glyphs {
    pub prompt: &'static str, pub assistant: &'static str, pub thinking: &'static str,
    pub elbow: &'static str, pub done: &'static str, pub failed: &'static str,
    pub interrupted: &'static str, pub pending: &'static str, pub warn: &'static str,
    pub info: &'static str, pub context: &'static str, pub relay: &'static str,
    pub custom: &'static str, pub dot_on: &'static str, pub dot_start: &'static str,
    pub dot_off: &'static str, pub queued: &'static str, pub minus: &'static str,
    pub gap: &'static str, pub ellipsis: &'static str, pub up: &'static str,
    pub down: &'static str, pub sep: &'static str, pub swatch: &'static str,
    pub guard_on: &'static str, pub guard_off: &'static str, pub cursor: &'static str,
    pub h: &'static str, pub v: &'static str, pub tl: &'static str, pub tr: &'static str,
    pub bl: &'static str, pub br: &'static str,
    pub spinner: &'static [&'static str], pub still: &'static str,
}
pub static UNICODE: Glyphs; pub static ASCII: Glyphs;
impl Glyphs {
    pub fn for_caps(caps: Caps) -> &'static Glyphs;
    /// Frame `tick` of the spinner, or `still` under reduced motion.
    pub fn spin(&self, tick: u64, reduced: bool) -> &'static str;
}
```

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn ascii_is_chosen_by_flag_env_linux_console_or_legacy_windows() {
        assert!(Caps::detect(env(&[]), true, false).ascii);
        assert!(Caps::detect(env(&[("H7_ASCII", "1")]), false, false).ascii);
        assert!(Caps::detect(env(&[("TERM", "linux")]), false, false).ascii);
        assert!(Caps::detect(env(&[]), false, true).ascii, "conhost: no WT_SESSION, no TERM_PROGRAM");
        assert!(!Caps::detect(env(&[("WT_SESSION", "x")]), false, true).ascii);
        assert!(!Caps::detect(env(&[("TERM", "xterm-256color")]), false, false).ascii);
    }

    #[test]
    fn truecolor_and_reduced_motion_come_from_the_environment() {
        assert!(Caps::detect(env(&[("COLORTERM", "truecolor")]), false, false).truecolor);
        assert!(Caps::detect(env(&[("COLORTERM", "24bit")]), false, false).truecolor);
        assert!(!Caps::detect(env(&[]), false, false).truecolor);
        assert!(Caps::detect(env(&[("H7_REDUCED_MOTION", "1")]), false, false).reduced_motion);
    }

    fn all(g: &Glyphs) -> Vec<&'static str> {
        let mut v = vec![g.prompt, g.assistant, g.thinking, g.elbow, g.done, g.failed,
            g.interrupted, g.pending, g.warn, g.info, g.context, g.relay, g.custom, g.dot_on,
            g.dot_start, g.dot_off, g.queued, g.minus, g.gap, g.up, g.down, g.sep, g.swatch,
            g.guard_on, g.guard_off, g.cursor, g.h, g.v, g.tl, g.tr, g.bl, g.br, g.still];
        v.extend_from_slice(g.spinner);
        v
    }

    #[test]
    fn every_glyph_is_one_cell_and_ascii_is_printable_ascii() {
        for g in all(&UNICODE) {
            assert_eq!(g.width(), 1, "{g:?}");
        }
        for g in all(&ASCII).into_iter().chain([ASCII.ellipsis]) {
            assert!(g.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{g:?}");
        }
    }

    #[test]
    fn the_spinner_cycles_and_stands_still_under_reduced_motion() {
        assert_eq!(UNICODE.spin(0, false), "⠋");
        assert_eq!(UNICODE.spin(10, false), "⠋");
        assert_eq!(UNICODE.spin(3, true), "◌");
        assert_eq!(ASCII.spin(1, false), "/");
    }
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::glyphs`
Expected: compile error, because `glyphs` does not exist yet.

- [ ] **Step 3: Implement**

```rust
//! Every glyph the TUI draws, in a Unicode and an ASCII set, and the terminal
//! capabilities that choose between them (spec §10).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps { pub ascii: bool, pub truecolor: bool, pub reduced_motion: bool }

impl Caps {
    pub fn detect(var: impl Fn(&str) -> Option<String>, ascii_flag: bool, windows: bool) -> Caps {
        let set = |k: &str| var(k).is_some_and(|v| !v.is_empty() && v != "0");
        let legacy_windows = windows && var("WT_SESSION").is_none() && var("TERM_PROGRAM").is_none();
        Caps {
            ascii: ascii_flag || set("H7_ASCII") || var("TERM").as_deref() == Some("linux") || legacy_windows,
            truecolor: matches!(var("COLORTERM").as_deref(), Some("truecolor" | "24bit")),
            reduced_motion: set("H7_REDUCED_MOTION"),
        }
    }
}

pub static UNICODE: Glyphs = Glyphs {
    prompt: "›", assistant: "◆", thinking: "∴", elbow: "╰", done: "✓", failed: "✗",
    interrupted: "■", pending: "?", warn: "!", info: "·", context: "+", relay: "↪",
    custom: "◇", dot_on: "●", dot_start: "◌", dot_off: "○", queued: "↳", minus: "−",
    gap: "⋮", ellipsis: "…", up: "↑", down: "↓", sep: "·", swatch: "▌",
    guard_on: "▰", guard_off: "▱", cursor: "▍", h: "─", v: "│", tl: "╭", tr: "╮",
    bl: "╰", br: "╯",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"], still: "◌",
};

pub static ASCII: Glyphs = Glyphs {
    prompt: ">", assistant: "*", thinking: "~", elbow: "`", done: "+", failed: "x",
    interrupted: "#", pending: "?", warn: "!", info: "-", context: "+", relay: ">",
    custom: "o", dot_on: "*", dot_start: ".", dot_off: "o", queued: ">", minus: "-",
    gap: ":", ellipsis: "...", up: "^", down: "v", sep: "|", swatch: "|",
    guard_on: "#", guard_off: ".", cursor: "_", h: "-", v: "|", tl: "+", tr: "+",
    bl: "+", br: "+",
    spinner: &["|", "/", "-", "\\"], still: "o",
};

impl Glyphs {
    pub fn for_caps(caps: Caps) -> &'static Glyphs {
        if caps.ascii { &ASCII } else { &UNICODE }
    }
    pub fn spin(&self, tick: u64, reduced: bool) -> &'static str {
        if reduced {
            return self.still;
        }
        // The length is a non-zero constant in both sets, so the index is in range.
        self.spinner[(tick % self.spinner.len() as u64) as usize]
    }
}
```

The `Glyphs` struct definition is in *Produces* above. In `mod.rs::run`, set `caps: Caps::detect(|k| std::env::var(k).ok(), args.ascii, cfg!(windows))`. In `main.rs`, add `#[arg(long)] ascii: bool` next to `--no-color`, with help text `ASCII glyphs only (also H7_ASCII=1)`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::glyphs`
Expected: 4 passed.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/glyphs.rs crates/h7/src/tui/mod.rs crates/h7/src/main.rs
git commit -m "TUI: glyph sets with ASCII fallbacks and terminal capability detection"
```

---

### Task 2: Theme tokens, light variant, hour accent

**Files:**
- Modify: `crates/h7/src/tui/theme.rs` (rewrite the struct; keep `rgb`, `contrast_on_black` and the contrast helpers), `crates/h7/src/tui/mod.rs` (variant detection), `crates/h7/src/main.rs` (`--theme dark|light`)
- Test: unit tests in `theme.rs`

**Interfaces:**
- Consumes: `palette_at`, `Palette`; M8 `StyleToken`.
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone { Text, Muted, Dim, Accent, Code, Ok, Warn, Err, Add, Del, OnAccent }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface { Base, User, Raised, Select, Add, AddEmph, Del, DelEmph }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant { #[default] Dark, Light }
impl Variant { pub fn detect(var: impl Fn(&str) -> Option<String>, flag: Option<Variant>) -> Variant; }
impl Theme {
    pub fn new(hour: f64, variant: Variant, no_color: bool) -> Theme;
    pub fn for_hour(hour: f64, no_color: bool) -> Theme;          // = new(hour, Dark, no_color); kept for tests
    pub fn fg(&self, tone: Tone) -> Style;                         // Style::default() without colour
    pub fn on(&self, tone: Tone, surface: Surface) -> Style;       // fg + bg (Base = no bg)
    pub fn fill(&self, surface: Surface) -> Style;                 // bg only
    pub fn rule(&self) -> Style;                                   // `line` colour, not text
    pub fn swatch(&self, session_id: &str) -> Style;               // FNV-1a hash into 6 colours
    pub fn mark(&self, rgb: [u8; 3]) -> Style;                     // unchanged
    pub fn palette(&self) -> &Palette;                             // unchanged
    pub fn token(&self, token: StyleToken) -> Style;               // M8; remapped in Step 3
    pub fn state(&self, state: SessionState) -> Style;             // unchanged meaning
    pub fn color(&self) -> bool;
}
/// Tones drawn on each surface; the contrast test walks this table.
pub const DRAWN_ON: &[(Surface, &[Tone])];
```

The old named fields (`user`, `assistant`, `tool_running`, …) and `Theme::line(LineKind)` stay as thin wrappers until Task 5 removes their last callers. Each wrapper is one line, for example `pub fn dim_style(&self) -> Style { self.fg(Tone::Dim) }`. Every call site keeps compiling, and this task changes no drawn colour except through the new tables.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn every_text_tone_is_readable_on_every_surface_it_is_drawn_on() {
    for variant in [Variant::Dark, Variant::Light] {
        for tenth in 0..240 {
            let theme = Theme::new(f64::from(tenth) / 10.0, variant, false);
            for (surface, tones) in DRAWN_ON {
                let bg = surface_rgb(&theme, *surface);
                for tone in *tones {
                    let fg = theme.fg(*tone).fg.expect("a coloured tone");
                    let ratio = contrast(fg, bg);
                    assert!(ratio >= MIN_CONTRAST,
                        "{variant:?} {tone:?} on {surface:?} at {tenth}: {ratio:.2}");
                }
            }
        }
    }
}

#[test]
fn dim_is_never_drawn_on_the_selection() {
    let select = DRAWN_ON.iter().find(|(s, _)| *s == Surface::Select).unwrap();
    assert!(!select.1.contains(&Tone::Dim));
}

#[test]
fn only_the_accent_follows_the_hour() {
    let noon = Theme::new(12.0, Variant::Dark, false);
    let dusk = Theme::new(18.0, Variant::Dark, false);
    assert_ne!(noon.fg(Tone::Accent), dusk.fg(Tone::Accent));
    for tone in [Tone::Muted, Tone::Dim, Tone::Code, Tone::Ok, Tone::Warn, Tone::Err, Tone::Add, Tone::Del] {
        assert_eq!(noon.fg(tone), dusk.fg(tone), "{tone:?}");
    }
}

#[test]
fn without_colour_every_tone_and_surface_is_plain() {
    let t = Theme::new(12.0, Variant::Light, true);
    for tone in [Tone::Text, Tone::Accent, Tone::Err, Tone::Add] {
        assert_eq!(t.fg(tone), Style::default());
    }
    assert_eq!(t.fill(Surface::User), Style::default());
    assert_eq!(t.swatch("a1b2c3"), Style::default());
}

#[test]
fn the_swatch_depends_on_the_id_only() {
    let t = Theme::for_hour(12.0, false);
    assert_eq!(t.swatch("a1b2c3"), t.swatch("a1b2c3"));
    let distinct: std::collections::HashSet<_> =
        ["a", "b", "c", "d", "e", "f", "g", "h"].iter().map(|id| format!("{:?}", t.swatch(id))).collect();
    assert!(distinct.len() >= 4);
}

#[test]
fn light_is_chosen_by_flag_or_a_light_colorfgbg() {
    let none = |_: &str| None;
    assert_eq!(Variant::detect(none, None), Variant::Dark);
    assert_eq!(Variant::detect(none, Some(Variant::Light)), Variant::Light);
    assert_eq!(Variant::detect(|k: &str| (k == "COLORFGBG").then(|| "0;15".to_owned()), None), Variant::Light);
    assert_eq!(Variant::detect(|k: &str| (k == "H7_THEME").then(|| "light".to_owned()), None), Variant::Light);
}

#[test]
fn style_tokens_map_onto_tones() {
    let t = Theme::for_hour(12.0, false);
    assert_eq!(t.token(StyleToken::Dim), t.fg(Tone::Dim));
    assert_eq!(t.token(StyleToken::Accent), t.fg(Tone::Accent));
    assert_eq!(t.token(StyleToken::Error), t.fg(Tone::Err));
    assert_eq!(t.token(StyleToken::Title), t.fg(Tone::Text).add_modifier(Modifier::BOLD));
}
```

`surface_rgb` is a test helper. It returns the surface's colour, or black (dark) or white (light) for `Base`. Keep the existing `contrast` and `luminance` helpers.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::theme`
Expected: compile errors (`Tone`, `Surface`, `Variant`, `Theme::new` missing).

- [ ] **Step 3: Implement**

The token tables use the values of spec §9.2:

```rust
struct Tokens {
    text: Option<[u8; 3]>, // None = terminal default (dark and light)
    muted: [u8; 3], dim: [u8; 3], code: [u8; 3], ok: [u8; 3], warn: [u8; 3], err: [u8; 3],
    add: [u8; 3], del: [u8; 3], on_accent: [u8; 3], line: [u8; 3],
    user: [u8; 3], raised: [u8; 3], select: [u8; 3],
    add_bg: [u8; 3], add_emph: [u8; 3], del_bg: [u8; 3], del_emph: [u8; 3],
    base: [u8; 3], // what contrast is measured against for Base
}
const DARK: Tokens = Tokens {
    text: None, muted: [0xa3, 0xa7, 0xb8], dim: [0x86, 0x8a, 0x9c], code: [0xd9, 0xb8, 0xff],
    ok: [0x5a, 0xd4, 0x8c], warn: [0xf0, 0xc4, 0x5c], err: [0xff, 0x6e, 0x6e],
    add: [0x7f, 0xe3, 0xa3], del: [0xff, 0x9a, 0x9a], on_accent: [0, 0, 0], line: [0x3d, 0x44, 0x59],
    user: [0x1c, 0x20, 0x30], raised: [0x17, 0x1a, 0x24], select: [0x26, 0x2b, 0x40],
    add_bg: [0x13, 0x30, 0x1f], add_emph: [0x1f, 0x4a, 0x2e], del_bg: [0x3b, 0x15, 0x19],
    del_emph: [0x5c, 0x1f, 0x25], base: [0, 0, 0],
};
const LIGHT: Tokens = Tokens {
    text: None, muted: [0x4f, 0x54, 0x66], dim: [0x58, 0x5d, 0x6f], code: [0x7b, 0x3f, 0xb8],
    ok: [0x14, 0x6c, 0x34], warn: [0x7d, 0x52, 0x00], err: [0xb8, 0x1d, 0x29],
    add: [0x17, 0x66, 0x3a], del: [0xb0, 0x22, 0x2c], on_accent: [0xff, 0xff, 0xff], line: [0xc9, 0xce, 0xdb],
    user: [0xee, 0xf1, 0xf7], raised: [0xf6, 0xf7, 0xfa], select: [0xe3, 0xe8, 0xf4],
    add_bg: [0xdf, 0xf6, 0xe5], add_emph: [0xb9, 0xec, 0xc6], del_bg: [0xfc, 0xe8, 0xe8],
    del_emph: [0xf6, 0xc4, 0xc4], base: [0xff, 0xff, 0xff],
};
pub const DRAWN_ON: &[(Surface, &[Tone])] = &[
    (Surface::Base, &[Tone::Muted, Tone::Dim, Tone::Accent, Tone::Code, Tone::Ok, Tone::Warn, Tone::Err, Tone::Add, Tone::Del]),
    (Surface::User, &[Tone::Muted, Tone::Dim, Tone::Accent, Tone::Code]),
    (Surface::Raised, &[Tone::Muted, Tone::Dim, Tone::Accent, Tone::Code, Tone::Ok, Tone::Warn, Tone::Err]),
    (Surface::Select, &[Tone::Muted, Tone::Accent, Tone::Code, Tone::Ok, Tone::Warn, Tone::Err]),
    (Surface::Add, &[Tone::Add, Tone::Muted, Tone::Code]),
    (Surface::Del, &[Tone::Del, Tone::Muted, Tone::Code, Tone::Dim]),
];
```

- The accent is the palette's second stop for the hour. For Dark it is lifted towards `LIGHT_BLEND` with the existing `rgb()`. For Light it is darkened with a mirror `rgb_on_white()` (blend towards `[20, 24, 40]` until it reaches `MIN_CONTRAST` against white *and* against `select`). In both variants the lift is checked against the darkest (Dark) or lightest (Light) surface in `DRAWN_ON` for `Accent`, so the test holds on `Select`.
- `Variant::detect`: the flag wins; then `H7_THEME` (`dark`/`light`); then `COLORFGBG`, read as light when the last `;` field is `7` or `15`; otherwise Dark.
- `swatch`: FNV-1a over the id's bytes, modulo 6, into `[0x7a,0xa2,0xff]`, `[0xff,0x8f,0xc8]`, `[0xff,0xb8,0x6b]`, `[0x6f,0xe0,0xd0]`, `[0xc3,0x9b,0xff]`, `[0xd8,0xcf,0x6a]`.
- `token`: Text → `fg(Text)`, Dim → `fg(Dim)`, Accent → `fg(Accent)`, Title → `fg(Text)` + bold, Code → `fg(Code)`, Ok/Warn/Error → `fg(Ok/Warn/Err)`.
- Keep `themes_differ_only_when_what_they_draw_does` working: `Theme` derives `PartialEq` over the resolved tables and the rounded palette.
- `main.rs`: `#[arg(long, value_parser = ["dark", "light"])] theme: Option<String>`. `mod.rs` passes `Variant::detect(|k| std::env::var(k).ok(), flag)` to every `Theme::new` call (startup, and the hourly refresh at the `Theme::for_hour` call sites).

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::theme`
Expected: all theme tests pass, old and new.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/theme.rs crates/h7/src/tui/mod.rs crates/h7/src/main.rs
git commit -m "TUI theme: semantic tones and surfaces, light variant, hour accent, contrast on every surface"
```

---

### Task 3: Styled rows

**Files:**
- Create: `crates/h7/src/tui/rows.rs`
- Modify: `crates/h7/src/tui/transcript.rs` (`wrap_tail` and the test-only `wrap` return `Vec<Row>`; `wrap_item` builds rows), `crates/h7/src/tui/view.rs` (`draw_transcript` calls `draw_row`), `crates/h7/src/tui/mod.rs` (`pub mod rows;`)
- Test: unit tests in `rows.rs`; existing transcript tests switch from `texts(&[Line])` to `texts(&[Row])`

**Interfaces:**
- Consumes: `Tone`, `Surface`, `Theme::{fg, on, fill}` (Task 2); `Glyphs` (Task 1); `display_width`, `truncate`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg { pub text: String, pub tone: Tone, pub bold: bool, pub italic: bool,
                 pub underline: bool, pub strike: bool, pub on: Option<Surface> }
impl Seg {
    pub fn new(text: impl Into<String>, tone: Tone) -> Seg;
    pub fn bold(self) -> Seg; pub fn italic(self) -> Seg; pub fn underline(self) -> Seg;
    pub fn strike(self) -> Seg; pub fn on(self, s: Surface) -> Seg;
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The glyph in column 1 (None: blank gutter).
    pub gutter: Option<Seg>,
    /// Content from column 3 (indent already included as leading spaces).
    pub segs: Vec<Seg>,
    /// Right-aligned meta on this row (a duration, a counter); cut first when narrow.
    pub meta: Option<Seg>,
    /// Full-width background (user band, diff rows), from column 0 to the right edge.
    pub fill: Option<Surface>,
    /// Which transcript item this row belongs to (browse mode, expansion).
    pub item: usize,
}
impl Row {
    pub fn blank(item: usize) -> Row;
    /// What the row reads as plain text: gutter, a space, the segs, and the meta two spaces
    /// after. Tests assert on this.
    pub fn text(&self) -> String;
    pub fn width(&self) -> usize;
}
/// Draws `row` on line `y` of `area`, with the 1-column inset, the gutter in column 1,
/// content from column 3, the meta right-aligned 1 column from the edge (dropped when it
/// would overlap content) and `fill` across the whole width.
pub fn draw_row(buf: &mut Buffer, area: Rect, y: u16, row: &Row, theme: &Theme);
/// `text` word-wrapped to `width` cells as rows of one tone, with `first` gutter on the
/// first row and a hanging indent of `indent` spaces on the rest.
pub fn wrapped(text: &str, tone: Tone, width: usize, indent: usize) -> Vec<Vec<Seg>>;
/// Content width for a terminal of `columns`: columns - 1 inset - 2 gutter - 1 right inset.
pub fn content_width(columns: u16) -> usize;
```

`LineKind` and `Line` are removed at the end of this task. `wrap_item` produces exactly today's text with today's prefixes (`> `, `⏵ `, `· `, `✗ `), but as rows. **The grammar does not change in this task**; Task 5 changes it. So existing text assertions only lose the `LineKind` half of each tuple.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{buffer::Buffer, layout::Rect};
    use crate::tui::theme::Theme;

    fn row(gutter: &str, text: &str) -> Row {
        Row { gutter: Some(Seg::new(gutter, Tone::Ok)), segs: vec![Seg::new(text, Tone::Text)],
              meta: Some(Seg::new("4.2s", Tone::Dim)), fill: None, item: 0 }
    }

    fn line(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_owned()
    }

    #[test]
    fn gutter_content_and_meta_land_on_their_columns() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        draw_row(&mut buf, buf.area, 0, &row("✓", "Ran cargo test"), &Theme::for_hour(12.0, true));
        assert_eq!(line(&buf, 0), " ✓ Ran cargo test                    4.2s");
    }

    #[test]
    fn meta_is_dropped_before_content_is_cut() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        draw_row(&mut buf, buf.area, 0, &row("✓", "Ran cargo test --all"), &Theme::for_hour(12.0, true));
        assert_eq!(line(&buf, 0), " ✓ Ran cargo test --");
    }

    #[test]
    fn fill_paints_the_whole_width() {
        let theme = Theme::for_hour(12.0, false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 1));
        let r = Row { fill: Some(Surface::User), ..Row::blank(0) };
        draw_row(&mut buf, buf.area, 0, &r, &theme);
        for x in 0..10 {
            assert_eq!(buf[(x, 0)].bg, theme.fill(Surface::User).bg.unwrap());
        }
    }

    #[test]
    fn wrapped_hangs_continuation_rows() {
        let rows = wrapped("one two three four", Tone::Text, 9, 2);
        let texts: Vec<String> = rows.iter().map(|r| r.iter().map(|s| s.text.as_str()).collect()).collect();
        assert_eq!(texts, ["one two", "  three", "  four"]);
    }

    #[test]
    fn content_width_leaves_the_insets_and_gutter() {
        assert_eq!(content_width(80), 76);
        assert_eq!(content_width(3), 1);
    }
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::rows`
Expected: compile error (module missing).

- [ ] **Step 3: Implement** `rows.rs` from the interfaces above:
  - `draw_row`: clear the line; if `fill`, set the bg of every cell; put the gutter at `x + 1`; put the segs from `x + 3`, cut with `truncate` at `area.width - 4`; put the meta at `right - 1 - meta_width` when that leaves at least 2 cells after the content's end. Each seg's style is `theme.on(seg.tone, seg.on.or(row.fill).unwrap_or(Surface::Base))` plus its modifiers.
  - `wrapped`: reuse `transcript::wrap_text` on `width - indent` for rows after the first.
  - Then in `transcript.rs`, rewrite `wrap_item` so each `push(kind, text)` becomes `rows.push(Row { gutter, segs, .. })`. The old prefix becomes the gutter (`>` → gutter `>`, `⏵`, `·`, `✗`). Change `wrap_tail` to `pub fn wrap_tail(items: &[Item], width: u16, at_least: usize) -> Vec<Row>`, where `width` is now `content_width`. Update `Transcript`'s line-count cache to count rows. Change `texts` in the transcript tests to `fn texts(rows: &[Row]) -> Vec<String> { rows.iter().map(Row::text).collect() }` and fix the assertions (only the kind is dropped).
  - In `view.rs`, `draw_transcript` loops `draw_row(buf, area, y, row, theme)`.

- [ ] **Step 4: Run all TUI tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass. Screen text in `view.rs` tests moves right by one column (the inset). Update those expected strings in this task.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: transcript rows of semantic tones with gutter, meta and fill"
```

---

### Task 4: The bottom stack: status rule, input band, footer

**Files:**
- Create: `crates/h7/src/tui/bottom.rs`
- Modify: `crates/h7/src/tui/layout.rs` (`Bottom`, `rule`/`footer` rects), `crates/h7/src/tui/app.rs` (`Hint`, `App::hints`, `App::next_turn`, new height arithmetic), `crates/h7/src/tui/view.rs` (draw through `bottom`)
- Test: unit tests in `layout.rs` and `bottom.rs`; screen tests in `view.rs`

**Interfaces:**
- Consumes: M8 `layout::{compute, Demand, Layout}`; `App::{status_facts, input_layout, pending_approval, mode}`; `Theme`, `Glyphs`, `rows::Seg`.
- Produces:

```rust
// layout.rs
pub const RULE_ROWS: u16 = 1;
pub const FOOTER_ROWS: u16 = 1;
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bottom { pub input_rows: u16, pub card_rows: u16, pub queued_rows: u16 }
// Layout gains `rule: Rect`, `queued: Option<Rect>`, `card: Option<Rect>`; `status` is renamed `footer`;
// `approval` is replaced by `card`.
pub fn compute(area: Rect, bottom: Bottom, demand: &Demand) -> Layout;

// app.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint { pub key: &'static str, pub word: &'static str }
impl App {
    /// Footer hints for the current state, most important first (spec §6 table).
    pub fn hints(&self) -> Vec<Hint>;
    /// The number the next user message will get, if the session reports turns.
    pub fn next_turn(&self) -> Option<u64>;
    /// Whether the footer's ctrl+c hint is armed (first Ctrl+C within DOUBLE_CTRL_C).
    pub fn quit_armed(&self) -> bool;
}
pub fn transcript_height(rows: u16, bottom: Bottom) -> u16; // replaces (rows, input_lines, approval_bar)

// bottom.rs
/// What the rule says on its left, in priority order (Task 10 adds the working phase).
pub enum RuleLabel { None, Scrolled { below: usize }, Command, Literal, Queues { behind: u64 } }
pub fn draw_rule(buf: &mut Buffer, area: Rect, label: &RuleLabel, right: Option<&str>, theme: &Theme, g: &Glyphs);
pub fn draw_band(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) -> Option<Position>;
pub fn draw_footer(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs);
pub const PLACEHOLDER: &str = "ask, or / for commands";
pub const PLACEHOLDER_NO_SESSION: &str = "type a message to start a session here";
```

- [ ] **Step 1: Write the failing tests**

```rust
// layout.rs
#[test]
fn the_bottom_stack_is_rule_input_footer() {
    let l = compute(Rect::new(0, 0, 100, 30), Bottom { input_rows: 1, ..Bottom::default() }, &Demand::default());
    assert_eq!(l.transcript, Rect::new(0, 0, 100, 27));
    assert_eq!(l.rule, Rect::new(0, 27, 100, 1));
    assert_eq!(l.input, Rect::new(0, 28, 100, 1));
    assert_eq!(l.footer, Rect::new(0, 29, 100, 1));
    assert_eq!(l.card, None);
}

#[test]
fn card_and_queued_rows_sit_above_the_rule() {
    let b = Bottom { input_rows: 2, card_rows: 6, queued_rows: 1 };
    let l = compute(Rect::new(0, 0, 100, 30), b, &Demand::default());
    assert_eq!(l.footer.y, 29);
    assert_eq!(l.input, Rect::new(0, 27, 100, 2));
    assert_eq!(l.rule.y, 26);
    assert_eq!(l.queued, Some(Rect::new(0, 25, 100, 1)));
    assert_eq!(l.card, Some(Rect::new(0, 19, 100, 6)));
    assert_eq!(l.transcript.height, 19);
}

#[test]
fn the_card_never_takes_more_than_a_third() {
    let b = Bottom { input_rows: 1, card_rows: 20, queued_rows: 0 };
    let l = compute(Rect::new(0, 0, 80, 24), b, &Demand::default());
    assert_eq!(l.card.unwrap().height, 8);
}
```

```rust
// view.rs tests
#[test]
fn idle_screen_has_rule_band_and_footer_hints() {
    let mut app = attached();
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[27].starts_with("────"), "rule: {:?}", s.rows[27]);
    assert!(s.rows[28].contains("› ask, or / for commands"));
    assert!(s.last().contains("● s1"));
    assert!(s.last().ends_with("/ commands · ctrl+s 2/3 · f1 keys"));
}

#[test]
fn hints_follow_the_state() {
    let mut app = attached();
    type_text(&mut app, "hi");
    assert_eq!(app.hints()[0], Hint { key: "enter", word: "send" });
    app.update(Action::Event { session_id: "s1".into(), seq: 1, event: AgentEvent::UserMessage { text: "hi".into(), turn: Some(1) } });
    app.update(Action::State("s1".into(), SessionState::Running));
    assert_eq!(app.hints()[0], Hint { key: "esc", word: "interrupt" });
    app.key(ctrl('c')); // interrupts, arms quit
    app.update(Action::State("s1".into(), SessionState::Idle));
    app.key(ctrl('c'));
    assert!(app.quit_armed());
    assert_eq!(app.hints()[0], Hint { key: "ctrl+c", word: "again to quit" });
}

#[test]
fn a_command_prefix_labels_the_rule() {
    let mut app = attached();
    type_text(&mut app, "/he");
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[27].starts_with("─ command ─"));
}

#[test]
fn the_footer_drops_cost_then_segments_when_narrow() {
    let mut app = attached();
    app.update(Action::Event { session_id: "s1".into(), seq: 1,
        event: AgentEvent::Usage { input_tokens: 12_000, output_tokens: 3_400, cost_usd: Some(0.04) } });
    assert!(resized(&mut app, 100, 30).last().contains("$0.04"));
    assert!(!resized(&mut app, 80, 24).last().contains("$0.04"));
}
```

`type_text(app, s)` and `ctrl(c)` are small helpers added to the view tests. `type_text` sends `Action::Key` for each char, and `ctrl` builds a `KeyEvent` with `KeyModifiers::CONTROL`. Adjust `Action` names to the merged ones (`Action::Event`, `Action::State` or their M8 equivalents).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::layout tui::view`
Expected: compile errors (`Bottom`, `rule`, `hints`).

- [ ] **Step 3: Implement**
  - `layout::compute`: take the rows from the bottom: footer (1), input (`input_rows`), rule (1), queued (`queued_rows`, at most 3), card (`card_rows` clamped to `upper / 3` where `upper = area.height - footer - input - rule`, and to at least 4 when present). The *upper* area left above is handed to M8's sidebar and bottom-panel rules unchanged. Update M8's own layout tests: `status` becomes `footer`, and the transcript has one row less because of the rule.
  - `app.rs`: replace `transcript_height(rows, input_lines, approval_bar)` with `transcript_height(rows, Bottom)`. Every caller (`App::transcript_height`, `max_scroll`, `clamp_scroll`) builds a `Bottom` from `input_layout`, `card_rows()` (0 until Task 11, which returns the card's height) and `queued_rows()` (0 until Task 12). `hints()` is a `match` over (mode, pending approval, popup open, browse, scrolled, running, input empty, quit_armed) that returns the rows of spec §6.
  - `bottom.rs`: `draw_rule` fills `g.h` in `theme.rule()`, then writes `─ <label> ` from column 1 and an optional right label ending 2 columns from the edge. `draw_band` fills `Surface::User`, writes `N ` (Dim) and `›` (Accent, bold), then the input rows from `INPUT_PROMPT_WIDTH` (now `cells("N › ")`, computed per frame), or the placeholder in dim italic. It returns the cursor position. `draw_footer` writes the left facts (dot, id, `backend · model[ · mode]`, tokens, cost, segments) and right-aligns the hints with `key` in `Muted` bold, `word` in `Dim` and `g.sep` between them. When the two halves would overlap, it drops cost, then segments, then tokens, then hints from the end. A `StatusFacts::message` replaces the left half (`Err` for failures, `Accent` for questions).
  - `view::draw`: `layout::compute(area, bottom, &demand)`, then transcript, panels (M8), card placeholder (still the old one-line bar drawn into `card` until Task 11), rule, band, footer.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass. Where old view tests found the status line on the last row and the input on the row above, update them to the new rows (input at `rows - 2`, rule at `rows - 3`).

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: status rule, tinted input band and a footer with contextual hints"
```

---

### Task 5: Transcript grammar, session card, empty state

**Files:**
- Modify: `crates/h7/src/tui/transcript.rs` (`Item::User` gains `turn: Option<u64>`; new `Item::TurnEnd`; grammar in `wrap_item`; blank-row rules), `crates/h7/src/tui/view.rs` (session card, empty state), `crates/h7/src/tui/theme.rs` (remove the old named fields and `line(LineKind)`)
- Test: transcript unit tests; view screen tests

**Interfaces:**
- Consumes: `Row`, `Seg`, `wrapped`, `content_width` (Task 3); `Glyphs` (Task 1).
- Produces:

```rust
pub enum Item {
    User { text: String, turn: Option<u64> },
    // ... Assistant, Tool, Approval, Error, Exited, Notice(level, text), Context, Relay, Custom (as merged)
    /// After TurnCompleted: what the client knows of the turn.
    TurnEnd { took: Option<Duration>, tools: usize, tokens: Option<(u64, u64)>, cost: Option<f64>, failed: bool },
}
/// The session card's rows (spec §4.12), as rows of item index usize::MAX.
pub fn session_card(version: &str, facts: &StatusFacts, cwd: &str, width: usize, g: &Glyphs) -> Vec<Row>;
```

`Transcript::apply` records `TurnEnd` on `TurnCompleted`. It counts the tools since the last `UserMessage`, sums the `Usage` events since then, and takes `took` from a `started: Option<Instant>` set when this client applied the `UserMessage` live (not during replay; `Transcript::apply_live(event, now)` vs `apply(event)`). `Notice` keeps its `NoticeLevel`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn user_turns_are_numbered_bands() {
    let t = applied(&[AgentEvent::UserMessage { text: "fix the test".into(), turn: Some(3) }]);
    let rows = wrap_tail(t.items(), 60, 10);
    assert_eq!(rows[0].text(), "3 › fix the test");
    assert_eq!(rows[0].fill, Some(Surface::User));
}

#[test]
fn assistant_blocks_get_a_diamond_and_hang() {
    let t = applied(&[AgentEvent::AssistantText { text: "one two three four five".into(), partial: false }]);
    let rows = wrap_tail(t.items(), 12, 10);
    assert_eq!(texts(&rows), ["◆ one two", "  three four", "  five"]);
}

#[test]
fn blank_rows_separate_blocks_not_tool_rows() {
    let t = applied(&[
        AgentEvent::UserMessage { text: "go".into(), turn: Some(1) },
        AgentEvent::AssistantText { text: "ok".into(), partial: false },
        tool_call("t1", "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
        tool_call("t2", "Read", ToolKind::Read, json!({"file_path": "b.rs"})),
        AgentEvent::AssistantText { text: "done".into(), partial: false },
    ]);
    let rows = wrap_tail(t.items(), 60, 50);
    let shape: Vec<bool> = rows.iter().map(|r| r.text().is_empty()).collect();
    // band, blank, prose, blank, tool, tool, blank, prose
    assert_eq!(shape, [false, true, false, true, false, false, true, false]);
}

#[test]
fn notices_errors_and_exits_have_their_glyphs() {
    let t = applied(&[
        AgentEvent::Notice { level: NoticeLevel::Info, text: "loaded".into() },
        AgentEvent::Notice { level: NoticeLevel::Warn, text: "slow".into() },
        AgentEvent::BackendError { message: "boom".into() },
        AgentEvent::SessionExited { code: Some(1) },
    ]);
    let texts = texts(&wrap_tail(t.items(), 40, 20));
    assert!(texts.contains(&"· loaded".to_owned()));
    assert!(texts.contains(&"! slow".to_owned()));
    assert!(texts.contains(&"✗ boom".to_owned()));
    assert!(texts.iter().any(|t| t.contains("── session exited (code 1) ──")));
}

#[test]
fn a_turn_end_row_shows_tools_tokens_and_cost() {
    let t = applied(&[
        AgentEvent::UserMessage { text: "go".into(), turn: Some(1) },
        tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "ls"})),
        AgentEvent::ToolResult { id: "t1".into(), output: json!("a"), is_error: false },
        AgentEvent::Usage { input_tokens: 3100, output_tokens: 412, cost_usd: Some(0.01) },
        AgentEvent::TurnCompleted { is_error: false, result: None, turn: Some(1) },
    ]);
    let last = wrap_tail(t.items(), 60, 1).pop().unwrap();
    assert_eq!(last.text(), "  1 tool · ↑3.1k ↓412 · $0.01"); // replayed: no duration
}
```

```rust
// view.rs
#[test]
fn a_transcript_starts_with_the_session_card() {
    let mut app = attached();
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[0].starts_with(" ╭"));
    assert!(s.rows[1].contains("H7"));
    assert!(s.rows[2].contains("claude · opus"));
    assert!(s.rows[3].contains("/ commands · ctrl+s sessions · f1 keys"));
}

#[test]
fn with_no_session_the_card_is_centred_with_the_hint() {
    let mut a = app();
    let s = resized(&mut a, 80, 24);
    assert!(s.has("type a message to start a session here"));
}
```

`tool_call(id, name, kind, input)` is a helper that builds `AgentEvent::ToolCall`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::transcript tui::view`
Expected: FAIL. The text still has the old prefixes, and there is no card.

- [ ] **Step 3: Implement**
  - `wrap_item(prev: Option<&Item>, item, width, rows, g)`: `prev` decides the blank row. Insert one before `User`; before `Assistant` when `prev` is not `User`/`Assistant`; and before a `Tool`, `Approval` or `Error` whose `prev` is `User` or `Assistant`. Then:
    - User: rows with `fill: Some(Surface::User)`. The first row's segs are `[Seg(turn, Dim), " ", Seg("›", Accent).bold(), " ", text…]`. Continuation rows are indented to the text column. With no turn there is no number.
    - Assistant: the gutter `◆` (Accent) on the first row only, with plain `wrapped` text for now (Task 7 swaps in markdown).
    - Notice: `·` (Dim, text Dim) / `!` (Warn) / `✗` (Err).
    - Error: `✗` gutter, text in `Err`, first row bold.
    - Exited: one row of `Dim` `── session exited (code N) ──`, filling the width with `g.h`.
    - TurnEnd: an indent of 2, then `took · N tools · ↑in ↓out · $cost`, each part present only when known, joined by ` · `, all `Dim` (`Err` when `failed`).
    - Tool and Approval: keep today's text for now (Task 6 and Task 11 replace it), with `⏵` as the gutter.
  - `view.rs`: when the transcript's first row is on screen (scroll at the top), draw `session_card` above it. The card's rows are part of `wrap_tail`'s output at index 0 so that scrolling counts them. Implement this as a synthetic first block that `Transcript` reports through `card_rows(width)`. With no session, draw the card centred in the transcript area with the empty hint below it.
  - `theme.rs`: delete the old named fields, `line(LineKind)` and the wrappers from Task 2. Callers now use `fg`/`on`/`fill`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI transcript: gutter grammar, numbered user bands, turn ends and the session card"
```

---

### Task 6: Tool rows: verbs, subjects, previews, failure reasons, exploring

**Files:**
- Create: `crates/h7/src/tui/tools.rs`
- Modify: `crates/h7/src/tui/transcript.rs` (`Item::Tool` keeps `input: Value`, `output: Option<Output>`, `started: Option<Instant>`, `took: Option<Duration>`; `Item::Explored` folding), `crates/h7/src/tui/mod.rs` (`pub mod tools;`)
- Test: unit tests in `tools.rs` and `transcript.rs`

**Interfaces:**
- Consumes: `ToolKind`, `Row`, `Seg`, `Tone`, `Glyphs`.
- Produces:

```rust
pub fn verb(kind: ToolKind, name: &str, running: bool) -> String;   // "Running"/"Ran", "Read"/"Reading", … ; other: name
pub fn subject(kind: ToolKind, input: &Value, cwd: &Path) -> Vec<Seg>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output { pub lines: Vec<String>, pub cut: bool }       // capped at MAX_OUTPUT_LINES / MAX_OUTPUT_BYTES
pub const MAX_OUTPUT_LINES: usize = 400;
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024;
pub fn output_of(value: &Value) -> Output;                           // strings, {content|stdout|stderr|output}, arrays of text blocks
pub fn failure_reason(output: &Output) -> String;
pub fn preview(kind: ToolKind, output: &Output) -> (Vec<String>, usize); // (shown, hidden): shell tail 3, others head 1 (+ count)
pub fn duration_tone(took: Duration) -> Tone;                        // Dim < 10 s, Warn < 60 s, Err
pub fn compact_duration(took: Duration) -> String;                   // "0.4s", "12s", "1m 05s", "1h 02m"
pub fn shorten_middle(text: &str, width: usize, ellipsis: &str) -> String;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn verbs_change_tense_with_state() {
    assert_eq!(verb(ToolKind::Shell, "Bash", true), "Running");
    assert_eq!(verb(ToolKind::Shell, "Bash", false), "Ran");
    assert_eq!(verb(ToolKind::Read, "Read", true), "Reading");
    assert_eq!(verb(ToolKind::Edit, "Edit", false), "Edited");
    assert_eq!(verb(ToolKind::Search, "Grep", false), "Searched");
    assert_eq!(verb(ToolKind::Web, "WebFetch", false), "Fetched");
    assert_eq!(verb(ToolKind::Plugin, "mcp__h7__note_add", false), "Called");
    assert_eq!(verb(ToolKind::Other, "TodoWrite", true), "TodoWrite");
}

#[test]
fn subjects_are_short_and_relative() {
    let cwd = Path::new("/work/h7");
    let text = |segs: Vec<Seg>| segs.into_iter().map(|s| s.text).collect::<String>();
    assert_eq!(text(subject(ToolKind::Read, &json!({"file_path": "/work/h7/src/a.rs"}), cwd)), "src/a.rs");
    assert_eq!(text(subject(ToolKind::Shell, &json!({"command": "cargo test -q"}), cwd)), "cargo test -q");
    assert_eq!(text(subject(ToolKind::Search, &json!({"pattern": "fn check", "path": "src"}), cwd)), "\"fn check\" in src");
    assert_eq!(text(subject(ToolKind::Web, &json!({"url": "https://example.com/a/b/c/page"}), cwd)), "example.com/…/page");
}

#[test]
fn the_failure_reason_is_the_line_that_explains() {
    let out = |s: &str| Output { lines: s.lines().map(str::to_owned).collect(), cut: false };
    assert_eq!(failure_reason(&out("   Compiling h7\nwarning: unused\nerror[E0308]: mismatched types\n --> a.rs:1")), "error[E0308]: mismatched types");
    assert_eq!(failure_reason(&out("error: x\nfatal: not a git repository")), "fatal: not a git repository");
    assert_eq!(failure_reason(&out("thread 'main' panicked at src/a.rs:3:5:\nboom")), "panicked at src/a.rs:3:5: boom");
    assert_eq!(failure_reason(&out("Traceback\n  File x\nValueError: bad")), "ValueError: bad");
    assert_eq!(failure_reason(&out("open: [ENOENT] no such file")), "[ENOENT] no such file");
    assert_eq!(failure_reason(&out("\u{1b}[31msomething\u{1b}[0m\nexit status: 101")), "exit 101");
    assert_eq!(failure_reason(&out("")), "failed");
}

#[test]
fn shell_previews_the_tail_and_files_the_head() {
    let out = Output { lines: (1..=10).map(|i| format!("l{i}")).collect(), cut: false };
    assert_eq!(preview(ToolKind::Shell, &out), (vec!["l8".into(), "l9".into(), "l10".into()], 7));
    assert_eq!(preview(ToolKind::Read, &out), (vec!["10 lines".into()], 0));
}

#[test]
fn durations_are_compact_and_coloured_by_length() {
    assert_eq!(compact_duration(Duration::from_millis(420)), "0.4s");
    assert_eq!(compact_duration(Duration::from_secs(65)), "1m 05s");
    assert_eq!(duration_tone(Duration::from_secs(9)), Tone::Dim);
    assert_eq!(duration_tone(Duration::from_secs(12)), Tone::Warn);
    assert_eq!(duration_tone(Duration::from_secs(61)), Tone::Err);
}
```

```rust
// transcript.rs
#[test]
fn a_tool_row_has_state_glyph_verb_subject_and_child() {
    let mut t = applied(&[tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo test"}))]);
    assert_eq!(texts(&wrap_tail(t.items(), 60, 5)), ["⠋ Running cargo test"]);
    t.apply(1, AgentEvent::ToolResult { id: "t1".into(), output: json!("a\nb\ntest result: ok"), is_error: false });
    assert_eq!(texts(&wrap_tail(t.items(), 60, 5)), ["✓ Ran cargo test", "  ╰ a", "    b", "    test result: ok"]);
}

#[test]
fn a_failed_tool_always_shows_its_reason() {
    let mut t = applied(&[tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo build"}))]);
    t.apply(1, AgentEvent::ToolResult { id: "t1".into(), output: json!("error[E0425]: cannot find value\nmore\nmore"), is_error: true });
    let rows = texts(&wrap_tail(t.items(), 60, 5));
    assert_eq!(rows[0], "✗ Ran cargo build");
    assert_eq!(rows[1], "  ╰ error[E0425]: cannot find value");
}

#[test]
fn consecutive_reads_and_searches_fold_into_explored() {
    let mut events = vec![AgentEvent::UserMessage { text: "go".into(), turn: Some(1) }];
    for (id, path) in [("t1", "a.rs"), ("t2", "b.rs")] {
        events.push(tool_call(id, "Read", ToolKind::Read, json!({"file_path": path})));
        events.push(AgentEvent::ToolResult { id: id.into(), output: json!("x"), is_error: false });
    }
    events.push(tool_call("t3", "Grep", ToolKind::Search, json!({"pattern": "Theme", "path": "src"})));
    events.push(AgentEvent::ToolResult { id: "t3".into(), output: json!("hit"), is_error: false });
    let rows = texts(&wrap_tail(applied(&events).items(), 60, 10));
    assert_eq!(&rows[2..], ["✓ Explored 2 files, 1 search", "  ╰ Read a.rs, b.rs", "    Searched \"Theme\" in src"]);
}
```

The spinner's frame in a still row is frame 0 (`⠋`). Task 10 makes it move.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::tools tui::transcript`
Expected: compile errors (module missing), then failures on the old `⏵` text.

- [ ] **Step 3: Implement**
  - `failure_reason`: strip ANSI escapes (`\x1b[` … final byte in `@`..`~`). Drop lines starting `[tool timing]` and lines that start with `warning`. Then scan in rank order: `fatal:` > `error[E` > `error:` > a line containing `panicked at` (joined with the next line as `panicked at <loc> <msg>`, without `thread '…' ` and trailing `:`) > a regex-free match of `^[A-Za-z]+Error:` > an `[E` + uppercase + `]` errno token (from that token to the end) > `exit status: N` / `exit code N` → `exit N`. If none match, take the last non-empty line, or `failed` when empty. Write each matcher as a small `fn` with its own test row.
  - `subject`: read paths from `file_path | path | notebook_path`, made relative to `cwd` when below it. Commands come from `command` (string, or array joined by spaces, with a leading `bash -lc` dropped). The command's first word is bold `Code`, the rest `Code`, and words starting `-` are `Muted`. A search reads `pattern | query` plus `path | glob`. A URL becomes `host/…/last` with `shorten_middle`. For plugin and other kinds, use `transcript::summarize(input)` (existing).
  - `Transcript`: on `ToolCall`, set `started = Some(now)` when applied live. On `ToolResult`, set `output = Some(output_of(&output))` and `took`. The row is the gutter (spinner frame 0 / `✓` Ok / `✗` Err / `■` Dim when the turn ended without a result), then `verb` bold and `subject`, with meta `compact_duration(took)` in `duration_tone`. Children come from `preview` (`Muted`): `╰` before the first, an indent of 4 for the rest. When `hidden > 0`, add `… +N lines  ctrl+o` (`Dim`, `ctrl+o` in `Muted` bold). A failure shows `failure_reason` (`Err`) as the first child, never hidden.
  - **Explored**: in `wrap_tail`, never in stored items. A run of finished `Read`/`Search` tools with no other item between them, in the same turn, is drawn as one block. Counting stays per item; a folded block reports its row count on the first item and 0 on the rest.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: tool rows with tense, subjects, previews, failure reasons, durations and exploring groups"
```

---

### Task 7: Markdown

**Files:**
- Create: `crates/h7/src/tui/markdown.rs`
- Modify: `crates/h7/src/tui/transcript.rs` (assistant text through `markdown::render`; remove `wrap_marked`), `crates/h7/src/tui/mod.rs` (`pub mod markdown;`)
- Test: unit tests in `markdown.rs`

**Interfaces:**
- Consumes: `Seg`, `Tone`, `wrapped`, `display_width`, `Glyphs`.
- Produces:

```rust
/// Rows of segs for `text` at `width` cells. With `streaming`, the last line (after the
/// last '\n') is plain text with `g.cursor` after it, and an unclosed fence is labelled
/// "streaming".
pub fn render(text: &str, width: usize, streaming: bool, g: &Glyphs) -> Vec<Vec<Seg>>;
/// Inline spans of one line: **bold**, *italic*/_italic_, ~~strike~~, `code`, [text](url).
pub fn inline(line: &str) -> Vec<Seg>;
/// Lexical tint for a code line: strings Ok, comments Dim italic, numbers Warn.
pub fn tint(line: &str) -> Vec<Seg>;
```

- [ ] **Step 1: Write the failing tests**

```rust
fn plain(rows: &[Vec<Seg>]) -> Vec<String> {
    rows.iter().map(|r| r.iter().map(|s| s.text.as_str()).collect()).collect()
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
    assert!(segs.iter().any(|s| s.text == "f" && s.underline && s.tone == Tone::Accent));
}

#[test]
fn headings_lists_quotes_and_rules() {
    let rows = render("# Title\n### Deep\n- one\n  - two\n1. first\n> quoted\n---", 40, false, &UNICODE);
    assert_eq!(plain(&rows), ["Title", "### Deep", "• one", "  • two", "1. first", "│ quoted", "─".repeat(40)]);
    assert!(rows[0][0].bold && rows[0][0].tone == Tone::Accent);
}

#[test]
fn code_fences_are_open_frames_with_a_tint() {
    let rows = render("```rust\nlet s = \"x\"; // hi\n```", 40, false, &UNICODE);
    assert_eq!(plain(&rows), ["╭─ rust", "│ let s = \"x\"; // hi", "╰─"]);
    assert!(rows[1].iter().any(|s| s.text == "\"x\"" && s.tone == Tone::Ok));
    assert!(rows[1].iter().any(|s| s.text == "// hi" && s.tone == Tone::Dim && s.italic));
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
    assert_eq!(plain(&render(md, 40, false, &UNICODE)), ["a │ b", "──┼──", "1 │ 2"]);
    assert_eq!(plain(&render(md, 3, false, &UNICODE)), ["a: 1", "b: 2"]);
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::markdown`
Expected: compile error.

- [ ] **Step 3: Implement** a line-oriented renderer. No CommonMark completeness is needed. Block state is `Normal | Fence { lang }`, and the blocks are:
  - Heading: `#{1,6} `. Levels 1-2 drop the hashes and are bold Accent. Level 3 and deeper are bold Text with the hashes Dim.
  - List: `[-*+] ` becomes `•` (Dim). An ordered item keeps its marker (Dim). Indentation is kept in steps of 2. Wrapped rows hang under the item text.
  - Quote: `> ` becomes `│ ` (Dim) with Muted inline text.
  - Rule: `---`, `***` or `___` becomes `g.h` repeated `min(width, 80)` times (Dim).
  - Table: a header row, then a `|---|` row, then body rows. If the sum of column widths plus separators fits `width`, the rows are joined by ` │ ` and the separator row by `─┼─` (in `line`, drawn as Dim). Otherwise each body row becomes `header: cell` rows.
  - Fence: ` ``` ` plus a language opens `╭─ lang` (frame Dim, lang Dim). Each row inside gets `│ ` and `tint(line)`. The closing fence becomes `╰─`.
  - Paragraph text goes through `inline`, then a wrap that keeps seg styles (wrap on the concatenated text and slice the segs at the cut points).
  - `tint`: scan characters. `"…"` and `'…'` are strings (Ok, quotes included). `//`, `#` (at line start or after whitespace) and `--` start a comment to the end of the line (Dim italic). `[0-9][0-9_.xa-fA-F]*` at a word start is a number (Warn). Everything else is Text.
  - Assistant rows in `transcript.rs`: the `◆` gutter on the first row only; content is `render(text, width, partial, g)`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass. The old code-block tests in `transcript.rs` move to the frame text.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: markdown for assistant text with code frames, tables and streaming-safe rendering"
```

---

### Task 8: Diffs

**Files:**
- Create: `crates/h7/src/tui/diff.rs`
- Modify: `crates/h7/src/tui/transcript.rs` (edit tools render a diff), `crates/h7/src/tui/mod.rs` (`pub mod diff;`)
- Test: unit tests in `diff.rs`; transcript tests

**Interfaces:**
- Consumes: `Seg`, `Tone`, `Surface`, `Row`, `Glyphs`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine { Same(String), Del(String), Add(String) }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk { pub old_start: Option<usize>, pub new_start: Option<usize>, pub lines: Vec<DiffLine> }
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff { pub path: String, pub hunks: Vec<Hunk>, pub added: usize, pub removed: usize }
/// LCS line diff with `context` rows around each change.
pub fn diff_lines(old: &str, new: &str, context: usize) -> Vec<Hunk>;
/// Diffs an edit tool's input can describe: Claude Edit/MultiEdit/Write, a unified patch (Codex apply_patch).
pub fn from_input(name: &str, input: &Value) -> Vec<FileDiff>;
/// Changed byte ranges of a one-for-one replaced line pair, word-wise, ignoring the shared indent.
pub fn word_changes(old: &str, new: &str) -> (Vec<(usize, usize)>, Vec<(usize, usize)>);
/// Rows for one file's hunks, at most `limit` diff rows (None = all; first and last halves around ⋮ N more).
pub fn rows(file: &FileDiff, width: usize, limit: Option<usize>, item: usize, g: &Glyphs) -> Vec<Row>;
pub const PREVIEW_ROWS: usize = 8;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_one_line_change_is_one_hunk_with_context() {
    let h = diff_lines("a\nb\nc\nd\ne\n", "a\nb\nC\nd\ne\n", 1);
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].lines, vec![
        DiffLine::Same("b".into()), DiffLine::Del("c".into()), DiffLine::Add("C".into()), DiffLine::Same("d".into()),
    ]);
}

#[test]
fn distant_changes_make_separate_hunks() {
    let old: String = (0..20).map(|i| format!("{i}\n")).collect();
    let new = old.replace("2\n", "two\n").replace("17\n", "seventeen\n");
    assert_eq!(diff_lines(&old, &new, 2).len(), 2);
}

#[test]
fn claude_edit_write_and_unified_patches_become_file_diffs() {
    let e = from_input("Edit", &json!({"file_path": "a.rs", "old_string": "x = 1", "new_string": "x = 2"}));
    assert_eq!((e[0].path.as_str(), e[0].added, e[0].removed), ("a.rs", 1, 1));
    let w = from_input("Write", &json!({"file_path": "n.rs", "content": "a\nb\n"}));
    assert_eq!((w[0].added, w[0].removed), (2, 0));
    let patch = "*** Begin Patch\n*** Update File: s.rs\n@@\n-old\n+new\n*** End Patch\n";
    let p = from_input("apply_patch", &json!({"input": patch}));
    assert_eq!((p[0].path.as_str(), p[0].added, p[0].removed), ("s.rs", 1, 1));
    let u = "--- a/t.rs\n+++ b/t.rs\n@@ -41,2 +41,2 @@\n ctx\n-a\n+b\n";
    let p = from_input("apply_patch", &json!({"patch": u}));
    assert_eq!(p[0].hunks[0].old_start, Some(41));
}

#[test]
fn word_changes_mark_only_what_differs() {
    let (del, add) = word_changes("    const X: f64 = 4.5;", "    const X: f64 = 4.6;");
    assert_eq!(del, vec![(19, 22)]);
    assert_eq!(add, vec![(19, 22)]);
}

#[test]
fn rows_show_signs_tints_numbers_and_a_preview_limit() {
    let file = FileDiff { path: "a.rs".into(), added: 12, removed: 0,
        hunks: vec![Hunk { old_start: Some(1), new_start: Some(1), lines: (0..12).map(|i| DiffLine::Add(format!("l{i}"))).collect() }] };
    let r = rows(&file, 60, Some(PREVIEW_ROWS), 0, &UNICODE);
    assert_eq!(r.len(), PREVIEW_ROWS + 1);
    assert_eq!(r[0].text().trim_start(), "1 + l0");
    assert_eq!(r[0].fill, Some(Surface::Add));
    assert!(r.last().unwrap().text().contains("… +4 changed lines"));
}
```

```rust
// transcript.rs
#[test]
fn an_edit_shows_counts_and_its_diff_before_the_result() {
    let t = applied(&[tool_call("t1", "Edit", ToolKind::Edit,
        json!({"file_path": "/work/project/a.rs", "old_string": "x = 1", "new_string": "x = 2"}))]);
    let rows = texts(&wrap_tail(t.items(), 60, 10));
    assert_eq!(rows[0], "⠋ Editing a.rs  +1 −1");
    assert!(rows[1].ends_with("− x = 1"));
    assert!(rows[2].ends_with("+ x = 2"));
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::diff`
Expected: compile error.

- [ ] **Step 3: Implement**
  - `diff_lines`: build the classic O(n·m) LCS table. Inputs over 2 000 lines on either side fall back to "all removed, all added" so a frame is never slow. Walk back to produce `DiffLine`s, then cut into hunks, merging changes closer than `2*context`.
  - `from_input`:
    - `Edit`/`MultiEdit` diff `old_string` → `new_string` (each edit of `edits[]` in turn), with no line numbers.
    - `Write`/`create` produce all `Add`.
    - A string containing `*** Begin Patch` is parsed as Codex patch sections: `*** Add File:`, `*** Update File:` (+ `*** Move to:`, shown as `old → new`), `*** Delete File:`, and `@@` hunks of ` `/`-`/`+` lines.
    - A string starting `--- ` or `diff --git` is a unified diff, and `@@ -a,b +c,d @@` sets the starts.
    - Unknown inputs give an empty vec, and the tool row then shows no diff.
  - `rows`: the gutter is a right-aligned number column of width `max(digits)` (blank when starts are unknown), then the sign (`−` Del, `+` Add, space Same), then content. Add and Del rows get `fill` Add/Del. Same rows are Muted. For a single Del followed by a single Add, apply `word_changes` as `on(AddEmph/DelEmph)` segs. Insert `⋮` (Dim) between hunks. With a limit: when total ≤ limit show all, otherwise the first `limit` rows and `… +N changed lines  ctrl+o`. Expanded (limit None) with more than 200 rows, show the first 100 and last 100 around `⋮ N more`.
  - `Transcript`: an `Edit` kind tool computes `from_input` once, on `ToolCall`, and stores it in the item. Its subject is `path  +A −R` (single file) or `N files  +A −R`; under it go `rows(…, Some(PREVIEW_ROWS))` for one file, or per file a `╰ path  +a −r` child followed by its rows.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: inline diffs for edits with tinted rows, word emphasis and hunk previews"
```

---

### Task 9: Expand, browse, sticky prompt, prompt jumps

**Files:**
- Modify: `crates/h7/src/tui/keys.rs` (commands `ExpandAll` Ctrl+O, `Browse` Ctrl+Up, `PrevPrompt` Alt+Up, `NextPrompt` Alt+Down; a `Mode::Browse { item }` map: Up/Down/Enter/Space/Esc), `crates/h7/src/tui/app.rs` (`expanded: HashSet<usize>`, `all_expanded: bool`, `Mode::Browse`), `crates/h7/src/tui/transcript.rs` (`wrap_tail` takes `&Expansion`), `crates/h7/src/tui/view.rs` (sticky prompt, browse highlight, scroll label in the rule), `crates/h7/src/tui/keys.rs` `HELP`
- Test: `keys.rs`, `app.rs`, `view.rs` tests

**Interfaces:**
- Consumes: `Row::item`, `bottom::RuleLabel::Scrolled` (Task 4).
- Produces:

```rust
pub struct Expansion<'a> { pub all: bool, pub items: &'a HashSet<usize>, pub selected: Option<usize> }
impl Expansion<'_> { pub fn is_open(&self, item: usize) -> bool; }
pub fn wrap_tail(items: &[Item], width: u16, at_least: usize, open: &Expansion) -> Vec<Row>;
impl Item { pub fn collapsible(&self) -> bool; } // tools with hidden rows, diffs over PREVIEW_ROWS, context, relay, custom, reasoning
impl App { pub fn sticky_prompt(&self) -> Option<(Option<u64>, &str)>; }
```

- [ ] **Step 1: Write the failing tests**

```rust
// keys.rs
#[test]
fn transcript_keys_map_in_normal_mode() {
    let normal = Mode::Normal;
    assert_eq!(map(&ctrl('o'), &normal), Some(Command::ExpandAll));
    assert_eq!(map(&press(KeyCode::Up, KeyModifiers::CONTROL), &normal), Some(Command::Browse));
    assert_eq!(map(&press(KeyCode::Up, KeyModifiers::ALT), &normal), Some(Command::PrevPrompt));
    assert_eq!(map(&press(KeyCode::Down, KeyModifiers::ALT), &normal), Some(Command::NextPrompt));
}

#[test]
fn browse_mode_moves_toggles_and_leaves() {
    let m = Mode::Browse { item: 3 };
    assert_eq!(map(&plain(KeyCode::Up), &m), Some(Command::SelectPrev));
    assert_eq!(map(&plain(KeyCode::Enter), &m), Some(Command::Toggle));
    assert_eq!(map(&plain(KeyCode::Char(' ')), &m), Some(Command::Toggle));
    assert_eq!(map(&plain(KeyCode::Esc), &m), Some(Command::Back));
    assert_eq!(map(&plain(KeyCode::Char('a')), &m), Some(Command::Insert('a'))); // typing returns to input
}
```

```rust
// view.rs
#[test]
fn ctrl_o_expands_hidden_output_and_back() {
    let mut app = attached();
    long_shell_output(&mut app, 30); // a finished Bash call with 30 lines of output
    let s = resized(&mut app, 100, 40);
    assert!(s.has("… +27 lines  ctrl+o"));
    app.key(ctrl('o'));
    let s = render(&app, 100, 40);
    assert!(s.has("line 1") && !s.has("+27 lines"));
    app.key(ctrl('o'));
    assert!(render(&app, 100, 40).has("+27 lines"));
}

#[test]
fn browse_mode_toggles_one_item() {
    let mut app = attached();
    long_shell_output(&mut app, 30);
    long_shell_output(&mut app, 30);
    app.key(press(KeyCode::Up, KeyModifiers::CONTROL)); // newest selected
    app.key(plain(KeyCode::Enter));
    let s = resized(&mut app, 100, 60);
    assert_eq!(s.text().matches("+27 lines").count(), 1, "only the newest opened");
    assert!(s.has("›"), "the selected item's gutter");
    app.key(plain(KeyCode::Esc));
    assert_eq!(*app.mode(), Mode::Normal);
}

#[test]
fn the_prompt_of_the_turn_on_screen_sticks_to_the_top() {
    let mut app = attached();
    user_turn_with_long_reply(&mut app, 7, 80); // turn 7, 80 rows of reply
    app.update(Action::Resize(100, 30));
    app.key(plain(KeyCode::PageUp));
    let s = render(&app, 100, 30);
    assert!(s.rows[0].starts_with(" 7 › "));
    assert!(s.rows[27].contains("lines below · end to follow"));
}
```

Add `long_shell_output` and `user_turn_with_long_reply` as helpers in the view tests. They feed `ToolCall`/`ToolResult` and `UserMessage`/`AssistantText` events through `app.update`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::keys tui::view`
Expected: compile errors (`ExpandAll`, `Mode::Browse`).

- [ ] **Step 3: Implement**
  - `keys::normal`: Ctrl+O → `ExpandAll`; Ctrl+Up → `Browse`; Alt+Up/Down → `PrevPrompt`/`NextPrompt`. The new `fn browse(key)`: Up/k → `SelectPrev`, Down/j → `SelectNext`, Enter/Space → `Toggle`, Esc → `Back`, any `typed_char` → `Insert(c)`. Add help rows to `NORMAL_HELP` and a `("Browse", BROWSE_HELP)` section (the help test requires every key).
  - `App`: `ExpandAll` flips `all_expanded` and clears `expanded`. `Browse` enters `Mode::Browse { item }` at the newest collapsible item (nothing happens if there is none). `SelectPrev`/`SelectNext` move to the previous/next collapsible item and scroll it into view. `Toggle` flips membership in `expanded` (`all_expanded` inverts the meaning). `Insert(c)` returns to Normal and inserts `c`. `PrevPrompt`/`NextPrompt` set the scroll so that the previous/next `Item::User` row is the top row.
  - `transcript.rs`: tools, diffs and the other collapsible items use `open.is_open(index)` to choose between the full and the preview rows. The selected item's first row gets the gutter `›` (Accent) on `Surface::Select`.
  - `view.rs`: when scrolled, find the last `Item::User` at or above the top visible row. If its first row is above the view, draw it on row 0 with its band. The rule shows `RuleLabel::Scrolled { below }`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass, including `help_lists_every_normal_mode_key`.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: expand all, per-item browse mode, sticky prompt and prompt jumps"
```

---

### Task 10: Working indicator in the rule

**Files:**
- Modify: `crates/h7/src/tui/app.rs` (`Phase`, `App::phase`, `turn_started`, `App::is_working`), `crates/h7/src/tui/bottom.rs` (`RuleLabel::Working`), `crates/h7/src/tui/mod.rs` (100 ms tick while working; spinner frame counter; bell), `crates/h7/src/tui/transcript.rs` (running tool rows use the frame)
- Test: `app.rs`, `bottom.rs`, `view.rs` and `tests.rs`

**Interfaces:**
- Consumes: `Glyphs::spin`, `Caps` (Task 1); `tools::{verb, subject, compact_duration}` (Task 6).
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase { Idle, Starting, Thinking, Writing, Tool { verb: String, subject: String }, Waiting, Interrupting }
impl App {
    pub fn phase(&self) -> Phase;
    pub fn is_working(&self) -> bool;                  // phase != Idle on the session on screen
    pub fn turn_elapsed(&self) -> Option<Duration>;
    pub fn turn_tokens(&self) -> Option<(u64, u64)>;
}
// bottom.rs
pub enum RuleLabel { /* Task 4's */ Working { phase: Phase, tick: u64, elapsed: Option<Duration>, tokens: Option<(u64, u64)> } }
pub const TICK_FAST: Duration = Duration::from_millis(100); // in mod.rs
```

- [ ] **Step 1: Write the failing tests**

```rust
// app.rs
#[test]
fn the_phase_follows_activity() {
    let mut app = attached();
    send(&mut app, "go");                                   // UserMessage applied, state Running
    assert_eq!(app.phase(), Phase::Thinking);
    event(&mut app, AgentEvent::AssistantText { text: "a".into(), partial: true });
    assert_eq!(app.phase(), Phase::Writing);
    event(&mut app, tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo test"})));
    assert_eq!(app.phase(), Phase::Tool { verb: "Running".into(), subject: "cargo test".into() });
    event(&mut app, AgentEvent::ApprovalRequested { id: "a1".into(), tool: "Bash".into(), kind: ToolKind::Shell, input: json!({}) });
    assert_eq!(app.phase(), Phase::Waiting);
    app.key(plain(KeyCode::Esc));                           // after the guard: deny
    event(&mut app, AgentEvent::TurnCompleted { is_error: false, result: None, turn: Some(1) });
    app.update(Action::State("s1".into(), SessionState::Idle));
    assert_eq!(app.phase(), Phase::Idle);
}
```

```rust
// view.rs
#[test]
fn the_rule_carries_spinner_phase_time_and_interrupt_hint() {
    let mut app = attached();
    send(&mut app, "go");
    event(&mut app, tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo test"})));
    app.update(Action::Tick(app_now(&app) + Duration::from_secs(12)));
    let s = resized(&mut app, 100, 30);
    let rule = &s.rows[27];
    assert!(rule.starts_with("─ ⠋ Running cargo test  12s"), "{rule}");
    assert!(rule.contains("esc to interrupt"));
}

#[test]
fn reduced_motion_shows_a_still_glyph() {
    let mut app = attached_with_caps(Caps { reduced_motion: true, ..Caps::default() });
    send(&mut app, "go");
    assert!(resized(&mut app, 100, 30).rows[27].starts_with("─ ◌ thinking"));
}
```

```rust
// tests.rs (runtime)
#[test]
fn the_ui_ticks_fast_only_while_working() {
    // Drive with a fake clock: idle -> wake interval 250 ms; after send -> 100 ms; after idle -> 250 ms.
    let ticks = drive_and_record_wakes(&["go"], /* fake backend replies after 1 s */);
    assert!(ticks.idle.iter().all(|d| *d >= Duration::from_millis(250)));
    assert!(ticks.working.iter().all(|d| *d <= Duration::from_millis(100)));
}
```

`send`, `event`, `app_now` and `attached_with_caps` are view-test helpers. `drive_and_record_wakes` extends the existing `drive` harness in `tests.rs`, recording each `Wake::Tick` interval.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::`
Expected: compile errors (`Phase`).

- [ ] **Step 3: Implement**
  - `App::phase()` checks, in order: a pending approval on screen → `Waiting`; an interrupt sent and the turn not yet ended → `Interrupting`; state `Starting` → `Starting`; a tool `Running` in the current turn → `Tool` (newest); the last item a partial assistant text → `Writing`; state `Running` → `Thinking`; otherwise `Idle`. `turn_started` is set when this client applies a `UserMessage` live and cleared on `TurnCompleted`.
  - `bottom::draw_rule` for `Working`: `─ <spin> <phase text>  <elapsed> · ↑in ↓out · esc to interrupt ─…`. The phase text is bold Text; `Waiting` uses `g.pending` and Warn. With `caps.truecolor` and not reduced motion, a 4-cell band of the phase text is drawn with `Style::fg(Color::Rgb(255,255,255))` (dark) or `Rgb(0,0,0)` (light), with the band at `((tick * 100 ms) % 2000 ms) / 2000 * (len + 4) - 4`. Without colour there is no shimmer.
  - Running tool rows use `g.spin(tick, caps.reduced_motion)` as their gutter.
  - `mod.rs`: the runtime's timer interval is `TICK_FAST` when `app.is_working()` or the switcher shows a running session, and `TICK` otherwise. `tick` increases by one on each fast tick. Between frames ratatui's diffing already limits output to the changed cells (the rule and the running rows).
  - Bell: when `config.bell` is true (`H7_BELL=1` until M5 settings land; read through M5's `config.toml` if merged) and the terminal is unfocused (`FocusLost` already tracked), write `\x07` when a turn ends or an approval arrives.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: working indicator in the status rule with phases, spinner, shimmer and reduced motion"
```

---

### Task 11: Approval card

**Files:**
- Create: `crates/h7/src/tui/card.rs`
- Modify: `crates/h7/src/tui/app.rs` (`App::card_rows`, `ApprovalPrompt` gains `kind`, `input`, `index`, `count`, `guard_left: Duration`), `crates/h7/src/tui/view.rs` (remove `draw_approval_bar`, keep `draw_approval_details`), `crates/h7/src/tui/transcript.rs` (receipt rows), `crates/h7/src/tui/mod.rs` (`pub mod card;`)
- Test: unit tests in `card.rs`; the existing approval tests in `view.rs`, `app.rs` and `tests.rs` (strings only)

**Interfaces:**
- Consumes: `ApprovalPrompt`, `APPROVAL_GUARD`; `diff::{from_input, rows}`; `tools::subject`; M8's plugin approval prompt (`App::plugin_approval()` or the merged name), with keys `a`/`d`.
- Produces:

```rust
/// Rows the card needs for `prompt` at `width` (border included), before layout clamps it.
pub fn card_height(prompt: &ApprovalPrompt, width: u16) -> u16;
pub fn draw_card(buf: &mut Buffer, area: Rect, prompt: &ApprovalPrompt, theme: &Theme, g: &Glyphs);
pub const GUARD_STEPS: usize = 5;
```

- [ ] **Step 1: Write the failing tests**

```rust
// view.rs
#[test]
fn the_card_shows_title_preview_and_chips() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "cargo test --workspace"}));
    past_guard(&mut app);
    let s = resized(&mut app, 100, 30);
    let top = s.row_with("? Allow shell");
    assert!(s.rows[top].starts_with(" ╭─ ? Allow shell"));
    assert!(s.rows[top + 1].contains("$ cargo test --workspace"));
    let chips = s.row_with(" y  allow");
    assert!(s.rows[chips].contains(" n  deny") && s.rows[chips].contains(" v  details"));
    assert!(s.rows[chips].contains("enter never allows"));
}

#[test]
fn during_the_guard_the_card_says_wait_and_fills_a_bar() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
    app.update(Action::Tick(app_now(&app) + Duration::from_millis(400)));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("wait ▰▰▱▱▱"));
    past_guard(&mut app);
    assert!(!render(&app, 100, 30).has("wait"));
}

#[test]
fn an_edit_approval_previews_its_diff() {
    let mut app = attached();
    approval(&mut app, "a1", "Edit", ToolKind::Edit,
        json!({"file_path": "/work/project/a.rs", "old_string": "x = 1", "new_string": "x = 2"}));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("? Allow edit"));
    assert!(s.has("− x = 1") && s.has("+ x = 2"));
}

#[test]
fn several_pending_say_which_one() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
    approval(&mut app, "a2", "Bash", ToolKind::Shell, json!({"command": "pwd"}));
    assert!(resized(&mut app, 100, 30).has("1 of 2"));
}

#[test]
fn answered_approvals_leave_receipts() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
    past_guard(&mut app);
    app.key(plain(KeyCode::Char('y')));
    event(&mut app, AgentEvent::ApprovalResolved { id: "a1".into(), approved: true });
    assert!(resized(&mut app, 100, 30).has("✓ Allowed shell · ls"));
}

#[test]
fn the_card_fits_80x24_and_the_input_stays_visible() {
    let mut app = attached();
    approval(&mut app, "a1", "Edit", ToolKind::Edit,
        json!({"file_path": "a.rs", "old_string": "a\nb\nc\nd\ne\nf\ng\nh\ni", "new_string": "A\nB\nC\nD\nE\nF\nG\nH\nI"}));
    let s = resized(&mut app, 80, 24);
    let top = s.row_with("? Allow edit");
    assert!(24 - top <= 8 + 3, "card at most a third, then rule, input, footer");
    assert!(s.rows[22].contains("›"));
}
```

All existing safety tests stay: `y` within the guard does nothing, Enter never approves, `n`/Esc deny, `v` toggles details, and letters typed during the guard go into the input. Only the drawn strings they assert change (`[y] allow` becomes ` y  allow`).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::`
Expected: FAIL (the old one-line bar).

- [ ] **Step 3: Implement**
  - `card_height`: border (2) + preview (shell: 1-3 rows of wrapped command; edit: `min(diff rows, 8)`; read: 1; other: up to 3 summary rows) + a blank row (1) + the chip row (1).
  - `draw_card`: `draw_box`-like rounded border in Warn. The title is `─ ? Allow <kind> ` (kind word from `ToolKind::as_str`, or the tool name for `Other`). The right title is `1 of N` (Dim) or, during the guard, `wait ` + `g.guard_on` × filled + `g.guard_off` × rest, where filled = `ceil((1 - guard_left / APPROVAL_GUARD) * GUARD_STEPS)`. The preview comes from `tools::subject` (shell gets a `$ ` prefix), `diff::rows`, or `summarize`. The chips are ` y ` (`on(OnAccent)` + bg `ok`), ` n ` (bg `err`), ` v ` (Text on `Select`), each followed by its word in Muted; during the guard all three use Dim on `Raised` and the words are Dim. `enter never allows` is right-aligned in Dim. With `show_full`, the chip reads ` v  hide` and `draw_approval_details` still covers the transcript area. Plugin approvals: the title is `? Plugin <name> asks for permissions` and the chips are ` a  approve` / ` d  deny`.
  - `App::card_rows()` returns `card_height` for the pending prompt, or 0. The layout clamps it (Task 4).
  - Receipts in `transcript.rs`: `Approval` rows become `? Waiting for you · <kind> · <summary>` (Warn), `✓ Allowed <kind> · <summary>` (Ok, bold verb) or `✗ Denied <kind> · <summary>` (Err).

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass, including every pre-existing approval test.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: approval card with previews, key chips, a visible guard and receipts"
```

---

### Task 12: Input editor: readline keys, history search, paste tokens, queued preview, keyboard protocol

**Files:**
- Modify: `crates/h7/src/tui/keys.rs`, `crates/h7/src/tui/app.rs` (`Input` gains kill/word ops and paste tokens; `HistorySearch`; `queued: Vec<(u64 or local id, String)>`; `App::queued_rows`), `crates/h7/src/tui/bottom.rs` (queued preview; `RuleLabel::Search`), `crates/h7/src/tui/mod.rs` (keyboard enhancement push/pop)
- Test: `keys.rs`, `app.rs` and `view.rs` tests

**Interfaces:**
- Produces:

```rust
// keys.rs, Normal mode
Command::{LineStart /*Ctrl+A*/, LineEnd /*Ctrl+E*/, KillToStart /*Ctrl+U*/, KillToEnd /*Ctrl+K*/,
          KillWordBack /*Alt+Backspace*/, HistorySearch /*Ctrl+R*/, CycleMode /*Shift+Tab*/}
// Alt+B / Alt+F map to the existing WordLeft / WordRight.
// app.rs
pub const PASTE_LINES: usize = 5;
pub const PASTE_CHARS: usize = 1000;
impl App { pub fn queued_rows(&self) -> u16; }  // 0..=3
// bottom.rs
pub fn draw_queued(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs);
```

- [ ] **Step 1: Write the failing tests**

```rust
// keys.rs
#[test]
fn readline_keys_map() {
    let n = Mode::Normal;
    assert_eq!(map(&ctrl('a'), &n), Some(Command::LineStart));
    assert_eq!(map(&ctrl('e'), &n), Some(Command::LineEnd));
    assert_eq!(map(&ctrl('u'), &n), Some(Command::KillToStart));
    assert_eq!(map(&ctrl('k'), &n), Some(Command::KillToEnd));
    assert_eq!(map(&press(KeyCode::Backspace, KeyModifiers::ALT), &n), Some(Command::KillWordBack));
    assert_eq!(map(&press(KeyCode::Char('b'), KeyModifiers::ALT), &n), Some(Command::WordLeft));
    assert_eq!(map(&ctrl('r'), &n), Some(Command::HistorySearch));
    assert_eq!(map(&press(KeyCode::BackTab, KeyModifiers::SHIFT), &n), Some(Command::CycleMode));
    assert_eq!(map(&ctrl('w'), &n), Some(Command::CloseSession), "Ctrl+W keeps its meaning");
}
```

```rust
// app.rs
#[test]
fn kill_keys_edit_the_line() {
    let mut app = attached();
    type_text(&mut app, "hello brave world");
    app.key(press(KeyCode::Backspace, KeyModifiers::ALT));
    assert_eq!(app.input_text(), "hello brave ");
    app.key(ctrl('a'));
    app.key(ctrl('k'));
    assert_eq!(app.input_text(), "");
}

#[test]
fn history_search_previews_and_enter_only_fills_the_input() {
    let mut app = attached();
    for m in ["cargo test", "git status", "cargo fmt"] { send(&mut app, m); }
    app.key(ctrl('r'));
    type_text(&mut app, "cargo");
    assert_eq!(app.input_text(), "cargo fmt");
    app.key(ctrl('r'));
    assert_eq!(app.input_text(), "cargo test");
    app.key(plain(KeyCode::Enter));
    assert_eq!(app.input_text(), "cargo test");
    assert_eq!(sent_count(&app), 3, "enter did not send");
}

#[test]
fn a_large_paste_becomes_one_token_and_is_sent_whole() {
    let mut app = attached();
    let text: String = (0..120).map(|i| format!("line {i}\n")).collect();
    let effects = app.update(Action::Paste(text.clone()));
    assert!(effects.is_empty());
    assert_eq!(app.input_text(), "[paste 1 · 120 lines]");
    app.key(plain(KeyCode::Backspace));
    assert_eq!(app.input_text(), "", "the token goes whole");
    app.update(Action::Paste(text.clone()));
    let effects = app.key(plain(KeyCode::Enter));
    assert!(matches!(&effects[..], [Effect::Send { text: t, .. }] if *t == text));
}

#[test]
fn messages_sent_while_running_preview_until_they_start() {
    let mut app = attached();
    send(&mut app, "first");
    app.update(Action::State("s1".into(), SessionState::Running));
    send(&mut app, "then bump the changelog");
    assert_eq!(app.queued_rows(), 1);
    event(&mut app, AgentEvent::UserMessage { text: "then bump the changelog".into(), turn: Some(2) });
    assert_eq!(app.queued_rows(), 0);
}
```

```rust
// view.rs
#[test]
fn queued_messages_show_above_the_rule() {
    let mut app = attached();
    send(&mut app, "first");
    app.update(Action::State("s1".into(), SessionState::Running));
    send(&mut app, "then bump the changelog");
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[26].starts_with(" ↳ queued · then bump the changelog"));
}
```

Adjust `Effect::Send` and `Action::Paste` to the merged names. `input_text()` already exists as a test accessor or is added here. `sent_count` counts the `Effect::Send`s returned so far (a test-only counter on `App`).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::`
Expected: compile errors.

- [ ] **Step 3: Implement**
  - `Input`: `line_start`, `line_end`, `kill_to_start`, `kill_to_end` and `kill_word_back` work on the cursor row, using graphemes (`unicode-segmentation`).
  - Paste tokens: `pastes: Vec<String>`. A paste over the thresholds inserts the token text and records its byte range. Cursor moves and deletes treat a token range as one grapheme. `submit_text()` replaces each token with its paste.
  - `HistorySearch { query, hit: Option<usize>, draft: String }`: typing edits the query, and the newest history entry containing it (case-insensitive) goes into the input. Ctrl+R moves to the next older match. Enter keeps the input and ends the search. Esc restores the draft. The rule shows `history › <query>` (Accent label).
  - Queue preview: when Enter sends while the session is running, push `(text)` onto `queued`. When a `UserMessage` arrives whose text equals the front, pop it. `queued_rows()` is `min(queued.len(), 2) + (queued.len() > 2) as u16`. `draw_queued` prints `↳ queued · <first line>` (Dim, text Muted) and `+N more`.
  - `CycleMode`: with M5's `BackendInfo.modes` non-empty, send `/mode <next>` through the existing command path. Otherwise show the message `this backend has no modes` for 5 s.
  - Keyboard enhancement (`mod.rs::TerminalGuard`): on non-Windows, when `crossterm::terminal::supports_keyboard_enhancement()` is `Ok(true)`, execute `PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)`. `restore_terminal` pops it. Shift+Enter then arrives as `KeyCode::Enter` + SHIFT, which `keys.rs` already maps to `Newline`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI input: readline keys, history search, paste tokens, queued preview and keyboard protocol"
```

---

### Task 13: Shared list, slash popup and argument completion

**Files:**
- Create: `crates/h7/src/tui/popup.rs`
- Modify: `crates/h7/src/tui/app.rs` (`Popup` state; Tab, Up/Down, Enter and Esc route to it while open), `crates/h7/src/tui/keys.rs` (Up/Down/Tab/Esc in `Mode::Normal` produce the same commands; the app decides), `crates/h7/src/tui/view.rs`, `crates/h7/src/tui/widgets.rs` (M8 `picker`/`list` drawn with `ListView`), `crates/h7/src/tui/mod.rs` (`pub mod popup;`)
- Test: unit tests in `popup.rs`; view tests

**Interfaces:**
- Consumes: `App::commands()` (`CommandInfo` with M5 `args`); `SessionInfo`; M8 `widgets::filter`, `PanelView`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry { pub label: String, pub detail: String, pub tag: String, pub current: bool, pub disabled: Option<String> }
/// Fuzzy subsequence match: Some(matched char indices) when every query char appears in order.
pub fn fuzzy(label: &str, query: &str) -> Option<Vec<usize>>;
/// Entries ranked: prefix matches first, then by first match position, then label.
pub fn rank(entries: &[Entry], query: &str) -> Vec<(usize, Vec<usize>)>;
pub struct ListView<'a> { pub entries: &'a [Entry], pub ranked: &'a [(usize, Vec<usize>)], pub selected: usize,
                          pub max_rows: usize, pub show_detail: bool }
/// Draws rows on `Surface::Raised`, the selected one on `Select` with `›`; returns rows used.
pub fn draw_list(buf: &mut Buffer, area: Rect, view: &ListView, theme: &Theme, g: &Glyphs) -> u16;
pub const POPUP_ROWS: usize = 6;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion { Commands { query: String }, Arg { command: String, index: usize, query: String }, Path { query: String } }
/// What the input asks to complete, if anything.
pub fn completion_at(input: &str, cursor: usize) -> Option<Completion>;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn fuzzy_matches_subsequences() {
    assert_eq!(fuzzy("/model", "mo"), Some(vec![1, 2]));
    assert_eq!(fuzzy("/memo", "mo"), Some(vec![1, 4]));
    assert_eq!(fuzzy("/help", "mo"), None);
}

#[test]
fn prefix_matches_rank_first() {
    let e = |l: &str| Entry { label: l.into(), detail: String::new(), tag: String::new(), current: false, disabled: None };
    let entries = [e("/memo"), e("/timeout"), e("/model"), e("/mode")];
    let order: Vec<&str> = rank(&entries, "mo").iter().map(|(i, _)| entries[*i].label.as_str()).collect();
    assert_eq!(order, ["/mode", "/model", "/memo", "/timeout"]);
}

#[test]
fn completion_knows_commands_arguments_and_paths() {
    assert_eq!(completion_at("/mo", 3), Some(Completion::Commands { query: "mo".into() }));
    assert_eq!(completion_at("/model so", 9), Some(Completion::Arg { command: "model".into(), index: 0, query: "so".into() }));
    assert_eq!(completion_at("look at @src/ma", 15), Some(Completion::Path { query: "src/ma".into() }));
    assert_eq!(completion_at("//literal", 9), None);
    assert_eq!(completion_at("hello", 5), None);
}
```

```rust
// view.rs
#[test]
fn typing_a_slash_opens_the_popup_above_the_rule() {
    let mut app = attached_with_commands(&[("model", "switch the model", "core"), ("mode", "switch the permission mode", "core"), ("notes", "list saved notes", "notes")]);
    type_text(&mut app, "/mo");
    let s = resized(&mut app, 100, 30);
    let first = s.row_with("› /mode");
    assert!(first < 27);
    assert!(s.rows[first].contains("switch the permission mode") && s.rows[first].ends_with("core"));
    assert!(!s.has("/notes"));
    assert!(s.last().contains("tab complete · enter run · esc close"));
}

#[test]
fn tab_completes_and_enum_arguments_list_their_values() {
    let mut app = attached_with_model_arg(&["opus", "sonnet", "haiku"], "opus");
    type_text(&mut app, "/mod");
    app.key(plain(KeyCode::Tab));
    assert_eq!(app.input_text(), "/model ");
    let s = resized(&mut app, 100, 30);
    assert!(s.has("opus") && s.has("(current)") && s.has("sonnet"));
}

#[test]
fn esc_closes_the_popup_until_the_input_changes() {
    let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
    type_text(&mut app, "/m");
    app.key(plain(KeyCode::Esc));
    assert!(!resized(&mut app, 100, 30).has("switch the model"));
    assert_eq!(app.input_text(), "/m", "esc closed the popup, it did not clear the input");
    type_text(&mut app, "o");
    assert!(render(&app, 100, 30).has("switch the model"));
}

#[test]
fn descriptions_hide_under_sixty_columns() {
    let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
    type_text(&mut app, "/m");
    assert!(!resized(&mut app, 59, 24).has("switch the model"));
}
```

`attached_with_commands` and `attached_with_model_arg` feed `Action::Commands(...)` (the merged M4/M5 action carrying `CommandInfo` with `args`) to `attached()`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::popup tui::view`
Expected: compile errors.

- [ ] **Step 3: Implement**
  - `App` holds `popup: Option<PopupState { completion, entries, ranked, selected, dismissed_for: Option<String> }>`, recomputed after every input edit from `completion_at`.
    - Commands: entries are `App::commands()` plus `/help`, labelled `/name`, with detail = description and tag = `core` or the plugin name.
    - Arg: `ArgKind::Enum(values)` → one entry per value, with `current` from `StatusFacts` (model/mode). `Session` → sessions (`id`, `backend · model`, tag = shortened cwd). `Path` → Task 16's walker, or none until then. `String`/`Rest` → a single disabled entry whose detail is the argument's description.
  - Routing while the popup is open: Up/Down move the selection. Tab replaces the token with the selected label plus a space. Enter on a `Commands` completion runs the command when the input is exactly a full name; otherwise it completes. Esc sets `dismissed_for = Some(input)`. All other keys edit the input.
  - `draw_list`: for each ranked entry up to `max_rows`, fill `Raised` (`Select` when selected). Draw `›` (Accent, bold) in column 1 when selected, then the label from column 3 with matched indices bold (Accent when selected, Text otherwise). The detail starts at the column after the widest label + 2, in Muted, only when `show_detail`. The tag is right-aligned 2 columns from the edge, in Dim (Muted when selected; never Dim on Select). With more entries than rows, the last row's right side reads `N of M` (Dim).
  - `view.rs`: the popup area is `Rect { y: rule.y - rows, height: rows, ..transcript }`, drawn after the transcript (over it).
  - `widgets.rs`: M8's `list` and `picker` widgets build `Entry`s from their items and call `draw_list`, so every list looks the same.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass, including M8's widget tests (their expected text gains the `›` marker if it did not already have it).

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: one list widget for popups and pickers; slash popup with fuzzy match and argument completion"
```

---

### Task 14: Session switcher and help

**Files:**
- Modify: `crates/h7/src/tui/view.rs` (`draw_switcher`, `draw_help`), `crates/h7/src/tui/app.rs` (`Mode::Switcher { selected, filter: Option<String> }`), `crates/h7/src/tui/keys.rs` (switcher: `/` starts the filter; while filtering, chars edit it and Esc clears it), `crates/h7/src/tui/keys.rs` `HELP`
- Test: view, keys and app tests

**Interfaces:**
- Consumes: `popup::{Entry, rank, draw_list}`; `Theme::swatch`; `Glyphs`.
- Produces: `fn switcher_entries(app: &App) -> Vec<Entry>` (private to `view.rs`); `Mode::Switcher { selected: usize, filter: Option<String> }`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn switcher_rows_have_swatch_state_id_backend_cwd_and_state() {
    let mut app = attached();
    app.key(ctrl('s'));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("Sessions · 3"));
    let row = s.row_with("s1");
    assert!(s.rows[row].contains("▌● s1") && s.rows[row].contains("claude · opus") && s.rows[row].contains("idle"));
    assert!(s.has("▌○ s2") && s.has("exited"));
}

#[test]
fn a_session_waiting_for_approval_says_needs_you() {
    let mut app = attached_with(vec![info_with_pending("s9", "/x", 1)]);
    app.key(ctrl('s'));
    assert!(resized(&mut app, 100, 30).has("▌? s9"));
}

#[test]
fn slash_filters_and_single_keys_still_work() {
    let mut app = attached();
    app.key(ctrl('s'));
    app.key(plain(KeyCode::Char('/')));
    type_text(&mut app, "else");
    let s = resized(&mut app, 100, 30);
    assert!(s.has("s0") && s.has("s2") && !s.has("▌● s1"));
    app.key(plain(KeyCode::Esc)); // clears the filter
    app.key(plain(KeyCode::Char('j')));
    assert!(matches!(app.mode(), Mode::Switcher { selected: 1, filter: None }));
}

#[test]
fn the_preview_pane_shows_only_from_100_columns() {
    let mut app = attached();
    app.key(ctrl('s'));
    assert!(resized(&mut app, 100, 30).has("last lines"));
    assert!(!resized(&mut app, 99, 30).has("last lines"));
}

#[test]
fn help_fits_80x24_and_lists_every_group() {
    let mut app = attached();
    app.key(plain(KeyCode::F(1)));
    let s = resized(&mut app, 80, 24);
    for group in ["Input", "Transcript", "Sessions", "Approval", "Browse"] {
        assert!(s.has(group), "{group}");
    }
}
```

`attached_with(sessions)` and `info_with_pending(...)` are small helpers on top of `info()` (with `pending_approvals: 1`).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::`
Expected: FAIL (the old switcher).

- [ ] **Step 3: Implement**
  - `draw_switcher`: a centred card `min(width - 4, 100)` × `min(height - 4, sessions + 6)` on `Raised` with a rounded `line` border. The title is `Sessions · N`, and the right title is `K need you` when any session has pending approvals. Row 1 is the filter: `/ filter` (Dim) or `/ <query>▍`. Below are list rows built through `draw_list` with custom entries: label `▌` (swatch style) + state glyph (spinner frame for running, `?` Warn for pending, `●` Ok idle, `◌` Dim starting, `○` Dim exited) + id; detail `backend · model` padded, then the cwd via `shorten_middle(…, 18)`; tag = state word (`running`, `needs you`, `idle`, `starting`, `exited`) in its state colour. At width ≥ 100 a `│` divides off a right pane with `<id> · last lines` and the last 8 rows of that session's transcript (from `App`'s cached transcripts) or `open to load`. The bottom hint row reads `↑↓ move · enter open · n new · x close · / filter · esc back`.
  - Keys in the switcher with a filter active: chars edit the filter, Backspace deletes, Esc clears the filter and stays, Up/Down move, Enter opens. Without a filter, today's keys work unchanged, and `/` starts the filter.
  - `draw_help`: groups from `keys::HELP` (renamed sections: Input, Transcript, Sessions, Approval, Browse, Panels), each a bold title followed by rows of `key` (Muted bold, padded) and description (Text), in two columns at width ≥ 100, then the commands with their tags. The `help_lists_every_*` tests keep passing.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: session switcher with swatches, states, filter and preview; regrouped help"
```

---

### Task 15: M8 panels, toasts and custom items in the new look; optional reasoning items

**Files:**
- Modify: `crates/h7/src/tui/widgets.rs` (`draw_panel` per region, `draw_overlay`, `draw_toasts`), `crates/h7/src/tui/transcript.rs` (`Item::Custom` uses the `◇` gutter; *optional* `Item::Reasoning`), `crates/h7/src/tui/view.rs`
- Optional (owner decision, its own PR `ui/15b-reasoning`): `crates/h7-protocol/src/event.rs` (`AgentEvent::Reasoning { text, partial }`, additive), `crates/h7-server/src/backend/claude*.rs` and `codex*.rs` (emit it from thinking blocks / reasoning summaries), `crates/h7/src/render.rs` (a dim `[thinking] first line`), `EVENT_TYPES` and the hook mask
- Test: widget tests (M8's, updated), view tests

**Interfaces:**
- Consumes: M8 `PanelSpec`, `Region`, `Widget`, `ShownToast`, `Block`; `popup::draw_list`; `Theme::token`.
- Produces: `widgets::draw_panel(buf, area, view, region: Region, theme, g)` (gains `region` and `g`); `widgets::draw_toasts(buf, area, toasts, theme, g)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_sidebar_panel_has_only_a_left_border_and_a_title_row() {
    let s = screen_with_panel(Region::Sidebar, list_panel("notes", "Notes", &["a", "b"]), 100, 30);
    let row = s.row_with("notes · Notes");
    let col = s.rows[row].find("│").unwrap();
    assert!(s.rows[row + 1][col..].starts_with("│"));
    assert!(!s.has("╭"), "no box around a sidebar panel");
}

#[test]
fn a_bottom_panel_starts_with_a_titled_rule() {
    let s = screen_with_panel(Region::Bottom, text_panel("ci", "Build", "green"), 100, 30);
    assert!(s.has("── ci · Build ──"));
}

#[test]
fn overlays_are_raised_cards_with_the_shared_list() {
    let s = screen_with_panel(Region::Overlay, picker_panel("pick", "Choose", &["one", "two"]), 100, 30);
    assert!(s.has("╭─ pick · Choose"));
    assert!(s.has("› one"));
}

#[test]
fn toasts_stack_top_right_with_a_level_bar() {
    let s = screen_with_toasts(&[("ci", "build passed", NoticeLevel::Info)], 100, 30);
    let row = s.row_with("ci · build passed");
    assert!(s.rows[row].trim_end().ends_with("build passed"));
    assert!(s.rows[row].contains("▌"));
}

#[test]
fn custom_events_draw_with_a_hollow_diamond() {
    let t = applied(&[custom_event("ci", "build", vec![("passed", StyleToken::Ok)])]);
    assert_eq!(texts(&wrap_tail(t.items(), 60, 3, &Expansion::none()))[0], "◇ passed");
}
```

`screen_with_panel`, `screen_with_toasts`, `list_panel`, `text_panel`, `picker_panel` and `custom_event` wrap the M8 test helpers of the same purpose (M8 Task 10 adds `PanelHost`-based ones; reuse them).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::widgets tui::view`
Expected: FAIL (M8's boxed look).

- [ ] **Step 3: Implement**
  - Sidebar: column 0 of the panel rect is `g.v` in `rule()` (Accent when focused). Row 0 is `plugin · Title` in Muted bold from column 2. The widget draws from row 1 and column 2.
  - Bottom: row 0 is a rule with ` plugin · Title ` (as `draw_rule` with a label). The widget draws below it with a 1-column inset.
  - Overlay: a rounded card on `Raised`, titled `─ plugin · Title`. `picker` and `list` go through `draw_list`, and the query row is `/ <query>▍`.
  - `progress`: `g.guard_on` × filled + `g.guard_off` × rest over 10 cells + ` NN%`, in Accent. `table`: the markdown table style from Task 7 (`render_table` made `pub(super)` there).
  - Toasts: right-aligned in the transcript's top rows, at most 3, each one row on `Raised`: `▌` in the level tone, then `plugin · text`, cut to 40 % of the width.
  - Custom: the gutter is `g.custom` (Dim), then each stored line's spans with `theme.token`-mapped tones (Title → bold Text).
  - Optional reasoning: `Item::Reasoning { text, partial }` → `∴ thinking` (Dim italic, its first line or leading `**title**`), collapsible (Task 9); expanded, the full text in Dim italic through `markdown::render`. `Phase::Thinking` shows the title in the rule when present (Codex's reasoning-header idea).

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: plugin panels, overlays, toasts and custom items in the new look"
```

---

### Task 16 (optional): @-file mentions

**Files:**
- Modify: `crates/h7/src/tui/popup.rs` (`walk(cwd, query) -> Vec<Entry>`), `crates/h7/src/tui/app.rs` (a cached walk per session cwd, refreshed when the popup opens and the cache is over 10 s old)
- Test: unit tests in `popup.rs` with a `tempfile::TempDir` (already a dev-dependency)

**Interfaces:**
- Produces: `pub fn walk(root: &Path, limit: usize) -> Vec<String>` (relative paths with `/`, directories end in `/`), `pub const WALK_LIMIT: usize = 20_000;`, `pub const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];`

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn walk_skips_heavy_and_hidden_dirs_and_respects_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    for p in ["src/main.rs", "src/tui/view.rs", "target/debug/x", ".git/HEAD", ".cache/y", "README.md"] {
        let path = dir.path().join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    let mut got = walk(dir.path(), WALK_LIMIT);
    got.sort();
    assert_eq!(got, ["README.md", "src/", "src/main.rs", "src/tui/", "src/tui/view.rs"]);
    assert_eq!(walk(dir.path(), 2).len(), 2);
}

#[test]
fn picking_a_path_inserts_it_plainly() {
    let mut app = attached_in_tempdir(&["src/main.rs"]);
    type_text(&mut app, "look at @ma");
    app.key(plain(KeyCode::Tab));
    assert_eq!(app.input_text(), "look at src/main.rs ");
}
```

- [ ] **Step 2: Run them and see them fail.** Run: `cargo test -p h7 tui::popup`. Expected: compile error.
- [ ] **Step 3: Implement** `walk` as a breadth-first `std::fs::read_dir` that skips `SKIP_DIRS` and names starting with `.`, follows no symlinks and stops at `limit`. `Completion::Path` entries come from `rank(walk_cache, query)`. Tab replaces `@query` with the path plus a space.
- [ ] **Step 4: Run the tests and see them pass.** Run: `cargo test -p h7 tui::`. Expected: all pass.
- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: @ completes paths under the session directory"
```

---

### Task 17: ASCII screen test, README and the manual matrix

**Files:**
- Modify: `crates/h7/src/tui/view.rs` tests (ASCII and no-colour sweeps), `README.md` ("The interactive UI" rewritten: layout sketch, transcript glyphs, keys table, approvals, flags `--ascii`, `--theme`, env `H7_ASCII`, `H7_THEME`, `H7_REDUCED_MOTION`, `COLORFGBG`)
- Test: view tests

- [ ] **Step 1: Write the tests**

```rust
/// Every state a mockup shows, drawn on one app in turn.
fn every_state(app: &mut App) -> Vec<Screen> {
    let mut screens = vec![resized(app, 80, 24)];
    send(app, "go");
    event(app, tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo test"})));
    screens.push(render(app, 80, 24));
    event(app, tool_call("t2", "Edit", ToolKind::Edit, json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"})));
    approval(app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
    screens.push(render(app, 80, 24));
    past_guard(app);
    app.key(plain(KeyCode::Char('n')));
    type_text(app, "/");
    screens.push(render(app, 80, 24));
    app.key(plain(KeyCode::Esc));
    app.key(ctrl('s'));
    screens.push(render(app, 100, 30));
    screens
}

#[test]
fn ascii_mode_draws_only_printable_ascii() {
    let mut app = attached_with_caps(Caps { ascii: true, ..Caps::default() });
    for s in every_state(&mut app) {
        for row in &s.rows {
            assert!(row.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{row:?}");
        }
    }
}

#[test]
fn without_colour_no_cell_has_a_colour_or_modifier() {
    let mut app = attached();
    for s in every_state(&mut app) {
        for cell in s.buffer.content() {
            assert_eq!(cell.fg, Color::Reset);
            assert_eq!(cell.bg, Color::Reset);
        }
    }
}

#[test]
fn every_state_fits_80x24() {
    let mut app = attached();
    for s in every_state(&mut app) {
        assert!(s.rows.iter().all(|r| display_width(r) <= 100));
        assert!(s.last().contains("●") || s.last().contains("*"));
    }
}
```

`render` uses `Theme::for_hour(12.0, true)` (no colour), so the no-colour test runs through the same helper.

- [ ] **Step 2: Run them.** Run: `cargo test -p h7 tui::view`. Expected: PASS. Any failure means an earlier task drew a non-ASCII glyph or a style outside `Theme`; fix it at the source (use `Glyphs`/`Theme`) in this PR.
- [ ] **Step 3: Rewrite the README section** from spec §§3-11. Include the bottom-stack sketch, the glyph table (Unicode and ASCII), the keys table of spec §11, the approval rules exactly as today (only `y` allows, …), and the flags and environment variables. Remove the old one-line layout sketch.
- [ ] **Step 4: Manual matrix.** Run `h7` with the fake backend (`H7_ENABLE_FAKE_BACKEND=1` as the existing tests do) and with Claude, and compare against each mockup in `docs/superpowers/specs/ui-mockups/` on: Windows Terminal (PowerShell), legacy conhost (ASCII expected), macOS Terminal and iTerm2, a Linux terminal (GNOME Terminal or kitty), and tmux. Each at 80x24 and 100x30, dark and light, plus `--no-color` and `H7_REDUCED_MOTION=1`. Note every difference in the PR description and fix any that is not a font difference.
- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/view.rs README.md
git commit -m "TUI: ASCII and no-colour screen sweeps; README for the new interactive UI"
```

---

## Done when

- Every mockup in `docs/superpowers/specs/ui-mockups/` can be reproduced with the fake backend at its size, apart from font rendering.
- The approval safety tests pass unchanged apart from drawn strings.
- The theme contrast test covers every tone on every surface at every hour, in dark and light.
- The ASCII and no-colour sweeps pass.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass on Linux, Windows and macOS CI.
- README describes the new UI.

## Self-review notes

- Spec coverage: §3 layout → T4; §4.1-4.3, 4.8, 4.12 → T5; §4.4 → T15 (optional); §4.5 → T6; §4.6 → T8; §4.7 → T11; §4.9 → T7; §4.10-4.11 → T9; §5 → T12, T13, T16; §6 → T4; §7 → T10; §8 → T14; §9 → T2; §10 → T1, T17; §11 → T9, T12; §12 → T15; §13 → Global Constraints and T17.
- Names used across tasks: `Caps`, `Glyphs::{for_caps, spin}`, `Tone`, `Surface`, `Variant`, `Theme::{new, fg, on, fill, rule, swatch, token}`, `Row`, `Seg`, `draw_row`, `content_width`, `Bottom`, `Layout::{rule, card, queued, footer}`, `RuleLabel`, `Hint`, `Phase`, `Expansion`, `Output`, `FileDiff`, `Entry`, `ListView`, `draw_list`, `Completion`. Each is introduced in exactly one task's *Produces*.
