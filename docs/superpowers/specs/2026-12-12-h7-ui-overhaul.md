# H7 — UI overhaul ("Horizon")

> Superseded where they disagree by `docs/design/2026-12-13-tui-look.md`:
> no footer, no session card, no time or cost, empty header and status line
> slots. The README describes the UI as it is.

Status: proposal, revision 2. Builds on the M8 UI API
(`docs/superpowers/plans/2026-12-12-m8-ui-api.md`, branch `m8-plan`) and on
M5's built-in commands and backend mode lists (branch `m5-plan`). It must be
implemented after M8 merges. The four rules of
`2026-12-12-h7-simple-architecture.md` §2 are binding here too. Mockups are in
`ui-mockups/` (open `ui-mockups/index.html`), and the plan is
`docs/superpowers/plans/2026-12-12-ui-overhaul.md`.

## 0. Revision 2: what the owner asked for and what changed

The owner liked the design overall and asked for six things: two screens
were a little crowded; render for a 1920x1080 screen; use finer
Unicode for symbols and lines; no text on a different background colour;
make it super intuitive; and add a built-in `/permissions` picker. Later
requests in the same round: no `/mode` alias, no `//text` escape, and a
Horizon version of the idle screensaver. This revision does all of that:

| Change | Where |
|---|---|
| **One background.** No tinted band behind user turns or the input, no full-row diff tints, no key chips, no popup or selection fills. Emphasis is foreground colour, weight, a gutter bar and spacing. | §2, §4.2, §4.6, §4.7, §5, §9 |
| **Less crowded.** The working screen and the approval screen were the most crowded; §0.1 lists everything cut and why. | §0.1 |
| **Finer glyphs.** Rounded corners, light lines, eighth-block bars, braille spinner and screensaver, `⋯`, `▰▱`. One table, every glyph with an ASCII fallback. | §10 |
| **Intuitive.** Every screen says what is happening and what can be pressed. Plain words where a symbol is ambiguous. The approval card asks one question in a sentence. The first-run screen shows three starter hints. One spelling for every key. | §2.9, §4.7, §4.12, §6 |
| **`/permissions`.** A built-in picker of the backend's permission modes, switching at once. The mode is always in the footer; bypass is in the error colour. Replaces M5's `/mode` (renamed, no alias). | §5.4, §6 |
| **Commands are exact.** A line is a command only when its first word is exactly a registered command; anything else goes to the agent as text. The `//` escape is removed. | §5.3 |
| **1920x1080 mockups**, cell-accurate SVG at 213x60 cells, plus 80x24 and ASCII. | §16 |
| **Screensaver.** Today's screensaver rendered from the real code, and a Horizon version on the braille dot grid. | §8.3 |

### 0.1 What was removed to make room, and why

The two most crowded screens in revision 1 were **working** (old mockup 02)
and **approval** (old 04). The footer was crowded on every screen.

Working screen:

- **Token counts left the status rule** (`↑2.1k ↓340`). They change many
  times a second and nobody acts on them mid-turn. Session totals are in
  the switcher's preview pane.
- **`esc to interrupt` left the rule.** Keys are listed in one place, the
  footer (§6). The rule says only what is happening: spinner, phase, time.
