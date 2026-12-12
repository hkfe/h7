# UI Overhaul ("Horizon") Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the interactive TUI's look and input to the Horizon design (revision 2). That covers the gutter-glyph transcript grammar on a single background (no cell ever gets a background colour), a status rule with the working indicator, an untinted input, a footer with the permission mode and at most three contextual hints, tool rows with previews and diffs, an approval card that asks one question with a visible guard, a slash popup with argument completion, exact command matching (the `//` escape removed), a built-in `/permissions` picker (M5's `/mode` renamed), a redesigned switcher, a braille Horizon screensaver, and token-based dark and light themes driven by the hour accent. Every safety rule and fallback mode stays as it is.

**Architecture:** This is mostly a view and input change inside `crates/h7/src/tui/` and `crates/h7/src/screensaver/`. The model (`app.rs`) gains the facts the view needs: phase, hints, timings, expanded items and popup state. `transcript.rs` stops producing `(LineKind, String)` and produces styled `Row`s made of semantic *tones*, so that `theme.rs` alone maps meaning to colour. There are only foreground tones: `Style::bg` is never set anywhere, which keeps `--no-color` exact and keeps tests colour-free. Region placement stays M8's `layout::compute`, extended with the status rule, the approval card and the queued preview. Two tasks reach outside the TUI, both small: Task 14 removes the M4 `//` escape (client, README, a server regression test), and Task 15 renames M5's built-in `/mode` to `/permissions` (protocol constant, server command table, plugin host test). Each task is one PR into `staging`.

**Tech Stack:** Rust 2024, ratatui 0.30 (`TestBackend` for render tests), crossterm 0.29, `unicode-width` 0.2, `unicode-segmentation` 1.12. No new dependency.

Spec: `docs/superpowers/specs/2026-12-12-h7-ui-overhaul.md` (all sections; §0 lists what revision 2 changed). Mockups: `docs/superpowers/specs/ui-mockups/hd-*.svg`, shown together in `ui-mockups/index.html`.

## Global Constraints

- **Start only after M8 (`docs/superpowers/plans/2026-12-12-m8-ui-api.md`) and M5 (`docs/superpowers/plans/2026-12-12-m5-core-primitives.md`, branch `m5-plan`) have merged into `staging`.** Before Task 1, check every M5 and M8 name this plan consumes (listed under each task's *Consumes*) against the merged code. If a name changed, use the merged name and note it in the PR.
- Each task is one branch and one PR into `staging`, named `ui/<nn>-<slug>` (for example `ui/01-glyphs`). Merge in task order. Task 19 is optional, and so is Task 17's reasoning part.
- Rust edition 2024. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at the end of every task. CI runs on ubuntu-latest, windows-latest and macos-latest.
- `ratatui = { version = "0.30", default-features = false, features = ["crossterm"] }` and `crossterm = "0.29"`. Do not change their features. **No new third-party dependency.**
- **One background.** No style sets a background colour: `Style::bg` is never called outside tests, and from Task 3 on a test asserts that every cell of every drawn screen has `bg == Color::Reset`. Cards and overlays clear the cells they cover (`Cell::reset`), which leaves the terminal's background.
- Theme: every *text* tone meets **≥ 4.6:1** (WCAG 2) against both reference backgrounds of its variant (dark `#0f1117` and `#1e1e1e`; light `#ffffff` and `#f5f5f5`), at every hour (`MIN_CONTRAST` in `theme.rs`).
- With `--no-color` or `NO_COLOR` every colour is unset. Selection then shows as `›` (ASCII `>`) and the user turn as `▎` (ASCII `|`), never by colour alone. Bold and underline stay (they are not colours).
- Keys are spelled one way everywhere on screen: lower case, `+` between modifiers (`ctrl+o`, `shift+tab`, `enter`, `esc`, `f1`, `↑↓`). The footer shows at most three hints (`App::hints().len() <= 3`, tested in every state).
- Approval safety, word for word as today: only `y` allows; `n` or Esc deny; `v` shows or hides the details; Enter never allows; `y`, `n`, Esc and `v` do nothing until 1 s after the last keystroke since the request appeared or was replaced; letters typed during the guard go into the input. The existing approval tests in `app.rs`, `keys.rs`, `view.rs` and `tests.rs` must keep passing unchanged except for the asserted screen text. Where a test asserts a drawn string (`[y] allow`), update only the string.
- Commands: there is **no `/mode`** after Task 15 (renamed to `/permissions`, no alias), and **no `//` escape** after Task 14. Plugins can never change the permission mode.
- The UI works at 80x24 and up, and is checked at 213x60 (a 1920x1080 screen). Under 40x8 it shows only `terminal too small` (`view::MIN_COLUMNS`, `MIN_ROWS`, `TOO_SMALL` unchanged).
- `render.rs` (the plain text of `run`/`attach`/`send`) is not touched, except where M8 already changed it.
- No emoji. Every glyph has an ASCII form in `glyphs.rs`, and the ASCII screen test asserts every cell is in 0x20..=0x7E.
- The multi-session switcher, help, the screensaver's scene, timing and exit rules, the transcript cap (`MAX_ITEMS`), M8 focus order and plugin key resolution keep their behaviour.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible, with a comment saying why.
- TDD: write the failing test, see it fail, implement, see it pass, commit. Make at least one commit per task.
- Commit messages are plain. Do not add `Co-Authored-By` lines or mention tools or assistants.

## Interfaces consumed (from M8, M5 and earlier; verify before Task 1)

- `crates/h7/src/tui/layout.rs` (M8 Task 7): `Demand`, `Layout { transcript, sidebar, bottom, approval, input, status }`, `compute(area, input_rows, approval, &Demand)`, plus constants `SIDEBAR_MIN_COLUMNS = 80`, `SIDEBAR_MIN = 16`, `PANEL_MIN_ROWS = 3`, `MIN_TRANSCRIPT_ROWS = 3`.
- `crates/h7/src/tui/widgets.rs` (M8): `PanelView`, `draw_panel`, `draw_overlay`, `draw_toasts`, `filter`, `natural_rows`, `PICKER_ROWS`.
- `crates/h7/src/tui/ui.rs` (M8): `UiState`, `ShownToast`.
- `h7_protocol::ui::{StyleToken, Span, Line as UiLine, Widget, PanelSpec, Block}` (M8 Task 1).
- `Theme::token(StyleToken) -> Style` (M8).
- `transcript::Item::{User, Assistant, Tool, Approval, Error, Exited, Notice, Context, Relay, Custom}` (M3 and M5 and M8). `Transcript::apply`, `wrap_tail`, `prefixed`, `wrap_text`, `truncate`, `display_width`, `sanitize`. Test helpers `applied`, `texts`.
- `app::{App, Action, Effect, Mode, StatusFacts, ApprovalPrompt, input_height, input_width, transcript_width, MAX_INPUT_LINES, APPROVAL_GUARD}`, `App::{key, update, input_layout, status_facts, pending_approval, commands, mode}`, `app::parse_command` (M4; replaced in Task 14).
- `view::{draw, put, draw_box, centered, cells, one_line, pad}` (`pub(super)` since M8). Test helpers in `view.rs` tests: `render_with`, `render`, `resized`, `attached`, `info`, `past_guard`, `Screen::{text, has, row_with, last}`.
- **M5 built-ins and modes**: `h7_protocol::plugin::{BUILTIN_COMMANDS, CLIENT_COMMANDS}` (`["help", "model", "mode"]` and `["help"]`), the server's command table in `crates/h7-server/src/commands.rs` with the built-in `/model` and `/mode` (`/mode [mode]`, argument `mode`: enum of the session backend's `modes`), `BackendInfo { name, tool_injection, models, modes }` with `claude::MODES = ["default", "acceptEdits", "plan", "bypassPermissions"]`, `fake::MODES = ["default", "plan"]` and codex `&[]`, `SessionManager::set_mode`, `SessionInfo.mode`, the `Notice { Info, "mode: <name>" }` recorded on a switch, `CommandInfo` with declared `args` (`ArgSpec { name, kind: ArgKind::{String, Enum(Vec<String>), Session, Path, Rest}, description }`). **Task 15 builds `/permissions` on exactly this: it renames the `/mode` built-in and reuses its backend-reported mode list.**
- `crates/h7/src/screensaver/{mod.rs, logo.rs}` (on `staging`): `Animation::{new, resize, width, paint}`, `exit_progress`, `EXIT_TIME`, `Px = (u8, [u8; 3])`, `logo::Scene`, `palette::{Palette, palette_at, smoothstep}`; `tui/mod.rs::draw_screensaver`.
- `crates/h7/src/tui/snapshot.rs` (on `staging`, test-only): `scenes()`, `draw`, `svg`; used to refresh PR pictures after each task.

## File Structure

```
crates/h7/src/tui/
  glyphs.rs      (new)  Caps (ascii, truecolor, reduced_motion), Glyphs UNICODE/ASCII, spinner, level gauge
  rows.rs        (new)  Seg, Row, READ_WIDTH: styled transcript rows in tones; draw_row; Row::text
  markdown.rs    (new)  line-oriented markdown -> rows (headings, emphasis, code, lists,
                        quotes, rules, tables, fenced code with lexical tint)
  diff.rs        (new)  line diff (LCS), hunks, word emphasis; sources from tool inputs
  tools.rs       (new)  verb/tense per kind, subjects, previews, failure_reason, exploring groups
  bottom.rs      (new)  status rule, input, queued preview, footer (facts + hints)
  card.rs        (new)  approval card
  popup.rs       (new)  shared ListView (popups, pickers, switcher, M8 pickers), slash/arg/@ completion
  modes.rs       (new)  permission mode labels and descriptions; the /permissions picker entries
  theme.rs              Tone, Variant; foreground token tables; hour accent; contrast tests
  transcript.rs         items keep output and timings; wrap_tail -> Vec<Row>; grammar
  layout.rs             Bottom { input_rows, card_rows, queued_rows }; rule and footer rects
  app.rs                Phase, hints, turn timing, expanded/browse, popup, history search,
                        paste tokens, queued preview, exact commands
  keys.rs               new commands (Ctrl+O, Ctrl+Up, Alt+Up/Down, Ctrl+R, readline, Shift+Tab)
  view.rs               draws through rows/bottom/card/popup; switcher and help redesign
  widgets.rs            M8 panels in the new look
  mod.rs                fast tick while working; keyboard enhancement; caps detection; screensaver caption
  tests.rs              end-to-end checks of the new screens
crates/h7/src/screensaver/
  logo.rs               braille sampling of the same scene (Task 18)
  mod.rs                Animation chooses braille or ASCII
crates/h7/src/main.rs   --ascii and --theme flags
crates/h7-protocol/src/plugin.rs     BUILTIN_COMMANDS: "mode" -> "permissions" (Task 15)
crates/h7-server/src/commands.rs     built-in /mode renamed /permissions (Task 15)
crates/h7-server/tests/              a slash-text send regression test (Task 14)
README.md               "The interactive UI" rewritten to the new look; // and /mode removed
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
    pub gap: &'static str, pub fold: &'static str, pub up: &'static str,
    pub down: &'static str, pub sep: &'static str, pub bar: &'static str, pub thin_bar: &'static str,
    pub guard_on: &'static str, pub guard_off: &'static str, pub cursor: &'static str,
    pub h: &'static str, pub v: &'static str, pub tl: &'static str, pub tr: &'static str,
    pub bl: &'static str, pub br: &'static str,
    pub spinner: &'static [&'static str], pub still: &'static str,
    /// One-cell level gauge, empty to full (8 steps).
    pub level: &'static [&'static str],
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
            g.dot_start, g.dot_off, g.queued, g.minus, g.gap, g.up, g.down, g.sep, g.bar,
            g.thin_bar, g.guard_on, g.guard_off, g.cursor, g.h, g.v, g.tl, g.tr, g.bl, g.br, g.still];
        v.extend_from_slice(g.spinner);
        v.extend_from_slice(g.level);
        v
    }

    #[test]
    fn every_glyph_is_one_cell_and_ascii_is_printable_ascii() {
        for g in all(&UNICODE) {
            assert_eq!(g.width(), 1, "{g:?}");
        }
        for g in all(&ASCII).into_iter().chain([ASCII.fold]) {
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

    #[test]
    fn the_level_gauge_has_eight_steps_and_no_record_symbols_are_used() {
        assert_eq!(UNICODE.level.len(), 8);
        assert_eq!(ASCII.level.len(), 8);
        assert!(all(&UNICODE).iter().all(|g| !g.contains('\u{23FA}')), "no record symbol");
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
    gap: "⋮", fold: "⋯", up: "↑", down: "↓", sep: "·", bar: "▎", thin_bar: "▏",
    guard_on: "▰", guard_off: "▱", cursor: "▍", h: "─", v: "│", tl: "╭", tr: "╮",
    bl: "╰", br: "╯",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"], still: "◌",
    level: &["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"],
};

pub static ASCII: Glyphs = Glyphs {
    prompt: ">", assistant: "*", thinking: "~", elbow: "`", done: "+", failed: "x",
    interrupted: "#", pending: "?", warn: "!", info: "-", context: "+", relay: ">",
    custom: "o", dot_on: "*", dot_start: ".", dot_off: "o", queued: ">", minus: "-",
    gap: ":", fold: "...", up: "^", down: "v", sep: "|", bar: "|", thin_bar: "|",
    guard_on: "#", guard_off: ".", cursor: "_", h: "-", v: "|", tl: "+", tr: "+",
    bl: "+", br: "+",
    spinner: &["|", "/", "-", "\\"], still: "o",
    level: &[".", ":", "-", "=", "+", "*", "#", "@"],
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

