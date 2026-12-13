-- Streaming parser for test runner output: cargo test, pytest, Jest, Vitest and go test.
--
-- local p = parse.new()
-- p:line(text)             -- every output line, stdout and stderr, in order
-- local r = p:finish(code) -- { runner, passed, failed, ignored, failures, errors, tail, ok }
--
-- Memory stays bounded whatever the run prints: counts are folded in as they arrive, at most
-- MAX_FAILURES failures with MAX_FAILURE_LINES lines each are kept, plus the last TAIL_LINES lines.
-- It needs nothing from h7, so other plugins can use it as a library (`require("@tests/parse")`).

local MAX_FAILURES = 50
local MAX_FAILURE_LINES = 40
local MAX_ERROR_LINES = 60
local TAIL_LINES = 60

local parse = {}

--- Removes ANSI escape sequences (colours, cursor moves, OSC titles) and carriage returns.
function parse.strip_ansi(text: string): string
    text = string.gsub(text, "\27%][^\7\27]*\7", "")        -- OSC ... BEL
    text = string.gsub(text, "\27%][^\27]*\27\\", "")       -- OSC ... ST
    text = string.gsub(text, "\27%[[%d;?]*[ -/]*[@-~]", "") -- CSI
    text = string.gsub(text, "\27[@-Z\\-_]", "")            -- other two-byte escapes
    text = string.gsub(text, "\r", "")
    return text
end

local function number_before(text: string, word: string): number?
    local n = string.match(text, "(%d+) " .. word)
    return if n then tonumber(n) else nil
end

local Parser = {}
Parser.__index = Parser

function parse.new()
    return setmetatable({
        runner = nil, -- "cargo" | "pytest" | "jest" | "vitest" | "go", once recognised
        passed = 0,
        failed = 0,
        ignored = 0,
        summaries = 0, -- summary lines seen
        failures = {}, -- { { name, lines } }, in the order they were reported
        by_name = {},
        block = nil,   -- the failure whose output lines are being collected
        errors = {},   -- compiler or collection errors
        in_error = false,
        tail = {},
        tail_at = 0,
    }, Parser)
end

function Parser:failure(name: string)
    local existing = self.by_name[name]
    if existing then
        return existing
    end
    if #self.failures >= MAX_FAILURES then
        return nil
    end
    local f = { name = name, lines = {} }
    table.insert(self.failures, f)
    self.by_name[name] = f
    return f
end

function Parser:open(name: string)
    self.block = self:failure(name)
end

function Parser:collect(text: string)
    local block = self.block
    if block and #block.lines < MAX_FAILURE_LINES then
        table.insert(block.lines, text)
    end
end

function Parser:remember(text: string)
    self.tail_at = self.tail_at % TAIL_LINES + 1
    self.tail[self.tail_at] = text
end

-- Each runner's rules. A rule returns true when it consumed the line.

local function cargo(self, text: string): boolean
    local ok, passed, failed, ignored =
        string.match(text, "^test result: (%a+)%. (%d+) passed; (%d+) failed; (%d+) ignored")
    if ok then
        self.runner = "cargo"
        self.passed += tonumber(passed) or 0
        self.failed += tonumber(failed) or 0
        self.ignored += tonumber(ignored) or 0
        self.summaries += 1
        self.block = nil
        return true
    end
    local name = string.match(text, "^%-%-%-%- (.+) stdout %-%-%-%-$")
        or string.match(text, "^%-%-%-%- (.+) stderr %-%-%-%-$")
    if name then
        self.runner = "cargo"
        self:open(name)
        return true
    end
    if text == "failures:" or text == "successes:" then
        self.block = nil
        return true
    end
    name = string.match(text, "^test (.+) %.%.%. FAILED$")
    if name then
        self.runner = "cargo"
        self:failure(name)
        return true
    end
    -- rustc diagnostics: `error[E0425]: ...` or `error: ...`, up to the next blank line.
    if not self.block and string.match(text, "^error[%[:]")
        and not string.match(text, "^error: test failed")
        and not string.match(text, "^error: %d+ targets? failed") then
        self.in_error = true
    end
    return false
end

