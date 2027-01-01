--!strict
-- The plugin on the 0.6 harness, with H7's gates: Git reads only in a
-- workspace the spec gives, and gh runs only with the consent the spec
-- gives. Without them the call is refused, and the spec says it expects it.

local T1 = "h7://you/laptop/thread/t1"
local T2 = "h7://you/laptop/thread/t2"
local SEGMENT = "branch-h7---you-laptop-thread-t1"

local function created(cwd: string)
	return { { Seq = 1, Kind = "thread.created", TimeMs = 0, Json = `\{"cwd":"{cwd}"\}`, Taint = 0 } }
end

local CLEAN = {
	Branch = "main",
	Ahead = 0,
	Behind = 0,
	Staged = 0,
	Unstaged = 0,
	Untracked = 0,
	Conflicted = 0,
	Detached = false,
}

-- A fake H7 with one thread in /work/app, a workspace there and a clean
-- repository on main.
local function world(): any
	local h = H7Test.new()
	h:Workspace("/work", "read")
	h:Stub("Threads", "List", { { Address = T1, HeadSeq = 1, UpdatedMs = 0 } })
	h:Stub("Threads", "Transcript", created("/work/app"))
	h:Stub("Git", "Status", CLEAN)
	return h
end

describe("git on H7", function()
	it("shows the branch with read from git's basic scope", function()
		local h = world()
		h:Start()
		local calls = h:Calls("Threads")
		expect(calls[1].Method):toMatch("^[Ll]ist$")
		expect(calls[2].Args.Thread):toBe(T1)
		local git = h:Calls("Git")
		expect(#git):toBe(1)
		expect(git[1].Args.Folder):toBe("/work/app")
		-- The plugin draws on a worker thread once Git answers: let it settle.
		h:Advance(0)
		local segment = h:Mount(SEGMENT)
		assert(segment, "no segment; the plugin's log:\n" .. table.concat(h:Log(), "\n"))
		expect(segment.Slot):toBe("status")
		expect(segment.Target):toBe(T1)
		expect(segment.Nodes[2].Text):toBe("main")
		expect(h:LastRefusal()):toBeNil()
	end)

	it("shows nothing outside a workspace, and keeps running", function()
		local h = H7Test.new()
		h:Stub("Threads", "List", { { Address = T1, HeadSeq = 1, UpdatedMs = 0 } })
		h:Stub("Threads", "Transcript", created("/work/app"))
		local refused = h:ExpectRefusal("h7/no_workspace", function()
			h:Start()
		end)
		expect(refused.Tool):toBe("git:read")
		expect(#h:Calls("Git")):toBe(0)
		expect(h:Mount(SEGMENT)):toBeNil()
		expect(h:Status().Status):toBe("running")
	end)

	it("reads a new thread's folder when it is created", function()
		local h = world()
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
		expect(h:Calls("Git")[1].Args.Folder):toBe("/work/other")
		expect(h:Status().Status):toBe("running")
	end)

	it("leaves the PR follower off by default", function()
		local h = world()
		h:Start()
		h:Advance(120000)
		for _, r in h:Refused() do
			expect(r.Action).never:toContain("exec")
		end
		expect(#h:Calls("Exec")):toBe(0)
	end)

	it("keeps running when H7 will not run gh for the follower", function()
		local h = world()
		h:SetSetting("follow_pr", true)
		h:Stub("Storage", "Get", nil)
		h:Start()
		h:ExpectRefusal("h7/consent_needed", function()
			h:Advance(120000)
		end)
		local exec = 0
		for _, r in h:Refused() do
			if string.find(r.Action, "exec", 1, true) then
				exec += 1
			end
		end
		expect(exec >= 1):toBe(true)
		local last = h:LastRefusal()
		assert(last)
		expect(last.Tool):toBe("exec:run")
		expect(#h:Calls("Exec")):toBe(0)
		expect(#h:Calls("Thread")):toBe(0)
		expect(h:Status().Status):toBe("running")
	end)
end)
