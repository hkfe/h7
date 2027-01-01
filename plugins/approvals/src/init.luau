--!strict
-- approvals: deny and ask lists on top of H7's approval gate.
--
-- On H7 0.6 the gate itself applies the approvals service's deny and ask
-- rules, in every thread, before any rule you kept. This plugin keeps one
-- rule per list entry: a call matching `deny` is refused ("matches
-- run(rm -rf *)"); one matching `ask` is always shown to you, even when a
-- rule you kept would allow it. Change a list and the rules follow at once.
-- Entries name a tool kind (`run`, `edit`, `create`, `look`, `web`), so
-- they hold on every backend.
--
-- It touches only the rules it added. Lists are a convenience, not a
-- sandbox: a command can reach the same thing in ways a glob does not see
-- (a script, a variable, `$(...)`).

local Settings = h7:GetService("Settings")
local Approvals = h7:GetService("Approvals")
local Tasks = h7:GetService("Tasks")
local Rules = require("./rules")

local deny = Settings:List("deny")
local ask = Settings:List("ask")

-- Rules are added "by" the plugin's own address, which ends so.
local SUFFIX = "/plugin/" .. h7.Self.Name

local function mine(by: string): boolean
	return string.sub(by, -#SUFFIX) == SUFFIX
end

-- Syncs run one at a time; a change during one runs another after it.
local syncing, again = false, false

local function sync()
	if syncing then
		again = true
		return
	end
	syncing = true
	Tasks:Spawn(function()
		repeat
			again = false
			local want, bad = Rules.wanted(deny:Get(), ask:Get())
			for _, why in bad do
				print("approvals: skipped " .. why)
			end
			local list, err = Approvals:ListRules(nil):Await()
			if err then
				print("approvals: could not read the rules: " .. err.message)
				break
			end
			local have: { [string]: Rules.Rule } = {}
			for _, r in list or {} do
				if mine(r.By) and (r.Decision == "deny" or r.Decision == "ask") then
					have[r.Id] = { Tool = r.Tool, Pattern = r.Pattern, Decision = r.Decision }
				end
			end
			local add, remove = Rules.diff(have, want)
			for _, id in remove do
				local _, e = Approvals:RemoveRule(id):Await()
				if e then
					print("approvals: could not remove rule " .. id .. ": " .. e.message)
				end
			end
			for _, r in add do
				local _, e = Approvals:AddRule(r.Tool, r.Pattern, r.Decision, nil):Await()
				if e then
					print(string.format("approvals: could not add %s(%s): %s", r.Tool, r.Pattern, e.message))
				end
			end
		until not again
		syncing = false
	end)
end

deny.Changed:Connect(sync)
ask.Changed:Connect(sync)
sync()
