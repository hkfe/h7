describe("scheduled jobs", function()
	local h
	beforeEach(function()
		h = H7Test.new()
		h:Start()
	end)

	-- A job every minute runs up to 6 s late (its jitter), so each step
	-- advances 70 s.
	it("wakes a lazy plugin when its job comes due and runs the handler", function()
		expect(h:Invoke("Arm", "refresh")):toBe("refresh")
		-- The reload parks the plugin: it is lazy, so it waits.
		h:Reload()
		h:Advance(70000)
		expect(h:Invoke("Runs")):toBe("refresh missed 0")
		local woken = false
		for _, line in h:Log() do
			if string.find(line, "schedule:refresh", 1, true) then
				woken = true
			end
		end
		expect(woken):toBe(true)
	end)

	it("keeps the job when the plugin stops, and drops the handler", function()
		h:Invoke("Arm", "refresh")
		h:Advance(70000)
		expect(h:Invoke("Runs")):toBe("refresh missed 0")
		h:Reload()
		expect(h:Invoke("Jobs")):toBe("refresh")
		-- The old handler went with the old VM: the job fires once, in
		-- the fresh one.
		h:Advance(70000)
		expect(h:Invoke("Runs")):toBe("refresh missed 0")
	end)

	it("refuses a job plugin.toml does not declare", function()
		expect(h:Invoke("Undeclared")):toBe("h7/schedule_undeclared")
		expect(h:Invoke("Arm", "ghost")):toBe("h7/schedule_undeclared")
	end)

	it("refuses an ask and a send from a run", function()
		h:Invoke("Arm", "asks")
		h:Advance(70000)
		expect(h:Invoke("Runs")):toBe("ask h7/schedule_no_person\nsend h7/schedule_no_person")
	end)

	it("stops a run at its deadline", function()
		h:Invoke("Arm", "slow")
		h:Advance(70000)
		expect(h:Invoke("Runs")):toBe("slow started")
		-- The deadline is 30 s after the run started.
		h:Advance(30000)
		local said = false
		for _, line in h:Log() do
			if string.find(line, "passed its 30 s deadline", 1, true) then
				said = true
			end
		end
		expect(said):toBe(true)
		-- The sleep ends past the deadline. The handler catches errors,
		-- but it was stopped, so it never goes on.
		h:Advance(30000)
		expect(string.find(h:Invoke("Runs"), "slow ended", 1, true)):toBe(nil)
	end)

	it("fires on the spec's clock only", function()
		h:Invoke("Arm", "refresh")
		h:Advance(50000)
		expect(h:Invoke("Runs")):toBe("")
		h:Advance(20000)
		expect(h:Invoke("Runs")):toBe("refresh missed 0")
	end)
end)