The `Glyphs` struct definition is in *Produces* above; the table it implements is spec §10 (`bar` is the user-turn and identity bar `▎`, `thin_bar` the quote and toast bar `▏`, `fold` the elision `⋯`). In `mod.rs::run`, set `caps: Caps::detect(|k| std::env::var(k).ok(), args.ascii, cfg!(windows))`. In `main.rs`, add `#[arg(long)] ascii: bool` next to `--no-color`, with help text `ASCII glyphs only (also H7_ASCII=1)`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::glyphs`
Expected: 5 passed.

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
pub enum Tone { Text, Muted, Dim, Accent, Code, Ok, Warn, Err, Add, Del }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant { #[default] Dark, Light }
impl Variant { pub fn detect(var: impl Fn(&str) -> Option<String>, flag: Option<Variant>) -> Variant; }
impl Theme {
    pub fn new(hour: f64, variant: Variant, no_color: bool) -> Theme;
    pub fn for_hour(hour: f64, no_color: bool) -> Theme;          // = new(hour, Dark, no_color); kept for tests
    pub fn fg(&self, tone: Tone) -> Style;                         // foreground only; Style::default() without colour
    pub fn rule(&self) -> Style;                                   // `line` colour, not text
    pub fn swatch(&self, session_id: &str) -> Style;               // FNV-1a hash into 6 colours (foreground)
    pub fn mark(&self, rgb: [u8; 3]) -> Style;                     // unchanged
    pub fn palette(&self) -> &Palette;                             // unchanged
    pub fn token(&self, token: StyleToken) -> Style;               // M8; remapped in Step 3
    pub fn state(&self, state: SessionState) -> Style;             // unchanged meaning
    pub fn color(&self) -> bool;
}
/// Every text tone; the contrast test walks it.
pub const TEXT_TONES: &[Tone];
/// The backgrounds each variant must stay readable on: the darkest and lightest common one.
pub const REFERENCE_BG: &[(Variant, [[u8; 3]; 2])];
```

There is no `Surface` and no background colour anywhere (spec §2.3, §9.2): no method returns a `Style` with `bg` set.

The old named fields (`user`, `assistant`, `tool_running`, …) and `Theme::line(LineKind)` stay as thin wrappers until Task 5 removes their last callers. Each wrapper is one line, for example `pub fn dim_style(&self) -> Style { self.fg(Tone::Dim) }`. Every call site keeps compiling, and this task changes no drawn colour except through the new tables.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn every_text_tone_is_readable_on_both_reference_backgrounds() {
    for (variant, backgrounds) in REFERENCE_BG {
        for tenth in 0..240 {
            let theme = Theme::new(f64::from(tenth) / 10.0, *variant, false);
            for bg in backgrounds {
                for tone in TEXT_TONES.iter().filter(|t| **t != Tone::Text) {
                    let fg = theme.fg(*tone).fg.expect("a coloured tone");
                    let ratio = contrast(fg, Color::Rgb(bg[0], bg[1], bg[2]));
                    assert!(ratio >= MIN_CONTRAST,
                        "{variant:?} {tone:?} on {bg:?} at {tenth}: {ratio:.2}");
                }
            }
        }
    }
}

#[test]
fn no_tone_carries_a_background() {
    for variant in [Variant::Dark, Variant::Light] {
        let theme = Theme::new(12.0, variant, false);
        for tone in TEXT_TONES {
            assert_eq!(theme.fg(*tone).bg, None, "{tone:?}");
        }
        assert_eq!(theme.rule().bg, None);
        assert_eq!(theme.swatch("a1b2c3").bg, None);
    }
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

Keep the existing `contrast` and `luminance` helpers. `Tone::Text` is the terminal default and is skipped by the contrast test, as before.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::theme`
Expected: compile errors (`Tone`, `Variant`, `Theme::new`, `TEXT_TONES`, `REFERENCE_BG` missing).

- [ ] **Step 3: Implement**

The token tables use the values of spec §9.2. There are no background tokens:

```rust
struct Tokens {
    text: Option<[u8; 3]>, // None = terminal default (dark and light)
    muted: [u8; 3], dim: [u8; 3], code: [u8; 3], ok: [u8; 3], warn: [u8; 3], err: [u8; 3],
    add: [u8; 3], del: [u8; 3], line: [u8; 3],
}
const DARK: Tokens = Tokens {
    text: None, muted: [0xa3, 0xa7, 0xb8], dim: [0x86, 0x8a, 0x9c], code: [0xd9, 0xb8, 0xff],
    ok: [0x5a, 0xd4, 0x8c], warn: [0xf0, 0xc4, 0x5c], err: [0xff, 0x6e, 0x6e],
    add: [0x7f, 0xe3, 0xa3], del: [0xff, 0x9a, 0x9a], line: [0x3d, 0x44, 0x59],
};
const LIGHT: Tokens = Tokens {
    text: None, muted: [0x4f, 0x54, 0x66], dim: [0x58, 0x5d, 0x6f], code: [0x7b, 0x3f, 0xb8],
    ok: [0x14, 0x6c, 0x34], warn: [0x7d, 0x52, 0x00], err: [0xb8, 0x1d, 0x29],
    add: [0x17, 0x66, 0x3a], del: [0xb0, 0x22, 0x2c], line: [0xc9, 0xce, 0xdb],
};
pub const TEXT_TONES: &[Tone] = &[Tone::Text, Tone::Muted, Tone::Dim, Tone::Accent, Tone::Code,
    Tone::Ok, Tone::Warn, Tone::Err, Tone::Add, Tone::Del];
pub const REFERENCE_BG: &[(Variant, [[u8; 3]; 2])] = &[
    (Variant::Dark, [[0x0f, 0x11, 0x17], [0x1e, 0x1e, 0x1e]]),
    (Variant::Light, [[0xff, 0xff, 0xff], [0xf5, 0xf5, 0xf5]]),
];
```

- The accent is the palette's second stop for the hour. For Dark it is lifted towards `LIGHT_BLEND` with the existing `rgb()` until it reaches `MIN_CONTRAST` against the *lighter* dark reference (`#1e1e1e`). For Light it is darkened with a mirror `rgb_on_white()` (blend towards `[20, 24, 40]`) until it reaches `MIN_CONTRAST` against the *darker* light reference (`#f5f5f5`). So the test holds on both references.
- `Variant::detect`: the flag wins; then `H7_THEME` (`dark`/`light`); then `COLORFGBG`, read as light when the last `;` field is `7` or `15`; otherwise Dark.
- `swatch`: FNV-1a over the id's bytes, modulo 6, into the dark set `[0x7a,0xa2,0xff]`, `[0xff,0x8f,0xc8]`, `[0xff,0xb8,0x6b]`, `[0x6f,0xe0,0xd0]`, `[0xc3,0x9b,0xff]`, `[0xd8,0xcf,0x6a]` or the light set `[0x2f,0x5f,0xd0]`, `[0xc0,0x30,0x7f]`, `[0xa8,0x5a,0x00]`, `[0x14,0x7f,0x72]`, `[0x70,0x40,0xc0]`, `[0x7a,0x70,0x10]`, as a foreground (it colours the `▎` identity bar).
- `token`: Text → `fg(Text)`, Dim → `fg(Dim)`, Accent → `fg(Accent)`, Title → `fg(Text)` + bold, Code → `fg(Code)`, Ok/Warn/Error → `fg(Ok/Warn/Err)`.
- Keep `themes_differ_only_when_what_they_draw_does` working: `Theme` derives `PartialEq` over the resolved tables and the rounded palette.
- `main.rs`: `#[arg(long, value_parser = ["dark", "light"])] theme: Option<String>`. `mod.rs` passes `Variant::detect(|k| std::env::var(k).ok(), flag)` to every `Theme::new` call (startup, and the hourly refresh at the `Theme::for_hour` call sites).

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::theme`
Expected: all theme tests pass, old and new.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/theme.rs crates/h7/src/tui/mod.rs crates/h7/src/main.rs
git commit -m "TUI theme: foreground tones only, light variant, hour accent, contrast on reference backgrounds"
```

---

### Task 3: Styled rows

**Files:**
- Create: `crates/h7/src/tui/rows.rs`
- Modify: `crates/h7/src/tui/transcript.rs` (`wrap_tail` and the test-only `wrap` return `Vec<Row>`; `wrap_item` builds rows), `crates/h7/src/tui/view.rs` (`draw_transcript` calls `draw_row`), `crates/h7/src/tui/mod.rs` (`pub mod rows;`)
- Test: unit tests in `rows.rs`; existing transcript tests switch from `texts(&[Line])` to `texts(&[Row])`

**Interfaces:**
- Consumes: `Tone`, `Theme::fg` (Task 2); `Glyphs` (Task 1); `display_width`, `truncate`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg { pub text: String, pub tone: Tone, pub bold: bool, pub italic: bool,
                 pub underline: bool, pub strike: bool }
impl Seg {
    pub fn new(text: impl Into<String>, tone: Tone) -> Seg;
    pub fn bold(self) -> Seg; pub fn italic(self) -> Seg; pub fn underline(self) -> Seg;
    pub fn strike(self) -> Seg;
}
/// The transcript's reading width on wide terminals (spec §3).
pub const READ_WIDTH: usize = 120;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The glyph in column 1 (None: blank gutter).
    pub gutter: Option<Seg>,
    /// Content from column 3 (indent already included as leading spaces).
    pub segs: Vec<Seg>,
    /// Right-aligned meta on this row (a duration, `turn 3 · pinned`); cut first when narrow.
    pub meta: Option<Seg>,
    /// The browse cursor `›` in column 0 (the inset), when this row's item is selected.
    pub mark: Option<Seg>,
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
/// Draws `row` on line `y` of `area`, with `mark` in column 0, the gutter in column 1,
/// content from column 3, and the meta right-aligned to the end of the reading column
/// (`3 + content_width`), dropped when it would overlap content. Never sets a background.
pub fn draw_row(buf: &mut Buffer, area: Rect, y: u16, row: &Row, theme: &Theme);
/// `text` word-wrapped to `width` cells as rows of one tone, with `first` gutter on the
/// first row and a hanging indent of `indent` spaces on the rest.
pub fn wrapped(text: &str, tone: Tone, width: usize, indent: usize) -> Vec<Vec<Seg>>;
/// Content width for a terminal of `columns`: columns - 1 inset - 2 gutter - 1 right inset,
/// at most READ_WIDTH.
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
              meta: Some(Seg::new("4.2s", Tone::Dim)), mark: None, item: 0 }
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
    fn no_cell_gets_a_background_and_the_mark_sits_in_the_inset() {
        let theme = Theme::for_hour(12.0, false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let r = Row { mark: Some(Seg::new("›", Tone::Accent)), ..row("✓", "Ran cargo test") };
        draw_row(&mut buf, buf.area, 0, &r, &theme);
        assert_eq!(line(&buf, 0), "›✓ Ran cargo test                    4.2s");
        for x in 0..40 {
            assert_eq!(buf[(x, 0)].bg, ratatui::style::Color::Reset);
        }
    }

    #[test]
    fn meta_aligns_to_the_reading_column_on_wide_terminals() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 213, 1));
        draw_row(&mut buf, buf.area, 0, &row("✓", "Ran cargo test"), &Theme::for_hour(12.0, true));
        assert_eq!(line(&buf, 0).chars().count(), 3 + READ_WIDTH);
    }

    #[test]
    fn wrapped_hangs_continuation_rows() {
        let rows = wrapped("one two three four", Tone::Text, 9, 2);
        let texts: Vec<String> = rows.iter().map(|r| r.iter().map(|s| s.text.as_str()).collect()).collect();
        assert_eq!(texts, ["one two", "  three", "  four"]);
    }

    #[test]
    fn content_width_leaves_the_insets_and_gutter_and_caps_at_the_reading_width() {
        assert_eq!(content_width(80), 76);
        assert_eq!(content_width(3), 1);
        assert_eq!(content_width(213), READ_WIDTH);
    }
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::rows`
Expected: compile error (module missing).

- [ ] **Step 3: Implement** `rows.rs` from the interfaces above:
  - `draw_row`: reset the line's cells; put `mark` at `x`; put the gutter at `x + 1`; put the segs from `x + 3`, cut with `truncate` at `content_width(area.width)`; put the meta so it ends at `x + 3 + content_width` when that leaves at least 2 cells after the content's end. Each seg's style is `theme.fg(seg.tone)` plus its modifiers; no background is ever set.
  - `wrapped`: reuse `transcript::wrap_text` on `width - indent` for rows after the first.
  - Then in `transcript.rs`, rewrite `wrap_item` so each `push(kind, text)` becomes `rows.push(Row { gutter, segs, .. })`. The old prefix becomes the gutter (`>` → gutter `>`, `⏵`, `·`, `✗`). Change `wrap_tail` to `pub fn wrap_tail(items: &[Item], width: u16, at_least: usize) -> Vec<Row>`, where `width` is now `content_width`. Update `Transcript`'s line-count cache to count rows. Change `texts` in the transcript tests to `fn texts(rows: &[Row]) -> Vec<String> { rows.iter().map(Row::text).collect() }` and fix the assertions (only the kind is dropped).
  - In `view.rs`, `draw_transcript` loops `draw_row(buf, area, y, row, theme)`.

- [ ] **Step 4: Run all TUI tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass. Screen text in `view.rs` tests moves right by one column (the inset). Update those expected strings in this task.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: transcript rows of semantic tones with gutter, meta and a reading width"
```

