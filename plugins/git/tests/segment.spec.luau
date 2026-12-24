--!strict
local Segment = require("../src/segment")

-- A status with defaults; `over` replaces fields, and `clear` names fields
-- to remove (a nil in a table literal would simply be absent).
local function status(over: { [string]: any }?, clear: { string }?): GitStatus
	local s: { [string]: any } = {
		Root = "/repo",
		Branch = "main",
		Head = "3f9a2c1d0e5b7a8f9c0d1e2f3a4b5c6d7e8f9a0b",
		Detached = false,
		Upstream = "origin/main",
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		-- Files with any change, each once (the Git service counts them).
		Changed = 0,
	}
	for k, v in over or {} do
		s[k] = v
	end
	s.Dirty = s.Changed > 0
	for _, k in clear or {} do
		s[k] = nil
	end
	return (s :: any) :: GitStatus
end

local ALL = { Counts = true, AheadBehind = true }

local function text(parts: { Segment.Part }): string
	local words = {}
	for _, part in parts do
		table.insert(words, part.Text)
	end
	return table.concat(words, " ")
end

describe("parts", function()
	it("shows a clean branch alone", function()
		expect(text(Segment.parts(status(), ALL))):toBe("main")
	end)

	it("marks changes, ahead and behind", function()
		local s = status({ Branch = "feature/login", Unstaged = 2, Untracked = 1, Changed = 3, Ahead = 2, Behind = 1 })
		expect(text(Segment.parts(s, ALL))):toBe("feature/login ●3 ↑2 ↓1")
		expect(text(Segment.parts(s, { Counts = false, AheadBehind = false }))):toBe("feature/login ●")
	end)

	it("counts a partly staged file once", function()
		-- Staged and Unstaged overlap: the file is in both, and Changed
		-- counts it once.
		local s = status({ Staged = 1, Unstaged = 1, Changed = 1 })
		expect(text(Segment.parts(s, ALL))):toBe("main ●1")
		s = status({ Staged = 2, Unstaged = 2, Untracked = 1, Changed = 3 })
		expect(text(Segment.parts(s, ALL))):toBe("main ●3")
	end)

	it("names a detached head by its commit", function()
		expect(text(Segment.parts(status({ Detached = true }, { "Branch" }), ALL))):toBe("@3f9a2c1")
	end)

	it("says a rebase is under way, and conflicts", function()
		local s = status({ Operation = "rebase", Conflicted = 2 })
		expect(text(Segment.parts(s, ALL))):toBe("main rebasing !2")
	end)

	it("has nothing outside a repository", function()
		expect(#Segment.parts(nil, ALL)):toBe(0)
	end)

	it("skips ahead and behind without an upstream", function()
		expect(text(Segment.parts(status({ Ahead = 4 }, { "Upstream" }), ALL))):toBe("main")
	end)
end)

describe("the top bar", function()
	it("follows the window's thread and the repository", function()
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status({ Unstaged = 3, Changed = 3 }))
		h.Git:SetStatus("/other", status({ Root = "/other", Branch = "docs" }))
		local a = h:Session({ Cwd = "/repo" })
		local b = h:Session({ Cwd = "/other" })
		local win = h:Window({ Session = a })
		h:Start()
		expect(win:Bar("top")):toBe("main ●3")

		h.Git:SetStatus("/repo", status({ Unstaged = 3, Changed = 3, Ahead = 1 }))
		expect(win:Bar("top")):toBe("main ●3 ↑1")

		win:OpenSession(b)
		expect(win:Bar("top")):toBe("docs")
	end)

	it("hides counts when the setting is off", function()
		local h = H7Test.new()
		h:SetSetting("show_counts", false)
		h.Git:SetStatus("/repo", status({ Untracked = 5, Changed = 5 }))
		local win = h:Window({ Session = h:Session({ Cwd = "/repo" }) })
		h:Start()
		expect(win:Bar("top")):toBe("main ●")
	end)

	it("shows nothing outside a repository", function()
		local h = H7Test.new()
		local win = h:Window({ Session = h:Session({ Cwd = "/tmp/scratch" }) })
		h:Start()
		expect(win:Bar("top")):toBe("")
	end)
end)

