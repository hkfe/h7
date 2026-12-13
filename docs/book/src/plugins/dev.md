# Developing and testing plugins

Four commands help while you write a plugin. None of them installs anything.

## h7 plugin dev

```sh
h7 plugin dev ./my-plugin [--yes]
```

Loads the plugin from a folder anywhere on disk into the running server, for
as long as the command runs. It prints the plugin's state and its last 50 log
lines, then reloads the plugin on every save and keeps printing what it logs.
Ctrl+C stops it, and the server forgets the plugin. A plugin that asks for
permissions is approved as usual (`--yes` approves without asking). A plugin
that fails to load stays watched: save to retry.

## h7 plugin test

```sh
h7 plugin test ./my-plugin [--filter NAME] [--yes]
```

Runs the plugin folder's `tests/*.luau` against a throwaway server: a
temporary home, the scripted `fake` backend and only the plugin under test.
It never starts `claude` or `codex` and never touches your home. `--filter`
runs only the tests whose name contains the text; `--yes` grants what
`plugin.toml` asks for without asking. Exit 0 when every test passed.

A test file sees `h7` (for `h7.json`, `h7.now`, `h7.sleep`) and a table `t`:

```lua
-- tests/notes.luau
t.test("/notes lists what /remember saved", function()
    local s = t.session()
    t.command(s, "remember", "we use tabs")
    t.command(s, "notes")
    t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, "we use tabs", 1, true) then
                return true
            end
        end
        return false
    end)
end)
```

| Function | What it does |
|---|---|
| `t.test(name, fn)` | Declares a test. Each test has 60 s. |
| `t.session()` | A new fake session, after its first turn; returns its id. |
| `t.send(s, text)` | Sends a message. |
| `t.turn(s, text, { approve? })` | Sends a message and returns the events of its turn, up to `turn_completed` (waits at most 30 s); with `approve = true` it allows the approvals the turn asks for. |
| `t.script(s, events)` | A turn in which the fake agent emits these events, for example `{ { type = "assistant_text", text = "hi", partial = false } }`. |
| `t.events(s)` | Every event the session has delivered so far. |
| `t.notices(s)` | The text of every notice so far. |
| `t.command(s, name, args?)` | Runs a command; raises `command_failed` if it fails. |
| `t.complete(s, name, args?)` | Tab completions for a command line. |
| `t.approve(s, id, allowed)` | Answers an approval. |
| `t.wait_for(fn, timeout_ms?)` | Calls `fn` until it returns a true value (default 5 s). |
| `t.eq(got, want, msg?)`, `t.ok(value, msg?)` | Assertions; tables are compared deeply. |
| `t.fails(fn, code?)` | Expects `fn` to raise, with error code `code` when given; returns the error. |

The first-party plugins in `h7-plugins/plugins-source/*/tests/` are full
examples.

## h7 plugin logs

```sh
h7 plugin logs <name> [-n N] [--follow]
```

Prints a loaded plugin's recent log lines (what `h7.log.*` and `print`
wrote; the server keeps the last 1000 per plugin). `-n` limits it to the last
N; `--follow` keeps printing new lines until Ctrl+C.

## h7 plugin types

```sh
h7 plugin types ./my-plugin [--force]
```

Writes `h7.d.luau`, Luau definitions of the whole plugin API, into the
folder, for luau-lsp: add the file to `luau-lsp.types.definitionFiles` in
your editor's settings. It needs no server. It refuses to replace a file it
did not write unless `--force`.
