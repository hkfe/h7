--!strict
-- The plugin on the 0.6 harness. A spec's fake H7 has no workspaces, so
-- every git and gh run is refused there: these cases check that dispatch
-- says why and stops cleanly, and that status and the usage still work.

local T1 = "h7://you/laptop/thread/t1"

local function created(cwd: string)
	return { { Seq = 1, Kind = "thread.created", TimeMs = 0, Json = `\{"cwd":"{cwd}","backend":"claude"\}`, Taint = 0 } }
end

local function world(): any
	local h = H7Test.new()
	h:Stub("Storage", "Keys", {})
	h:Stub("Threads", "List", {})
	h:Stub("Threads", "Transcript", created("/work/h7"))
	h:Start()
	return h
end

describe("dispatch on H7", function()
	it("loads quietly with nothing to clean", function()
		local h = world()
		expect(h:Mount("note-1")):toBeNil()
		expect(h:Status().Status):toBe("running")
	end)

	it("says how to use it", function()
		local h = world()
		h:Command("dispatch", "", T1)
		local note = h:Mount("note-1")
		assert(note)
		expect(note.Slot):toBe("toast")
	end)

	it("files nothing where H7 will not run git", function()
		local h = world()
		h:Command("dispatch", "the TUI froze", T1)
		local note = h:Mount("note-1")
		assert(note)
		expect(note.Slot):toBe("toast")
		local exec = 0
		for _, r in h:Refused() do
			if string.find(r.Action, "exec", 1, true) then
				exec += 1
			end
		end
		expect(exec >= 1):toBe(true)
		expect(#h:Calls("Backends")):toBe(0)
		expect(#h:Calls("Thread")):toBe(0)
		expect(h:Mount("confirm-h7---you-laptop-thread-t1")):toBeNil()
		expect(h:Status().Status):toBe("running")
	end)

	it("opens the status table", function()
		local h = world()
		h:Command("dispatch", "status", T1)
		local status = h:Mount("status")
		assert(status)
		expect(status.Slot):toBe("screen")
	end)
end)
