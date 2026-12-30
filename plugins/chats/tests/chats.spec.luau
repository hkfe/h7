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

	it("renames the chat and says so", function()
		local h = H7Test.new()
		h:Stub("Thread", "Rename", {})
		h:Start()
		h:Command("rename", "  release notes  ", T1)
		expect(h:Calls("Thread")[1].Args.Title):toBe("release notes")
		local reply = lastReply(h)
		expect(reply.Text):toBe("renamed to release notes")
		expect(reply.Tone):toBe("normal")
		expect(reply.To):toBe("window")
	end)

	it("says why a pin failed", function()
		local h = H7Test.new()
		h:Stub("Thread", "Pin", H7Test.Error("h7/thread_closed", "the thread is closed"))
		h:Start()
		h:Command("unpin", nil, T1)
		local reply = lastReply(h)
		expect(reply.Text):toBe("unpin: the thread is closed")
		expect(reply.Tone):toBe("warn")
	end)

	it("pins the chat", function()
		local h = H7Test.new()
		h:Stub("Thread", "Pin", {})
		h:Start()
		h:Command("pin", nil, T1)
		expect(h:Calls("Thread")[1].Args.Pinned):toBe(true)
		expect(lastReply(h).Text):toBe("pinned")
	end)
end)