- **The "queues behind turn 3" rule label is gone.** The input's placeholder
  says it in plain words while a turn runs ("type to queue a message for
  after this turn") and the queued preview shows what was queued.
- **The exploring group folds to one row** (`✓ Explored 3 files, 2
  searches`). The file names are one Ctrl+O away.
- **A successful shell call shows one child row** (the last output line),
  not three. Failures still show their reason row, never folded.
- **Turn numbers left every user turn.** They show only on the sticky prompt
  row (`turn 3 · pinned`) where they help you find your place.

Approval screen:

- **The pending row in the transcript is gone** while the card is up. The
  card is the only place that asks; once answered, a receipt row is added.
- **The footer hints are hidden while the card is up.** The card lists its
  own keys; showing them twice was noise.
- **The kind title is gone** ("Allow shell"). The card's title is
  "Permission needed" and the body is one sentence that names the agent, the
  action and the subject: "Allow Claude to run `cargo test --workspace`?".

Footer (every screen):

- **At most three hints**, chosen by state (§6). Revision 1 showed up to
  four plus facts.
- **The session id left the footer.** It is in the switcher and the session
  card.
- **Tokens and cost left the footer.** Token totals are in the switcher's
  preview pane. The cost is shown nowhere (owner, after trying it: no time
  or cost under each message).
- **Plugin status segments stay**, but drop first when space runs short.

Durations: shown right-aligned only for shell, web and plugin calls that took
1 s or more, and for running calls. Reads, searches and edits never show one;
they are almost always instant, and the column of `0.1s` was clutter.

## 1. Goal

Make the interactive UI feel as good as the best terminal coding agents while
keeping its own identity. H7's look takes ideas from four reference UIs
(Claude Code, Codex CLI, pi and jcode), but no names, logos, wordmarks, art,
brand colours or verbatim wording. Section 14 credits each decision to the
reference that inspired it.

Nothing about state changes. This is a view and input overhaul. The server
still owns all state (rule 1), the transcript is still built from the shared
event language (rule 2), and plugins still only add to the UI (M8). The two
exceptions are small and named: M5's `/mode` built-in is renamed
`/permissions` (§5.4), and the M4 `//` escape is removed (§5.3).

## 2. Principles

1. **The conversation owns the screen.** There is no header bar and no
   permanent chrome above the transcript. There is one rounded *session card*
   where a transcript starts, and the bottom stack is three rows at rest:
   rule, input, footer.
2. **One grammar for every transcript item.** Each item has a 1-column inset,
   then a 2-column gutter holding one glyph that carries the item's state,
   then the content. A child line hangs off a dim `╰`. Running items speak in
   the present participle ("Running", "Editing") and switch to the past tense
   when they finish ("Ran", "Edited"). Together, the glyph and the tense show
   the state without a badge.
3. **One background.** H7 never paints a cell's background. Every cell is on
   the terminal's own background, so there is exactly one surface to read
   against. Emphasis comes from foreground colour, weight (bold), underline,
   a thin gutter bar (`▎` in the accent, add or remove colour) and spacing.
   Overlays and cards may draw a border, and they clear the cells they cover
   to the terminal background, but they never fill with a different colour.
4. **Colour means something or it is not there.** Text uses the terminal's
   own foreground, and secondary text uses two greys. Green, amber and red
   are kept for ok/slow/failed and added/removed. One *accent* marks active
   controls, and it follows the time of day (§9). Every state that colour
   shows is also shown by a glyph or a word, so `--no-color` and colour-blind
   users lose nothing.
5. **Airy down, calm across.** One blank row between every transcript item.
   A tool call takes one row; detail is one key away. On wide terminals the
   transcript reads in a column of at most 120 cells (§3), so the eye does
   not travel across 213 columns.
6. **The layout never jumps.** The working indicator lives in the rule that
   is always above the input, so nothing moves when a turn starts or ends.
   Popups draw over the transcript and do not push it.
7. **The UI teaches itself.** The footer shows at most three hints, chosen by
   state, and always says what the next Esc and Enter will do. Keys are
   listed in one place on screen at a time: the footer, or the card or
   overlay that owns the keys.
8. **Calm voice.** Phases are plain words ("thinking", "writing", "Running
   cargo test"). There is no whimsical vocabulary and no emoji. Every glyph
   has an ASCII fallback (§10).
9. **Plain words beat symbols.** Where a symbol could be misread, say it:
   "needs you" not a lone `?`, "permissions: ask first" not `default`,
   "keys unlock" not a bare bar, "built-in" not "core". One spelling for
   every key everywhere: lower case, `+` between modifiers, `enter`, `esc`,
   `tab`, `shift+tab`, `ctrl+o`, `f1`, `↑↓`.
10. **Safety beats speed.** Approvals keep every M2 rule: only `y` allows,
   `n`/Esc deny, `v` shows details, Enter never allows, and a 1 s guard
   follows typing. The guard is *visible*.

## 3. Screen layout

H7 stays a full-screen (alternate-screen) application. The references favour
writing into native scrollback. That does not fit H7: the session switcher,
the M8 sidebar and overlay panels, and the screensaver all need the whole
screen, and the transcript can be rebuilt at any time from the server
(rule 1). H7 takes the *feel* of an inline UI instead: no header, a
transcript that reads like a log, and a bottom stack that stays small.

From top to bottom (the mockups use 213x60, 80x24 and ASCII 80x24):

```
┌ transcript ──────────────────────────────────────────┬ sidebar (M8) ┐
│ [sticky prompt row when the turn's prompt scrolled]  │ │ plugin·Title│
│ session card (once, at the very top of a transcript) │ │             │
│ items, one blank row between them …                  │ │             │
│ (a short transcript sits at the bottom, by the rule) │ │             │
├ bottom panels (M8) ──────────────────────────────────┤ │             │
├ approval card / popup (only while one is up) ────────┴─┴─────────────┤
├ queued preview (0-2 rows: messages waiting behind the turn)          │
├ status rule  ── ⠹ Running cargo test  1m 12s ────────────────────────┤
│ › input, 1-8 rows                                                    │
└ footer: state, agent, permissions left; at most 3 hints right ───────┘
```

- **Transcript** rows start at column 1 (a 1-column inset), with the gutter
  at columns 1-2 and content from column 3. Content wraps at
  `min(width - 4, 120)` cells (`READ_WIDTH = 120`), and right-aligned meta
  (durations, `turn 3 · pinned`) ends at that column, not at the screen edge.
  A transcript shorter than its area **sits at the bottom**, against the
  rule, so the newest row is always next to the input, as in a terminal's
  own scrollback. A long one shows its tail, as today.
- **Status rule**: one row, always present, `─` in the `line` colour. It
  carries the working indicator (§7), the scroll position ("↓ 42 lines
  below"), the input mode label (`command`, `history`) and the input's
  overflow ("↑ 3 more"). This idea comes from pi, where the spinner sits in
  the editor's border.
- **Input**: 1-8 rows, no background. The prompt is `›` in the accent at
  column 1, and the text starts at column 3, the transcript's content column.
  A sent message lands in the transcript with an accent bar in the same
  column.
- **Footer**: one row, no background (§6).
- **Popups** (slash commands, completion, the permissions picker, history
  search) are rounded cards drawn over the bottom of the transcript, directly
  above the rule, as wide as the reading column (`READ_WIDTH + 3`), so they
  never move it.
- **Overlays** (switcher, help, M8 overlays) are centred rounded cards over
  everything. They clear a 1-cell margin around themselves so the transcript
  behind does not touch their border.
- **Toasts** (M8) stack at the top right of the transcript area.

Sizes: everything works at 80x24 and scales up. Below 100 columns the switcher
drops its preview pane and the footer drops the word "permissions:" (the mode
stays). Below 80 columns the sidebar is hidden (M8's `SIDEBAR_MIN_COLUMNS`)
and slash-command descriptions are hidden below 60. The existing floor stays:
under 40x8 the UI shows only `terminal too small`.

## 4. Transcript items

### 4.1 Grammar

```
 ◆ assistant prose, wrapped with a hanging indent of 3

 ✓ Ran cargo test --workspace                                     4.2s
   ╰ test result: ok. 214 passed; 0 failed
```

Column 0 is the inset. The glyph sits in column 1, column 2 is a space, and
content starts at column 3. A child row starts `╰ ` at column 3. Its own
continuation rows are indented to column 5, and the next sibling child starts
at column 5 with no elbow (one elbow per group). Right-aligned meta sits in
the last columns of the reading column on the row's first line and is cut
first when the row is too narrow. The content is never cut to make room for
it.

Blank rows: **exactly one between every two items**, whatever their kinds,
and none inside an item. (Revision 1 packed consecutive tool rows; at
1920x1080 the extra rows are free and the rhythm is easier to scan.)

### 4.2 User turn

```
 ▎ fix the flaky test in crates/h7-server/tests/plugin_host.rs
 ▎ and explain why it flaked
```

An accent `▎` (left quarter block) in the gutter on every row of the turn,
and the text in the normal foreground. No background band, no padding rows.
The bar is a thin vertical line that runs the height of the turn, so a
multi-line prompt reads as one block. The turn number from
`UserMessage.turn` is kept on the item and shown only on the sticky prompt
(§4.11).

### 4.3 Assistant text

The first row of an assistant block gets `◆` in the accent colour, and later
rows hang under the text. The text is rendered markdown (§4.9). While it
streams, only complete lines are rendered as markdown. The partial last line
shows as plain text with a `▍` cursor in the accent at its end, so
half-written markdown never flickers.

### 4.4 Thinking

This needs `AgentEvent::Reasoning { text, partial }`, an additive protocol
change in plan Task 17 (optional, owner decision). An older client reads it
as `Unknown`. It renders as `∴ thinking` in dim italic, collapsed to its
first line (or its bold title when the reasoning starts with one), and
expands like any item (§4.10). Until the event exists, the rule's "thinking"
phase covers the gap.

### 4.5 Tool calls

One row per call:

```
 ⠹ Running cargo test --workspace                                 14s

 ✓ Read src/tui/view.rs

 ✗ Ran cargo build                                                6.2s
   ╰ error[E0308]: mismatched types

 ✓ Edited crates/h7/src/tui/theme.rs  +18 −4
```

The gutter glyph is the state: a braille spinner while running (accent), `✓`
done (`ok`), `✗` failed (`err`), `■` interrupted (dim). The verb is bold and
comes from the kind:

| Kind | Running | Done | Subject | Child row when collapsed |
|---|---|---|---|---|
| read | Reading | Read | path (relative to the session cwd) | none |
| search | Searching | Searched | `"pattern"` in path | match count |
| shell | Running | Ran | the command: first word bold, flags muted | last output line |
| edit | Editing | Edited | path, then `+A −R` in add/remove colours | diff preview (§4.6) |
| web | Fetching | Fetched | URL shortened `host/…/tail` | first line |
| plugin | Calling | Called | `plugin.tool` + summary | first line |
| other | (name) | (name) | summary | first line |

- **Previews**: output rows are drawn in `fg.muted` so they sit behind
  prose. When a collapsed item hides rows, its last child row ends with a
  dim `   ⋯ 37 more lines`; the footer's `ctrl+o show details` names the
  key. (Diffs, which can hide many rows, keep their own
  `⋯ N more changed lines   ctrl+o shows them` row, §4.6.)
- **Exploring**: consecutive finished read/search calls in the same turn,
  with no prose between them, fold into **one row**:
  `✓ Explored 4 files, 1 search`. Ctrl+O (or Enter in browse mode) shows
  each call. This is Codex's idea, folded further.
- **Failure reason**: a failed call gets one child row with the *reason*,
  not the first line of stderr. It is pulled out by a small parser that knows
  the common shapes (`error[E…]:`, `error:`, `fatal:`, `panicked at`, Python
  `…Error:`, errno codes `[ENOENT]`, and falls back to `exit N`). Errors are
  never collapsed away: the reason row always shows. This combines jcode's
  parser with Claude Code's lesson.
- **Duration**: right-aligned only for shell, web and plugin calls that took
  1 s or more, for running calls, and only for calls this client saw live
  (events carry no timestamps, so a replay shows none). It is dim under
  10 s, `warn` from 10 to 60 s and `err` at 60 s or more (jcode).
- **Output storage**: the item keeps the result's text, capped at 400 rows
  or 32 KiB. The rest is dropped with a "⋯ output cut at 400 lines" row. The
  server log is not affected.

### 4.6 Diffs

An edit item renders its diff under the header as soon as the call arrives:
pi computes the preview from the input, before the tool runs.

```
 ✓ Edited crates/h7/src/tui/theme.rs  +3 −1
       41   const DIM: f64 = 0.7;
       42 − const MIN_CONTRAST: f64 = 4.5;
       42 + const MIN_CONTRAST: f64 = 4.6;
       43 + /// What a colour too dark to read is blended towards.
          ⋮
```

- Sources: Claude `Edit`/`MultiEdit` (`old_string`/`new_string`), `Write`
  (everything added), and Codex `apply_patch` (a unified patch). A small
  in-house line diff (LCS) turns old/new into hunks with 2 context rows.
- **No row tints.** A removed row draws its `−` sign *and its text* in
  `fg.del`; an added row its `+` and text in `fg.add`. Context rows are
  `fg.muted`. Line numbers are a right-aligned `fg.dim` column when the
  source gives them (patch headers, structured results); otherwise only the
  sign shows.
- **Word emphasis**: when a hunk replaces exactly one row with one row, the
  changed words are **bold and underlined** in the row's colour (word diff
  from pi; emphasis by weight instead of the references' background tint).
- Hunks are separated by a dim `⋮` in the number column. A collapsed diff
  shows its first 8 rows and then `⋯ N more changed lines   ctrl+o shows
  them`. Expanded, it shows everything, and a long diff keeps its first and
  last halves around `⋮ N more`.
- Several files: `✓ Edited 2 files  +41 −3`, with a child row
  `╰ path  +a −r` for each file and that file's hunks under it. Files after
  the first are folded to their child row (`⋯ folded`) until expanded.
- Without colour, the signs, `⋮` and underline carry everything.

### 4.7 Approvals

There are two surfaces, and both keep the M2 safety rules.

**Approval card (live).** It is docked directly above the status rule, as
wide as the reading column, with the input still visible and editable below
it:

```
 ╭ Permission needed ───────────────────────────────────────── 1 of 2 ╮
 │                                                                     │
 │  Allow Claude to run cargo test --workspace --no-fail-fast?         │
 │                                                                     │
 │  y allow     n deny     v show full input         enter never allows│
 ╰─────────────────────────────────────────────────────────────────────╯
```

- **One sentence.** "Allow ⟨Agent⟩ to ⟨verb⟩ ⟨subject⟩?" in bold, where the
  agent is the backend's display name (Claude, Codex), the verb comes from
  the kind (`run`, `edit`, `read`, `fetch`, `call`; for `other`, `use
  ⟨tool⟩`) and the subject is the command (code colour, flags muted), the
  path or the URL. When the subject does not fit on the sentence's row, the
  sentence ends at the verb plus "this command?" / "this file?" and the
  subject goes on the next row.
- **Preview** for edits: the diff, at most 8 rows (§4.6), under the
  sentence. Anything else: up to 3 summary lines. `v` replaces the
  transcript area with the full input, pretty-printed (today's behaviour),
  and the key row says `v hide full input`.
- **Keys as coloured letters, not chips**: `y` bold in `ok`, `n` bold in
  `err`, `v` bold in the accent, each followed by its word in the normal
  foreground. `enter never allows` is right-aligned in `fg.dim`.
- **The guard is visible**: for 1 s after typing, the three keys and words
  are `fg.dim` and the right edge reads `keys unlock ▰▰▱▱▱` in `warn`, the
  bar filling as the guard runs out. A user knows why `y` did nothing.
- The border and title are `warn`; `1 of N` (dim) shows when several are
  pending, and the card shows the oldest.
- While the card is up the footer shows no hints, and the rule's phase is
  `? waiting for you` (§7).
- Height: 4 rows plus the preview, at most a third of the screen. At 80x24 it
  is 6-8 rows.
- Plugin approvals (M5/M8) use the same card: "Allow plugin ⟨name⟩ these
  permissions?" with the list as the preview and keys `a approve`, `d deny`.

**Receipt (transcript).** Once an approval is answered it becomes one row:
`✓ You allowed running cargo test --workspace` (`ok`, "You allowed" bold)
or `✗ You denied running rm -rf target` (`err`). While the card is up there
is no pending row (§0.1).

The wording is H7's own. The structure (title, preview, keyed choices,
receipt) is shared by Claude Code and Codex. Labelled keys come from jcode.

### 4.8 Errors, notices, exits, turn ends

| Item | Look |
|---|---|
| Backend error / failed turn | `✗ ` + message in `err`, first row bold, never collapsed |
| Notice info | `· text` in `fg.dim` |
| Notice warn | `! text` in `warn` |
| Notice error | `✗ text` in `err` |
| Permission mode switched | `· permissions: auto-accept edits`; to bypass: `! Permissions are now bypass: Claude runs every tool without asking. /permissions changes it.` in `err`, first clause bold |
| Context attached (M5) | `+ context · 1.2k chars` dim, expandable |
| Relay (M5) | `↪ from 9f8e7d · first line` dim, expandable |
| Custom (M8) | `◇` gutter, then the plugin's stored lines with tokens mapped (§12) |
| Interrupted | `■ interrupted` dim |
| Exited | a dim rule `── session exited (code 1) ──` |
| Turn end | nothing: a turn ends without a row of time, tools or cost (removed after the owner tried it) |

### 4.9 Markdown

This is a small renderer of our own (no new dependency). It works on
complete lines and maps each element to the theme:

- Headings: bold. H1 and H2 also use the accent and drop their `#`. H3 and
  deeper are bold with the `#`s dim (pi/Codex).
- `**bold**`, `*italic*`, ~~strike~~ map to the matching modifiers.
  `` `inline code` `` is drawn in `code` with no backticks and no background
  (Claude Code/Codex).
- Lists: bullets become a dim `•`, numbers stay as written and nested lists
  indent by 2.
- Block quotes get a dim `▏ ` bar and muted text. A rule is a dim `─` row of
  at most 80 columns.
- Fenced code is an open frame, `╭─ rust` (language dim), then `│ ` before
  each row, then `╰─`. There is no right border and no fill, so copying stays
  clean. Contents get a *lexical tint* that needs no grammar: strings in
  `ok`, comments in `fg.dim` italic, numbers in `warn`, everything else
  default. While the fence is still streaming its header reads
  `╭─ rust  streaming`. The frame comes from jcode.
- Tables: drawn with `│` and `─┼─` in `line` when they fit the width.
  Otherwise each row prints as `key: value` lines (Codex).
- Links: text in accent, underlined, with the URL dim after it when it
  differs.

### 4.10 Expanding and collapsing

- `Ctrl+O` toggles *all* collapsible items between collapsed and expanded.
- **Browse mode**: `Ctrl+↑` selects the newest collapsible item (tool,
  thinking, context, relay, custom). The selected item shows an
  accent `›` in column 0 (the inset), left of its state glyph, and its first
  row turns bold. No fill. `↑`/`↓` move, `Enter` or `Space` toggles that one
  item, `Esc` returns to the input, and any typing returns to the input and
  types. This answers the "per-item expand" complaint about Claude Code
  without adding a pager.

### 4.11 Scrolling

- PageUp/PageDown, the mouse wheel, End and Ctrl+End keep their meaning.
- While scrolled up, the rule shows `↓ 42 lines below` and the footer hint
  `end jump to latest` (jcode/pi).
- **Sticky prompt**: when the user prompt of the turn at the top of the view
  has scrolled out, its first row stays pinned on row 0 with its accent bar,
  and `turn 3 · pinned` (dim) right-aligned, so you always know which turn
  you are reading (jcode).
- `Alt+↑` and `Alt+↓` jump to the previous or next user prompt.

### 4.12 Session card and the first-run screen

A session card is drawn once, at the very top of a transcript. It is the only
boxed element in the transcript (Claude Code/Codex), one row inside a
rounded `line` border, at most 64 columns:

```
 ╭──────────────────────────────────────────────────────────────╮
 │ H7  0.5.0   claude · opus                     ~/workspaces/h7 │
 ╰──────────────────────────────────────────────────────────────╯
```

`H7` is bold, with the H in the hour palette's first stop and the 7 in its
second (the screensaver's colours, in two cells, with no art). The key hints
of revision 1 left the card: the footer carries them.

**First run / no session.** The card is centred in the transcript area and
says, in this order: the mark and version; what typing does and where
("Type a message below to start a session in ~/workspaces/h7"); the agent
and permissions that session will get; and **three starter hints**:

```
   Three things to try

   ›  explain how this repository is organised     just ask
   /  commands                                     /model, /permissions, /help
   f1 every key                                    ctrl+s switches sessions
```

The hint keys are in the accent, the words in the normal foreground, the
notes dim. The example question is a fixed string; it is not sent unless
typed.

## 5. Input editor

### 5.1 Prompt and keys

- **Prompt**: `›` in the accent at column 1, text from column 3. No
  background. A dim italic placeholder shows on an empty input and says what
  Enter will do: `ask anything, or type / for commands` (idle), `type to
  queue a message for after this turn` (a turn is running), `type a message
  to start a session here` (no session).
- **Keys** (unchanged where they exist): Enter sends; Shift+Enter, Alt+Enter
  and Ctrl+J insert a newline. Up and Down walk history when the cursor is on
  the first or last row. Ctrl+←/→ move by word. Readline keys are added:
  Ctrl+A/E go to the start/end of the line, Ctrl+U/K delete to the line's
  start/end, Alt+Backspace deletes a word back, and Alt+B/F move by word.
  **Ctrl+W keeps its meaning** (close the session); only Alt+Backspace
  deletes a word. This avoids pi's mistake of one key doing several things.
- **Keyboard protocol**: where the terminal supports it (kitty/CSI-u,
  detected with crossterm's `supports_keyboard_enhancement`), H7 pushes
  `DISAMBIGUATE_ESCAPE_CODES` so Shift+Enter works without any setup. It is
  popped on exit and skipped on Windows, where crossterm does not support it.
- **History search**: Ctrl+R opens `history › query` in the rule. The input
  previews the newest match, Ctrl+R again moves to older matches, Enter puts
  the match in the input (it does not send), and Esc restores the draft.
- **Paste**: a paste of more than 5 lines or 1000 characters is stored aside
  and shown as an atomic token `[paste 1 · 120 lines]`. Backspace deletes
  the whole token, and the full text is sent in its place (Claude Code/pi).
- **Queued preview**: messages this client sent that are still waiting show
  above the rule, up to 2 rows, as `↳ queued · bump the changelog` (dim),
  with `+N more` after that (pi/jcode). A row disappears when its
  `UserMessage` arrives.

### 5.2 Slash popup

```
 ╭ Commands ───────────────────────────────────────────────────────────╮
 │                                                                      │
 │ › /model        switch the model                           built-in  │
 │   /memo         save a note for this project                  notes  │
 │   /permissions  choose when Claude asks before acting      built-in  │
 │                                                                      │
 ╰──────────────────────────────────────────────────────────────────────╯
```

It opens as soon as the input is `/` plus a name prefix. It is a rounded
`line`-bordered card with no fill. The selected row has an accent `›` and
its label and description in bold; other rows have the label in the normal
foreground and the description in `fg.muted`. Matched letters are bold (and
accent on the selected row). The source is right-aligned dim: `built-in` or
the plugin's name. Descriptions hide under 60 columns. At most 6 rows show;
when more match, the bottom border reads `3 of 14`. ↑/↓ move, Tab completes
(adding a trailing space), Enter runs the highlighted command, and Esc
closes the popup until the input changes. Footer while open:
`tab complete   enter run   esc close`.

**No match.** When the first word is `/` plus a name that matches no
registered command, the popup is replaced by one dim row above the rule:
`no matching command · enter sends this as a message`. Footer:
`enter send   shift+enter new line`.

- **Argument completion** (M5 declared args): after `/name ` the same popup
  lists the current argument's values. An `enum` shows its values with
  `current` (in `ok`) on the active one, a `session` shows sessions as
  `id  backend · model  cwd`, and a `path` shows entries under the session
  cwd. `rest` and `string` show the argument's description as a dim hint row
  only.
- **@-mentions** (optional, plan Task 19): `@` followed by a prefix opens the
  popup with paths fuzzy-matched under the session cwd. The walk is capped at
  20 000 entries and skips `.git`, `target`, `node_modules` and dot
  directories. Picking an entry inserts the plain relative path. Agents read
  `@path` natively, so H7 sends only text.

### 5.3 What is a command

A sent line is a command **only when its first word is exactly `/` plus the
name of a registered command**: a client built-in (`/help`), a server
built-in (`/model`, `/permissions`) or a plugin command from
`command.list`. Anything else, including `/usr/bin is missing`, `/compact`
(an agent's own command) or `/`, is sent to the agent as plain text,
unchanged. There is no `//` escape any more; it came in M4 and is removed
(plan Task 14). The rule's left label reads `command` (accent) exactly when
Enter will run a command, so the user can see which way a line will go
before sending it. Until the server's command list has arrived, only the
built-ins are commands. With plugins disabled on the server
(`H7_DISABLE_PLUGINS=1`), only `/help` is.

### 5.4 `/permissions`

`/permissions` is a built-in core command, like `/model`. It is M5's `/mode`
built-in renamed: **there is no `/mode` and no alias**. The server's command
table lists `permissions` (a plugin cannot register, shadow or bind it), and
its argument is an enum of the session backend's reported modes
(`BackendInfo.modes`).

- **`/permissions` with no argument opens the picker**, the shared list
  docked above the rule (§5.2's card), titled `Permissions · claude`:

  ```
  ╭ Permissions · claude ────────────────────────────────────────────────╮
  │                                                                       │
  │   ask first           asks before every edit and command   default   current
  │ › auto-accept edits   edits files without asking, asks …   acceptEdits
  │   plan only           reads and plans, changes nothing     plan       │
  │   auto                Claude decides when to ask           auto       │
  │   bypass              never asks, runs every tool          bypassPermissions
  │                                                                       │
  │   switches at once, no confirmation · shift+tab cycles without …      │
  ╰───────────────────────────────────────────────────────────────────────╯
  ```

  Each row: a plain label, what the mode does, and the backend's own name
  (dim). The active mode says `current` in `ok`. The bypass row (label,
  description and name) is in `err`. Footer: `↑↓ choose   enter switch
  esc cancel`.
- **Enter switches immediately**: the client sends
  `command.run { name: "permissions", args: <backend name> }`. There is no
  extra confirmation, also not for bypass. The switch is recorded as a
  notice (§4.8), and the footer changes at once.
- **`/permissions <name>`** switches without the picker; Tab completes the
  names. **Shift+Tab** cycles to the next mode in the backend's order,
  without the picker.
- **Rows come from the backend.** The picker lists exactly the modes the
  session's backend reports, in its order. `auto` appears only when the
  backend reports it. Known names get plain labels and descriptions from a
  small client table:

  | Backend name | Label | Description |
  |---|---|---|
  | `default` | ask first | asks before every edit and command |
  | `acceptEdits` | auto-accept edits | edits files without asking, asks before commands |
  | `plan` | plan only | reads and plans, changes nothing |
  | `auto` | auto | ⟨Agent⟩ decides when to ask |
  | `bypassPermissions`, `full-access` | bypass | never asks, runs every tool |
  | `dontAsk` | don't ask | denies anything not already allowed |
  | anything else | the name as given | (none) |

  A backend with no modes (Codex in M5) answers `/permissions` with the
  notice `codex cannot switch permissions`; Shift+Tab shows the same text
  in the footer for 5 s.
- **Plugins can never change the mode.** No `h7.*` function sets it, the
  name is reserved, and M5's rule that plugins deliver only into sessions in
  a mode that asks is unchanged.

## 6. Footer

One row, no background. The left side shows what is happening and with
whom; the right side shows **at most three** hints:

```
 ⠹ working   claude · opus   permissions: auto-accept edits            esc stop   ctrl+o show details
 ● idle      claude · opus   permissions: bypass — never asks          / commands   ctrl+s sessions   f1 help
```

- **Left**: the state glyph and word (`● idle` in `ok`, spinner `working`
  in the accent, `? needs you` in `warn`, `◌ starting` dim, `○ exited` dim,
  `○ no session` dim), then `backend · model` in `fg.muted`, then
  `permissions: <label>`, then plugin status segments (`status.updated`,
  dim). **The permission mode is always shown.** In bypass it reads
  `permissions: bypass — never asks`, all bold `err`, so it cannot be missed.
  Fields drop from the right as the width shrinks: segments first, then the
  word "permissions:" (the label stays, still `err` in bypass), then the
  model. The mode label is never dropped.
- **Right**: the key in `fg.muted` bold, its word in `fg.dim`, three spaces
  between hints. By state, most important first:

| State | Hints |
|---|---|
| idle, empty input | `/ commands   ctrl+s sessions   f1 help` |
| typing | `enter send   shift+enter new line` |
| typing a command that matches | `enter run   tab complete` |
| turn running | `esc stop   ctrl+o show details` |
| turn running in bypass | `esc stop   shift+tab change permissions` |
| approval card up | none (the card lists its keys) |
| popup open | `tab complete   enter run   esc close` |
| permissions picker | `↑↓ choose   enter switch   esc cancel` |
| switcher | `↑↓ choose   / filter   esc back` |
| browse mode | `enter expand   esc back` |
| scrolled up | `end jump to latest` |
| after one Ctrl+C | `ctrl+c again to quit` (in `warn`, 2 s) |

- A message (a failed request, the Ctrl+W `y/n` question) replaces the
  right side for 5 s, in `err` for failures and in the accent for questions.
  The left side, and so the permission mode, never disappears.

## 7. Working indicator

It lives in the status rule, so it costs no layout row:

```
 ─ ⠹ Running cargo test  1m 12s ──────────────────────────────────────────────
```

- **Spinner**: braille `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`, 100 ms a frame, in the accent. The UI
  ticks at 100 ms only while a turn runs on the session on screen (or while
  the switcher shows a running session). Otherwise it ticks at today's
  250 ms, and only the rule row changes between frames.
- **Phase** comes from the newest activity: `starting` (session starting),
  `thinking` (the user message was sent and nothing has come back yet),
  `writing` (assistant text streaming), the running tool's verb and subject
  (`Running cargo test`, `Editing theme.rs`), `waiting for you` (an approval
  is pending: the glyph becomes `?` and the phase turns `warn`) and
  `stopping`.
- **Shimmer**: on truecolor terminals (`COLORTERM` = `truecolor`/`24bit`) a
  4-cell brighter band sweeps across the phase text every 2 s (Codex).
  Otherwise the phase is plain bold.
- **Meta**: the elapsed time of the turn (`12s`, `1m 05s`, `1h 02m`) in
  `fg.dim`. Retries and backend warnings appear as `warn` text after it.
  Tokens and the interrupt key are not in the rule (§0.1).
- **Reduced motion** (`H7_REDUCED_MOTION=1` or `reduced_motion = true` in
  config): the spinner is a static `◌` and there is no shimmer.
- **Bell**: optionally (`bell = true` in config), the terminal bell rings when
  a turn ends or an approval arrives while the window is not focused.

## 8. Overlays

### 8.1 Session switcher (Ctrl+S)

```
 ╭ Sessions · 4 ─────────────────────────────────────────── 1 needs you ╮
 │                                                    │                  │
 │   / type to filter                                 │ a1b2c3 · last lines
 │                                                    │                  │
 │ › ▎ ⠹ a1b2c3  claude · opus    ~/workspaces/h7   running │ ▎ fix the …│
 │   ▎ ? 9f8e7d  codex · gpt-5    ~/workspaces/site needs you│ ◆ I'll …  │
 │   ▎ ● 44c1aa  claude · sonnet  ~/workspaces/h7/docs  idle │ ✓ Edited …│
 │   ▎ ○ 0d0d0d  claude · opus    ~/old/prototype     exited │           │
 ╰──────────────────────────────────────── enter open   n new   x close ╯
```

- Each row: an identity bar `▎` (colour hashed from the session id into a
  6-colour set, never from its position: Codex), the state glyph (spinner
  running, `?` needs you when `pending_approvals > 0`, `●` idle, `◌`
  starting, `○` exited), the id, `backend · model`, the cwd shortened from
  the middle, and the state in words, coloured. Selection: accent `›` and
  bold row, no fill.
- **Filter**: `/` starts a filter that matches id, cwd, backend and model.
  `n`, `x`, `j` and `k` stay as single keys, as today. Esc first clears the
  filter and then closes.
- **Preview pane** (100 columns or more): the last rows of the selected
  session's transcript, if the client already holds it, and the session's
  total tokens (never its cost). Otherwise it says `open to load`.
- Keys on the card's bottom border (`enter open   n new   x close`); the
  footer shows `↑↓ choose   / filter   esc back`.

### 8.2 Help (F1, /help)

A centred card shows key groups (Input, Transcript, Sessions, Approval,
Browse, Panels) as rows of a key (bold, accent) followed by a description,
and then the commands with their sources. It is laid out in 2 columns at 100
columns or more and 1 column at 80. As today, every key comes from
`keys::HELP`, and the test that every key is listed stays.

### 8.3 Screensaver

**Today** (rendered from the real code: `hd-current-screensaver-*.svg`). After
the configured idle time the runtime draws `screensaver::Animation` over the
whole screen at 60 frames a second: a disc of flowing ASCII (`:-=+*%#@`)
with the letters "H7" cut through it as blank terminal, an orbit ring
(`.:-=+*#@`) with two comets chasing round it, and twinkling stars
(`. + *`), in the hour's palette. Any key, mouse movement or focus regained
plays a 280 ms CRT-off animation and returns; that key does nothing else.
It never starts while an approval waits, and an approval arriving ends it.

**Horizon** (`hd-screensaver-*.svg`). The same scene, signed-distance shapes,
palette, timing and exit rules, re-sampled on a finer grid:

- **Braille dot grid.** Each cell is 2x4 dots (U+2800-U+28FF), so the scene
  has eight samples per cell where today's has one glyph. The disc's density
  is ordered dithering (a 2x4 Bayer matrix) of the same flow field, so
  bands read as smooth gradients and the "H7" edges and ring are crisp.
  Colour is per cell, from the same palette, brightness from density.
- **Ring and comets**: the ring is a two-dot-wide braille circle whose
  brightness falls off behind each comet; each comet head is one `●`.
- **Stars**: `·`, `•` and, at the twinkle's peak, `✦`, in the same dim
  blue.
- **No background**, as everywhere (§2.3). The scene leaves the bottom four
  rows free.
- **Two quiet rows** under the scene, centred: `18:30 · idle 12 min · 3
  sessions, 1 running` (dim) and `press any key to come back — that key is
  not typed` (muted). They answer "what is this" and "what do I press"
  without docs.
- **Exit**: today's CRT squeeze and shrink, with the last line drawn as `─`
  instead of `=`.
- **Fallbacks**: with `--ascii` the screensaver is
  exactly today's ASCII scene. Without colour, the braille scene is drawn in
  the default foreground. `h7 screensaver --print` keeps printing the ASCII
  frame.

## 9. Colour

### 9.1 The hour accent

H7 already paints its mark and screensaver with a time-of-day palette:
indigo at night, rose and gold at dawn, cyan and mint by day, pink and amber
at dusk. That palette is the identity of the whole UI. The `accent` token is
the palette's second stop for the current hour, pushed to at least 60%
saturation (the palette blends stops channel by channel, so between peach
and cyan it passes through a grey that read like `fg.muted`) and lifted to
the contrast floor (the existing `rgb()` in `theme.rs`). So the UI is cyan at noon and coral at
dusk. This is something no reference does, and it costs nothing.
`accent = "fixed:#RRGGBB"` in config pins it. Only the accent (and the
session card's two letters) follow the hour. Every semantic colour is fixed,
so meaning never drifts.

### 9.2 Tokens

There are **only foreground tokens**. H7 sets no background colour on any
cell (`Style::bg` is never set). The background is the terminal's.

Every text token must meet **≥ 4.6:1** (WCAG 2) against the background it
will be read on. Since that is the user's terminal, the test measures each
token against two reference backgrounds per variant, the darkest and the
lightest common one: dark `#0f1117` (the mockups) and `#1e1e1e`; light
`#ffffff` and `#f5f5f5`. `line` is not text and is exempt.

| Token | Dark | Light | Used for |
|---|---|---|---|
| `fg.text` | terminal default (mockups `#e4e6ee`) | terminal default (`#1d2030`) | the agent's prose, input |
| `fg.user` | `#f4f6ff`, bold | `#0b0e24`, bold | your messages in the transcript (added after the owner could not tell them from the agent's) |
| `fg.muted` | `#a3a7b8` | `#3d4254` | tool rows (verb bold, path), tool output, descriptions, hint keys |
| `fg.dim` | `#868a9c` | `#63687a` | meta, notices, elbows, hint words, line numbers |
| `accent` | hour stop 2 (noon `#3fd6ff`, dusk `#ff8f6b`, night `#9b8cff`, dawn `#ffb07a`) | darkened to the floor (noon `#005fa8`, dusk `#a63a18`, night `#5040d0`, dawn `#9a4216`) | `›`, `▎`, `◆`, spinner, selection, links |
| `code` | `#d9b8ff` | `#7b3fb8` | inline code, command subjects |
| `ok` | `#5ad48c` | `#146c34` | `✓`, allowed, `current`, strings in code |
| `warn` | `#f0c45c` | `#7d5200` | `?`, slow, warnings, numbers in code |
| `err` | `#ff6e6e` | `#b81d29` | `✗`, denied, errors, bypass |
| `fg.add` | `#7fe3a3` | `#17663a` | added rows (sign and text), `+A` |
| `fg.del` | `#ff9a9a` | `#b0222c` | removed rows (sign and text), `−R` |
| `line` | `#3d4459` | `#c9cedb` | rules, borders, frames (not text) |

Measured (WCAG 2), dark on `#0f1117` / `#1e1e1e`: muted 7.9 / 7.0, dim
5.5 / 4.9, code 11.0 / 9.7, ok 10.1 / 8.9, warn 11.5 / 10.1, err 6.9 / 6.1,
add 12.1 / 10.7, del 9.3 / 8.2, night accent (the lowest) 6.8 / 6.0. Light on
`#ffffff` / `#f5f5f5`: muted 7.5 / 6.9, dim 6.5 / 6.0, code 6.5 / 5.9, ok
6.5 / 6.0, warn 6.8 / 6.3, err 6.5 / 5.9, add 7.0 / 6.4, del 6.8 / 6.2, dusk
accent (the lowest) 6.5 / 6.0. The plan's Task 2 makes these checks a test
that covers every hour.

Revision 1's `bg.user`, `bg.raised`, `bg.select`, `bg.add`, `bg.add.emph`,
`bg.del`, `bg.del.emph` and `on.accent` are gone.

Session identity bars (not text): `#7aa2ff #ff8fc8 #ffb86b #6fe0d0 #c39bff
#d8cf6a` (dark), `#2f5fd0 #c0307f #a85a00 #147f72 #7040c0 #7a7010` (light).

### 9.3 Choosing a theme and degrading

- `--theme dark|light`, `H7_THEME`, or `theme` in config. The default is dark,
  or light when `COLORFGBG` says the background is light (`…;15` or `…;7`).
  H7 does not send an OSC 11 query: it needs a round-trip read before the
  first frame and is unreliable over Windows ConPTY.
- **Truecolor** (`COLORTERM=truecolor|24bit`, `WT_SESSION`, `TERM_PROGRAM`
  `vscode`, `WezTerm`, `iTerm.app` or `ghostty`, or any Windows 10+
  console): everything as above. **256 colours** (none of those): RGB
  values are sent as they are, and ratatui and the terminal map them. **No colour** (`--no-color`, `NO_COLOR`): `Style::default()`
  everywhere, unchanged from today. Selection still shows `›`, the user bar
  still shows `▎`, word emphasis keeps bold and underline (modifiers are
  allowed without colour), and every state keeps its glyph or word.

## 10. Glyphs

Every glyph is one cell wide (`unicode-width` 1, East Asian ambiguous counted
as 1). Lines are box-drawing characters, which terminals draw edge to edge,
so frames are gapless at any font size. The ASCII set is used with
`--ascii`, `H7_ASCII=1` or `TERM=linux`, never picked by itself on Windows:
Windows 10+ draws the whole Unicode set (braille included) in the console
host and in Windows Terminal, and Rust writes to the console as UTF-16, so
the code page does not matter. (Revision 2 also picked ASCII on Windows
without `WT_SESSION`/`TERM_PROGRAM`; that caught Windows Terminal whenever
Windows hands a console over to it, which sets no `WT_SESSION`.) A test
renders every mockup state in ASCII mode and asserts that every cell is
0x20-0x7E.

| Role | Unicode | ASCII |
|---|---|---|
| prompt, list selection, browse cursor | `›` | `>` |
| user turn bar | `▎` (U+258E) | `\|` |
| quote bar, toast level bar | `▏` (U+258F) | `\|` |
| session identity bar | `▎` | `\|` |
| assistant | `◆` | `*` |
| custom (plugin) item | `◇` | `o` |
| thinking | `∴` | `~` |
| child elbow | `╰` | `` ` `` |
| spinner | `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` | `\|/-\` |
| reduced-motion spinner | `◌` | `o` |
| done / allowed | `✓` | `+` |
| failed / denied / error | `✗` | `x` |
| interrupted | `■` | `#` |
| needs you / pending | `?` | `?` |
| warn notice | `!` | `!` |
| info notice, separator | `·` | `-` (notice), `\|` (separator) |
| context | `+` | `+` |
| relay | `↪` | `>` |
| queued | `↳` | `>` |
| state dots | `●` `◌` `○` | `*` `.` `o` |
| comet head (screensaver) | `●` | `@` |
| added / removed sign | `+` `−` (U+2212) | `+` `-` |
| hunk gap | `⋮` | `:` |
| elision, folded | `⋯` (U+22EF) | `...` |
| scroll, move | `↑` `↓` `↑↓` | `^` `v` `up/down` |
| frames | `╭ ╮ ╰ ╯ ─ │` | `+ + + + - \|` |
| table and frame joins | `├ ┤ ┬ ┴ ┼` | `+` |
| guard and progress bar | `▰ ▱` | `# .` |
| one-cell level gauge (M8 `progress` in 1 cell) | `▁▂▃▄▅▆▇█` | `.:-=+*#@` |
| streaming cursor, input cursor | `▍` | `_` |
| screensaver dots | braille U+2801-U+28FF | today's ASCII ramps |
| stars (screensaver) | `·` `•` `✦` | `.` `+` `*` |

Not used: `⏺` and other record/media symbols (several fonts draw them as
two-cell emoji), any emoji, any glyph whose width differs between
`unicode-width` and common terminals. No emoji anywhere. Plugin text is shown
as given (sanitised as today).

## 11. Keyboard map

What changes is marked **new**. Everything else is unchanged.

| Key | Normal | Notes |
|---|---|---|
| Enter | send / run command / queue while running | never approves |
| Shift+Enter, Alt+Enter, Ctrl+J | newline | |
| Esc | close popup → leave browse → stop turn → clear input | the footer says which |
| Ctrl+C | stop; idle: twice in 2 s quits | |
| Ctrl+D | quit on empty input | |
| Ctrl+N / Ctrl+S / Ctrl+W | new / switcher / close session | Ctrl+W stays "close" |
| Tab | complete in popup / complete `/name` | |
| Shift+Tab | **new**: next permission mode (`/permissions <next>`) | only if the backend reports modes |
| Up, Down | history / row above, below; popup selection | |
| Ctrl+R | **new**: history search | |
| Ctrl+A/E, Ctrl+U/K, Alt+B/F, Alt+Backspace | **new**: readline editing | |
| Ctrl+←/→ | word move | |
| Ctrl+O | **new**: show / hide details (expand all) | |
| Ctrl+↑ | **new**: browse mode (↑/↓ move, Enter/Space toggle, Esc back) | |
| Alt+↑ / Alt+↓ | **new**: previous / next user prompt | |
| PageUp/PageDown, wheel, End, Ctrl+End | scroll / jump to latest | |
| F1 | help | |
| F2 | panel focus (M8) | |
| y / n, Esc / v | approval: allow / deny / details | after the 1 s guard |

`/permissions` (picker) and `/model` are commands, not keys. Plugin key
bindings (M5 `h7.key`) keep their M8 resolution order and can never bind
Shift+Tab. The help lists them in a "Plugin keys" group.

## 12. M8 plugin panels in the new look

M8's `layout::compute` places the regions. The overhaul changes only the
rows below the transcript (rule, card, queued preview) and how panels are
drawn:

- **Sidebar** (right): no box. A single left border `│` in `line` (accent
  when focused with F2), and a title row `plugin · Title` in `fg.muted` bold
  with a 1-cell inset (jcode's side panel). The width comes from M8, from 16
  columns to 40 % of the width, and it is hidden under 80 columns.
- **Bottom** panels sit between the transcript and the approval card. Each
  starts with a rule carrying its title, `── plugin · Title ──` (like the
  status rule), and has no side borders. Focused, the rule is in accent.
- **Overlay** panels are the same centred rounded card as the switcher (no
  fill), titled `plugin · Title`, with the picker sharing the slash popup's
  list component (one list widget for everything, as Codex does).
- **Widgets**: `list` and `picker` use the shared list (selection `›` +
  bold). `table` uses the markdown table style. `progress` is
  `▰▰▰▱▱ 60%` in accent (one cell: the level gauge). `text` uses spans
  with tokens.
- **Style tokens** map as: Text → `fg.text`, Dim → `fg.dim`, Accent →
  `accent`, Title → bold `fg.text`, Code → `code`, Ok/Warn/Error →
  `ok`/`warn`/`err`. The token set is unchanged, so the M8 protocol is
  unchanged.
- **Toasts**: up to 3 at the top right, no fill, with a `▏` bar in the level
  colour and a `plugin · ` prefix. They are 4 s each and click-free.
- **Custom events**: the `◇` gutter, then the plugin's stored lines.
- Every panel title starts with the plugin's name (M8 decision 8). Panels
  never draw over the status rule, input or footer.

## 13. What stays

- Approval safety rules and their tests, word for word.
- The `terminal too small` floor, `--no-color` and `NO_COLOR` behaviour, and
  the plain-text output of `run`/`attach`/`send`/`approve` (`render.rs` is
  untouched).
- The transcript cap of 10 000 items, the screensaver's scene, timing and
  exit rules (only its sampling changes, §8.3), the multi-session switcher,
  help from `keys::HELP`, the plugin approval bar's keys, and M8's focus
  order.
- No new dependency: ratatui 0.30 and crossterm 0.29 with their current
  features, `unicode-width` and `unicode-segmentation`.
- Windows Terminal, macOS Terminal/iTerm2 and Linux terminals. Legacy conhost
  gets ASCII automatically.

## 14. Where each decision came from

| Decision | Inspired by |
|---|---|
| Transcript-first, no header, only a session card is boxed | Claude Code, Codex |
| Stay full-screen (alt-screen) rather than inline scrollback | H7's own constraints (switcher, panels, screensaver), with pi's fullscreen mode as precedent |
| 2-column gutter, glyph = state, `╰` child rows | Codex (bullet + elbow), Claude Code (`⎿` result row) |
| Present/past tense verbs per kind | Codex |
| One row per tool, right-aligned duration coloured by length | jcode |
| Exploration grouping | Codex |
| Tail preview for shell, head preview for files | pi |
| Failure reason parser, errors never collapsed | jcode (parser), Claude Code (lesson in "avoid") |
| Word-level emphasis on 1:1 changed rows | pi (word diff); emphasis by weight is H7's own (one background) |
| Diff preview computed from the input before the tool runs | pi |
| Approval card docked over the input, receipt rows | Codex, Claude Code |
| Labelled keys in the approval card | jcode |
| Visible guard bar | H7's own (its 1 s guard) |
| Sticky prompt | jcode |
| Gutter bar for user turns instead of a band | H7's own (one background), after pi's and Codex's bands |
| Working indicator inside the rule above the input | pi |
| Phase from activity, shimmer, reduced-motion fallbacks, elapsed time | Codex, Claude Code, jcode |
| Calm phase words, no whimsy, plain words over symbols | H7's own |
| Contextual footer hints that say what Esc does | Claude Code, Codex |
| Permission mode always visible, picker on a command, Shift+Tab cycles | Claude Code (mode line and Shift+Tab), Codex (pickers) |
| Slash popup above the input, fuzzy, descriptions, source tag | Codex, pi, jcode |
| Argument completion with `current` | Codex (pickers) on M5 declared args |
| Paste tokens, queued-message preview | Claude Code, pi, jcode |
| Ctrl+R history search, readline keys | Claude Code, Codex, pi |
| Ctrl+O expand all + per-item browse mode | pi/Codex (expand), Claude Code (lesson in "avoid") |
| Markdown: code frame, headings, inline code without background | jcode (frame), Codex/Claude Code (inline), pi (headings) |
| Streaming commits at newline boundaries | Codex |
| Equal-lightness token palette with contrast checks | pi (OKHSL method), Codex (contrast checks) |
| Hour-driven accent | H7's own (screensaver palette) |
| Identity colour hashed from session id | Codex |
| Sidebar with only a left border | jcode |
| Monochrome glyph set with ASCII fallbacks | jcode (glyphs), Codex (degradation) |
| One list widget for popups, pickers, switcher, M8 pickers | Codex |
| Braille screensaver | H7's own (its screensaver, re-sampled) |

## 15. Not in this overhaul

Inline scrollback mode, `$EDITOR` handoff, clipboard copy (needs the OSC 52
feature of crossterm, which is not enabled), image paste, vim mode, a
rewind/fork picker (no backend support), mouse selection inside H7
(Shift+drag works in every supported terminal), and margin HUD widgets.
Each can be added later without changing this design.

## 16. Mockups

Cell-accurate SVGs on a 9x18 px grid in the dark palette of §9.2 (one in
light), drawn with the font stack `"JetBrains Mono", "Cascadia Mono", "SF
Mono", Menlo, Consolas, "DejaVu Sans Mono", monospace`. The full-screen ones
have a 1920x1080 viewBox holding 213x60 cells, the size a 1920x1080 screen
gives at a typical 9x18 cell. Box-drawing, block and braille characters are
drawn as vector shapes on the grid, as a terminal draws them, so lines are
crisp and gapless at any zoom. `ui-mockups/index.html` shows them all as
numbered figures.

| File | Shows | Grid, accent |
|---|---|---|
| `hd-01-idle.svg` | first run: centred card, what typing does, agent and permissions, three starter hints | 213x60, noon |
| `hd-02-working.svg` | sticky prompt, one blank row between items, user bars, folded exploring, diff with emphasis, running shell, streaming prose, queued preview, working rule, two-hint footer | 213x60, noon |
| `hd-03-diff.svg` | two-file edit with line numbers, emphasis, hunk gap, folded second file, failure reason, retry, turn end | 213x60, noon |
| `hd-04-approval.svg` | receipt row, approval card with a one-sentence question and coloured keys, input live, no footer hints | 213x60, dusk |
| `hd-04b-approval-guard.svg` | edit approval during the guard: diff preview, dim keys, "keys unlock" bar | 213x60, dusk |
| `hd-05-slash-popup.svg` | slash popup card over the transcript, matched letters, `built-in` tags | 213x60, noon |
| `hd-05b-no-match.svg` | a line that starts with `/` but is not a command: one dim row says Enter sends it | 213x60, noon |
| `hd-06-permissions.svg` | the `/permissions` picker with labels, descriptions, backend names, `current`, bypass in red | 213x60, noon |
| `hd-07-bypass.svg` | bypass active: footer in red, the switch notice in the transcript | 213x60, noon |
| `hd-08-session-switcher.svg` | switcher card with identity bars, state words, preview pane | 213x60, night |
| `hd-09-narrow-80x24.svg` | narrow layout, code frame with lexical tint, running read, notice | 80x24, night |
| `hd-10-ascii-80x24.svg` | ASCII fallback: every cell 0x20-0x7E, approval card in ASCII frames | 80x24, noon |
| `hd-11-light.svg` | the edits screen in the light variant | 213x60, noon |
| `hd-current-screensaver-{noon,dusk,night}.svg` | today's screensaver, one frame (t = 6 s) dumped from the real `Animation` at 213x60 | 213x60 |
| `hd-screensaver-{noon,dusk,night}.svg` | the Horizon screensaver on the braille dot grid, with its two caption rows | 213x60 |
