--!strict
local Offer = require("../src/offer")

local HOUR = 60 * 60 * 1000

local function codex(enabled: boolean): BackendInfo
	return {
		Id = "codex",
		Name = "Codex",
		Enabled = enabled,
		Experimental = true,
		Why = if enabled then nil else "not enabled",
		Caps = {
			Steer = true,
			Fork = false,
			Resume = true,
			Effort = true,
			Plan = true,
			Mcp = true,
			Subagents = false,
			UsageLimits = true,
		},
		Modes = {},
		Models = {},
		Efforts = {},
	}
end

-- A thread on Claude in a window, Codex on with 80% left.
local function world(off: boolean?)
	local h = H7Test.new()
	h.Backends:Set(codex(not off))
	h.Backends:SetUsage("codex", { Session = 0.1, Weekly = 0.2, Limited = false })
	local s = h:Session({ Cwd = "/work/app", Title = "fix the loader" })
	local win = h:Window({ Session = s })
	h:Start()
	return h, s, win
end

local function near(used: number): UsageLimits
	return { Session = used, Limited = false }
end

describe("the offer at a usage limit", function()
	it("comes once when it is near and once when it is reached, and a no changes nothing", function()
		local h, s, win = world()
		s:Set("Limits", near(0.89))
		expect(win:Front()):toBe("")
		s:Set("Limits", near(0.91))
		local offer = win:Front()
		expect(offer):toMatch("Claude Code has used 91%% of its 5%-hour limit")
		expect(offer):toMatch("your next message sends this conversation to OpenAI")
		expect(offer):toMatch("› Stay on Claude Code")
		expect(offer):toMatch("Switch to Codex 80%% of its limit left")
		win:Press("enter")
		expect(win:Front()):toBe("")
		expect(#s.Swaps):toBe(0)
		-- Not again for the same, in no thread.
		s:Set("Limits", near(0.95))
		local other = h:Session({ Cwd = "/work/b" })
		h:Window({ Session = other })
		other:Set("Limits", near(0.95))
		expect(win:Front()):toBe("")
		-- Reached is news.
		s:Set("Limits", { Session = 1, Limited = true, ResetsAtMs = h.Clock:Now() + HOUR })
		expect(win:Front()):toMatch("Claude Code has reached its 5%-hour limit")
		win:Press("down")
		win:Press("enter")
		expect(s.Swaps):toEqual({ "codex" })
		expect(win:Front()):toBe("")
	end)

	it("waits for the end of the turn, and for a window", function()
		local h = H7Test.new()
		h.Backends:Set(codex(true))
		local s = h:Session({ Cwd = "/work/app" })
		h:Start()
		s:Set("State", "busy")
		s:Set("Limits", near(0.92))
		local win = h:Window({ Session = s })
		s:Set("Windows", 1)
		expect(win:Front()):toBe("")
		s:Set("State", "idle")
		-- How much Codex has left is not known: offered without a figure.
		expect(win:Front()):toMatch("Switch to Codex")
		expect(win:Front()).never:toMatch("limit left")
	end)

	it("is not made if the other agent is off or used up", function()
		local _h, s, win = world(true)
		s:Set("Limits", near(0.95))
		expect(win:Front()):toBe("")
		local h2, s2, win2 = world()
		h2.Backends:SetUsage("codex", { Session = 1, Limited = true })
		s2:Set("Limits", near(0.95))
		expect(win2:Front()):toBe("")
	end)

	it("is made if the other agent cannot say what it has left", function()
		local h, s, win = world()
		h.Backends:SetUsage("codex", "signed out")
		s:Set("Limits", near(0.95))
		expect(win:Front()):toMatch("Switch to Codex")
	end)

	it("may be made again after a refusal, and says why", function()
		local _h, s, win = world()
		s:Set("Limits", near(0.95))
		win:Press("down")
		s:Set("State", "busy")
		win:Press("enter")
		expect(win.Toasts[#win.Toasts]):toBe("backend: a turn is running")
		s:Set("State", "idle")
		expect(win:Front()):toMatch("Switch to Codex")
	end)

	it("changes nothing once the limit has reset", function()
		local h, s, win = world()
		s:Set("Limits", { Session = 1, Limited = true, ResetsAtMs = h.Clock:Now() + HOUR })
		win:Press("down")
		h.Clock:Advance(2 * HOUR)
		win:Press("enter")
		expect(#s.Swaps):toBe(0)
		expect(win.Toasts[#win.Toasts]):toMatch("the limit has reset meanwhile")
	end)
end)

describe("which limit", function()
	it("is the fuller window, and the plan's when none is full", function()
		local weekly = Offer.limitOf("claude", { Session = 0.5, Weekly = 0.93, Limited = false }, 0)
		expect(weekly and weekly.window):toBe("weekly")
		local plan = Offer.limitOf("codex", { Limited = true }, 0)
		expect(plan and Offer.said(plan, "Codex")):toBe("Codex has reached its usage limit")
		expect(Offer.limitOf("claude", nil, 0)):toBeNil()
	end)

	it("counts an offer until the reset, or as long as the window lasts", function()
		local limit = Offer.limitOf("claude", { Session = 0.95, Limited = false }, 0) :: Offer.Limit
		local made = Offer.make({}, limit, 0)
		expect(Offer.wasMade(made, limit, 4 * HOUR)):toBe(true)
		expect(Offer.wasMade(made, limit, 6 * HOUR)):toBe(false)
		expect(Offer.wasMade(Offer.forget(made, limit), limit, 0)):toBe(false)
	end)
end)
