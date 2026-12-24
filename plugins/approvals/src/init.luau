--!strict
-- approvals: deny and ask lists on top of H7's approval gate.
--
-- H7's core decides what "don't ask again" covers; this plugin can only
-- narrow that. A call matching `deny` is refused (Claude is told "matches
-- Bash(rm -rf *)"); one matching `ask` is always shown to you, even when a
-- rule you kept would allow it. `offer_scopes` limits where "don't ask
-- again" may keep a rule.
--
-- A tool row it turned into Ask or Deny gets a `!` in its gutter, red for
-- refused and amber for asked (a refused row already has core's `×`).
-- Enter on the row in transcript mode says which pattern matched.
--
-- With nothing set, no narrower is registered, so approvals never wait for
-- this plugin. Lists set later take effect at once (the settings are live).
--
-- Lists are a convenience, not a sandbox: a command can reach the same
-- thing in ways a glob does not see (a script, a variable, `$(...)`).

local Settings = h7:GetService("Settings")
local Approvals = h7:GetService("Approvals")
local UI = h7:GetService("UI")
local Sessions = h7:GetService("Sessions")
local Match = require("./match")

local deny = Settings:List("deny")
local ask = Settings:List("ask")
local offerScopes = Settings:MaybeList("offer_scopes")
-- Path patterns ignore case on Windows.
local windows = h7:About().Os == "windows"

-- The calls it turned into Ask or Deny, by tool call id, with the pattern
-- that matched; the newest KEPT.
type Mark = { Verdict: "ask" | "deny", Pattern: string }
local KEPT = 500
local marks: Value<{ [string]: Mark }> = h7.Root:Value({} :: { [string]: Mark })
local marked: { string } = {}

local function mark(id: string, verdict: "ask" | "deny", pattern: string)
	-- A call H7 cannot name (a re-check) keeps the mark it got first.
	if id == "" then
		return
	end
	local now = table.clone(marks:Get())
	if not now[id] then
		table.insert(marked, id)
	end
	now[id] = { Verdict = verdict, Pattern = pattern }
	while #marked > KEPT do
		now[table.remove(marked, 1) :: string] = nil
	end
	marks:Set(now)
end

-- The thread's folder, for a Codex change's relative paths; nil when H7
-- does not say.
local function folderOf(req: ApprovalRequest): string?
	local ok, cwd = pcall(function(): any
		local thread: any = Sessions:Get(req.Session.Id) or req.Session
		return thread.Cwd
	end)
	return if ok and type(cwd) == "string" then cwd else nil
end

local function decide(req: ApprovalRequest): Verdict?
	local cwd = if req.Tool.Name == "Patch" then folderOf(req) else nil
	local denied, unsure = Match.first(deny:Get(), req.Tool, windows, cwd)
	if denied then
		mark(req.Tool.Id, "deny", denied)
		return { Verdict = "deny", Reason = "matches " .. denied }
	end
	local wanted = offerScopes:Get()
	local offer = if wanted then Match.offer(wanted, req.Offer) else nil
	-- A Codex change whose files are not known is asked about when a file
	-- pattern could have matched it.
	local asked, unsureAsk = Match.first(ask:Get(), req.Tool, windows, cwd)
	local why = asked or unsure or unsureAsk
	if why then
		mark(req.Tool.Id, "ask", why)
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

-- The gutter mark on the rows it turned into Ask or Deny.
local function said(m: Mark): string
	return "approvals: " .. (if m.Verdict == "deny" then "refused" else "asked") .. ", matches " .. m.Pattern
end

UI:Decorate({
	Id = "matched",
	Rows = "tool",
	Place = "gutter",
	Render = function(scope: Scope, row: ChatRow, _win: Window): Rendered
		return scope:Computed(function(use: Use): Node?
			local m = use(marks)[row.Id]
			if not m then
				return nil
			end
			local refused = m.Verdict == "deny"
			return UI.Text({ Text = "!", Color = if refused then "err" else "warn" })
		end)
	end,
	OnActivate = function(row: ChatRow, win: Window)
		local m = marks:Get()[row.Id]
		if m then
			UI:Toast(win, said(m))
		end
	end,
})
