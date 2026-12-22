--!strict
-- What the detail page says (pure): permission lines and their diff, the
-- health lines, and a setting's value as text.
--
--   Git (read)  Reads the git status, branches and worktrees
--   since 0.4.0: + Git (read)  − Fs (read)
--   ✓ loaded in 1.2 ms
--   heap 0.6 / 64 MiB · 3 recomputes/s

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

-- MiB with one decimal, none when whole: "0.6", "64".
local function mib(bytes: number): string
	local n = bytes / 1048576
	if n == math.floor(n) then
		return tostring(math.floor(n))
	end
	return string.format("%.1f", n)
end

local STATE_LINES: { [string]: Line } = {
	lazy = { Glyph = "○", Text = "lazy: loads on first use", Color = "t2" },
	disabled = { Glyph = "–", Text = "disabled", Color = "t3" },
}

--- The Health pane: the plugin's state, each check, then its counters.
function M.health(p: PluginInfo, checks: { HealthCheck }?, cost: PluginCost?): { Line }
	local out: { Line } = {}
	if p.State == "loaded" then
		table.insert(out, { Glyph = "✓", Text = "loaded in " .. Rows.ms(p.LoadMs), Color = "ok" })
	elseif STATE_LINES[p.State] then
		table.insert(out, STATE_LINES[p.State])
	else
		local text = p.State .. (if p.Why then ": " .. p.Why else "")
		table.insert(out, { Glyph = "✗", Text = text, Color = "err" })
	end
	for _, c in checks or {} do
		if c.Level == "error" then
			table.insert(out, { Glyph = "✗", Text = c.Text, Color = "err" })
		elseif c.Level == "warn" then
			table.insert(out, { Glyph = "!", Text = c.Text, Color = "warn" })
		else
			table.insert(out, { Glyph = "✓", Text = c.Text, Color = "ok" })
		end
	end
	if cost then
		local bad = cost.Errors > 0 or cost.Overruns > 0
		table.insert(out, {
			Glyph = if bad then "✗" else "✓",
			Text = string.format("%d errors, %d overruns since start", cost.Errors, cost.Overruns),
			Color = if bad then "err" else "ok",
		})
		table.insert(out, {
			Glyph = "",
			Text = string.format(
				"heap %s / %s MiB · %d recomputes/s",
				mib(cost.MemoryBytes),
				mib(cost.MemoryLimit),
				math.floor(cost.RecomputesPerSec + 0.5)
			),
			Color = "t2",
		})
	end
	return out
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
