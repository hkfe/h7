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
		Dirty = false,
	}
	for k, v in over or {} do
		s[k] = v
	end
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
		local s = status({ Branch = "feature/login", Unstaged = 2, Untracked = 1, Ahead = 2, Behind = 1 })
		expect(text(Segment.parts(s, ALL))):toBe("feature/login ●3 ↑2 ↓1")
		expect(text(Segment.parts(s, { Counts = false, AheadBehind = false }))):toBe("feature/login ●")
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
		h.Git:SetStatus("/repo", status({ Unstaged = 3 }))
		h.Git:SetStatus("/other", status({ Root = "/other", Branch = "docs" }))
		local a = h:Session({ Cwd = "/repo" })
		local b = h:Session({ Cwd = "/other" })
		local win = h:Window({ Session = a })
		h:Start()
		expect(win:Bar("top")):toBe("main ●3")

		h.Git:SetStatus("/repo", status({ Unstaged = 3, Ahead = 1 }))
		expect(win:Bar("top")):toBe("main ●3 ↑1")

		win:OpenSession(b)
		expect(win:Bar("top")):toBe("docs")
	end)

	it("hides counts when the setting is off", function()
		local h = H7Test.new()
		h:SetSetting("show_counts", false)
		h.Git:SetStatus("/repo", status({ Untracked = 5 }))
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
