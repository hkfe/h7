--!strict
-- The push rule (pure): a `run` call that starts `git push` is denied while
-- the last test run in its thread failed. init.luau feeds in each thread's
-- tool calls and results; a call is a test run when its command starts with
-- a test runner (`cargo test`, `npm test`, `pytest`...), and it failed when
-- its result is an error (the command exited non-zero). A test run the
-- person declined, or one cut short by a stop, did not fail: a call whose
-- approval was denied or cancelled is dropped, and a failed result that is
-- the last one before a stopped turn ends is forgotten. Commands are read
-- from the call's view, the same on every backend, and split as the gate
-- splits them: a shell wrapper (`bash -lc '...'`) is unwrapped, and each
-- part of a compound command counts.

local M = {}

--- What the handler answers: never an allow, and never anything else.
export type Verdict = "pass" | "ask" | { Deny: string }

--- The part of a tool.check input the rule reads.
export type Check = {
	read Thread: string,
	read Kind: string,
	read View: { read Command: string? }?,
}

--- Per thread: its test calls still running, its approvals open for
--- them, its last test run when it failed, and whether that failed result
--- is the thread's latest tool result (so a stop may have cut it short).
export type Tracker = {
	Running: { [string]: { [string]: string } },
	Asks: { [string]: { [string]: string } },
	Failed: { [string]: string },
	Latest: { [string]: boolean },
}

-- Commands that run tests. A part is a test run when it starts with one,
-- followed by the end or a space.
M.TESTS = {
	"cargo test",
	"cargo nextest",
	"npm test",
	"npm run test",
	"pnpm test",
	"pnpm run test",
	"yarn test",
	"yarn run test",
	"bun test",
	"bun run test",
	"deno test",
	"npx jest",
	"npx vitest",
	"jest",
	"vitest",
	"pytest",
	"python -m pytest",
	"python3 -m pytest",
	"python -m unittest",
	"python3 -m unittest",
	"uv run pytest",
	"go test",
	"make test",
	"dotnet test",
	"mvn test",
	"gradle test",
	"./gradlew test",
	"mix test",
	"rspec",
	"bundle exec rspec",
	"swift test",
	"ctest",
}

local SHELLS = { bash = true, sh = true, zsh = true, dash = true }
local POWERSHELLS = { pwsh = true, powershell = true }

local function trim(s: string): string
	return string.match(s, "^%s*(.-)%s*$") or s
end

-- Drops one pair of matching outer quotes.
local function unquote(s: string): string
	local first, last = string.sub(s, 1, 1), string.sub(s, -1)
	if #s >= 2 and first == last and (first == "'" or first == '"') then
		return string.sub(s, 2, -2)
	end
	return s
end

-- The program's name without its folder or `.exe`, in lower case.
local function program(word: string): string
	local name = string.match(word, "([^/\\]+)$") or word
	name = string.lower(name)
	return (string.gsub(name, "%.exe$", ""))
end

-- The command's first word, without outer quotes, and the rest after it.
-- A quoted program path (`"C:/Program Files/.../pwsh.exe"`) is one word.
local function firstWord(command: string): (string, string)
	local s = trim(command)
	local q = string.sub(s, 1, 1)
	if q == "'" or q == '"' then
		local close = string.find(s, q, 2, true)
		if close ~= nil then
			return string.sub(s, 2, close - 1), string.sub(s, close + 1)
		end
	end
	local word, rest = string.match(s, "^(%S+)(.*)$")
	return word or "", rest or ""
end

-- What follows a shell's `-c` flag group (`-c`, `-lc`), skipping other
-- flags before it (`-l -c`, `--login -c`), or nil.
local function afterDashC(rest: string): string?
	while true do
		local flag, after = string.match(rest, "^%s+(%-%S*)(.*)$")
		if flag == nil or after == nil then
			return nil
		end
		if string.match(flag, "^%-%a*c$") then
			return string.match(after, "^%s+(.*)$")
		end
		rest = after
	end
end

--- The command a shell wrapper runs (`bash -lc 'cargo test'`,
--- `pwsh -NoProfile -Command "..."`, `cmd /c ...`), or the command itself.
function M.unwrap(command: string): string
	local word, after = firstWord(command)
	local name = program(word)
	local rest: string? = nil
	if SHELLS[name] then
		rest = afterDashC(after)
	elseif POWERSHELLS[name] then
		rest = string.match(after, "^.-%s%-[Cc][Oo][Mm][Mm][Aa][Nn][Dd]%s+(.*)$")
			or string.match(after, "^.-%s%-[Cc]%s+(.*)$")
	elseif name == "cmd" then
		rest = string.match(after, "^%s+/[CcKk]%s+(.*)$")
	end
	if rest == nil then
		return command
	end
	return unquote(trim(rest))
