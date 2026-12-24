--!strict
local Follow = require("../src/follow")

local VIEW = { "pr", "view", "--json", Follow.FIELDS, "--jq", Follow.JQ }
local JOB = "https://github.com/o/r/actions/runs/11/job/22"

local function status(branch: string): GitStatus
	return (
		{
			Root = "/repo",
			Branch = branch,
			Head = "3f9a2c1d0e5b7a8f9c0d1e2f3a4b5c6d7e8f9a0b",
			Detached = false,
			Ahead = 0,
			Behind = 0,
			Staged = 0,
			Unstaged = 0,
			Untracked = 0,
			Conflicted = 0,
			Changed = 0,
			Dirty = false,
		} :: any
	) :: GitStatus
end

local function ok(stdout: string): RunResult
	return { Code = 0, Stdout = stdout, Stderr = "", Truncated = false, DurationMs = 5 }
end

-- What gh prints for M.JQ: the PR line, then checks and comments.
local function pr(state: string, more: { string }?): RunResult
	local lines = { "pr\t212\t" .. state .. "\tMERGEABLE\thttps://github.com/o/r/pull/212" }
	for _, line in more or {} do
		table.insert(lines, line)
	end
	return ok(table.concat(lines, "\n") .. "\n")
end

local FAILING = "check\tCheckRun\tbuild\tCOMPLETED\tFAILURE\t" .. JOB
local PASSING = "check\tCheckRun\tlint\tCOMPLETED\tSUCCESS\thttps://github.com/o/r/actions/runs/11/job/23"

local function world(settings: { [string]: any }?): (H7TestHarness, FakeSession)
	local h = H7Test.new()
	h:SetSetting("follow_pr", true)
	for k, v in settings or {} do
		h:SetSetting(k, v)
	end
	h.Git:SetStatus("/repo", status("feature/login"))
	local s = h:Session({ Cwd = "/repo" })
	h:Window({ Session = s })
	h.Exec:Stub(
		"gh",
		{ "run", "view", "11", "--job", "22", "--log-failed" },
		ok("step 1\nstep 2\nerror: test failed\n")
	)
	return h, s
end

local function poll(h: H7TestHarness)
	h.Clock:Advance(120000)
end

