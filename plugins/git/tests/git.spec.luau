--!strict
-- The plugin on the 0.6 harness. A spec's fake H7 has no workspaces, so
-- every Git call is refused there: these cases check what the plugin reads
-- and that a refused folder shows nothing and stops nothing.

local T1 = "h7://you/laptop/thread/t1"
local T2 = "h7://you/laptop/thread/t2"

local function created(cwd: string)
	return { { Seq = 1, Kind = "thread.created", TimeMs = 0, Json = `\{"cwd":"{cwd}"\}`, Taint = 0 } }
end

describe("git on H7", function()
	it("learns each thread's folder and asks Git about it", function()
		local h = H7Test.new()
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 1, UpdatedMs = 0 } })
		h:Stub("Threads", "Transcript", created("/work/app"))
		h:Start()
		local calls = h:Calls("Threads")
		expect(calls[1].Method):toMatch("^[Ll]ist$")
		expect(calls[2].Args.Thread):toBe(T1)
		-- Outside a workspace Git is refused: no segment, and it keeps running.
		expect(#h:Refused() >= 1):toBe(true)
		expect(h:Refused()[1].Action):toContain("git")
		expect(h:Mount("branch-h7---you-laptop-thread-t1")):toBeNil()
		expect(h:Status().Status):toBe("running")
	end)

	it("reads a new thread's folder when it is created", function()
		local h = H7Test.new()
		h:Stub("Threads", "List", {})
		h:Stub("Threads", "Transcript", created("/work/other"))
		h:Start()
		h:Emit("Threads", "Appended", { Thread = T2, Seq = 1, Kind = "thread.created", FromSeq = 0 })
		h:Advance(2000)
		local transcripts = 0
		for _, c in h:Calls("Threads") do
			if string.match(c.Method, "^[Tt]ranscript$") then
				transcripts += 1
				expect(c.Args.Thread):toBe(T2)
			end
		end
		expect(transcripts):toBe(1)
		expect(h:Status().Status):toBe("running")
	end)

	it("leaves the PR follower off by default", function()
		local h = H7Test.new()
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 1, UpdatedMs = 0 } })
		h:Stub("Threads", "Transcript", created("/work/app"))
		h:Start()
		h:Advance(120000)
		for _, r in h:Refused() do
			expect(r.Action).never:toContain("exec")
		end
		expect(#h:Calls("Exec")):toBe(0)
	end)

	it("keeps running when H7 will not run gh for the follower", function()
		local h = H7Test.new()
		h:SetSetting("follow_pr", true)
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 1, UpdatedMs = 0 } })
		h:Stub("Threads", "Transcript", created("/work/app"))
		h:Start()
		h:Advance(120000)
		local exec = 0
		for _, r in h:Refused() do
			if string.find(r.Action, "exec", 1, true) then
				exec += 1
			end
		end
		expect(exec >= 1):toBe(true)
		expect(#h:Calls("Thread")):toBe(0)
		expect(h:Status().Status):toBe("running")
	end)
end)
