--!strict
-- The PR follower against a fake H7 (its Deps): gh's answers, chips,
-- messages, notifications and the store are tables the spec reads.
local Follow = require("../src/follow")
local Follower = require("../src/follower")

local T = "h7://you/laptop/thread/t1"
local JOB = "https://github.com/o/r/actions/runs/11/job/22"
local FAILING = "check\tCheckRun\tbuild\tCOMPLETED\tFAILURE\t" .. JOB
local PASSING = "check\tCheckRun\tlint\tCOMPLETED\tSUCCESS\thttps://github.com/o/r/actions/runs/11/job/23"

type Chip = { Id: string, Title: string, Kind: string, Body: string }

type World = {
	view: string?,
	refuse: { [string]: string },
	chips: { Chip },
	sent: { string },
	notes: { { Title: string, Body: string } },
	logs: { string },
	store: { [string]: string },
	gh: { { string } },
	autoSend: boolean,
	follower: Follower.Follower,
}

-- What gh prints for Follow.JQ: the PR line, then checks and comments.
local function pr(state: string, more: { string }?, number: number?): string
	local lines = {
		"pr\t" .. (number or 212) .. "\t" .. state .. "\tMERGEABLE\thttps://github.com/o/r/pull/212\tfeature/login",
	}
	for _, line in more or {} do
		table.insert(lines, line)
	end
	return table.concat(lines, "\n") .. "\n"
end

local function world(store: { [string]: string }?): World
	local w: World = {
		view = nil,
		refuse = {},
		chips = {},
		sent = {},
		notes = {},
		logs = {},
		store = store or {},
		gh = {},
		autoSend = false,
		follower = nil :: any,
	}
	local next = 0
	w.follower = Follower.new({
		gh = function(_folder: string, args: { string }): (string?, string?)
			table.insert(w.gh, args)
			if w.refuse.gh then
				return nil, w.refuse.gh
			end
			if args[1] == "run" then
				return "step 1\nstep 2\nerror: test failed\n", nil
			end
			return w.view, nil
		end,
		attach = function(_thread: string, title: string, kind: string, body: string): (string?, string?)
			if w.refuse.attach then
				return nil, w.refuse.attach
			end
			next += 1
			table.insert(w.chips, { Id = "c" .. next, Title = title, Kind = kind, Body = body })
			return "c" .. next, nil
		end,
		remove = function(_thread: string, id: string): (boolean?, string?)
			for i, c in w.chips do
				if c.Id == id then
					table.remove(w.chips, i)
					return true, nil
				end
			end
			return false, nil
		end,
		send = function(_thread: string, text: string): string?
			if w.refuse.send then
				return w.refuse.send
			end
			table.insert(w.sent, text)
			return nil
		end,
		notify = function(title: string, body: string, _tag: string): string?
			table.insert(w.notes, { Title = title, Body = body })
			return nil
		end,
		load = function(thread: string): string?
			return w.store[thread]
		end,
		save = function(thread: string, text: string)
			w.store[thread] = text
		end,
		autoSend = function(): boolean
			return w.autoSend
		end,
		log = function(text: string)
			table.insert(w.logs, text)
		end,
	})
	return w
end

local function look(w: World)
	w.follower.look(T, "/repo")
end

-- The thread's chip was sent with a message: it is no longer there.
local function sendChips(w: World)
	table.clear(w.chips)
end

