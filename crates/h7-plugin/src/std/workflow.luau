-- @h7/workflow: steps in order or in parallel over the sessions API, with
-- cancellation. Library code embedded in H7, not a plugin: it registers
-- nothing and runs with the grants of the plugin that calls it (sessions made
-- by cx.session need sessions = "drive").
--
-- A workflow is one h7.task; each parallel branch is a child task, so
-- cancelling the workflow (or its timeout, or a failing branch) ends every
-- branch that is still running, at once.
local h7 = ...

local DEFAULT_TIMEOUT = 30 * 60 * 1000   -- limits::TASK_BUDGET
local MOST_TIMEOUT = 4 * 3600 * 1000     -- limits::MAX_TASK_BUDGET
local NAME = "^[a-z][a-z0-9_-]*$"

local running = {}   -- id -> workflow, for this plugin

local function invalid(message)
    error({ code = "invalid_argument", message = "h7.workflow: " .. message }, 0)
end

local function check_name(name, what)
    if type(name) ~= "string" or #name == 0 or #name > 32 or not string.match(name, NAME) then
        invalid(what .. " must match [a-z][a-z0-9_-]* (at most 32 characters)")
    end
end

local function check_steps(steps, where)
    if type(steps) ~= "table" or #steps == 0 then
        invalid(where .. ": steps must be a non-empty array")
    end
    local seen = {}
    for i, step in ipairs(steps) do
        if type(step) ~= "table" then
            invalid(string.format("%s: step %d is not a table", where, i))
        end
        check_name(step.name, string.format("%s: the name of step %d", where, i))
        if seen[step.name] then
            invalid(where .. ": two steps are named " .. step.name)
        end
        seen[step.name] = true
        if step.parallel ~= nil then
            if step.run ~= nil then
                invalid(where .. ": step " .. step.name .. " has both run and parallel")
            end
            check_steps(step.parallel, where .. "/" .. step.name)
        elseif type(step.run) ~= "function" then
            invalid(where .. ": step " .. step.name .. " needs run = function(cx, input) or parallel = { ... }")
        end
    end
end

-- Steps -------------------------------------------------------------------

local function new_record(state, path)
    local record = { name = path, status = "running", ms = 0, started = h7.now() }
    table.insert(state.steps, record)
    return record
end

local function close_record(record, status)
    record.status = status
    record.ms = h7.now() - record.started
end

local run_step, run_parallel

local function run_steps(cx, steps, input, task, state)
    local value = input
    for _, step in ipairs(steps) do
        value = run_step(cx, step, step.name, value, task, state)
    end
    return value
end

run_step = function(cx, step, path, input, task, state, record)
    record = record or new_record(state, path)
    state.step = path
    local ok, result = pcall(function()
        if step.parallel then
            return run_parallel(cx, step, path, input, task, state)
        end
        return step.run(cx, input)
    end)
    if not ok then
        close_record(record, "failed")
        error(result, 0)
    end
    close_record(record, "done")
    cx.results[path] = result
    return result
end

run_parallel = function(cx, step, path, input, task, state)
    local branches = {}
    for _, branch in ipairs(step.parallel) do
        local branch_path = path .. "/" .. branch.name
        local record = new_record(state, branch_path)
        local child = h7.task.spawn(function(self)
            return run_step(cx, branch, branch_path, input, self, state, record)
        end, { parent = task })
        table.insert(branches, { task = child, name = branch.name, record = record })
    end
    local outputs, pending = {}, table.clone(branches)
    while #pending > 0 do
        local tasks = {}
        for i, b in pending do
            tasks[i] = b.task
        end
        local first = h7.task.any(tasks)
        local index = 1
        for i, b in pending do
            if b.task == first then
                index = i
            end
        end
        local b = table.remove(pending, index)
        local ok, value = pcall(b.task.join, b.task)
        if not ok then
            -- Fail fast: the other branches end now.
            for _, other in pending do
                other.task:cancel()
                close_record(other.record, "cancelled")
            end
            for _, other in pending do
                pcall(other.task.join, other.task)
            end
            error(value, 0)
        end
        outputs[b.name] = value
    end
    return outputs
end

-- Sessions ----------------------------------------------------------------

-- h7.sessions.wait waits at most limits::WAIT_DEFAULT per call: longer waits are slices.
local WAIT_SLICE = 600000

local function finish_turn(wf, session, turn, opts)
    local deadline = if opts and opts.timeout then h7.now() + opts.timeout else wf.deadline
    local done
    while true do
        local left = math.max(1, math.floor(deadline - h7.now()))
        local ok, result = pcall(h7.sessions.wait, session, { turn = turn, timeout = math.min(left, WAIT_SLICE) })
        if ok then
            done = result
            break
        end
        if type(result) ~= "table" or result.code ~= "timeout" or h7.now() >= deadline then
            error(result, 0)
        end
    end
    if done.turn == nil then
        error({
            code = "failed",
            message = string.format("%s exited before turn %d ended", session, turn),
        }, 0)
    end
    if done.is_error then
        error({
            code = "failed",
            message = string.format("turn %d of %s failed: %s", turn, session, tostring(done.result)),
        }, 0)
    end
    return done.result or ""
end

