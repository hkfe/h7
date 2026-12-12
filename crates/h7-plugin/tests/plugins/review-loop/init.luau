-- Test-only example (M7): implement in one session, review in another, hand
-- the findings back once. H7 does not ship or install it.
--
-- Three steps of one h7.workflow: an implementer session does the task; a
-- reviewer session gets the work as a relay (hop 1) and its findings go to
-- the implementer's inbox; the findings are taken from the inbox and relayed
-- back to the implementer once (hop 2), whose answer ends the loop.
local running = {}   -- origin session -> workflow

local function inbox(session)
    return h7.mailbox.open("review-loop", { scope = "project", session = session })
end

h7.command({
    name = "review-loop",
    description = "Implement a task, review it in another session, apply the findings once",
}, function(task, ctx)
    if task == "" then
        error({ code = "invalid_argument", message = "usage: /review-loop <task>" })
    end
    if running[ctx.session] then
        error({ code = "invalid_argument", message = "a review loop is already running for this session" })
    end
    local me = h7.sessions.get(ctx.session)
    local box = inbox(ctx.session)
    local wf = h7.workflow.run({
        name = "review-loop",
        steps = {
            { name = "implement", run = function(cx, input)
                local implementer = cx.session({ backend = me.backend, cwd = me.cwd, role = "implementer" })
                return { implementer = implementer, work = cx.ask(implementer, input) }
            end },
            { name = "review", run = function(cx, state)
                local reviewer = cx.session({ backend = me.backend, cwd = me.cwd, role = "reviewer" })
                local findings = cx.relay(state.implementer, reviewer,
                    "Review this work. List concrete findings, most important first:\n\n" .. state.work)
                box:post(state.implementer, { findings = findings }, { from = reviewer })
                return state
            end },
            { name = "fix", run = function(cx, state)
                local messages = box:take(state.implementer)
                if #messages ~= 1 then
                    error({ code = "failed", message = "expected one set of findings, found " .. #messages })
                end
                local m = messages[1]
                return cx.relay(m.from, state.implementer, "Apply these review findings:\n\n" .. m.body.findings)
            end },
        },
        on_end = function(result)
            running[ctx.session] = nil
            if result.status == "done" then
                ctx.notice("review-loop done: " .. result.output)
                return
            end
            local at = "?"
            for _, step in result.steps do
                if step.status ~= "done" then
                    at = step.name
                    break
                end
            end
            ctx.notice("review-loop " .. result.status .. " at " .. at, "warn")
        end,
    }, task)
    running[ctx.session] = wf
    ctx.notice("review-loop started: " .. wf.id)
end)

h7.command({ name = "review-stop", description = "Stop the review loop started from this session" }, function(_, ctx)
    local wf = running[ctx.session]
    if not wf then
        ctx.notice("no review loop is running for this session")
        return
    end
    wf:cancel()
    wf:wait()
end)

h7.command({ name = "review-inbox", description = "Count the findings waiting for a session" }, function(session, ctx)
    ctx.notice(inbox(ctx.session):count(session) .. " messages")
end)
