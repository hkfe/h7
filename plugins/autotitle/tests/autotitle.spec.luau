--!strict
local Title = require("../src/title")
local Chat = require("../src/chat")
local Queue = require("../src/queue")

local RULES = { EveryPrompts = 6, EveryMinutes = 30 }

describe("due", function()
	it("waits for a first prompt", function()
		expect(Title.due(Title.fresh(), 0, RULES)):toBe(false)
	end)

	it("titles after the first prompt", function()
		local s = Title.fresh()
		s.prompts = 1
		expect(Title.due(s, 0, RULES)):toBe(true)
	end)

	it("re-titles every N prompts", function()
		local s: Title.State = { title = "Fix login", by_prompt = 1, at_ms = 0, prompts = 6, off = false }
		expect(Title.due(s, 0, RULES)):toBe(false)
		s.prompts = 7
		expect(Title.due(s, 0, RULES)):toBe(true)
	end)

	it("re-titles every N minutes, only after a new prompt", function()
		local s: Title.State = { title = "Fix login", by_prompt = 2, at_ms = 0, prompts = 2, off = false }
		expect(Title.due(s, 31 * 60000, RULES)):toBe(false)
		s.prompts = 3
		expect(Title.due(s, 29 * 60000, RULES)):toBe(false)
		expect(Title.due(s, 30 * 60000, RULES)):toBe(true)
	end)

	it("treats 0 as off", function()
		local s: Title.State = { title = "Fix login", by_prompt = 1, at_ms = 0, prompts = 50, off = false }
		expect(Title.due(s, 1e9, { EveryPrompts = 0, EveryMinutes = 0 })):toBe(false)
	end)

	it("stops once you named the chat", function()
		local s: Title.State = { title = "", by_prompt = 0, at_ms = 0, prompts = 3, off = true }
		expect(Title.due(s, 0, RULES)):toBe(false)
	end)
end)

