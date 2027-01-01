--!strict
-- The plugin on the 0.6 harness, with H7's gates. The spec gives no
-- consent to run git or gh, so every run is refused: these cases check
-- that dispatch says why and stops cleanly, and that status and the usage
-- still work.

local Provider = require("../src/provider")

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

-- The intents of one kind the plugin sent, oldest first.
local function sent(h: any, kind: string): { any }
	local out = {}
	for _, intent in h:Intents() do
		if intent.Kind == kind then
			table.insert(out, intent)
		end
	end
	return out
end

describe("a thread's agent", function()
	it("is named without the account", function()
		expect(Provider.of("claude")):toBe("claude")
		expect(Provider.of("claude.k7fm2q9x")):toBe("claude")
		expect(Provider.of("")):toBe("")
	end)
end)

describe("dispatch on H7", function()
	it("loads quietly with nothing to clean", function()
		local h = world()
		expect(#h:Intents()):toBe(0)
		expect(h:Status().Status):toBe("running")
	end)

	it("says how to use it, in the window that ran it", function()
		local h = world()
		h:Command("dispatch", "", T1)
		local note = sent(h, "notify")[1]
		assert(note)
		expect(note.Note.Text):toContain("usage: /dispatch")
		expect(note.Note.Tone):toBe("warn")
		expect(note.Note.Group):toBe("dispatch")
		expect(note.To):toBe("window")
	end)

	it("files nothing where H7 will not run git", function()
		local h = world()
		h:ExpectRefusal("h7/consent_needed", function()
			h:Command("dispatch", "the TUI froze", T1)
		end)
		local note = sent(h, "notify")[1]
		assert(note)
		expect(note.Note.Group):toBe("dispatch")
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
		local open = sent(h, "open")[1]
		assert(open)
		expect(open.View.Kind):toBe("mount")
		expect(open.View.Mount):toBe("status")
		expect(open.To):toBe("window")
	end)

	it("opens the status table again after the person closed it", function()
		local h = world()
		h:Command("dispatch", "status", T1)
		h:Close("status")
		expect(h:Mount("status")):toBeNil()
		h:Command("dispatch", "status", T1)
		expect(h:Mount("status")).never:toBeNil()
		local opens = sent(h, "open")
		expect(#opens):toBe(2)
		expect(opens[2].View.Mount):toBe("status")
	end)
end)
