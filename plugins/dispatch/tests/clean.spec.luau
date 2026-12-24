--!strict
-- Cleanup and /dispatch status: the worktree and branch of a dispatch
-- whose pull request is merged or closed go, unless it is dirty, has
-- unpushed commits or a thread works in it (kept and reported).

local World = require("./world.spec")

local function tree(n: number, extra: { [string]: any }?): Worktree
	local t: { [string]: any } = {
		Path = "C:/src/h7.worktrees/dispatch/" .. n,
		Branch = "dispatch/" .. n,
		Head = "abc123",
		Main = false,
		Locked = false,
		Prunable = false,
		Changed = 0,
		Dirty = false,
	}
	for k, v in extra or {} do
		t[k] = v
	end
	return t :: any
end

-- Four finished or open dispatches: 12 merged and clean, 13 dirty, 14
-- with its pull request open, 15 with two commits never pushed.
local function finished(world: World.World)
	local h = world.h
	h.Git:SetWorktrees(World.CLONE, {
		{ Path = World.CLONE, Branch = "fix/resume", Head = "abc", Main = true, Locked = false, Prunable = false },
		tree(12),
		tree(13, { Dirty = true, Changed = 1 }),
		tree(14),
		tree(15),
	})
	world.gh["pr list"] = function(args: { string }): RunResult
		local head = args[table.find(args, "--head") :: number + 1]
		if head == "dispatch/14" then
			return World.result("[{\"state\":\"OPEN\",\"headRefOid\":\"abc123\"}]")
		end
		return World.result("[{\"state\":\"MERGED\",\"headRefOid\":\"abc123\"}]")
	end
	h.Exec:Stub("git", nil, function(spec: RunSpec): RunResult
		return World.result(if spec.Cwd == "C:/src/h7.worktrees/dispatch/15" then "2\n" else "0\n")
	end)
end

