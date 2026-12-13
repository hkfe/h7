local raw, null, array_mt = ...

-- A Rust function cannot raise a table: returning Err reaches Luau as an opaque userdata. So every host
-- function returns (true, ...) or (false, { code = ..., message = ... }) and the raise happens here.
local function wrap(f)
    return function(...)
        local r = table.pack(f(...))
        if not r[1] then
            error(r[2], 2)
        end
        return table.unpack(r, 2, r.n)
    end
end

-- An error table raised by a plugin reaches Rust as the string "table: 0x...". Calling every plugin
-- function through xpcall keeps the table and gets a traceback while the stack still exists.
local function on_error(e)
    return { error = e, traceback = debug.traceback(nil, 2) }
end
local function invoke(fn, ...)
    return xpcall(fn, on_error, ...)
end

-- sub:off(), timer:cancel(), tool:remove(): a frozen table with one method; calling it twice is harmless.
local function handle(method, remove, id)
    local done = false
    return table.freeze({
        [method] = function()
            if not done then
                done = true
                remove(id)
            end
        end,
    })
end

local log = raw.log

local h7 = {
    api = raw.api_version,
    api_version = raw.api_version,
    version = raw.version,
    platform = raw.platform,
    home = raw.home,
    has = raw.has,
    null = null,
    plugin = raw.plugin,
    json = {
        encode = wrap(raw.json_encode),
        decode = wrap(raw.json_decode),
        array = function(t)
            -- A list the host made (h7.memory.list, h7.sessions.list) already is one: its
            -- metatable is protected, and getmetatable shows that as `false`.
            if t ~= nil and getmetatable(t) == false then
                return t
            end
            return setmetatable(t or {}, array_mt)
        end,
    },
    log = {
        debug = function(...) log("debug", ...) end,
        info = function(...) log("info", ...) end,
        warn = function(...) log("warn", ...) end,
        error = function(...) log("error", ...) end,
    },
    now = raw.now,
    sleep = wrap(raw.sleep),
    on = wrap(raw.on),
    command = wrap(raw.command),
    key = wrap(raw.key),
    tool = wrap(raw.tool),
    status = wrap(raw.status),
    setting = wrap(raw.setting),
    settings = { get = wrap(raw.settings_get) },
    fs = {
        read = wrap(raw.fs_read),
        write = wrap(raw.fs_write),
        list = wrap(raw.fs_list),
        exists = wrap(raw.fs_exists),
    },
    exec = wrap(raw.exec),
    after = function(ms, fn)
        return handle("cancel", raw.timer_cancel, wrap(raw.timer_after)(ms, fn))
    end,
    every = function(ms, fn)
        return handle("cancel", raw.timer_cancel, wrap(raw.timer_every)(ms, fn))
    end,
    status_changed = wrap(raw.status_changed),
    sessions = {
        list = wrap(raw.sessions_list),
        get = wrap(raw.sessions_get),
        history = wrap(raw.sessions_history),
        label = wrap(raw.sessions_label),
        wait = wrap(raw.sessions_wait),
        create = wrap(raw.sessions_create),
        send = wrap(raw.sessions_send),
        interrupt = wrap(raw.sessions_interrupt),
        close = wrap(raw.sessions_close),
    },
    ui = {
        panel = wrap(raw.ui_panel),
        update = wrap(raw.ui_update),
        remove = wrap(raw.ui_remove),
        notify = wrap(raw.ui_notify),
        formatter = wrap(raw.ui_formatter),
        clear = wrap(raw.ui_clear),
        focused = wrap(raw.ui_focused),
        theme = {
            list = wrap(raw.ui_theme_list),
            get = wrap(raw.ui_theme_get),
            preview = wrap(raw.ui_theme_preview),
            set = wrap(raw.ui_theme_set),
        },
    },
}

-- h7.ui.header / h7.ui.statusline: one row of segments; an empty list clears it.
local ui_bar = wrap(raw.ui_bar)
h7.ui.header = function(segments, opts)
    return ui_bar("header", segments, opts)
end
h7.ui.statusline = function(segments, opts)
    return ui_bar("statusline", segments, opts)
end

-- h7.ui.pick: items carry any Luau value; the host sees only their positions, and on_pick
-- gets the value back. The values stay here, in the closure.
local ui_pick = wrap(raw.ui_pick)
local function pick_error(message)
    error({ code = "invalid_argument", message = "h7.ui.pick: " .. message }, 3)
