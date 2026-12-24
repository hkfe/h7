--!strict

local REPO = "/work/api"

local function status(root: string, main: string?): GitStatus
	return {
		Root = root,
		Branch = "main",
		Head = "0123456789",
		Detached = false,
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		Changed = 0,
		Dirty = false,
		MainRoot = main,
	}
end

local function tree(path: string, branch: string?, extra: { [string]: any }?): Worktree
	local t: Worktree = {
		Path = path,
		Branch = branch,
		Head = "abcdef0123",
		Main = path == REPO,
		Locked = false,
		Prunable = false,
		Changed = 0,
		Dirty = false,
		Ahead = 0,
		Behind = 0,
	}
	for k, v in extra or {} do
		(t :: any)[k] = v
	end
	return t
end

-- A repository with its main worktree and the threads' window in it.
local function world(trees: { Worktree }?)
	local h = H7Test.new()
	h.Git:SetStatus(REPO, status(REPO))
	h.Git:SetWorktrees(REPO, trees or { tree(REPO, "main") })
	local s = h:Session({ Cwd = REPO })
	local win = h:Window({ Session = s })
	h:Start()
	return h, s, win
end

local function last(win: FakeWindow): string
	return win.Toasts[#win.Toasts]
end

describe("/wt new", function()
	-- parity: P-WT-01
	it("adds a worktree beside the repo, starts a thread there with the task and opens it", function()
		local h, _, win = world()
		win:Command("/wt new feat/x \"fix the parser\"")
		expect(h.Git.Calls[#h.Git.Calls]):toBe("add " .. REPO .. " feat/x /work/api.worktrees/feat-x")
		local started = h.Agents.Started[1]
		expect(started.Cwd):toBe("/work/api.worktrees/feat-x")
		expect(started.Prompt):toBe("fix the parser")
		expect(started.Name):toBe("feat/x")
		expect(started.Model):toBeNil()
		local opened = assert(win.Session:Get())
		expect(opened.Cwd):toBe("/work/api.worktrees/feat-x")
		expect(win.Actions[#win.Actions]):toBe("session " .. opened.Id)
		expect(last(win)):toBe("worktree feat/x at /work/api.worktrees/feat-x")
	end)

	-- parity: P-WT-01
	it("puts it under the dir setting, and uses the model setting", function()
		local h, s, win = world()
		h:SetSetting("dir", "/trees")
		h:SetSetting("model", "sonnet")
		win:Command("/wt new fix-1 go")
		expect(h.Git.Calls[#h.Git.Calls]):toBe("add " .. REPO .. " fix-1 /trees/api/fix-1")
		expect(h.Agents.Started[1].Model):toBe("sonnet")
		-- A relative dir starts at the main repository.
		win:OpenSession(s)
		h:SetSetting("dir", "../wt")
		win:Command("/wt new fix-2")
		expect(h.Git.Calls[#h.Git.Calls]):toBe("add " .. REPO .. " fix-2 /work/wt/api/fix-2")
	end)

	it("without a task, adds the worktree only", function()
		local h, s, win = world()
		win:Command("/wt new feat/y")
		expect(#h.Agents.Started):toBe(0)
		expect(win.Session:Get()):toBe(s)
		expect(last(win)):toMatch("^worktree feat/y at /work/api.worktrees/feat%-y\n")
	end)

	it("says why when it cannot", function()
		local h, _, win = world()
		win:Command("/wt new ../evil")
		expect(last(win)):toMatch("^usage: /wt")
		win:Command("/wt new main")
		expect(last(win)):toMatch("main")
		expect(#h.Agents.Started):toBe(0)

		local h2 = H7Test.new()
		local away = h2:Window({ Session = h2:Session({ Cwd = "/tmp" }) })
		h2:Start()
		away:Command("/wt new feat/z")
		expect(last(away)):toBe("wt: this thread's folder is not in a git repository")
	end)
end)

describe("/wt list", function()
	-- parity: P-WT-02
	it("lists the worktrees with their state and live threads; enter opens a live one", function()
		local h, s, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/feat-x", "feat/x", { Changed = 3, Dirty = true, Ahead = 2 }),
			tree("/work/api.worktrees/old", nil, { Head = "fedcba9876" }),
		})
		local busy = h:Session({ Cwd = "/work/api.worktrees/feat-x/src" })
		win:Command("/wt")
		local shown = win:Front()
		expect(shown):toMatch("worktrees")
		expect(shown):toMatch("main %(main%)")
		expect(shown):toMatch("feat/x  ●3 ↑2%s+/work/api.worktrees/feat%-x  live")
		expect(shown):toMatch("@fedcba9")
		expect(shown):toMatchSnapshot("list")

		-- The first row (main) starts selected; down moves to feat/x.
		win:Press("down")
		win:Press("enter")
		expect(win.Session:Get()):toBe(busy)
		expect(win:Front()):toBe("")
		expect(s.Id).never:toBe(busy.Id)
	end)

	it("an ended or dormant thread is not live", function()
		local h, _, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/feat-x", "feat/x"),
		})
		local done = h:Session({ Cwd = "/work/api.worktrees/feat-x" })
		done:Set("State", "ended")
		local asleep = h:Session({ Cwd = "/work/api.worktrees/feat-x/src" })
		asleep:Set("State", "dormant")
		win:Command("/wt list")
		expect(win:Front()):toMatch("feat/x  %s*/work/api.worktrees/feat%-x  %-")
		win:Press("down")
		win:Press("enter")
		expect(last(win)):toBe("feat/x has no live thread")
	end)
end)

describe("/wt rm", function()
	-- parity: P-WT-03
	it("refuses a dirty worktree, one with a live thread, one holding another, and the main one", function()
		local h, _, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/dirty", "dirty", { Changed = 1, Dirty = true }),
			tree("/work/api.worktrees/busy", "busy"),
			tree("/work/api.worktrees/outer", "outer"),
			tree("/work/api.worktrees/outer/inner", "inner"),
		})
		h:Session({ Cwd = "/work/api.worktrees/busy" })
		win:Command("/wt rm dirty")
		expect(last(win)):toBe("dirty has uncommitted or untracked files: commit, stash or delete them first")
		win:Command("/wt rm busy")
		expect(last(win)):toBe("busy has a live thread: close it first")
		win:Command("/wt rm outer")
		expect(last(win)):toBe("outer holds the worktree /work/api.worktrees/outer/inner: remove that first")
		win:Command("/wt rm main")
		expect(last(win)):toBe("cannot remove the main worktree")
		win:Command("/wt rm nope")
		expect(last(win)):toBe("no worktree for nope")
		for _, call in h.Git.Calls do
			expect(call).never:toMatch("^remove")
		end
	end)

	-- parity: P-WT-03
	it("a thread in a nested worktree does not block the outer one, nor feat-xy feat-x", function()
		local h, _, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/outer", "outer"),
			tree("/work/api.worktrees/feat-x", "feat-x"),
			tree("/work/api.worktrees/feat-xy", "feat-xy"),
		})
		h:Session({ Cwd = "/work/api.worktrees/feat-xy" })
		win:Command("/wt rm feat-x")
		expect(last(win)):toBe("removed worktree and branch feat-x")
	end)

	-- parity: P-WT-04
	it("removes a clean worktree and its branch, or keeps the branch with the reason", function()
		local h, _, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/done", "done"),
			tree("/work/api.worktrees/wip", "wip"),
		})
		win:Command("/wt rm done")
		expect(last(win)):toBe("removed worktree and branch done")
		expect(h.Git.Calls[#h.Git.Calls - 1]):toBe("remove " .. REPO .. " /work/api.worktrees/done")
		expect(h.Git.Calls[#h.Git.Calls]):toBe("delete " .. REPO .. " done")

		h.Git:Fail("DeleteBranch", { code = "h7/git_unmerged", message = "wip is not fully merged" })
		win:Command("/wt rm wip")
		expect(last(win)):toBe("removed worktree, kept branch wip: wip is not fully merged")
	end)
end)

describe("/wt prune", function()
	it("clears git's records of worktrees that are gone", function()
		local h, _, win = world({
			tree(REPO, "main"),
			tree("/work/api.worktrees/gone", "gone", { Prunable = true }),
		})
		win:Command("/wt prune")
		expect(h.Git.Calls[#h.Git.Calls]):toBe("prune " .. REPO)
		expect(last(win)):toBe("worktree prune done")
	end)

	it("needs an open thread", function()
		local h = H7Test.new()
		local home = h:Window()
		h:Start()
		home:Command("/wt")
		expect(last(home)):toBe("wt: open a thread in a git repository first")
	end)
end)
