# Examples

> **These are examples, not features.** H7 ships no plugins. Nothing on this
> page is installed, embedded in the binary or enabled by default. Copy one
> into `<home>/plugins/<name>/init.luau` only if you want it, and read it
> first: a plugin runs inside your server.

Each example works with the plugin API available today.

## redact: mask API keys in what the agent says

A hook on `assistant_text` that masks strings that look like keys before they
are recorded or shown.

```lua
-- plugins/redact/init.luau (example)
local patterns = {
    { "sk%-[%w_%-]+", "sk-***" },
    { "ghp_%w+", "ghp_***" },
}

local function mask(text)
    for _, p in patterns do
        text = string.gsub(text, p[1], p[2])
    end
    return text
end

h7.on("assistant_text", function(event)
    local masked = mask(event.text)
    if masked ~= event.text then
        event.text = masked
        return event
    end
end)
```

A key split across two streamed chunks is not caught in the chunks; the
final, whole message is.

## auto-read: approve reads and searches

Approves requests by kind, so it means the same for every backend. With
Codex, commands are always kind `shell`, so this approves nothing there.

```lua
-- plugins/auto-read/init.luau (example)
h7.on("approval_requested", function(event, ctx)
    if event.kind == "read" or event.kind == "search" then
        ctx.approve(event.id, true)
    end
end)
```

## notes: a tool, a command and a status segment

The agent saves notes with a tool; `/notes` lists them; the status line
counts them. Notes live in the plugin's memory until the server stops or the
plugin reloads.

```lua
-- plugins/notes/init.luau (example)
local notes = {}

h7.tool({
    name = "note_add",
    description = "Save a short note for the user. They can list notes with /notes.",
    input_schema = {
        type = "object",
        properties = { text = { type = "string", description = "The note" } },
        required = { "text" },
    },
}, function(input)
    if type(input.text) ~= "string" or input.text == "" then
        error({ code = "invalid_argument", message = "text must be a non-empty string" })
    end
    table.insert(notes, input.text)
    return "saved note " .. #notes
end)

h7.command({ name = "notes", description = "List the saved notes" }, function(_, ctx)
    if #notes == 0 then
        ctx.notice("no notes")
        return
    end
    local lines = {}
    for i, note in notes do
        lines[i] = i .. ". " .. note
    end
    ctx.notice(table.concat(lines, "\n"))
end)

h7.status(function()
    if #notes == 0 then return nil end
    return #notes .. (#notes == 1 and " note" or " notes")
end)
```

## shout: a command that sends a message

```lua
-- plugins/shout/init.luau (example)
h7.command({ name = "shout", description = "Send a message in capitals" }, function(args, ctx)
    ctx.send(string.upper(args))
    ctx.notice("sent")
end)
```

## git-branch: a status segment from a program

Runs `git` from a timer and shows the branch in the status line. The status
function stays fast (it has 100 ms) by reading a cache the timer refreshes.
It needs a grant to run `git`, so it has a `plugin.toml` and waits for your
approval.

```toml
# plugins/git-branch/plugin.toml (example)
[permissions]
exec = ["git"]
```

```lua
-- plugins/git-branch/init.luau (example)
local branches = {}   -- cwd -> branch
local wanted = {}     -- cwds the status function has seen

local function refresh()
    for cwd in wanted do
        local out = h7.exec("git", { "rev-parse", "--abbrev-ref", "HEAD" }, { cwd = cwd, timeout = 2000 })
        local text = out.code == 0 and string.gsub(out.stdout, "%s+$", "") or nil
        if branches[cwd] ~= text then
            branches[cwd] = text
            h7.status_changed()
        end
    end
end

h7.every(1000, refresh)

h7.status(function(ctx)
    if not wanted[ctx.cwd] then
        wanted[ctx.cwd] = true
        h7.after(1, refresh)
    end
    return branches[ctx.cwd]
end)
```

## project-notes: memory shared by every session in a project

A command that saves a note in the `project` memory scope and lists the
notes saved from any session in the same repository.

```toml
# plugins/project-notes/plugin.toml (example)
[permissions]
memory = ["project"]
```

```lua
-- plugins/project-notes/init.luau (example)
local PREFIX = "project-notes/"

h7.command({ name = "note", description = "Save a project note, or list them" }, function(args, ctx)
    if args ~= "" then
        local key = PREFIX .. string.format("%013d", h7.now())
        ctx.memory.set("project", key, args)
        ctx.notice("saved")
        return
    end
    local lines = {}
    for _, key in ctx.memory.list("project", PREFIX) do
        table.insert(lines, "- " .. ctx.memory.get("project", key))
    end
    ctx.notice(#lines > 0 and table.concat(lines, "\n") or "no notes")
end)
```

## review-loop: implement in one session, review in another

A workflow of three steps: an implementer session does the task, a reviewer
session gets the work as a relay and posts its findings to the implementer's
inbox, and the findings are relayed back once. Abridged; it needs
`sessions = "drive"` and `memory = ["project"]`.

```toml
# plugins/review-loop/plugin.toml (example)
[permissions]
sessions = "drive"
memory = ["project"]
```

```lua
-- plugins/review-loop/init.luau (example, abridged)
h7.command({ name = "review-loop", description = "Implement, review once, apply the findings" }, function(task, ctx)
    local me = h7.sessions.get(ctx.session)
    local box = h7.mailbox.open("review-loop", { scope = "project", session = ctx.session })
    local wf = h7.workflow.run({
        name = "review-loop",
        steps = {
            { name = "implement", run = function(cx, input)
                local implementer = cx.session({ backend = me.backend, cwd = me.cwd, role = "implementer" })
                return { implementer = implementer, work = cx.ask(implementer, input) }
            end },
            { name = "review", run = function(cx, state)
                local reviewer = cx.session({ backend = me.backend, cwd = me.cwd, role = "reviewer" })
                local findings = cx.relay(state.implementer, reviewer, "Review this work:\n\n" .. state.work)
                box:post(state.implementer, { findings = findings }, { from = reviewer })
                return state
            end },
            { name = "fix", run = function(cx, state)
                local m = box:take(state.implementer)[1]
                return cx.relay(m.from, state.implementer, "Apply these findings:\n\n" .. m.body.findings)
            end },
        },
        on_end = function(result)
            ctx.notice("review-loop " .. result.status)
        end,
    }, task)
    ctx.notice("review-loop started: " .. wf.id)
end)
```

Both sessions show their role in the session switcher, and each message
between them is recorded in both sessions' transcripts as an AgentTunnel
message. For a complete review loop built on [`h7.tunnel`](tunnel.md), read
the first-party `review` plugin in `h7-plugins/plugins-source/review/`.
