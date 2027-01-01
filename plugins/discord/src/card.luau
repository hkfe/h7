--!strict
-- What the card shows, from plain facts about the threads, so tests can
-- check it without H7. init.luau gathers the facts.

local Json = require("./json")

local M = {}

--- One thread, as the card needs it.
export type Thread = {
	Id: string,
	State: string,
	--- How many windows show it.
	Windows: number,
	SinceMs: number,
	Cwd: string,
	--- The name given in H7, never the first message.
	Name: string?,
	Model: string?,
	--- The tool call under way while busy.
	Tool: Tool?,
}

--- A tool call, as the card needs it.
export type Tool = { Name: string, Kind: string, Verb: string, Target: string }

export type Options = {
	ShowTitle: boolean,
	ShowFolder: boolean,
	ShowAction: boolean,
	ShowModel: boolean,
	ModelImages: { string },
}

local MODELS = { "opus", "sonnet", "haiku" }
local NAMES = { opus = "Opus", sonnet = "Sonnet", haiku = "Haiku" }

--- "opus", "sonnet" or "haiku" for a model id, or nil.
function M.family(model: string?): string?
	if model == nil then
		return nil
	end
	local lower = string.lower(model)
	for _, name in MODELS do
		if string.find(lower, name, 1, true) then
			return name
		end
	end
	return nil
end

-- The spaces that go from around the app id besides ASCII ones (%s):
-- Unicode's, as plugin.toml's pattern lets through.
local SPACES = {
	"\u{85}",
	"\u{A0}",
	"\u{1680}",
	"\u{2028}",
	"\u{2029}",
	"\u{202F}",
	"\u{205F}",
	"\u{3000}",
	"\u{FEFF}",
}
for code = 0x2000, 0x200A do
	table.insert(SPACES, utf8.char(code))
end

--- `text` without spaces around it, Unicode ones too.
function M.trim(text: string): string
	local before: string
	repeat
		before = text
		text = string.match(text, "^%s*(.-)%s*$") or text
		for _, space in SPACES do
			if string.sub(text, 1, #space) == space then
				text = string.sub(text, #space + 1)
			end
			if #text >= #space and string.sub(text, -#space) == space then
				text = string.sub(text, 1, -#space - 1)
			end
		end
	until text == before
	return text
end

--- The Discord app id from the client_id setting: digits only, nil for
--- H7's own app.
function M.appId(setting: string?): string?
	if setting == nil then
		return nil
	end
	return string.match(M.trim(setting), "^(%d+)$")
end

-- What each tool does, for show_action: its kind, its verb, and the input
-- field it works on.
local TOOLS: { [string]: { Kind: string, Verb: string, Field: string } } = {
	Bash = { Kind = "run", Verb = "Run", Field = "command" },
	Edit = { Kind = "edit", Verb = "Edit", Field = "file_path" },
	MultiEdit = { Kind = "edit", Verb = "Edit", Field = "file_path" },
	NotebookEdit = { Kind = "edit", Verb = "Edit", Field = "notebook_path" },
	Write = { Kind = "create", Verb = "Write", Field = "file_path" },
	Read = { Kind = "look", Verb = "Read", Field = "file_path" },
}

--- A thread.tool_call entry (its tool name and input JSON) as the card
--- needs it.
function M.tool(name: string, input: string): Tool
	local known = TOOLS[name]
	if known == nil then
		return { Name = name, Kind = "other", Verb = name, Target = "" }
	end
	local v = Json.decode(input)
	local target = if type(v) == "table" and type(v[known.Field]) == "string" then v[known.Field] else ""
	return { Name = name, Kind = known.Kind, Verb = known.Verb, Target = target }
end

-- The last part of a path.
local function baseName(path: string): string
	return string.match(path, "([^/\\]+)[/\\]*$") or path
end

-- 3 waiting for you, 2 working, 1 shown in a window, 0 nothing to show.
local function rank(t: Thread): number
	if t.State == "waiting" then
		return 3
	elseif t.State == "busy" then
		return 2
	elseif t.Windows > 0 then
		return 1
	end
	return 0
end

local function better(a: Thread, b: Thread): boolean
	local ra, rb = rank(a), rank(b)
	if ra ~= rb then
		return ra > rb
	end
	local wa, wb = a.Windows > 0, b.Windows > 0
	if wa ~= wb then
		return wa
	end
	if a.SinceMs ~= b.SinceMs then
		return a.SinceMs > b.SinceMs
	end
	return a.Id < b.Id
end

--- The thread the card is about: nil when no window shows one and none
--- works.
function M.focus(threads: { Thread }): Thread?
	local best: Thread? = nil
	for _, t in threads do
		if rank(t) > 0 and (best == nil or better(t, best)) then
			best = t
		end
	end
	return best
end

-- "Running Bash", or with show_action "Running cargo" (the program only:
-- the rest of a command can hold secrets) or "Edit lib.rs". Never a URL,
-- a search, or a folder: the card is public.
local function doing(tool: Tool?, showAction: boolean): string
	if tool == nil or tool.Name == "" then
		return "Working"
	end
	if not showAction or tool.Target == "" then
		return "Running " .. tool.Name
	end
	if tool.Kind == "run" then
		for word in string.gmatch(tool.Target, "%S+") do
			-- `TOKEN=... cmd`: the assignment is not the program.
			if not string.find(word, "=", 1, true) then
				local program = string.gsub(baseName(word), "[\"'`]", "")
				if program ~= "" then
					return "Running " .. program
				end
				break
			end
		end
	elseif tool.Kind == "edit" or tool.Kind == "create" or (tool.Kind == "look" and tool.Verb == "Read") then
		return tool.Verb .. " " .. baseName(tool.Target)
	end
	return "Running " .. tool.Name
end

--- The activity for `threads`, by the privacy options; nil for none.
function M.activity(threads: { Thread }, opts: Options): ActivityActivityInfo?
	local focus = M.focus(threads)
	if focus == nil then
		return nil
	end
	local state: string
	if focus.State == "waiting" then
		state = "Waiting for you"
	elseif focus.State == "busy" then
		state = doing(focus.Tool, opts.ShowAction)
	else
		state = "Idle"
	end
	local others = 0
	for _, t in threads do
		if t.Id ~= focus.Id and (t.State == "busy" or t.State == "waiting") then
			others += 1
		end
	end
	if others > 0 then
		state ..= string.format(" · %d agent%s", others, if others == 1 then "" else "s")
	end
	local parts: { string } = {}
	if opts.ShowTitle and focus.Name ~= nil and focus.Name ~= "" then
		table.insert(parts, focus.Name)
	end
	if opts.ShowFolder then
		table.insert(parts, baseName(focus.Cwd))
	end
	local activity: ActivityActivityInfo = {
		Details = if #parts > 0 then "Working on " .. table.concat(parts, " · ") else "Coding with Claude",
		State = state,
		LargeImage = "h7",
		LargeText = "h7.dev",
		Buttons = {},
	}
	if focus.SinceMs > 0 then
		activity.Start = focus.SinceMs // 1000
	end
	if opts.ShowModel then
		local family = M.family(focus.Model)
		if family then
			local name: string = NAMES[family]
			activity.LargeText = "h7.dev · " .. name
			if table.find(opts.ModelImages, family) then
				activity.SmallImage = family
				activity.SmallText = name
			end
		end
	end
	return activity
end

return M
