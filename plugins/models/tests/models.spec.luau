--!strict

local function choice(id: string, description: string): Choice
	return { Id = id, Label = id, Description = description }
end

local CODEX: BackendInfo = {
	Id = "codex",
	Name = "Codex",
	Enabled = true,
	Experimental = true,
	Caps = {
		Steer = true,
		Fork = false,
		Resume = true,
		Effort = true,
		Plan = false,
		Mcp = true,
		Subagents = false,
		UsageLimits = false,
	},
	Modes = { choice("read-only", "Reads, changes nothing"), choice("auto", "Edits in the workspace") },
	Models = { choice("gpt-6.3", "The default"), choice("gpt-6.3-mini", "Faster") },
	Efforts = { choice("low", ""), choice("high", "") },
}

describe("a thread that changes its agent while a list is open", function()
	it("gets nothing of the old agent's", function()
		local meanwhile = "nothing changed: the thread changed agent meanwhile"
		local h = H7Test.new()
		h.Backends:Set(CODEX)
		local s = h:Session({ Cwd = "/work", Model = "sonnet" })
		local win = h:Window({ Session = s })
		h:Start()
		win:Command("/model");
		(s :: any).Backend = "codex"
		win:Press("2")
		expect(s.Model:Get()):toBe("sonnet")
		expect(win:Front()):toBe("")
		expect(win.Toasts):toEqual({ meanwhile });
		(s :: any).Backend = "claude"
		win:Command("/model")
		win:Press("2")
		expect(s.Model:Get()):toBe("opus");
		(s :: any).Backend = "codex"
		win:Press("2")
		expect(s.Effort:Get()):toBeNil();
		(s :: any).Backend = "claude"
		local mode = s.Mode:Get()
		win:Command("/mode");
		(s :: any).Backend = "codex"
		win:Press("2")
		expect(s.Mode:Get()):toBe(mode)
		expect(win.Toasts):toEqual({ meanwhile, meanwhile, meanwhile })
	end)
end)

describe("/model", function()
	-- parity: P-MODELS-01
	it("lists the models, then the efforts, each with the current one marked", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work", Model = "sonnet" })
		s:Set("Effort", "high")
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model")
		local list = win:Front()
		expect(list):toMatch("model")
		expect(list):toMatch("› 3%. sonnet Fast and capable, for everyday tasks %(current%)")
		expect(list):toMatch("  2%. opus The most capable")

		-- 2 picks opus; the effort list follows, on high.
		win:Press("2")
		expect(s.Model:Get()):toBe("opus")
		local efforts = win:Front()
		expect(efforts):toMatch("effort")
		expect(efforts):toMatch("  1%. default What the CLI picks for the model")
		expect(efforts):toMatch("› 4%. high Thinks it through %(current%)")

		-- Enter keeps the effort that is set: nothing to restart.
		win:Press("enter")
		expect(s.Effort:Get()):toBe("high")
		expect(win:Front()):toBe("")
		expect(#win.Toasts):toBe(0)
	end)

	it("applies a new effort from the next message", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model")
		expect(win:Front()):toMatch("› 1%. default The agent's own default %(current%)")
		win:Press("enter")
		expect(s.Model:Get()):toBeNil()
		expect(win:Front()):toMatch("› 1%. default What the CLI picks for the model %(current%)")
		win:Press("2")
		expect(s.Effort:Get()):toBe("low")
		expect(win.Toasts[#win.Toasts]):toBe("effort low: from your next message")
	end)

	-- parity: P-MODELS-02
	it("sets the model and the effort at once, and refuses an unknown effort", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model opus high")
		expect(s.Model:Get()):toBe("opus")
		expect(s.Effort:Get()):toBe("high")
		expect(win.Toasts[#win.Toasts]):toBe("effort high: from your next message")

		-- A full id is passed as it is.
		win:Command("/model claude-haiku-4-5")
		expect(s.Model:Get()):toBe("claude-haiku-4-5")

		win:Command("/model haiku hard")
		expect(s.Model:Get()):toBe("claude-haiku-4-5")
		expect(win.Toasts[#win.Toasts]):toBe("effort is one of default, low, medium, high, xhigh, max, not hard")

		win:Command("/model a b c")
		expect(win.Toasts[#win.Toasts]):toBe("usage: /model <model> [effort]")
	end)

	-- parity: P-MODELS-03
	it("lists Codex's models for a Codex thread", function()
		local h = H7Test.new()
		h.Backends:Set(CODEX)
		local s = h:Session({ Cwd = "/work", Backend = "codex", Model = "gpt-6.3" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model")
		local list = win:Front()
		expect(list):toMatch("  1%. default The agent's own default")
		expect(list):toMatch("› 2%. gpt%-6%.3 The default %(current%)")
		expect(list):toMatch("  3%. gpt%-6%.3%-mini Faster")
		expect(list).never:toMatch("opus")

		win:Press("3")
		expect(s.Model:Get()):toBe("gpt-6.3-mini")
		expect(win:Front()):toMatch("  3%. high Thinks it through")
	end)

	-- parity: P-MODELS-04
	it("says an agent that lists no models takes a typed one", function()
		local h = H7Test.new()
		local bare = table.clone(CODEX)
		bare.Id = "bare"
		bare.Name = "Bare"
		bare.Models = {}
		bare.Efforts = {}
		h.Backends:Set(bare)
		local s = h:Session({ Cwd = "/work", Backend = "bare" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model")
		expect(win:Front()):toBe("")
		expect(win.Toasts[#win.Toasts]):toBe("Bare lists no models: /model <name> sets one")

		win:Command("/model gpt-x")
		expect(s.Model:Get()):toBe("gpt-x")
	end)

	it("asks no effort of a backend that lists none", function()
		local h = H7Test.new()
		local plain = table.clone(CODEX)
		plain.Efforts = {}
		h.Backends:Set(plain)
		local s = h:Session({ Cwd = "/work", Backend = "codex" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/model")
		win:Press("2")
		expect(s.Model:Get()):toBe("gpt-6.3")
		expect(win:Front()):toBe("")
	end)

	it("asks for a chat first", function()
		local h = H7Test.new()
		local win = h:Window()
		h:Start()
		win:Command("/model")
		expect(win.Toasts[1]):toBe("open a chat first")
	end)
end)

describe("/mode", function()
	-- parity: P-MODELS-02
	it("sets a mode at once, any case, and lists the modes for one it does not know", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/mode plan")
		expect(s.Mode:Get()):toBe("plan")
		win:Command("/mode ACCEPTEDITS")
		expect(s.Mode:Get()):toBe("acceptEdits")

		win:Command("/mode nonsense")
		expect(s.Mode:Get()):toBe("acceptEdits")
		expect(win.Toasts[#win.Toasts]):toBe("mode is one of default, acceptEdits, plan, auto, bypassPermissions")
	end)

	it("opens the list on the current mode; a number applies", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work", Mode = "plan" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/mode")
		expect(win:Front()):toMatch("› 3%. plan Read and plan only; change nothing %(current%)")
		win:Press("5")
		expect(s.Mode:Get()):toBe("bypassPermissions")
		expect(win:Front()):toBe("")
	end)
end)
