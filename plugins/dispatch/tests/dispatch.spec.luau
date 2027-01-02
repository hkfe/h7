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

-- A workspace at /work where dispatch may run git and gh: every run it
-- makes is answered as the clone of hkfe/h7 at /work/h7 would, and kept
-- with the folder it ran in.
local function clone_world(): (any, { { program: string, args: { string }, cwd: string? } })
	local runs = {}
	local h = H7Test.new()
	h:Workspace("/work", "write")
	h:Consent("exec:run", true)
	h:Consent("git:write", true)
	h:Consent("files:write", true)
	h:Stub("Storage", "Keys", {})
	h:Stub("Threads", "List", {})
	h:Stub("Threads", "Transcript", created("/work/h7"))
	h:Stub("Git", "Worktrees", { { Path = "/work/h7", Branch = "staging", Bare = false, Locked = false } })
	h:Stub("Git", "Status", { Staged = 0, Unstaged = 0, Untracked = 0, Ahead = 0, Behind = 0 })
	h:Stub("Backends", "Complete", { Text = "TITLE: The TUI froze\nKIND: fix\nSUMMARY: It froze." })
	h:Stub("Exec", "Run", function(args)
		local argv = args.Args or {}
		table.insert(runs, { program = args.Program, args = argv, cwd = args.Cwd })
		local line = table.concat(argv, " ")
		local out = ""
		if args.Program == "git" and line == "remote get-url origin" then
			out = "https://github.com/hkfe/h7.git\n"
		elseif args.Program == "git" and string.find(line, "@{upstream}", 1, true) then
			out = "origin/staging\n"
		elseif args.Program == "git" and line == "rev-parse HEAD" then
			out = "0123456789abcdef\n"
		elseif args.Program == "gh" and string.find(line, "default_branch", 1, true) then
			out = "staging\n"
		elseif args.Program == "gh" and string.find(line, "branches/staging", 1, true) then
			out = "staging\n"
		end
		return { Code = 0, Stdout = out, Stderr = "", Truncated = false }
	end)
	h:Start()
	return h, runs
end

describe("dispatch in a clone", function()
	it("asks to file the issue, with every run in the clone's folder", function()
		local h, runs = clone_world()
		h:Command("dispatch", "the TUI froze", T1)
		h:Advance(0)
		local card = h:Mount("confirm-h7---you-laptop-thread-t1")
		assert(card)
		expect(card.Slot):toBe("card")
		expect(#runs > 0):toBe(true)
		local gh = 0
		for _, run in runs do
			expect(run.cwd):toBe("/work/h7")
			if run.program == "gh" then
				gh += 1
			end
		end
		expect(gh >= 1):toBe(true)
		expect(h:LastRefusal()):toBeNil()
	end)

	it("says H7 would not run git in the thread's folder, not that it is no clone", function()
		local h = H7Test.new()
		h:Consent("exec:run", true)
		h:Stub("Storage", "Keys", {})
		h:Stub("Threads", "List", {})
		h:Stub("Threads", "Transcript", created("/elsewhere/h7"))
		h:Start()
		h:ExpectRefusal("h7/denied", function()
			h:Command("dispatch", "the TUI froze", T1)
			h:Advance(0)
		end)
		local notes = sent(h, "notify")
		local note = notes[#notes]
		assert(note)
		expect(note.Note.Text):toContain("H7 could not run git in /elsewhere/h7")
		expect(note.Note.Text).never:toContain("inside a clone")
	end)
end)