describe("the PR follower", function()
	it("puts a newly failing check on a chip with its log, and notifies", function()
		local w = world()
		w.view = pr("OPEN", { PASSING })
		look(w)
		expect(#w.chips):toBe(0)

		w.view = pr("OPEN", { PASSING, FAILING })
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.chips[1].Title):toBe("git: PR #212 · 1 failing check")
		expect(w.chips[1].Kind):toBe("log")
		expect(w.chips[1].Body):toContain("error: test failed")
		expect(w.chips[1].Body):toContain("- build " .. JOB)
		expect(#w.notes):toBe(1)
		expect(w.notes[1].Title):toBe("PR #212")
		expect(#w.sent):toBe(0)

		-- The same failure is not told twice.
		look(w)
		expect(#w.notes):toBe(1)
	end)

	it("sends it with auto_send", function()
		local w = world()
		w.autoSend = true
		w.view = pr("OPEN", { FAILING })
		look(w)
		expect(#w.sent):toBe(1)
		expect(w.sent[1]):toBe("PR #212: 1 failing check. The details are attached.")
	end)

	it("reports a new conflict and new comments, not the old ones", function()
		local w = world()
		w.view = pr("OPEN", { "comment\tc1\talice\told news" })
		look(w)
		expect(#w.notes):toBe(0)

		local both = pr("OPEN", { "comment\tc1\talice\told news", "comment\tc2\tbob\tplease rebase" })
		w.view = (string.gsub(both, "MERGEABLE", "CONFLICTING"))
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.chips[1].Kind):toBe("text")
		expect(w.chips[1].Body):toContain("@bob: please rebase")
		expect(w.chips[1].Body).never:toContain("old news")
		expect(w.chips[1].Body):toContain("merge conflicts")
	end)

	it("keeps one chip per thread; an unsent failure stays on it", function()
		local w = world()
		w.view = pr("OPEN", { FAILING })
		look(w)
		w.view = pr("OPEN", { FAILING, "comment\tc9\tcarol\tlooks off" })
		look(w)
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.chips[1].Title):toBe("git: PR #212 · 1 failing check · 1 new comment")
		expect(w.chips[1].Body):toContain("error: test failed")
		-- The log was read once.
		local runs = 0
		for _, args in w.gh do
			if args[1] == "run" then
				runs += 1
			end
		end
		expect(runs):toBe(1)
	end)

	it("starts a new chip once the last one was sent", function()
		local w = world()
		w.view = pr("OPEN", { FAILING })
		look(w)
		sendChips(w)
		w.view = pr("OPEN", { FAILING, "comment\tc9\tcarol\tlooks off" })
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.chips[1].Title):toBe("git: PR #212 · 1 new comment")
	end)

	it("stops once the PR is merged, and looks again now and then", function()
		local w = world()
		w.view = pr("MERGED")
		look(w)
		local asked = #w.gh
		for _ = 1, Follow.DONE_EVERY - 1 do
			look(w)
		end
		expect(#w.gh):toBe(asked)
		w.view = pr("OPEN", { FAILING }, 213)
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.chips[1].Title):toBe("git: PR #213 · 1 failing check")
	end)

	it("does nothing without a PR", function()
		local w = world()
		w.view = nil
		look(w)
		expect(#w.chips):toBe(0)
		expect(#w.notes):toBe(0)
		expect(w.store[T]):toBeNil()
	end)

	it("keeps what a thread has seen in the store", function()
		local w = world()
		w.view = pr("OPEN", { FAILING })
		look(w)
		local again = world(w.store)
		again.view = pr("OPEN", { FAILING })
		look(again)
		expect(#again.notes):toBe(0)
	end)
end)

describe("the PR follower where H7 says no", function()
	it("logs a refused gh once and tells nothing", function()
		local w = world()
		w.refuse.gh = "running gh is not allowed"
		look(w)
		look(w)
		expect(#w.logs):toBe(1)
		expect(w.logs[1]):toBe("git: gh: running gh is not allowed")
		expect(#w.notes):toBe(0)
	end)

	it("still notifies when a chip cannot be added, and sends nothing", function()
		local w = world()
		w.autoSend = true
		w.refuse.attach = "thread.attach_context is not served"
		w.view = pr("OPEN", { FAILING })
		look(w)
		expect(#w.chips):toBe(0)
		expect(#w.notes):toBe(1)
		expect(#w.sent):toBe(0)
		expect(w.logs[1]):toBe("git: adding a chip: thread.attach_context is not served")
		-- Told once: the notification counts.
		look(w)
		expect(#w.notes):toBe(1)
		expect(#w.logs):toBe(1)
	end)

	it("keeps the chip when the message cannot be sent", function()
		local w = world()
		w.autoSend = true
		w.refuse.send = "thread.send is not served"
		w.view = pr("OPEN", { FAILING })
		look(w)
		expect(#w.chips):toBe(1)
		expect(w.logs[1]):toBe("git: sending: thread.send is not served")
	end)
end)
