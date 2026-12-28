--!strict
-- The status line's arithmetic (pure). On H7 0.6 the TUI draws the status
-- line itself, so the 0.5 harness cases are gone.
local Parts = require("../src/parts")

describe("arithmetic", function()
	it("lights at least one cell above 0 and all at 100", function()
		expect(Parts.meterOn(0, 6)):toBe(0)
		expect(Parts.meterOn(1, 6)):toBe(1)
		expect(Parts.meterOn(21, 6)):toBe(1)
		expect(Parts.meterOn(50, 6)):toBe(3)
		expect(Parts.meterOn(100, 6)):toBe(6)
	end)

	it("knows the context share only with a window", function()
		expect(Parts.percent(42000, 200000)):toBe(21)
		expect(Parts.percent(300000, 200000)):toBe(100)
		expect(Parts.percent(12000, 0)):toBeNil()
	end)

	it("finds the latest batch of overlapping subagents", function()
		local batch = Parts.lastBatch({
			{ State = "done", StartedAtMs = 0, EndedAtMs = 10 },
			{ State = "done", StartedAtMs = 20, EndedAtMs = 40 },
			{ State = "failed", StartedAtMs = 30, EndedAtMs = 50 },
		})
		expect(batch):toEqual({ Done = 1, Failed = 1, EndedAtMs = 50 })
		expect(Parts.lastBatch({})):toBeNil()
	end)

	-- parity: P-STATUS-02
	it("keeps a timed part plain until its last fade, then takes it away", function()
		-- Shown for 4 s from 1000; fade_out is 240 ms.
		expect(Parts.phase(1000, 5000, 240)):toBe("shown")
		expect(Parts.phase(2000, 5000, 240)):toBe("shown")
		expect(Parts.phase(4759, 5000, 240)):toBe("shown")
		expect(Parts.phase(4760, 5000, 240)):toBe("fading")
		expect(Parts.phase(4999, 5000, 240)):toBe("fading")
		expect(Parts.phase(5000, 5000, 240)):toBe("gone")
	end)
end)
