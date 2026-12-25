-- Plugins conformance: SettingsOf, SaveSettings, KeysOf, Rebind, Grants
-- and Revoke. The same script runs in H7 (plugins_v2/settings_keys/
-- tests.rs, on a real home) and on the H7Test mock (h7-lua's
-- tests/harness.rs, on the same data set through h.Plugins:Set*): both
-- must give EXPECTED, line for line.
--
-- The data: plugin "target" with the settings count (bool, default
-- true), mode (enum fast/full, default fast, config.toml sets "full"),
-- remote (optional string, default "origin"), tags (optional list of
-- strings) and token (a secret, unset); the action target.panel (global,
-- ctrl+g); and the install grants mcp__h7__target_status and
-- mcp__h7__target_log. "ghost" is installed nowhere.
--
-- Each /confstep runs the next step as a task, once the one before has
-- ended (so no one entry runs long). The last step logs "conformance
-- passed", or each line that differs.

local Plugins = h7:GetService("Plugins")
local Tasks = h7:GetService("Tasks")
local Log = h7:GetService("Log")
local Input = h7:GetService("Input")

local EXPECTED = {
	"settingsof-bad h7/bad_argument",
	"settingsof-ghost h7/not_found",
	"field count bool v=nil set=false d=true opt=false",
	"field mode enum v=full set=true d=fast opt=false choices=2",
	"field remote string v=nil set=false d=origin opt=true",
	"field tags list v=nil set=false d=nil opt=true item=string",
	"field token secret v=nil set=false d=nil opt=true",
	"save-stale h7/stale_form",
	"save-secret h7/setting_secret",
	"save-both h7/setting_invalid",
	"save-unknown h7/setting_invalid",
	"save-type h7/setting_invalid",
	"save-enum h7/setting_invalid",
	"save-unset-required h7/setting_invalid",
	"save-reset-secret h7/setting_secret",
	"save-args h7/bad_argument",
	"save-ok true",
	"rev-changed true",
	"field count bool v=false set=true d=true opt=false",
	"field mode enum v=nil set=false d=fast opt=false choices=2",
	"field remote string v= set=true d=origin opt=true",
	"field tags list v=[a,b] set=true d=nil opt=true item=string",
	"field token secret v=nil set=false d=nil opt=true",
	"save-old-rev h7/stale_form",
	"save-default true",
	"field count bool v=nil set=false d=true opt=false",
	"keysof-ghost h7/not_found",
	"keysof-win h7/bad_argument",
	"key target.panel [ctrl+g] default global",
	"rebind-unknown h7/not_found",
	"rebind-args h7/bad_argument",
	"rebind-reserved h7/key_reserved",
	"rebind-leader h7/key_reserved",
	"rebind-ok true",
	"key target.panel [alt+g] user global",
	"unbind-ok true",
	"key target.panel [] user global",
	"default-ok true",
	"key target.panel [ctrl+g] default global",
	"grants-bad h7/bad_argument",
	"grant mcp__h7__target_log log global",
	"grant mcp__h7__target_status status global",
	"revoke-unknown h7/grant_unknown",
	"revoke-args h7/bad_argument",
	"revoke-ok true",
	"grant mcp__h7__target_log log global",
}

local got: { string } = {}
local result = "not run"

local function say(line: string)
	table.insert(got, line)
end

local function code(err: any): string
	local text = if type(err) == "table" then tostring(err.code) else tostring(err)
	return string.match(text, "h7/[%w_]+") or text
end

-- A thrown error's code, or "ok".
local function try(label: string, f: () -> any)
	local ok, err = pcall(f)
	say(label .. " " .. (if ok then "ok" else code(err)))
end

-- A Future's outcome: its value, or its error's code.
local function settle(label: string, f: () -> any)
	local ok, future = pcall(f)
	if not ok then
		say(label .. " thrown " .. code(future))
		return
	end
	local value, err = future:Await()
	say(label .. " " .. (if err ~= nil then code(err) else tostring(value)))
end

local function shown(v: any): string
	if type(v) == "table" then
		local items = {}
		for _, x in v do
			table.insert(items, tostring(x))
		end
		return "[" .. table.concat(items, ",") .. "]"
	end
	return tostring(v)
end

local function fields(form: any)
	local list = table.clone(form.Fields)
	table.sort(list, function(a, b)
		return a.Key < b.Key
	end)
	for _, f in list do
		local line = string.format(
			"field %s %s v=%s set=%s d=%s opt=%s",
			f.Key,
			f.Type,
			shown(f.Value),
			tostring(f.IsSet),
			shown(f.Default),
			tostring(f.Optional)
		)
		if f.Choices then
			line ..= " choices=" .. #f.Choices
		end
		if f.Item then
			line ..= " item=" .. f.Item.Type
		end
		say(line)
	end
end

local function field(form: any, key: string)
	for _, f in form.Fields do
		if f.Key == key then
			fields({ Fields = { f } })
		end
	end
end

local function keys()
	for _, b in Plugins:KeysOf("target"):Get() do
		say(string.format("key %s %s %s %s", b.Action, shown(b.Keys), b.Source, b.Mode))
	end
