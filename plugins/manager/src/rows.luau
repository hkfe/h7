--!strict
-- What the Plugins panel shows (pure): the order of the plugins, problems
-- first, and each row's cells.

local M = {}

-- Each status from plugins.list: its place (problems first) and label.
local STATUSES: { [string]: { Rank: number, Label: string, Tone: string } } = {
	broken = { Rank = 1, Label = "broken", Tone = "error" },
	parked = { Rank = 2, Label = "parked", Tone = "warn" },
	stopped = { Rank = 3, Label = "stopped", Tone = "warn" },
	running = { Rank = 4, Label = "running", Tone = "ok" },
	waiting = { Rank = 5, Label = "lazy", Tone = "dim" },
}
local UNKNOWN = { Rank = 9, Label = "?", Tone = "dim" }
local PROBLEM_RANK = 3

-- The code of a plugin the registry says does not start on this H7.
local INCOMPATIBLE_CODE = "h7/plugin_incompatible"
local INCOMPATIBLE = { Rank = 1, Label = "does not start on this H7", Tone = "error" }
local INCOMPATIBLE_PREFIX = "does not start on this H7: "

--- True when the registry says the plugin does not start on this H7.
--- Nothing starts it: no reload hint, no log button (reading the log
--- revives a plugin).
function M.incompatible(p: PluginsPluginInfo): boolean
	return p.Code == INCOMPATIBLE_CODE
end

local function statusOf(p: PluginsPluginInfo)
	if M.incompatible(p) then
		return INCOMPATIBLE
	end
	return STATUSES[p.Status] or UNKNOWN
end

-- The registry's reason, without "<name> does not start on this H7: ".
local function reasonOf(p: PluginsPluginInfo): string
	local at = string.find(p.Message, INCOMPATIBLE_PREFIX, 1, true)
	return if at then string.sub(p.Message, at + #INCOMPATIBLE_PREFIX) else p.Message
end

-- The calls the Warden refused it; an older H7 sends none.
local function refusalsOf(p: PluginsPluginInfo): { PluginsRefusal }
	return p.Refusals or {}
end

-- Stopped, broken or with an error code.
local function troubled(p: PluginsPluginInfo): boolean
	return statusOf(p).Rank <= PROBLEM_RANK or p.Code ~= ""
end

-- The warn and error items of its health(); an older H7 sends none.
local function redHealth(p: PluginsPluginInfo): { PluginsHealthItem }
	local out = {}
	for _, h in p.Health or {} do
		if h.Level == "warn" or h.Level == "error" then
			table.insert(out, h)
		end
	end
	return out
end

--- True when the plugin is not working as it should, the Warden refused
--- it calls, or its health() says something is wrong.
function M.isProblem(p: PluginsPluginInfo): boolean
	return troubled(p) or #refusalsOf(p) > 0 or #redHealth(p) > 0
end

--- One line per warn or error item of the plugin's health() (plugin API
--- v3 16.3): "git: health error: not logged in (git/no_login) · log in",
--- what to do last.
function M.health(p: PluginsPluginInfo): { string }
	local out = {}
	for _, h in redHealth(p) do
		local line = `{p.Name}: health {h.Level}: {h.Text}`
		if h.Code then
			line ..= ` ({h.Code})`
		end
		if h.Next and h.Next ~= "" then
			line ..= ` · {h.Next}`
		end
		table.insert(out, line)
	end
	return out
end

--- One line per tool the Warden refused the plugin: "refused git:write
--- x312: declare scopes = ...", the author's fix last.
function M.refusals(p: PluginsPluginInfo): { string }
	local out = {}
	for _, r in refusalsOf(p) do
		table.insert(out, `{p.Name}: refused {r.Tool} x{r.Count}: {r.ScopeHint}`)
	end
	return out
end

-- How each kind of name reads in a conflict line.
local KINDS: { [string]: string } = {
	command = "command /",
	setting = "setting ",
	action = "action ",
	key = "key ",
}

--- One line per name the plugin shares with another source (contract
--- spec 8.8): "zed: name collision (command /deploy): plugin:alpha keeps
--- it, not plugin:zed". An older H7 sends none.
function M.conflicts(p: PluginsPluginInfo): { string }
	local out = {}
	for _, c in p.Conflicts or {} do
		local what = (KINDS[c.Kind] or "") .. c.Name
		local losers = table.concat(c.Losers, ", ")
		table.insert(out, `{p.Name}: name collision ({what}): {c.Winner} keeps it, not {losers}`)
	end
	return out
end

--- True when the panel gives the plugin a log button: a problem that may
--- start. A plugin that does not start on this H7 gets none.
function M.hasLog(p: PluginsPluginInfo): boolean
	return M.isProblem(p) and not M.incompatible(p)
end

