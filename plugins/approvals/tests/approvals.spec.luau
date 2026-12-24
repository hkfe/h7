--!strict
-- The narrower as H7 asks it: h:Approve fills the call's Kind and Subjects
-- from its Name and Input, as core does.

local ALL = { "session", "folder", "global" }

local function call(name: string, input: any, offer: { string }?): ApprovalRequest
	return ({ Id = "r1", Tool = { Name = name, Input = input }, Offer = offer or ALL } :: any) :: ApprovalRequest
end

local function lists(deny: { string }?, ask: { string }?): H7TestHarness
	local h = H7Test.new()
	if deny then
		h:SetSetting("deny", deny)
	end
	if ask then
		h:SetSetting("ask", ask)
	end
	h:Start()
	return h
end

describe("deny", function()
	it("refuses a matching command, also inside a compound one", function()
		-- parity: P-APPROVALS-01
		local h = lists({ "Bash(rm -rf *)" })
		local v = h:Approve(call("Bash", { command = "rm -rf build" }))
		expect(v):toEqual({ Verdict = "deny", Reason = "matches Bash(rm -rf *)" })
		v = h:Approve(call("Bash", { command = "a && rm -rf b" }))
		expect(v):toEqual({ Verdict = "deny", Reason = "matches Bash(rm -rf *)" })
		expect(h:Approve(call("Bash", { command = "rm build" }))):toBeNil()
	end)

	it("refuses a file by its path; **/ also matches no folder", function()
		local h = lists({ "Write(**/.env)", "Edit(**/.env)" })
		local v = h:Approve(call("Write", { file_path = "/repo/app/.env" }))
		expect(v):toEqual({ Verdict = "deny", Reason = "matches Write(**/.env)" })
		v = h:Approve(call("Edit", { file_path = ".env" }))
		expect(v and v.Verdict):toBe("deny")
		expect(h:Approve(call("Write", { file_path = "/repo/app/.envrc" }))):toBeNil()
	end)

	it("matches every call of a bare tool name", function()
		local h = lists({ "NotebookEdit" })
		local v = h:Approve(call("NotebookEdit", { notebook_path = "a.ipynb" }))
		expect(v and v.Verdict):toBe("deny")
		expect(h:Approve(call("Read", { file_path = "a.ipynb" }))):toBeNil()
	end)

	it("wins over ask", function()
		local h = lists({ "Bash(git push --force*)" }, { "Bash(git push*)" })
		local v = h:Approve(call("Bash", { command = "git push --force" }))
		expect(v and v.Verdict):toBe("deny")
	end)
end)

describe("ask", function()
	it("turns a call a kept rule would allow into a card", function()
		-- parity: P-APPROVALS-02
		-- Core shows the card for Ask even when the user's rule covers the
		-- call (h7-core gate::compose); the plugin only has to say Ask.
		local h = lists(nil, { "Bash(git push*)", "WebFetch(*.internal)" })
		expect(h:Approve(call("Bash", { command = "git push origin main" }))):toEqual({ Verdict = "ask" })
		expect(h:Approve(call("Bash", { command = "cargo test && git push" }))):toEqual({ Verdict = "ask" })
		expect(h:Approve(call("Bash", { command = "git status" }))):toBeNil()
		local url = "https://user@wiki.corp.internal:8443/page"
		expect(h:Approve(call("WebFetch", { url = url }))):toEqual({ Verdict = "ask" })
		expect(h:Approve(call("WebFetch", { url = "https://docs.rs/serde" }))):toBeNil()
	end)
end)

describe("a Codex file change", function()
	local function change(paths: { string }, cwd: string?): ApprovalRequest
		local changes = {}
		for _, path in paths do
			table.insert(changes, { path = path, kind = { type = "update" } })
		end
		return (
			{
				Id = "r1",
				Session = { Id = "s1", Cwd = cwd },
				Tool = { Name = "Patch", Input = { changes = changes } },
				Offer = ALL,
			} :: any
		) :: ApprovalRequest
	end

	it("is denied or asked about by file patterns, from the thread's folder too", function()
		local h = lists({ "Edit(/repo/secrets/*)" }, { "Write(**/Cargo.toml)" })
		expect(h:Approve(change({ "secrets/key" }, "/repo"))):toEqual({
			Verdict = "deny",
			Reason = "matches Edit(/repo/secrets/*)",
		})
		expect(h:Approve(change({ "src/main.rs", "Cargo.toml" }, "/repo"))):toEqual({ Verdict = "ask" })
		expect(h:Approve(change({ "notes" }, "/repo"))):toBeNil()
	end)

	it("whose files are not known is asked about", function()
		local h = lists({ "Edit(**/.env)" })
		expect(h:Approve(change({}, "/repo"))):toEqual({ Verdict = "ask" })
		-- Without a file pattern it passes.
		h = lists({ "Bash(rm -rf *)" })
		expect(h:Approve(change({}, "/repo"))):toBeNil()
	end)
end)

