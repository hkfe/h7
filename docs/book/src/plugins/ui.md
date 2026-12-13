# Plugin UI

A plugin can add panels, overlays, toasts, a top bar, a status line, inline
pickers and its own transcript items to the window. It needs no permission for this. H7 ships no plugins: this page
describes what a plugin you write or install can show.

The server holds every panel's state, so every window shows the same panels,
a new or reconnected window gets them at once, and no plugin code runs while
a window draws. The `h7` window draws panels; `h7 attach` and `h7 run` print
only a custom item's first line.

## Regions

| Region | Where | Made with |
|---|---|---|
| `sidebar` | A column at the right edge, shown only when the terminal is at least 80 columns wide. Default width 32, at least 16 and at most 40% of the screen. | `h7.ui.panel` |
| `bottom` | Rows between the transcript and the input (default 8). | `h7.ui.panel` |
| `overlay` | A modal on one window. | `ctx.overlay` |
| `header` | The top bar: one row of segments, no rows while no plugin fills it. | `h7.ui.header` |
| `statusline` | The row under the input: one row of segments, no rows while empty. | `h7.ui.statusline` |
| `inline` | A picker or an input line that takes over the area above the input, like `/permissions` does. | `h7.ui.pick`, `h7.ui.prompt` |

The transcript, input and approval card are unchanged; panels only take
space beside them. **Every panel's title, and every inline picker's, carries
the name of the plugin that owns it** (a picker's starts with `[plugin]`), so
neither can pass for part of H7.

## Widgets

A *line* is a string, a span `{ text, style? }`, or an array of either. A
style is one of the tokens `text`, `dim`, `accent`, `title`, `code`, `ok`,
`warn`, `error`: never a colour, the theme chooses. With `--no-color`
nothing is styled and the selected row is marked with `▸`.

```lua
{ type = "text", lines = { "hello", { { text = "ok", style = "ok" }, " done" } } }
{ type = "list", items = { { id = "a", text = "Row", hint = "right side" } }, empty = "nothing" }
{ type = "picker", placeholder = "filter", items = { { id = "a", text = "Option" } } }
{ type = "table", columns = { { title = "Name", width = 12 }, { title = "State" } },
  rows = { { id = "r1", cells = { "build", { text = "failed", style = "error" } } } } }
{ type = "progress", value = 0.4, label = "indexing" }   -- value nil: unknown
{ type = "diff", text = h7.exec("git", { "diff" }).stdout }
```

### Diffs

A `diff` widget shows a diff the way the window shows an agent's edits: a
row naming each file with its `+added −removed` counts, then line numbers,
`+` and `−` signs, and changed lines on a faint green or red background, with
the changed words marked when one line replaced another. `text` is `git diff`
output (several files are fine), a bare `@@` hunk, a Codex patch
(`*** Begin Patch`), or just lines starting with `+`, `-` or a space. It is at
most 60 KiB.

In a bottom or sidebar panel, `/panels` focuses it and the arrows scroll it;
in an overlay the arrows, PageUp, PageDown, Home and End scroll at once, and
Enter or Esc closes it (`on_submit` gets `nil`). A diff shows only on windows
that can draw one, the ones with the `ui_diff` capability (`h7.has("ui_diff")`
says the server takes them): `ctx.overlay` raises `invalid_argument` for a
window without it, and such a window hides a diff panel.

```lua
h7.command("diff", function(path, ctx)
    local out = h7.exec("git", { "diff", "--", path })
    ctx.overlay({ id = "diff", title = "git diff " .. path,
                  widget = { type = "diff", text = out.stdout } })
end)
```

## Functions

| Function | What it does |
|---|---|
| `h7.ui.panel{ id, region, title?, order?, width?, height?, session?, widget, on_select?, on_submit?, on_cancel? }` | Creates or replaces a `sidebar` or `bottom` panel. With `session`, it shows only while that session is the window's active one. |
| `h7.ui.update(id, widget)` | Replaces a panel's widget. An update that changes nothing sends nothing, so a timer may call it freely. `not_found` for an unknown panel. |
| `h7.ui.remove(id)` | Removes a panel. |
| `h7.ui.notify(text, { level?, timeout_ms? })` | A toast in every window; level `info`, `warn` or `error`. Returns `false` past 3 per 5 s. |
| `h7.ui.formatter(name, fn)` | While loading: `fn(data)` returns a string, an array of lines or `{ lines?, diff }`, to show the plugin's custom item `name` in transcripts. |
| `h7.ui.header(segments, { id?, priority?, session? })` | Sets this plugin's part of the top bar (`id` defaults to `header`; a plugin may hold several). An empty list removes it. A call that changes nothing sends nothing. |
| `h7.ui.statusline(segments, { id?, priority?, session? })` | The same for the status line (`id` defaults to `statusline`). |
| `h7.ui.pick{ title?, items?, text?, on_pick?, on_cancel?, client?, id?, placeholder?, session? }` | Opens an inline picker. `items` are strings or `{ label, hint?, value? }`; `on_pick(value, ctx)` gets the item's `value` (any Luau value; the label when there is none). With `client = ctx.client` it shows on that window only; without, on every window, and the first answer closes it everywhere. Typing filters, Enter picks, Esc cancels. |
| `h7.ui.prompt{ title?, placeholder?, initial?, on_submit?, on_cancel?, client?, id?, session? }` | An inline input line; `on_submit(text, ctx)`. |
| `h7.ui.clear(region, id?)` | Removes this plugin's `header`, `statusline` or `inline` picker (`id` as above; a picker's defaults to `pick`). Returns whether something went. |
| `h7.ui.focused(session?)` | Whether a window has your attention: its terminal has the focus. With `session`, only a window showing that session counts. See [Window focus](#window-focus). |

Handlers receive `(item, ctx)`. In a handler or a command, `ctx` also has:

| Field | What it does |
|---|---|
| `ctx.overlay{ id, title?, widget, on_select?, on_submit?, on_cancel? }` | An overlay on the window that acted, only. |
| `ctx.notify(text, opts?)` | A toast on that window only. |
| `ctx.emit(name, data)` | Records a custom item in the session, shown with the plugin's formatter. |
| `ctx.switch_session(id)` | Makes that window show another session. |

`ctx.overlay` and `ctx.notify` raise `invalid_argument` when the window shows
no plugin UI: nothing would show there.

## Window focus

`h7.ui.focused(session?)` tells a plugin whether you are looking: true when
a window's terminal has the focus (and, with `session`, that window shows the
session). A notification plugin uses it to stay quiet while you watch:

