--!strict
local Scrub = require("../src/scrub")

describe("names", function()
	it("reads the user names of home paths", function()
		local names = Scrub.names("C:\\Users\\alice\\proj and /home/bob/x and C:/Users/Public/y")
		expect(#names):toBe(2)
		expect(names[1]):toBe("alice")
		expect(names[2]):toBe("bob")
	end)
end)

describe("redact", function()
	it("drops user names wherever they are", function()
		local text = Scrub.redact("crash in C:\\Users\\Alice\\proj; ask alice", nil)
		expect(text):toBe("crash in C:\\Users\\<user>\\proj; ask <user>")
	end)

	it("drops names it is given", function()
		expect(Scrub.redact("signed carol", { "carol" })):toBe("signed <user>")
	end)

	it("drops emails, tokens and long ids", function()
		local text = Scrub.redact(
			"mail a.b@example.com token ghp_abcdefghijklmnopqrstuvwxyz0123 id 0123456789abcdef0123456789abcdef",
			nil
		)
		expect(text):toBe("mail <email> token <token> id <id>")
	end)

	it("keeps ordinary words and short hex", function()
		expect(Scrub.redact("fix the cafe at deadbeef", nil)):toBe("fix the cafe at deadbeef")
	end)
end)
