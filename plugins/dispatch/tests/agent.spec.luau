--!strict
-- The agent's run: its turns fill the pull request's Debug section, and
-- its end is one more toast, with the pull request or what failed.

local World = require("./world.spec")

-- A world with issue 12 filed and its agent started; the agent's thread.
local function dispatched(): (World.World, FakeSession)
	local world = World.new()
	world.w:Command("/dispatch the login button is dead")
	world.w:Press("enter")
	return world, world.h.Agents.Threads[1]
end

local function run(h: H7TestHarness, agent: FakeSession, command: string, failed: boolean, output: string?)
	local call = {
		Id = "c" .. command,
		Name = "Bash",
		Kind = "run",
		Verb = "Run",
		Target = command,
		Subjects = {},
		Input = { command = command },
		AtMs = 0,
	}
	h:Fire("Sessions.ToolCalled", agent, call)
	h:Fire("Sessions.ToolFinished", agent, call, { Summary = "", Output = output or "", IsError = failed })
end

local TURN = {
	Id = "t1",
	AtMs = 1700000000000,
	IsError = false,
	Interrupted = false,
	DurationMs = 60000,
	InputTokens = 1200,
	OutputTokens = 300,
	CostUsd = 0.5,
}

describe("the agent", function()
	-- parity: P-DISPATCH-03
	it("fills the pull request's Debug section as a turn ends", function()
		local world, agent = dispatched()
		local h = world.h
		run(h, agent, "cargo test -p h7-lua C:/Users/alice/.h7/x", true, "failed in /home/alice/y")
		run(h, agent, "git status", false)
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "turn_ended", Turn = TURN })
		local edit = World.call(h, "gh pr edit 34 --repo hkfe/h7 --body-file -") :: RunSpec
		local body = edit.Input :: string
		expect(body):toContain("Fixes #12")
		expect(body):toContain("<!-- h7-dispatch-run -->\n- H7: 0.5.0-test, windows x86_64")
		expect(body):toContain("- Folder: HEAD `abcdef1` on `dispatch/12`, base `staging`")
		expect(body):toContain("- Base: `staging` from your checkout")
		expect(body):toContain("- Tokens: 1.2k in, 300 out")
		expect(body):toContain("- Cost: $0.50")
		expect(body):toContain("- Tools: 2 calls (Bash 2); 2 commands, 1 failed")
		expect(body):toContain("- Tests: `cargo test -p h7-lua <h7-home>/x`: failed")
		expect(body):toContain("Bash: failed in ~/y")
		expect(body):toContain("### Tests")
		expect(body).never:toContain("fill me")
		expect(body).never:toContain("alice")
	end)

	-- parity: P-DISPATCH-03
	it("toasts the pull request when it ends", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "ended" })
		expect(w.Toasts):toEqual({ "Dispatched #12", "Dispatch #12 done: " .. World.PR })
		local record = h:Store("dispatches")["12"]
		expect(record.state):toBe("done")
		expect(record.pr):toBe(World.PR)
	end)

	-- parity: P-DISPATCH-03
	it("toasts the failure when no pull request was opened", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		world.gh["pr list"] = function(): RunResult
			return World.result("\n")
		end
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "ended" })
		expect(w.Toasts[2]):toBe("Dispatch #12 failed: no pull request was opened")
		expect(h:Store("dispatches")["12"].error):toBe("no pull request was opened")
	end)

	it("keeps it running when it cannot look the pull request up, and finishes it later", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		local lookup = world.gh["pr list"]
		world.gh["pr list"] = function(): RunResult
			return World.result("", 1, "HTTP 401: Bad credentials")
		end
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "ended" })
		expect(w.Toasts):toEqual({ "Dispatched #12" })
		expect(h:Store("dispatches")["12"].state):toBe("running")
		-- gh works again: the next settle finds the pull request.
		world.gh["pr list"] = lookup
		agent:Set("State", "ended")
		w:Command("/dispatch status")
		expect(w.Toasts[#w.Toasts]):toBe("Dispatch #12 done: " .. World.PR)
		expect(h:Store("dispatches")["12"].state):toBe("done")
	end)

	it("toasts the backend's reason when it cannot look the pull request up", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		world.gh["pr list"] = function(): RunResult
			return World.result("", 1, "HTTP 401: Bad credentials")
		end
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "ended", Text = "the backend crashed" })
		expect(w.Toasts[2]):toBe("Dispatch #12 failed: the backend crashed")
	end)

	it("finishes at load a dispatch whose agent ended while H7 was off", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		agent:Set("State", "dormant")
		h:Restart()
		expect(w.Toasts[#w.Toasts]):toBe("Dispatch #12 done: " .. World.PR)
		expect(h:Store("dispatches")["12"].state):toBe("done")
		-- A late BackgroundEnded does not toast it again.
		local toasts = #w.Toasts
		h:Fire("Agents.BackgroundEnded", agent, { Reason = "ended" })
		expect(#w.Toasts):toBe(toasts)
	end)

	it("finishes in /dispatch status a dispatch whose agent's thread ended unseen", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		world.gh["pr list"] = function(args: { string }): RunResult
			if string.find(args[#args], ".url", 1, true) then
				return World.result("\n")
			end
			return World.result("[]")
		end
		agent:Set("State", "ended")
		w:Command("/dispatch status")
		expect(w.Toasts[#w.Toasts]):toBe("Dispatch #12 failed: no pull request was opened")
		expect(h:Store("dispatches")["12"].state):toBe("failed")
	end)

	it("keeps a dispatch running while its agent works, or its pull request cannot be checked", function()
		local world, agent = dispatched()
		local h, w = world.h, world.w
		w:Command("/dispatch status")
		expect(h:Store("dispatches")["12"].state):toBe("running")
		world.gh["pr list"] = function(): RunResult
			return World.result("", 1, "HTTP 401: Bad credentials")
		end
		agent:Set("State", "dormant")
		h:Restart()
		expect(h:Store("dispatches")["12"].state):toBe("running")
		expect(w.Toasts[#w.Toasts]):toBe("Dispatched #12")
	end)

	it("leaves another chat in the worktree alone", function()
		local world = dispatched()
		local h = world.h
		local other = h:Session({ Cwd = World.WORKTREE })
		h:Fire("Agents.BackgroundEnded", other, { Reason = "turn_ended", Turn = TURN })
		expect(World.call(h, "gh pr edit")):toBeNil()
	end)
end)
