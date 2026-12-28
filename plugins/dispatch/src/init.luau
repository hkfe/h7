--!strict
-- dispatch: /dispatch <what went wrong> reports a problem with H7 (or asks
-- for something) and has a local agent fix it, with nothing to watch.
--
-- 1. Gathers debug details (H7's version, the system, the thread's backend
--    and model, its recent events from its log) and scrubs them, and the
--    message, of home paths, user names, emails, tokens and ids
--    (src/gather.luau, src/scrub.luau).
-- 2. Asks a small model for a title, a kind and a summary, then asks once,
--    on a card: `File "[Dispatch] <title>" on hkfe/h7?`. File files the
--    issue with your own gh, labelled `dispatch`, its body opening with
--    the Automated Internal Dispatch banner (src/file.luau).
-- 3. Starts a thread in a fresh worktree on dispatch/<n>, made from
--    origin/<base> in <repo>/.worktrees/dispatch-<n>, that fixes it,
--    pushes and watches CI; one toast, "Dispatched #<n>". Each of its
--    turns fills its run into the pull request's Debug section; one more
--    toast once the pull request is there (src/agent.luau).
-- 4. `/dispatch status` lists the recent dispatches (src/status.luau) after
--    cleaning up finished ones; `/dispatch clean` does that alone and says
--    what it did (src/clean.luau). The cleanup also runs at load.

local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Threads = h7:GetService("Threads")
local Agent = require("./agent")
local Clean = require("./clean")
local File = require("./file")
local Log = require("./log")
local Shared = require("./shared")
local Status = require("./status")

local USAGE = "usage: /dispatch <what went wrong> · /dispatch status · /dispatch clean"

local function run(inv: any)
	local message = string.gsub(string.gsub(inv.Args or "", "^%s+", ""), "%s+$", "")
	if message == "" then
		Shared.toast(USAGE, "warn")
	elseif message == "status" then
		Agent.settle()
		Status.open(Clean.summary(Clean.run(), false))
	elseif message == "clean" then
		Shared.toast("Dispatch cleanup: " .. (Clean.summary(Clean.run(), true) or "no worktrees to clean"))
	elseif not inv.Thread or inv.Thread == "" then
		Shared.toast("Dispatch: run it in a thread", "warn")
	else
		local rest = string.match(message, "^edit%s*\n(.*)$")
		if rest then
			File.edit(inv.Thread, rest)
		else
			File.report(inv.Thread, message)
		end
	end
end

Input:Command("dispatch", function(inv)
	-- The work waits on Git, gh and the model: it runs in a task.
	Tasks:Spawn(function()
		local ok, why = pcall(run, inv)
		if not ok then
			Shared.toast("Dispatch failed: " .. Shared.scrub(tostring(why)), "error")
		end
	end)
end)

Threads.Appended:Connect(function(thread: string, _seq: number, kind: string)
	if kind == "thread.closed" then
		File.forget(thread)
	end
	if kind == "thread.turn_ended" or kind == "thread.closed" then
		-- At most 32 tasks at once (h7/too_many): a dropped end is read at
		-- the agent's next one, or by the next settle.
		pcall(function()
			Tasks:Spawn(function()
				Agent.appended(thread, kind)
				if kind == "thread.closed" then
					Log.forget(thread)
				end
			end)
		end)
	end
end)

-- At load, in the background and quietly: what finished while H7 was off.
Tasks:Spawn(function()
	local settled, why = pcall(Agent.settle)
	if not settled then
		print("dispatch: settling dispatches at load failed: " .. tostring(why))
	end
	local ok, err = pcall(Clean.run)
	if not ok then
		print("dispatch: cleanup at load failed: " .. tostring(err))
	end
end)
