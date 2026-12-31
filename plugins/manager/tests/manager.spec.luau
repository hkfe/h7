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

	it("gives a plugin that does not start on this H7 no log button, which would start it", function()
		local function info(name: string, code: string, message: string): PluginsPluginInfo
			return {
				Name = name,
				Version = "1.0.0",
				Status = "broken",
				Runs = "",
				Origin = "registry",
				Restarts = 0,
				Code = code,
				Message = message,
				Next = "/plugin reload " .. name,
				RetryMs = nil,
			}
		end
		local h = H7Test.new()
		h:Stub("Plugins", "List", {
			info("status", "h7/plugin_incompatible", "uses the 0.5 sessions API"),
			info("bad", "h7/plugin_error", "repeated errors"),
		})
		h:Start()
		h:Command("manager")
		local panel = h:Panel("plugins")
		assert(panel, "the Plugins panel")
		local ids: { [string]: boolean } = {}
		for _, e in panel.Elements do
			ids[e.Id] = true
		end
		expect(ids["problems"]):toBe(true)
		expect(ids["log-bad"]):toBe(true)
		expect(ids["log-status"]):toBeNil()
		expect(#h:Calls("Plugins")).never:toBe(0)
		expect(h:Refused()):toEqual({})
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