end

local function grants()
	local list = table.clone(Plugins:Grants("target"):Get())
	table.sort(list, function(a, b)
		return a.Rule < b.Rule
	end)
	for _, g in list do
		say(string.format("grant %s %s %s", g.Rule, g.Tool, g.Scope))
	end
end

-- The steps, run one per /confstep, each as its own task, so no one
-- entry runs long. Values one step reads from another are kept here.
local steps: { () -> () } = {}
local form: any, rev: string, after: any

local function step(f: () -> ())
	table.insert(steps, f)
end

local function finish()
	local wrong = {}
	for i = 1, math.max(#got, #EXPECTED) do
		if got[i] ~= EXPECTED[i] then
			table.insert(wrong, string.format("line %d: got %s, want %s", i, tostring(got[i]), tostring(EXPECTED[i])))
		end
	end
	result = if #wrong == 0 then "conformance passed" else "conformance failed: " .. table.concat(wrong, "; ")
	Log:Info(result)
end

step(function()
	try("settingsof-bad", function()
		return Plugins:SettingsOf("Bad Name")
	end)
	try("settingsof-ghost", function()
		return Plugins:SettingsOf("ghost")
	end)
end)
step(function()
	form = Plugins:SettingsOf("target")
	fields(form:Get())
	rev = form:Get().Rev
end)
step(function()
	settle("save-stale", function()
		return Plugins:SaveSettings("target", { count = false }, "stale-rev")
	end)
	settle("save-secret", function()
		return Plugins:SaveSettings("target", { token = "x" }, rev)
	end)
	settle("save-both", function()
		return Plugins:SaveSettings("target", { count = false }, rev, { "count" })
	end)
end)
step(function()
	settle("save-unknown", function()
		return Plugins:SaveSettings("target", { nope = 1 }, rev)
	end)
	settle("save-type", function()
		return Plugins:SaveSettings("target", { count = "yes" }, rev)
	end)
	settle("save-enum", function()
		return Plugins:SaveSettings("target", { mode = "slow" }, rev)
	end)
end)
step(function()
	settle("save-unset-required", function()
		return Plugins:SaveSettings("target", { count = h7.null }, rev)
	end)
	settle("save-reset-secret", function()
		return Plugins:SaveSettings("target", {}, rev, { "token" })
	end)
	try("save-args", function()
		return Plugins:SaveSettings("target", { count = false }, 5 :: any)
	end)
end)
step(function()
	settle("save-ok", function()
		return Plugins:SaveSettings("target", { count = false, remote = h7.null, tags = { "a", "b" } }, rev, { "mode" })
	end)
end)
step(function()
	after = form:Get()
	say("rev-changed " .. tostring(after.Rev ~= rev))
	fields(after)
end)
step(function()
	settle("save-old-rev", function()
		return Plugins:SaveSettings("target", { count = true }, rev)
	end)
	settle("save-default", function()
		return Plugins:SaveSettings("target", { count = true }, after.Rev)
	end)
end)
step(function()
	field(form:Get(), "count")
end)
step(function()
	try("keysof-ghost", function()
		return Plugins:KeysOf("ghost")
	end)
	try("keysof-win", function()
		return Plugins:KeysOf("target", 5 :: any)
	end)
	keys()
end)
step(function()
	try("rebind-unknown", function()
		return Plugins:Rebind("target.nope", { "ctrl+b" })
	end)
	try("rebind-args", function()
		return Plugins:Rebind(5 :: any, { "ctrl+b" })
	end)
	settle("rebind-reserved", function()
		return Plugins:Rebind("target.panel", { "ctrl+c" })
	end)
	settle("rebind-leader", function()
		return Plugins:Rebind("target.panel", { "ctrl+space" })
	end)
end)
step(function()
	settle("rebind-ok", function()
		return Plugins:Rebind("target.panel", { "alt+g" })
	end)
end)
step(keys)
step(function()
	settle("unbind-ok", function()
		return Plugins:Rebind("target.panel", {})
	end)
end)
step(keys)
step(function()
	settle("default-ok", function()
		return Plugins:Rebind("target.panel", nil)
	end)
end)
step(keys)
step(function()
	try("grants-bad", function()
		return Plugins:Grants("Bad Name")
	end)
	grants()
end)
step(function()
	settle("revoke-unknown", function()
		return Plugins:Revoke("target", "mcp__h7__target_nope")
	end)
	try("revoke-args", function()
		return Plugins:Revoke("target", 5 :: any)
	end)
	settle("revoke-ok", function()
		return Plugins:Revoke("target", "mcp__h7__target_status")
	end)
end)
step(grants)
step(finish)

-- A step still waiting on a Future holds the next one back.
local busy = false

Input:Command({
	Name = "confstep",
	Run = function()
		if busy or result ~= "not run" then
			return
		end
		local current = table.remove(steps, 1)
		if current == nil then
			return
		end
		busy = true
		Tasks:Spawn(function()
			local ok, err = pcall(current)
			busy = false
			if not ok then
				result = "conformance stopped: " .. tostring(err)
				Log:Info(result)
			end
		end)
	end,
})
