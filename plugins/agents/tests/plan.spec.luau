--!strict
-- The plan (ctrl+t).

describe("the plan", function()
	local h: H7TestHarness
	local s: FakeSession
	local win: FakeWindow

	beforeEach(function()
		h = H7Test.new()
		s = h:Session({ Cwd = "/w/h7", Title = "lexer" })
		win = h:Window({ Columns = 80, Session = s })
	end)

	-- parity: P-AGENTS-03
	it("nests each subagent under the todo it took, the rest under other agents", function()
		s:Set("Todos", {
			{ Content = "Read the parser", Status = "completed" },
			{ Content = "Fix the lexer", Status = "in_progress", ActiveForm = "Fixing the lexer" },
			{ Content = "Write the changelog", Status = "pending" },
		})
		s:AddAgent({ Id = "toolu_1", Name = "fix flaky lexer test", Todo = "Fix the lexer" })
		local audit = s:AddAgent({ Id = "toolu_2", Name = "audit hub.rs" })
		audit:Set("State", "done")
		h:Start()

		win:Press("ctrl+t")
		-- The padding that lines up the columns, squeezed.
		local text = string.gsub(win:Front(), "(%S)  +", "%1  ")
		expect(text):toContain("plan")
		expect(text):toContain("1/3 done")
		local order = {
			"✓ Read the parser",
			"◆ Fixing the lexer",
			"  ⠋ fix flaky lexer test",
			"○ Write the changelog",
			"other agents",
			"  ✓ audit hub.rs  done",
		}
		local last = 0
		for _, part in order do
			local at = string.find(text, part, 1, true)
			expect(at ~= nil and at > last):toBe(true)
			last = at or last
		end
	end)

	-- parity: P-AGENTS-03
	it("opens an agent on enter, with esc coming back to the plan", function()
		s:AddAgent({ Id = "toolu_1", Name = "fix flaky lexer test" })
		h:Start()
		win:Press("ctrl+t")
		win:Press("down")
		win:Press("enter")
		expect(win.Actions[1]):toBe("agent " .. s.Id .. " toolu_1 back agents.plan")
		expect(win:Front()):toBe("")
	end)

	-- parity: P-AGENTS-03
	it("follows the todos and the subagents while it is open", function()
		s:Set("Todos", { { Content = "Fix the lexer", Status = "in_progress", ActiveForm = "Fixing the lexer" } })
		h:Start()
		win:Press("ctrl+t")
		expect(win:Front()):toContain("◆ Fixing the lexer")
		expect(win:Front()):toContain("0/1 done")
		s:Set("Todos", {
			{ Content = "Fix the lexer", Status = "completed" },
			{ Content = "Write the changelog", Status = "pending" },
		})
		expect(win:Front()):toContain("✓ Fix the lexer")
		expect(win:Front()):toContain("○ Write the changelog")
		expect(win:Front()):toContain("1/2 done")
		local agent = s:AddAgent({ Id = "toolu_1", Name = "write notes", Todo = "Write the changelog" })
		expect(win:Front()):toContain("⠋ write notes")
		agent:Set("State", "done")
		expect(win:Front()):toContain("✓ write notes")
		agent:Remove()
		expect(win:Front()).never:toContain("write notes")
	end)

	it("says so with no plan, and needs a chat", function()
		h:Start()
		win:Press("ctrl+t")
		expect(win:Front()):toContain("no plan yet")
		win:Press("q")
		expect(win:Front()):toBe("")
		win:Press("ctrl+t")
		win:Press("esc")
		local home = h:Window({ Columns = 80 })
		home:Press("ctrl+t")
		expect(home.Toasts[1]):toBe("open a chat first")
		expect(home:Front()):toBe("")
	end)
end)
