--!strict
-- dispatch: /dispatch <what went wrong> reports a problem with H7 (or asks
-- for something) and has a local agent fix it, with nothing to watch.
--
-- 1. Gathers debug details (H7's version, the system, the chat's model and
--    state, its recent event kinds) and scrubs them, and the message, of
--    home paths, user names, emails, tokens and ids (src/gather.luau).
-- 2. Asks a small model for a title, a kind and a summary, then asks once,
--    in one line: `File "[Dispatch] <title>" on hkfe/h7?`. Esc cancels and
--    puts the command back in the input. Enter files the issue with your
--    own gh, labelled `dispatch`, its body opening with the Automated
--    Internal Dispatch banner (src/file.luau).
-- 3. Starts a background thread in a fresh worktree on dispatch/<n>, made
--    from origin/<base>, that fixes it, pushes and watches CI; one toast,
--    "Dispatched #<n>". When it is done, one more: the pull request or what
--    failed. Its run goes into the pull request's Debug section
--    (src/agent.luau).
-- 4. `/dispatch status` lists the recent dispatches (src/status.luau) after
--    cleaning up finished ones; `/dispatch clean` does that alone and says
--    what it did (src/clean.luau). The cleanup also runs at load.

local Probe = require("./probe")

local Input = h7:GetService("Input")
local Log = h7:GetService("Log")

local USAGE = "usage: /dispatch <what went wrong> · /dispatch status · /dispatch clean"

-- Until this build of H7 hosts every service dispatch needs, /dispatch
-- says which one is missing and the plugin does nothing else.
local missing = Probe.missing(function(name: string): any
	return h7:GetService(name)
end, {
	"UI",
	"Tasks",
	"Settings",
	"Storage",
	"Secrets",
	"Exec",
	"Model",
	"Sessions",
	"Agents",
	"Git",
	"Workspace",
	"Windows",
})

if missing then
	Log:Warn(`this build of H7 does not host {missing} yet: /dispatch is off`)
	Input:Command({
		Name = "dispatch",
		Description = "Report a problem: files an issue and has an agent fix it",
		Args = "<what went wrong>",
		Run = function(_inv: Invocation)
			Log:Problem("unavailable", { service = missing })
		end,
	})
	return
end

local UI = h7:GetService("UI")
local Sessions = h7:GetService("Sessions")
local Agents = h7:GetService("Agents")
local Tasks = h7:GetService("Tasks")
local Agent = require("./agent")
local Clean = require("./clean")
local File = require("./file")
local Gather = require("./gather")
local Status = require("./status")

-- ---------------------------------------------------------------- events

Sessions.UserSent:Connect(function(session: Session, message: UserMessage)
	Gather.record(session, { kind = "user", text = message.Text })
end)

Sessions.ToolCalled:Connect(function(session: Session, call: ToolCall)
	Gather.record(session, { kind = "tool_call", name = call.Name, target = call.Target })
	Agent.called(session, call)
end)

Sessions.ToolFinished:Connect(function(session: Session, call: ToolCall, result: ToolResult)
	if result.IsError then
		Gather.record(session, { kind = "tool_error", output = result.Output })
	end
	Agent.finished(session, call, result)
end)

Sessions.Notice:Connect(function(session: Session, notice: SessionNotice)
	Gather.record(session, { kind = "notice", level = notice.Level, text = notice.Text })
	Agent.notice(session, notice)
end)

Sessions.TurnEnded:Connect(function(session: Session, turn: TurnResult)
	Gather.record(session, { kind = "turn_ended", duration_ms = turn.DurationMs, cost_usd = turn.CostUsd })
end)

Sessions.Ended:Connect(function(session: Session, reason: string)
	Gather.record(session, { kind = "ended", reason = reason })
end)

-- A closed chat takes its recent events and its filing guard with it. A
-- dormant one is still listed and resumes on use, so it keeps them.
Sessions.Closed:Connect(function(session: Session)
	Gather.forget(session)
	File.forget(session)
end)

Agents.BackgroundEnded:Connect(function(session: Session, finish: BackgroundEnd)
	Agent.ended(session, finish)
	if finish.Reason == "dropped" then
		Agent.forget(session)
	end
end)

-- ---------------------------------------------------------------- the command

Input:Command({
	Name = "dispatch",
	Description = "Report a problem: files an issue and has an agent fix it",
	Args = "<what went wrong> | status | clean",
	Run = function(inv: Invocation)
		local message = string.gsub(string.gsub(inv.Args, "^%s+", ""), "%s+$", "")
		if message == "" then
			UI:Toast(inv.Window, USAGE, "warn")
		elseif message == "status" then
			Agent.settle()
			Status.open(inv.Window, Clean.summary(Clean.run(), false))
		elseif message == "clean" then
			UI:Toast(inv.Window, "Dispatch cleanup: " .. (Clean.summary(Clean.run(), true) or "no worktrees to clean"))
		else
			local rest = string.match(message, "^edit%s*\n(.*)$")
			if rest then
				File.edit(inv, rest, "/dispatch " .. message)
			else
				File.report(inv, message)
			end
		end
	end,
})

-- At load, in the background and quietly: what finished while H7 was off.
Tasks:Spawn(function()
	local settled, why = pcall(Agent.settle)
	if not settled then
		Log:Warn("settling dispatches at load failed", { error = tostring(why) })
	end
	local ok, err = pcall(Clean.run)
	if not ok then
		Log:Warn("cleanup at load failed", { error = tostring(err) })
	end
end)
