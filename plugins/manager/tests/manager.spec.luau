--!strict
-- /manager on the 0.6 harness: it opens the Plugins panel in the window
-- that ran it.

describe("/manager on H7", function()
	it("opens the Plugins panel in the window that ran it", function()
		local h = H7Test.new()
		h:Start()
		expect(#h:Intents()):toBe(0)
		expect(h:Command("manager")):toBe(true)
		local open = h:Intents()[1]
		expect(open.Kind):toBe("open")
		expect(open.From):toBe("plugin:manager")
		expect(open.View.Kind):toBe("mount")
		expect(open.View.Plugin):toBe("manager")
		expect(open.View.Mount):toBe("panel.plugins")
		expect(open.To):toBe("window")
		expect(h:Panel("plugins")).never:toBeNil()
	end)

	it("opens it again after the person closed it", function()
		local h = H7Test.new()
		h:Start()
		h:Command("manager")
		h:Close("panel.plugins")
		h:Command("manager", "log manager")
		local opens = 0
		for _, intent in h:Intents() do
			if intent.Kind == "open" and intent.View.Mount == "panel.plugins" then
				opens += 1
			end
		end
		expect(opens):toBe(2)
	end)

	it("shows a plugin's trust card", function()
		-- svc/plugins is the real host here, so the card is the one it
		-- builds for the manager itself, a dev plugin.
		local h = H7Test.new()
		h:Start()
		h:Command("manager", "card manager")
		h:Advance(0)
		local panel = h:Panel("plugins")
		assert(panel, "no panel")
		local items: { any }? = nil
		for _, e in panel.Elements do
			if e.Id == "card" then
				items = e.Items
			end
		end
		assert(items, "no card")
		local lines: { [string]: string } = {}
		for _, item in items do
			lines[item.Label] = item.Detail
		end
		expect(lines["Author"]):toBe("h7")
		assert(string.find(lines["Labels"] or "", "dev", 1, true), "no dev label")
	end)
end)
