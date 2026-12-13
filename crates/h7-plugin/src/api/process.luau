-- h7.process glue (Task 8): called once per state with (h7, raw, wrap) before the sandbox freezes h7;
-- it adds its functions to h7 and returns nothing.
local h7, raw, wrap = ...
local spawn = wrap(raw.process_spawn)
local write, close_stdin = wrap(raw.process_write), wrap(raw.process_close_stdin)
local kill, running, wait = wrap(raw.process_kill), wrap(raw.process_running), wrap(raw.process_wait)

h7.process = {
    spawn = function(spec)
        local id, pid = spawn(spec)
        -- Methods ignore the self the colon passes; the id is captured.
        return table.freeze({
            id = id,
            pid = pid,
            write = function(_, data) write(id, data) end,
            close_stdin = function() close_stdin(id) end,
            kill = function() kill(id) end,
            wait = function() return wait(id) end,
            running = function() return running(id) end,
        })
    end,
}
