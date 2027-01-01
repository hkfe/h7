--!strict
-- Which usage limit the offer is about (pure). On H7 0.6 the TUI swaps
-- backends itself, so the 0.5 harness cases are gone.
local Offer = require("../src/offer")

local HOUR = 60 * 60 * 1000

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
