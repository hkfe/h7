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
	local function opts(): Card.Options
		return { ShowTitle = false, ShowFolder = false, ShowAction = false, ShowModel = true, ModelImages = {} }
	end
	local function thread(id: string, state: string, since: number?): Card.Thread
		return {
			Id = id,
			State = state,
			Windows = 0,
			SinceMs = since or 0,
			Cwd = "/home/me/secret-project",
			Name = "Fix login",
			Model = "claude-opus-5-5",
		}
	end

	it("is about the thread that waits, counting the others at work", function()
		local a = Card.activity({ thread("a", "busy"), thread("b", "waiting", 42000), thread("c", "busy") }, opts())
		local card = a :: ActivityActivityInfo
		expect(card.State):toBe("Waiting for you · 2 agents")
		expect(card.Details):toBe("Coding with Claude")
		expect(card.Start):toBe(42)
	end)

	it("shows only the tool and the model by default", function()
		local t = thread("a", "busy")
		t.Tool = Card.tool("Bash", "{\"command\":\"cargo test --secret\"}")
		local card = Card.activity({ t }, opts()) :: ActivityActivityInfo
		expect(card.State):toBe("Running Bash")
		expect(card.LargeText):toBe("h7.dev · Opus")
		expect(card.SmallImage):toBeNil()
	end)

	it("shows the name and folder when asked", function()
		local o = opts()
		o.ShowTitle, o.ShowFolder = true, true
		local card = Card.activity({ thread("a", "busy") }, o) :: ActivityActivityInfo
		expect(card.Details):toBe("Working on Fix login · secret-project")
		expect(card.State):toBe("Working")
	end)

	it("names the program or the file with show_action", function()
		local o = opts()
		o.ShowAction = true
		local t = thread("a", "busy")
		t.Tool = Card.tool("Bash", "{\"command\":\"TOKEN=x cargo test\"}")
		expect((Card.activity({ t }, o) :: ActivityActivityInfo).State):toBe("Running cargo")
		t.Tool = Card.tool("Edit", "{\"file_path\":\"/src/lib.rs\",\"old_string\":\"a\"}")
		expect((Card.activity({ t }, o) :: ActivityActivityInfo).State):toBe("Edit lib.rs")
		t.Tool = Card.tool("WebFetch", "{\"url\":\"https://example.com\"}")
		expect((Card.activity({ t }, o) :: ActivityActivityInfo).State):toBe("Running WebFetch")
	end)

	it("shows the model's image when your app has art for it", function()
		local o = opts()
		o.ModelImages = { "opus" }
		local card = Card.activity({ thread("a", "busy") }, o) :: ActivityActivityInfo
		expect(card.SmallImage):toBe("opus")
		expect(card.SmallText):toBe("Opus")
	end)

	it("is cleared when nothing works or waits", function()
		expect(Card.activity({ thread("a", "idle") }, opts())):toBeNil()
		expect(Card.activity({}, opts())):toBeNil()
	end)
end)

describe("discord on H7", function()
	it("reads a thread again from the start when its log is not where it was", function()
		local T1 = "h7://you/laptop/thread/t1"
		local CREATED = {
			Seq = 1,
			Hash = "h1",
			Kind = "thread.created",
			TimeMs = 0,
			Json = "{\"cwd\":\"/work/api\"}",
			Taint = 0,
		}
		local moved = false
		local h = H7Test.new()
		h:Stub("Threads", "Transcript", function(args)
			if args.AfterSeq == 0 then
				return { CREATED }
			end
			if not moved then
				moved = true
				return H7Test.Error("h7/threads_bad_position", "the log is not where it was")
			end
			return {}
		end)
		h:Stub("Activity", "Set", {})
		h:Stub("Activity", "Clear", {})
		h:Start()
		h:Emit("Threads", "Appended", { Thread = T1, Seq = 1, Kind = "thread.created", FromSeq = 0 })
		h:Advance(0)
		local from: { number } = {}
		for _, c in h:Calls("Threads") do
			table.insert(from, c.Args.AfterSeq)
		end
		expect(from):toEqual({ 0, 1, 0, 1 })
		expect(h:Status().Status):toBe("running")
	end)
end)
