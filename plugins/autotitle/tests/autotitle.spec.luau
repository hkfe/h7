--!strict
local Title = require("../src/title")
local Keep = require("../src/keep")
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
		local excerpt = Title.excerpt({ { Type = "user", Id = "u1", Text = long } })
		expect(utf8.len(excerpt) ~= nil):toBe(true)
	end)

	it("keeps the first exchange of a long chat", function()
		local entries: { Entry } = {
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "t1", Text = "Looking at the handler." },
		}
		for i = 2, 40 do
			table.insert(entries, { Type = "user", Id = "u" .. i, Text = string.rep("more ", 60) } :: Entry)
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

	it("leaves blank lines out", function()
		local blank: { Entry } = { { Type = "user", Id = "u1", Text = " \n" } }
		expect(Title.first(blank)):toBe("")
		table.insert(blank, { Type = "text", Id = "t1", Text = "Looking." } :: Entry)
		expect(Title.first(blank)):toBe("Assistant: Looking.")
	end)
end)

describe("keep", function()
	-- A record store that refuses writes while full is true.
	local function record()
		local data: { [string]: Title.State } = {}
		local r: any = { full = false }
		function r.Get(_self: any, session: Session): Title.State?
			return data[session.Id]
		end
		function r.Set(_self: any, session: Session, value: Title.State): (boolean, H7Error?)
			if r.full then
				return false, { code = "h7/store_quota", message = "the plugin's store would exceed its quota" }
			end
			data[session.Id] = value
			return true, nil
		end
		return r, data
	end

	it("holds what a full store refuses for this run, and says so once", function()
		local r, data = record()
		local told: { string } = {}
		local keep = Keep.new(r :: any, function(err: H7Error)
			table.insert(told, err.code)
		end)
		local s = { Id = "s1" } :: any
		r.full = true
		local state = Title.fresh()
		state.prompts = 1
		keep.set(s, state)
		keep.set(s, state)
		expect(data.s1):toBeNil()
		expect(keep.get(s)):toBe(state)
		expect(table.concat(told, ",")):toBe("h7/store_quota")
		r.full = false
		keep.set(s, state)
		expect(data.s1):toBe(state)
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
		-- Room for a model that thinks: 0.5.0 fails a call past its cap.
		expect((h.Model.Calls[1].MaxTokens or 0) >= 1024):toBe(true)
		expect(h.Model.Calls[1].Prompt):toContain("User: the login button does nothing on Safari")
	end)

	-- parity: P-AUTOTITLE-01
	it("counts a new chat's first message, sent before the chat had an id", function()
		local fresh = h:Session({ Cwd = "/repo", ChatId = "chat-new" })
		fresh:Set("ChatId", nil)
		h:Fire("Sessions.UserSent", fresh, { Text = "the login button does nothing", Attachments = 0, From = "user" })
		fresh:Set("ChatId", "chat-new")
		h:Fire("Sessions.TurnEnded", fresh, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(1)
		expect(h:NameOf(fresh)):toBe("Fix the login button")
		expect(h:Store("titles")["chat-new"].prompts):toBe(1)
	end)

	-- parity: P-AUTOTITLE-01
	it("titles a new chat whose first turn ended before it had an id, once it has one", function()
		local fresh = h:Session({
			Cwd = "/repo",
			ChatId = "chat-slow",
			Transcript = { { Type = "user", Id = "u1", Text = "the login button does nothing" } },
		})
		fresh:Set("ChatId", nil)
		h:Fire("Sessions.UserSent", fresh, { Text = "the login button does nothing", Attachments = 0, From = "user" })
		h:Fire("Sessions.TurnEnded", fresh, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(0)
		fresh:Set("ChatId", "chat-slow")
		h.Clock:Advance(0)
		expect(#h.Model.Calls):toBe(1)
		expect(h:NameOf(fresh)):toBe("Fix the login button")
		expect(h:Store("titles")["chat-slow"].prompts):toBe(1)
	end)

	-- H7 does not give a plugin the signal that loaded it: autotitle,
	-- loaded by a chat's first message, never hears that message.
	it("counts the message that loaded it from the chat", function()
		local missed = h:Session({
			Cwd = "/repo",
			ChatId = "chat-missed",
			Transcript = {
				{ Type = "user", Id = "u1", Text = "the login button does nothing" },
				{ Type = "text", Id = "a1", Text = "Let me look." },
			},
		})
		h:Fire("Sessions.TurnEnded", missed, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#h.Model.Calls):toBe(1)
		expect(h:NameOf(missed)):toBe("Fix the login button")
		expect(h:Store("titles")["chat-missed"].prompts):toBe(1)
	end)

	-- A fast turn can end before H7 has loaded autotitle, while the thread
	-- has no id yet: it is caught up once it has one and is idle.
	it("catches up a thread open as it loads, once it has an id and its turn is over", function()
		local late = H7Test.new()
		late.Model:Reply(function(_spec: CompleteSpec): string
			return "Fix the login button"
		end)
		local t = late:Session({
			Cwd = "/repo",
			ChatId = "chat-late",
			Transcript = {
				{ Type = "user", Id = "u1", Text = "the login button does nothing" },
				{ Type = "text", Id = "a1", Text = "Let me look." },
			},
		})
		t:Set("ChatId", nil)
		t:Set("State", "busy")
		late:Start()
		-- A value set by the test runs its handlers on the next settle.
		t:Set("ChatId", "chat-late")
		late.Clock:Advance(0)
		expect(#late.Model.Calls):toBe(0)
		t:Set("State", "idle")
		late.Clock:Advance(0)
		expect(#late.Model.Calls):toBe(1)
		expect(late:NameOf(t)):toBe("Fix the login button")
		expect(late:Store("titles")["chat-late"].prompts):toBe(1)
		-- Caught up once: the next turn's end asks nothing new.
		t:Set("State", "busy")
		t:Set("State", "idle")
		late.Clock:Advance(0)
		late:Fire("Sessions.TurnEnded", t, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		expect(#late.Model.Calls):toBe(1)
	end)

	it("catches up an idle thread open as it loads", function()
		local late = H7Test.new()
		late.Model:Reply(function(_spec: CompleteSpec): string
			return "Fix the login button"
		end)
		local t = late:Session({
			Cwd = "/repo",
			ChatId = "chat-idle",
			Transcript = { { Type = "user", Id = "u1", Text = "the login button does nothing" } },
		})
		late:Start()
		expect(#late.Model.Calls):toBe(1)
		expect(late:NameOf(t)):toBe("Fix the login button")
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

	it("counts a prompt sent while the model wrote as new", function()
		h:SetSetting("every_prompts", 0)
		h:SetSetting("every_minutes", 30)
		local sent = false
		h.Model:Reply(function(_spec: CompleteSpec): string
			if not sent then
				sent = true
				send("now the cookie")
			end
			return table.remove(replies, 1) or "!no more replies"
		end)
		prompt("the login button does nothing")
		expect(#h.Model.Calls):toBe(1)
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

	it("asks once more a minute after the model fails, with no notice", function()
		replies = { "!too many model calls at once (at most 4); try again later", "Fix the login button" }
		prompt("the login button does nothing")
		expect(h:NameOf(s)):toBeNil()
		expect(#h.Problems):toBe(0)
		expect(table.concat(h.Logs, "\n")):toContain("warn: the model gave no title")
		h.Clock:Advance(60000)
		expect(#h.Model.Calls):toBe(2)
		expect(h:NameOf(s)):toBe("Fix the login button")
		expect(#h.Problems):toBe(0)
	end)

	-- pcall cannot catch H7's stop, so a stopped check never says it is
	-- over. The model's fake stops it with a wait that H7 does not allow.
	local function stopping(times: number)
		h.Model:Reply(function(_spec: CompleteSpec): string
			if times > 0 then
				times -= 1
				coroutine.yield()
			end
			return "Fix the login button"
		end)
	end

	it("makes a check that H7 stopped again a second later", function()
		stopping(1)
		prompt("the login button does nothing")
		expect(h:NameOf(s)):toBeNil()
		h.Clock:Advance(1000)
		expect(h:NameOf(s)):toBe("Fix the login button")
	end)

	it("waits for your next message once a check was stopped twice", function()
		stopping(2)
		prompt("the login button does nothing")
		h.Clock:Advance(120000)
		expect(#h.Model.Calls):toBe(2)
		expect(h:NameOf(s)):toBeNil()
		prompt("still broken")
		expect(h:NameOf(s)):toBe("Fix the login button")
	end)

	it("shows one notice in all when titles keep failing", function()
		replies = {}
		local other = h:Session({
			Cwd = "/repo",
			ChatId = "chat-2",
			Transcript = { { Type = "user", Id = "u1", Text = "the cookies expire" } },
		})
		prompt("the login button does nothing")
		h:Fire("Sessions.UserSent", other, { Text = "the cookies expire", Attachments = 0, From = "user" })
		h:Fire("Sessions.TurnEnded", other, { Id = "t", AtMs = 0, IsError = false, Interrupted = false })
		h.Clock:Advance(60000)
		expect(#h.Model.Calls):toBe(4)
		expect(#h.Problems):toBe(1)
		expect(h.Problems[1]):toMatch("^autotitle/no_answer")
		prompt("still broken")
		h.Clock:Advance(60000)
		expect(#h.Problems):toBe(1)
	end)

	it("asks the model about one chat at a time when many are due at once", function()
		local late = H7Test.new()
		local chats: { FakeSession } = {}
		-- Each call starts only once the one before it named its chat.
		local overlap = 0
		late.Model:Reply(function(_spec: CompleteSpec): string
			local named = 0
			for _, c in chats do
				if late:NameOf(c) ~= nil then
					named += 1
				end
			end
			overlap = math.max(overlap, #late.Model.Calls - 1 - named)
			return "Chat number " .. #late.Model.Calls
		end)
		for i = 1, 6 do
			table.insert(
				chats,
				late:Session({
					Cwd = "/repo",
					ChatId = "chat-" .. i,
					Transcript = { { Type = "user", Id = "u1", Text = "topic " .. i } },
				})
			)
		end
		late:Start()
		expect(#late.Model.Calls):toBe(6)
		expect(overlap):toBe(0)
		for _, c in chats do
			expect(late:NameOf(c)):toMatch("^Chat number")
		end
	end)

	it("asks again after a failed retry only once you sent something new", function()
		h:SetSetting("every_prompts", 0)
		h:SetSetting("every_minutes", 30)
		replies = { "Fix the login button", "!rate limited", "!rate limited", "Login button and session cookies" }
		prompt("the login button does nothing")
		send("now the cookie")
		h.Clock:Advance(30 * 60000)
		expect(#h.Model.Calls):toBe(2)
		expect(#h.Problems):toBe(0)
		h.Clock:Advance(60000)
		expect(#h.Model.Calls):toBe(3)
		expect(h.Problems[1]):toMatch("^autotitle/no_answer")
		-- An idle chat costs nothing, also after a failure.
		h.Clock:Advance(120 * 60000)
		expect(#h.Model.Calls):toBe(3)
		send("and the session")
		h.Clock:Advance(30 * 60000)
		expect(#h.Model.Calls):toBe(4)
		expect(h:NameOf(s)):toBe("Login button and session cookies")
	end)

	it("does not ask the model when the chat has no text yet", function()
		prompt(" ")
		expect(#h.Model.Calls):toBe(0)
		-- Not a problem: it would show on every turn of such a chat.
		expect(#h.Problems):toBe(0)
		expect(h:NameOf(s)):toBeNil()
		prompt("the login button does nothing")
		expect(#h.Model.Calls):toBe(1)
		expect(h:NameOf(s)):toBe("Fix the login button")
	end)

	it("keeps a long chat's first exchange, past the newest 60 entries", function()
		local entries: { Entry } = {
			{ Type = "user", Id = "u1", Text = "the login button does nothing" },
			{ Type = "text", Id = "a1", Text = "Looking at the handler." },
		}
		for i = 1, 80 do
			table.insert(
				entries,
				{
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
				} :: Entry
			)
		end
		table.insert(entries, { Type = "user", Id = "u2", Text = "and the session cookies" } :: Entry)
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
