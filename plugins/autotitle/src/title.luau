--!strict
-- The pure parts: when a chat is due a title, the prompt, and cleaning the
-- model's answer.

local M = {}

--- What autotitle keeps per chat (store "titles", thread scope, version 2).
export type State = {
	--- The title it gave; "" before the first.
	title: string,
	--- Your prompts counted when it last titled.
	by_prompt: number,
	--- When it last titled (Unix ms).
	at_ms: number,
	--- Your prompts so far.
	prompts: number,
	--- True once you named the chat yourself: it stops.
	off: boolean,
}

export type Rules = { EveryPrompts: number, EveryMinutes: number }

function M.fresh(): State
	return { title = "", by_prompt = 0, at_ms = 0, prompts = 0, off = false }
end

--- Whether a chat needs a (new) title now. Never without a new prompt since
--- the last title: an idle chat costs nothing.
function M.due(state: State, now: number, rules: Rules): boolean
	if state.off or state.prompts == 0 or state.prompts <= state.by_prompt then
		return false
	end
	if state.title == "" then
		return true
	end
	if rules.EveryPrompts > 0 and state.prompts - state.by_prompt >= rules.EveryPrompts then
		return true
	end
	return rules.EveryMinutes > 0 and now - state.at_ms >= rules.EveryMinutes * 60000
end

local MAX = 6000
local MAX_TEXT = 1500

-- Whether byte at of text is inside a UTF-8 character, not its start.
local function inside(text: string, at: number): boolean
	local byte = string.byte(text, at)
	return byte ~= nil and byte >= 0x80 and byte < 0xC0
end

-- At most most bytes from the start, never half a character.
local function head(text: string, most: number): string
	if #text <= most then
		return text
	end
	local stop = most
	while stop > 0 and inside(text, stop + 1) do
		stop -= 1
	end
	return string.sub(text, 1, stop) .. " ..."
end

-- At most most bytes from the end, never half a character.
local function tail(text: string, most: number): string
	local start = math.max(1, #text - most + 1)
	while inside(text, start) do
		start += 1
	end
	return string.sub(text, start)
end

--- The transcript as "User: ..." / "Assistant: ..." lines. A long chat keeps
--- its first exchange (what it set out to do) and the newest lines.
function M.excerpt(entries: { Entry }): string
	local lines = {}
	for _, entry in entries do
		if entry.Type == "user" then
			table.insert(lines, "User: " .. head(entry.Text, MAX_TEXT))
		elseif entry.Type == "text" then
			table.insert(lines, "Assistant: " .. head(entry.Text, MAX_TEXT))
		end
	end
	local text = table.concat(lines, "\n\n")
	if #text <= MAX or #lines <= 2 then
		return if #text <= MAX then text else "... " .. tail(text, MAX)
	end
	local first = lines[1] .. "\n\n" .. lines[2]
	local rest = table.concat(lines, "\n\n", 3)
	return first .. "\n\n...\n\n" .. tail(rest, math.max(0, MAX - #first))
end

function M.prompt(current: string, entries: { Entry }): string
	if current == "" then
		return "Write a title of 3 to 6 words for this chat between a user and a coding assistant."
			.. " Reply with the title only: no quotes, no punctuation at the end.\n\n"
			.. M.excerpt(entries)
	end
	return "A chat between a user and a coding assistant is titled \""
		.. current
		.. "\". Here is the chat.\n\n"
		.. M.excerpt(entries)
		.. "\n\nIf the topic changed, reply with a new title of 3 to 6 words."
		.. " If it did not, reply with the same title. Reply with the title only."
end

--- One line, no quotes or end punctuation, at most 6 words; nil if empty.
function M.clean(text: string): string?
	local line = string.match(text, "^%s*([^\n]*)") or ""
	line = string.gsub(line, "^[Tt]itle:%s*", "")
	line = string.gsub(line, "^[\"'`*]+", "")
	line = string.gsub(line, "[\"'`*%.!?:;,%s]+$", "")
	local words = {}
	for word in string.gmatch(line, "%S+") do
		table.insert(words, word)
		if #words == 6 then
			break
		end
	end
	return if #words > 0 then table.concat(words, " ") else nil
end

return M
