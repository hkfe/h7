--!strict
local Title = require("../src/title")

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
		local s = { title = "Fix login", by_prompt = 1, at_ms = 0, prompts = 6, off = false }
		expect(Title.due(s, 0, RULES)):toBe(false)
		s.prompts = 7
		expect(Title.due(s, 0, RULES)):toBe(true)
	end)

	it("re-titles every N minutes, only after a new prompt", function()
		local s = { title = "Fix login", by_prompt = 2, at_ms = 0, prompts = 2, off = false }
		expect(Title.due(s, 31 * 60000, RULES)):toBe(false)
		s.prompts = 3
		expect(Title.due(s, 29 * 60000, RULES)):toBe(false)
		expect(Title.due(s, 30 * 60000, RULES)):toBe(true)
	end)

	it("treats 0 as off", function()
		local s = { title = "Fix login", by_prompt = 1, at_ms = 0, prompts = 50, off = false }
		expect(Title.due(s, 1e9, { EveryPrompts = 0, EveryMinutes = 0 })):toBe(false)
	end)

	it("stops once you named the chat", function()
		local s = { title = "", by_prompt = 0, at_ms = 0, prompts = 3, off = true }
		expect(Title.due(s, 0, RULES)):toBe(false)
	end)
end)

describe("clean", function()
	it("keeps one short line", function()
		expect(Title.clean("Title: \"Fix the login button.\"\nmore")):toBe("Fix the login button")
		expect(Title.clean("one two three four five six seven")):toBe("one two three four five six")
		expect(Title.clean("  \n")):toBeNil()
	end)

	it("never cuts a character in half", function()
		local long = string.rep("é", 4000)
		local excerpt = Title.excerpt({ { Type = "user", Id = "u1", Text = long } })
		expect(utf8.len(excerpt) ~= nil):toBe(true)
	end)

	it("keeps the first exchange of a long chat", function()
		local entries: { Entry } = {
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "t1", Text = "Looking at the handler." },
		}
		for i = 2, 40 do
			table.insert(entries, { Type = "user", Id = "u" .. i, Text = string.rep("more ", 60) })
		end
		local excerpt = Title.excerpt(entries)
		expect(excerpt):toContain("User: the login button does nothing")
		expect(#excerpt <= 6100):toBe(true)
	end)

	it("heads the excerpt with the stored first exchange when the read lost it", function()
		local first = Title.first({
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "t1", Text = "Looking at the handler." },
		})
		expect(first):toBe("User: the login button does nothing\n\nAssistant: Looking at the handler.")
		local newest: { Entry } = { { Type = "user", Id = "u9", Text = "now the cookies" } }
		local excerpt = Title.excerpt(newest, first)
		expect(excerpt):toBe(first .. "\n\n...\n\nUser: now the cookies")
		-- Not twice when the read still holds it.
		local whole: { Entry } = {
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "t1", Text = "Looking at the handler." },
		}
		expect(Title.excerpt(whole, first)):toBe(first)
	end)
end)

