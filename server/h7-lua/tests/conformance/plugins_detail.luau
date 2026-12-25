-- Plugins:Registry and Plugins:Detail as both the real host
-- (h7-server plugins_v2/manage/tests.rs) and the H7Test mock
-- (tests/harness.rs) must answer them, for one scenario: the registry
-- cannot be read, "ghost" is neither installed nor reachable, and "other"
-- 0.5.0 is installed with a README and one capture. The plugin running
-- this needs [services] plugins with the manage scope, and log. It logs
-- "conformance ok" once every answer matched, else what did not.
local Plugins = h7:GetService("Plugins")
local Log = h7:GetService("Log")

local got = {}
local function code(err): string
	if type(err) == "table" then
		return tostring(err.code)
	end
	return string.match(tostring(err), "h7/[%w_]+") or tostring(err)
end
local function try(name: string, f: () -> any)
	local ok, err = pcall(f)
	got[name] = if ok then "ok" else code(err)
end

-- Thrown at the call: argument errors.
try("number name", function()
	return (Plugins :: any):Detail(42)
end)
try("bad name", function()
	return Plugins:Detail("Bad Name")
end)
try("bad version", function()
	return Plugins:Detail("other", "1.x")
end)
try("number version", function()
	return (Plugins :: any):Detail("other", 5)
end)

local want = {
	["number name"] = "h7/bad_argument",
	["bad name"] = "h7/bad_argument",
	["bad version"] = "h7/bad_argument",
	["number version"] = "h7/bad_argument",
	registry = "h7/unavailable",
	ghost = "h7/unavailable",
	other = "other 0.5.0 0.5.0 | # other | 1 shot.txt M a.rs | basic basic input | nil nil nil",
}

local function finish()
	for key in want do
		if got[key] == nil then
			return
		end
	end
	local wrong = {}
	for key, value in want do
		if got[key] ~= value then
			table.insert(wrong, key .. ": got " .. tostring(got[key]) .. ", want " .. value)
		end
	end
	table.sort(wrong)
	if #wrong == 0 then
		Log:Info("conformance ok")
	else
		Log:Info("conformance: " .. table.concat(wrong, "; "))
	end
end

Plugins:Registry():Then(function(list, err)
	got.registry = if err then code(err) else "ok " .. #list
	finish()
end)
Plugins:Detail("ghost"):Then(function(d, err)
	got.ghost = if err then code(err) else "ok " .. tostring(d and d.Name)
	finish()
end)
Plugins:Detail("other"):Then(function(d, err)
	if err or d == nil then
		got.other = code(err)
	else
		local c = d.Captures[1] or {}
		local p = d.Permissions[1] or {}
		got.other = table.concat({
			d.Name .. " " .. d.Version .. " " .. tostring(d.Installed),
			tostring(d.Readme),
			#d.Captures .. " " .. tostring(c.Name) .. " " .. tostring(c.Text),
			tostring(p.Service) .. " " .. tostring(p.Sensitivity) .. " " .. tostring(p.Scopes and p.Scopes[1]),
			tostring(d.PermissionDiff) .. " " .. tostring(d.Previous) .. " " .. tostring(d.Notes),
		}, " | ")
	end
	finish()
end)
finish()