```lua
h7.on("turn_completed", function(event, ctx)
    if not h7.ui.focused(ctx.session) then
        h7.os.notify({ title = "Turn done", body = "the agent finished" })
    end
end)
```

The window learns it from the terminal's focus reports, which most terminals
send (Windows Terminal, iTerm2, kitty, WezTerm, Alacritty, GNOME Terminal,
tmux with `focus-events on`). Until a terminal has sent one, a key, paste or
click counts as focus for 30 seconds. A window that cannot tell, a window
without the `ui_focus` capability and a server with no window all count as
unfocused, so a plugin errs on the side of telling you. `h7.has("ui_focus")`
says the server takes focus reports.

## Free text in a picker

`text = { placeholder?, initial?, label? }` (or `text = true`) ends the
picker's list with a `label` row (default `Other…`) that turns the picker
into an input line; `on_pick` then gets `{ text = "<what was typed>" }`.
Without `items` the picker is a plain prompt, which is what `h7.ui.prompt`
is. Typed input needs a window with the `ui_text` capability (the `h7`
window has it); on one without, `h7.ui.pick` raises `window <n> cannot take
typed input`. Test for it with `h7.has("pick_text")`.

```lua
h7.command("branch", function(_, ctx)
    h7.ui.pick({
        client = ctx.client,
        title = "Branch",
        items = { "main", "staging" },
        text = { label = "Other branch…", placeholder = "name" },
        on_pick = function(choice, ctx)
            local name = if type(choice) == "table" then choice.text else choice
            ctx.notify("switching to " .. name)
        end,
    })
end)
```

No picker or other UI call can change the permission mode: only you do, with
`/permissions`, Shift+Tab or `--permission-mode`.

## Bars

A segment of `h7.ui.header` or `h7.ui.statusline` is a string or a table:

| Field | Meaning |
|---|---|
| `text` | What it says. With `value`, a template: `{}` stands for the value (without `{}` the value follows the text). |
| `value` | A live value the window keeps current, with no plugin code running: `session_id`, `session_name` (its `role` label, else its short id), `cwd`, `cwd_name`, `model`, `mode`, `backend`, `state`, `git_branch`, `sessions` (how many), `running` (how many work on a turn), `queued`, `status` (the `h7.status` segments), `hints` (the keys that do something now) and `version`. A segment whose value is empty is not shown. |
| `tone` | A style token; `fg` and `bg` take a token or `#rrggbb` (ignored with `--no-color`). |
| `bold`, `italic`, `underline` | Booleans. |
| `align` | `left` (default), `center` or `right`. |
| `priority` | Which segments stay when the row is too narrow: the lowest go first. Defaults to the call's `priority`. |
| `command` | A slash command line (`"/diff staged"`) that a click on the segment runs in the window's active session, as if you had typed it; what you were typing stays in the input. Any command works, H7's own (`/jobs`) or a plugin's. A command no one has is named in the status line. Windows with the `ui_actions` capability run them (`h7.has("ui_actions")`); others draw the segment as usual. |

Segments are drawn as they are, with no space between them. Several
plugins' bars share the row in order of `priority` (highest first, then by
plugin name). Plugins never draw over the red `bypass` tag: it is on the
input row, not in a bar.

```lua
h7.ui.header({
    { text = " h7 ", tone = "accent", bold = true },
    { value = "session_name", text = " {} ", tone = "dim" },
    { value = "model", text = " {} ", align = "right" },
}, { priority = 10 })

h7.ui.statusline({
    { value = "mode", text = " {} ", tone = "dim" },
    { value = "git_branch", text = " on {} ", tone = "accent", command = "/diff" },
    { value = "hints", text = "{} ", align = "right", tone = "dim", priority = -1 },
})
```

