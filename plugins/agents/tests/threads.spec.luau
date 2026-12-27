--!strict
-- The threads list (ctrl+b).

-- The front float's lines, without its border; the padding that lines up
-- the columns is squeezed to the two spaces between them.
local function lines(text: string): { string }
	local out = {}
	for _, line in string.split(text, "\n") do
		local inner = string.match(line, "^│ (.-)%s*│$")
		if inner then
			table.insert(out, (string.gsub(inner, "(%S)%s%s+", "%1  ")))
		end
	end
	return out
end

-- The line that has `part`, and its index.
local function find(list: { string }, part: string): (string?, number?)
	for i, line in list do
		if string.find(line, part, 1, true) then
			return line, i
		end
	end
	return nil, nil
end

-- The selected row: "▶ " leads it.
local function selected(list: { string }): string?
	for _, line in list do
		if string.sub(line, 1, 4) == "▶ " then
			return line
		end
	end
	return nil
end

describe("the threads list", function()
	local h: H7TestHarness

	beforeEach(function()
		h = H7Test.new()
	end)

	-- parity: P-AGENTS-01
	it("opens on the thread that needs you, in the list's order", function()
		local here = h:Session({
			Cwd = "/w/h7",
			Title = "fix the parser",
			State = "busy",
			Action = "Bash cargo test",
			SinceMs = 3000,
			Windows = 1,
		})
		h:Session({ Cwd = "/w/api", Title = "api docs", State = "waiting", SinceMs = 5000 })
		h:Session({
			Cwd = "/w/docs",
			Title = "release notes",
			State = "waiting",
			Asks = "Bash rm -rf build",
			SinceMs = 1000,
		})
		h:Session({ Cwd = "/w/web", Title = "watched", State = "waiting", SinceMs = 500, Windows = 1 })
		h:Session({ Cwd = "/w/old", Title = "old chat", State = "dormant", SinceMs = 9000 })
		h:Session({ Cwd = "/w/cli", Title = "refactor", State = "idle", SinceMs = 2000 })
		h:Session({ Cwd = "/w/cli", Title = "newest", State = "idle", SinceMs = 8000 })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()

		win:Press("ctrl+b")
		local list = lines(win:Front())
		local order: { number } = {}
		for _, title in { "fix the parser", "release notes", "api docs", "newest", "refactor", "watched", "old chat" } do
			local _, i = find(list, title)
			assert(i, title)
			table.insert(order, i)
		end
		for i = 2, #order do
			expect(order[i] > order[i - 1]):toBe(true)
		end
		expect(find(list, "fix the parser")):toContain("▶ ⠋ fix the parser  here  Bash cargo test")
		expect(find(list, "release notes")):toContain("◆ release notes  docs  asks: Bash rm -rf build")
		expect(find(list, "api docs")):toContain("waiting on you")
		expect(find(list, "watched")):toContain("1 window")
		expect(find(list, "old chat")):toMatch("%(dim%)$")
		expect(selected(list)):toContain("release notes")
	end)

	it("says which agent a thread runs on, and nothing for Claude Code", function()
		local function agent(id: string, name: string)
			h.Backends:Set({
				Id = id,
				Name = name,
				Enabled = true,
				Experimental = false,
				Caps = {
					Steer = false,
					Fork = false,
					Resume = true,
					Effort = false,
					Plan = false,
					Mcp = false,
					Subagents = false,
					UsageLimits = false,
				},
				Modes = {},
				Models = {},
				Efforts = {},
			})
		end
		agent("codex", "Codex")
		agent("mine", "My very own coding agent")
		h:Session({ Cwd = "/w/h7", Title = "on claude", SinceMs = 5 })
		h:Session({ Cwd = "/w/h7", Title = "on codex", Backend = "codex", SinceMs = 4 })
		h:Session({
			Cwd = "/w/h7",
			Title = "asking",
			Backend = "codex",
			State = "waiting",
			Asks = "Bash ls",
			SinceMs = 3,
		})
		h:Session({ Cwd = "/w/h7", Title = "on mine", Backend = "mine", SinceMs = 2 })
		h:Session({ Cwd = "/w/h7", Title = "asleep", Backend = "codex", State = "dormant", SinceMs = 1 })
		local win = h:Window({ Columns = 120 })
		h:Start()
		win:Press("ctrl+b")
		local list = lines(win:Front())
		expect(find(list, "on claude")):toContain("on claude  h7  idle")
		expect(find(list, "on codex")):toContain("on codex  h7  Codex · idle")
		expect(find(list, "asking")):toContain("asking  h7  Codex · asks: Bash ls")
		expect(find(list, "on mine")):toContain("on mine  h7  My very own cod… · idle")
		expect(find(list, "asleep")):toContain("asleep  h7  Codex")
	end)

	it("opens on the thread after this one when nobody needs you", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", SinceMs = 1, Windows = 1 })
		h:Session({ Cwd = "/w/a", Title = "older", SinceMs = 2 })
		h:Session({ Cwd = "/w/b", Title = "newer", SinceMs = 3 })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		expect(selected(lines(win:Front()))):toContain("newer")
	end)

	it("says so when there are no threads", function()
		local win = h:Window({ Columns = 120 })
		h:Start()
		win:Press("ctrl+b")
		expect(win:Front()):toContain("no threads yet: ctrl+r opens a chat")
	end)

	it("names a background thread by its name, and shows its claude ended", function()
		h:Session({
			Cwd = "/w/h7",
			State = "ended",
			Background = { By = "dispatch", Name = "dispatch #12", StartedAtMs = 0 },
		})
		local win = h:Window({ Columns = 120 })
		h:Start()
		win:Press("ctrl+b")
		expect(win:Front()):toContain("× dispatch #12  h7  its claude ended")
	end)

	-- parity: P-AGENTS-02
	it("goes to a thread on enter", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", Windows = 1 })
		local other = h:Session({ Cwd = "/w/docs", Title = "docs", State = "waiting" })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		win:Press("enter")
		expect(win.Actions[1]):toBe("session " .. other.Id)
		expect(win:Front()):toBe("")
	end)

	-- parity: P-AGENTS-02
	it("opens a subagent, with esc coming back to the list", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", State = "busy", Windows = 1 })
		local agent = here:AddAgent({ Id = "toolu_1", Name = "audit hub.rs" })
		agent:Set("Action", "Read src/hub.rs")
		h:Session({ Cwd = "/w/docs", Title = "docs" })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		local list = lines(win:Front())
		expect(find(list, "audit hub.rs")):toContain("  ⠋ audit hub.rs  Read src/hub.rs")
		expect(selected(list)):toContain("docs")
		win:Press("up")
		expect(selected(lines(win:Front()))):toContain("audit hub.rs")
		win:Press("enter")
		expect(win.Actions[1]):toBe("agent " .. here.Id .. " toolu_1 back agents.threads")
		expect(win:Front()):toBe("")
	end)

	-- parity: P-AGENTS-02
	it("folds finished subagents into one row that enter unfolds", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", State = "busy", Windows = 1 })
		for i, name in { "one", "two", "three" } do
			local agent = here:AddAgent({ Id = "toolu_" .. i, Name = name })
			agent:Set("Result", "did " .. name)
			agent:Set("State", if i == 3 then "failed" else "done")
		end
		h:Session({ Cwd = "/w/docs", Title = "docs" })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		local list = lines(win:Front())
		expect(find(list, "2 done")):toContain("✓ 2 done · 1 failed")
		expect(win:Front()).never:toContain("did one")
		win:Press("up")
		win:Press("enter")
		list = lines(win:Front())
		expect(find(list, "2 done")):toContain("1 failed ▾")
		expect(find(list, "did one")):toContain("    ✓ one  did one")
		expect(find(list, "did three")):toContain("    × three  did three")
		-- Enter again folds them.
		win:Press("enter")
		expect(win:Front()).never:toContain("did one")
	end)

	it("closes on esc, q and ctrl+b", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", Windows = 1 })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		expect(win:Front()).never:toBe("")
		win:Press("esc")
		expect(win:Front()):toBe("")
		win:Press("ctrl+b")
		win:Press("q")
		expect(win:Front()):toBe("")
		win:Press("ctrl+b")
		win:Press("ctrl+b")
		expect(win:Front()):toBe("")
	end)

	-- parity: P-AGENTS-04
	it("keeps each group together under a heading, where its first thread is", function()
		local groups = h7.Root:Value({
			h7 = { Name = "h7", Chats = { "chat-1", "chat-3" } },
			docs = { Name = "docs", Chats = { "chat-2" } },
		})
		h:Provide("groups", { Groups = groups })
		local here = h:Session({ Cwd = "/w/h7", Title = "parser", Windows = 1, SinceMs = 1 })
		h:Session({ Cwd = "/w/docs", Title = "notes", SinceMs = 9 })
		h:Session({ Cwd = "/w/h7/sub", Title = "lexer", SinceMs = 5 })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		local list = lines(win:Front())
		local _, h7At = find(list, "h7  2 threads")
		local _, parser = find(list, "parser")
		local _, lexer = find(list, "lexer")
		local _, docsAt = find(list, "docs  1 thread")
		local _, notes = find(list, "notes")
		expect(h7At):toBe(1)
		expect(parser):toBe(2)
		expect(lexer):toBe(3)
		expect(docsAt):toBe(4)
		expect(notes):toBe(5)
		-- A heading is never selected.
		expect(selected(list)):toContain("notes")
	end)

	-- parity: P-AGENTS-01
	it("follows threads and subagents that go while it is open", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "here", State = "busy", Windows = 1 })
		local agent = here:AddAgent({ Id = "toolu_1", Name = "audit hub.rs" })
		local other = h:Session({ Cwd = "/w/docs", Title = "docs", State = "waiting" })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		expect(win:Front()):toContain("docs")
		expect(win:Front()):toContain("audit hub.rs")
		other:Close()
		agent:Remove()
		expect(win:Front()).never:toContain("docs")
		expect(win:Front()).never:toContain("audit hub.rs")
		-- The row it opened on went with its thread: enter opens nothing.
		win:Press("enter")
		expect(#win.Actions):toBe(0)
	end)

	it("draws fifteen threads of fifteen subagents each, running or done", function()
		for _, finish in { true, false } do
			local hh = H7Test.new()
			local first: FakeSession? = nil
			for i = 1, 15 do
				local s = hh:Session({ Cwd = "/w/t" .. i, Title = "t" .. i, State = "busy", SinceMs = i })
				first = first or s
				for j = 1, 15 do
					local a = s:AddAgent({ Id = "toolu_" .. j, Name = "agent " .. i .. "-" .. j })
					if finish then
						a:Set("State", "done")
					end
				end
			end
			local win = hh:Window({ Columns = 120, Rows = 400, Session = first })
			hh:Start()
			win:Press("ctrl+b")
			local list = lines(win:Front())
			local rows = 0
			for _, line in list do
				if string.find(line, "t%d+") or string.find(line, "agent %d+%-%d+") or string.find(line, "15 done") then
					rows += 1
				end
			end
			-- Done: each thread and its folded "✓ 15 done"; running: each
			-- thread and its fifteen subagents.
			expect(rows):toBe(if finish then 30 else 15 * 16)
		end
	end)

	it("has no headings without the groups plugin", function()
		local here = h:Session({ Cwd = "/w/h7", Title = "parser", Windows = 1 })
		h:Session({ Cwd = "/w/docs", Title = "notes" })
		local win = h:Window({ Columns = 120, Session = here })
		h:Start()
		win:Press("ctrl+b")
		expect(win:Front()).never:toContain("1 thread")
		expect(win:Front()).never:toContain("2 threads")
	end)
end)
