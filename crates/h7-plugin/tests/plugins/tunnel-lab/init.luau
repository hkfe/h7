-- Test-only: AgentTunnel for plugins. H7 does not ship or install it.

local function notify(ctx, text)
    ctx.notice(text)
end

-- Messages to plugin:tunnel-lab are answered once `listen` has run.
local heard = {}
h7.command("listen", function(_, ctx)
    h7.tunnel.on(function(msg)
        table.insert(heard, msg.body)
        if msg.kind == "ask" then
            h7.tunnel.reply(msg.id, "pong:" .. msg.body, { data = { hop = msg.hop } })
        end
    end)
    notify(ctx, "listening")
end)

h7.command("heard", function(_, ctx)
    notify(ctx, "heard " .. table.concat(heard, ","))
end)

h7.command("ping-self", function(text, ctx)
    local reply = h7.tunnel.ask("plugin:tunnel-lab", text, { timeout = 5000 })
    notify(ctx, reply.body .. " kind=" .. reply.kind .. " hop=" .. reply.hop .. " frozen=" .. tostring(table.isfrozen(reply)))
end)

h7.command("ask-agent", function(target, ctx)
    local reply = h7.tunnel.ask(target, "2+2?", { subject = "sum", timeout = 5000 })
    notify(ctx, "auto=" .. tostring(reply.auto) .. " " .. reply.body)
end)

h7.command("send-self", function(text, ctx)
    local id = h7.tunnel.send("plugin:tunnel-lab", text, { deliver = "inbox" })
    notify(ctx, "sent " .. string.sub(id, 1, 4))
end)

h7.command("recv-self", function(_, ctx)
    h7.task.spawn(function()
        h7.sleep(100)
        h7.tunnel.send("plugin:tunnel-lab", "late")
    end)
    local msg = h7.tunnel.recv({ timeout = 5000 })
    notify(ctx, "got " .. msg.body .. " hop=" .. msg.hop)
end)

h7.command("recv-none", function(_, ctx)
    local ok, e = pcall(h7.tunnel.recv, { timeout = 50 })
    notify(ctx, tostring(ok) .. " " .. e.code)
end)

h7.command("tighten", function(session, ctx)
    local closed = h7.tunnel.policy(session, "closed")
    local ok, e = pcall(h7.tunnel.policy, session, "open")
    notify(ctx, closed .. " " .. tostring(ok) .. " " .. e.code .. " " .. h7.tunnel.policy(session))
end)

h7.command("refused", function(session, ctx)
    local ok, e = pcall(h7.tunnel.send, session, "hi")
    notify(ctx, tostring(ok) .. " " .. e.code)
end)

h7.command("inbox", function(_, ctx)
    local list = h7.tunnel.inbox({ unread = true, mark_read = false })
    local bodies = {}
    for _, m in list do
        table.insert(bodies, m.body)
    end
    notify(ctx, #list .. " " .. table.concat(bodies, ","))
end)

h7.command("old-mail", function(_, ctx)
    local opts = { session = ctx.session }
    h7.memory.set("project", "h7/mailbox/legacy/zed", {
        next = 3,
        messages = { { id = 1, from = "a", body = "one", at = 1 }, { id = 2, from = "b", body = "two", at = 2 } },
    }, opts)
    local box = h7.mailbox.open("legacy", { scope = "project", session = ctx.session })
    local ids = {}
    for _, m in box:peek("zed") do
        table.insert(ids, m.id .. ":" .. m.body .. "@" .. m.from)
    end
    local next = box:post("zed", "three")
    local gone = h7.memory.get("project", "h7/mailbox/legacy/zed", opts) == nil
    notify(ctx, table.concat(ids, ",") .. " next=" .. next .. " gone=" .. tostring(gone))
end)