## Custom transcript items

`ctx.emit(name, data)` records an event in the session's log. Every client
shows it with the plugin's formatter, always under a `[plugin/name]` line and,
in the window, with every line behind a `│` gutter, so it cannot pass for
your text or the agent's. `h7 attach` and `h7 run` print
`[plugin/name] first line`.

```lua
h7.ui.formatter("deploy", function(data)
    return { { { text = "deployed ", style = "ok" }, data.target } }
end)

h7.command("deploy-note", function(target, ctx)
    ctx.emit("deploy", { target = target })
end)
```

A formatter that returns `{ lines?, diff }` shows the lines, then the diff
as a `diff` widget draws it (still behind the gutter), with its first 8
changed lines until you open the item (Enter in browse mode, or a click).
`h7 attach` and `h7 run` print the lines only.

```lua
h7.ui.formatter("suggestion", function(data)
    return { lines = { { text = "Suggested change", style = "title" } }, diff = data.patch }
end)
```

## Themes

`h7.ui.theme` reads and picks the terminal UI's theme: the built-in `ember`
or a file in `~/.h7/themes` (see [Themes and glyphs](../window.md#themes-and-glyphs)).

| Function | What it does |
|---|---|
| `h7.ui.theme.list()` | `{ { name, description?, builtin } }`: `ember` first, then the files by name. `description` is the text after the `:` of the file's first line (`# paper: A light theme.`). |
| `h7.ui.theme.get()` | The theme `config.toml` picks, or `"ember"`. |
| `h7.ui.theme.preview(name?, { client? })` | Draws window `client` (every window without one) with `name` until another preview, `preview(nil)` or `set`. `config.toml` is not changed. |
| `h7.ui.theme.set(name)` | Writes `theme = "<name>"` into `config.toml`, changing only that line, and ends previews. Every window redraws with it. |

`preview` and `set` need `themes = true` in `[permissions]`; a name that is
not a theme raises `invalid_argument`. Windows from before this API ignore
previews; `h7.has("ui_theme")` tells whether this H7 has it.

```lua
h7.command("try-theme", function(name, ctx)
    h7.ui.theme.preview(name, { client = ctx.client })
    h7.ui.pick({
        title = "Keep " .. name .. "?",
        items = { "Keep", "Back" },
        client = ctx.client,
        on_pick = function(answer)
            if answer == "Keep" then
                h7.ui.theme.set(name)
            else
                h7.ui.theme.preview(nil, { client = ctx.client })
            end
        end,
        on_cancel = function()
            h7.ui.theme.preview(nil, { client = ctx.client })
        end,
    })
end)
```

## Keys

- **`/panels`** (or a key bound to `focus_panels`) moves focus to the next plugin panel; **Esc** returns to the input.
- In a focused list, picker or table: Up and Down, PageUp and PageDown move;
  Enter chooses the row. In a picker, typing filters the rows. In a focused
  diff the same keys scroll.
- An overlay takes the keys at once, and Esc cancels it. **Ctrl+C** cancels
  it too and then does what it always does (interrupts the running turn, or
  quits on a second press), so an overlay can never keep a window from
  interrupting or quitting.

## Example

> **Example, not a feature.** H7 ships no plugins. This one is for reading
> and adapting.

A sidebar listing every session; Enter on a row shows that session in the
window. It reads sessions, so it needs `sessions = "read"`.

```toml
# plugins/sessions-panel/plugin.toml (example)
[permissions]
sessions = "read"
```

```lua
-- plugins/sessions-panel/init.luau (example)
local STATE_STYLE = { starting = "warn", running = "accent", idle = "ok", exited = "dim" }

local function widget()
    local items = {}
    for _, s in ipairs(h7.sessions.list()) do
        table.insert(items, {
            id = s.id,
            text = { { text = string.sub(s.id, 1, 8), style = "title" }, " " .. s.cwd },
            hint = { text = s.state, style = STATE_STYLE[s.state] or "text" },
        })
    end
    return { type = "list", items = items, empty = "no sessions" }
end

h7.ui.panel({
    id = "sessions",
    region = "sidebar",
    title = "Sessions",
    width = 34,
    widget = widget(),
    on_submit = function(item, ctx)
        ctx.switch_session(item)
    end,
})

h7.every(500, function()
    h7.ui.update("sessions", widget())
end)
```

## Limits

- A panel is at most 64 KiB, with at most 2000 items or rows, 500 text
  lines, 16 spans per line, 8 table columns, a 60 KiB diff and a
  64-character title.
- A bar holds at most 32 segments. Bars and inline pickers count as panels.
- A plugin has at most 8 panels and a window at most 4 overlays.
- A toast is at most 200 characters and lasts 0.5 to 30 seconds (4 by
  default).
- Over a limit or with an invalid spec, the call raises an error in the
  plugin.
- A handler has 10 seconds. When it raises, that window shows the error as a
  toast and the plugin is not faulted.
- A panel that cannot be drawn is hidden; the rest of the screen is
  unaffected.
- When a plugin stops, fails, is disabled or reloads, its panels are
  removed; a plugin stopped after faults is announced in a toast.