end
h7.ui.pick = function(spec)
    if type(spec) ~= "table" then
        pick_error("the spec must be a table")
    end
    local text = spec.text
    if text ~= nil then
        if text == true then
            text = {}
        elseif type(text) ~= "table" then
            pick_error("text must be true or { placeholder?, initial?, label? }")
        end
        text = { placeholder = text.placeholder, initial = text.initial, label = text.label }
    end
    if spec.items == nil and text ~= nil then
        spec = table.clone(spec)
        spec.items = {}
    end
    if type(spec.items) ~= "table" then
        pick_error("items must be an array")
    end
    local on_pick, on_cancel = spec.on_pick, spec.on_cancel
    if on_pick ~= nil and type(on_pick) ~= "function" then
        pick_error("on_pick must be a function")
    end
    if on_cancel ~= nil and type(on_cancel) ~= "function" then
        pick_error("on_cancel must be a function")
    end
    local items, values = {}, {}
    for i, item in ipairs(spec.items) do
        if type(item) == "string" then
            items[i] = { id = tostring(i), text = item }
            values[i] = item
        elseif type(item) == "table" then
            items[i] = { id = tostring(i), text = item.label, hint = item.hint }
            if item.value ~= nil then
                values[i] = item.value
            else
                values[i] = item.label
            end
        else
            pick_error("an item is a string or { label, hint?, value? }")
        end
    end
    return ui_pick({
        id = spec.id or "pick",
        title = spec.title,
        session = spec.session,
        client = spec.client,
        order = spec.order,
        widget = { type = "picker", placeholder = spec.placeholder, items = items, text = text },
        on_submit = on_pick and function(id, ctx, typed)
            if typed ~= nil then
                return on_pick({ text = typed }, ctx)
            end
            local index = tonumber(id)
            if index ~= nil and values[index] ~= nil then
                return on_pick(values[index], ctx)
            end
        end,
        on_cancel = on_cancel,
    })
end

-- h7.ui.prompt: a picker with nothing to pick, only a line to type in.
h7.ui.prompt = function(spec)
    if type(spec) ~= "table" then
        error({ code = "invalid_argument", message = "h7.ui.prompt: the spec must be a table" }, 2)
    end
    local on_submit = spec.on_submit
    if on_submit ~= nil and type(on_submit) ~= "function" then
        error({ code = "invalid_argument", message = "h7.ui.prompt: on_submit must be a function" }, 2)
    end
    return h7.ui.pick({
        id = spec.id or "prompt",
        title = spec.title,
        session = spec.session,
        client = spec.client,
        order = spec.order,
        items = {},
        text = { placeholder = spec.placeholder, initial = spec.initial },
        on_pick = on_submit and function(value, ctx)
            return on_submit(value.text, ctx)
        end,
        on_cancel = spec.on_cancel,
    })
end

-- Task handles: `t:join()`, `t:cancel()`, `t:status()`; the functions ignore the `self` the colon passes.
local task_join, task_cancel, task_status = wrap(raw.task_join), wrap(raw.task_cancel), wrap(raw.task_status)
local task_spawn, task_any = wrap(raw.task_spawn), wrap(raw.task_any)

local function task_handle(id)
    return table.freeze({
        id = id,
        join = function() return task_join(id) end,
        cancel = function() task_cancel(id) end,
        status = function() return task_status(id) end,
    })
end

h7.task = {
    spawn = function(fn, opts)
        if type(fn) ~= "function" then
            error({ code = "invalid_argument", message = "h7.task.spawn(fn, opts?): fn must be a function" }, 2)
        end
        local raw_opts = nil
        if opts ~= nil then
            if type(opts) ~= "table" then
                error({ code = "invalid_argument", message = "h7.task.spawn(fn, opts?): opts must be a table" }, 2)
            end
            local parent = opts.parent
            if parent ~= nil and (type(parent) ~= "table" or type(parent.id) ~= "number") then
                error({ code = "invalid_argument", message = "h7.task.spawn: parent must be a task" }, 2)
            end
            raw_opts = { timeout = opts.timeout, finally = opts.finally, parent = parent and parent.id, name = opts.name }
        end
        local handle
        -- The task starts only once this caller yields, so `handle` is set before `fn` runs.
        local id = task_spawn(function() return fn(handle) end, raw_opts)
        handle = task_handle(id)
        return handle
    end,
    any = function(list)
        if type(list) ~= "table" then
            error({ code = "invalid_argument", message = "h7.task.any(tasks): an array of tasks" }, 2)
        end
        local ids = {}
        for i, t in list do
            if type(t) ~= "table" or type(t.id) ~= "number" then
                error({ code = "invalid_argument", message = "h7.task.any: every element must be a task" }, 2)
            end
            ids[i] = t.id
        end
        local id = task_any(ids)
        for _, t in list do
            if t.id == id then
                return t
            end
        end
    end,
}

