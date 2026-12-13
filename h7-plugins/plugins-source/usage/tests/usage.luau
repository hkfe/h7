-- Each t.session() has its own temporary folder, so its own project; the global totals are shared
-- by every test of this file, so tests compare differences.

-- Runs a command and returns the notice it leaves (notices arrive a moment after the command).
local function run(s, name, args)
    local before = #t.notices(s)
    t.command(s, name, args)
    return t.wait_for(function()
        local notices = t.notices(s)
        return if #notices > before then notices[#notices] else nil
    end)
end

local function usage(input, output, cost, context, window)
    return {
        type = "usage",
        input_tokens = input,
        output_tokens = output,
        cost_usd = cost,
        context_tokens = context,
        context_window = window,
    }
end

t.test("the meter adds up a session's turns", function()
    local s = t.session()
    t.ok(string.find(run(s, "usage", "now"), "^%[usage%] 2 tok"), "the fake reports 1 + 1 for its first turn")
    t.script(s, { usage(1000, 200, 0.25) })
    t.script(s, { usage(500, 100, 0.5) })
    local text = run(s, "usage", "now")
    t.ok(string.find(text, "1.8k tok · $0.75 · ", 1, true), text)
    t.ok(string.find(text, " today", 1, true), text)
end)

t.test("a backend without cost shows tokens only", function()
    local s = t.session()
    t.script(s, { usage(42, 8, nil) })
    local text = run(s, "usage", "now")
    t.ok(string.find(text, "^%[usage%] 52 tok"), text) -- the fake reports 1 + 1 for its first turn
end)

t.test("project totals are per project", function()
    local a = t.session()
    local b = t.session()
    t.script(a, { usage(2000, 0, 1) })
    local text = run(a, "usage", "today")
    t.ok(string.find(text, "today: 2.0k tokens, $1.00 in this project", 1, true), text)
    text = run(b, "usage", "today")
    t.ok(string.find(text, "today: 2 tokens in this project", 1, true), text)
end)

t.test("context from Codex's token usage", function()
    local s = t.session()
    t.script(s, {
        {
            type = "raw",
            backend = "codex",
            data = {
                method = "thread/tokenUsage/updated",
                params = { tokenUsage = { total = { inputTokens = 900 }, last = { totalTokens = 64000 }, modelContextWindow = 256000 } },
            },
        },
    })
    local text = run(s, "usage", "now")
    t.ok(string.find(text, "^%[usage%] ctx 25%% · 2 tok"), text)
end)

t.test("context from the usage event", function()
    local s = t.session()
    t.script(s, { usage(1000, 200, 0.25, 41646, 200000) })
    local text = run(s, "usage", "now")
    t.ok(string.find(text, "^%[usage%] ctx 21%% · "), text)
    -- The next turn's figure replaces it (the context is not a sum).
    t.script(s, { usage(10, 2, nil, 100000, 200000) })
    text = run(s, "usage", "now")
    t.ok(string.find(text, "^%[usage%] ctx 50%% · "), text)
end)

t.test("the panel opens and a bad subcommand is refused", function()
    local s = t.session()
    t.ok(string.find(run(s, "usage", ""), "^%[usage%] today: "))
    t.command(s, "usage", "")
    t.fails(function()
        t.command(s, "usage", "weekly")
    end, "command_failed")
end)
