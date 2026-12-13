-- h7.export, h7.plugins.call (Task 18) and h7.emit (Task 19). Called with (h7, raw, wrap).
local h7, raw, wrap = ...

local enter = raw.peers_enter
local depth = raw.peers_depth

-- An export handler marks its own thread with the depth the callee side passes in ctx.depth,
-- so a call it makes counts one more.
h7.export = function(name, fn)
    if type(fn) ~= "function" then
        return wrap(raw.peers_export)(name, fn)
    end
    return wrap(raw.peers_export)(name, function(args, ctx)
        enter(ctx.depth, ctx)
        return fn(args, ctx)
    end)
end

h7.plugins = { call = wrap(raw.peers_call) }

-- A task spawned inside an export handler inherits the handler's depth.
local spawn = h7.task.spawn
h7.task.spawn = function(fn, opts)
    if type(fn) ~= "function" then
        return spawn(fn, opts)
    end
    local d = depth()
    if d == 0 then
        return spawn(fn, opts)
    end
    return spawn(function(t)
        enter(d)
        return fn(t)
    end, opts)
end
h7.emit = wrap(raw.peers_emit)
