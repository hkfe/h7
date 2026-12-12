# H7 — UI overhaul ("Horizon")

Status: proposal. Builds on the M8 UI API (`docs/superpowers/plans/2026-12-12-m8-ui-api.md`,
branch `m8-plan`) and must be implemented after M8 merges. The four rules of
`2026-12-12-h7-simple-architecture.md` §2 are binding here too. Mockups are in
`ui-mockups/`, and the plan is `docs/superpowers/plans/2026-12-12-ui-overhaul.md`.

## 1. Goal

Make the interactive UI feel as good as the best terminal coding agents while
keeping its own identity. H7's look takes ideas from four reference UIs
(Claude Code, Codex CLI, pi and jcode), but no names, logos, wordmarks, art,
brand colours or verbatim wording. Section 14 credits each decision to the
reference that inspired it.

Nothing about state changes. This is a view and input overhaul. The server
still owns all state (rule 1), the transcript is still built from the shared
event language (rule 2), and plugins still only add to the UI (M8).

## 2. Principles

1. **The conversation owns the screen.** There is no header bar and no
   permanent chrome above the transcript. There is one rounded *session card*
   where a transcript starts, and the bottom stack is four rows at rest: rule,
   input, footer, and the transcript's last line.
2. **One grammar for every transcript item.** Each item has a 1-column inset,
   then a 2-column gutter holding one glyph that carries the item's state,
   then the content. A child line hangs off a dim `╰`. Running items speak in
   the present participle ("Running", "Editing") and switch to the past tense
   when they finish ("Ran", "Edited"). Together, the glyph and the tense show
   the state without a badge.
3. **Colour means something or it is not there.** Text uses the terminal's
   own foreground, and secondary text uses two greys. Green, amber and red
   are kept for ok/slow/failed and added/removed. One *accent* marks active
   controls, and it follows the time of day (§9). Every state that colour
   shows is also shown by a glyph or a word, so `--no-color` and colour-blind
   users lose nothing.
4. **Dense across, airy down.** A tool call takes one row. Blocks (a user
   turn, an assistant reply, a run of tools) are separated by exactly one
   blank row. Output is collapsed by default, and detail is one key away for
   each item.
5. **The layout never jumps.** The working indicator lives inside the rule
   that is always above the input, so nothing moves when a turn starts or
   ends. Popups draw over the transcript and do not push it.
6. **The UI teaches itself.** The footer's hints change with the state and
   always say what the next Esc, Enter and Ctrl+C will do.
