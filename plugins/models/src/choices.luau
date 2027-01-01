--!strict
-- The lists /model and /mode offer, from the thread's backend.

local M = {}

-- The first row of the effort list: leave it to the CLI.
local DEFAULT_EFFORT: Choice = {
	Id = "default",
	Label = "default",
	Description = "What the CLI picks for the model",
}
M.DEFAULT_EFFORT = DEFAULT_EFFORT

-- What each effort means, for an effort the backend gives no words.
local EFFORT_ABOUT: { [string]: string } = {
	low = "Quick answers, little thinking",
	medium = "Some thinking, for everyday tasks",
	high = "Thinks it through",
	xhigh = "Thinks hard, for tricky problems",
	max = "Thinks as long as it needs",
}

-- What a model's id says: `claude-opus-5-6-20260101[1m]` is of the family
-- `opus`, version 5.6, with the tag `[1m]`; `gpt-6.3-mini` of `gpt-mini`,
-- version 6.3. An alias (`opus`) says no version.
type Name = { family: string, version: { number }?, tag: string }

local function parse(id: string): Name
	local name = string.lower(id)
	local tag = string.match(name, "%[.*%]$") or ""
	name = string.sub(name, 1, #name - #tag)
	-- As other hosts write them: `us.anthropic.claude-...-v1:0`, `claude-...@date`.
	name = string.gsub(name, "^.*claude%-", "")
	name = string.gsub(string.gsub(name, "@.*$", ""), "%-v%d+:%d+$", "")
	-- The day it came out.
	name = string.gsub(string.gsub(name, "%-%d%d%d%d%d%d%d%d$", ""), "%-%d%d%d%d%-%d%d%-%d%d$", "")
	local family: { string }, version: { number } = {}, {}
	for _, part in string.split(name, "-") do
		if string.match(part, "^%d[%d%.]*$") then
			for digits in string.gmatch(part, "%d+") do
				table.insert(version, tonumber(digits) :: number)
			end
		else
			table.insert(family, part)
		end
	end
	return {
		family = table.concat(family, "-"),
		version = if #version > 0 then version else nil,
		tag = tag,
	}
end

-- Above 0 when version `a` is newer than `b`, 0 when they are the same.
local function compare(a: { number }, b: { number }): number
	for i = 1, math.max(#a, #b) do
		local apart = (a[i] or 0) - (b[i] or 0)
		if apart ~= 0 then
			return apart
		end
	end
	return 0
end

-- As `parse`, but an alias has the version its words name ("Opus 5.6, for
-- complex work"), if they do.
local function nameOf(choice: Choice): Name
	local name = parse(choice.Id)
	if not name.version and name.family ~= "" then
		local family = string.gsub(name.family, "%p", "%%%0")
		local words = string.lower(choice.Label .. "\n" .. choice.Description)
		local said = string.match(words, "%f[%w]" .. family .. " (%d+%.?%d*)")
		if said then
			name.version = parse(said).version
		end
	end
	return name
end

-- The models the backend lists, without its `default`: the newest of each
-- family, then the older ones. The number is how many are not older.
function M.models(info: BackendInfo): ({ Choice }, number)
	local newest: { [string]: { number } } = {}
	for _, choice in info.Models do
		local name = nameOf(choice)
		local best = newest[name.family]
		if name.version and (not best or compare(name.version, best) > 0) then
			newest[name.family] = name.version
		end
	end
	local out: { Choice }, older: { Choice } = {}, {}
	for _, choice in info.Models do
		local name = nameOf(choice)
		if choice.Id == "default" then
			continue
		elseif name.version and compare(name.version, newest[name.family]) < 0 then
			table.insert(older, choice)
		else
			table.insert(out, choice)
		end
	end
	local new = #out
	table.move(older, 1, #older, new + 1, out)
	return out, new
end

-- The choice in `list` the thread's model `id` is, else nil: that very id,
-- else one of its family whose version is the same or not said. Of several,
-- one that says the version, then one with the same tag, then the newest.
function M.inUse(list: { Choice }, id: string): Choice?
	local exact = M.find(list, id)
	if exact then
		return exact
	end
	local model = parse(id)
	local found: Choice?, most = nil, -1
	local newest: { number } = {}
	for _, choice in list do
		local name = nameOf(choice)
		local version = name.version
		local same = version ~= nil and model.version ~= nil and compare(version, model.version) == 0
		if name.family ~= model.family or not (same or not version or not model.version) then
			continue
		end
		local fits = (if same then 2 else 0) + (if name.tag == model.tag then 1 else 0)
		if fits > most or (fits == most and compare(version or {}, newest) > 0) then
			found, most, newest = choice, fits, version or {}
		end
	end
	return found
end

-- Whether `choice` is surely what the thread's model `id` runs: that very
-- id, or the same family and version. An alias that says no version may
-- have moved on from the version the thread is on.
function M.same(choice: Choice, id: string): boolean
	if string.lower(choice.Id) == string.lower(id) then
		return true
	end
	local a, b = nameOf(choice), parse(id)
	return a.family == b.family and a.version ~= nil and b.version ~= nil and compare(a.version, b.version) == 0
end

-- The efforts the backend lists, after `default`.
function M.efforts(info: BackendInfo): { Choice }
	local out = { DEFAULT_EFFORT }
	for _, choice in info.Efforts do
		if choice.Id ~= "default" then
			if choice.Description == "" and EFFORT_ABOUT[choice.Id] then
				choice = table.clone(choice)
				choice.Description = EFFORT_ABOUT[choice.Id]
			end
			table.insert(out, choice)
		end
	end
	return out
end

-- The choice in `list` that `id` names, ignoring case, else nil.
function M.find(list: { Choice }, id: string): Choice?
	local lower = string.lower(id)
	for _, choice in list do
		if string.lower(choice.Id) == lower then
			return choice
		end
	end
	return nil
end

function M.ids(list: { Choice }): string
	local out = {}
	for _, choice in list do
		table.insert(out, choice.Id)
	end
	return table.concat(out, ", ")
end

return M