describe("as in 0.4", function()
	it("shows the branch of the window's repository", function()
		-- parity: P-GIT-01
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status())
		local win = h:Window({ Session = h:Session({ Cwd = "/repo/src" }) })
		h:Start()
		expect(win:Bar("top")):toBe("main")
	end)

	it("shows a worktree's own branch, and a detached head by its commit", function()
		-- parity: P-GIT-02
		local h = H7Test.new()
		-- The Git service reads a worktree's `.git` file; its status names
		-- the worktree's own branch.
		h.Git:SetStatus("/repo", status())
		h.Git:SetStatus("/wt", status({ Root = "/wt", Branch = "feature/x" }))
		h.Git:SetStatus("/detached", status({ Root = "/detached", Detached = true }, { "Branch" }))
		local wt = h:Window({ Session = h:Session({ Cwd = "/wt" }) })
		local detached = h:Window({ Session = h:Session({ Cwd = "/detached" }) })
		h:Start()
		expect(wt:Bar("top")):toBe("feature/x")
		expect(detached:Bar("top")):toBe("@3f9a2c1")
	end)

	it("shows no segment outside a repository", function()
		-- parity: P-GIT-03
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status())
		local win = h:Window({ Session = h:Session({ Cwd = "/elsewhere" }) })
		h:Start()
		expect(win:Bar("top")):toBe("")
	end)

	it("updates when a turn ends on another branch", function()
		-- parity: P-GIT-04
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status())
		local s = h:Session({ Cwd = "/repo" })
		local win = h:Window({ Session = s })
		h:Start()
		h:Fire("Sessions.TurnStarted", s)
		-- Claude ran `git switch -c fix`; the Git service reads the status
		-- again when the turn ends.
		h:Fire("Sessions.TurnEnded", s, { IsError = false, CostUsd = 0, DurationMs = 1 })
		h.Git:SetStatus("/repo", status({ Branch = "fix" }))
		expect(win:Bar("top")):toBe("fix")
	end)
end)

describe("new in 0.5", function()
	it("counts changes, ahead and behind; the settings turn them off", function()
		-- parity: P-GIT-05
		local h = H7Test.new()
		h.Git:SetStatus(
			"/repo",
			status({ Staged = 2, Unstaged = 1, Untracked = 1, Changed = 3, Ahead = 2, Behind = 1 })
		)
		local win = h:Window({ Session = h:Session({ Cwd = "/repo" }) })
		h:Start()
		expect(win:Bar("top")):toBe("main ●3 ↑2 ↓1")
		h:SetSetting("show_counts", false)
		h:SetSetting("show_ahead_behind", false)
		expect(win:Bar("top")):toBe("main ●")
	end)

	it("lets a repository's own settings turn the counts off there only", function()
		local h = H7Test.new()
		h.Git:SetStatus("/repo", status({ Unstaged = 2, Changed = 2 }))
		h.Git:SetStatus("/other", status({ Root = "/other", Unstaged = 2, Changed = 2 }))
		h:SetSetting("show_counts", false, "/repo")
		local here = h:Window({ Session = h:Session({ Cwd = "/repo" }) })
		local there = h:Window({ Session = h:Session({ Cwd = "/other" }) })
		h:Start()
		expect(here:Bar("top")):toBe("main ●")
		expect(there:Bar("top")):toBe("main ●2")
	end)

	it("gives each window its own repository's branch", function()
		-- parity: P-GIT-06
		local h = H7Test.new()
		h.Git:SetStatus("/a", status({ Root = "/a", Branch = "main" }))
		h.Git:SetStatus("/b", status({ Root = "/b", Branch = "docs" }))
		local a = h:Window({ Session = h:Session({ Cwd = "/a" }) })
		local b = h:Window({ Session = h:Session({ Cwd = "/b" }) })
		h:Start()
		expect(a:Bar("top")):toBe("main")
		expect(b:Bar("top")):toBe("docs")
	end)
end)
