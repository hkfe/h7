-- h7.fs.watch glue (Task 9): called once per state with (h7, raw, wrap) before the sandbox freezes h7;
-- it adds its functions to h7 and returns nothing.
local h7, raw, wrap = ...
local start, close = wrap(raw.watch_start), wrap(raw.watch_close)

h7.fs.watch = function(path, opts, fn)
    if fn == nil and type(opts) == "function" then
        opts, fn = nil, opts
    end
    local id = start(path, opts, fn)
    local done = false
    return table.freeze({
        id = id,
        close = function()
            if not done then
                done = true
                close(id)
            end
        end,
    })
end
