# H7 UI lab: variant brief

H7 is a full-screen terminal app for chatting with a coding agent (Claude
Code under the hood). We are exploring its look. Each variant is a static
HTML mockup of the TUI, viewed in the gallery at http://127.0.0.1:8787.

## Files

One folder per variant: `variants/<id>/` with
- `index.html`: the mockup (self-contained: inline CSS, no JS needed, no
  external fonts or images).
- `meta.json`: `{"title": "...", "direction": "...", "notes": "one or two
  sentences: the idea and what makes it different"}`.

`<id>`: `<batch>-<nn>`, e.g. `min-03`. Never overwrite another batch's
folders.

## The mockup must be honest to a terminal

- A grid of **120 columns x 40 rows** of monospace character cells. Font:
  `"Cascadia Mono", Consolas, monospace`, 14px, line-height 1.25. Size the
  page so the grid fills the iframe: `html,body{margin:0;background:#0c0c0c}`
  and the `<pre>` scales to the viewport width (use `font-size: calc(100vw / 120 / 0.6)` or similar so all 120 columns fit).
- Default terminal colours: background `#0c0c0c`, foreground `#cccccc`
  (Windows Terminal). Text may use any foreground colour (truecolor), bold,
  dim, italic, underline, strikethrough, reverse.
- A cell may have a background colour, but **painting large areas is
  discouraged**: the owner disliked a painted app background. If a variant
  paints backgrounds (panels, bars, bubbles), say so in `notes`.
- Only characters that exist in Cascadia Mono: ASCII, box drawing
  (`─│┌┐└┘├┤┬┴┼╭╮╰╯═║╔╗╚╝╠╣`), blocks (`█▀▄▌▐░▒▓`), and common symbols like
  `● ○ ◆ ◇ ▸ ▹ ► ❯ › • · … ↑ ↓ ← → ✓ × ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ★ ☆ ♦ ¶ §`.
  Not available: `✗ ⎿ ✻ ✢ ✳ ✶ ✽ ⇧ ☐ ☒` and emoji.
- No CSS borders, rounded corners, shadows, gradients across cells, font
  sizes, or images. Everything is characters in the grid.

## What each mockup shows

Show **two screens stacked vertically** in the page, each 120x40, with an 8px
gap: (1) the **start screen** (empty chat), and (2) a **chat in progress**.
Use this exact content so variants are comparable:

Start screen: the app name `h7`, version `v0.1.0`, folder
`~\Documents\workspaces\h7-test`, model `opus 5.5`, ways to start (type a
message; `ctrl+r` recent chats; `/` commands; `?` shortcuts), and recent
chats: `fix login button` 2m ago, `add goodbye function` 1h ago,
`refactor parser` yesterday, `write the release notes` 3d ago. Plus the input.

Chat screen, in order:
1. User: `make hello.py take a name`
2. Agent: tool read `hello.py` (6 lines); tool edit `hello.py` (+2 −1) with
   a small diff (`-    print('hello')` / `+    name = sys.argv[1] if len(sys.argv) > 1 else 'world'` / `+    print(f'hello, {name}')`); tool run `python hello.py Ada` → `hello, Ada`; then text:
   "I'll update **hello.py** to read a name from the command line." , a
   heading "What changed", two bullets ("reads the **first argument** with
   `sys.argv`", "falls back to `world` when none is given"), and a 4-line
   python code block.
3. User: `now run the tests`
4. Agent, **in progress**: tool run `cargo test` running (spinner), with
   the working indicator showing it's busy (`12s`, esc to interrupt).
5. The **`/` command menu open** above the input, with the user having typed
   `/mo`: rows `/model` "switch the model" (h7), `/mode` "switch the
   permission mode" (h7), and dim non-matching context if the design shows
   it. Sources: `h7`, `claude`, `user`, `skill`.
6. Status somewhere: `opus 5.5`, `12% context`, `$0.04`, mode `default`.

The user's and the agent's messages must be **easy to tell apart**.

## Taste notes from the owner (so far)

- Wants a **proper full-screen app**, input pinned at the bottom.
- Rejected: painted Tokyo Night background; looking "too much like Claude
  Code"; a plain log; floating input mid-screen; a "Welcome to H7!" box;
  commands menu below the input.
- Liked the idea of: a top bar, Neovim-like calm start screen, its own
  identity, cyan/teal accent (open to others in exploration).
- References they named: t3code, jcode, Claude Code CLI, Codex CLI,
  opencode, Neovim.

Be bold and varied: each variant should be a genuinely different idea, not
a recolour. Polish matters: alignment, spacing, rhythm, restraint.
