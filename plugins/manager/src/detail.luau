--!strict
-- What the detail page says (pure): permission lines and their diff, the
-- health lines, and a setting's value as text.
--
--   Git (read)  Reads the git status, branches and worktrees
--   since 0.4.0: + Git (read)  − Fs (read)
--   ✓ loaded in 1.2 ms
--   heap 0.6 / 64 MiB · 3 recomputes/min
--   events: Sessions.Opened 14

local Rows = require("./rows")

local M = {}

export type Line = { Glyph: string, Text: string, Color: Token }

--- A permission's name: the service, capitalised, and its scopes.
function M.label(p: Permission): string
	local name = string.upper(string.sub(p.Service, 1, 1)) .. string.sub(p.Service, 2)
	if #p.Scopes == 0 then
		return name
	end
	return name .. " (" .. table.concat(p.Scopes, ", ") .. ")"
end

--- "since 0.4.0: + Git (read)  − Fs (read)"; nil when nothing changed.
function M.diff(lead: string, changes: { PermissionChange }?): string?
	if not changes or #changes == 0 then
		return nil
	end
	local parts = {}
	for _, c in changes do
		local sign = if c.Change == "added" then "+" elseif c.Change == "removed" then "−" else "~"
		table.insert(parts, sign .. " " .. M.label(c.Permission))
	end
	return lead .. ": " .. table.concat(parts, "  ")
end

--- True when a diff adds or changes a permission, so core asks first.
function M.asks(changes: { PermissionChange }?): boolean
	for _, c in changes or {} do
		if c.Change ~= "removed" then
			return true
		end
	end
	return false
end

-- x when it is a number, else nil: a field this H7 leaves out.
local function num(x: any): number?
	return if type(x) == "number" then x else nil
end

-- MiB with one decimal, none when whole: "0.6", "64".
local function mib(bytes: number): string
	local n = bytes / 1048576
	if n == math.floor(n) then
		return tostring(math.floor(n))
	end
	return string.format("%.1f", n)
end

local function line(glyph: string, text: string, color: Token): Line
	return { Glyph = glyph, Text = text, Color = color }
end

local STATE_LINES: { [string]: Line } = {
	lazy = line("○", "lazy: loads on first use", "t2"),
	disabled = line("–", "disabled", "t3"),
}

--- The Health pane: the plugin's state, each check, then its counters.
function M.health(p: PluginInfo, checks: { HealthCheck }?, cost: PluginCost?): { Line }
	local out: { Line } = {}
	if p.State == "loaded" then
		table.insert(out, line("✓", "loaded in " .. Rows.ms(p.LoadMs), "ok"))
	elseif STATE_LINES[p.State] then
		table.insert(out, STATE_LINES[p.State])
	else
		local text = p.State .. (if p.Why then ": " .. p.Why else "")
		table.insert(out, line("✗", text, "err"))
	end
	for _, c in checks or {} do
		if c.Level == "error" then
			table.insert(out, line("✗", c.Text, "err"))
		elseif c.Level == "warn" then
			table.insert(out, line("!", c.Text, "warn"))
		else
			table.insert(out, line("✓", c.Text, "ok"))
		end
	end
	if cost then
		-- A number this H7 does not give is left out (H7 0.5.0's Costs
		-- has no RecomputesPerSec yet).
		local raw: any = cost
		local errors, overruns = num(raw.Errors), num(raw.Overruns)
		if errors and overruns then
			local bad = errors > 0 or overruns > 0
			local counts = string.format("%d errors, %d overruns since start", errors, overruns)
			table.insert(out, if bad then line("✗", counts, "err") else line("✓", counts, "ok"))
		end
		local used, limit = num(raw.MemoryBytes), num(raw.MemoryLimit)
		local parts: { string } = {}
		if used and limit then
			table.insert(parts, string.format("heap %s / %s MiB", mib(used), mib(limit)))
		end
		local recomputes = num(raw.RecomputesPerSec)
		if recomputes then
			table.insert(parts, string.format("%d recomputes/min", math.floor(recomputes * 60 + 0.5)))
		end
		if #parts > 0 then
			table.insert(out, line("", table.concat(parts, " · "), "t2"))
		end
		local events = M.events(cost.Entries or {})
		if events then
			table.insert(out, line("", events, "t2"))
		end
	end
	return out