--- The plugins in panel order: problems first, then by name.
function M.sorted(list: { PluginsPluginInfo }): { PluginsPluginInfo }
	local out = table.clone(list)
	table.sort(out, function(a, b)
		local ra, rb = statusOf(a).Rank, statusOf(b).Rank
		if ra ~= rb then
			return ra < rb
		end
		return a.Name < b.Name
	end)
	return out
end

--- One row's cells: name, version, status, origin, restarts.
function M.row(p: PluginsPluginInfo): { string }
	return {
		p.Name,
		p.Version,
		statusOf(p).Label,
		if p.Origin ~= "" then p.Origin else "—",
		if p.Restarts > 0 then tostring(p.Restarts) else "",
	}
end

--- What is wrong with a plugin and what to do, in one line; nil when
--- only its refusals are (`M.refusals`).
function M.problem(p: PluginsPluginInfo): string?
	if not troubled(p) then
		return nil
	end
	if M.incompatible(p) then
		local reason = reasonOf(p)
		local text = p.Name .. ": " .. INCOMPATIBLE.Label
		if reason ~= "" then
			text ..= ": " .. reason
		end
		return text .. " · /plugin remove " .. p.Name
	end
	local parts = { p.Name .. ": " .. (if p.Message ~= "" then p.Message else statusOf(p).Label) }
	if p.Code ~= "" then
		table.insert(parts, "(" .. p.Code .. ")")
	end
	if p.Next ~= "" then
		table.insert(parts, "· " .. p.Next)
	end
	return table.concat(parts, " ")
end

--- "running 12 · lazy 3 · broken 1", in panel order.
function M.summary(list: { PluginsPluginInfo }): string
	local counts: { [string]: number } = {}
	local order: { { Rank: number, Label: string, Tone: string } } = {}
	for _, p in list do
		local s = statusOf(p)
		if counts[s.Label] == nil then
			counts[s.Label] = 0
			table.insert(order, s)
		end
		counts[s.Label] += 1
	end
	table.sort(order, function(a, b)
		return a.Rank < b.Rank
	end)
	local parts = {}
	for _, s in order do
		table.insert(parts, s.Label .. " " .. counts[s.Label])
	end
	return table.concat(parts, " · ")
end

-- A trust card line's entries: "tool_check (Stops pushes.)".
local function entries(items: { PluginsTrustEntry }?): string
	local out = {}
	for _, e in items or {} do
		table.insert(out, if e.Detail ~= "" then `{e.Label} ({e.Detail})` else e.Label)
	end
	return table.concat(out, "; ")
end

-- What the registry checked: "scan passed; gold; works with H7 0.6.0".
local function checks(c: PluginsTrustCard): string
	local parts = {}
	if c.Scan ~= "" then
		table.insert(parts, "scan " .. c.Scan)
	end
	if c.Quality ~= "" then
		table.insert(parts, c.Quality)
	end
	local works = c.WorksWith or {}
	if #works > 0 then
		table.insert(parts, "works with H7 " .. table.concat(works, ", "))
	end
	if c.Commit ~= "" then
		table.insert(parts, "built by H7 CI from " .. string.sub(c.Commit, 1, 12))
	end
	return table.concat(parts, "; ")
end

--- The lines of a plugin's trust card (plugin API v3 17.3), in the
--- host's words and order, each as { Label, Detail }. A line with
--- nothing to say is left out; an older H7 sends no card.
function M.card(p: PluginsPluginInfo): { { Label: string, Detail: string } }
	local c = p.Card
	if not c then
		return {}
	end
	local lines = {
		{ Label = "What it can do", Detail = table.concat(c.CanDo or {}, " ") },
		{ Label = "Network", Detail = table.concat(c.Network or {}, ", ") },
		{ Label = "Programs", Detail = table.concat(c.Programs or {}, ", ") },
		{ Label = "Outside the sandbox", Detail = table.concat(c.OutsideSandbox or {}, "; ") },
		{ Label = "Hooks", Detail = entries(c.Hooks) },
		{ Label = "Model tools", Detail = entries(c.Tools) },
		{ Label = "Jobs", Detail = entries(c.Jobs) },
	}
	local authors = table.concat(c.Authors or {}, ", ")
	if c.Verified then
		authors = if authors ~= "" then authors .. ", verified" else "verified"
	end
	table.insert(lines, { Label = "Author", Detail = authors })
	table.insert(lines, { Label = "Checks", Detail = checks(c) })
	table.insert(lines, { Label = "Labels", Detail = table.concat(c.Labels or {}, ", ") })
	local out = {}
	for _, line in lines do
		if line.Detail ~= "" then
			table.insert(out, line)
		end
	end
	return out
end

--- The panel's tone for a plugin's status.
function M.tone(p: PluginsPluginInfo): string
	return statusOf(p).Tone
end

return M
