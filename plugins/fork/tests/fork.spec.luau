--!strict
-- /fork on the 0.6 harness: it answers the window that ran it with a
-- reply.

local T1 = "h7://you/laptop/thread/t1"

local function lastReply(h: any): any
	local replies = h:Replies()
	return replies[#replies]
end

describe("/fork on H7", function()
	it("asks for a thread outside one", function()
		local h = H7Test.new()
		h:Start()
		expect(h:Command("fork")):toBe(true)
		local reply = lastReply(h)
		expect(reply.Text):toBe("fork: open a thread first")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
	end)

	-- The harness fakes services only at svc addresses, so a call to the
	-- thread's own address fails here. This checks the failure reply.
	it("says why a fork failed", function()
		local h = H7Test.new()
		h:Start()
		h:Command("fork", " spike ", T1)
		local reply = lastReply(h)
		expect(reply.Text):toMatch("^fork: ")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
	end)
end)
