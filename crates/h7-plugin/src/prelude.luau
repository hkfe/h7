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
    tool = wrap(raw.tool),
    status = wrap(raw.status),
    sessions = {
        list = wrap(raw.sessions_list),
        get = wrap(raw.sessions_get),
        history = wrap(raw.sessions_history),
        wait = wrap(raw.sessions_wait),
        create = wrap(raw.sessions_create),
        send = wrap(raw.sessions_send),
        interrupt = wrap(raw.sessions_interrupt),
        close = wrap(raw.sessions_close),
    },
}

return h7, invoke, wrap
