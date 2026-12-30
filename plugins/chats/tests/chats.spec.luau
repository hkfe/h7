--!strict
-- /rename, /pin and /unpin on the 0.6 harness: each answers the window
-- that ran it with a reply.

local T1 = "h7://you/laptop/thread/t1"

local function lastReply(h: any): any
	local replies = h:Replies()
	return replies[#replies]
end

describe("chats on H7", function()
	it("asks for a chat outside one", function()
		local h = H7Test.new()
		h:Start()
		expect(h:Command("pin")):toBe(true)
		local reply = lastReply(h)
		expect(reply.Text):toBe("open a chat first")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
		expect(#h:Calls("Thread")):toBe(0)
	end)

	-- The harness fakes services only at svc addresses, so a call to the
	-- thread's own address fails here. These check the failure reply.
	it("says why a rename failed", function()
		local h = H7Test.new()
		h:Start()
		h:Command("rename", "  release notes  ", T1)
		local reply = lastReply(h)
		expect(reply.Text):toMatch("^rename: ")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
	end)

	it("says why a pin failed", function()
		local h = H7Test.new()
		h:Start()
		h:Command("pin", nil, T1)
		local reply = lastReply(h)
		expect(reply.Text):toMatch("^pin: ")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
	end)

	it("says why an unpin failed", function()
		local h = H7Test.new()
		h:Start()
		h:Command("unpin", nil, T1)
		local reply = lastReply(h)
		expect(reply.Text):toMatch("^unpin: ")
		expect(reply.Tone):toBe("warn")
		expect(reply.To):toBe("window")
	end)
end)
