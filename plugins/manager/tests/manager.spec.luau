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
		local h = H7Test.new()
		h:Stub("Plugins", "List", {
			{
				Name = "notes",
				Version = "1.0.0",
				Status = "running",
				Runs = "",
				Origin = "registry",
				Restarts = 0,
				Code = "",
				Message = "",
				Next = "",
				Refusals = {},
				Conflicts = {},
				Health = {},
				Card = {
					Name = "notes",
					Version = "1.0.0",
					CanDo = {},
					Network = { "api.example.com" },
					Programs = {},
					OutsideSandbox = {},
					Hooks = {},
					Tools = {},
					Jobs = {},
					Since = "",
					Adds = {},
					Drops = {},
					Authors = {},
					Verified = false,
					Scan = "",
					Quality = "",
					WorksWith = {},
					Commit = "",
					Attestation = "",
					Labels = {},
				},
			},
		})
		h:Start()
		h:Command("manager", "card notes")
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
		expect(#items):toBe(1)
		expect(items[1].Label):toBe("Network")
		expect(items[1].Detail):toBe("api.example.com")
	end)
end)
