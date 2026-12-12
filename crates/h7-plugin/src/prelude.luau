local raw, null, array_mt, rethrow = ...

-- The `pcall` and `xpcall` plugins get. A host function that panics raises a special error object, which
-- must never be caught by a plugin. The host's own `pcall` refuses to catch it, but nothing can yield
-- inside that one: no async host function, no time slice. The `pcall(...)` written here is compiled to
-- Luau's fast protected call, which can yield but catches everything; `rethrow` (a Rust function) then
-- raises the panic again if that is what was caught. Where Luau cannot yield anyway, the fast call falls
-- back to the global named `pcall`, which in this chunk's environment is the host's own.
local function checked(ok, ...)
    if not ok then
        rethrow((...))
    end
    return ok, ...
end
local function safe_pcall(f, ...)
    return checked(pcall(f, ...))
end
local function safe_xpcall(f, handler, ...)
    if type(handler) ~= "function" then
        error("xpcall: the error handler must be a function", 2)
    end
    -- The plugin's handler replaces the error value, so remember what was really raised.
    local caught
    local function on_caught(e)
        caught = e
        return handler(e)
    end
    local function check(ok, ...)
        if not ok then
            rethrow(caught)
        end
        return ok, ...
    end
    return check(xpcall(f, on_caught, ...))
end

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
-- A plugin can get hold of `invoke` (debug.info) and call it: it must not be a way to catch a host panic.
local function caught(ok, result, ...)
    if not ok and type(result) == "table" then
        rethrow(result.error)
    end
    return ok, result, ...
end
local function invoke(fn, ...)
    return caught(xpcall(fn, on_error, ...))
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
}

return h7, invoke, safe_pcall, safe_xpcall
