--!strict
-- The pure parts: when a chat is due a title, the prompt, and cleaning the
-- model's answer.

local M = {}

--- One line of the chat: "user" (your message) or "text" (the agent's).
export type Entry = { Type: string, Text: string }

--- What autotitle knows of a chat.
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
	--- The chat's first exchange as M.first wrote it; "" until the first
	--- title. Kept because only the newest lines are kept.
	first: string?,
}

export type Rules = { EveryPrompts: number, EveryMinutes: number }

function M.fresh(): State
	return { title = "", by_prompt = 0, at_ms = 0, prompts = 0, off = false, first = "" }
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
-- Each line of the stored first exchange: small, as every chat keeps one.
local MAX_FIRST = 200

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

-- The user and assistant lines of entries; tool entries and blank ones are
-- left out.
local function lines(entries: { Entry }, most: number): { string }
	local out = {}
	for _, entry in entries do
		if entry.Type == "user" and string.find(entry.Text, "%S") then
			table.insert(out, "User: " .. head(entry.Text, most))
		elseif entry.Type == "text" and string.find(entry.Text, "%S") then
			table.insert(out, "Assistant: " .. head(entry.Text, most))
		end
	end
	return out
end

--- The first exchange of entries (its first two lines, short), to keep in
--- the store; "" when there is none.
function M.first(entries: { Entry }): string
	local all = lines(entries, MAX_FIRST)
	return table.concat(all, "\n\n", 1, math.min(2, #all))
end

--- The transcript as "User: ..." / "Assistant: ..." lines. A long chat keeps
--- its first exchange (what it set out to do) and the newest lines. first is
--- the stored first exchange: it heads the excerpt when entries, a read of
--- the newest entries only, no longer hold it.
function M.excerpt(entries: { Entry }, first: string?): string
	local all = lines(entries, MAX_TEXT)
	if first and first ~= "" and first ~= M.first(entries) then
		local rest = table.concat(all, "\n\n")
		local text = first .. "\n\n...\n\n" .. rest
		if #text <= MAX then
			return text
		end
		return first .. "\n\n...\n\n" .. tail(rest, math.max(0, MAX - #first))
	end
	local text = table.concat(all, "\n\n")
	if #text <= MAX or #all <= 2 then
		return if #text <= MAX then text else "... " .. tail(text, MAX)
	end
	local start = all[1] .. "\n\n" .. all[2]
	local rest = table.concat(all, "\n\n", 3)
	return start .. "\n\n...\n\n" .. tail(rest, math.max(0, MAX - #start))
end

function M.prompt(current: string, entries: { Entry }, first: string?): string
	-- One from before those were left out is no title to go on from.
	if current == "" or M.talks(current) then
		return "Write a title of 3 to 6 words for this chat between a user and a coding assistant."
			.. " Reply with the title only: no quotes, no punctuation at the end.\n\n"
			.. M.excerpt(entries, first)
	end
	return "A chat between a user and a coding assistant is titled \""
		.. current
		.. "\". Here is the chat.\n\n"
		.. M.excerpt(entries, first)
		.. "\n\nIf the topic changed, reply with a new title of 3 to 6 words."
		.. " If it did not, reply with the same title. Reply with the title only."
end

-- How an answer to the user starts, where a title was asked for: "I can't
-- open those files", "Sorry, but". No title of a chat does.
local TALKS = { ["i'm"] = true, ["i'll"] = true, ["i'd"] = true, ["i've"] = true, sorry = true, unfortunately = true }

-- What follows a bare "I" that is the speaker, besides "don't" and the
-- like. An Italian title may start with "I" too ("I test del parser"): no
-- word here is one Italian uses as a noun, as it does "test" or "check".
local VERBS = {}
for verb in
	string.gmatch(
		"am was can cannot could will would should must may might do did have had need want see saw think believe know"
			.. " understand notice found tried apologize appreciate just only also still",
		"%a+"
	)
do
	VERBS[verb] = true
end

--- Whether text, one line, talks to the user and is no title.
function M.talks(text: string): boolean
	local plain = string.lower((string.gsub(text, "’", "'")))
	local second = string.match(plain, "^%s*i%s+([%a']+)")
	if second then
		return VERBS[second] == true or string.find(second, "n't$") ~= nil
	end
	local first = string.match(plain, "^%s*([%a']+)[%s,.!]")
	return first ~= nil and TALKS[first] == true
end

--- One line, no quotes or end punctuation, at most 6 words; nil if empty,
--- or no title (see M.talks).
function M.clean(text: string): string?
	local line = string.match(text, "^%s*([^\n]*)") or ""
	line = string.gsub(line, "^[Tt]itle:%s*", "")
	line = string.gsub(line, "^[\"'`*]+", "")
	if M.talks(line) then
		return nil
	end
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