---

### Task 4: The bottom stack: status rule, input, footer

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
pub fn draw_input(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) -> Option<Position>;
pub fn draw_footer(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs);
pub const PLACEHOLDER: &str = "ask anything, or type / for commands";
pub const PLACEHOLDER_RUNNING: &str = "type to queue a message for after this turn";
pub const PLACEHOLDER_NO_SESSION: &str = "type a message to start a session here";
pub const MAX_HINTS: usize = 3;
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
fn idle_screen_has_rule_input_and_footer_hints() {
    let mut app = attached();
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[27].starts_with("────"), "rule: {:?}", s.rows[27]);
    assert!(s.rows[28].starts_with(" › ask anything, or type / for commands"));
    assert!(s.last().starts_with(" ● idle   claude · opus   permissions: "));
    assert!(s.last().ends_with("/ commands   ctrl+s sessions   f1 help"));
    assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset), "one background");
}

#[test]
fn the_footer_always_shows_the_mode_and_bypass_in_the_error_colour() {
    let mut app = attached_in_mode("bypassPermissions");
    let s = render_coloured(&mut app, 100, 30);
    let row = s.last();
    let at = row.find("permissions: bypass — never asks").expect("mode shown");
    let cell = &s.buffer[(at as u16 + 14, 29)];
    assert_eq!(cell.fg, theme_for_test().fg(Tone::Err).fg.unwrap());
    assert!(cell.modifier.contains(Modifier::BOLD));
    assert!(resized(&mut app, 60, 24).last().contains("bypass — never asks"), "the label never drops");
}

#[test]
fn never_more_than_three_hints() {
    let mut app = attached();
    for state in drive_through_every_state(&mut app) {
        assert!(app.hints().len() <= MAX_HINTS, "{state}: {:?}", app.hints());
    }
}

#[test]
fn hints_follow_the_state() {
    let mut app = attached();
    type_text(&mut app, "hi");
    assert_eq!(app.hints()[0], Hint { key: "enter", word: "send" });
    app.update(Action::Event { session_id: "s1".into(), seq: 1, event: AgentEvent::UserMessage { text: "hi".into(), turn: Some(1) } });
    app.update(Action::State("s1".into(), SessionState::Running));
    assert_eq!(app.hints()[0], Hint { key: "esc", word: "stop" });
    app.key(ctrl('c')); // interrupts, arms quit
    app.update(Action::State("s1".into(), SessionState::Idle));
    app.key(ctrl('c'));
    assert!(app.quit_armed());
    assert_eq!(app.hints()[0], Hint { key: "ctrl+c", word: "again to quit" });
}

#[test]
fn only_an_exact_command_labels_the_rule() {
    let mut app = attached();
    type_text(&mut app, "/hel");
    assert!(!resized(&mut app, 100, 30).rows[27].contains("command"));
    type_text(&mut app, "p");
    assert!(render(&app, 100, 30).rows[27].starts_with("─ command ─"));
}

#[test]
fn the_footer_drops_segments_then_the_word_permissions_but_keeps_the_mode() {
    let mut app = attached_with_segment("notes:3");
    assert!(resized(&mut app, 100, 30).last().contains("notes:3"));
    let narrow = resized(&mut app, 80, 24);
    assert!(!narrow.last().contains("notes:3") && !narrow.last().contains("permissions:"));
    assert!(narrow.last().contains("ask first"));
    assert!(!narrow.last().contains("s1"), "the session id is not in the footer");
}
```

`type_text(app, s)` and `ctrl(c)` are small helpers added to the view tests. `type_text` sends `Action::Key` for each char, and `ctrl` builds a `KeyEvent` with `KeyModifiers::CONTROL`. `attached_in_mode(m)` sets `SessionInfo.mode`, `attached_with_segment` adds a plugin status segment, `render_coloured` renders with `Theme::for_hour(12.0, false)`, and `drive_through_every_state` walks idle, typing, running, approval, popup, browse, scrolled and quit-armed, returning a label per state. Adjust `Action` names to the merged ones (`Action::Event`, `Action::State` or their M8 equivalents).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::layout tui::view`
Expected: compile errors (`Bottom`, `rule`, `hints`, `MAX_HINTS`).