end

--- Each part of a command, split at `;`, `&`, `|` and line breaks, with
--- leading `NAME=value` settings dropped.
function M.parts(command: string): { string }
	local out: { string } = {}
	for part in string.gmatch(M.unwrap(command), "[^;&|\r\n]+") do
		part = trim(part)
		while true do
			local after = string.match(part, "^[%a_][%w_]*=%S*%s+(.*)$")
			if after == nil then
				break
			end
			part = after
		end
		if part ~= "" then
			table.insert(out, part)
		end
	end
	return out
end

-- Whether `part` is `word` or starts with `word` and a space.
local function starts(part: string, word: string): boolean
	if string.sub(part, 1, #word) ~= word then
		return false
	end
	local after = string.sub(part, #word + 1, #word + 1)
	return after == "" or string.match(after, "%s") ~= nil
end

--- Whether any part of the command runs tests.
function M.isTest(command: string): boolean
	for _, part in M.parts(command) do
		for _, runner in M.TESTS do
			if starts(part, runner) then
				return true
			end
		end
	end
	return false
end

--- Whether any part of the command starts `git push`.
function M.isPush(command: string): boolean
	for _, part in M.parts(command) do
		if starts(part, "git push") then
			return true
		end
	end
	return false
end

function M.new(): Tracker
	return { Running = {}, Asks = {}, Failed = {}, Latest = {} }
end

--- A tool call was logged: remember it when it runs tests.
function M.called(t: Tracker, thread: string, id: string, command: string?)
	if command == nil or not M.isTest(command) then
		return
	end
	local running = t.Running[thread]
	if running == nil then
		running = {}
		t.Running[thread] = running
	end
	running[id] = command
end

-- Drops a test call: it is no longer running, or it never ran.
local function drop(t: Tracker, thread: string, id: string): string?
	local running = t.Running[thread]
	local command = running and running[id]
	if running == nil or command == nil then
		return nil
	end
	running[id] = nil
	if next(running) == nil then
		t.Running[thread] = nil
	end
	return command
end

--- An approval was asked for tool call `id` (nil when the backend does not
--- say which call).
function M.asked(t: Tracker, thread: string, request: string, id: string?)
	if id == nil then
		return
	end
	local asks = t.Asks[thread]
	if asks == nil then
		asks = {}
		t.Asks[thread] = asks
	end
	asks[request] = id
end

--- An approval was answered, or cancelled (`allowed` false). A test call
--- the person declined never ran, so its result is not a test run.
function M.answered(t: Tracker, thread: string, request: string, allowed: boolean)
	local asks = t.Asks[thread]
	local id = asks and asks[request]
	if asks == nil or id == nil then
		return
	end
	asks[request] = nil
	if next(asks) == nil then
		t.Asks[thread] = nil
	end
	if not allowed then
		drop(t, thread, id)
	end
end

--- A tool call's result was logged: a test run's result is now the
--- thread's last.
function M.finished(t: Tracker, thread: string, id: string, isError: boolean)
	t.Latest[thread] = nil
	local command = drop(t, thread, id)
	if command == nil then
		return
	end
	t.Failed[thread] = if isError then command else nil
	if isError then
		t.Latest[thread] = true
	end
end

--- A turn ended. When it was stopped and its last tool result was the
--- failed test run, the stop may have cut that run short: forget it.
function M.turnEnded(t: Tracker, thread: string, status: string)
	if status == "interrupted" and t.Latest[thread] then
		t.Failed[thread] = nil
	end
	t.Latest[thread] = nil
end

--- The thread closed: forget it.
function M.closed(t: Tracker, thread: string)
	t.Running[thread] = nil
	t.Asks[thread] = nil
	t.Failed[thread] = nil
	t.Latest[thread] = nil
end

--- The rule's verdict on one tool call. `on` is the plugin's setting.
function M.check(t: Tracker, req: Check, on: boolean): Verdict
	if not on or req.Kind ~= "run" then
		return "pass"
	end
	local failed = t.Failed[req.Thread]
	local command = req.View and req.View.Command
	if failed == nil or command == nil or not M.isPush(command) then
		return "pass"
	end
	if #failed > 60 then
		failed = string.sub(failed, 1, 57) .. "..."
	end
	return {
		Deny = string.format("the last test run in this thread failed (%s); make the tests pass before you push", failed),
	}
end

return M
