--!strict
-- The pure parts: a thinking block's first words, the model's prompt, and
-- cleaning the model's answer.

local M = {}

local LEADS = {
	"the user wants me to ",
	"the user wants ",
	"the user is asking me to ",
	"the user is asking ",
	"the user asks ",
	"i need to ",
	"i should ",
	"i'll ",
	"i will ",
	"let me ",
	"now i ",
	"now ",
	"okay, ",
	"ok, ",
	"ok so ",
	"so ",
	"first, ",
	"first ",
}

local function firstWords(line: string, most: number): string
	local out = {}
	for word in string.gmatch(line, "%S+") do
		table.insert(out, word)
		if #out == most then
			break
		end
	end
	return table.concat(out, " ")
end

--- The first sentence's first 6 words, without "I need to" and the like,
--- lowercased at the start: "parsing argv first". "" for no text.
function M.visible(text: string): string
	local first = string.match(text, "^%s*(.-)[%.!?\n]") or text
	first = string.gsub(first, "%s+", " ")
	first = string.gsub(first, "^ ", "")
	local lower = string.lower(first)
	for _, lead in LEADS do
		if string.sub(lower, 1, #lead) == lead then
			first = string.sub(first, #lead + 1)
			lower = string.lower(first)
		end
	end
	local summary = firstWords(first, 6)
	summary = string.gsub(summary, "%p+$", "")
	return string.lower(string.sub(summary, 1, 1)) .. string.sub(summary, 2)
end

--- A model's answer: its first line, no quotes or end punctuation, at most
--- 6 words.
function M.fromModel(text: string): string
	local line = string.match(text, "^%s*([^\n]*)") or ""
	line = string.gsub(line, "^[\"'`*]+", "")
	line = string.gsub(line, "[\"'`*%.!?:;,%s]+$", "")
	return firstWords(line, 6)
end

-- At most most bytes from the start, never half a UTF-8 character.
local function head(text: string, most: number): string
	if #text <= most then
		return text
	end
	local stop = most
	while stop > 0 do
		local byte = string.byte(text, stop + 1)
		if byte == nil or byte < 0x80 or byte >= 0xC0 then
			break
		end
		stop -= 1
	end
	return string.sub(text, 1, stop)
end

function M.prompt(text: string): string
	return "In 2 to 6 lowercase words, say what this reasoning is about."
		.. " Reply with the words only, no punctuation.\n\n"
		.. head(text, 4000)
end

return M