- [ ] **Step 3: Implement**
  - `layout::compute`: take the rows from the bottom: footer (1), input (`input_rows`), rule (1), queued (`queued_rows`, at most 3), card (`card_rows` clamped to `upper / 3` where `upper = area.height - footer - input - rule`, and to at least 4 when present). The *upper* area left above is handed to M8's sidebar and bottom-panel rules unchanged. Update M8's own layout tests: `status` becomes `footer`, and the transcript has one row less because of the rule.
  - `app.rs`: replace `transcript_height(rows, input_lines, approval_bar)` with `transcript_height(rows, Bottom)`. Every caller (`App::transcript_height`, `max_scroll`, `clamp_scroll`) builds a `Bottom` from `input_layout`, `card_rows()` (0 until Task 11, which returns the card's height) and `queued_rows()` (0 until Task 12). `hints()` is a `match` over (mode, pending approval, popup open, browse, scrolled, running, permission mode, input, quit_armed) that returns the rows of spec §6, never more than `MAX_HINTS`; with an approval card up it returns none.
  - `bottom.rs`: `draw_rule` fills `g.h` in `theme.rule()`, then writes `─ <label> ` from column 1 and an optional right label ending 2 columns from the edge. `draw_input` writes `›` (Accent, bold) in column 1, then the input rows from column 3 (`INPUT_PROMPT_WIDTH = 3`), or the placeholder in dim italic (`PLACEHOLDER_RUNNING` while a turn runs, `PLACEHOLDER_NO_SESSION` with none). No fill. It returns the cursor position. `draw_footer` writes the left facts: the state glyph and word in the state tone, `backend · model` (Muted), `permissions: <label>` (`permissions:` Dim, label Muted; in bypass the whole field bold Err, label `bypass — never asks`; labels come from Task 15's `modes::describe`, until then the raw `SessionInfo.mode` or `default`), then plugin segments (Dim). It right-aligns at most three hints, `key` in `Muted` bold and `word` in `Dim`, three spaces apart. When the halves would overlap it drops hints from the end, then segments, then the word `permissions:`, then the model; the mode label is never dropped. A `StatusFacts::message` replaces the *right* half for 5 s (`Err` for failures, `Accent` for questions); the left half, and so the mode, always stays.
  - `view::draw`: `layout::compute(area, bottom, &demand)`, then transcript, panels (M8), card placeholder (still the old one-line bar drawn into `card` until Task 11), rule, input, footer.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass. Where old view tests found the status line on the last row and the input on the row above, update them to the new rows (input at `rows - 2`, rule at `rows - 3`).

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: status rule, untinted input and a footer with the permission mode and three hints"
```

---

### Task 5: Transcript grammar, session card, first-run screen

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
/// The session card's rows (spec §4.12): three rows, one line inside a rounded border,
/// as rows of item index usize::MAX.
pub fn session_card(version: &str, facts: &StatusFacts, cwd: &str, width: usize, g: &Glyphs) -> Vec<Row>;
/// The first-run card (no session): mark, what typing does, agent and permissions, three hints.
pub fn first_run_card(version: &str, facts: &StatusFacts, cwd: &str, g: &Glyphs) -> Vec<Row>;
```

`Transcript::apply` records `TurnEnd` on `TurnCompleted`. It counts the tools since the last `UserMessage`, sums the `Usage` events since then, and takes `took` from a `started: Option<Instant>` set when this client applied the `UserMessage` live (not during replay; `Transcript::apply_live(event, now)` vs `apply(event)`). `Notice` keeps its `NoticeLevel`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn user_turns_carry_an_accent_bar_on_every_row() {
    let t = applied(&[AgentEvent::UserMessage { text: "fix the flaky test and explain it".into(), turn: Some(3) }]);
    let rows = wrap_tail(t.items(), 20, 10);
    assert_eq!(texts(&rows), ["▎ fix the flaky test", "▎ and explain it"]);
    assert!(rows.iter().all(|r| r.gutter.as_ref().is_some_and(|g| g.tone == Tone::Accent)));
}

#[test]
fn assistant_blocks_get_a_diamond_and_hang() {
    let t = applied(&[AgentEvent::AssistantText { text: "one two three four five".into(), partial: false }]);
    let rows = wrap_tail(t.items(), 12, 10);
    assert_eq!(texts(&rows), ["◆ one two", "  three four", "  five"]);
}

#[test]
fn exactly_one_blank_row_separates_every_item() {
    let t = applied(&[
        AgentEvent::UserMessage { text: "go".into(), turn: Some(1) },
        AgentEvent::AssistantText { text: "ok".into(), partial: false },
        tool_call("t1", "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
        tool_call("t2", "Read", ToolKind::Read, json!({"file_path": "b.rs"})),
        AgentEvent::AssistantText { text: "done".into(), partial: false },
    ]);
    let rows = wrap_tail(t.items(), 60, 50);
    let shape: Vec<bool> = rows.iter().map(|r| r.text().is_empty()).collect();
    // user, blank, prose, blank, tool, blank, tool, blank, prose
    assert_eq!(shape, [false, true, false, true, false, true, false, true, false]);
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
    assert_eq!(last.text(), "  1 tool · $0.01"); // replayed: no duration; tokens only when expanded
}
```

```rust
// view.rs
#[test]
fn a_short_transcript_starts_with_the_card_and_sits_against_the_rule() {
    let mut app = attached();
    let s = resized(&mut app, 100, 30);
    let top = s.row_with("H7  ");
    assert!(s.rows[top - 1].starts_with(" ╭") && s.rows[top + 1].starts_with(" ╰"));
    assert!(s.rows[top].contains("claude · opus"));
    assert_eq!(top + 1, 25, "the card's last row is right above the blank row over the rule");
}

#[test]
fn with_no_session_the_card_is_centred_with_three_starter_hints() {
    let mut a = app();
    let s = resized(&mut a, 80, 24);
    assert!(s.has("Type a message below to start a session in"));
    assert!(s.has("Three things to try"));
    for hint in ["explain how this repository is organised", "/model, /permissions, /help", "every key"] {
        assert!(s.has(hint), "{hint}");
    }
}
```

`tool_call(id, name, kind, input)` is a helper that builds `AgentEvent::ToolCall`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::transcript tui::view`
Expected: FAIL. The text still has the old prefixes, and there is no card.

- [ ] **Step 3: Implement**
  - `wrap_item(prev: Option<&Item>, item, width, rows, g)`: insert exactly one blank row before every item except the first. Then:
    - User: every row has the gutter `g.bar` (Accent) and the text in Text; no fill and no turn number (the number is kept on the item for the sticky prompt, Task 9).
    - Assistant: the gutter `◆` (Accent) on the first row only, with plain `wrapped` text for now (Task 7 swaps in markdown).
    - Notice: `·` (Dim, text Dim) / `!` (Warn) / `✗` (Err).
    - Error: `✗` gutter, text in `Err`, first row bold.
    - Exited: one row of `Dim` `── session exited (code N) ──`, filling the width with `g.h`.
    - TurnEnd: content from column 3: `took · N tools · $cost`, each part present only when known, joined by ` · `, all `Dim` (`Err` when `failed`). `↑in ↓out` is added only when expanded (Task 9).
    - Tool and Approval: keep today's text for now (Task 6 and Task 11 replace it), with `⏵` as the gutter.
  - `view.rs`: the card's rows are part of `wrap_tail`'s output at index 0, so scrolling counts them (a synthetic first block that `Transcript` reports through `card_rows(width)`). When all rows fit, they are drawn **bottom-anchored**: the last row lands one blank row above the rule (or the queued preview), and the rows above stay empty. With no session, draw `first_run_card` centred in the transcript area (spec §4.12).
  - `theme.rs`: delete the old named fields, `line(LineKind)` and the wrappers from Task 2. Callers now use `fg`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI transcript: gutter grammar, user bars, one blank row between items, turn ends, session and first-run cards"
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
pub fn preview(kind: ToolKind, output: &Output) -> (Vec<String>, usize); // (shown, hidden): shell last line, search count, read none, others head 1
pub fn shows_duration(kind: ToolKind, took: Option<Duration>, running: bool) -> bool; // shell/web/plugin >= 1 s, or running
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
    assert_eq!(preview(ToolKind::Shell, &out), (vec!["l10".into()], 9));
    assert_eq!(preview(ToolKind::Read, &out), (vec![], 0));
}

#[test]
fn durations_show_only_where_they_help() {
    let s = |ms| Some(Duration::from_millis(ms));
    assert!(shows_duration(ToolKind::Shell, s(1200), false));
    assert!(!shows_duration(ToolKind::Shell, s(400), false));
    assert!(!shows_duration(ToolKind::Read, s(5000), false));
    assert!(!shows_duration(ToolKind::Edit, s(5000), false));
    assert!(shows_duration(ToolKind::Read, None, true), "running calls show their time");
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
    assert_eq!(texts(&wrap_tail(t.items(), 60, 5)), ["✓ Ran cargo test", "  ╰ test result: ok   ⋯ 2 more lines"]);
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
    assert_eq!(&rows[2..], ["✓ Explored 2 files, 1 search"], "folded to one row; ctrl+o shows the calls");
}
```

The spinner's frame in a still row is frame 0 (`⠋`). Task 10 makes it move.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::tools tui::transcript`
Expected: compile errors (module missing), then failures on the old `⏵` text.

- [ ] **Step 3: Implement**
  - `failure_reason`: strip ANSI escapes (`\x1b[` … final byte in `@`..`~`). Drop lines starting `[tool timing]` and lines that start with `warning`. Then scan in rank order: `fatal:` > `error[E` > `error:` > a line containing `panicked at` (joined with the next line as `panicked at <loc> <msg>`, without `thread '…' ` and trailing `:`) > a regex-free match of `^[A-Za-z]+Error:` > an `[E` + uppercase + `]` errno token (from that token to the end) > `exit status: N` / `exit code N` → `exit N`. If none match, take the last non-empty line, or `failed` when empty. Write each matcher as a small `fn` with its own test row.
  - `subject`: read paths from `file_path | path | notebook_path`, made relative to `cwd` when below it. Commands come from `command` (string, or array joined by spaces, with a leading `bash -lc` dropped). The command's first word is bold `Code`, the rest `Code`, and words starting `-` are `Muted`. A search reads `pattern | query` plus `path | glob`. A URL becomes `host/…/last` with `shorten_middle`. For plugin and other kinds, use `transcript::summarize(input)` (existing).
  - `Transcript`: on `ToolCall`, set `started = Some(now)` when applied live. On `ToolResult`, set `output = Some(output_of(&output))` and `took`. The row is the gutter (spinner frame 0 / `✓` Ok / `✗` Err / `■` Dim when the turn ended without a result), then `verb` bold and `subject`, with meta `compact_duration(took)` in `duration_tone` only when `shows_duration`. Children come from `preview` (`Muted`): `╰` before the first, an indent of 4 for the rest. When `hidden > 0`, the last child row ends with `   ⋯ N more lines` (`Dim`); the footer's `ctrl+o show details` names the key. A failure shows `failure_reason` (`Err`) as the first child, never hidden.
  - **Explored**: in `wrap_tail`, never in stored items. A run of finished `Read`/`Search` tools with no other item between them, in the same turn, is drawn as one row, `✓ Explored N files, M searches`; expanded (Task 9), it is followed by one child row per call. Counting stays per item; a folded block reports its row count on the first item and 0 on the rest.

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
    assert_eq!(plain(&rows), ["Title", "### Deep", "• one", "  • two", "1. first", "▏ quoted", "─".repeat(40)]);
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
  - Quote: `> ` becomes `g.thin_bar` + space (Dim) with Muted inline text.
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
- Consumes: `Seg`, `Tone`, `Row`, `Glyphs`.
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
fn rows_colour_sign_and_text_with_numbers_and_a_preview_limit() {
    let file = FileDiff { path: "a.rs".into(), added: 12, removed: 0,
        hunks: vec![Hunk { old_start: Some(1), new_start: Some(1), lines: (0..12).map(|i| DiffLine::Add(format!("l{i}"))).collect() }] };
    let r = rows(&file, 60, Some(PREVIEW_ROWS), 0, &UNICODE);
    assert_eq!(r.len(), PREVIEW_ROWS + 1);
    assert_eq!(r[0].text().trim_start(), "1 + l0");
    assert!(r[0].segs.iter().filter(|s| !s.text.trim().is_empty()).skip(1).all(|s| s.tone == Tone::Add),
        "sign and text in the add colour; the number is Dim");
    assert!(r.last().unwrap().text().contains("⋯ 4 more changed lines   ctrl+o shows them"));
}

#[test]
fn changed_words_are_bold_and_underlined_not_tinted() {
    let file = from_input("Edit", &json!({"file_path": "a.rs", "old_string": "x = 4.5;", "new_string": "x = 4.6;"})).remove(0);
    let r = rows(&file, 60, None, 0, &UNICODE);
    let emph: Vec<&Seg> = r.iter().flat_map(|row| &row.segs).filter(|s| s.bold && s.underline).collect();
    assert_eq!(emph.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["4.5", "4.6"]);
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
  - `rows`: a right-aligned number column of width `max(digits)` in Dim (blank when starts are unknown), then the sign (`−` Del, `+` Add, space Same), then content. Del rows draw sign *and* text in `Del`, Add rows in `Add`; Same rows are Muted. No row has a background. For a single Del followed by a single Add, the `word_changes` ranges become `.bold().underline()` segs in the row's tone. Insert `⋮` (Dim) in the number column between hunks. With a limit: when total ≤ limit show all, otherwise the first `limit` rows and `⋯ N more changed lines   ctrl+o shows them` (Dim, `ctrl+o` Muted bold). Expanded (limit None) with more than 200 rows, show the first 100 and last 100 around `⋮ N more`.
  - `Transcript`: an `Edit` kind tool computes `from_input` once, on `ToolCall`, and stores it in the item. Its subject is `path  +A −R` (single file) or `N files  +A −R`; under it go `rows(…, Some(PREVIEW_ROWS))` for one file, or per file a `╰ path  +a −r` child followed by its rows, files after the first folded to their child row with `   ⋯ folded` until expanded.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: inline diffs for edits with coloured signs and text, bold-underlined word changes and hunk previews"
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
    assert!(s.has("⋯ 29 more lines"));
    app.key(ctrl('o'));
    let s = render(&app, 100, 40);
    assert!(s.has("line 1") && !s.has("29 more lines"));
    app.key(ctrl('o'));
    assert!(render(&app, 100, 40).has("29 more lines"));
}

#[test]
fn browse_mode_toggles_one_item() {
    let mut app = attached();
    long_shell_output(&mut app, 30);
    long_shell_output(&mut app, 30);
    app.key(press(KeyCode::Up, KeyModifiers::CONTROL)); // newest selected
    app.key(plain(KeyCode::Enter));
    let s = resized(&mut app, 100, 60);
    assert_eq!(s.text().matches("29 more lines").count(), 1, "only the newest opened");
    let sel = s.row_with("›");
    assert!(s.rows[sel].starts_with("›"), "the browse cursor sits in column 0");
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
    assert!(s.rows[0].starts_with(" ▎ "));
    assert!(s.rows[0].contains("turn 7 · pinned"));
    assert!(s.rows[27].contains("lines below"));
    assert!(s.last().contains("end jump to latest"));
}
```

Add `long_shell_output` and `user_turn_with_long_reply` as helpers in the view tests. They feed `ToolCall`/`ToolResult` and `UserMessage`/`AssistantText` events through `app.update`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::keys tui::view`
Expected: compile errors (`ExpandAll`, `Mode::Browse`).

- [ ] **Step 3: Implement**
  - `keys::normal`: Ctrl+O → `ExpandAll`; Ctrl+Up → `Browse`; Alt+Up/Down → `PrevPrompt`/`NextPrompt`. The new `fn browse(key)`: Up/k → `SelectPrev`, Down/j → `SelectNext`, Enter/Space → `Toggle`, Esc → `Back`, any `typed_char` → `Insert(c)`. Add help rows to `NORMAL_HELP` and a `("Browse", BROWSE_HELP)` section (the help test requires every key).
  - `App`: `ExpandAll` flips `all_expanded` and clears `expanded`. `Browse` enters `Mode::Browse { item }` at the newest collapsible item (nothing happens if there is none). `SelectPrev`/`SelectNext` move to the previous/next collapsible item and scroll it into view. `Toggle` flips membership in `expanded` (`all_expanded` inverts the meaning). `Insert(c)` returns to Normal and inserts `c`. `PrevPrompt`/`NextPrompt` set the scroll so that the previous/next `Item::User` row is the top row.
  - `transcript.rs`: tools, diffs, exploring groups, turn ends and the other collapsible items use `open.is_open(index)` to choose between the full and the preview rows. The selected item's first row gets `mark: Some(Seg::new(g.prompt, Accent).bold())` and its segs turn bold. No fill.
  - `view.rs`: when scrolled, find the last `Item::User` at or above the top visible row. If its first row is above the view, draw it on row 0 with its `▎` bar and the meta `turn N · pinned` (Dim), and leave row 1 blank. The rule shows `RuleLabel::Scrolled { below }` (`↓ N lines below`).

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
pub enum Phase { Idle, Starting, Thinking, Writing, Tool { verb: String, subject: String }, Waiting, Stopping }
impl App {
    pub fn phase(&self) -> Phase;
    pub fn is_working(&self) -> bool;                  // phase != Idle on the session on screen
    pub fn turn_elapsed(&self) -> Option<Duration>;
    pub fn turn_tokens(&self) -> Option<(u64, u64)>;
}
// bottom.rs
pub enum RuleLabel { /* Task 4's */ Working { phase: Phase, tick: u64, elapsed: Option<Duration> } }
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
fn the_rule_carries_spinner_phase_and_time_and_the_footer_the_keys() {
    let mut app = attached();
    send(&mut app, "go");
    event(&mut app, tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "cargo test"})));
    app.update(Action::Tick(app_now(&app) + Duration::from_secs(12)));
    let s = resized(&mut app, 100, 30);
    let rule = &s.rows[27];
    assert!(rule.starts_with("─ ⠋ Running cargo test  12s"), "{rule}");
    assert!(!rule.contains("esc") && !rule.contains("↑"), "no keys or tokens in the rule");
    assert!(s.last().contains("esc stop"));
}

