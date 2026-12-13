# Input hooks

Plugins can take part in what you type before it reaches the agent: richer
completion for command arguments, `@` mentions that bring context, and a
pre-send hook that can rewrite or refuse a message. All three are registered
while `init.luau` runs and need no grant. Test for them with
`h7.has("rich_completion")`, `h7.has("mention")` and `h7.has("on_submit")`.

## Rich completion

A command argument's `complete = fn(prefix, ctx)` (see
[Declared arguments](api.md#declared-arguments)) may return items instead of
plain strings:

```lua
complete = function(prefix, ctx)
    return {
        { value = "fix-parser", label = "fix-parser", detail = "branch, 2 commits ahead" },
        "main",
    }
end
```

`value` is what is inserted; `label` (default: the value, at most 80
characters) and `detail` (at most 120) are what the popup shows. At most 100
items, within 100 ms.

## Mentions

`h7.mention(name, spec)` adds a provider to the `@` popup, beside file
completion.

```lua
h7.mention("issue", {
    description = "GitHub issues",
    complete = function(query, ctx)
        return { { value = "123", label = "#123 parser crash", detail = "open" } }
    end,
    expand = function(value, ctx)
        return "Issue #" .. value .. ":\n" .. fetch_issue(value)
    end,
})
```

- `complete(query, ctx)` returns items for what you typed after `@` (at most
  50 per provider, within 150 ms).
- `expand(value, ctx)`, when given, runs when the message is sent, for each
  mention of this provider still in the text: the string it returns is
  attached to the message as context (from the plugin). `nil` adds nothing.
  It has 500 ms; at most 8 mentions of one message are expanded.
- A provider name follows the command-name rule (`a-z`, `0-9`, `_`, `-`,
  starting with a letter, at most 32). A plugin has at most 4 providers, and
  a name an earlier plugin holds is not available to a later one.
- A failing `complete` or `expand` is logged and gives nothing; it counts no
  fault.

## The pre-send hook

`h7.input.on_submit(fn)` sees every message you send from a window or with
`h7 send`, and the first prompt of a session you create, before it is
recorded. One per plugin; plugins run in chain order, each seeing what the
previous one returned.

```lua
h7.input.on_submit(function(text, ctx)
    if string.find(text, "rm %-rf /") then
        return false, "that looks dangerous"
    end
    if string.sub(text, 1, 3) == "!! " then
        return "Be brief. " .. string.sub(text, 4)
    end
    return nil  -- keep it
end)
```

| Return | Effect |
|---|---|
| `nil` or `true` | Keep the text. |
| a string | Replace the text (not empty, at most 1 MiB). The session records which plugins rewrote it. |
| `false, reason` | Refuse the message. It is not sent; the window puts your text back in the input and shows the reason (at most 200 characters). |

`ctx` is a tool's `ctx` (see [ctx](api.md#ctx)): `ctx.session` is the
session's id, `nil` for the prompt of a session being created. The `ctx` of
`complete` and `expand` is the same.

- Each plugin has 100 ms and the whole chain 300 ms. A raise, a bad return
  or an overrun keeps the text and counts a fault.
- Messages from plugins and agents (`ctx.send`, `h7.sessions.send`,
  AgentTunnel) and commands never pass through it.
