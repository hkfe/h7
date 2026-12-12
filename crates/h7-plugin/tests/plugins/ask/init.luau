-- ask_agent: starts a helper session beside the caller's, relays the question, waits, returns the answer.
h7.tool({
    name = "ask_agent",
    description = "Ask another agent a question and get its answer",
    input_schema = {
        type = "object",
        properties = { question = { type = "string" } },
        required = { "question" },
    },
    timeout_ms = 600000,
}, function(input, ctx)
    if not ctx.session then
        error({ code = "invalid_argument", message = "ask_agent needs a session" })
    end
    local me = h7.sessions.get(ctx.session)
    local helper = h7.sessions.create({ backend = me.backend, cwd = me.cwd })
    local turn = h7.sessions.send(helper, input.question, { from = ctx.session })
    local done = h7.sessions.wait(helper, { turn = turn })
    h7.sessions.close(helper)
    if done.is_error then
        error({ code = "internal", message = "the helper failed: " .. tostring(done.result) })
    end
    return done.result or ""
end)
