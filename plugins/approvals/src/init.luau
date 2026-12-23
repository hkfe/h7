--!strict
-- approvals: deny and ask lists on top of H7's approval gate.
--
-- H7's core decides what "don't ask again" covers; this plugin can only
-- narrow that. A call matching `deny` is refused (Claude is told "matches
-- Bash(rm -rf *)"); one matching `ask` is always shown to you, even when a
-- rule you kept would allow it. `offer_scopes` limits where "don't ask
-- again" may keep a rule.
--
-- With nothing set, no narrower is registered, so approvals never wait for
-- this plugin. Lists set later take effect at once (the settings are live).
--
-- Lists are a convenience, not a sandbox: a command can reach the same
-- thing in ways a glob does not see (a script, a variable, `$(...)`).

local Probe = require("./probe")
if not Probe.hosts({ "Settings", "Approvals" }, "the deny and ask lists are not applied") then
	return
end

local Settings = h7:GetService("Settings")
local Approvals = h7:GetService("Approvals")
local Match = require("./match")

local deny = Settings:List("deny")
local ask = Settings:List("ask")
local offerScopes = Settings:MaybeList("offer_scopes")
-- Path patterns ignore case on Windows. A build of H7 that cannot say
-- which OS it runs on gets the stricter reading: any case matches.
local aboutOk, about = pcall(function(): About
	return h7:About()
end)
local windows = not aboutOk or about.Os == "windows"

local function decide(req: ApprovalRequest): Verdict?
	local denied = Match.first(deny:Get(), req.Tool, windows)
	if denied then
		return { Verdict = "deny", Reason = "matches " .. denied }
	end
	local wanted = offerScopes:Get()
	local offer = if wanted then Match.offer(wanted, req.Offer) else nil
	if Match.first(ask:Get(), req.Tool, windows) then
		return { Verdict = "ask", Offer = offer }
	end
	if offer then
		return { Offer = offer }
	end
	return nil
end

-- Whether anything is set: only then is there a narrower.
local function configured(): boolean
	return #deny:Get() > 0 or #ask:Get() > 0 or offerScopes:Get() ~= nil
end

local narrowing: Handle? = nil

local function arm()
	local on = configured()
	if on and not narrowing then
		narrowing = Approvals:Narrow(decide)
	elseif not on and narrowing then
		narrowing:Remove()
		narrowing = nil
	end
end

arm()
for _, list in { deny, ask, offerScopes } :: { ReadValue<any> } do
	h7.Root:Observer(list):OnChange(arm)
end
