-- /fork on the 0.6 harness: it answers the window that ran it with a
-- reply.

local T1 = "h7://you/laptop/thread/t1"
local T2 = "h7://you/laptop/thread/t2"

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

	it("forks the thread with the name given", function()
		local h = H7Test.new()
		h:Stub("Thread", "Fork", T2)
		h:Start()
		h:Command("fork", " spike ", T1)
		expect(h:Calls("Thread")[1].Args.Title):toBe("spike")
		local reply = lastReply(h)
		expect(reply.Text):toBe("forked into a new thread: pick it in the chat list")
		expect(reply.Tone):toBe("normal")
		expect(reply.To):toBe("window")
	end)

	it("says why a fork failed", function()
		local h = H7Test.new()
		h:Stub("Thread", "Fork", H7Test.Error("h7/thread_cannot_fork", "this backend cannot fork"))
		h:Start()
		h:Command("fork", nil, T1)
		local reply = lastReply(h)
		expect(reply.Text):toBe("fork: this backend cannot fork")
		expect(reply.Tone):toBe("warn")
	end)
end)
