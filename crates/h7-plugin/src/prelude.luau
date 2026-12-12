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
    api = 1,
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