-- h7.job: durable jobs. Each runs as a task; the store (jobs.json, server-owned) keeps its
-- args, last checkpoint and end, so a reload or a server start resumes it from there.
local job_define, job_create, job_get = wrap(raw.job_define), wrap(raw.job_create), wrap(raw.job_get)
local job_list, job_checkpoint, job_progress = wrap(raw.job_list), wrap(raw.job_checkpoint), wrap(raw.job_progress)
local job_resume, job_cancel_request, job_finish = wrap(raw.job_resume), wrap(raw.job_cancel_request), wrap(raw.job_finish)
local job_defs, job_tasks = {}, {}
local JOB_TIMEOUT = 4 * 60 * 60 * 1000
local CANCELLED = { code = "cancelled", message = "the job was cancelled" }

-- The store's JSON null reads as h7.null; a job sees nil.
local function denull(v)
    if v == null then
        return nil
    end
    return v
end

local function job_error(message)
    error({ code = "invalid_argument", message = message }, 3)
end

local function run_job(rec, resumed)
    local fn = job_defs[rec.name]
    local id = rec.id
    local function cancelled_check(requested)
        if requested then
            error(CANCELLED, 3)
        end
    end
    local job = table.freeze({
        id = id,
        name = rec.name,
        key = denull(rec.key),
        state = denull(rec.state),
        resumed = resumed,
        checkpoint = function(_, state)
            cancelled_check(job_checkpoint(id, state))
        end,
        progress = function(_, text)
            cancelled_check(job_progress(id, tostring(text)))
        end,
    })
    local watch
    local tid = task_spawn(function()
        return fn(job, denull(rec.args))
    end, {
        name = "job " .. rec.name .. " " .. id,
        timeout = JOB_TIMEOUT,
        durable = true,
        finally = function(outcome)
            if watch then
                watch.cancel()
            end
            job_tasks[id] = nil
            local now = job_get(id)
            local asked = now ~= nil and now.cancel_requested
            if outcome.status == "done" then
                job_finish(id, "done", outcome.value)
            elseif outcome.status == "failed" then
                if asked or outcome.error.code == "cancelled" then
                    job_finish(id, "cancelled")
                else
                    job_finish(id, "failed", nil, outcome.error.message)
                end
            elseif outcome.status == "timeout" then
                job_finish(id, "failed", nil, "the job ran past its time budget")
            elseif asked then
                job_finish(id, "cancelled")
            end
            -- Cancelled without being asked: a reload or a stop. The job stays running and
            -- resumes from its checkpoint.
        end,
    })
    local t = task_handle(tid)
    job_tasks[id] = t
    -- A cancel from outside (h7 plugin jobs cancel) is seen within a second.
    -- Without a timer to spare, the job still sees a cancel at its next checkpoint or progress.
    local ok, timer = pcall(h7.every, 1000, function()
        local now = job_get(id)
        if now ~= nil and now.cancel_requested and job_tasks[id] then
            job_tasks[id].cancel()
        end
    end)
    if ok then
        watch = timer
    else
        log("warn", "job " .. rec.name .. " " .. id .. ": no timer for the cancel check ("
            .. (if type(timer) == "table" then tostring(timer.message) else tostring(timer))
            .. "); a cancel is seen at its next checkpoint or progress")
    end
end