#[test]
fn reduced_motion_shows_a_still_glyph() {
    let mut app = attached_with_caps(Caps { reduced_motion: true, ..Caps::default() });
    send(&mut app, "go");
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[27].starts_with("─ ◌ thinking"));
    assert!(s.rows[28].contains("type to queue a message for after this turn"));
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
  - `App::phase()` checks, in order: a pending approval on screen → `Waiting`; an interrupt sent and the turn not yet ended → `Stopping`; state `Starting` → `Starting`; a tool `Running` in the current turn → `Tool` (newest); the last item a partial assistant text → `Writing`; state `Running` → `Thinking`; otherwise `Idle`. `turn_started` is set when this client applies a `UserMessage` live and cleared on `TurnCompleted`.
  - `bottom::draw_rule` for `Working`: `─ <spin> <phase text>  <elapsed> ─…`. The phase text is bold Text and the elapsed time Dim; `Waiting` uses `g.pending` and reads `waiting for you` in bold Warn. No tokens and no keys (spec §0.1). With `caps.truecolor` and not reduced motion, a 4-cell band of the phase text is drawn with `Style::fg(Color::Rgb(255,255,255))` (dark) or `Rgb(0,0,0)` (light), with the band at `((tick * 100 ms) % 2000 ms) / 2000 * (len + 4) - 4`. Without colour there is no shimmer.
  - Running tool rows use `g.spin(tick, caps.reduced_motion)` as their gutter.
  - `mod.rs`: the runtime's timer interval is `TICK_FAST` when `app.is_working()` or the switcher shows a running session, and `TICK` otherwise. `tick` increases by one on each fast tick. Between frames ratatui's diffing already limits output to the changed cells (the rule and the running rows).
  - Bell: when `config.bell` is true (`H7_BELL=1` until M5 settings land; read through M5's `config.toml` if merged) and the terminal is unfocused (`FocusLost` already tracked), write `\x07` when a turn ends or an approval arrives.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: working indicator in the status rule with phase, spinner, time, shimmer and reduced motion"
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
/// "Allow Claude to run cargo test?" — the agent's display name, the kind's verb, the subject.
pub fn question(agent: &str, prompt: &ApprovalPrompt, width: usize) -> Vec<Vec<Seg>>;
pub const GUARD_STEPS: usize = 5;
pub const TITLE: &str = "Permission needed";
```

- [ ] **Step 1: Write the failing tests**

```rust
// view.rs
#[test]
fn the_card_asks_one_question_and_lists_its_keys() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "cargo test --workspace"}));
    past_guard(&mut app);
    let s = resized(&mut app, 100, 30);
    let top = s.row_with("Permission needed");
    assert!(s.rows[top].starts_with(" ╭ Permission needed"));
    assert!(s.rows[top + 2].contains("Allow Claude to run cargo test --workspace?"));
    let keys = s.row_with("y allow");
    assert!(s.rows[keys].contains("n deny") && s.rows[keys].contains("v show full input"));
    assert!(s.rows[keys].contains("enter never allows"));
    assert!(!s.has("Waiting for you"), "no pending row while the card is up");
    assert!(app.hints().is_empty(), "the card lists the keys; the footer shows none");
    assert!(s.rows[27].contains("waiting for you"));
}

#[test]
fn during_the_guard_the_keys_are_dim_and_a_bar_fills() {
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
    app.update(Action::Tick(app_now(&app) + Duration::from_millis(400)));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("keys unlock ▰▰▱▱▱"));
    past_guard(&mut app);
    assert!(!render(&app, 100, 30).has("keys unlock"));
}

#[test]
fn an_edit_approval_names_the_file_and_previews_its_diff() {
    let mut app = attached();
    approval(&mut app, "a1", "Edit", ToolKind::Edit,
        json!({"file_path": "/work/project/a.rs", "old_string": "x = 1", "new_string": "x = 2"}));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("Allow Claude to edit a.rs?"));
    assert!(s.has("− x = 1") && s.has("+ x = 2"));
}

#[test]
fn a_long_subject_moves_to_its_own_row() {
    let long = format!("cargo test {}", "--flag ".repeat(20));
    let mut app = attached();
    approval(&mut app, "a1", "Bash", ToolKind::Shell, json!({"command": long}));
    let s = resized(&mut app, 80, 24);
    let q = s.row_with("Allow Claude to run this command?");
    assert!(s.rows[q + 1].contains("cargo test --flag"));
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
    assert!(resized(&mut app, 100, 30).has("✓ You allowed running ls"));
}

#[test]
fn the_card_fits_80x24_and_the_input_stays_visible() {
    let mut app = attached();
    approval(&mut app, "a1", "Edit", ToolKind::Edit,
        json!({"file_path": "a.rs", "old_string": "a\nb\nc\nd\ne\nf\ng\nh\ni", "new_string": "A\nB\nC\nD\nE\nF\nG\nH\nI"}));
    let s = resized(&mut app, 80, 24);
    let top = s.row_with("Permission needed");
    assert!(24 - top <= 8 + 3, "card at most a third, then rule, input, footer");
    assert!(s.rows[22].contains("›"));
}
```

All existing safety tests stay: `y` within the guard does nothing, Enter never approves, `n`/Esc deny, `v` toggles details, and letters typed during the guard go into the input. Only the drawn strings they assert change (`[y] allow` becomes `y allow`).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui::`
Expected: FAIL (the old one-line bar).

- [ ] **Step 3: Implement**
  - `question(agent, prompt, width)`: `Allow ` + agent + ` to ` + verb + ` ` + subject + `?`, the frame words bold Text, the subject from `tools::subject` (code colour for commands, Muted flags) or the path/URL in Code. Verbs by kind: shell `run`, edit `edit`, read `read`, web `fetch`, plugin `call`, other `use <tool>`. When the one-row form is wider than `width`, return two rows: `Allow <agent> to <verb> this command?` / `this file?` / `this page?` / `this tool?`, then the subject alone. The agent is the session backend's display name (`claude` → `Claude`, `codex` → `Codex`, otherwise the name as given).
  - `card_height`: border (2) + blank (1) + question (1-2) + preview (edit: blank + `min(diff rows, 8)`; other: up to 3 summary rows; shell and read: none) + blank (1) + key row (1) + blank (1).
  - `draw_card`: reset the card's cells (no fill), draw a rounded border in Warn with `TITLE` (Warn bold) on the top edge and `1 of N` (Dim) on the right when several are pending. The key row is `y` (Ok bold) ` allow`, `n` (Err bold) ` deny`, `v` (Accent bold) ` show full input` (`hide full input` with `show_full`), words in Text, five spaces apart; `enter never allows` right-aligned in Dim. During the guard all keys and words are Dim and the right edge reads `keys unlock ` + `g.guard_on` × filled + `g.guard_off` × rest in Warn, where filled = `ceil((1 - guard_left / APPROVAL_GUARD) * GUARD_STEPS)`. With `show_full`, `draw_approval_details` still covers the transcript area. Plugin approvals: the question is `Allow plugin <name> these permissions?`, the preview the permission list, and the keys `a approve` / `d deny`.
  - `App::card_rows()` returns `card_height` for the pending prompt, or 0. The layout clamps it (Task 4). The card is `min(width - 2, READ_WIDTH + 3)` wide, from column 1.
  - `App::hints()` returns no hints while a card is up; the rule's phase is `Waiting` (Task 10).
  - Receipts in `transcript.rs`: a *pending* `Approval` item draws nothing while it is the card's prompt; answered, it is `✓ You allowed <verb>ing <subject>` (Ok, `You allowed` bold) or `✗ You denied <verb>ing <subject>` (Err), with `running`, `editing`, `reading`, `fetching`, `calling`, `using <tool>`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass, including every pre-existing approval test.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: approval card that asks one question, coloured keys, a visible guard and receipts"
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
          KillWordBack /*Alt+Backspace*/, HistorySearch /*Ctrl+R*/}
