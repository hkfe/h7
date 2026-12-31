describe("thread events", function()
	local h
	beforeEach(function()
		h = H7Test.new()
		h:Start()
	end)

	it("delivers the kinds it asked for, typed", function()
		expect(h:Emit("thread/t1", "created", { Backend = "claude", Cwd = "/work" })):toBe(1)
		expect(h:Emit("thread/t1", "text", { Text = "hello" })):toBe(2)
		expect(h:Emit("thread/t1", "thinking", { Text = "hmm" })):toBe(3)
		expect(h:Invoke("Seen")):toBe("2 thread.text nil claude hello")
	end)

	it("stamps the turn and the backend across a swap", function()
		h:Emit("thread/t1", "created", { Backend = "claude", Cwd = "/work" })
		h:Emit("thread/t1", "turn_started", {})
		h:Emit("thread/t1", "text", { Text = "one" })
		h:Emit("thread/t1", "turn_ended", { Status = "completed" })
		h:Emit("thread/t1", "backend_swapped", { Backend = "codex", From = "claude" })
		h:Emit("thread/t1", "turn_started", {})
		h:Emit("thread/t1", "text", { Text = "two" })
		expect(h:Invoke("Seen")):toBe(table.concat({
			"2 thread.turn_started 2 claude ",
			"3 thread.text 2 claude one",
			"4 thread.turn_ended nil claude ",
			"5 thread.backend_swapped nil codex claude>codex",
			"6 thread.turn_started 6 codex ",
			"7 thread.text 6 codex two",
		}, "\n"))
	end)

	it("keeps to one thread when asked", function()
		h:Invoke("Only", { "text" }, "thread/t2")
		h:Emit("thread/t1", "text", { Text = "not this" })
		h:Emit("thread/t2", "text", { Text = "this" })
		expect(h:Invoke("Seen")):toBe("1 thread.text nil nil this")
		expect(h:Invoke("Errors")):toBe("")
	end)
end)
