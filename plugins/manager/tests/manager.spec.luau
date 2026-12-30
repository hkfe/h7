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
end)