// Shift+Tab (CycleMode) comes with /permissions in Task 15.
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
/// Draws a rounded `line` card (cells reset, no fill) with the rows inside; the selected row
/// has an accent `›` and bold label and detail; returns rows used.
pub fn draw_list(buf: &mut Buffer, area: Rect, title: &[Seg], view: &ListView, theme: &Theme, g: &Glyphs) -> u16;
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
    let entries = [e("/memo"), e("/timeout"), e("/model"), e("/permissions")];
    let order: Vec<&str> = rank(&entries, "mo").iter().map(|(i, _)| entries[*i].label.as_str()).collect();
    assert_eq!(order, ["/model", "/memo", "/timeout", "/permissions"]);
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
    let mut app = attached_with_commands(&[("model", "switch the model", "core"), ("permissions", "choose when Claude asks before acting", "core"), ("notes", "list saved notes", "notes")]);
    type_text(&mut app, "/m");
    let s = resized(&mut app, 100, 30);
    let first = s.row_with("› /model");
    assert!(first < 26 && s.rows[first - 2].contains("╭ Commands"));
    assert!(s.rows[first].contains("switch the model") && s.rows[first].trim_end().ends_with("built-in  │"));
    assert!(s.has("/permissions") && !s.has("/notes"));
    assert!(s.last().ends_with("tab complete   enter run   esc close"));
    assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset), "no popup fill");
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
    - Arg: `ArgKind::Enum(values)` → one entry per value, with `current` from `StatusFacts` (model, permission mode). `Session` → sessions (`id`, `backend · model`, tag = shortened cwd). `Path` → Task 19's walker, or none until then. `String`/`Rest` → a single disabled entry whose detail is the argument's description.
  - Routing while the popup is open: Up/Down move the selection. Tab replaces the token with the selected label plus a space. Enter on a `Commands` completion runs the highlighted command (the selection is explicit intent; a command with a required argument is completed instead). Esc sets `dismissed_for = Some(input)`. All other keys edit the input. With no match there is no popup (Task 14 draws the no-match row).
  - `draw_list`: reset the card's cells (no fill) and draw a rounded border in `rule()` with the title (Muted bold) on the top edge. For each ranked entry up to `max_rows`: `›` (Accent, bold) in the card's column 2 when selected; the label from column 4 with matched indices bold (and Accent when selected), the rest Text (bold when selected); the detail at the column after the widest label + 2, Muted (Text bold when selected), only when `show_detail`; the tag right-aligned 2 columns inside the border, Dim, or `current` in Ok for a `current` entry. With more entries than rows, the bottom border reads `N of M` (Dim). Tags read `built-in` for core commands.
  - `view.rs`: the popup area is `Rect { x: 1, y: rule.y - rows, height: rows, width: min(transcript.width - 2, READ_WIDTH + 3) }`, drawn after the transcript (over it).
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

### Task 14: Exact commands; remove the `//` escape

The M4 rule was: with the `commands` capability, every `/name …` line is a command, an unknown name is an error, and `//text` sends `/text`. The new rule (spec §5.3): a line is a command only when its first word is exactly a registered command; anything else is text, unchanged. `//` is removed everywhere.

**Files:**
- Modify: `crates/h7/src/tui/app.rs` (`parse_command` → `command_of`; `submit`; `complete`; drop the `//` branch), `crates/h7/src/tui/view.rs` (help: remove the `//text` row; popup: the no-match row; rule label), `crates/h7/src/tui/popup.rs` (`Completion::Commands` reports no match), `README.md` (the two `//` paragraphs)
- Test: `app.rs`, `view.rs`; `crates/h7-server/tests/commands.rs` (new, or the M4/M5 command test file if one exists)

**Interfaces:**
- Consumes: `App::commands()` (the listed `CommandInfo`s), `CLIENT_COMMANDS`, `BUILTIN_COMMANDS`, `Effect::{Send, RunCommand}`, Task 13's popup.
- Produces:

```rust
/// `(name, args)` when the first word of `input` is exactly `/` + a registered command
/// (`known`: client built-ins, then the listed commands); otherwise None and the line is text.
pub fn command_of(input: &str, known: &[&str]) -> Option<(String, String)>;
pub const NO_MATCH: &str = "no matching command · enter sends this as a message";
```

- [ ] **Step 1: Write the failing tests**

```rust
// app.rs
#[test]
fn only_registered_commands_are_commands() {
    let known = ["help", "model", "permissions", "notes"];
    assert_eq!(command_of("/notes add x", &known), Some(("notes".into(), "add x".into())));
    assert_eq!(command_of("/usr/bin is missing", &known), None);
    assert_eq!(command_of("/compact", &known), None, "an agent's own command goes to the agent");
    assert_eq!(command_of("//notes", &known), None);
    assert_eq!(command_of("/", &known), None);
    assert_eq!(command_of("/notesx", &known), None);
}

#[test]
fn text_that_only_looks_like_a_command_is_sent_unchanged() {
    let mut app = attached_with_commands(&[("notes", "list saved notes", "notes")]);
    for line in ["/usr/bin is missing", "//notes", "/nope"] {
        type_text(&mut app, line);
        let effects = app.key(plain(KeyCode::Enter));
        assert!(matches!(&effects[..], [Effect::Send { text, .. }] if text == line), "{line}: {effects:?}");
    }
    type_text(&mut app, "/notes");
    let effects = app.key(plain(KeyCode::Enter));
    assert!(matches!(&effects[..], [Effect::RunCommand { name, .. }] if name == "notes"));
}

#[test]
fn before_the_list_arrives_only_built_ins_are_commands() {
    let mut app = attached(); // has the capability, no list yet
    type_text(&mut app, "/notes");
    assert!(matches!(&app.key(plain(KeyCode::Enter))[..], [Effect::Send { .. }]));
    type_text(&mut app, "/help");
    app.key(plain(KeyCode::Enter));
    assert_eq!(*app.mode(), Mode::Help);
}
```

```rust
// view.rs
#[test]
fn a_slash_word_that_matches_nothing_says_enter_sends_it() {
    let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
    type_text(&mut app, "/usr");
    let s = resized(&mut app, 100, 30);
    assert!(s.rows[26].contains(NO_MATCH));
    assert!(!s.rows[27].contains("command"), "the rule says command only for an exact match");
    assert!(s.last().ends_with("enter send   shift+enter new line"));
}

#[test]
fn help_no_longer_mentions_the_double_slash() {
    let mut app = attached();
    app.key(plain(KeyCode::F(1)));
    assert!(!resized(&mut app, 100, 30).has("//text"));
}
```

```rust
// crates/h7-server/tests/commands.rs
#[tokio::test]
async fn text_starting_with_a_slash_reaches_the_backend_verbatim() {
    let server = start_server_with_fake_backend().await;
    let session = server.create_session().await;
    server.send(&session, "/usr/bin is missing").await;
    assert_eq!(server.fake_received(&session).await, ["/usr/bin is missing"]);
}

#[tokio::test]
async fn running_an_unknown_command_is_still_an_error() {
    let server = start_server_with_fake_backend().await;
    let session = server.create_session().await;
    let error = server.run_command(&session, "nope", "").await.unwrap_err();
    assert_eq!(error.code, code::UNKNOWN_COMMAND);
}
```

Delete the M4 tests that pinned the old rule: `parse_command("//notes") == None` with its "sends /text" comment, the `typed(&mut app, "//notes")` send test, the `view.rs` tests that look for the `//text` help row (`"//text  send /text to the agent; an unknown /name is an error"`), and the `app.rs` test that expects `unknown command: /x` in the status line after typing `/x` (an unregistered name is now text, so it is never sent as a command). Keep the `RequestFailed` display for a command that disappears between the list and the run. Use the server's existing test harness names for `start_server_with_fake_backend`, `send`, `fake_received` and `run_command` (the M4/M5 integration tests have them under other names; reuse, do not duplicate).

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 tui:: && cargo test -p h7-server --test commands`
Expected: compile error (`command_of`, `NO_MATCH`), then failures: `/nope` becomes `RunCommand`, `//notes` sends `/notes`. The two server tests should already pass; they pin the server's side of the rule.

- [ ] **Step 3: Implement**
  - `command_of`: split off the first word; it must start with `/` and the rest must be in `known`. Args are the rest, trimmed.
  - `App::submit`: when the server has the `commands` capability, `known` = `CLIENT_COMMANDS` + the names in `self.commands` (which, after M5, include `model` and `permissions`). On a match, `command_input(name, args)` as before. Otherwise the text is sent as it is: delete the `starts_with("//")` branch. Without the capability every input is text, as before.
  - `complete` (Tab without a popup) and the popup's `Commands` completion use the same `known` list. When the first word is `/` + a name prefix that matches nothing in `known`, the popup is not drawn; instead `view.rs` draws one row above the rule (`queued` slot, or the row above it when the queued preview is showing): `NO_MATCH` in Dim with `enter` in Muted bold. `hints()` gives `enter send   shift+enter new line`.
  - The rule's `RuleLabel::Command` is shown only when `command_of` matches (Task 4's test already asserts this).
  - Help: remove the `//text` row and the comment about it; the Commands section lists `/help`, `/model`, `/permissions` and the plugin commands.
  - README: replace the two paragraphs that describe `//` and "an unknown name is an error" with the rule of spec §5.3 ("A line is an H7 command only when its first word is a command H7 knows … anything else, such as `/usr/bin is missing` or an agent's own `/compact`, is sent to the agent unchanged").

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/ crates/h7-server/tests/ README.md
git commit -m "Commands: a line is a command only when its first word is a known command; remove the // escape"
```

---

### Task 15: `/permissions` (M5's `/mode` renamed), the picker, Shift+Tab and the footer mode

**This task builds on M5.** M5 made `/mode` a built-in core command in the server's command table, with one enum argument whose values are the session backend's reported modes (`BackendInfo.modes`: Claude `default, acceptEdits, plan, bypassPermissions`; the fake `default, plan`; Codex none), and `SessionManager::set_mode` to apply it. This task **renames that built-in to `/permissions`** (no alias: `/mode` stops existing), keeps its argument and its backend-reported mode list unchanged, and adds the client side: a picker when it is run without an argument, Shift+Tab to cycle, plain labels, and the mode in the footer. Plugins still cannot change the mode: there is no `h7.*` call for it, and the name is reserved.

**Files:**
- Create: `crates/h7/src/tui/modes.rs` (labels, descriptions, picker entries, `next`)
- Modify: `crates/h7-protocol/src/plugin.rs` (`BUILTIN_COMMANDS = ["help", "model", "permissions"]`), `crates/h7-server/src/commands.rs` (the `mode` built-in becomes `permissions`; description, refusal and notice texts), `crates/h7-plugin/src/api/register.rs` tests (the reserved name), `crates/h7/src/tui/app.rs` (`/permissions` without args opens the picker; `CycleMode`), `crates/h7/src/tui/keys.rs` (Shift+Tab → `CycleMode`; `HELP`), `crates/h7/src/tui/bottom.rs` (footer labels), `crates/h7/src/tui/popup.rs` (picker through `draw_list`), `README.md`
- Test: unit tests in `modes.rs`; `app.rs`, `keys.rs`, `view.rs`; the M5 server tests for `/mode` (renamed); the plugin `register.rs` test

**Interfaces:**
- Consumes: M5 `commands.rs` built-in table, `BackendInfo.modes`, `SessionManager::set_mode`, `SessionInfo.mode`, `CommandInfo.args` (`ArgKind::Enum(values)` per session, from `command.list`/`command.complete`); Task 13's `Entry`/`draw_list`; Task 4's footer.
- Produces:

```rust
// modes.rs
pub struct ModeText { pub label: &'static str, pub description: &'static str, pub danger: bool }
/// Plain words for a backend mode name (spec §5.4 table); unknown names map to themselves.
pub fn describe(name: &str, agent: &str) -> (String, String, bool);
/// The picker's rows in the backend's order, `current` on the active mode.
pub fn entries(modes: &[String], current: Option<&str>, agent: &str) -> Vec<Entry>;
/// The mode after `current` in the backend's order, wrapping.
pub fn next(modes: &[String], current: Option<&str>) -> Option<String>;
pub const NO_MODES: &str = "cannot switch permissions";
// app.rs
pub enum Popup { /* Task 13's */ Permissions { entries: Vec<Entry>, selected: usize } }
```

- [ ] **Step 1: Write the failing tests**

```rust
// modes.rs
#[test]
fn known_modes_get_plain_words_and_bypass_is_dangerous() {
    assert_eq!(describe("default", "Claude"), ("ask first".into(), "asks before every edit and command".into(), false));
    assert_eq!(describe("acceptEdits", "Claude").0, "auto-accept edits");
    assert_eq!(describe("auto", "Claude").1, "Claude decides when to ask");
    assert!(describe("bypassPermissions", "Claude").2);
    assert!(describe("full-access", "Codex").2);
    assert_eq!(describe("yolo", "Claude"), ("yolo".into(), String::new(), false));
}