describe("clean", function()
	it("keeps one short line", function()
		expect(Title.clean("Title: \"Fix the login button.\"\nmore")):toBe("Fix the login button")
		expect(Title.clean("one two three four five six seven")):toBe("one two three four five six")
		expect(Title.clean("  \n")):toBeNil()
	end)

	it("takes no answer that talks to the user for a title", function()
		for _, said in
			{
				"I can't open those screenshots or files.",
				"I can’t help with that",
				"I cannot see a chat",
				"I don't have access",
				"I need more context",
				"I am unable to",
				"\"I'm sorry, but\"",
				"Sorry, there is no chat here",
				"Unfortunately I see no text",
			}
		do
			expect(Title.clean(said)):toBeNil()
		end
		for _, title in { "I/O errors in the parser", "Ideas for the login", "I test del parser", "I file di log" } do
			expect(Title.clean(title)):toBe(title)
		end
		-- Nor is one kept from before asked about.
		expect(string.find(Title.prompt("I can't open those", {}), "titled", 1, true)):toBeNil()
	end)

	it("never cuts a character in half", function()
		local long = string.rep("é", 4000)
		local excerpt = Title.excerpt({ { Type = "user", Text = long } })
		expect(utf8.len(excerpt) ~= nil):toBe(true)
	end)

	it("keeps the first exchange of a long chat", function()
		local entries: { Title.Entry } = {
			{ Type = "user", Text = "the login button does nothing" },
			{ Type = "text", Text = "Looking at the handler." },
		}
		for _ = 2, 40 do
			table.insert(entries, { Type = "user", Text = string.rep("more ", 60) } :: Title.Entry)
		end
		local excerpt = Title.excerpt(entries)
		expect(excerpt):toContain("User: the login button does nothing")
		expect(#excerpt <= 6100):toBe(true)
	end)

	it("heads the excerpt with the stored first exchange when the read lost it", function()
		local first = Title.first({
			{ Type = "user", Text = "the login button does nothing" },
			{ Type = "text", Text = "Looking at the handler." },
		})
		expect(first):toBe("User: the login button does nothing\n\nAssistant: Looking at the handler.")
		local newest: { Title.Entry } = { { Type = "user", Text = "now the cookies" } }
		local excerpt = Title.excerpt(newest, first)
		expect(excerpt):toBe(first .. "\n\n...\n\nUser: now the cookies")
		-- Not twice when the read still holds it.
		local whole: { Title.Entry } = {
			{ Type = "user", Text = "the login button does nothing" },
			{ Type = "text", Text = "Looking at the handler." },
		}
		expect(Title.excerpt(whole, first)):toBe(first)
	end)

	it("leaves blank lines out", function()
		local blank: { Title.Entry } = { { Type = "user", Text = " \n" } }
		expect(Title.first(blank)):toBe("")
		table.insert(blank, { Type = "text", Text = "Looking." } :: Title.Entry)
		expect(Title.first(blank)):toBe("Assistant: Looking.")
	end)
end)

describe("queue", function()
	it("runs one job at a time, in order, once per key", function()
		local q = Queue.new()
		local started: { string } = {}
		local dones: { [string]: () -> () } = {}
		local function job(key: string): Queue.Job
			return function(done: () -> ())
				table.insert(started, key)
				dones[key] = done
			end
		end
		expect(q.push("a", job("a"))):toBe(true)
		expect(q.push("b", job("b"))):toBe(true)
		expect(q.push("c", job("c"))):toBe(true)
		-- b waits already: asked again, it is not queued twice.
		expect(q.push("b", job("b"))):toBe(false)
		expect(started):toEqual({ "a" })
		expect(q.running()):toBe("a")
		expect(q.waiting()):toBe(2)
		dones.a()
		dones.a() -- a second done changes nothing
		expect(started):toEqual({ "a", "b" })
		dones.b()
		dones.c()
		expect(started):toEqual({ "a", "b", "c" })
		expect(q.running()):toBeNil()
		-- Over: a can be queued again.
		expect(q.push("a", job("a"))):toBe(true)
		expect(started):toEqual({ "a", "b", "c", "a" })
	end)

	it("runs a key once more when it was asked for while it ran", function()
		local q = Queue.new()
		local ran = 0
		local over: () -> ()
		local function job(done: () -> ())
			ran += 1
			over = done
		end
		q.push("a", job)
		expect(q.push("a", job)):toBe(true)
		expect(q.push("a", job)):toBe(false)
		expect(ran):toBe(1)
		over()
		expect(ran):toBe(2)
		over()
		expect(ran):toBe(2)
		expect(q.running()):toBeNil()
	end)

	it("goes on after a job that is done at once", function()
		local q = Queue.new()
		local ran = 0
		for i = 1, 50 do
			q.push("k" .. i, function(done: () -> ())
				ran += 1
				done()
			end)
		end
		expect(ran):toBe(50)
		expect(q.running()):toBeNil()
	end)
end)

describe("a chat", function()
	local function chat(): Chat.Chat
		local c = Chat.new()
		Chat.apply(c, "thread.user_message", { text = "the login button does nothing" })
		Chat.apply(c, "thread.turn_started", {})
		Chat.apply(c, "thread.text", { text = "Looking at the handler." })
		Chat.apply(c, "thread.turn_ended", { status = "completed" })
		return c
	end

	it("counts your messages and keeps the first exchange", function()
		local c = chat()
		expect(c.state.prompts):toBe(1)
		expect(c.state.first):toBe("User: the login button does nothing\n\nAssistant: Looking at the handler.")
		expect(c.busy):toBe(false)
		expect(Title.due(c.state, 0, RULES)):toBe(true)
	end)

	it("keeps only the newest lines", function()
		local c = chat()
		for i = 1, 100 do
			Chat.apply(c, "thread.user_message", { text = "message " .. i })
		end
		expect(#c.entries):toBe(60)
		expect(c.entries[60].Text):toBe("message 100")
		expect(c.state.first):toContain("the login button")
	end)

	it("stops at a name it did not give, and goes on after its own", function()
		local c = chat()
		c.given = "Fix the login button"
		Chat.apply(c, "thread.renamed", { title = "Fix the login button" })
		expect(c.state.off):toBe(false)
		expect(c.state.title):toBe("Fix the login button")
		Chat.apply(c, "thread.renamed", { title = "release work" })
		expect(c.state.off):toBe(true)
	end)

	it("keeps its check across a restart", function()
		local c = chat()
		c.state.by_prompt, c.state.at_ms, c.given = 1, 1234, "Fix login"
		local again = Chat.new()
		Chat.decode(again, Chat.encode(c))
		expect(again.state.by_prompt):toBe(1)
		expect(again.state.at_ms):toBe(1234)
		expect(again.given):toBe("Fix login")
		Chat.decode(again, "junk")
		expect(again.given):toBe("Fix login")
	end)
end)
