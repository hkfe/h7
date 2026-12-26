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

-- The most words of a thought that are shown.
local MOST = 8

-- Words a cut sentence does not end with.
local LOOSE: { [string]: boolean } = {}
for word in string.gmatch("a an and as at but by for from in is it its of on or so that the to was with", "%a+") do
	LOOSE[word] = true
end

-- The first line's first sentence. A dot in a word ends none: "parse.rs".
local function sentence(text: string): string
	local line = string.match(text, "^%s*([^\n]*)") or ""
	line = string.gsub(line, "%s+", " ")
	return string.match(line, "^(.-)[%.!?]+ ") or line
end

--- The first sentence's first words, without "I need to" and the like,
--- lowercased at the start: "parsing argv first". One that goes on ends
--- in "…". "" for no text.
function M.visible(text: string): string
	local first = sentence(text)
	local lower = string.lower(first)
	for _, lead in LEADS do
		if string.sub(lower, 1, #lead) == lead then
			first = string.sub(first, #lead + 1)
			lower = string.lower(first)
		end
	end
	first = string.gsub(first, " +$", "")
	local summary = firstWords(first, MOST)
	local cut = #summary < #first
	if cut then
		local last = string.match(summary, " (%S+)$")
		while last ~= nil and LOOSE[string.lower(last)] do
			summary = string.sub(summary, 1, #summary - #last - 1)
			last = string.match(summary, " (%S+)$")
		end
	end
	summary = string.gsub(summary, if cut then "[%.!?:;,]+$" else "%p+$", "")
	if summary == "" then
		return ""
	end
	return string.lower(string.sub(summary, 1, 1)) .. string.sub(summary, 2) .. if cut then "…" else ""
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