#[test]
fn the_picker_lists_exactly_the_backend_modes_in_order() {
    let modes: Vec<String> = ["default", "acceptEdits", "plan", "bypassPermissions"].map(String::from).into();
    let e = entries(&modes, Some("default"), "Claude");
    assert_eq!(e.iter().map(|e| e.tag.as_str()).collect::<Vec<_>>(), ["default", "acceptEdits", "plan", "bypassPermissions"]);
    assert!(e[0].current && !e[1].current);
    assert!(!e.iter().any(|e| e.tag == "auto"), "auto only when the backend reports it");
    assert_eq!(next(&modes, Some("bypassPermissions")).as_deref(), Some("default"));
}
```

```rust
// app.rs
#[test]
fn permissions_without_an_argument_opens_the_picker_and_enter_switches_at_once() {
    let mut app = attached_with_permissions(&["default", "acceptEdits", "plan", "bypassPermissions"], "default");
    type_text(&mut app, "/permissions");
    assert!(app.key(plain(KeyCode::Enter)).is_empty(), "the picker opens locally");
    app.key(plain(KeyCode::Down));
    let effects = app.key(plain(KeyCode::Enter));
    assert_eq!(effects, [Effect::RunCommand { session_id: "s1".into(), name: "permissions".into(), args: "acceptEdits".into() }]);
    assert_eq!(*app.mode(), Mode::Normal, "no confirmation step");
}

#[test]
fn permissions_with_an_argument_switches_without_the_picker() {
    let mut app = attached_with_permissions(&["default", "plan"], "default");
    type_text(&mut app, "/permissions plan");
    assert!(matches!(&app.key(plain(KeyCode::Enter))[..], [Effect::RunCommand { args, .. }] if args == "plan"));
}

#[test]
fn shift_tab_cycles_and_a_backend_without_modes_says_so() {
    let mut app = attached_with_permissions(&["default", "plan"], "default");
    assert!(matches!(&app.key(press(KeyCode::BackTab, KeyModifiers::SHIFT))[..], [Effect::RunCommand { args, .. }] if args == "plan"));
    let mut codex = attached_with_permissions(&[], "default");
    assert!(codex.key(press(KeyCode::BackTab, KeyModifiers::SHIFT)).is_empty());
    assert!(codex.status_message().unwrap().contains(NO_MODES));
}

#[test]
fn mode_is_gone() {
    let mut app = attached_with_permissions(&["default", "plan"], "default");
    type_text(&mut app, "/mode plan");
    assert!(matches!(&app.key(plain(KeyCode::Enter))[..], [Effect::Send { .. }]), "no alias: it is plain text");
}
```

```rust
// view.rs
#[test]
fn the_picker_shows_labels_descriptions_names_current_and_bypass_in_red() {
    let mut app = attached_with_permissions(&["default", "acceptEdits", "plan", "bypassPermissions"], "default");
    type_text(&mut app, "/permissions");
    app.key(plain(KeyCode::Enter));
    let s = render_coloured(&mut app, 120, 30);
    assert!(s.has("Permissions · claude"));
    let first = s.row_with("ask first");
    assert!(s.rows[first].contains("asks before every edit and command") && s.rows[first].contains("current"));
    let bypass = s.row_with("bypassPermissions");
    let x = s.rows[bypass].find("bypass").unwrap() as u16;
    assert_eq!(s.buffer[(x, bypass as u16)].fg, theme_for_test().fg(Tone::Err).fg.unwrap());
    assert!(s.last().ends_with("↑↓ choose   enter switch   esc cancel"));
}
```

```rust
// crates/h7-server: rename M5's `/mode` tests (commands.rs / session tests)
#[tokio::test]
async fn permissions_switches_the_mode_and_mode_is_unknown() {
    let (server, session) = fake_session().await;               // fake modes: default, plan
    server.run_command(&session, "permissions", "plan").await.unwrap();
    assert_eq!(server.session_info(&session).await.mode.as_deref(), Some("plan"));
    assert_eq!(server.last_notice(&session).await, "permissions: plan");
    let error = server.run_command(&session, "mode", "plan").await.unwrap_err();
    assert_eq!(error.code, code::UNKNOWN_COMMAND);
}
// crates/h7-protocol
#[test]
fn permissions_is_a_built_in_and_mode_is_not() {
    assert!(BUILTIN_COMMANDS.contains(&"permissions") && !BUILTIN_COMMANDS.contains(&"mode"));
}
// crates/h7-plugin/src/api/register.rs: M5's built-in-name test now tries `h7.command("permissions", f)`
// and `h7.command({ name = "permissions" }, f)`, with the same refusal message as `help` and `model`.
```

`attached_with_permissions(modes, current)` lists the `permissions` command with `args: [ArgSpec { name: "mode", kind: ArgKind::Enum(modes), .. }]` and sets `SessionInfo.mode`. Use the M5 harness names for `fake_session`, `run_command`, `session_info` and `last_notice`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test --workspace`
Expected: compile errors (`modes`, `Popup::Permissions`, `CycleMode`), then the server test fails (`permissions` unknown, `mode` still works).

- [ ] **Step 3: Implement**
  - Protocol: `BUILTIN_COMMANDS: [&str; 3] = ["help", "model", "permissions"]`; update the doc comment ("`model` and `permissions` run in the server").
  - Server `commands.rs`: rename the `mode` entry to `permissions`, description `choose when the agent asks before acting`, argument still `mode: enum = BackendInfo.modes`. The no-argument case stays a notice for non-TUI callers (`permissions: <current> (modes: a, b)`); the TUI never sends it without an argument. Texts: `fake has no mode 'yolo' (modes: default, plan)` stays; `codex cannot switch modes` becomes `codex cannot switch permissions`; the notice recorded on a switch becomes `permissions: <name>`. Grep for `"mode"` in `commands.rs`, `register.rs`, the TUI and README and rename every user-facing occurrence; internal names (`set_mode`, `SessionInfo.mode`, `--permission-mode`) stay.
  - `modes.rs`: the table of spec §5.4. `entries` builds `Entry { label, detail: description, tag: backend name, current, .. }`; `danger` entries are drawn in Err (label, detail and tag). The agent name for `auto`'s description is the backend's display name.
  - `app.rs`: in `command_input`, `name == "permissions"` with empty args opens `Popup::Permissions` from the active session's declared enum values and `SessionInfo.mode` (the selection starts on the current mode), and returns no effect. Up/Down move, Enter returns `Effect::RunCommand { name: "permissions", args: <tag> }` and closes the picker, Esc closes it. `CycleMode` (Shift+Tab, `keys::normal`, BackTab with or without SHIFT): `modes::next` → the same `RunCommand`, or the 5 s message `<backend> cannot switch permissions` when the list is empty.
  - Picker drawing: `draw_list` with the title `Permissions · <backend>` (Muted bold, backend Dim), detail shown, and a note row `switches at once, no confirmation · shift+tab cycles without opening this list` (Dim). Footer hints `↑↓ choose   enter switch   esc cancel`.
  - Footer (Task 4): the label is `modes::describe(SessionInfo.mode)`; `danger` → `permissions: bypass — never asks` in bold Err. Hints while running in a dangerous mode: `esc stop   shift+tab change permissions`.
  - Transcript: the switch notice `permissions: <name>` renders as `· permissions: <label>`; a switch to a dangerous mode renders as the `!` row of spec §4.8 in Err.
  - Help and README: `/permissions` and Shift+Tab; remove `/mode`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/ README.md
git commit -m "Permissions: rename the /mode built-in to /permissions with a picker, shift+tab and the mode always in the footer"
```

---

### Task 16: Session switcher and help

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
    assert!(s.rows[row].contains("▎ ● s1") && s.rows[row].contains("claude · opus") && s.rows[row].contains("idle"));
    assert!(s.has("▎ ○ s2") && s.has("exited"));
    assert!(s.last().ends_with("↑↓ choose   / filter   esc back"));
}

#[test]
fn a_session_waiting_for_approval_says_needs_you() {
    let mut app = attached_with(vec![info_with_pending("s9", "/x", 1)]);
    app.key(ctrl('s'));
    let s = resized(&mut app, 100, 30);
    assert!(s.has("▎ ? s9") && s.has("needs you") && s.has("1 needs you"));
}

#[test]
fn slash_filters_and_single_keys_still_work() {
    let mut app = attached();
    app.key(ctrl('s'));
    app.key(plain(KeyCode::Char('/')));
    type_text(&mut app, "else");
    let s = resized(&mut app, 100, 30);
    assert!(s.has("s0") && s.has("s2") && !s.has("▎ ● s1"));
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
  - `draw_switcher`: a centred card `min(width - 4, 150)` × `min(height - 4, sessions + 7)`, cells reset (no fill) plus a 1-cell cleared margin, with a rounded `line` border. The title is `Sessions · N` (Text bold, count Dim), and the right title is `K need you` (Warn) when any session has pending approvals. Row 2 is the filter: `/ type to filter` (Dim italic) or `/ <query>▍`. Below are list rows built through `draw_list` with custom entries: label `g.bar` (swatch style) + state glyph (spinner frame for running, `?` Warn for pending, `●` Ok idle, `◌` Dim starting, `○` Dim exited) + id; detail `backend · model` padded, then the cwd via `shorten_middle(…, 24)`; tag = state word (`running`, `needs you`, `idle`, `starting`, `exited`) in its state colour. Selection: `›` and bold, no fill. At width ≥ 100 a `│` divides off a right pane with `<id> · last lines`, the last 8 rows of that session's transcript (from `App`'s cached transcripts) or `open to load`, and the session's total tokens and cost. The bottom border reads `enter open   n new   x close`; the footer hints are `↑↓ choose   / filter   esc back`.
  - Keys in the switcher with a filter active: chars edit the filter, Backspace deletes, Esc clears the filter and stays, Up/Down move, Enter opens. Without a filter, today's keys work unchanged, and `/` starts the filter.
  - `draw_help`: groups from `keys::HELP` (renamed sections: Input, Transcript, Sessions, Approval, Browse, Panels), each a bold title followed by rows of `key` (Accent bold, padded, spelled as spec §2.9) and description (Text), in two columns at width ≥ 100, then the commands with their tags (`built-in` or the plugin). No `//text` row (Task 14). The `help_lists_every_*` tests keep passing.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p h7 tui::`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/