describe("cleanup", function()
	-- parity: P-DISPATCH-04
	it("removes finished worktrees and their branches and reports the rest", function()
		local world = World.new()
		local h, w = world.h, world.w
		finished(world)
		w:Command("/dispatch clean")
		expect(w.Toasts):toEqual({
			"Dispatch cleanup: removed #12; kept #13 (uncommitted changes), #14 (pull request open), #15 (2 commits not in its pull request)",
		})
		expect(h.Git.Calls):toEqual({
			"remove C:/src/h7 C:/src/h7.worktrees/dispatch/12",
			"delete C:/src/h7 dispatch/12 force",
			"prune C:/src/h7",
		})
		-- Unpushed: against every head its pull requests had.
		local count = World.call(h, "git rev-list --count HEAD refs/heads/dispatch/15 --not abc123")
		expect(count):toBeTruthy()
	end)

	it("leaves a dispatch branch checked out elsewhere alone", function()
		local world = World.new()
		local h, w = world.h, world.w
		finished(world)
		-- `gh pr checkout` of a merged dispatch pull request, in your own folder.
		h.Git:SetWorktrees(World.CLONE, {
			{ Path = World.CLONE, Branch = "fix/resume", Head = "abc", Main = true, Locked = false, Prunable = false },
			tree(12, { Path = "C:/src/review-12" }),
		})
		w:Command("/dispatch clean")
		expect(w.Toasts):toEqual({ "Dispatch cleanup: no worktrees to clean" })
		expect(#h.Git.Calls):toBe(0)
	end)

	-- parity: P-DISPATCH-04
	it("keeps a worktree a thread still works in", function()
		local world = World.new()
		local h, w = world.h, world.w
		finished(world)
		local there = h:Session({ Cwd = "C:/src/h7.worktrees/dispatch/12" })
		there:Set("State", "busy")
		w:Command("/dispatch clean")
		expect(w.Toasts[1]):toContain("kept #12 (agent still running)")
		expect(#h.Git.Calls):toBe(0)
	end)

	-- parity: P-DISPATCH-04
	it("cleans up from a chat in a linked worktree, through the chat's folder", function()
		local world = World.new(false, World.LINKED)
		local h = world.h
		finished(world)
		h.Git:SetWorktrees(World.CLONE, {
			{ Path = World.CLONE, Branch = "fix/resume", Head = "abc", Main = true, Locked = false, Prunable = false },
			{ Path = World.LINKED, Branch = "docs", Head = "abc", Main = false, Locked = false, Prunable = false },
			tree(12),
		})
		h:Start()
		expect(h.Git.Calls):toEqual({
			"remove " .. World.LINKED .. " C:/src/h7.worktrees/dispatch/12",
			"delete " .. World.LINKED .. " dispatch/12 force",
			"prune " .. World.LINKED,
		})
	end)

	it("prunes a finished worktree whose folder is gone, and deletes its branch", function()
		local world = World.new()
		local h, w = world.h, world.w
		finished(world)
		h.Git:SetWorktrees(World.CLONE, {
			{ Path = World.CLONE, Branch = "fix/resume", Head = "abc", Main = true, Locked = false, Prunable = false },
			tree(12, { Prunable = true }),
		})
		h.Exec:Stub("git", nil, function(spec: RunSpec): RunResult
			-- The folder is gone: git cannot run in it.
			if spec.Cwd ~= World.CLONE then
				return World.result("", 128, "fatal: cannot change to " .. tostring(spec.Cwd))
			end
			return World.result("0\n")
		end)
		w:Command("/dispatch clean")
		expect(w.Toasts):toEqual({ "Dispatch cleanup: removed #12" })
		expect(World.call(h, "git rev-list --count refs/heads/dispatch/12 --not abc123")):toBeTruthy()
		expect(h.Git.Calls):toEqual({
			"prune C:/src/h7",
			"delete C:/src/h7 dispatch/12 force",
		})
		-- Gone for good: the next status has nothing to report.
		w:Command("/dispatch clean")
		expect(w.Toasts[2]):toBe("Dispatch cleanup: no worktrees to clean")
	end)

	it("runs when the plugin loads", function()
		local world = World.new(false)
		local h = world.h
		finished(world)
		h:Start()
		expect(h.Git.Calls[1]):toBe("remove C:/src/h7 C:/src/h7.worktrees/dispatch/12")
		-- Quietly: no toast.
		expect(#world.w.Toasts):toBe(0)
	end)

	it("leaves alone the worktrees of a clone setting of another repository", function()
		local world = World.new(false)
		local h, w = world.h, world.w
		finished(world)
		h.Git:SetWorktrees(World.CLONE, {
			{ Path = World.CLONE, Branch = "fix/resume", Head = "abc", Main = true, Locked = false, Prunable = false },
		})
		h.Git:SetStatus(
			"C:/src/other",
			World.status("C:/src/other", { Remote = "https://github.com/someone/other.git" })
		)
		h.Git:SetWorktrees("C:/src/other", {
			{ Path = "C:/src/other", Branch = "main", Head = "abc", Main = true, Locked = false, Prunable = false },
			tree(12, { Path = "C:/src/other.worktrees/dispatch/12" }),
		})
		-- A thread works in the other clone, so Git reaches it.
		h:Session({ Cwd = "C:/src/other" })
		h:SetSetting("clone", "C:/src/other")
		h:Start()
		w:Command("/dispatch clean")
		expect(w.Toasts):toEqual({ "Dispatch cleanup: no worktrees to clean" })
		expect(#h.Git.Calls):toBe(0)
	end)

	it("says when there is nothing to clean", function()
		local world = World.new()
		world.w:Command("/dispatch clean")
		expect(world.w.Toasts):toEqual({ "Dispatch cleanup: no worktrees to clean" })
	end)
end)

describe("/dispatch status", function()
	-- parity: P-DISPATCH-04
	it("cleans up, then lists the recent dispatches in a table", function()
		local world = World.new(false)
		local h, w = world.h, world.w
		h:SetStore("dispatches", 1, {
			["10"] = {
				number = 10,
				title = "Old one",
				repo = "hkfe/h7",
				state = "done",
				pr = "https://github.com/hkfe/h7/pull/20",
				at = 1,
			},
			["11"] = {
				number = 11,
				title = "Broken one",
				repo = "hkfe/h7",
				state = "failed",
				error = "no pull request was opened",
				at = 2,
			},
		})
		h:Start()
		finished(world)
		w:Command("/dispatch status")
		local front = w:Front()
		expect(front):toContain("dispatch")
		expect(front):toContain("#11  Broken one  failed: no pull request was opened")
		expect(front):toContain("#10  Old one  done: https://github.com/hkfe/h7/pull/20")
		local newer = string.find(front, "#11", 1, true) or 0
		local older = string.find(front, "#10", 1, true) or 0
		expect(newer < older):toBe(true)
		-- Only what needs a look.
		expect(front):toContain(
			"Cleanup: removed #12; kept #13 (uncommitted changes), #15 (2 commits not in its pull request)"
		)
		expect(front).never:toContain("#14")
	end)

	it("opens a running dispatch's thread on Enter", function()
		local world = World.new()
		local h, w = world.h, world.w
		w:Command("/dispatch the login button is dead")
		w:Press("enter")
		local agent = h.Agents.Threads[1]
		agent:Set("Action", "Run cargo test")
		w:Command("/dispatch status")
		expect(w:Front()):toContain("#12  Crash when resuming a chat in ~")
		expect(w:Front()):toContain("running, Run cargo test")
		w:Press("enter")
		expect(w.Actions[#w.Actions]):toBe("session " .. agent.Id)
	end)

	it("says when there are none", function()
		local world = World.new()
		world.w:Command("/dispatch status")
		expect(world.w:Front()):toContain("No dispatches yet.")
	end)
end)
