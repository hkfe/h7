--!strict
-- The lists as approval rules.
local Rules = require("../src/rules")

describe("the lists", function()
	it("splits Tool(glob) into a tool and a pattern", function()
		local r = Rules.parse("Bash(rm -rf *)", "deny") :: Rules.Rule
		expect(r.Tool):toBe("Bash")
		expect(r.Pattern):toBe("rm -rf *")
		expect(r.Decision):toBe("deny")
		r = Rules.parse(" Write( **/.env ) ", "ask") :: Rules.Rule
		expect(r.Tool):toBe("Write")
		expect(r.Pattern):toBe("**/.env")
	end)

	it("splits kind rules and plugin tools the same way", function()
		local r = Rules.parse("run(git push*)", "ask") :: Rules.Rule
		expect(r.Tool):toBe("run")
		expect(r.Pattern):toBe("git push*")
		r = Rules.parse("github.create_issue", "deny") :: Rules.Rule
		expect(r.Tool):toBe("github.create_issue")
		expect(r.Pattern):toBe("*")
	end)

	it("reads a bare tool as every call of it", function()
		expect((Rules.parse("WebFetch", "ask") :: Rules.Rule).Pattern):toBe("*")
		expect((Rules.parse("Bash()", "ask") :: Rules.Rule).Pattern):toBe("*")
	end)

	it("skips an entry that is not a rule, and says why", function()
		local want, bad = Rules.wanted({ "Bash(ls", "Read(**)" }, { "" })
		expect(#want):toBe(1)
		expect(#bad):toBe(2)
		expect(bad[1]):toMatch("not Tool or Tool")
	end)

	it("keeps the rules that stay, adds the new ones and removes the rest", function()
		local have = {
			a = { Tool = "Bash", Pattern = "rm *", Decision = "deny" },
			b = { Tool = "Bash", Pattern = "git push*", Decision = "deny" },
			c = { Tool = "Bash", Pattern = "rm *", Decision = "deny" },
		}
		local want = Rules.wanted({ "Bash(rm *)" }, { "Bash(git push*)" })
		local add, remove = Rules.diff(have, want)
		expect(#add):toBe(1)
		expect(add[1].Decision):toBe("ask")
		-- b is a deny rule the lists no longer have; a or c is a duplicate.
		expect(#remove):toBe(2)
		expect(table.find(remove, "b")).never:toBeNil()
	end)
end)