7. **Calm voice.** Phases are plain words ("thinking", "writing", "Running
   cargo test"). There is no whimsical vocabulary and no emoji. Every glyph
   has an ASCII fallback (§10).
8. **Safety beats speed.** Approvals keep every M2 rule: only `y` allows,
   `n`/Esc deny, `v` shows details, Enter never allows, and a 1 s guard
   follows typing. The guard is now *visible*.

## 3. Screen layout

H7 stays a full-screen (alternate-screen) application. The references favour
writing into native scrollback. That does not fit H7: the session switcher,
the M8 sidebar and overlay panels, and the screensaver all need the whole
screen, and the transcript can be rebuilt at any time from the server
(rule 1). H7 takes the *feel* of an inline UI instead: no header, a
transcript that reads like a log, and a bottom stack that stays small.

From top to bottom (the mockups use 100x30 and 80x24):

```
┌ transcript ─────────────────────────────────────────┬ sidebar (M8) ┐
│ session card (once, at the very top of a transcript)│ │ plugin·Title│
│ items …                                             │ │             │
│ [sticky prompt row when the turn's prompt scrolled] │ │             │
├ bottom panels (M8) ─────────────────────────────────┤ │             │
├ approval card (only while one is pending) ──────────┴─┴─────────────┤
├ queued preview (0-2 rows: messages waiting behind the turn)         │
├ status rule  ── ⠹ Running cargo test  12s · ↑2.1k ↓340 · esc ──────┤
│ 4 › input band, 1-8 rows, tinted                                    │
└ footer: session facts left, contextual hints right ─────────────────┘
```

- **Transcript** rows start at column 1 (a 1-column inset), with the gutter
  at columns 1-2 and content from column 3. A 1-column inset is also kept on
  the right.
- **Status rule**: one row, always present, `─` in the `line` colour. It
  carries the working indicator (§7), the scroll position ("↓ 42 lines below
  · end to follow"), the input mode label and the input's overflow ("↑ 3
  more"). This idea comes from pi, where the spinner sits in the editor's
  border.
- **Input band**: 1-8 rows on the `bg.user` tint, the same tint that marks a
  user turn in the transcript, so a sent message looks like the band it came
  from.
- **Footer**: one row, no background.
- **Popups** (slash commands, completion and history search) draw over the
  bottom of the transcript, directly above the rule, so they never move it.
- **Overlays** (switcher, help, M8 overlays) are centred cards over
  everything.
- **Toasts** (M8) stack at the top right of the transcript area.

Sizes: everything works at 80x24 and scales up. Below 100 columns the switcher
drops its preview pane and the footer drops the cost. Below 80 columns the
sidebar is hidden (M8's `SIDEBAR_MIN_COLUMNS`) and slash-command descriptions
are hidden below 60. The existing floor stays: under 40x8 the UI shows only
`terminal too small`.

At rest the bottom stack is 3 rows (rule, input, footer), against today's 2
(input, status). The one extra row buys a working indicator that never jumps.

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
at column 5 with no elbow (one elbow per group, as in a tree with a single
branch). Any right-aligned meta (a duration, a count) sits in the last
columns of the row's first line and is cut from the content first when the
row is too narrow. The content is never cut to make room for it.

Blank rows: there is one before every user turn, one before an assistant
block that follows tools, and one before a tool run that follows prose. There
are none between consecutive tool rows of the same turn.

### 4.2 User turn

```
 3 › fix the flaky test in crates/h7-server/tests/plugin_host.rs
     and explain why it flaked
```

This is a full-width `bg.user` band, with no padding rows. The turn number
(dim) comes from `UserMessage.turn` and leaves no gap when absent. `›` is in
the accent colour and continuation rows align under the text. Turn numbers
let you say "turn 3", and the sticky prompt (§4.11) uses them.

### 4.3 Assistant text

The first row of an assistant block gets `◆` in the accent colour, and later
rows hang under the text. The text is rendered markdown (§4.9). While it
streams, only complete lines are rendered as markdown. The partial last line
shows as plain text with a `▍` cursor at its end, so half-written markdown
never flickers.

### 4.4 Thinking

This needs `AgentEvent::Reasoning { text, partial }`, an additive protocol
change in plan Task 15 (optional, owner decision). An older client reads it
as `Unknown`. It renders as `∴ thinking` in dim italic, collapsed to its
first line (or its bold title when the reasoning starts with one), and
expands like any item (§4.10). Until the event exists, the rule's "thinking"
phase covers the gap.

### 4.5 Tool calls

One row per call:

```
 ⠹ Running cargo test --workspace                                12s
 ✓ Read src/tui/view.rs                                          0.1s
   ╰ 1781 lines
 ✗ Ran cargo build                                               3.1s
   ╰ error[E0308]: mismatched types  ctrl+o
 ✓ Edited crates/h7/src/tui/theme.rs  +18 −4                     0.2s
```

The gutter glyph is the state: a braille spinner while running (accent), `✓`
done (`ok`), `✗` failed (`err`), `■` interrupted (dim). The verb is bold and
comes from the kind:

| Kind | Running | Done | Subject | Child row when collapsed |
|---|---|---|---|---|
| read | Reading | Read | path (relative to the session cwd) | line count, or nothing |
| search | Searching | Searched | `"pattern"` in path | match count, or the first line |
| shell | Running | Ran | the command: first word bold, flags muted | last 3 output rows (tail) |
| edit | Editing | Edited | path, then `+A −R` in add/del colours | diff preview (§4.6) |
| web | Fetching | Fetched | URL shortened `host/…/tail` | first line |
| plugin | Calling | Called | `plugin.tool` + summary | first line |
| other | (name) | (name) | summary | first line |

- **Previews**: shell output is tail-previewed and files are head-previewed
  (an idea from pi). Output rows are drawn in `fg.muted` so they sit behind
  prose. A collapsed item that hides rows ends with a dim
  `… +37 lines  ctrl+o`.
- **Exploring**: consecutive finished read/search calls in the same turn,
  with no prose between them, fold into one item:
  `✓ Explored 4 files, 1 search`, with the children `╰ Read a.rs, b.rs, c.rs`
  and `  Searched "Theme" in src`. Expanding the item shows each call. This
  is Codex's idea.
- **Failure reason**: a failed call gets one child row with the *reason*,
  not the first line of stderr. It is pulled out by a small parser that knows
  the common shapes (`error[E…]:`, `error:`, `fatal:`, `panicked at`, Python
  `…Error:`, errno codes `[ENOENT]`, and falls back to `exit N`). Errors are
  never collapsed away: the reason row always shows. This combines jcode's
  parser with Claude Code's lesson.
- **Duration**: shown right-aligned only for calls this client saw live.
  Events carry no timestamps, so a replay shows none. It is dim under 10 s,
  `warn` from 10 to 60 s and `err` at 60 s or more (jcode).
- **Output storage**: the item keeps the result's text, capped at 400 rows
  or 32 KiB. The rest is dropped with a "… output cut at 400 lines" row. The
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
     44 + const LIGHT: [f64; 3] = [225.0, 225.0, 235.0];
        ⋮
```

- Sources: Claude `Edit`/`MultiEdit` (`old_string`/`new_string`), `Write`
  (everything added), and Codex `apply_patch` (a unified patch). A small
  in-house line diff (LCS) turns old/new into hunks with 2 context rows.
- Line numbers appear in a right-aligned dim gutter when the source gives
  them (patch headers, structured results). Otherwise the gutter shows only
  the sign.
- Added rows get a full-width `bg.add` tint and removed rows `bg.del`. The
  sign is in `add`/`del`, and the content uses the normal foreground with
  `fg.add`/`fg.del` for the sign only. When a hunk replaces exactly one row
  with one row, the changed words get the stronger `bg.add.emph` or
  `bg.del.emph` (word diff from pi, background tint from Claude Code and
  Codex).
- Hunks are separated by a dim `⋮` in the gutter. A collapsed diff shows its
  first 8 rows and then `… +N changed lines  ctrl+o`. Expanded, it shows
  everything, and a long diff keeps its first and last halves around
  `⋮ N more`.
- Several files: `✓ Edited 3 files  +40 −12`, with a child row
  `╰ path  +a −r` for each file and that file's hunks under it.
- Without colour, the signs and `⋮` carry everything.

### 4.7 Approvals

There are two surfaces, and both keep the M2 safety rules.

**Approval card (live).** It is docked directly above the status rule, with
the input still visible and editable below it:

```
 ╭─ ? Allow shell ───────────────────────────────────────── 1 of 2 ─╮
 │  $ cargo test --workspace --no-fail-fast                          │
 │                                                                   │
 │   y  allow    n  deny    v  details        enter never allows     │
 ╰───────────────────────────────────────────────────────────────────╯
```

- The border and the `?` are in `warn`, and the title is the kind ("Allow
  edit", "Allow shell", "Allow read" …) or, for kind `other`, the tool name.
- The body is a preview by kind: the shell command (bash-tinted like the tool
  row), the diff for an edit (at most 8 rows, §4.6), or the path for a read,
  with up to 3 summary lines for anything else. `v` replaces the transcript
  area with the full input, pretty-printed (today's behaviour), and the card
  says `v hide`.
- **Key chips**: the key is drawn as a 3-cell chip (` y `) in `on.accent`
  text on `ok`, ` n ` on `err` and ` v ` on `bg.select`, each followed by its
  word in `fg.muted`. During the 1 s guard the chips are drawn dim on
  `bg.raised` and the right edge reads `wait` with a 5-step bar `▰▰▱▱▱` that
  fills as the guard runs out. The guard is visible, so a user knows why `y`
  did nothing.
- Height: 4 rows plus the preview, at most a third of the screen. At 80x24 it
  is 4-6 rows.
- Plugin approvals (M5/M8, `a`/`d`) use the same card with their own chips.
- With several pending, the card shows the oldest, and the title says
  `1 of N`.

**Receipt (transcript).** Once an approval is answered it becomes one row,
`✓ Allowed shell · cargo test --workspace` (`ok`) or
`✗ Denied shell · rm -rf target` (`err`). A pending approval shows in the
transcript as `? Waiting for you · shell · cargo test` (`warn`), so
scrolling back explains the card.

The wording is H7's own. The structure (title, preview, keyed choices,
receipt) is shared by Claude Code and Codex. The labelled key chips come from
jcode.

### 4.8 Errors, notices, exits, turn ends

| Item | Look |
|---|---|
| Backend error / failed turn | `✗ ` + message in `err`, first row bold, never collapsed |
| Notice info | `· text` in `fg.dim` |
| Notice warn | `! text` in `warn` |
| Notice error | `✗ text` in `err` |
| Context attached (M5) | `+ context · 1.2k chars` dim, expandable |
| Relay (M5) | `↪ from 9f8e7d · first line` dim, expandable |
| Custom (M8) | `◇` gutter, then the plugin's stored lines with tokens mapped (§11) |
| Interrupted | `■ interrupted` dim |
| Exited | a dim rule `── session exited (code 1) ──` |
| Turn end | `   2m 13s · 7 tools · ↑12k ↓3.4k · $0.04` dim, right after `TurnCompleted` |

The turn-end row (from Codex's turn footer) shows only what the client knows.
A replay, for example, has no duration.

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
- Block quotes get a dim `│ ` bar and muted text. A rule is a dim `─` row of
  at most 80 columns.
- Fenced code is an open frame, `╭─ rust` (language dim), then `│ ` before
  each row, then `╰─`. There is no right border and no fill, so copying stays
  clean. Contents get a *lexical tint* that needs no grammar: strings in
  `ok`, comments in `fg.dim` italic, numbers in `warn`, everything else
  default. While the fence is still streaming its header reads
  `╭─ rust  streaming`. The frame comes from jcode.
- Tables: box-drawn with `│` and `─┼─` in `line` when they fit the width.
  Otherwise each row prints as `key: value` lines (Codex).
- Links: text in accent, underlined, with the URL dim after it when it
  differs.

### 4.10 Expanding and collapsing

- `Ctrl+O` toggles *all* collapsible items between collapsed and expanded.
- **Browse mode**: `Ctrl+↑` selects the newest collapsible item (tool,
  thinking, context, relay, custom). The selected item's gutter shows `›` on
  `bg.select`. `↑`/`↓` move, `Enter` or `Space` toggles that one item, `Esc`
  returns to the input, and any typing returns to the input and types. This
  answers the "per-item expand" complaint about Claude Code without adding a
  pager.

### 4.11 Scrolling

- PageUp/PageDown, the mouse wheel, End and Ctrl+End keep their meaning.
- While scrolled up, the rule shows `↓ 42 lines below · end to follow`
  (jcode/pi).
- **Sticky prompt**: when the user prompt of the turn at the top of the view
  has scrolled out, its first row stays pinned on row 0 (`3 › fix the
  flaky…` on `bg.user`), so you always know which turn you are reading
  (jcode).
- `Alt+↑` and `Alt+↓` jump to the previous or next user prompt.

### 4.12 Session card

A session card is drawn once, at the very top of a transcript. It is the only
boxed element in the transcript (Claude Code/Codex):

```
 ╭──────────────────────────────────────────────────────────╮
 │ H7  0.5.0                                                │
 │ claude · opus · default          ~/workspaces/h7         │
 │ / commands · ctrl+s sessions · f1 keys                   │
 ╰──────────────────────────────────────────────────────────╯
```

`H7` is bold, with the H in the hour palette's first stop and the 7 in its
second (the screensaver's colours, in two cells, with no art). The card is
at most 64 columns wide and dim-bordered. With no session, the same card is
centred with the empty hint `Type a message to start a session in ~/proj`.

## 5. Input editor

- **Band**: `bg.user`, prompt `N › ` where N is the next turn number (dim) and
  `›` is in the accent. With no session the prompt is just `› `. A dim italic
  placeholder shows on an empty band: `ask, or / for commands`.
- **Keys** (unchanged where they exist): Enter sends; Shift+Enter, Alt+Enter
  and Ctrl+J insert a newline. Up and Down walk history when the cursor is on
  the first or last row. Ctrl+←/→ move by word. Readline keys are added:
  Ctrl+A/E go to the start/end of the line, Ctrl+U/K delete to the line's
  start/end, Ctrl+W and Alt+Backspace delete a word back, and Alt+B/F move
  by word. **Ctrl+W conflict**: today Ctrl+W closes the session, so it
  keeps that meaning and only Alt+Backspace deletes a word. This avoids
  pi's mistake of one key doing several things.
- **Keyboard protocol**: where the terminal supports it (kitty/CSI-u,
  detected with crossterm's `supports_keyboard_enhancement`), H7 pushes
  `DISAMBIGUATE_ESCAPE_CODES` so Shift+Enter works without any setup. It is
  popped on exit and skipped on Windows, where crossterm does not support it.
- **History search**: Ctrl+R opens `history › query` in the rule. The band
  previews the newest match, Ctrl+R again moves to older matches, Enter puts
  the match in the band (it does not send), and Esc restores the draft.
- **Paste**: a paste of more than 5 lines or 1000 characters is stored aside
  and shown as an atomic token `[paste 1 · 120 lines]`. Backspace deletes
  the whole token, and the full text is sent in its place (Claude Code/pi).
- **Mode label in the rule**: input starting with `/` shows `command` in
  accent at the rule's left, `//` shows `sent as text`, and input typed
  while a turn runs shows `queues behind turn 4` in `warn`.
- **Queued preview**: messages this client sent that are still waiting show
  above the rule, up to 2 rows, as `↳ queued · bump the changelog` (dim),
  with `+N more` after that (pi/jcode). A row disappears when its
  `UserMessage` arrives.
- **Slash popup** (Codex/pi/jcode):

  ```
   › /model     switch the model                                 core
     /mode      switch the permission mode                       core
     /notes     list saved notes                                notes
     /help      keys and commands                                core
  ```

  It opens as soon as the input is `/` plus a name prefix. Rows sit on
  `bg.raised`. The selected row has `›` and `bg.select`, with the name in
  bold accent. Names form a column, descriptions are `fg.muted` (hidden under
  60 columns) and the source is right-aligned dim (`core` or the plugin's
  name). Matching is fuzzy, with matched letters bold and plain text
  elsewhere. At most 6 rows show; when more match, the last row reads
  `3 of 14` dim at the right. ↑/↓ move, Tab completes (adding a trailing
  space), Enter runs the highlighted command (as today: Enter on a full
  command line runs it), and Esc closes the popup until the input changes.
- **Argument completion** (M5 declared args): after `/name ` the same popup
  lists the current argument's values. An `enum` shows its values with
  ` (current)` on the active one, a `session` shows sessions as
  `id  backend · model  cwd`, and a `path` shows entries under the session
  cwd. `rest` and `string` show the argument's description as a dim hint row
  only.
- **@-mentions** (optional, plan Task 16): `@` followed by a prefix opens the
  popup with paths fuzzy-matched under the session cwd. The walk is capped at
  20 000 entries and skips `.git`, `target`, `node_modules` and dot
  directories. Picking an entry inserts the plain relative path. Agents read
  `@path` natively, so H7 sends only text.

## 6. Footer

There is one row. The left side shows the facts and the right side the hints:

```
 ● a1b2c3  claude · opus · default   ↑12k ↓3.4k $0.04  notes:3        esc interrupt · ctrl+s 2/3 · f1 keys
```

- **Left**: the state dot (`●` in its state colour, as today), the session id
  (6 characters), `backend · model · mode` (mode only with M5), the tokens and
  cost, and then the plugin status segments (`status.updated`), dim, joined
  by two spaces. Fields drop from the right as the width shrinks: cost first,
  then segments.
- **Right**: contextual hints. The key is in `fg.muted` bold and the word in
  `fg.dim`, joined by ` · `. The hints by state:

| State | Hints |
|---|---|
| idle, empty input | `/ commands · ctrl+s N/M · f1 keys` |
| typing | `enter send · shift+enter newline` |
| turn running | `esc interrupt · enter queues` |
| approval pending | `y allow · n deny · v details` |
| popup open | `tab complete · enter run · esc close` |
| browse mode | `enter expand · esc back` |
| scrolled up | `end follow` |
| after one Ctrl+C | `ctrl+c again to quit` (in `warn`, 2 s) |

- A message (a failed request, the Ctrl+W `y/n` question) replaces the left
  side for 5 s, in `err` for failures and in accent for questions (as today).

## 7. Working indicator

It lives in the status rule, so it costs no layout row:

```
 ── ⠹ Running cargo test  12s · ↑2.1k ↓340 · esc to interrupt ──────────────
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
  `interrupting`.
- **Shimmer**: on truecolor terminals (`COLORTERM` = `truecolor`/`24bit`) a
  4-cell brighter band sweeps across the phase text every 2 s (Codex).
  Otherwise the phase is plain bold.
- **Meta**: the elapsed time of the turn (`12s`, `1m 05s`, `1h 02m`), the
  turn's tokens, and `esc to interrupt`, which stays at the same place.
  Retries and backend warnings appear as `warn` text after the meta.
- **Reduced motion** (`H7_REDUCED_MOTION=1` or `reduced_motion = true` in
  config): the spinner is a static `◌` and there is no shimmer. Everything
  else is the same.
- **Bell**: optionally (`bell = true` in config), the terminal bell rings when
  a turn ends or an approval arrives while the window is not focused. The UI
  already tracks focus.

## 8. Overlays

### 8.1 Session switcher (Ctrl+S)

```
 ╭─ Sessions · 3 ───────────────────────────────────────────────────────────╮
 │ / filter                                                                 │
 │ › ▌⠹ a1b2c3  claude · opus     ~/ws/h7          running  │ 3 › fix the…  │
 │   ▌? 9f8e7d  codex · gpt-5     ~/ws/site        needs you│ ◆ The test…   │
 │   ▌● 44c1aa  claude · sonnet   ~/ws/h7/docs     idle     │ ✓ Ran cargo…  │
 │   ▌○ 0d0d0d  claude · opus     ~/old            exited   │               │
 ╰──────────────────────────────────────────── enter open · n new · x close ╯
```

- Each row: an identity swatch `▌` (colour hashed from the session id into a
  6-colour set, never from its position: Codex), the state glyph (spinner
  running, `?` needs you when `pending_approvals > 0`, `●` idle, `◌`
  starting, `○` exited), the id, `backend · model`, the cwd shortened from
  the middle, and the state word. The selected row has `›` and `bg.select`.
- **Filter**: `/` starts a filter that matches id, cwd, backend and model.
  `n`, `x`, `j` and `k` stay as single keys, as today. Esc first clears the
  filter and then closes.
- **Preview pane** (100 columns or more): the last rows of the selected
  session's transcript, if the client already holds it. Otherwise it says
  `open to load`.
- The keys and their behaviour are unchanged otherwise (Up/Down/k/j, Enter,
  n, x, Esc).

### 8.2 Help (F1, /help)

A centred card shows key groups (Input, Transcript, Sessions, Approval,
Panels) as rows of a key chip followed by a description, and then the
commands with their sources. It is laid out in 2 columns at 100 columns or
more and 1 column at 80. As today, every key comes from `keys::HELP`, and the
test that every key is listed stays.

### 8.3 Screensaver

The screensaver is unchanged. It remains H7's signature, and the accent of
the whole UI now follows the same palette (§9).

## 9. Colour

### 9.1 The hour accent

H7 already paints its mark and screensaver with a time-of-day palette:
indigo at night, rose and gold at dawn, cyan and mint by day, pink and amber
at dusk. The overhaul makes that palette the identity of the whole UI. The
`accent` token is the palette's second stop for the current hour, lifted to
the contrast floor (the existing `rgb()` in `theme.rs`). So the UI is cyan at
noon and coral at dusk. This is something no reference does, and it costs
nothing. `accent = "fixed:#RRGGBB"` in config pins it. Only the accent
(and the session card's two letters) follow the hour. Every semantic colour
is fixed, so meaning never drifts.

### 9.2 Tokens

Text tokens must meet **≥ 4.6:1** against *every background they are drawn
on* (the existing test, extended from "on black" to "on each surface").
`line` and the backgrounds are not text and are exempt. `fg.dim` is never
drawn on `bg.select`, where the selected row uses `fg.muted` instead.

| Token | Dark | Light | Used for |
|---|---|---|---|
| `fg.text` | terminal default (mockups `#e4e6ee`) | terminal default (`#1d2030`) | prose, input |
| `fg.muted` | `#a3a7b8` | `#4f5466` | tool output, descriptions, hint words |
| `fg.dim` | `#868a9c` | `#585d6f` | turn numbers, meta, notices, elbows |
| `accent` | hour stop 2 (noon `#3fd6ff`, dusk `#ff8f6b`, night `#9b8cff`, dawn `#ffb07a`) | the same, darkened to ≥ 4.6 on white (noon `#005fa8`, dusk `#a63a18`, night `#5040d0`, dawn `#9a4216`) | `›`, `◆`, spinner, selection, headings, links |
| `code` | `#d9b8ff` | `#7b3fb8` | inline code, command subjects |
| `ok` | `#5ad48c` | `#146c34` | `✓`, allowed, strings in code |
| `warn` | `#f0c45c` | `#7d5200` | `?`, slow, warnings, numbers in code |
| `err` | `#ff6e6e` | `#b81d29` | `✗`, denied, errors |
| `fg.add` | `#7fe3a3` | `#17663a` | `+` sign, `+A` counts |
| `fg.del` | `#ff9a9a` | `#b0222c` | `−` sign, `−R` counts |
| `on.accent` | `#000000` | `#ffffff` | chip text on ok/err/accent |
| `line` | `#3d4459` | `#c9cedb` | rules, borders, frames (not text) |
| `bg.user` | `#1c2030` | `#eef1f7` | user turns, input band |
| `bg.raised` | `#171a24` | `#f6f7fa` | popups, toasts, overlay cards |
| `bg.select` | `#262b40` | `#e3e8f4` | selected rows, browse cursor |
| `bg.add` / `bg.add.emph` | `#13301f` / `#1f4a2e` | `#dff6e5` / `#b9ecc6` | added rows / changed words |
| `bg.del` / `bg.del.emph` | `#3b1519` / `#5c1f25` | `#fce8e8` / `#f6c4c4` | removed rows / changed words |

Measured (WCAG 2): `fg.dim` dark is 6.1 on black, 4.7 on `bg.user` and 4.7
on `bg.del`. Night accent dark is 5.1 on `bg.select`. Light `ok` is 5.3 on
`bg.select`. The plan's Task 1 makes these checks a test that covers every
hour.

Session identity swatches (not text): `#7aa2ff #ff8fc8 #ffb86b #6fe0d0
#c39bff #d8cf6a`.

### 9.3 Choosing a theme and degrading

- `--theme dark|light`, `H7_THEME`, or `theme` in config. The default is dark,
  or light when `COLORFGBG` says the background is light (`…;15` or `…;7`).
  H7 does not send an OSC 11 query: it needs a round-trip read before the
  first frame and is unreliable over Windows ConPTY.
- **Truecolor**: everything as above. **256 colours** (no `COLORTERM`
  truecolor): RGB values are sent as they are, and ratatui and the terminal
  map them, which every supported terminal does. **No colour** (`--no-color`,
  `NO_COLOR`): `Style::default()` everywhere, unchanged from today. Bands and
  tints disappear, selection shows `›`, and every state keeps its glyph or
  word.

## 10. Glyphs

Every glyph is one cell wide (`unicode-width` 1, East Asian ambiguous counted
as 1). The ASCII set is used with `--ascii`, `H7_ASCII=1`, `TERM=linux`, or
on Windows when neither `WT_SESSION` nor `TERM_PROGRAM` is set (the legacy
console host). A test renders every mockup state in ASCII mode and asserts
that every cell is 0x20-0x7E.

| Role | Unicode | ASCII |
|---|---|---|
| prompt, selection, user turn | `›` | `>` |
| assistant | `◆` | `*` |
| thinking | `∴` | `~` |
| child elbow | `╰` | `` ` `` |
| spinner | `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏` | `\|/-\` |
| reduced-motion spinner | `◌` | `o` |
| done / allowed | `✓` | `+` |
| failed / denied / error | `✗` | `x` |
| interrupted | `■` | `#` |
| pending / needs you | `?` | `?` |
| warn notice | `!` | `!` |
| info notice, separator | `·` | `-` (notice), `\|` (separator) |
| context | `+` | `+` |
| relay | `↪` | `>` |
| custom (plugin) item | `◇` | `o` |
| state dots | `●` `◌` `○` | `*` `.` `o` |
| queued | `↳` | `>` |
| removed sign | `−` | `-` |
| hunk gap, elision | `⋮` `…` | `:` `...` |
| scroll | `↑` `↓` | `^` `v` |
| rules and frames | `─ │ ╭ ╮ ╰ ╯` | `- \| + + + +` |
| swatch | `▌` | `\|` |
| guard bar | `▰ ▱` | `# .` |
| streaming cursor | `▍` | `_` |

No emoji anywhere. Plugin text is shown as given (sanitised as today).

## 11. Keyboard map

What changes is marked **new**. Everything else is unchanged.

| Key | Normal | Notes |
|---|---|---|
| Enter | send / run command / queue while running | never approves |
| Shift+Enter, Alt+Enter, Ctrl+J | newline | |
| Esc | close popup → leave browse → interrupt turn → clear input | footer says which |
| Ctrl+C | interrupt; idle: twice in 2 s quits | |
| Ctrl+D | quit on empty input | |
| Ctrl+N / Ctrl+S / Ctrl+W | new / switcher / close session | Ctrl+W stays "close" |
| Tab | complete in popup / complete `/name` | |
| Shift+Tab | **new**: cycle the backend's modes (M5 `SetMode`), shown in the footer | only if the backend declares modes |
| Up, Down | history / row above, below; popup selection | |
| Ctrl+R | **new**: history search | |
| Ctrl+A/E, Ctrl+U/K, Alt+B/F, Alt+Backspace | **new**: readline editing | |
| Ctrl+←/→ | word move | |
| Ctrl+O | **new**: expand / collapse all | |
| Ctrl+↑ | **new**: browse mode (↑/↓ move, Enter/Space toggle, Esc back) | |
| Alt+↑ / Alt+↓ | **new**: previous / next user prompt | |
| PageUp/PageDown, wheel, End, Ctrl+End | scroll / follow | |
| F1 | help | |
| F2 | panel focus (M8) | |
| y / n, Esc / v | approval: allow / deny / details | after the 1 s guard |

Plugin key bindings (M5 `h7.key`) keep their M8 resolution order. The help
lists them in a "Plugin keys" group.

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
- **Overlay** panels are the same centred `bg.raised` card as the switcher,
  titled `plugin · Title`, with the picker sharing the slash popup's
  list component (one list widget for everything, as Codex does).
- **Widgets**: `list` and `picker` use the shared list (selection `›` +
  `bg.select`). `table` uses the markdown table style. `progress` is
  `▰▰▰▱▱ 60%` in accent. `text` uses spans with tokens.
- **Style tokens** map as: Text → `fg.text`, Dim → `fg.dim`, Accent →
  `accent`, Title → bold `fg.text`, Code → `code`, Ok/Warn/Error →
  `ok`/`warn`/`err`. The token set is unchanged, so the M8 protocol is
  unchanged.
- **Toasts**: up to 3 at the top right, on `bg.raised`, with a 1-cell `▌`
  bar in the level colour and a `plugin · ` prefix. They are 4 s each and
  click-free.
- **Custom events**: the `◇` gutter, then the plugin's stored lines.
- Every panel title starts with the plugin's name (M8 decision 8). Panels
  never draw over the status rule, input or footer.

## 13. What stays

- Approval safety rules and their tests, word for word.
- The `terminal too small` floor, `--no-color` and `NO_COLOR` behaviour, and
  the plain-text output of `run`/`attach`/`send`/`approve` (`render.rs` is
  untouched).
- The transcript cap of 10 000 items, the screensaver, the multi-session
  switcher, help from `keys::HELP`, the plugin approval bar's keys, and M8's
  focus order.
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
| Diff tints on full rows, word-level emphasis on 1:1 changes | Claude Code, Codex (tints), pi (word diff) |
| Diff preview computed from the input before the tool runs | pi |
| Approval card docked over the input, receipt rows | Codex, Claude Code |
| Key chips in the approval card | jcode |
| Visible guard bar | H7's own (its 1 s guard) |
| Numbered user turns, sticky prompt | jcode |
| User turns and input on the same tinted band | Codex, pi |
| Working indicator inside the rule above the input | pi |
| Phase from activity, shimmer, reduced-motion fallbacks, elapsed + tokens + esc hint | Codex, Claude Code, jcode |
| Calm phase words, no whimsy | H7's own |
| Contextual footer hints that say what Esc does | Claude Code, Codex |
| Slash popup above the input, fuzzy, descriptions, source tag | Codex, pi, jcode |
| Argument completion with `(current)` | Codex (pickers) on M5 declared args |
| Paste tokens, queued-message preview | Claude Code, pi, jcode |
| Ctrl+R history search, readline keys | Claude Code, Codex, pi |
| Ctrl+O expand all + per-item browse mode | pi/Codex (expand), Claude Code (lesson in "avoid") |
| Markdown: code frame, headings, inline code without background | jcode (frame), Codex/Claude Code (inline), pi (headings) |
| Streaming commits at newline boundaries | Codex |
| Equal-lightness token palette checked for contrast on each surface | pi (OKHSL method), Codex (contrast checks) |
| Hour-driven accent | H7's own (screensaver palette) |
| Identity swatch hashed from session id | Codex |
| Sidebar with only a left border | jcode |
| Monochrome glyph set with ASCII fallbacks | jcode (glyphs), Codex (degradation) |
| One list widget for popups, pickers, switcher, M8 pickers | Codex |

## 15. Not in this overhaul

Inline scrollback mode, `$EDITOR` handoff, clipboard copy (needs the OSC 52
feature of crossterm, which is not enabled), image paste, vim mode, a
rewind/fork picker (no backend support), mouse selection inside H7 (Shift+drag
works in every supported terminal), and margin HUD widgets. Each can be added
later without changing this design.

## 16. Mockups

Hand-drawn SVGs on an exact cell grid (9x18 px per cell) using the dark
palette of §9.2. The accent hour is shown in each caption.

| File | Shows | Grid |
|---|---|---|
| `ui-mockups/01-idle.svg` | session card, a finished turn, exploring group, turn end, idle rule, placeholder, footer | 100x30, noon |
| `ui-mockups/02-working.svg` | sticky prompt, inline diff preview, running tool with slow duration, streaming prose with cursor, queued preview, working rule with shimmer, "queues behind turn 3" | 100x30, noon |
| `ui-mockups/03-diff.svg` | multi-file edit with line numbers, word emphasis, hunk gap, collapsed second file, failure reason, retry | 100x30, noon |
| `ui-mockups/04-approval.svg` | receipt row, waiting row, approval card with reason and key chips, input still live | 100x30, dusk |
| `ui-mockups/04b-approval-guard.svg` | the card during the 1 s guard: chips asleep, wait bar | 100x8, dusk |
| `ui-mockups/05-slash-popup.svg` | slash popup over the transcript, fuzzy-matched letters, sources, argument hint, command rule label | 100x30, noon |
| `ui-mockups/05b-argument-completion.svg` | enum argument completion with `(current)` | 100x12, noon |
| `ui-mockups/06-session-switcher.svg` | switcher card with swatches, state glyphs, needs-you count, preview pane | 100x30, night |
| `ui-mockups/07-narrow-80x24.svg` | narrow layout, code frame with lexical tint, running read, notice | 80x24, night |
| `ui-mockups/08-ascii-80x24.svg` | ASCII fallback: every cell 0x20-0x7E, approval card in ASCII frames | 80x24, noon |
