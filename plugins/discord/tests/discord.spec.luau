--!strict
-- The Discord card.
local Card = require("../src/card")

describe("the card's parts", function()
	it("names the model's family", function()
		expect(Card.family("claude-opus-5-5[1m]")):toBe("opus")
		expect(Card.family("Claude Sonnet 4.6")):toBe("sonnet")
		expect(Card.family("gpt-6")):toBeNil()
		expect(Card.family(nil)):toBeNil()
	end)

	it("reads the app id with spaces around it, Unicode ones too", function()
		expect(Card.appId(" 1234 ")):toBe("1234")
		expect(Card.appId("\u{A0}1234\u{3000}")):toBe("1234")
		expect(Card.appId("")):toBeNil()
		expect(Card.appId("12a")):toBeNil()
		expect(Card.appId(nil)):toBeNil()
	end)
end)

describe("the card", function()
	local h: H7TestHarness

	beforeEach(function()
		h = H7Test.new()
		-- One window open, on the home screen.
		h:Window({})
	end)

	local function call(name: string, kind: string, verb: string, target: string): ToolCall
		return {
			Id = "toolu_" .. name,
			Name = name,
			Kind = kind :: any,
			Verb = verb,
			Target = target,
			Subjects = {},
			Input = {},
			AtMs = 0,
		}
	end

	-- parity: P-DISCORD-01
	it("is about the thread that waits, counting the others at work", function()
		local busy = h:Session({ Cwd = "/w/api", State = "busy" })
		busy:Set("SinceMs", 5000)
		local waiting = h:Session({ Cwd = "/w/h7", State = "waiting" })
		waiting:Set("SinceMs", 42000)
		h:Start()
		local card = h.Presence.Activity
		expect(card.Details):toBe("Coding with Claude")
		expect(card.State):toBe("Waiting for you · 1 agent")
		expect(card.Start):toBe(42)

		-- Any change draws it again: the wait ends, the busy one is left.
		waiting:Set("State", "idle")
		expect(h.Presence.Activity.State):toBe("Working")
		expect(h.Presence.Activity.Start):toBe(5)
	end)

	-- parity: P-DISCORD-02
	it("shows only the tool and the model by default", function()
		local s = h:Session({
			Cwd = "/w/secret-project",
			State = "busy",
			Name = "fix the leak",
			Model = "claude-opus-5-5",
		})
		h:Start()
		h:Fire("Sessions.ToolCalled", s, call("Bash", "run", "Run", "TOKEN=x cargo test --all"))
		local card = h.Presence.Activity
		expect(card.Details):toBe("Coding with Claude")
		expect(card.State):toBe("Running Bash")
		expect(card.LargeText):toBe("h7.dev · Opus")
		expect(card.SmallImage):toBeNil()
		for _, text in { card.Details, card.State, card.LargeText } do
			expect(string.find(text, "secret", 1, true)):toBeNil()
			expect(string.find(text, "leak", 1, true)):toBeNil()
			expect(string.find(text, "cargo", 1, true)):toBeNil()
		end
	end)

	it("shows the name and folder when asked, never the first message", function()
		h:SetSetting("show_title", true)
		h:SetSetting("show_folder", true)
		h:SetSetting("model_images", { "opus" })
		local s = h:Session({ Cwd = "/w/h7", State = "busy", Title = "my first message", Model = "claude-opus-5-5" })
		h:Start()
		expect(h.Presence.Activity.Details):toBe("Working on h7")
		s:Set("Name", "release")
		expect(h.Presence.Activity.Details):toBe("Working on release · h7")
		expect(h.Presence.Activity.SmallImage):toBe("opus")
		expect(h.Presence.Activity.SmallText):toBe("Opus")
	end)

	it("hides what a privacy setting turned off at once", function()
		h:SetSetting("show_folder", true)
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		expect(h.Presence.Activity.Details):toBe("Working on h7")
		h:SetSetting("show_folder", false)
		expect(h.Presence.Activity.Details):toBe("Coding with Claude")
	end)

	-- parity: P-DISCORD-03
	it("names the program or the file with show_action", function()
		h:SetSetting("show_action", true)
		local s = h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		h:Fire("Sessions.ToolCalled", s, call("Edit", "edit", "Edit", "src/lib.rs"))
		expect(h.Presence.Activity.State):toBe("Edit lib.rs")
		h:Fire("Sessions.ToolCalled", s, call("Bash", "run", "Run", "TOKEN=x cargo b"))
		expect(h.Presence.Activity.State):toBe("Running cargo")
		h:Fire("Sessions.ToolCalled", s, call("Grep", "look", "Search", "password"))
		expect(h.Presence.Activity.State):toBe("Running Grep")
		h:Fire("Sessions.ToolCalled", s, call("WebFetch", "web", "Fetch", "https://example.com/x"))
		expect(h.Presence.Activity.State):toBe("Running WebFetch")
	end)

	-- parity: P-DISCORD-04
	it("is cleared when no window is open and nothing works", function()
		local s = h:Session({ Cwd = "/w/h7" })
		s:Set("Windows", 1)
		h:Start()
		expect(h.Presence.Activity.State):toBe("Idle")
		s:Set("Windows", 0)
		expect(h.Presence.Activity):toBeNil()
		expect(h.Presence.Sent[#h.Presence.Sent]):toBe("clear")

		-- No window at all: a thread at work still shows.
		s:Set("State", "busy")
		expect(h.Presence.Activity.State):toBe("Working")
	end)

	it("passes your own app id, and reconnects when it changes", function()
		h:SetSetting("client_id", " 1234 ")
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		expect(h.Presence.Connects):toEqual({ { Provider = "discord", AppId = "1234" } })
		h:SetSetting("client_id", "")
		expect(#h.Presence.Connects):toBe(2)
		expect(h.Presence.Connects[2].AppId):toBeNil()
		expect(h.Presence.Activity.State):toBe("Working")
	end)

	-- parity: P-DISCORD-05
	it("keeps its card while Discord is away, and logs the state once per change", function()
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		-- Presence says "connecting" while Discord is not running; it retries.
		h.Presence:SetStatus("connecting", "Discord is not running; trying every 30 s")
		expect(h.Logs[#h.Logs]):toBe(
			"info: Discord is not running; retrying detail=Discord is not running; trying every 30 s"
		)
		expect(h.Presence.Activity.State):toBe("Working")
		local logged = #h.Logs
		h.Presence:SetStatus("connecting", "Discord is not running; trying every 30 s")
		expect(#h.Logs):toBe(logged)
		h.Presence:SetStatus("connected", "")
		expect(h.Logs[#h.Logs]):toBe("info: connected to discord")
	end)

	it("logs a setup problem as one, with what is wrong", function()
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		h.Presence:SetStatus("unavailable", "Discord refused the app id (invalid client id); trying every 30 s")
		expect(h.Logs[#h.Logs]):toBe(
			"warn: discord cannot connect: Discord refused the app id (invalid client id); trying every 30 s"
		)
		h.Presence:SetStatus("unavailable", "")
		h.Presence:SetStatus("off", "")
		h.Presence:SetStatus("unavailable", "")
		expect(h.Logs[#h.Logs]):toBe("warn: discord cannot connect: this H7 has no Discord support")
	end)

	it("watches only the newest connection after a reconnect", function()
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		h:SetSetting("client_id", "1234")
		h:SetSetting("client_id", "5678")
		expect(#h.Presence.Connects):toBe(3)
		local logged = #h.Logs
		h.Presence:SetStatus("connecting", "x")
		expect(#h.Logs):toBe(logged + 1)
	end)

	it("says Working again once the tool call is done", function()
		h:SetSetting("show_action", true)
		local s = h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		local run = call("Bash", "run", "Run", "cargo test")
		h:Fire("Sessions.ToolCalled", s, run)
		expect(h.Presence.Activity.State):toBe("Running cargo")
		-- Another call's result leaves it.
		h:Fire(
			"Sessions.ToolFinished",
			s,
			call("Edit", "edit", "Edit", "a.rs"),
			{ Summary = "", Output = "", IsError = false }
		)
		expect(h.Presence.Activity.State):toBe("Running cargo")
		h:Fire("Sessions.ToolFinished", s, run, { Summary = "ok", Output = "ok", IsError = false })
		expect(h.Presence.Activity.State):toBe("Working")
	end)

	it("forgets a crashed turn's tool by the next turn", function()
		h:SetSetting("show_action", true)
		local s = h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		h:Fire("Sessions.ToolCalled", s, call("Bash", "run", "Run", "cargo test"))
		expect(h.Presence.Activity.State):toBe("Running cargo")
		h:Fire("Sessions.Ended", s, "exit code 1")
		-- It starts again: the crashed turn's tool is gone.
		s:Set("State", "busy")
		expect(h.Presence.Activity.State):toBe("Working")

		h:Fire("Sessions.ToolCalled", s, call("Bash", "run", "Run", "make"))
		expect(h.Presence.Activity.State):toBe("Running make")
		h:Fire("Sessions.TurnStarted", s)
		expect(h.Presence.Activity.State):toBe("Working")
	end)

	it("lets go of the card when it unloads", function()
		h:Session({ Cwd = "/w/h7", State = "busy" })
		h:Start()
		expect(h.Presence.Activity).never:toBeNil()
		h:Restart()
		expect(#h.Presence.Connects):toBe(2)
		expect(h.Presence.Activity.State):toBe("Working")
	end)
end)