git commit -m "TUI: session switcher with identity bars, states, filter and preview; regrouped help"
```

---

### Task 17: M8 panels, toasts and custom items in the new look; optional reasoning items

**Files:**
- Modify: `crates/h7/src/tui/widgets.rs` (`draw_panel` per region, `draw_overlay`, `draw_toasts`), `crates/h7/src/tui/transcript.rs` (`Item::Custom` uses the `◇` gutter; *optional* `Item::Reasoning`), `crates/h7/src/tui/view.rs`
- Optional (owner decision, its own PR `ui/17b-reasoning`): `crates/h7-protocol/src/event.rs` (`AgentEvent::Reasoning { text, partial }`, additive), `crates/h7-server/src/backend/claude*.rs` and `codex*.rs` (emit it from thinking blocks / reasoning summaries), `crates/h7/src/render.rs` (a dim `[thinking] first line`), `EVENT_TYPES` and the hook mask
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
fn overlays_are_unfilled_cards_with_the_shared_list() {
    let s = screen_with_panel(Region::Overlay, picker_panel("pick", "Choose", &["one", "two"]), 100, 30);
    assert!(s.has("pick · Choose"));
    assert!(s.has("› one"));
    assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset));
}

#[test]
fn toasts_stack_top_right_with_a_level_bar() {
    let s = screen_with_toasts(&[("ci", "build passed", NoticeLevel::Info)], 100, 30);
    let row = s.row_with("ci · build passed");
    assert!(s.rows[row].trim_end().ends_with("build passed"));
    assert!(s.rows[row].contains("▏"));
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
  - Overlay: a rounded card, cells reset (no fill), titled `plugin · Title`. `picker` and `list` go through `draw_list`, and the query row is `/ <query>▍`.
  - `progress`: `g.guard_on` × filled + `g.guard_off` × rest over 10 cells + ` NN%`, in Accent; in a 1-cell area, one `g.level` step. `table`: the markdown table style from Task 7 (`render_table` made `pub(super)` there).
  - Toasts: right-aligned in the transcript's top rows, at most 3, each one row with cells reset: `g.thin_bar` in the level tone, then `plugin · text`, cut to 40 % of the width.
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

### Task 18: The Horizon screensaver

Today's screensaver (`hd-current-screensaver-*.svg`, drawn from frames of the real `Animation`) samples its signed-distance scene once per cell and picks an ASCII glyph. Horizon samples the same scene on the braille 2x4 dot grid (spec §8.3, `hd-screensaver-*.svg`). Scene, palette, timing, exit animation and the rule that the key which ends it does nothing else are unchanged.

**Files:**
- Modify: `crates/h7/src/screensaver/logo.rs` (`Px` glyph becomes `char`; `Scene::new` gains a `Grain { Ascii, Braille }`; braille sampling; comet heads; stars), `crates/h7/src/screensaver/mod.rs` (`Animation::new(aspect, grain)`; `print_frame` stays ASCII), `crates/h7/src/tui/mod.rs` (`draw_screensaver` picks `Braille` unless `caps.ascii`; draws the two caption rows), `crates/h7/src/tui/app.rs` (`App::saver_caption(now, clock) -> (String, String)`)
- Test: `logo.rs`, `mod.rs` and `tui/tests.rs`

**Interfaces:**
- Consumes: `Animation`, `Scene`, `palette_at`, `EXIT_TIME`, `exit_progress`; `Caps` (Task 1).
- Produces:

```rust
pub enum Grain { Ascii, Braille }
pub type Px = (char, [u8; 3]);
impl Scene { pub fn new(width: usize, height: usize, aspect: f64, grain: Grain) -> Self; }
impl Animation { pub fn new(aspect: f64, grain: Grain) -> Self; }
/// Rows the scene leaves free at the bottom for the caption.
pub const CAPTION_ROWS: usize = 4;
```

- [ ] **Step 1: Write the failing tests**

```rust
// logo.rs
#[test]
fn braille_frames_use_only_dots_heads_and_stars() {
    let scene = Scene::new(213, 60, 2.0, Grain::Braille);
    let mut frame = Vec::new();
    scene.paint(6.0, &palette_at(12.0), None, &mut frame);
    for (glyph, _) in &frame {
        assert!(*glyph == ' ' || ('\u{2801}'..='\u{28ff}').contains(glyph) || "●·•✦".contains(*glyph), "{glyph:?}");
    }
    assert_eq!(frame.iter().filter(|(g, _)| *g == '●').count(), 2, "two comet heads");
}

#[test]
fn the_letters_stay_cut_out_and_the_caption_rows_stay_free() {
    let scene = Scene::new(213, 60, 2.0, Grain::Braille);
    let mut frame = Vec::new();
    scene.paint(6.0, &palette_at(18.0), None, &mut frame);
    let row = |y: usize| &frame[y * 213..(y + 1) * 213];
    // the H's crossbar row through the middle of the left stem is blank in the stem's cells
    assert!(row(28)[70..76].iter().all(|(g, _)| *g == ' '));
    for y in 60 - CAPTION_ROWS..60 {
        assert!(row(y).iter().all(|(g, _)| *g == ' '), "row {y}");
    }
}

#[test]
fn ascii_grain_is_todays_scene() {
    let a = Scene::new(80, 30, 2.0, Grain::Ascii);
    let mut frame = Vec::new();
    a.paint(0.0, &palette_at(12.0), None, &mut frame);
    assert!(frame.iter().all(|(g, _)| g.is_ascii()));
}
```

```rust
// tui/tests.rs
#[test]
fn the_screensaver_draws_braille_with_a_caption_and_ascii_under_caps() {
    let s = screensaver_screen(Caps::default(), 213, 60, 18.5);
    assert!(s.rows[57].contains("press any key to come back — that key is not typed"));
    assert!(s.rows[56].contains("idle") && s.rows[56].contains("sessions"));
    assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset));
    let ascii = screensaver_screen(Caps { ascii: true, ..Caps::default() }, 80, 24, 18.5);
    assert!(ascii.rows.iter().all(|r| r.is_ascii()));
}
```

The existing screensaver tests in `app.rs` (`idle_time_starts_the_screensaver`, `a_key_leaves_the_screensaver_and_is_consumed`, `no_screensaver_while_an_approval_waits`, …) stay unchanged. `screensaver_screen(caps, w, h, hour)` drives `App` into `Mode::Screensaver` and draws one frame through `draw_screensaver` on a `TestBackend`.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p h7 screensaver tui::tests`
Expected: compile errors (`Grain`, `CAPTION_ROWS`).

- [ ] **Step 3: Implement**
  - `Scene::new(.., Grain::Braille)`: lay the scene out for `height - CAPTION_ROWS` rows. Per cell, sample the 8 dot centres `(col + (dx + 0.5) / 2, row + (dy + 0.5) / 4)`. A dot inside the disc and outside the letters (`sd_letters >= 0.012`, a hair of margin so the cut-out reads clean) becomes a `Fill` sample; a dot in `RING_INNER..=1.0` a `Ring` sample. Store per cell the dot masks and the cell centre.
  - `paint` for braille: a fill cell lights dot `(dx, dy)` when `flow(x, y, t).density * 8.6 > BAYER[dy][dx] + 0.3` with `BAYER = [[0, 4], [6, 2], [1, 5], [7, 3]]`, colour `palette(hue)` scaled by `0.55 + 0.45 * density` (cell means). A ring cell lights its ring dots with today's comet glow and hue. The two comet heads are the ring cells nearest the angles `t * 0.45 mod π` and that plus π, drawn as `●` at full palette colour. Stars as today, glyphs `·`, `•`, `✦` (thresholds 0.5 and 0.92). The exit animation is unchanged except that the final line is `─`.
  - `Px` becomes `(char, [u8; 3])`; `animate`'s diff writer and `print_frame` write chars (`print_frame` always uses `Grain::Ascii`, so `h7 screensaver --print` is unchanged).
  - `draw_screensaver`: `Grain::Braille` unless `caps.ascii`. Then two centred caption rows at `height - 3` and `height - 2`: `HH:MM · idle N min · S sessions, R running` (Dim; `1 session`, no `, 0 running`) and `press any key to come back — that key is not typed` (Muted; ASCII `-`). Without colour both are plain. No cell gets a background.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --workspace`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/screensaver/ crates/h7/src/tui/
git commit -m "Screensaver: the same scene on the braille dot grid, with a caption that says how to leave"
```

---

### Task 19 (optional): @-file mentions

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

### Task 20: ASCII screen test, README and the manual matrix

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
    type_text(app, "/permissions");
    app.key(plain(KeyCode::Enter)); // the picker
    screens.push(render(app, 80, 24));
    app.key(plain(KeyCode::Esc));
    app.key(ctrl('s'));
    screens.push(render(app, 100, 30));
    app.key(plain(KeyCode::Esc));
    screens.push(resized(app, 213, 60));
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
fn without_colour_no_cell_has_a_colour() {
    let mut app = attached();
    for s in every_state(&mut app) {
        for cell in s.buffer.content() {
            assert_eq!(cell.fg, Color::Reset);
            assert_eq!(cell.bg, Color::Reset);
        }
    }
}

#[test]
fn with_colour_no_cell_has_a_background() {
    let mut app = attached();
    for s in every_state_coloured(&mut app) {
        assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset));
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

`render` uses `Theme::for_hour(12.0, true)` (no colour), so the no-colour test runs through the same helper; `every_state_coloured` is the same walk through `render_coloured` (Task 4).

- [ ] **Step 2: Run them.** Run: `cargo test -p h7 tui::view`. Expected: PASS. Any failure means an earlier task drew a non-ASCII glyph or a style outside `Theme`; fix it at the source (use `Glyphs`/`Theme`) in this PR.
- [ ] **Step 3: Rewrite the README section** from spec §§3-11. Include the bottom-stack sketch, the glyph table (Unicode and ASCII), the keys table of spec §11, the approval rules exactly as today (only `y` allows, …), `/permissions` and Shift+Tab, the exact-command rule (no `//`), and the flags and environment variables. Remove the old one-line layout sketch.
- [ ] **Step 4: Manual matrix.** Run `h7` with the fake backend (`H7_ENABLE_FAKE_BACKEND=1` as the existing tests do) and with Claude, and compare against each mockup in `docs/superpowers/specs/ui-mockups/` (`index.html`) on: Windows Terminal (PowerShell), legacy conhost (ASCII expected), macOS Terminal and iTerm2, a Linux terminal (GNOME Terminal or kitty), and tmux. Each at 80x24, 100x30 and full screen on a 1920x1080 display (about 213x60), dark and light, plus `--no-color` and `H7_REDUCED_MOTION=1`; let the screensaver start once in each. Note every difference in the PR description and fix any that is not a font difference.
- [ ] **Step 5: Commit**

```bash
git add crates/h7/src/tui/view.rs README.md
git commit -m "TUI: ASCII and no-colour screen sweeps; README for the new interactive UI"
```

---

## Done when

- Every `hd-*` mockup in `docs/superpowers/specs/ui-mockups/` can be reproduced with the fake backend at its size, apart from font rendering; `hd-current-screensaver-*` matches today's screensaver before Task 18 and `hd-screensaver-*` after it.
- No drawn cell has a background colour, in any state, with or without colour.
- `/mode` and `//text` are gone from the code, the help and the README; `/permissions` lists the backend's modes and switches at once.
- The approval safety tests pass unchanged apart from drawn strings.
- The theme contrast test covers every text tone on both reference backgrounds at every hour, in dark and light.
- The ASCII and no-colour sweeps pass.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass on Linux, Windows and macOS CI.
- README describes the new UI.

## Self-review notes

- Spec coverage: §0 (revision 2) → T2 (one background), T4/T5/T6/T10/T11 (cuts), T14, T15, T18; §3 layout → T4, T5 (bottom anchoring, reading width in T3); §4.1-4.3, 4.8, 4.12 → T5; §4.4 → T17 (optional); §4.5 → T6; §4.6 → T8; §4.7 → T11; §4.9 → T7; §4.10-4.11 → T9; §5.1 → T12; §5.2 → T13, T19; §5.3 → T14; §5.4 → T15; §6 → T4, T15; §7 → T10; §8.1-8.2 → T16; §8.3 → T18; §9 → T2; §10 → T1, T20; §11 → T9, T12, T15; §12 → T17; §13 → Global Constraints and T20.
- `/permissions` is M5's `/mode` built-in renamed (T15), using M5's backend-reported `BackendInfo.modes` unchanged; there is no alias, and plugins still cannot change the mode.
- Names used across tasks: `Caps`, `Glyphs::{for_caps, spin}`, `Tone`, `Variant`, `TEXT_TONES`, `REFERENCE_BG`, `Theme::{new, fg, rule, swatch, token}`, `Row`, `Seg`, `READ_WIDTH`, `draw_row`, `content_width`, `Bottom`, `Layout::{rule, card, queued, footer}`, `RuleLabel`, `Hint`, `MAX_HINTS`, `Phase`, `Expansion`, `Output`, `FileDiff`, `Entry`, `ListView`, `draw_list`, `Completion`, `command_of`, `NO_MATCH`, `modes::{describe, entries, next}`, `Grain`, `CAPTION_ROWS`. Each is introduced in exactly one task's *Produces*.
