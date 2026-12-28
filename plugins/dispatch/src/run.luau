--!strict
-- What a thread's log entries say (pure): the issue's recent events of the
-- chat it was filed from, and the agent's run for the pull request's Debug
-- section (its tools, commands, tests, errors, tokens and cost).

local Json = require("./json")
local Prompt = require("./prompt")

local M = {}

-- The commands and errors a run keeps.
local COMMANDS = 200

local TESTS = {
	"cargo test",
	"cargo nextest",
	"bun test",
	"npm test",
	"npm run test",
	"pnpm test",
	"yarn test",
	"pytest",
	"-m unittest",
	"go test",
	"registry.py check",
	"plugin test",
}

local function is_test(command: string): boolean
	for _, word in TESTS do
		if string.find(command, word, 1, true) then
			return true
		end
	end
	return false
end

export type Entry = { seq: number, kind: string, data: { [string]: any } }
export type Command = { text: string, failed: boolean }

export type Run = {
	number: number,
	started: number,
	tools: { [string]: number },
	commands: { Command },
	tests: { Command },
	errors: { string },
	-- Tool calls under way, by id: a command, or the tool's name.
	pending: { [string]: { command: Command?, tool: string } },
	usage: { input_tokens: number, output_tokens: number, cache_read: number, cache_write: number },
	cost: number?,
	turns: number,
}

function M.new(number: number, started: number): Run
	return {
		number = number,
		started = started,
		tools = {},
		commands = {},
		tests = {},
		errors = {},
		pending = {},
		usage = { input_tokens = 0, output_tokens = 0, cache_read = 0, cache_write = 0 },
		cost = nil,
		turns = 0,
	}
end

local function str(v: any): string
	return if type(v) == "string" then v else ""
end

local function num(v: any): number
	return if type(v) == "number" then v else 0
end

--- A tool call's input, decoded.
local function input(data: { [string]: any }): { [string]: any }
	local text = data.input_json
	if type(text) ~= "string" or text == "" then
		return {}
	end
	local value = Json.decode(text)
	return if type(value) == "table" then value else {}
end

--- What a tool call works on: its command, file, path, pattern or URL.
function M.target(data: { [string]: any }): string
	local i = input(data)
	for _, key in { "command", "file_path", "path", "pattern", "url", "query" } do
		if type(i[key]) == "string" then
			return i[key]
		end
	end
	return ""
end

--- An entry as an event the issue lists (Prompt.event), or nil.
function M.event(entry: Entry): Prompt.Event?
	local d = entry.data
	if entry.kind == "thread.user_message" then
		return { kind = "user", text = str(d.text) }
	elseif entry.kind == "thread.tool_call" then
		return { kind = "tool_call", name = str(d.name), target = M.target(d) }
	elseif entry.kind == "thread.tool_result" and d.is_error == true then
		return { kind = "tool_error", output = str(d.output) }
	elseif entry.kind == "thread.notice" then
		return { kind = "notice", level = str(d.level), text = str(d.text) }
	elseif entry.kind == "thread.turn_ended" then
		return {
			kind = "turn_ended",
			duration_ms = num(d.duration_ms),
			cost_usd = if type(d.cost_usd) == "number" then d.cost_usd else nil,
		}
	elseif entry.kind == "thread.closed" then
		return { kind = "ended", reason = str(d.reason) }
	end
	return nil
end

--- Adds one of the agent's log entries to its run; `redact` scrubs what
--- goes public.
function M.apply(run: Run, entry: Entry, redact: (string) -> string)
	local d = entry.data
	if entry.kind == "thread.tool_call" then
		local name = str(d.name)
		local id = str(d.id)
		run.tools[name] = (run.tools[name] or 0) + 1
		local command = input(d).command
		if type(command) == "string" and #run.commands < COMMANDS then
			local c: Command = { text = Prompt.one_line(redact(command), 200), failed = false }
			table.insert(run.commands, c)
			if is_test(c.text) then
				table.insert(run.tests, c)
			end
			run.pending[id] = { command = c, tool = name }
		else
			run.pending[id] = { tool = name }
		end
	elseif entry.kind == "thread.tool_result" then
		local id = str(d.id)
		local call = run.pending[id]
		run.pending[id] = nil
		if d.is_error ~= true then
			return
		end
		if call and call.command then
			call.command.failed = true
		end
		if #run.errors < COMMANDS then
			local what = if call then call.tool else "tool"
			table.insert(run.errors, what .. ": " .. Prompt.one_line(redact(str(d.output)), 200))
		end
	elseif entry.kind == "thread.notice" then
		if d.level ~= "info" and #run.errors < COMMANDS then
			table.insert(run.errors, "notice: " .. Prompt.one_line(redact(str(d.text)), 200))
		end
	elseif entry.kind == "thread.turn_ended" then
		run.turns += 1
		local usage = if type(d.usage) == "table" then d.usage else {}
		run.usage.input_tokens += num(usage.input_tokens)
		run.usage.output_tokens += num(usage.output_tokens)
		run.usage.cache_read += num(usage.cache_read_tokens)
		run.usage.cache_write += num(usage.cache_write_tokens)
		if type(d.cost_usd) == "number" then
			run.cost = (run.cost or 0) + d.cost_usd
		end
	end
end

--- What Prompt.run writes in the Debug section, from the run and what the
--- caller knows (`about`: version, os, arch, head, base, model, mode,
--- thread, ended).
function M.info(run: Run, about: { [string]: any }): { [string]: any }
	local info = table.clone(about)
	info.branch = Prompt.branch(run.number)
	info.started = run.started // 1000
	info.usage = {
		input_tokens = run.usage.input_tokens,
		output_tokens = run.usage.output_tokens,
		cache_read_input_tokens = run.usage.cache_read,
		cache_creation_input_tokens = run.usage.cache_write,
	}
	info.cost_usd = run.cost
	info.tools = run.tools
	info.commands = run.commands
	info.tests = run.tests
	info.errors = run.errors
	return info
end

return M