local function pytest(self, text: string): boolean
    -- `==== 2 failed, 10 passed, 1 skipped in 0.52s ====` (the final, cumulative line)
    local inner = string.match(text, "^=+ (.-) =+$")
    if inner and string.match(inner, " in [%d%.]+s") and
        (string.find(inner, "passed", 1, true) or string.find(inner, "failed", 1, true)
            or string.find(inner, "error", 1, true) or string.find(inner, "no tests ran", 1, true)) then
        self.runner = "pytest"
        self.passed = number_before(inner, "passed") or 0
        self.failed = (number_before(inner, "failed") or 0) + (number_before(inner, "errors?") or 0)
        self.ignored = (number_before(inner, "skipped") or 0) + (number_before(inner, "xfailed") or 0)
        self.summaries += 1
        self.block = nil
        return true
    end
    if inner then
        -- `==== FAILURES ====`, `==== short test summary info ====`: section headers end a block.
        self.block = nil
        return true
    end
    local name = string.match(text, "^_+ (.-) _+$")
    if name and name ~= "" then
        self.runner = "pytest"
        self:open(name)
        return true
    end
    name = string.match(text, "^FAILED (%S+)") or string.match(text, "^ERROR (%S+)")
    if name and (string.find(name, "::", 1, true) or string.find(name, ".py", 1, true)) then
        self.runner = "pytest"
        self.block = nil
        -- The short summary repeats what the blocks already hold; record names only once.
        local short = string.match(name, "::([^:]+)$")
        if not (short and self.by_name[short]) then
            self:failure(name)
        end
        return true
    end
    return false
end

local function jest(self, text: string): boolean
    -- Jest: `Tests:       1 failed, 5 passed, 6 total`; Vitest: `      Tests  1 failed | 3 passed (4)`.
    local counts = string.match(text, "^%s*Tests:%s+(.*%d.*)$")
    local runner = "jest"
    if not counts then
        counts = string.match(text, "^%s*Tests%s+(%d.*)$")
        runner = "vitest"
    end
    if counts then
        self.runner = runner
        self.passed = number_before(counts, "passed") or 0
        self.failed = number_before(counts, "failed") or 0
        self.ignored = (number_before(counts, "skipped") or 0) + (number_before(counts, "todo") or 0)
        self.summaries += 1
        self.block = nil
        return true
    end
    -- Jest failure headers: `  ● Suite › does a thing`
    local name = string.match(text, "^%s*● (.+)$")
    -- `● Console` heads logged output, not a failure.
    if name and name ~= "Console" then
        self.runner = self.runner or "jest"
        self:open(name)
        return true
    end
    -- Vitest: ` FAIL  src/a.test.ts > suite > does a thing`
    name = string.match(text, "^%s*FAIL%s+(.+ > .+)$")
    if name then
        self.runner = "vitest"
        self:open(name)
        return true
    end
    -- Jest's per-file lines (`PASS src/a.test.js`) end the block before them; go's tab-separated
    -- `FAIL\tpkg` lines are not these.
    if string.match(text, "^%s*PASS [^\t]+$") or string.match(text, "^%s*FAIL [^\t]+$") then
        self.block = nil
        return true
    end
    if string.match(text, "^Test Suites:") or string.match(text, "^%s*Test Files%s") then
        self.block = nil
        return true
    end
    return false
end

local function gotest(self, text: string): boolean
    local name = string.match(text, "^%s*%-%-%- FAIL: (%S+)")
    if name then
        self.runner = "go"
        self.failed += 1
        self:open(name)
        return true
    end
    if string.match(text, "^%s*%-%-%- PASS: ") then
        self.runner = "go"
        self.passed += 1
        self.block = nil
        return true
    end
    if string.match(text, "^%s*%-%-%- SKIP: ") then
        self.runner = "go"
        self.ignored += 1
        self.block = nil
        return true
    end
    if string.match(text, "^ok%s+%S+") or string.match(text, "^FAIL%s+%S+") or text == "FAIL" or text == "PASS" then
        if string.match(text, "^ok%s") or string.match(text, "^FAIL%s") then
            self.runner = "go"
            self.summaries += 1
        end
        self.block = nil
        return true
    end
    -- In a go failure block, the test's log lines are indented; anything else ends it.
    if self.runner == "go" and self.block and not string.match(text, "^%s") then
        self.block = nil
    end
    return false
end

function Parser:line(raw: string)
    local text = parse.strip_ansi(raw)
    self:remember(text)
    if self.in_error then
        if text == "" then
            self.in_error = false
        elseif #self.errors < MAX_ERROR_LINES then
            table.insert(self.errors, text)
        end
        return
    end
    if cargo(self, text) or pytest(self, text) or jest(self, text) or gotest(self, text) then
        return
    end
    if self.in_error then -- cargo() saw the first line of a diagnostic
        table.insert(self.errors, text)
        return
    end
    self:collect(text)
