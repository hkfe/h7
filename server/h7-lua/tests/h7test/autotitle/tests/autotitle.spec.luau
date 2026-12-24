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
		expect(Title.clean('Title: "Fix the login button."\nmore')):toBe("Fix the login button")
		expect(Title.clean("one two three four five six seven")):toBe("one two three four five six")
		expect(Title.clean("  \n")):toBeNil()
	end)
end)

describe("the plugin", function()
	local h: H7TestHarness
	local s: FakeSession
	local replies: { string }

	local function prompt(text: string)
		h:Fire("Sessions.UserSent", s, { Text = text, Attachments = 0, From = "user" })
		h:Fire("Sessions.TurnEnded", s, { IsError = false, Interrupted = false })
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

	it("names the chat after the first exchange", function()
		prompt("the login button does nothing on Safari")
		expect(h:NameOf(s)):toBe("Fix the login button")
		expect(#h.Model.Calls):toBe(1)
		expect(h.Model.Calls[1].Model):toBe("haiku")
	end)

	it("re-titles after N prompts", function()
		h:SetSetting("every_prompts", 2)
		prompt("the login button does nothing")
		prompt("also the cookie")
		expect(#h.Model.Calls):toBe(1)
		prompt("and the session")
		expect(h:NameOf(s)):toBe("Login button and session cookies")
	end)

	it("re-titles after N minutes when you sent something", function()
		h:SetSetting("every_prompts", 0)
		h:SetSetting("every_minutes", 10)
		prompt("the login button does nothing")
		h.Clock:Advance(11 * 60000)
		expect(#h.Model.Calls):toBe(1) -- nothing new since
		h:Fire("Sessions.UserSent", s, { Text = "now the cookie", Attachments = 0, From = "user" })
		h.Clock:Advance(10 * 60000)
		expect(h:NameOf(s)):toBe("Login button and session cookies")
	end)

	it("keeps a name you gave", function()
		h:RenameAsUser(s, "mine")
		prompt("anything")
		expect(h:NameOf(s)):toBe("mine")
		expect(#h.Model.Calls):toBe(0)
	end)

	it("remembers across a restart", function()
		prompt("the login button does nothing")
		h:Restart()
		h:Fire("Sessions.TurnEnded", s, { IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(1)
		expect(h:Store("titles")["chat-1"].title):toBe("Fix the login button")
	end)
end)
