-- tests: run the project's tests beside the agent, stream them into a panel, keep the result in
-- the status line and hand the failures to the agent in a compact form.

local parse = require("lib/parse")

local PANEL_LINES = 200   -- lines kept for the output panel
local REPORT_BYTES = 8192 -- what /test fix and run_tests send at most
local FLUSH_MS = 250      -- how often a running panel is redrawn
local MAX_SLOTS = 4       -- output panels and status bars each; the host allows 8 in all
local MEMORY_KEY = "tests/command"
local SUBCOMMANDS = { "run", "fix", "stop", "watch", "use", "which" }

-- Directories a watch never reports, besides the host's defaults (.git, target).
local WATCH_IGNORES = {
    "node_modules", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".tox",
    ".venv", "venv", "coverage", ".next", ".h7", "*.swp", "*~", ".#*",
}

h7.setting("command", {
    type = "string",
    default = "",
    description = "Test command for every project (\"\" = detect). /test use sets one per project.",
})
h7.setting("panel", {
    type = "boolean",
    default = true,
    description = "Stream the output into a bottom panel; kept open after a failure",
})

local runs = {}    -- session -> the running test run
local results = {} -- session -> the last finished run's result
local watches = {} -- session -> { handle, ctx, dir, pending }
local panels = {}  -- session -> output panel id
local bars = {}    -- session -> { id, used }: its status line segment

----------------------------------------------------------------------------------------------
-- Paths and detection

local function join(dir: string, name: string): string
    if string.match(dir, "[/\\]$") then
        return dir .. name
    end
    return dir .. "/" .. name
end

local function parent(dir: string): string?
    local up = string.match(dir, "^(.*)[/\\][^/\\]+[/\\]?$")
    if up == nil or up == "" then
        return nil
    end
    if string.match(up, "^%a:$") then
        return up .. "\\"
    end
    return up
end

-- False when the file is missing or outside the plugin's read grant.
local function exists(path: string): boolean
    local ok, found = pcall(h7.fs.exists, path)
    return ok and found == true
end

local function readable(dir: string): boolean
    return (pcall(h7.fs.exists, dir))
end

local function read(path: string): string?
    local ok, text = pcall(h7.fs.read, path)
    return if ok then text else nil
end

local function mentions(path: string, needle: string): boolean
    local text = read(path)
    return text ~= nil and string.find(text, needle, 1, true) ~= nil
end

-- The test command a directory's own files call for, or nil.
local function detect_in(dir: string): { string }?
    if exists(join(dir, "Cargo.toml")) then
        return { "cargo", "test" }
    end
    local package = read(join(dir, "package.json"))
    if package then
        local ok, manifest = pcall(h7.json.decode, package)
        local script = ok and type(manifest) == "table" and type(manifest.scripts) == "table"
            and manifest.scripts.test
        -- npm init writes a test script that only fails; it is no test command.
        if type(script) == "string" and not string.find(script, "no test specified", 1, true) then
            if exists(join(dir, "pnpm-lock.yaml")) then
                return { "pnpm", "test" }
            elseif exists(join(dir, "yarn.lock")) then
                return { "yarn", "test" }
            end
            return { "npm", "test" }
        end
    end
    if exists(join(dir, "go.mod")) then
        return { "go", "test", "./..." }
    end
    if exists(join(dir, "pytest.ini")) or exists(join(dir, "conftest.py"))
        or mentions(join(dir, "pyproject.toml"), "pytest")
        or mentions(join(dir, "setup.cfg"), "pytest")
        or mentions(join(dir, "tox.ini"), "pytest") then
        return { "pytest" }
    end
    for _, name in { "Makefile", "makefile", "GNUmakefile" } do
        local text = read(join(dir, name))
        if text and (string.match(text, "^test:") or string.find(text, "\ntest:", 1, true)) then
            return { "make", "test" }
        end
    end
    return nil
end

-- The nearest directory from `cwd` up, within the read grant, that `found(dir)` accepts.
local function upward(cwd: string, found: (string) -> any): (any, string?)
    local dir: string? = cwd
    for _ = 1, 64 do
        if dir == nil or not readable(dir) then
            break
        end
        local value = found(dir)
        if value then
            return value, dir
        end
        dir = parent(dir)
    end
    return nil, nil
end

