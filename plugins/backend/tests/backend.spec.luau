--!strict

local NONE: Caps = {
	Steer = false,
	Fork = false,
	Resume = true,
	Effort = false,
	Plan = false,
	Mcp = false,
	Subagents = false,
	UsageLimits = false,
}

local function agent(id: string, name: string, enabled: boolean, why: string?, experimental: boolean?): BackendInfo
	return {
		Id = id,
		Name = name,
		Enabled = enabled,
		Experimental = experimental or false,
		Why = why,
		Caps = NONE,
		Modes = {},
		Models = {},
		Efforts = {},
	}
end

-- Claude Code (from the harness), Codex on, Gemini off.
local function world(spec: FakeSessionSpec?)
	local h = H7Test.new()
	h.Backends:Set(agent("codex", "Codex", true, nil, true))
	h.Backends:Set(agent("gemini", "Gemini CLI", false, "not installed"))
	local s = h:Session(spec or { Cwd = "/work/app", Title = "fix the loader" })
	local win = h:Window({ Session = s })
	h:Start()
	return h, s, win
end

local function last(win: FakeWindow): string?
	return win.Toasts[#win.Toasts]
end

describe("/backend <id> --new", function()
	-- parity: P-BACKEND-01
	it("opens a new thread on that agent in this folder and shows it; this one stays", function()
		local _h, s, win = world()
		win:Command("/backend codex --new")
		local shown = win.Session:Get() :: Session
		expect(shown).never:toBe(s)
		expect(win.Actions):toEqual({ "switch " .. s.Id .. " codex " .. shown.Id })
		expect(shown.Backend):toBe("codex")
		expect(shown.Cwd):toBe("/work/app")
		expect(shown.Name:Get()):toBe("fix the loader · Codex")
		expect(last(win)):toBe("now on Codex; the Claude Code chat stays in the thread list")
	end)

	it("says the old agent keeps working when a turn is running", function()
		local _h, s, win = world()
		s:Set("State", "busy")
		win:Command("/backend codex --new")
		expect(#win.Actions):toBe(1)
		expect(last(win)):toBe("Claude Code keeps working in the background; that chat stays in the thread list")
		-- A turn waiting on an approval is still running.
		local _h2, s2, win2 = world()
		s2:Set("State", "waiting")
		win2:Command("/backend codex --new")
		expect(last(win2)):toBe("Claude Code keeps working in the background; that chat stays in the thread list")
	end)

	it("finds the agent by name too, ignoring case and spaces", function()
		local _h, _s, win = world()
		win:Command("/backend --new   CODEX  ")
		expect(#win.Actions):toBe(1)
		local _h2, _s2, win2 = world()
		win2:Command("/backend Claude Code --new")
		expect(#win2.Actions):toBe(0)
		expect(last(win2)):toBe("already on Claude Code")
	end)

	it("names the thread after its folder when it has no title", function()
		local _h, _s, win = world({ Cwd = "C:\\work\\shop\\" })
		win:Command("/backend codex --new")
		local shown = win.Session:Get() :: Session
		expect(shown.Name:Get()):toBe("shop · Codex")
	end)

	it("drops the agent an earlier switch put on the end of the title", function()
		local _h, _s, win = world({ Cwd = "/work/app", Backend = "codex", Title = "fix the loader · Codex" })
		win:Command("/backend claude --new")
		local shown = win.Session:Get() :: Session
		expect(shown.Backend):toBe("claude")
		expect(shown.Name:Get()):toBe("fix the loader · Claude Code")
		expect(last(win)):toBe("now on Claude Code; the Codex chat stays in the thread list")
	end)

	-- parity: P-BACKEND-02
	it("starts nothing for the agent the thread is on, one turned off, or one it does not know", function()
		local _h, s, win = world()
		win:Command("/backend claude --new")
		expect(last(win)):toBe("already on Claude Code")
		win:Command("/backend gemini --new")
		expect(last(win)):toBe("Gemini CLI is off: not installed")
		win:Command("/backend nope --new")
		expect(last(win)):toBe("backend: unknown 'nope'; one of claude, codex, gemini")
		expect(#win.Actions):toBe(0)
		expect(win.Session:Get()):toBe(s)
	end)

	it("says why when H7 cannot start the thread", function()
		local h, s, win = world()
		-- Listed as on when the command read the list, off by the switch.
		h.Backends:Set(agent("opencode", "opencode", true))
		local open = h.Backends :: any
		local real = win.SwitchBackend;
		(win :: any).SwitchBackend = function(self, session, backend, opts)
			open:Set(agent("opencode", "opencode", false, "misconfigured"))
			return real(self, session, backend, opts)
		end
		win:Command("/backend opencode --new")
		expect(last(win)):toBe("backend: Backend 'opencode' is disabled or misconfigured")
		expect(#win.Actions):toBe(0)
		expect(win.Session:Get()):toBe(s)
	end)

	it("needs a thread", function()
		local h = H7Test.new()
		local win = h:Window()
		h:Start()
		win:Command("/backend codex --new")
		expect(last(win)):toBe("backend: open a thread first")
		expect(#win.Actions):toBe(0)
	end)
end)

describe("/backend <id>", function()
	it("changes the agent of this thread, and leaves the telling to H7", function()
		local _h, s, win = world()
		win:Command("/backend codex")
		expect(s.Swaps):toEqual({ "codex" })
		expect(s.Backend):toBe("codex")
		expect(win.Session:Get()):toBe(s)
		expect(#win.Actions):toBe(0)
		expect(#win.Toasts):toBe(0)
		-- And back, by name.
		win:Command("/backend claude code")
		expect(s.Swaps):toEqual({ "codex", "claude" })
	end)

	it("says why H7 refused, and changes nothing", function()
		local _h, s, win = world()
		s:Set("State", "busy")
		win:Command("/backend codex")
		expect(last(win)):toBe("backend: a turn is running")
		expect(s.Backend):toBe("claude")
		expect(#s.Swaps):toBe(0)
	end)

	it("points to --new for an agent that cannot take over a thread", function()
		local h, s, win = world()
		h.Backends:Set(agent("opencode", "opencode", true))
		win:Command("/backend opencode")
		expect(last(win)):toBe(
			"backend: opencode cannot take over a thread, only Claude Code and Codex can. /backend opencode --new opens a new, empty thread"
		)
		expect(#s.Swaps):toBe(0)
		expect(#win.Actions):toBe(0)
	end)

	it("changes nothing for the agent the thread is on, one turned off, or one it does not know", function()
		local _h, s, win = world()
		win:Command("/backend claude")
		expect(last(win)):toBe("already on Claude Code")
		win:Command("/backend gemini")
		expect(last(win)):toBe("Gemini CLI is off: not installed")
		win:Command("/backend nope")
		expect(last(win)):toBe("backend: unknown 'nope'; one of claude, codex, gemini")
		win:Command("/backend codex --now")
		expect(last(win)):toMatch("^backend: unknown flag '%-%-now'")
		expect(#s.Swaps):toBe(0)
	end)
end)

describe("/backend", function()
	-- parity: P-BACKEND-03
	it("lists the agents, the current one marked and those off saying why", function()
		local _h, _s, win = world()
		win:Command("/backend")
		local list = win:Front()
		expect(list):toMatch("coding agent")
		expect(list):toMatch("› 1%. Claude Code %(current%)")
		expect(list):toMatch("  2%. Codex takes over this thread, conversation and all; experimental")
		expect(list):toMatch("  3%. Gemini CLI off: not installed")
		expect(#win.Actions):toBe(0)
	end)

	it("switches to the one chosen with the arrows and enter", function()
		local _h, s, win = world()
		win:Command("/backend")
		win:Press("down")
		win:Press("enter")
		expect(win:Front()):toBe("")
		expect(s.Swaps):toEqual({ "codex" })
		expect(win.Session:Get()):toBe(s)
		expect(#win.Actions):toBe(0)
	end)

	it("switches to the one chosen by its number", function()
		local _h, _s, win = world()
		win:Command("/backend")
		win:Press("3")
		expect(win:Front()):toBe("")
		expect(last(win)):toBe("Gemini CLI is off: not installed")
		expect(#win.Actions):toBe(0)
	end)

	it("does nothing on esc", function()
		local _h, s, win = world()
		win:Command("/backend")
		win:Press("esc")
		expect(win:Front()):toBe("")
		expect(#win.Actions):toBe(0)
		expect(#win.Toasts):toBe(0)
		expect(win.Session:Get()):toBe(s)
	end)

	it("with --new, opens a new thread on the one chosen", function()
		local _h, s, win = world()
		win:Command("/backend --new")
		local list = win:Front()
		expect(list):toMatch("coding agent for a new thread")
		expect(list):toMatch("  2%. Codex opens a new, empty thread; experimental")
		win:Press("2")
		local shown = win.Session:Get() :: Session
		expect(win.Actions):toEqual({ "switch " .. s.Id .. " codex " .. shown.Id })
		expect(#s.Swaps):toBe(0)
	end)

	it("opens a new thread on an agent that cannot take this one over, as the list says", function()
		local h, s, win = world()
		h.Backends:Set(agent("opencode", "opencode", true))
		win:Command("/backend")
		expect(win:Front()):toMatch("%d%. opencode opens a new, empty thread")
		win:Press("4")
		expect(#win.Actions):toBe(1)
		expect(#s.Swaps):toBe(0)
	end)
end)