end

--- "events: Sessions.Opened 14, Git.Changed 3": the events the plugin
--- handled most, at most three; nil when it handled none.
function M.events(entries: { EntryCost }): string?
	local list: { EntryCost } = {}
	for _, e in entries do
		if e.Kind == "event" and (num(e.Count) or 0) > 0 then
			table.insert(list, e)
		end
	end
	if #list == 0 then
		return nil
	end
	table.sort(list, function(a: EntryCost, b: EntryCost): boolean
		if a.Count ~= b.Count then
			return a.Count > b.Count
		end
		return a.Name < b.Name
	end)
	local parts = {}
	for i = 1, math.min(#list, 3) do
		table.insert(parts, list[i].Name .. " " .. tostring(list[i].Count))
	end
	return "events: " .. table.concat(parts, ", ")
end

--- A setting's value as the page lists it: [x] or [ ] for a bool, the
--- items of a list, "set" or "not set" for a secret, "—" for none.
function M.value(f: SettingField): string
	if f.Type == "secret" then
		return if f.IsSet then "set" else "not set"
	end
	local v: any = f.Value
	if v == nil then
		v = f.Default
	end
	if f.Type == "bool" then
		return if v == true then "[x]" else "[ ]"
	elseif v == nil or v == "" then
		return "—"
	elseif type(v) == "table" then
		local items = {}
		for _, item in v do
			table.insert(items, tostring(item))
		end
		return table.concat(items, ", ")
	elseif f.Type == "enum" then
		for _, c in f.Choices or {} do
			if c.Value == v then
				return c.Label
			end
		end
	end
	return tostring(v)
end

--- A list setting's text as its items, each of itemType ("int", "float",
--- "bool" or a text type), with why when one is not.
function M.items(text: string, itemType: string): ({ any }, string?)
	local items: { any } = {}
	for item in string.gmatch(text, "[^,]+") do
		local trimmed = string.match(item, "^%s*(.-)%s*$") or ""
		if trimmed ~= "" then
			local v: any = trimmed
			if itemType == "int" then
				v = tonumber(trimmed)
				if v == nil or v ~= math.floor(v) then
					return items, "\"" .. trimmed .. "\" is not a whole number"
				end
			elseif itemType == "float" then
				v = tonumber(trimmed)
				if v == nil then
					return items, "\"" .. trimmed .. "\" is not a number"
				end
			elseif itemType == "bool" then
				if trimmed ~= "true" and trimmed ~= "false" then
					return items, "\"" .. trimmed .. "\" is not true or false"
				end
				v = trimmed == "true"
			end
			table.insert(items, v)
		end
	end
	return items, nil
end

--- What the settings form says when config.toml changed under it: titles
--- are the settings whose edits its new values replaced.
function M.stale(titles: { string }): string
	local lead = "config.toml changed while you edited; the form shows it now"
	if #titles == 0 then
		return lead .. ", with your changes. Save again."
	end
	local verb = if #titles == 1 then "holds" else "hold"
	return lead
		.. ". "
		.. table.concat(titles, ", ")
		.. " now "
		.. verb
		.. " config.toml's value, not yours. Save again."
end

--- What a rebind field asks for: "default" (back to the plugin's own
--- keys), "none" (unbind), "keys" (these words) or "empty" (no change).
function M.keys(text: string): (string, { string })
	local words = {}
	for word in string.gmatch(text, "[^%s,]+") do
		table.insert(words, word)
	end
	if #words == 0 then
		return "empty", words
	elseif #words == 1 and (words[1] == "default" or words[1] == "none") then
		return words[1], {}
	end
	return "keys", words
end

return M
