# themes

Six themes for the terminal UI, and `/theme`, a picker that puts a theme on
screen as soon as you choose it and keeps it only if you say so.

```
h7 registry update
h7 plugin install themes
```

## The themes

Every theme has a dark and a light shade; h7 picks the one that suits your
terminal (`--theme`, `H7_THEME` or `COLORFGBG`). They colour text only: the
background stays your terminal's own, so each colour was checked against
two dark backgrounds (`#0f1117` and `#1e1e1e`) and, for the light shade,
white and off-white (`#f5f5f5`).

| Theme | What it is |
|---|---|
| `dusk` | Warm amber and rose. The accent is a fixed amber instead of the hour's colour. |
| `frost` | Cool arctic blues, after Nord, brightened where Nord's red and purple read poorly on black. |
| `paper` | Ink on cream for light terminals (vermilion accent, blue marker), sepia tones at night. |
| `contrast` | High contrast: every text colour at least 7:1 (WCAG AAA), white or black text, pure signal colours. |
| `moss` | Earthy greens and browns, after Gruvbox. |
| `mono` | Greys and one quiet blue. Colour only where it means something: errors, diffs, the accent, and soft tints for the six session colours, which must tell sessions apart. |

Every text colour (agent prose, your messages, dim text, code, the ok,
warning, error and diff colours, the accent and the six session colours)
has a contrast of at least 4.6:1 on both reference backgrounds, like the
built-in `ember`, and your message stays above 7:1 on its band.

## What it does

- **Installs the themes** into `<h7 home>/themes/` when it loads. A theme you
  have edited is never overwritten: the plugin keeps a copy of what it wrote
  in its data folder, and replaces a file on an update only while it is still
  exactly that copy. `/theme reset` brings the originals back.
- **`/theme`** opens a picker of every theme (the built-in `ember`, these six,
  and any theme file of your own) with a line on what each one is. Enter puts
  the theme on screen at once, in every open window, then asks: **Keep**,
  **Try another…** or **Back to** the one you had. Esc goes back to the one
  you had.
- Choosing sets the top-level `theme = "<name>"` of `config.toml` (in your
  profile folder when you use one). An existing line keeps its comment;
  without one, the line goes under a commented-out `# theme = ...`, else
  before the first table with a blank line after it. Nothing else changes.

## Commands

| Command | What it does |
|---|---|
| `/theme` | Open the picker. |
| `/theme <name>` | Switch to a theme directly. |
| `/theme list` | List the themes; `*` marks the one in use. |
| `/theme reset [name]` | Put back the original of one theme, or of all six. |

## Making your own

Start from one of these: copy `<h7 home>/themes/dusk.toml` to a new name and
change what you like. `h7 theme dump ember` prints every token with the
built-in values, and `h7 theme list` shows any mistake in a file. Theme
files reload as you save them.

## Permissions

| Permission | Why |
|---|---|
| `fs.read = ["{plugin}/themes"]` | Reads the themes it carries. |
| `fs.write = ["{home}/themes"]` | Installs them. |
| `fs.write = ["{home}/config.toml", "{home}/profile/config.toml"]` | `/theme` sets the `theme` line. |
| `fs.write = ["{data}"]` | A copy of what it installed, to tell your edits from its own files. |

## Tests

`h7 plugin test h7-plugins/plugins-source/themes` runs `tests/*.luau`
against the fake backend. The test server's home has no themes folder and no
`config.toml`, so the tests cover the commands' answers there (list, unknown
names, names with a path, reset without the folder, completion). Installing,
updating, keeping an edited theme and switching were checked by hand against
a home that has both.

## Waiting for

- **The themes folder.** h7 does not create `<h7 home>/themes` yet, and a
  plugin can only write inside folders that exist. Until it does, the plugin
  says so (in its log and on `/theme`); create the folder and run
  `/theme reset`.
- **A theme API** (GAP-13 in the plugins design: `h7.ui.theme.list`,
  `preview`, `set`). With it the picker could preview a theme as you move
  through the list, before you press Enter, and set it without writing
  `config.toml`.
