-- sessions-panel (test fixture): a sidebar listing every session and its
-- state; Enter on a row shows that session in the window it was pressed in.

local STATE_STYLE = { starting = "warn", running = "accent", idle = "ok", exited = "dim" }

local function short(id)
    return string.sub(id, 1, 8)
end

local function folder(cwd)
    return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

local function items()
    local list = {}
    for _, s in ipairs(h7.sessions.list()) do
        local hint = { text = s.state, style = STATE_STYLE[s.state] or "text" }
        if s.pending_approvals > 0 then
            hint = { { text = "! ", style = "warn" }, hint }
        end
        table.insert(list, {
            id = s.id,
            text = { { text = short(s.id), style = "title" }, " " .. folder(s.cwd) },
            hint = hint,
        })
    end
    return list
end

local function widget()
    return { type = "list", items = items(), empty = "no sessions" }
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

-- Unchanged lists cost nothing: the server sends only what differs.
h7.every(100, function()
    h7.ui.update("sessions", widget())
end)