describe("offer_scopes", function()
	it("offers only the scopes it lists", function()
		-- parity: P-APPROVALS-03
		local h = H7Test.new()
		h:SetSetting("offer_scopes", { "session" })
		h:Start()
		expect(h:Approve(call("Bash", { command = "cargo test" }))):toEqual({ Offer = { "session" } })
		-- Only of what H7 offers: it never adds a scope.
		expect(h:Approve(call("Bash", { command = "cargo test" }, { "folder" }))):toEqual({ Offer = {} })
	end)

	it("goes with an ask", function()
		local h = H7Test.new()
		h:SetSetting("ask", { "Bash(git push*)" })
		h:SetSetting("offer_scopes", { "session", "global" })
		h:Start()
		local v = h:Approve(call("Bash", { command = "git push" }))
		expect(v):toEqual({ Verdict = "ask", Offer = { "session", "global" } })
	end)

	it("set to [] takes the offer away", function()
		local h = H7Test.new()
		h:SetSetting("offer_scopes", {})
		h:Start()
		expect(h:Narrowing()):toBe(true)
		expect(h:Approve(call("Read", { file_path = "a" }))):toEqual({ Offer = {} })
	end)
end)

describe("with nothing set", function()
	it("registers no narrower, so approvals never wait for it", function()
		-- parity: P-APPROVALS-04
		local h = H7Test.new()
		h:Start()
		expect(h:Narrowing()):toBe(false)
		expect(h:Approve(call("Bash", { command = "rm -rf /" }))):toBeNil()
	end)

	it("narrows from the moment a list is set, and stops when it is emptied", function()
		local h = H7Test.new()
		h:Start()
		h:SetSetting("deny", { "Bash(rm -rf *)" })
		expect(h:Narrowing()):toBe(true)
		local v = h:Approve(call("Bash", { command = "rm -rf /" }))
		expect(v and v.Verdict):toBe("deny")
		h:SetSetting("deny", {})
		expect(h:Narrowing()):toBe(false)
	end)
end)

describe("a narrower that fails", function()
	it("counts as ask", function()
		-- parity: P-APPROVALS-05
		-- A subject that is not text (core never sends one, and H7 refuses a
		-- deny item that is not text before the plugin sees it): the
		-- narrower raises on it, and H7 asks.
		local h = lists({ "Bash(rm *)" })
		local req: any = call("Bash", { command = "ls" })
		req.Tool.Subjects = { {} }
		expect(h:Approve(req)):toEqual({ Verdict = "ask" })
	end)

	it("counts as ask when it overruns", function()
		-- parity: P-APPROVALS-05
		local patterns = {}
		for i = 1, 4000 do
			patterns[i] = "Bash(*a*a*a*a*a*a*a*a*b" .. i .. ")"
		end
		local h = lists(patterns)
		local v = h:Approve(call("Bash", { command = string.rep("a", 1000) }))
		expect(v):toEqual({ Verdict = "ask" })
	end)
end)

describe("the gutter", function()
	local function tool(id: string, name: string, command: string): ToolCall
		return (
			{
				Id = id,
				Name = name,
				Kind = "execute",
				Verb = "Run",
				Target = command,
				Subjects = { command },
				Input = { command = command },
				AtMs = 0,
			} :: any
		) :: ToolCall
	end
	local function asked(id: string, command: string): ApprovalRequest
		return (
			{ Id = "r-" .. id, Tool = { Id = id, Name = "Bash", Input = { command = command } }, Offer = ALL } :: any
		) :: ApprovalRequest
	end

	it("marks the rows it turned into Ask or Deny, and Enter says which pattern matched", function()
		local h = H7Test.new()
		h:SetSetting("deny", { "Bash(rm -rf *)" })
		h:SetSetting("ask", { "Bash(git push*)" })
		local s = h:Session({ Cwd = "/repo" })
		local win = h:Window({ Session = s })
		h:Start()
		h:Fire("Sessions.ToolCalled", s, tool("t1", "Bash", "rm -rf build"))
		h:Fire("Sessions.ToolCalled", s, tool("t2", "Bash", "git push"))
		h:Fire("Sessions.ToolCalled", s, tool("t3", "Bash", "ls"))
		expect(win:Transcript()):toBe("Run rm -rf build\nRun git push\nRun ls")

		expect(h:Approve(asked("t1", "rm -rf build"))):toEqual({ Verdict = "deny", Reason = "matches Bash(rm -rf *)" })
		expect(h:Approve(asked("t2", "git push"))):toEqual({ Verdict = "ask" })
		expect(h:Approve(asked("t3", "ls"))):toBeNil()
		expect(win:Transcript()):toBe("! Run rm -rf build\n! Run git push\nRun ls")

		win:FocusRow("t1")
		win:Press("enter")
		expect(win.Toasts[#win.Toasts]):toBe("approvals: refused, matches Bash(rm -rf *)")
		win:FocusRow("t2")
		win:Press("enter")
		expect(win.Toasts[#win.Toasts]):toBe("approvals: asked, matches Bash(git push*)")
	end)
end)
