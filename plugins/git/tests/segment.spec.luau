--!strict
local Segment = require("../src/segment")

local function status(over: { [string]: any }?): Segment.Status
	local s: { [string]: any } = {
		Branch = "main",
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		Detached = false,
	}
	for k, v in over or {} do
		s[k] = v
	end
	return (s :: any) :: Segment.Status
end

local ALL = { Counts = true, AheadBehind = true }

local function text(parts: { Segment.Part }): string
	local words = {}
	for _, p in parts do
		table.insert(words, p.Text)
	end
	return table.concat(words, " ")
end

describe("Segment.parts", function()
	it("is empty outside a repository", function()
		expect(#Segment.parts(nil, ALL)):toBe(0)
	end)

	it("shows a clean branch alone", function()
		expect(text(Segment.parts(status(), ALL))):toBe("main")
	end)

	it("counts changed files and commits to push and pull", function()
		local parts = Segment.parts(status({ Unstaged = 2, Untracked = 1, Ahead = 2, Behind = 1 }), ALL)
		expect(text(parts)):toBe("main ●3 ↑2 ↓1")
		expect(parts[2].Tone):toBe("accent")
		expect(parts[4].Tone):toBe("warn")
	end)

	it("drops the counts and ahead/behind when the settings are off", function()
		local parts = Segment.parts(status({ Staged = 1, Ahead = 2 }), { Counts = false, AheadBehind = false })
		expect(text(parts)):toBe("main ●")
	end)

	it("names a detached head and its conflicts", function()
		local parts = Segment.parts(status({ Detached = true, Branch = nil, Conflicted = 2 }), ALL)
		expect(text(parts)):toBe("detached !2")
		expect(parts[2].Tone):toBe("error")
	end)
end)

describe("Segment.id", function()
	it("is one address segment", function()
		expect(Segment.id("h7://you/laptop/thread/t1")):toBe("branch-h7---you-laptop-thread-t1")
	end)
end)
