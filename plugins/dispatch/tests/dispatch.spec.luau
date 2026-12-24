--!strict
-- Filing: /dispatch asks once, in one line, then files a scrubbed, branded
-- issue on Enter (Esc cancels), makes a worktree on dispatch/<n> and
-- starts the agent there, with one toast.

local World = require("./world.spec")

local function body(h: H7TestHarness): string
	local call = World.call(h, "gh issue create")
	return if call then call.Input or "" else ""
end

describe("/dispatch", function()
	-- parity: P-DISPATCH-01
	it("files a scrubbed, branded issue on Enter and starts the agent in a worktree", function()
		local world = World.new()
		local h, w = world.h, world.w
		w:Command("/dispatch the login button is dead at C:\\Users\\alice\\proj")

		-- One line first; nothing is filed before Enter.
		local front = w:Front()
		expect(front):toContain("File \"[Dispatch] Crash when resuming a chat in ~")
		expect(front):toContain("on hkfe/h7?  Enter file · Esc cancel")
		expect(front).never:toContain("alice")
		expect(World.call(h, "gh issue create")):toBeNil()
		expect(h.Model.Calls[1].Model):toBe("haiku")
		expect(h.Model.Calls[1].Prompt).never:toContain("alice")

		w:Press("enter")
		expect(w:Front()):toBe("")
		local create = World.call(h, "gh issue create") :: RunSpec
		local args = table.concat(create.Args or {}, " ")
		expect(args):toContain("--repo hkfe/h7 --title [Dispatch] Crash when resuming a chat in ~")
		expect(args):toContain("--label dispatch")
		local text = body(h)
		expect(text):toContain("<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch")
		expect(text):toContain("## Report\n\nthe login button is dead at ~\\proj")
		expect(text):toContain("H7 crashes on resume.")
		expect(text):toContain("- Base: `staging` from your checkout; HEAD `abcdef1` matches origin/staging")
		expect(text):toContain("- Model: opus, mode default")
		expect(text).never:toContain("alice")

		-- A worktree on dispatch/12 from the fetched base, beside the clone.
		expect(h.Git.Calls):toEqual({
			"fetch C:/src/h7 origin",
			"add C:/src/h7 dispatch/12 C:/src/h7.worktrees/dispatch/12 origin/staging",
		})
		local started = h.Agents.Started[1]
		expect(started.Cwd):toBe(World.WORKTREE)
		expect(started.Mode):toBe("bypassPermissions")
		expect(started.Name):toContain("dispatch #12 Crash when resuming")
		expect(started.Prompt):toContain("You are fixing issue #12 of hkfe/h7")
		expect(started.Prompt):toContain("made from `origin/staging`")
		expect(w.Toasts):toEqual({ "Dispatched #12" })

		local record = h:Store("dispatches")["12"]
		expect(record.state):toBe("running")
		expect(record.url):toBe(World.ISSUE)
		expect(record.session):toBe(h.Agents.Threads[1].Id)
	end)

	-- parity: P-DISPATCH-01
	it("works from a chat in a linked worktree, through the chat's folder", function()
		-- Git reaches only $workspace: the main repository is outside it
		-- here, so Git is given the chat's folder, and the worktree still
		-- goes beside the main repository.
		local world = World.new(true, World.LINKED)
		local h, w = world.h, world.w
		w:Command("/dispatch the login button is dead")
		w:Press("enter")
		expect(h.Git.Calls):toEqual({
			"fetch " .. World.LINKED .. " origin",
			"add " .. World.LINKED .. " dispatch/12 " .. World.WORKTREE .. " origin/staging",
		})
		expect(h.Agents.Started[1].Cwd):toBe(World.WORKTREE)
		expect(w.Toasts):toEqual({ "Dispatched #12" })
	end)

	-- parity: P-DISPATCH-02
	it("files nothing on Esc and puts the command back in the input", function()
		local world = World.new()
		local h, w = world.h, world.w
		w:Command("/dispatch the login button is dead")
		w:Press("esc")
		expect(w:Front()):toBe("")
		expect(World.call(h, "gh issue create")):toBeNil()
		expect(#h.Agents.Started):toBe(0)
		expect(w.Actions):toEqual({ "compose /dispatch the login button is dead" })
		expect(w.Toasts):toEqual({ "Dispatch cancelled" })
		-- The chat may dispatch again at once.
		w:Command("/dispatch again")
		expect(w:Front()):toContain("Enter file")
	end)

	-- parity: P-DISPATCH-05
	it("puts only event kinds, tool names and sizes in the issue by default", function()
		local world = World.new()
		local h, s, w = world.h, world.s, world.w
		h:Fire("Sessions.UserSent", s, { Text = "my secret plan", Attachments = 0, From = "user" })
		local call = {
			Id = "c1",
			Name = "Bash",
			Kind = "run",
			Verb = "Run",
			Target = "cat C:/Users/alice/notes.txt",
			Subjects = {},
			Input = { command = "cat C:/Users/alice/notes.txt" },
			AtMs = 0,
		}
		h:Fire("Sessions.ToolCalled", s, call)
		h:Fire("Sessions.ToolFinished", s, call, { Summary = "exit 1", Output = "no such file", IsError = true })
		h:Fire(
			"Sessions.TurnEnded",
			s,
			{ Id = "t1", AtMs = 0, IsError = false, Interrupted = false, DurationMs = 1500, CostUsd = 0.01 }
		)
		w:Command("/dispatch it broke")
		w:Press("enter")
		local text = body(h)
		expect(text):toContain("Recent events, oldest first:")
		expect(text):toContain("user: a prompt, 14 chars\ntool_call: Bash\ntool error\nturn ended: 1.5s, $0.010")
		for _, said in { "secret", "notes.txt", "cat ", "no such file", "alice" } do
			expect(text).never:toContain(said)
		end
		-- Nor does the model see them.
		expect(h.Model.Calls[1].Prompt).never:toContain("secret")
	end)

	it("puts the scrubbed texts in with events = full", function()
		local world = World.new()
		local h, s, w = world.h, world.s, world.w
		h:SetSetting("events", "full")
		h:Fire("Sessions.UserSent", s, { Text = "my plan for C:/Users/alice/x", Attachments = 0, From = "user" })
		w:Command("/dispatch it broke")
		w:Press("enter")
		local text = body(h)
		expect(text):toContain("user: my plan for ~/x")
		expect(text).never:toContain("alice")
	end)

	it("files an edited issue as written, and without the label when it is refused", function()
		local world = World.new()
		local h, w = world.h, world.w
		world.gh["issue create"] = function(args: { string }): RunResult
			if table.find(args, "--label") then
				return World.result("", 1, "could not add label: 'dispatch' not found")
			end
			return World.result(World.ISSUE .. "\n")
		end
		w:Command("/dispatch edit\nResume crashes\nIt crashes in C:\\Users\\alice\\proj.")
		expect(#h.Model.Calls):toBe(0)
		expect(w:Front()):toContain("File \"[Dispatch] Resume crashes\" on hkfe/h7?")
		w:Press("enter")
		local creates = {}
		for _, line in World.calls(h, "gh") do
			if string.sub(line, 1, 15) == "gh issue create" then
				table.insert(creates, line)
			end
		end
		expect(#creates):toBe(2)
		expect(creates[2]).never:toContain("--label")
		local last = h.Exec.Calls[#h.Exec.Calls]
		expect(last.Args):toContain("create")
		expect(last.Input):toContain(
			"Automated Internal Dispatch, filed from H7 by /dispatch\n\nIt crashes in ~\\proj."
		)
		expect(w.Toasts):toEqual({ "Dispatched #12" })
	end)

	it("says what to do outside a clone of the repo, and files nothing", function()
		local world = World.new()
		local h = world.h
		local elsewhere = h:Session({ Cwd = "C:/src/other" })
		local w = h:Window({ Session = elsewhere })
		w:Command("/dispatch it broke")
		expect(w:Front()):toBe("")
		expect(w.Toasts[1]):toContain("run it in a chat inside a clone of hkfe/h7")
		expect(#h.Model.Calls):toBe(0)
	end)

	it("makes the worktree in the clone setting's clone, from a chat elsewhere", function()
		local world = World.new(false, "C:/src/notes")
		local h, w = world.h, world.w
		-- A thread runs in the clone, so Git reaches it.
		h:Session({ Cwd = World.CLONE })
		h:SetSetting("clone", World.CLONE)
		h:Start()
		w:Command("/dispatch it broke")
		w:Press("enter")
		expect(w.Toasts):toEqual({ "Dispatched #12" })
		expect(h.Git.Calls[2]):toBe("add C:/src/h7 dispatch/12 " .. World.WORKTREE .. " origin/staging")
	end)

	it("files nothing when the clone setting is outside the workspace", function()
		local world = World.new(false)
		local h, w = world.h, world.w
		-- A clone of the repo, but no thread runs there: Git may not read it.
		h.Git:SetStatus("D:/elsewhere/h7", World.status("D:/elsewhere/h7"))
		h:SetSetting("clone", "D:/elsewhere/h7")
		h:Start()
		w:Command("/dispatch it broke")
		expect(w.Toasts[1]):toContain("dispatch's clone setting is not a clone of hkfe/h7")
		expect(#h.Model.Calls):toBe(0)
		expect(World.call(h, "gh issue create")):toBeNil()
		expect(#h.Git.Calls):toBe(0)
	end)

	it("files nothing when the clone setting is a clone of another repository", function()
		local world = World.new(false)
		local h, w = world.h, world.w
		h.Git:SetStatus(
			"C:/src/other",
			World.status("C:/src/other", { Remote = "https://github.com/someone/other.git" })
		)
		h:SetSetting("clone", "C:/src/other")
		h:Start()
		w:Command("/dispatch it broke")
		expect(w.Toasts[1]):toContain("dispatch's clone setting is not a clone of hkfe/h7")
		expect(#h.Model.Calls):toBe(0)
		expect(World.call(h, "gh issue create")):toBeNil()
	end)

	it("says so on the issue when the agent cannot start", function()
		local world = World.new()
		local h, w = world.h, world.w
		h.Git:Fail("AddWorktree", { code = "h7/git_branch_exists", message = "dispatch/12 exists" })
		w:Command("/dispatch it broke")
		w:Press("enter")
		expect(w.Toasts[1]):toContain("Dispatch #12 failed: git worktree add: dispatch/12 exists")
		local comment = World.call(h, "gh issue comment 12") :: RunSpec
		expect(comment.Input):toContain("so no fix is being worked on from this dispatch")
		expect(h:Store("dispatches")["12"].state):toBe("failed")
		expect(#h.Agents.Started):toBe(0)
	end)

	it("removes the worktree and branch again when the agent does not start", function()
		local world = World.new()
		local h, w = world.h, world.w
		h.Agents:Fail({ code = "h7/agents_denied", message = "no thread there" })
		w:Command("/dispatch it broke")
		w:Press("enter")
		expect(w.Toasts[1]):toBe("Dispatch #12 failed: the agent: no thread there")
		expect(h.Git.Calls):toEqual({
			"fetch C:/src/h7 origin",
			"add C:/src/h7 dispatch/12 " .. World.WORKTREE .. " origin/staging",
			"remove C:/src/h7 " .. World.WORKTREE,
			"delete C:/src/h7 dispatch/12 force",
		})
		expect(World.call(h, "gh issue comment 12")):toBeTruthy()
		expect(h:Store("dispatches")["12"].state):toBe("failed")
	end)

	it("says what stays when the worktree cannot go after a failed start", function()
		local world = World.new()
		local h, w = world.h, world.w
		h.Agents:Fail({ code = "h7/agents_denied", message = "no thread there" })
		h.Git:Fail("RemoveWorktree", { code = "h7/git_dirty", message = "it has changes" })
		w:Command("/dispatch it broke")
		w:Press("enter")
		expect(w.Toasts[1]):toBe(
			"Dispatch #12 failed: the agent: no thread there; its worktree "
				.. World.WORKTREE
				.. " stays: it has changes"
		)
	end)

	it("keeps one dispatch per chat while it is filed", function()
		local world = World.new()
		local w = world.w
		world.gh["issue create"] = function(): RunResult
			return World.result("", 1, "HTTP 502")
		end
		w:Command("/dispatch first")
		-- An unanswered question gives way to a new /dispatch.
		w:Command("/dispatch second")
		expect(w:Front()):toContain("Enter file")
		w:Press("enter")
		expect(w.Toasts[1]):toContain("Dispatch failed: gh issue create: exit 1: HTTP 502")
	end)

	it("shows its usage without words", function()
		local world = World.new()
		world.w:Command("/dispatch")
		expect(world.w.Toasts[1]):toContain("usage: /dispatch <what went wrong>")
	end)
end)
