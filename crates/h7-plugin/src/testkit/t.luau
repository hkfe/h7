-- The `t` table of `h7 plugin test`. The raw functions talk to the server; the assertions live
-- here so that an error carries the line of the test that failed (error level 2).
local raw, wrap = ...

local function show(v)
    if type(v) == "table" then
        local ok, text = pcall(h7.json.encode, v)
        return if ok then text else tostring(v)
    end
    if type(v) == "string" then
        return string.format("%q", v)
    end
    return tostring(v)
end

local function same(a, b)
    if type(a) ~= type(b) then
        return false
    end
    if type(a) ~= "table" then
        return a == b
    end
    for k, v in a do
        if not same(v, b[k]) then
            return false
        end
    end
    for k in b do
        if a[k] == nil then
            return false
        end
    end
    return true
end

local function fail(message, extra)
    error(if extra then extra .. ": " .. message else message, 3)
end

local t = {}

t.test = wrap(raw.test)
t.session = wrap(raw.session)
t.send = wrap(raw.send)
t.events = wrap(raw.events)
t.approve = wrap(raw.approve)
t.complete = function(session, name, args)
    return wrap(raw.complete)(session, name, args or "")
end
t.command = function(session, name, args)
    local ok, e = pcall(wrap(raw.command), session, name, args or "")
    if not ok then
        error({ code = "command_failed", message = if type(e) == "table" then e.message else tostring(e) }, 2)
    end
end
t.turn = function(session, text, opts)
    return wrap(raw.turn)(session, text, opts ~= nil and opts.approve == true)
end
t.script = function(session, events)
    return t.turn(session, "script " .. h7.json.encode(h7.json.array(events)))
end
t.notices = function(session)
    local out = {}
    for _, e in t.events(session) do
        if e.type == "notice" then
            table.insert(out, e.text)
        end
    end
    return out
end
t.wait_for = function(fn, timeout_ms)
    local deadline = h7.now() + (timeout_ms or 5000)
    while true do
        local value = fn()
        if value then
            return value
        end
        if h7.now() > deadline then
            fail("t.wait_for: the condition never held", nil)
        end
        h7.sleep(10)
    end
end
t.eq = function(got, want, msg)
    if not same(got, want) then
        fail("expected " .. show(want) .. ", got " .. show(got), msg)
    end
end
t.ok = function(value, msg)
    if not value then
        fail("expected a true value, got " .. show(value), msg)
    end
    return value
end
t.fails = function(fn, code)
    local ok, e = pcall(fn)
    if ok then
        fail("expected an error, got none", nil)
    end
    if type(e) ~= "table" then
        e = { code = "error", message = tostring(e) }
    end
    if code ~= nil and e.code ~= code then
        fail("expected error code " .. show(code) .. ", got " .. show(e.code) .. " (" .. tostring(e.message) .. ")", nil)
    end
    return e
end

return table.freeze(t)
