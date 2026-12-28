--!strict
-- The subagent cards' formatting (pure). On H7 0.6 the TUI draws the cards
-- itself, so the 0.5 harness specs of the plugin are gone.
local Format = require("../src/format")

describe("formatting", function()
	it("counts tools and tokens", function()
		expect(Format.counts(14, 8200)):toBe("14 tools · 8.2k tokens")
		expect(Format.counts(1, 950)):toBe("1 tool · 950 tokens")
		expect(Format.counts(3, 1250000)):toBe("3 tools · 1.3M tokens")
	end)

	it("counts finished todos", function()
		local done, all = Format.progress({
			{ Content = "a", Status = "completed" },
			{ Content = "b", Status = "in_progress" },
			{ Content = "c", Status = "pending" },
		} :: any)
		expect(done):toBe(1)
		expect(all):toBe(3)
	end)

	it("shows a clock", function()
		expect(Format.clock(220000)):toBe("3:40")
		expect(Format.clock(-5)):toBe("0:00")
	end)
end)
