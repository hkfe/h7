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
  and any theme file of your own) with a line on what each one is. Enter
  previews the theme on your window only, then asks: **Keep**, **Try
  another…** or **Back to** the one you had. Esc goes back to the one you
  had. Nothing is saved until you keep one.
- Keeping a theme, or `/theme <name>`, has h7 set the top-level
  `theme = "<name>"` of `config.toml` (in your profile folder when you use
  one), changing only that line; every open window then redraws with it.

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
| `fs.write = ["{data}"]` | A copy of what it installed, to tell your edits from its own files. |
| `themes = true` | `/theme` previews a theme on your window and sets the one you keep (`h7.ui.theme`). |

It needs an h7 with the theme API (`h7.ui.theme`); older ones refuse the
`themes` permission and do not load it. Version 0.1.0 works there.

## Tests

`h7 plugin test h7-plugins/plugins-source/themes` runs `tests/*.luau`
against the fake backend. The test server's home has no themes folder, so
the tests cover the commands' answers there (list, switching to `ember`,
unknown names, names with a path, reset without the folder, completion).
Installing, updating, keeping an edited theme and previewing were checked by
hand against a home that has the folder.

## Waiting for

- **The themes folder.** h7 does not create `<h7 home>/themes` yet, and a
  plugin can only write inside folders that exist. Until it does, the plugin
  says so (in its log and on `/theme`); create the folder and run
  `/theme reset`.
- **Previews while moving.** The picker cannot tell a plugin which row is
  highlighted, so a theme is previewed when you press Enter, not as you move
  through the list.