h7.job = {
    define = function(name, fn)
        if type(fn) ~= "function" then
            job_error("h7.job.define(name, fn): fn must be a function")
        end
        job_define(name)
        job_defs[name] = fn
        -- Once the plugin has loaded: resume what an earlier instance left running.
        h7.after(1, function()
            for _, info in job_list() do
                if info.name == name and info.status == "running" and job_tasks[info.id] == nil then
                    local rec = job_resume(info.id)
                    if rec ~= nil then
                        local ok, err = pcall(run_job, rec, true)
                        if not ok then
                            -- Not ended: the next load tries again (the crash-loop guard counts it).
                            log("warn", "job " .. name .. " " .. info.id .. " did not resume: "
                                .. (if type(err) == "table" then tostring(err.message) else tostring(err)))
                        end
                    end
                end
            end
        end)
    end,
    start = function(name, args, opts)
        if type(name) ~= "string" or job_defs[name] == nil then
            job_error("h7.job.start: no job named " .. tostring(name) .. " is defined")
        end
        if opts ~= nil and type(opts) ~= "table" then
            job_error("h7.job.start(name, args, opts): opts must be a table")
        end
        local rec = job_create(name, opts and opts.key, args)
        -- A job that cannot start (the task limit) is not left running with nothing to end it.
        local ok, err = pcall(run_job, rec, false)
        if not ok then
            local message = if type(err) == "table" then err.message else tostring(err)
            job_finish(rec.id, "failed", nil, message)
            error(err, 2)
        end
        return rec.id
    end,
    list = function()
        local out = {}
        for i, info in job_list() do
            out[i] = {
                id = info.id,
                name = info.name,
                key = denull(info.key),
                status = info.status,
                progress = info.progress,
                started_at = info.started_at_ms,
                resumes = info.resumes,
            }
        end
        return out
    end,
    get = function(id)
        local rec = job_get(id)
        if rec == nil then
            return nil
        end
        return { id = rec.id, name = rec.name, key = denull(rec.key), status = rec.status, progress = rec.progress,
            started_at = rec.started_at_ms, resumes = rec.resumes, result = denull(rec.result), error = denull(rec.error) }
    end,
    cancel = function(id)
        job_cancel_request(id)
        local t = job_tasks[id]
        if t then
            t.cancel()
        else
            local rec = job_get(id)
            if rec ~= nil and rec.status == "running" then
                job_finish(id, "cancelled")
            end
        end
    end,
    wait = function(id, opts)
        local timeout = opts and opts.timeout
        local start = h7.now()
        while true do
            local rec = job_get(id)
            if rec == nil then
                error({ code = "not_found", message = "no job " .. tostring(id) }, 2)
            end
            if rec.status == "done" then
                return denull(rec.result)
            elseif rec.status == "failed" then
                error({ code = "failed", message = rec.error or "the job failed" }, 2)
            elseif rec.status == "cancelled" then
                error(CANCELLED, 2)
            end
            if timeout ~= nil and h7.now() - start >= timeout then
                error({ code = "timeout", message = "the job did not end within " .. timeout .. " ms" }, 2)
            end
            h7.sleep(100)
        end
    end,
}

-- h7.memory.update runs plugin code between a read and a compare-and-set: no lock is held meanwhile.
local function update(scope, key, fn, opts)
    for _ = 1, raw.memory_update_retries do
        local value, version = wrap(raw.memory_get_versioned)(scope, key, opts)
        local new = fn(value)
        local ok, written = wrap(raw.memory_cas)(scope, key, version, new, opts)
        if ok then
            return written
        end
    end
    error({ code = "limit", message = "h7.memory.update: the value kept changing; gave up" }, 2)
end

local memory = {
    get = wrap(raw.memory_get),
    set = wrap(raw.memory_set),
    delete = wrap(raw.memory_delete),
    list = wrap(raw.memory_list),
    update = update,
}
h7.memory = memory

-- ctx.memory: the same calls bound to one session (nil: a tool called without one). Never inferred
-- from the running job, because the jobs of one plugin interleave at awaits.
local function memory_for(session)
    local opts = if session then table.freeze({ session = session }) else table.freeze({})
    return table.freeze({
        get = function(scope, key) return memory.get(scope, key, opts) end,
        set = function(scope, key, value) return memory.set(scope, key, value, opts) end,
        delete = function(scope, key) return memory.delete(scope, key, opts) end,
        list = function(scope, prefix) return memory.list(scope, prefix, opts) end,
        update = function(scope, key, fn) return update(scope, key, fn, opts) end,
    })
end

return h7, invoke, wrap, memory_for