local function project_root(cwd: string): string
    local _, root = upward(cwd, function(dir) return exists(join(dir, ".git")) end)
    return root or cwd
end

local function project_command(ctx): string?
    local ok, value = pcall(ctx.memory.get, "project", MEMORY_KEY)
    if ok and type(value) == "string" and value ~= "" then
        return value
    end
    return nil
end

-- { argv, dir, source } for the session, or nil with the reason.
local function resolve(ctx)
    local cwd = ctx.cwd
    if type(cwd) ~= "string" then
        return nil, "tests run in a session; this call has none"
    end
    local own = project_command(ctx)
    if own then
        return { argv = parse.words(own), dir = project_root(cwd), source = "/test use" }
    end
    local setting = h7.settings.get("command")
    if type(setting) == "string" and setting ~= "" then
        return { argv = parse.words(setting), dir = project_root(cwd), source = "the command setting" }
    end
    local argv, dir = upward(cwd, detect_in)
    if argv then
        return { argv = argv, dir = dir, source = "detected in " .. dir }
    end
    return nil, "no test command found here; set one with /test use <command>"
end

----------------------------------------------------------------------------------------------
-- The output panel

local function panel_id(session: string): string?
    if panels[session] then
        return panels[session]
    end
    local used = {}
    for _, id in panels do
        used[id] = true
    end
    for i = 1, MAX_SLOTS do
        local id = "output" .. i
        if not used[id] then
            panels[session] = id
            return id
        end
    end
    return nil
end

local function close_panel(session: string)
    local id = panels[session]
    if id then
        pcall(h7.ui.remove, id)
        panels[session] = nil
    end
end

local function styled(line: string)
    if string.find(line, "FAILED", 1, true) or string.find(line, "panicked", 1, true)
        or string.match(line, "^error") or string.match(line, "^%s*● ")
        or string.match(line, "^%s*%-%-%- FAIL") or string.match(line, "^FAIL") then
        return { text = line, style = "error" }
    end
    if string.match(line, "^test result: ok") or string.match(line, "^ok%s") then
        return { text = line, style = "ok" }
    end
    return line
end

local function shorten(text: string, max: number): string
    if #text <= max then
        return text
    end
    return string.sub(text, 1, max - 1) .. "…"
end

local function draw(run, title: string?)
    if not run.panel then
        return
    end
    local lines = {}
    for i = 1, #run.lines do
        lines[i] = styled(run.lines[i])
    end
    if #lines == 0 then
        lines[1] = { text = "waiting for output…", style = "dim" }
    end
    local widget = { type = "text", lines = lines }
    local ok = pcall(h7.ui.panel, {
        id = run.panel,
        region = "bottom",
        title = shorten(title or ("tests · " .. run.command), 60),
        height = 12,
        session = run.session,
        widget = widget,
    })
    if not ok then
        run.panel = nil
    end
end

----------------------------------------------------------------------------------------------
-- The status line

-- What the session's status says, and its tone; nil when there is nothing to say.
local function status_of(session: string): (string?, string?)
    if runs[session] then
        return "● testing…", "dim"
    end
    local r = results[session]
    local watching = if watches[session] then " ⟳" else ""
    if r then
        local tone = if r.ok then "ok" elseif r.code == nil then "dim" else "error"
        return parse.headline(r) .. watching, tone
    end
    if watches[session] then
        return "⟳ watching", "dim"
    end
    return nil, nil
end

-- Redraws the session's segment in the status line (one bar per session, the least recently
-- used one given up past MAX_SLOTS) and asks for h7.status to be read again.
local function refresh_status(session: string)
    h7.status_changed()
    local text, tone = status_of(session)
    local bar = bars[session]
    if not text then
        if bar then
            pcall(h7.ui.clear, "statusline", bar.id)
            bars[session] = nil
        end
        return
    end
    if not bar then
        local used, oldest = {}, nil
        for other, b in bars do
            used[b.id] = true
            if oldest == nil or b.used < bars[oldest].used then
                oldest = other
            end
        end
        local id = nil
        for i = 1, MAX_SLOTS do
            if not used["status" .. i] then
                id = "status" .. i
                break
            end
        end
        if id == nil and oldest then
            id = bars[oldest].id
            bars[oldest] = nil
        end
        bar = { id = id :: string, used = 0 }
        bars[session] = bar
    end
    bar.used = h7.now()
    pcall(h7.ui.statusline, { { text = " " .. text .. " ", tone = tone } }, { id = bar.id, session = session, priority = 5 })
