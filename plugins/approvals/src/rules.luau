--!strict
-- The deny and ask lists as approval rules (pure): `kind(glob)` entries
-- (`run(git push*)`, `edit(**/.env)`, `github.create_issue`) split into the
-- approvals service's tool and pattern, and the rules to add and remove to
-- get from what is there to what the lists say. H7's gate reads the kind;
-- 0.5's tool names (`Bash(x)`) still work, read as their kind.

local M = {}

export type Rule = { Tool: string, Pattern: string, Decision: string }

--- One list entry as a rule: `run(rm -rf *)` or `web` (every call of the
--- kind). nil and why for an entry that is neither.
function M.parse(entry: string, decision: string): (Rule?, string?)
	local tool, pattern = string.match(entry, "^%s*([^%s()]+)%s*%((.*)%)%s*$")
	if tool == nil then
		tool = string.match(entry, "^%s*([^%s()]+)%s*$")
		pattern = "*"
	end
	if tool == nil or pattern == nil then
		return nil, string.format("%q is not Tool or Tool(glob)", entry)
	end
	pattern = string.match(pattern, "^%s*(.-)%s*$") or pattern
	if pattern == "" then
		pattern = "*"
	end
	return { Tool = tool, Pattern = pattern, Decision = decision }, nil
end

local function key(r: Rule): string
	return r.Decision .. "\0" .. r.Tool .. "\0" .. r.Pattern
end

--- The rules the lists say, and the entries that are not rules.
function M.wanted(deny: { string }, ask: { string }): ({ Rule }, { string })
	local out: { Rule } = {}
	local bad: { string } = {}
	local seen: { [string]: boolean } = {}
	for _, list in { { deny, "deny" }, { ask, "ask" } } :: { { any } } do
		for _, entry in list[1] :: { string } do
			local r, why = M.parse(entry, list[2])
			if r then
				if not seen[key(r)] then
					seen[key(r)] = true
					table.insert(out, r)
				end
			else
				table.insert(bad, why :: string)
			end
		end
	end
	return out, bad
end

--- What to do so `have` (rule id -> rule) becomes `want`: the rules to add
--- and the ids to remove. A rule in both stays.
function M.diff(have: { [string]: Rule }, want: { Rule }): ({ Rule }, { string })
	local wanted: { [string]: boolean } = {}
	for _, r in want do
		wanted[key(r)] = true
	end
	local kept: { [string]: boolean } = {}
	local remove: { string } = {}
	for id, r in have do
		local k = key(r)
		if wanted[k] and not kept[k] then
			kept[k] = true
		else
			table.insert(remove, id)
		end
	end
	table.sort(remove)
	local add: { Rule } = {}
	for _, r in want do
		if not kept[key(r)] then
			table.insert(add, r)
		end
	end
	return add, remove
end

return M