end

--- The result once the program has exited with `code` (nil: killed).
function Parser:finish(code: number?)
    local tail = {}
    for i = 1, TAIL_LINES do
        local line = self.tail[(self.tail_at + i - 1) % TAIL_LINES + 1]
        if line ~= nil then
            table.insert(tail, line)
        end
    end
    local failed = math.max(self.failed, #self.failures)
    for _, f in self.failures do
        -- Trim the blank lines runners put around a block.
        while #f.lines > 0 and string.match(f.lines[#f.lines], "^%s*$") do
            table.remove(f.lines)
        end
        while #f.lines > 0 and string.match(f.lines[1], "^%s*$") do
            table.remove(f.lines, 1)
        end
    end
    return {
        runner = self.runner,
        passed = self.passed,
        failed = failed,
        ignored = self.ignored,
        failures = self.failures,
        errors = self.errors,
        tail = tail,
        code = code,
        ok = code == 0 and failed == 0,
        -- Non-zero exit without a single test summary: the build or collection broke.
        broken = code ~= nil and code ~= 0 and self.summaries == 0 and #self.failures == 0,
    }
end

--- A one-line summary for a status segment (at most 32 characters).
function parse.headline(r): string
    if r.code == nil then
        return "■ tests stopped"
    end
    if r.ok then
        if r.passed > 0 then
            return string.format("✓ %d passed", r.passed)
        end
        return "✓ tests passed"
    end
    if r.broken then
        return "✗ build failed"
    end
    if r.failed > 0 then
        return string.format("✗ %d failed", r.failed)
    end
    return string.format("✗ exit %d", r.code)
end

--- The failures as Markdown for the agent, at most `limit` bytes.
function parse.report(r, command: string, limit: number): string
    local out = {}
    local size = 0
    local function add(text: string): boolean
        if size + #text + 1 > limit then
            return false
        end
        table.insert(out, text)
        size += #text + 1
        return true
    end
    if r.broken then
        add(string.format("`%s` failed before any test ran (exit %s).", command, tostring(r.code)))
        local lines = if #r.errors > 0 then r.errors else r.tail
        add("```")
        for _, line in lines do
            if not add(line) then
                break
            end
        end
        add("```")
        return table.concat(out, "\n")
    end
    add(string.format("`%s`: %d failed, %d passed.", command, r.failed, r.passed))
    local shown = 0
    for _, f in r.failures do
        if not add("") or not add("### " .. f.name) then
            break
        end
        shown += 1
        if #f.lines > 0 then
            add("```")
            for _, line in f.lines do
                if size + #line + 6 > limit then
                    break
                end
                add(line)
            end
            add("```")
        end
    end
    if shown < #r.failures then
        table.insert(out, string.format("\n(%d more failures not shown)", #r.failures - shown))
    end
    return table.concat(out, "\n")
end

--- Splits a command line into words: whitespace separates, single and double quotes group, and a
--- backslash escapes a quote, a backslash or a space (any other backslash is kept, so Windows
--- paths need no doubling). There is no shell: no variables, globs, pipes or redirections.
function parse.words(line: string): { string }
    local words = {}
    local current: { string }? = nil
    local quote: string? = nil
    local i = 1
    while i <= #line do
        local c = string.sub(line, i, i)
        if quote then
            if c == quote then
                quote = nil
            elseif c == "\\" and quote == '"' and string.match(string.sub(line, i + 1, i + 1), '["\\]') then
                i += 1
                table.insert(current :: { string }, string.sub(line, i, i))
            else
                table.insert(current :: { string }, c)
            end
        elseif c == "'" or c == '"' then
            quote = c
            current = current or {}
        elseif c == "\\" and string.match(string.sub(line, i + 1, i + 1), "[\"'\\%s]") then
            i += 1
            current = current or {}
            table.insert(current :: { string }, string.sub(line, i, i))
        elseif string.match(c, "%s") then
            if current then
                table.insert(words, table.concat(current))
                current = nil
            end
        else
            current = current or {}
            table.insert(current :: { string }, c)
        end
        i += 1
    end
    if quote then
        error({ code = "invalid_argument", message = "unclosed " .. quote .. " in: " .. line })
    end
    if current then
        table.insert(words, table.concat(current))
    end
    return words
end

return table.freeze(parse)