describe("the plugin", function()
	local h: H7TestHarness
	local s: FakeSession
	local replies: { string }

	local function send(text: string)
		h:Fire("Sessions.UserSent", s, { Text = text, Attachments = 0, From = "user" })
	end

	local function prompt(text: string)
		send(text)
		h:Fire("Sessions.TurnEnded", s, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
	end

	beforeEach(function()
		h = H7Test.new()
		replies = { "Fix the login button", "Login button and session cookies" }
		h.Model:Reply(function(_spec: CompleteSpec): string
			return table.remove(replies, 1) or "!no more replies"
		end)
		s = h:Session({ Cwd = "/repo", ChatId = "chat-1" })
		h:Start()
	end)

	-- parity: P-AUTOTITLE-01
	it("names the chat after the first exchange with the setting's model", function()
		h:SetSetting("model", "sonnet")
		prompt("the login button does nothing on Safari")
		expect(h:NameOf(s)):toBe("Fix the login button")
		expect(#h.Model.Calls):toBe(1)
		expect(h.Model.Calls[1].Model):toBe("sonnet")
		expect(h.Model.Calls[1].Prompt):toContain("User: the login button does nothing on Safari")
	end)

	it("cuts a long answer to six words", function()
		replies = { "\"Fixing the broken login button on Safari today.\"" }
		prompt("the login button does nothing on Safari")
		expect(h:NameOf(s)):toBe("Fixing the broken login button on")
	end)

	it("leaves messages from plugins out of the count", function()
		h:Fire("Sessions.UserSent", s, { Text = "continue", Attachments = 0, From = "dispatch" })
		h:Fire("Sessions.TurnEnded", s, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(0)
	end)

	-- parity: P-AUTOTITLE-02
	it("re-titles when the 7th prompt's turn ends, with every_prompts = 6", function()
		prompt("the login button does nothing")
		for i = 2, 6 do
			prompt("more about it " .. i)
		end
		expect(#h.Model.Calls):toBe(1)
		prompt("and the session cookies")
		expect(#h.Model.Calls):toBe(2)
		expect(h.Model.Calls[2].Prompt):toContain("titled \"Fix the login button\"")
		expect(h:NameOf(s)):toBe("Login button and session cookies")
	end)

	it("keeps the title when the topic did not change", function()
		replies = { "Fix the login button", "Fix the login button" }
		h:SetSetting("every_prompts", 1)
		prompt("the login button does nothing")
		prompt("still the button")
		expect(#h.Model.Calls):toBe(2)
		expect(h:NameOf(s)):toBe("Fix the login button")
	end)

	-- parity: P-AUTOTITLE-03
	it("re-titles after N minutes only when you sent something since", function()
		h:SetSetting("every_prompts", 0)
		h:SetSetting("every_minutes", 30)
		prompt("the login button does nothing")
		h.Clock:Advance(31 * 60000)
		expect(#h.Model.Calls):toBe(1) -- nothing new since
		send("now the cookie")
		h.Clock:Advance(30 * 60000)
		expect(#h.Model.Calls):toBe(2)
		expect(h:NameOf(s)):toBe("Login button and session cookies")
	end)

	-- parity: P-AUTOTITLE-04
	it("keeps a name you gave before it asked", function()
		h:RenameAsUser(s, "mine")
		prompt("anything")
		prompt("anything else")
		expect(h:NameOf(s)):toBe("mine")
		expect(#h.Model.Calls):toBe(0)
	end)

	-- parity: P-AUTOTITLE-04
	it("keeps a name you gave while the model wrote, and stops", function()
		h:SetSetting("every_prompts", 1)
		h.Model:Reply(function(_spec: CompleteSpec): string
			h:RenameAsUser(s, "mine")
			return "Fix the login button"
		end)
		prompt("the login button does nothing")
		expect(h:NameOf(s)):toBe("mine")
		prompt("and the cookie")
		expect(#h.Model.Calls):toBe(1)
		expect(h:NameOf(s)):toBe("mine")
	end)

	it("logs a problem and asks again next time when the model fails", function()
		replies = { "!rate limited", "Fix the login button" }
		prompt("the login button does nothing")
		expect(h:NameOf(s)):toBeNil()
		expect(h.Problems[1]):toMatch("^autotitle/no_answer")
		prompt("still broken")
		expect(h:NameOf(s)):toBe("Fix the login button")
	end)

	it("keeps a long chat's first exchange, past the newest 60 entries", function()
		local entries: { Entry } = {
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "a1", Text = "Looking at the handler." },
		}
		for i = 1, 80 do
			table.insert(entries, {
				Type = "tool",
				Id = "k" .. i,
				Call = {
					Id = "k" .. i,
					Name = "Read",
					Kind = "look",
					Verb = "Read",
					Target = "src/login.ts",
					Subjects = { "src/login.ts" },
					Input = {},
					AtMs = 0,
				},
			})
		end
		table.insert(entries, { Type = "user", Id = "u2", Text = "and the session cookies" })
		local long = h:Session({ Cwd = "/repo", ChatId = "chat-2", Transcript = entries })
		local function turn(text: string)
			h:Fire("Sessions.UserSent", long, { Text = text, Attachments = 0, From = "user" })
			h:Fire("Sessions.TurnEnded", long, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		end
		for i = 1, 7 do
			turn("prompt " .. i)
		end
		expect(#h.Model.Calls):toBe(2)
		for _, call in h.Model.Calls do
			expect(call.Prompt):toContain("User: the login button does nothing")
			expect(call.Prompt):toContain("User: and the session cookies")
		end
		expect(h:Store("titles")["chat-2"].first):toBe(
			"User: the login button does nothing\n\nAssistant: Looking at the handler."
		)
	end)

	-- parity: P-AUTOTITLE-05
	it("does not re-title after a restart until it is due", function()
		prompt("the login button does nothing")
		h:Restart()
		h:Fire("Sessions.TurnEnded", s, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(1)
		expect(h:Store("titles")["chat-1"].title):toBe("Fix the login button")
		for i = 2, 7 do
			prompt("more " .. i)
		end
		expect(#h.Model.Calls):toBe(2)
	end)
end)