describe("the PR follower", function()
	it("puts a newly failing check on a chip with its log, and notifies", function()
		-- parity: P-GIT-07
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("OPEN", { PASSING }))
		h:Start()
		poll(h)
		expect(#s.Chips):toBe(0)

		h.Exec:Stub("gh", VIEW, pr("OPEN", { PASSING, FAILING }))
		poll(h)
		expect(#s.Chips):toBe(1)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 1 failing check")
		expect(s.Chips[1].Kind):toBe("log")
		expect(s.Chips[1].Body):toContain("error: test failed")
		expect(s.Chips[1].Body):toContain("- build " .. JOB)
		expect(#h.Notes):toBe(1)
		expect(h.Notes[1].Title):toBe("PR #212")
		expect(h.Notes[1].Body):toBe("1 failing check")
		-- Nothing is sent unless auto_send.
		expect(#s.Sent):toBe(0)

		-- The same failure is not reported again.
		poll(h)
		expect(#h.Notes):toBe(1)
	end)

	it("sends it between turns with auto_send", function()
		-- parity: P-GIT-07
		local h, s = world({ auto_send = true })
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		h:Start()
		poll(h)
		expect(s.Sent):toEqual({ "PR #212: 1 failing check. The details are attached." })
		-- The message took the chip.
		expect(#s.Chips):toBe(0)
	end)

	it("looks only while the thread is idle, and only when it is on", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		h:Start()
		s:Set("State", "busy")
		poll(h)
		expect(#s.Chips):toBe(0)
		s:Set("State", "idle")
		h:SetSetting("follow_pr", false)
		poll(h)
		expect(#s.Chips):toBe(0)
		h:SetSetting("follow_pr", true)
		poll(h)
		expect(#s.Chips):toBe(1)
	end)

	it("is off by default", function()
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status("main"))
		local s = h:Session({ Cwd = "/repo" })
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		h:Start()
		poll(h)
		expect(#h.Exec.Calls):toBe(0)
		expect(#s.Chips):toBe(0)
	end)

	it("reports a new conflict and new comments, not the old ones", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("OPEN", { "comment\tc1\talice\told news" }))
		h:Start()
		poll(h)
		expect(#s.Chips):toBe(0)
		h.Exec:Stub(
			"gh",
			VIEW,
			ok(table.concat({
				"pr\t212\tOPEN\tCONFLICTING\thttps://github.com/o/r/pull/212",
				"comment\tc1\talice\told news",
				"comment\tc2\tbob\tplease rename\\nthe helper",
			}, "\n"))
		)
		poll(h)
		expect(s.Chips[1].Title):toBe("git: PR #212 · merge conflict · 1 new comment")
		expect(s.Chips[1].Body):toContain("@bob: please rename\nthe helper")
		expect(s.Chips[1].Body).never:toContain("old news")
	end)

	it("stops once the PR is merged", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("MERGED", { FAILING }))
		h:Start()
		poll(h)
		local calls = #h.Exec.Calls
		poll(h)
		expect(#h.Exec.Calls):toBe(calls)
		expect(#s.Chips):toBe(0)
		-- A new branch is followed afresh.
		h.Git:SetStatus("/repo", status("next"))
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		poll(h)
		expect(#s.Chips):toBe(1)
	end)

	it("keeps one chip per thread; an unsent failure stays on it", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		h:Start()
		poll(h)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 1 failing check")
		-- A comment comes before the user sent the chip: the failure and
		-- its log stay on the one chip.
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING, "comment\tc9\tcarol\tlooks good" }))
		poll(h)
		expect(#s.Chips):toBe(1)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 1 failing check · 1 new comment")
		expect(s.Chips[1].Kind):toBe("log")
		expect(s.Chips[1].Body):toContain("error: test failed")
		expect(s.Chips[1].Body):toContain("@carol: looks good")
		-- The log was read once.
		local reads = 0
		for _, call in h.Exec.Calls do
			if call.Args and call.Args[1] == "run" then
				reads += 1
			end
		end
		expect(reads):toBe(1)

		-- Fixed before it was sent: only the comments stay.
		h.Exec:Stub("gh", VIEW, pr("OPEN", { PASSING, "comment\tc9\tcarol\tlooks good", "comment\tc10\tdan\tnit" }))
		poll(h)
		expect(#s.Chips):toBe(1)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 2 new comments")
		expect(s.Chips[1].Body).never:toContain("error: test failed")
	end)

	it("starts a new chip once the last one was sent", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		h:Start()
		poll(h)
		s:Send("fix it")
		expect(#s.Chips):toBe(0)
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING, "comment\tc9\tcarol\tlooks good" }))
		poll(h)
		expect(#s.Chips):toBe(1)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 1 new comment")
	end)

	it("looks again now and then once the PR is closed, in case it is reopened", function()
		local h, s = world()
		h.Exec:Stub("gh", VIEW, pr("CLOSED"))
		h:Start()
		poll(h)
		local calls = #h.Exec.Calls
		h.Exec:Stub("gh", VIEW, pr("OPEN", { FAILING }))
		for _ = 1, Follow.DONE_EVERY - 1 do
			poll(h)
		end
		expect(#h.Exec.Calls):toBe(calls)
		expect(#s.Chips):toBe(0)
		poll(h)
		expect(#s.Chips):toBe(1)
		expect(s.Chips[1].Title):toBe("git: PR #212 · 1 failing check")
	end)

	it("does nothing without a PR", function()
		local h, s = world()
		h.Exec:Stub(
			"gh",
			VIEW,
			{ Code = 1, Stdout = "", Stderr = "no pull requests found", Truncated = false, DurationMs = 5 }
		)
		h:Start()
		poll(h)
		expect(#s.Chips):toBe(0)
		expect(#h.Notes):toBe(0)
	end)
end)