end

----------------------------------------------------------------------------------------------
-- Runs

local function filter_args(program: string, filter: string): { string }
    local name = string.lower(string.match(program, "([^/\\]+)$") or program)
    name = string.gsub(name, "%.exe$", "")
    name = string.gsub(name, "%.cmd$", "")
    if name == "pytest" or name == "python" or name == "python3" then
        return { "-k", filter }
    elseif name == "go" then
        return { "-run", filter }
    elseif name == "npm" or name == "pnpm" or name == "yarn" then
        return { "--", "-t", filter }
    elseif name == "make" then
        -- An extra word would be another make target.
        error({ code = "invalid_argument", message = "make takes no test filter; set a command that does with /test use" })
    end
    return { filter }
end

local function elapsed(run): number
    return (h7.now() - run.started) / 1000
end

local function summary(r): string
    local text = parse.headline(r)
    if r.ignored and r.ignored > 0 then
        text ..= string.format(", %d ignored", r.ignored)
    end
    return string.format("%s (%.1fs)", text, r.seconds or 0)
end

local start -- forward: watches restart runs

local function finish(run, exit)
    if run.timer then
        run.timer:cancel()
    end
    local code = if exit.killed then nil else exit.code
    local r = run.parser:finish(code)
    r.command = run.command
    r.seconds = elapsed(run)
    results[run.session] = r
    runs[run.session] = nil
    refresh_status(run.session)
    if r.ok then
        close_panel(run.session)
    else
        draw(run, "tests · " .. parse.headline(r) .. " · " .. run.command)
    end
    if run.notify then
        local text = summary(r)
        if not r.ok and code ~= nil then
            local names = {}
            for i = 1, math.min(3, #r.failures) do
                names[i] = r.failures[i].name
            end
            if #names > 0 then
                text ..= ": " .. table.concat(names, ", ") .. (if #r.failures > 3 then ", …" else "")
            end
            text ..= ". /test fix sends the failures to the agent."
        end
        pcall(run.ctx.notice, text, if r.ok or code == nil then "info" else "warn")
    end
    local watch = watches[run.session]
    if watch and watch.pending then
        watch.pending = false
        pcall(start, watch.ctx, {}, { notify = true })
    end
end

-- Starts the session's tests; returns the run. opts: { notify, filter }.
function start(ctx, extra: { string }, opts)
    local session = ctx.session
    if runs[session] then
        error({ code = "invalid_argument", message = "tests are already running here; /test stop ends them" })
    end
    local plan, why = resolve(ctx)
    if not plan then
        error({ code = "not_found", message = why })
    end
    local argv = table.clone(plan.argv)
    if #argv == 0 then
        error({ code = "invalid_argument", message = "the test command is empty" })
    end
    if opts.filter and opts.filter ~= "" then
        for _, word in filter_args(argv[1], opts.filter) do
            table.insert(argv, word)
        end
    end
    for _, word in extra do
        table.insert(argv, word)
    end
    local run = {
        session = session,
        ctx = ctx,
        notify = opts.notify,
        command = table.concat(argv, " "),
        dir = plan.dir,
        parser = parse.new(),
        lines = {},
        dirty = false,
        started = h7.now(),
    }
    local function line(data: string)
        run.parser:line(data)
        if run.panel then
            if #run.lines >= PANEL_LINES then
                table.remove(run.lines, 1)
            end
            table.insert(run.lines, parse.strip_ansi(data))
            run.dirty = true
        end
    end
    local program = table.remove(argv, 1) :: string
    -- Registered first: the exit callback clears it, and must find this run.
    runs[session] = run
    local ok, handle = pcall(h7.process.spawn, {
        cmd = program,
        args = argv,
        cwd = plan.dir,
        env = { CARGO_TERM_COLOR = "never", NO_COLOR = "1" },
        stdout = line,
        stderr = line,
        exit = function(exit) finish(run, exit) end,
    })
    if not ok then
        runs[session] = nil
        local e = handle
        if type(e) == "table" and e.code == "permission_denied" then
            error({
                code = "permission_denied",
                message = string.format(
                    "%s is not in the tests plugin's exec grant; add it to exec in its plugin.toml and approve it again",
                    program
                ),
            })
        end
        error(e)
    end
    run.handle = handle
    -- Nothing to type into: a runner waiting on stdin gets end of file at once.
    pcall(handle.close_stdin, handle)
    if h7.settings.get("panel") and opts.notify then
        run.panel = panel_id(session)
        draw(run)
        run.timer = h7.every(FLUSH_MS, function()
            if run.dirty then
                run.dirty = false
                draw(run)
            end
        end)
    end
    refresh_status(session)
    return run
end

----------------------------------------------------------------------------------------------
-- Watch

local function gitignore_globs(dir: string): { string }
    local globs = {}
    local text = read(join(dir, ".gitignore"))
    if not text then
        return globs
    end
    for raw in string.gmatch(text, "[^\r\n]+") do
        local line = string.match(raw, "^%s*(.-)%s*$")
        -- Negations and character classes have no equivalent in the watcher's globs.
        if line ~= "" and not string.match(line, "^[#!]") and not string.find(line, "[", 1, true) then
            line = string.gsub(line, "^/", "")
            line = string.gsub(line, "/$", "")
            if line ~= "" and #line <= 200 then
                table.insert(globs, line)
            end
        end
    end
    return globs
end

local function stop_watch(session: string): boolean
    local watch = watches[session]
    if not watch then
        return false
    end
    pcall(watch.handle.close, watch.handle)
    watches[session] = nil
    refresh_status(session)
    return true
end

local function start_watch(ctx)
    local plan, why = resolve(ctx)
    if not plan then
        error({ code = "not_found", message = why })
    end
    local ignore = table.clone(WATCH_IGNORES)
    for _, glob in gitignore_globs(plan.dir) do
        if #ignore >= 30 then -- the host takes 32, with its own two defaults
            break
        end
        table.insert(ignore, glob)
    end
    local watch = { ctx = ctx, dir = plan.dir, pending = false }
    watch.handle = h7.fs.watch(plan.dir, { recursive = true, ignore = ignore, debounce_ms = 500 }, function()
        if runs[ctx.session] then
            watch.pending = true
        else
            pcall(start, ctx, {}, { notify = true })
        end
    end)
    watches[ctx.session] = watch
    refresh_status(ctx.session)
    return plan
end

----------------------------------------------------------------------------------------------
-- What the agent gets

-- Hands `text` to the agent of `session` as an AgentTunnel message from this plugin (a turn of
-- its own, or context for the user's next message when the agent is busy). Returns nil when
-- it was sent, else what went wrong, for a notice.
local function hand_to_agent(command: string, session: string?, subject: string, text: string): string?
    if not h7.has("tunnel") then
        error({ code = "failed", message = command .. " needs an h7 with AgentTunnel (h7.tunnel); update h7" }, 0)
    end
    if session == nil then
        error({ code = "invalid_argument", message = command .. " needs a session" }, 0)
    end
    local ok, e = pcall(h7.tunnel.send, "session:" .. session, text, { subject = subject, deliver = "turn" })
    if ok then
        return nil
    end
    local code = if type(e) == "table" then e.code else nil
    local why = tostring(if type(e) == "table" then e.message else e)
    if code == "refused" then
        return "the session refused the message (" .. why .. ")"
    elseif code == "exited" or code == "not_found" then
        return "the session is gone"
    elseif code == "limit" then
        return "too many messages for now (" .. why .. "); try again in a minute"
    end
    return "could not send: " .. why
end

local function tool_result(r)
    local out = {
        command = r.command,
        ok = r.ok,
        passed = r.passed,
        failed = r.failed,
        ignored = r.ignored,
        seconds = math.floor(r.seconds * 10 + 0.5) / 10,
    }
    if r.broken then
        local lines = if #r.errors > 0 then r.errors else r.tail
        out.error = "the command failed before any test ran (exit " .. tostring(r.code) .. ")"
        out.output = string.sub(table.concat(lines, "\n"), 1, REPORT_BYTES)
        return out
    end
    local failures = {}
    local budget = REPORT_BYTES
    for _, f in r.failures do
        local text = table.concat(f.lines, "\n")
        if #text > budget then
            text = string.sub(text, 1, math.max(0, budget))
        end
        budget -= #text
        table.insert(failures, { name = f.name, output = text })
    end
    out.failures = h7.json.array(failures)
    return out
end

----------------------------------------------------------------------------------------------
-- Commands, tool, status

local USAGE = "usage: /test [args] | run [args] | fix | stop | watch [off] | use [command] | which"

h7.command("test", {
    description = "Run the project's tests (fix, stop, watch, use, which)",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = USAGE,
            complete = function(prefix)
                local out = {}
                for _, name in SUBCOMMANDS do
                    if string.sub(name, 1, #prefix) == prefix then
                        table.insert(out, name)
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    local line = args.args or ""
    local sub, rest = string.match(line, "^%s*(%S*)%s*(.-)%s*$")
    if sub == "fix" then
        local r = results[ctx.session]
        if not r then
            ctx.notice("no test run yet in this session; /test runs them")
        elseif r.ok then
            ctx.notice("the last test run passed; nothing to fix")
        elseif r.code == nil then
            ctx.notice("the last test run was stopped; run /test again first")
        else
            local text = "The last test run failed. Fix the cause, then run the tests again.\n\n"
                .. parse.report(r, r.command, REPORT_BYTES)
            local failed = hand_to_agent("/test fix", ctx.session, shorten("test failures: " .. r.command, 100), text)
            if failed then
                ctx.notice("/test fix: " .. failed, "warn")
            end
        end
    elseif sub == "stop" then
        local run = runs[ctx.session]
        local watching = stop_watch(ctx.session)
        if run and run.handle then
            run.handle:kill()
        elseif not run and not watching then
            ctx.notice("no test run or watch here")
        end
        if watching then
            ctx.notice("stopped watching")
        end
    elseif sub == "watch" then
        if rest == "off" or watches[ctx.session] then
            if stop_watch(ctx.session) then
                ctx.notice("stopped watching")
            else
                ctx.notice("not watching")
            end
            return
        end
        local plan = start_watch(ctx)
        ctx.notice("watching " .. plan.dir .. "; a saved change reruns " .. table.concat(plan.argv, " "))
    elseif sub == "use" then
        if rest == "" then
            ctx.memory.delete("project", MEMORY_KEY)
            ctx.notice("this project uses the detected command again")
        else
            parse.words(rest) -- refuses an unclosed quote before it is stored
            ctx.memory.set("project", MEMORY_KEY, rest)
            ctx.notice("this project runs " .. rest)
        end
    elseif sub == "which" then
        local plan, why = resolve(ctx)
        if plan then
            ctx.notice(string.format("%s in %s (%s)", table.concat(plan.argv, " "), plan.dir, plan.source))
        else
            ctx.notice("" .. why)
        end
    else
        if sub == "run" then
            line = rest
        end
        local run = start(ctx, parse.words(line), { notify = true })
        ctx.notice("running " .. run.command)
    end
end)

h7.tool({
    name = "run_tests",
    description = "Run the project's test suite (the command the user configured or the one detected "
        .. "from Cargo.toml, package.json, go.mod, pytest or Makefile) and return the counts and "
        .. "each failure's output. `filter` narrows the run to matching tests.",
    input_schema = {
        type = "object",
        properties = {
            filter = { type = "string", description = "Run only tests whose name matches" },
        },
    },
    timeout_ms = 600000,
}, function(input, ctx)
    if type(ctx.session) ~= "string" then
        error({ code = "invalid_argument", message = "run_tests runs in an agent's session" })
    end
    local filter = if type(input) == "table" and type(input.filter) == "string" then input.filter else nil
    local run = start(ctx, {}, { notify = false, filter = filter })
    run.handle:wait()
    local r = results[ctx.session]
    if not r then
        -- The session ended, or the run was stopped before it finished.
        error({ code = "failed", message = "the test run ended without a result" })
    end
    return tool_result(r)
end)

h7.status(function(ctx)
    return (status_of(ctx.session))
end)

h7.on("session_exited", function(_, ctx)
    local run = runs[ctx.session]
    if run then
        run.notify = false
        if run.handle then
            pcall(run.handle.kill, run.handle)
        end
    end
    stop_watch(ctx.session)
    close_panel(ctx.session)
    results[ctx.session] = nil
    refresh_status(ctx.session)
end)