local function make_cx(wf)
    local cx = { id = wf.id, name = wf.name, results = {} }
    function cx.session(opts)
        if type(opts) ~= "table" then
            invalid("cx.session(opts): opts must be a table")
        end
        local create = table.clone(opts)
        local labels = table.clone(opts.labels or {})
        labels.workflow = wf.id
        if opts.role ~= nil then
            labels.role = opts.role
        end
        create.role = nil
        create.labels = labels
        local id = h7.sessions.create(create)
        table.insert(wf.sessions, id)
        return id
    end
    function cx.ask(session, text, opts)
        return finish_turn(wf, session, h7.sessions.send(session, text), opts)
    end
    function cx.relay(from, to, text, opts)
        return finish_turn(wf, to, h7.sessions.send(to, text, { from = from }), opts)
    end
    function cx.label(session, labels)
        return h7.sessions.label(session, labels)
    end
    return cx
end

-- Workflows ---------------------------------------------------------------

local function handle(wf)
    return table.freeze({
        id = wf.id,
        name = wf.name,
        cancel = function()
            wf.task:cancel()
        end,
        wait = function()
            pcall(wf.task.join, wf.task)
            return wf.result or { status = wf.task:status(), steps = wf.state.steps, sessions = wf.sessions }
        end,
        status = function()
            return { status = wf.state.status, step = wf.state.step }
        end,
    })
end

-- Closing a session waits for its backend to exit (up to its shutdown grace plus a margin,
-- 13 s for Codex), longer than a task's finally may take (limits::FINALLY_BUDGET, 10 s). So
-- the closes run last, side by side, in a task of their own with its own deadline.
local CLOSE_TIMEOUT = 60 * 1000

local function close_all(ids)
    local function close_one(id)
        pcall(h7.sessions.close, id)
    end
    local ok = pcall(h7.task.spawn, function(closer)
        local children = {}
        for _, id in ids do
            local spawned, child = pcall(h7.task.spawn, function()
                close_one(id)
            end, { parent = closer })
            if spawned then
                table.insert(children, child)
            else
                close_one(id) -- at the task limit: one after another
            end
        end
        for _, child in children do
            pcall(child.join, child)
        end
    end, { timeout = CLOSE_TIMEOUT })
    if not ok then
        -- At the task limit: close them here, as far as the finally budget allows.
        for _, id in ids do
            close_one(id)
        end
    end
end

local function cleanup(wf, spec, outcome)
    local state = wf.state
    state.status = outcome.status
    for _, record in state.steps do
        if record.status == "running" or
            (record.status ~= "done" and (outcome.status == "timeout" or outcome.status == "cancelled")) then
            close_record(record, outcome.status == "failed" and "cancelled" or outcome.status)
        end
        record.started = nil
    end
    -- Interrupts first, all of them: they only send a command, and interrupt always wins.
    if outcome.status ~= "done" then
        for _, id in wf.sessions do
            local ok, info = pcall(h7.sessions.get, id)
            if ok and (info.state == "running" or info.state == "starting") then
                pcall(h7.sessions.interrupt, id)
            end
        end
    end
    wf.result = {
        status = outcome.status,
        output = outcome.value,
        error = outcome.error,
        steps = state.steps,
        sessions = table.clone(wf.sessions),
    }
    running[wf.id] = nil
    if spec.on_end then
        local ok, e = pcall(spec.on_end, wf.result)
        if not ok then
            h7.log.warn("workflow " .. wf.id .. ": on_end failed: " .. tostring(type(e) == "table" and e.message or e))
        end
    end
    -- Closes last: slow ones cannot stop anything above.
    if spec.close_sessions and #wf.sessions > 0 then
        close_all(table.clone(wf.sessions))
    end
end

local function run(spec, input)
    if type(spec) ~= "table" then
        invalid("run(spec, input?): spec must be a table")
    end
    check_name(spec.name, "the workflow name")
    check_steps(spec.steps, spec.name)
    if spec.on_end ~= nil and type(spec.on_end) ~= "function" then
        invalid("on_end must be a function")
    end
    local timeout = spec.timeout or DEFAULT_TIMEOUT
    if type(timeout) ~= "number" or timeout % 1 ~= 0 or timeout < 1 or timeout > MOST_TIMEOUT then
        invalid("timeout is a whole number of milliseconds, at most 4 hours")
    end
    local wf = {
        name = spec.name,
        sessions = {},
        deadline = h7.now() + timeout,
        state = { status = "running", step = nil, steps = {} },
    }
    local cx
    wf.task = h7.task.spawn(function(self)
        return run_steps(cx, spec.steps, input, self, wf.state)
    end, {
        timeout = timeout,
        finally = function(outcome)
            cleanup(wf, spec, outcome)
        end,
    })
    -- The task starts only once this caller yields: cx is ready by then.
    wf.id = h7.plugin.name .. ":" .. wf.task.id
    cx = make_cx(wf)
    wf.handle = handle(wf)
    running[wf.id] = wf
    return wf.handle
end

return table.freeze({
    run = run,
    get = function(id)
        local wf = running[id]
        return wf and wf.handle
    end,
    list = function()
        local out = {}
        for id, wf in running do
            table.insert(out, { id = id, name = wf.name, step = wf.state.step })
        end
        table.sort(out, function(a, b)
            return a.id < b.id
        end)
        return out
    end,
})
