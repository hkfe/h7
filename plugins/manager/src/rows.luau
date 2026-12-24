--!strict
-- What the lists show (pure): the order of Installed, the filter, the
-- Updates list, and each row's cells.
--
--   ✗ my-weather  0.2.1  community   off       —       repeated errors
--   ● git         0.5.0  ◆ official  loaded    1.2 ms  branch, changes, ahead/behind
--   ○ usage       0.5.0  ◆ official  lazy      —       /usage: tokens and costs

local M = {}

-- Each state: its place in Installed (problems first), glyph and colour.
local STATES: { [string]: { Rank: number, Glyph: string, Color: Token, Label: string } } = {
	failed = { Rank = 1, Glyph = "✗", Color = "err", Label = "failed" },
	blocked = { Rank = 2, Glyph = "✗", Color = "err", Label = "blocked" },
	["needs-migrate"] = { Rank = 3, Glyph = "✗", Color = "warn", Label = "needs migrate" },
	off = { Rank = 4, Glyph = "✗", Color = "warn", Label = "off" },
	loaded = { Rank = 5, Glyph = "●", Color = "ok", Label = "loaded" },
	lazy = { Rank = 6, Glyph = "○", Color = "t2", Label = "lazy" },
	disabled = { Rank = 7, Glyph = "–", Color = "t3", Label = "disabled" },
}
local UNKNOWN = { Rank = 9, Glyph = "?", Color = "t3" :: Token, Label = "?" }
-- Dev plugins go last unless something is wrong with them.
local DEV_RANK = 8
local PROBLEM_RANK = 4

local TIERS: { [string]: string } = {
	official = "◆ official",
	verified = "✓ verified",
	community = "community",
	unverified = "unverified",
}

export type InstalledRow = {
	Name: string,
	Glyph: string,
	Color: Token,
	Version: string,
	Tier: string,
	State: string,
	Load: string,
	About: string,
	Problem: boolean,
}

local function stateOf(p: PluginInfo)
	return STATES[p.State] or UNKNOWN
end

local function rank(p: PluginInfo): number
	local r = stateOf(p).Rank
	if p.Dev and r > PROBLEM_RANK then
		return DEV_RANK
	end
	return r
end

--- True when the plugin is not working as it should.
function M.isProblem(p: PluginInfo): boolean
	return stateOf(p).Rank <= PROBLEM_RANK
end

--- Installed, in the list's order: problems, loaded, lazy, disabled, dev;
--- by name within each.
function M.installed(list: { PluginInfo }): { PluginInfo }
	local out = table.clone(list)
	table.sort(out, function(a: PluginInfo, b: PluginInfo): boolean
		local ra, rb = rank(a), rank(b)
		if ra ~= rb then
			return ra < rb
		end
		return a.Name < b.Name
	end)
	return out
end

--- The items whose name or description holds the words, in any case. The
--- words are plain text, not a pattern.
function M.filter<T>(list: { T }, words: string): { T }
	local needle = string.lower((string.gsub(words, "^%s*(.-)%s*$", "%1")))
	if needle == "" then
		return list
	end
	local out = {}
	for _, item in list do
		local any = item :: any
		local hay = string.lower(tostring(any.Name) .. "\n" .. tostring(any.Description or ""))
		if string.find(hay, needle, 1, true) then
			table.insert(out, item)
		end
	end
	return out
end

-- "1.2.3-rc.1" as { 1, 2, 3 } and "rc.1"; a missing part is 0.
local function parts(v: string): ({ number }, string?)
	local core, pre = string.match(v, "^([^-+]*)%-?([^+]*)")
	local nums = {}
	for n in string.gmatch(core or "", "[^.]+") do
		table.insert(nums, tonumber(n) or 0)
	end
	return nums, if pre and pre ~= "" then pre else nil
end

-- Pre-release tags by semver: dot-separated identifiers one by one,
-- numbers as numbers and below words; more identifiers win a tie.
local function preNewer(a: string, b: string): boolean
	local xs, ys = string.split(a, "."), string.split(b, ".")
	for i = 1, math.max(#xs, #ys) do
		local x, y = xs[i], ys[i]
		if x == nil then
			return false
		elseif y == nil then
			return true
		elseif x ~= y then
			local nx = if string.match(x, "^%d+$") then tonumber(x) else nil
			local ny = if string.match(y, "^%d+$") then tonumber(y) else nil
			if nx and ny then
				return nx > ny
			elseif nx or ny then
				return ny ~= nil
			end
			return x > y
		end
	end
	return false
end

--- True when version a is newer than b, by semver: numbers first, and a
--- release is newer than its pre-releases.
function M.newer(a: string, b: string): boolean
	local na, pa = parts(a)
	local nb, pb = parts(b)
	for i = 1, math.max(#na, #nb) do
		local x, y = na[i] or 0, nb[i] or 0
		if x ~= y then
			return x > y
		end
	end
	if pa == pb then
		return false
	elseif pa == nil then
		return true
	elseif pb == nil then
		return false
	end
	return preNewer(pa :: string, pb :: string)
end

--- The registry's entries for installed plugins with a newer version, by name.
function M.updates(entries: { RegistryEntry }): { RegistryEntry }
	local out = {}
	for _, e in entries do
		if e.Installed and M.newer(e.Version, e.Installed) then
			table.insert(out, e)
		end
	end
	table.sort(out, function(a: RegistryEntry, b: RegistryEntry): boolean
		return a.Name < b.Name
	end)
	return out
end

--- A load time: "0.4 ms", "38 ms", "1.3 s"; "—" for none.
function M.ms(n: number?): string
	if n == nil then
		return "—"
	elseif n >= 1000 then
		return string.format("%.1f s", n / 1000)
	elseif n >= 10 then
		return string.format("%d ms", math.floor(n + 0.5))
	end
	return string.format("%.1f ms", n)
end

function M.tier(tier: string): string
	return TIERS[tier] or tier
end

--- One Installed row's cells.
function M.installedRow(p: PluginInfo): InstalledRow
	local s = stateOf(p)
	local problem = M.isProblem(p)
	local about = if problem and p.Why then p.Why else p.Description
	if p.Dev and not problem then
		about ..= " · hot reload"
	end
	return {
		Name = p.Name,
		Glyph = s.Glyph,
		Color = s.Color,
		Version = if p.Dev then "dev" else p.Version,
		-- A dev plugin is a local folder: never verified, whatever it says.
		Tier = if p.Dev then "unverified" else M.tier(p.Tier),
		State = s.Label,
		Load = M.ms(p.LoadMs),
		About = about,
		Problem = problem,
	}
end

return M
