-- The test server has no window that can show a notification and no desktop fallback, so every
-- notification comes back as `no_window`; these check the commands and that hooks never get in
-- the way of a turn.

local function notice_with(s, text)
    return t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, text, 1, true) then
                return n
            end
        end
        return nil
    end)
end

t.test("/notify test explains why nothing was shown", function()
    local s = t.session()
    t.command(s, "notify", "test")
    notice_with(s, "no window or desktop can show it")
end)

t.test("/notify shows the state and the usage", function()
    local s = t.session()
    t.command(s, "notify", "")
    local n = notice_with(s, "notify: on")
    t.ok(string.find(n, "turns of 20s or more", 1, true), n)
end)

t.test("/notify says it keeps quiet while a focused window shows the session", function()
    local s = t.session()
    t.command(s, "notify", "")
    local n = notice_with(s, "notify: on")
    local knows = h7.has ~= nil and h7.has("ui_focus")
    t.eq(string.find(n, "quiet while a focused window", 1, true) ~= nil, knows, n)
end)

t.test("mute and unmute", function()
    local s = t.session()
    t.command(s, "notify", "mute 5")
    notice_with(s, "muted for 5m 00s")
    t.command(s, "notify", "")
    notice_with(s, "notify: muted for")
    t.command(s, "notify", "unmute")
    t.command(s, "notify", "mute 0")
    notice_with(s, "mute takes minutes")
end)

t.test("turns, failures and approvals pass through unchanged", function()
    local s = t.session()
    local events = t.turn(s, "approve", { approve = true })
    local replied = false
    for _, e in events do
        if e.type == "assistant_text" and e.text == "approved" then
            replied = true
        end
    end
    t.ok(replied, "the approved turn finished")
    events = t.script(s, { { type = "backend_error", message = "boom" }, { type = "turn_completed", is_error = true, result = "boom" } })
    local failed = false
    for _, e in events do
        if e.type == "turn_completed" and e.is_error then
            failed = true
        end
    end
    t.ok(failed, "the failed turn was recorded")
end)

t.test("completion offers the subcommands", function()
    local s = t.session()
    t.eq(t.complete(s, "notify", "m"), { "mute" })
end)
