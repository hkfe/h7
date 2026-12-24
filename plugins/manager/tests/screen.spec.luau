--!strict
-- /plugins as the user sees it: the tabs, the Installed and Browse lists,
-- Updates, the filter and the list keys. Parity rows P-MANAGER-01 and
-- P-MANAGER-03, and the list half of P-MANAGER-02 (d, u, x, r).

local function info(name: string, over: { [string]: any }?): PluginInfo
	local p: { [string]: any } = {
		Name = name,
		Version = "0.5.0",
		Description = name .. " does things",
		Tier = "official",
		State = "loaded",
		Dev = false,
		Services = {},
		LoadMs = 1.2,
	}
	for k, v in over or {} do
		p[k] = v
	end
	-- Only a loaded plugin has a load time, unless the test gives one.
	if p.State ~= "loaded" and not (over and over.LoadMs) then
		p.LoadMs = nil
	end
	return (p :: any) :: PluginInfo
end

local function entry(name: string, over: { [string]: any }?): RegistryEntry
	local e: { [string]: any } = {
		Name = name,
		Version = "0.5.0",
		Description = name .. " from the registry",
		Tier = "community",
		Categories = {},
		Services = {},
	}
	for k, v in over or {} do
		e[k] = v
	end
	return (e :: any) :: RegistryEntry
end

local INSTALLED = {
	info("git", { Description = "branch, changes, ahead/behind" }),
	info("agents", { Description = "threads list, plan, subagent cards", LoadMs = 4.1 }),
	info("usage", { State = "lazy", Description = "/usage: tokens and costs" }),
	info("discord", { State = "disabled", Description = "Discord Rich Presence" }),
	info("my-weather", {
		Version = "0.2.1",
		Tier = "community",
		State = "off",
		Why = "repeated errors",
	}),
}

local REGISTRY = {
	entry("git", { Tier = "official", Installed = "0.5.0" }),
	entry("agents", { Tier = "official", Installed = "0.5.0", Version = "0.5.1", Note = "fix: cards flicker" }),
	entry("lazygit-pane", { Version = "1.3.0", Tier = "verified", Description = "lazygit-style status split" }),
	entry("git-stash", { Version = "0.2.0", Description = "/stash: list, apply and drop stashes" }),
}

-- A started manager with the plugins above, and its window.
local function open(args: string?): (H7TestHarness, FakeWindow)
	local h = H7Test.new()
	h.Plugins:Set(INSTALLED)
	h.Plugins:SetRegistry(REGISTRY)
	local win = h:Window({ Columns = 100 })
	h:Start()
	win:Command("/plugins" .. (if args then " " .. args else ""))
	return h, win
end

local function lines(text: string): { string }
	return string.split(text, "\n")
end

-- The index of the first line containing part, or 0.
local function at(text: string, part: string): number
	for i, line in lines(text) do
		if string.find(line, part, 1, true) then
			return i
		end
	end
	return 0
end

describe("/plugins", function()
	-- parity: P-MANAGER-01
	it("opens on Installed, problems first", function()
		local _, win = open()
		local front = win:Front()
		expect(lines(front)[1]):toBe("h7 plugins")
		expect(lines(front)[2]):toBe("[Installed 5] Browse 4  Updates 1  Profile  Logs")
		expect(at(front, "my-weather")):toBe(at(front, "/ filter") + 1)
		expect(at(front, "▶ ✗ my-weather")).never:toBe(0)
		expect(at(front, "agents") < at(front, "git ")):toBe(true)
		expect(at(front, "git ") < at(front, "usage")):toBe(true)
		expect(at(front, "usage") < at(front, "discord")):toBe(true)
		expect(front):toContain("my-weather  0.2.1  community   off       —       repeated errors")
		expect(front):toContain("agents      0.5.0  ◆ official  loaded    4.1 ms  threads list, plan, subagent cards")
		expect(front):toContain("○ usage")
		expect(front):toContain("– discord")
		expect(front):toContain("u update  U update all  x remove  d on/off  r reload  / filter  ? help  q close")
	end)

	-- parity: P-MANAGER-01
	it("moves between tabs with tab, shift+tab and the numbers", function()
		local _, win = open()
		win:Press("tab")
		expect(win:Front()):toContain("[Browse 4]")
		win:Press("tab")
		expect(win:Front()):toContain("[Updates 1]")
		win:Press("shift+tab")
		win:Press("shift+tab")
		win:Press("shift+tab")
		expect(win:Front()):toContain("[Logs]")
		win:Press("1")
		expect(win:Front()):toContain("[Installed 5]")
		win:Press("4")
		expect(win:Front()):toContain("[Profile]")
	end)

	it("opens the tab and filter the command names", function()
		local _, win = open("browse stash")
		local front = win:Front()
		expect(front):toContain("[Browse 4]")
		expect(front):toContain("/ stash")
		expect(front):toContain("git-stash  0.2.0  community  /stash: list, apply and drop stashes")
		expect(front).never:toContain("lazygit-pane")
	end)

	-- parity: P-MANAGER-03
	it("filters as you type", function()
		local _, win = open()
		win:Press("/")
		win:Type("wea")
		local front = win:Front()
		expect(front):toContain("my-weather")
		expect(front).never:toContain("agents")
		win:Type("x")
		expect(win:Front()):toContain("No plugin matches “weax”.")
	end)

	it("types every key into the filter until enter, even d, r and 1", function()
		local h, win = open()
		win:Press("/")
		for _, k in { "d", "r", "1", "x", "q" } do
			win:Press(k)
		end
		expect(#h.Plugins.Calls):toBe(0)
		local front = win:Front()
		expect(front):toContain("[Installed 5]")
		expect(front):toContain("/ dr1xq")
		expect(front):toContain("No plugin matches “dr1xq”.")
		for _ = 1, 5 do
			win:Press("backspace")
		end
		win:Press("d")
		win:Press("i")
		win:Type("s")
		expect(win:Front()):toContain("/ dis")
		win:Press("enter")
		win:Press("d")
		expect(h.Plugins.Calls):toEqual({ "Enable discord true" })
		win:Press("1")
		expect(win:Front()):toContain("/ dis")
	end)

	it("starts a new /plugins with the filter closed", function()
		local h, win = open()
		win:Press("/")
		win:Press("q")
		win:Command("/plugins")
		win:Press("d")
		expect(h.Plugins.Calls):toEqual({ "Enable my-weather true" })
	end)

	it("keeps the filter across tabs", function()
		local _, win = open()
		win:Press("/")
		win:Type("lazy")
		win:Press("enter")
		win:Press("2")
		local front = win:Front()
		expect(front):toContain("lazygit-pane")
		expect(front).never:toContain("git-stash")
	end)

	it("reads the registry again when jobs finish during a read", function()
		local h = H7Test.new()
		local before = {
			entry("agents", { Installed = "0.5.0", Version = "0.5.1" }),
			entry("git", { Installed = "0.5.0", Version = "0.5.1" }),
		}
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(before)
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins updates")
		expect(win:Front()):toContain("Updates 2")
		win:Press("U")
		h.Plugins:HoldRegistry(true)
		h.Plugins:Step("agents", "done")
		h.Plugins:SetRegistry({
			entry("agents", { Installed = "0.5.1", Version = "0.5.1" }),
			entry("git", { Installed = "0.5.0", Version = "0.5.1" }),
		})
		h.Plugins:Step("git", "done")
		h.Plugins:SetRegistry({
			entry("agents", { Installed = "0.5.1", Version = "0.5.1" }),
			entry("git", { Installed = "0.5.1", Version = "0.5.1" }),
		})
		h.Plugins:HoldRegistry(false)
		local front = win:Front()
		expect(front):toContain("Every plugin is up to date.")
		expect(front).never:toContain("Updates 2")
	end)

	it("lists updates with their notes", function()
		local _, win = open("updates")
		local front = win:Front()
		expect(front):toContain("agents  0.5.0 → 0.5.1  fix: cards flicker")
		expect(front).never:toContain("lazygit-pane")
		expect(front):toContain("u update  U update all  / filter  ? help  q close")
	end)

	-- parity: P-MANAGER-04
	it("marks an update that adds permissions, as H7 asks before it installs", function()
		local h = H7Test.new()
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(REGISTRY)
		h.Plugins:SetDetail(
			"agents",
			{
				Name = "agents",
				Version = "0.5.1",
				Installed = "0.5.0",
				Captures = {},
				Permissions = {},
				PermissionDiff = {
					{
						Change = "added",
						Permission = {
							Service = "net",
							Scopes = { "api.example.com" },
							Text = "Talks to api.example.com",
							Sensitivity = "sensitive",
						},
					},
				},
			} :: PluginDetail
		)
		local win = h:Window({ Columns = 120 })
		h:Start()
		win:Command("/plugins updates")
		expect(h.Plugins.Calls):toEqual({ "Detail agents 0.5.1" })
		expect(win:Front()):toContain(
			"agents  0.5.0 → 0.5.1  fix: cards flicker  permissions: + Net (api.example.com)  H7 asks on update"
		)
		win:Press("u")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Update agents")
		h.Plugins:Step("agents", "confirming")
		expect(win:Front()):toContain("updating agents  ▰▰▰▰▱▱ confirming: answer H7's prompt")
		h.Plugins:Step("agents", "declined")
		expect(win:Front()):toContain("agents not updated: declined, nothing changed")
	end)

	it("reads an update's permissions only when Updates shows, once per version", function()
		local h, win = open()
		expect(h.Plugins.Calls):toEqual({})
		win:Press("3")
		win:Press("1")
		win:Press("3")
		expect(h.Plugins.Calls):toEqual({ "Detail agents 0.5.1" })
		-- No detail for it: no mark, the note alone.
		expect(win:Front()):toContain("agents  0.5.0 → 0.5.1  fix: cards flicker")
		expect(win:Front()).never:toContain("H7 asks on update")
	end)

	it("lists updates without the mark on an H7 that does not serve Detail", function()
		local h = H7Test.new()
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(REGISTRY)
		h.Plugins:Unavailable({ "Detail" })
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins updates")
		expect(win:Front()):toContain("agents  0.5.0 → 0.5.1  fix: cards flicker")
		expect(win:Front()).never:toContain("H7 asks on update")
	end)

	it("says when the registry cannot be read, and reads it again on r", function()
		local h = H7Test.new()
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(h7:Error("registry_failed", { why = "offline" }))
		local win = h:Window()
		h:Start()
		win:Command("/plugins browse")
		expect(win:Front()):toContain("Browse ?")
		expect(win:Front()):toContain("The registry could not be read: registry_failed. r tries again.")
		h.Plugins:SetRegistry(REGISTRY)
		win:Press("r")
		expect(win:Front()):toContain("[Browse 4]")
		expect(win:Front()):toContain("lazygit-pane")
	end)

	it("follows the plugins as they change", function()
		local h, win = open()
		local more = table.clone(INSTALLED)
		table.insert(more, info("hello", { Version = "0.0.1", Tier = "unverified", Dev = true }))
		h.Plugins:Set(more)
		local front = win:Front()
		expect(front):toContain("[Installed 6]")
		expect(front):toContain("● hello       dev    unverified")
	end)

	it("closes on q", function()
		local _, win = open()
		win:Press("q")
		expect(win:Front()):toBe("")
	end)
end)

describe("list keys", function()
	-- parity: P-MANAGER-02
	it("turns the selected plugin on or off with d", function()
		local h, win = open()
		win:Press("/")
		win:Type("discord")
		win:Press("enter")
		win:Press("d")
		expect(h.Plugins.Calls):toEqual({ "Enable discord true" })
		expect(win:Front()):toContain("● discord")
		win:Press("d")
		expect(h.Plugins.Calls[2]):toBe("Enable discord false")
		expect(win:Front()):toContain("– discord")
	end)

	-- parity: P-MANAGER-02
	it("removes only after a second x", function()
		local h, win = open()
		win:Press("/")
		win:Type("usage")
		win:Press("enter")
		win:Press("x")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("x again removes usage")
		win:Press("x")
		expect(h.Plugins.Calls):toEqual({ "Remove usage" })
		expect(win:Front()):toContain("removing usage")
		h.Plugins:Step("usage", "done")
		expect(win:Front()):toContain("usage removed")
	end)

	it("forgets a pending remove on any other key", function()
		local h, win = open()
		win:Press("x")
		win:Press("tab")
		win:Press("1")
		expect(win:Front()).never:toContain("x again removes")
		win:Press("x")
		expect(#h.Plugins.Calls):toBe(0)
	end)

	it("forgets a pending remove when /plugins runs again", function()
		local h, win = open()
		win:Press("x")
		win:Command("/plugins")
		expect(win:Front()).never:toContain("x again removes")
		win:Press("x")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("x again removes my-weather")
	end)

	it("does not start a second job for a plugin with one running", function()
		local h, win = open()
		win:Press("/")
		win:Type("agents")
		win:Press("enter")
		win:Press("u")
		win:Press("u")
		expect(h.Plugins.Calls):toEqual({ "Update agents" })
		expect(win:Front()):toContain("Still updating agents")
		win:Command("/plugins updates")
		win:Press("U")
		expect(h.Plugins.Calls):toEqual({ "Update agents", "Detail agents 0.5.1" })
		expect(win:Front()):toContain("Still updating agents; U works when it is done")
		h.Plugins:Step("agents", "done")
		win:Press("U")
		expect(h.Plugins.Calls[3]):toBe("Update")
	end)

	it("does not install twice while an install runs", function()
		local h, win = open("browse lazygit")
		win:Press("i")
		win:Press("i")
		expect(h.Plugins.Calls):toEqual({ "Install lazygit-pane" })
		expect(win:Front()):toContain("Still installing lazygit-pane")
	end)

	-- parity: P-MANAGER-02
	it("shows an update's progress in the band", function()
		local h, win = open()
		win:Press("/")
		win:Type("agents")
		win:Press("enter")
		win:Press("u")
		expect(h.Plugins.Calls):toEqual({ "Update agents" })
		expect(win:Front()):toContain("updating agents  ▰▱▱▱▱▱ fetching")
		h.Plugins:Step("agents", "verifying")
		expect(win:Front()):toContain("updating agents  ▰▰▱▱▱▱ verifying")
		h.Plugins:Step("agents", "failed", "the signature does not match")
		expect(win:Front()):toContain("agents not updated: the signature does not match")
		expect(win:Front()).never:toContain("updating agents")
	end)

	it("says when a plugin has no update instead of updating it", function()
		local h, win = open()
		win:Press("/")
		win:Type("my-weather")
		win:Press("enter")
		win:Press("u")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("my-weather has no update")
	end)

	it("does not update from Installed before the registry is read", function()
		local h = H7Test.new()
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(REGISTRY)
		h.Plugins:HoldRegistry(true)
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins agents")
		win:Press("u")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("Reading the registry…")
		h.Plugins:HoldRegistry(false)
		win:Press("u")
		expect(h.Plugins.Calls):toEqual({ "Update agents" })
	end)

	it("does not update from Installed when the registry failed", function()
		local h = H7Test.new()
		h.Plugins:Set(INSTALLED)
		h.Plugins:SetRegistry(h7:Error("registry_failed", { why = "offline" }))
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins agents")
		win:Press("u")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("The registry could not be read: registry_failed. r tries again.")
	end)

	it("updates every plugin with U", function()
		local h, win = open("updates")
		win:Press("U")
		expect(h.Plugins.Calls):toEqual({ "Detail agents 0.5.1", "Update" })
		expect(win:Front()):toContain("updating agents")
	end)

	it("installs from Browse with i", function()
		local h, win = open("browse lazygit")
		win:Press("i")
		expect(h.Plugins.Calls):toEqual({ "Install lazygit-pane" })
		h.Plugins:Step("lazygit-pane", "confirming")
		expect(win:Front()):toContain("installing lazygit-pane  ▰▰▰▰▱▱ confirming")
		h.Plugins:Step("lazygit-pane", "declined")
		expect(win:Front()):toContain("lazygit-pane not installed: declined")
	end)

	it("does not install what is installed", function()
		local h, win = open("browse")
		win:Press("i")
		expect(#h.Plugins.Calls):toBe(0)
		expect(win:Front()):toContain("agents is installed")
	end)

	-- parity: P-MANAGER-02
	it("reloads the selected plugin with r", function()
		local h, win = open()
		win:Press("r")
		expect(h.Plugins.Calls):toEqual({ "Reload my-weather" })
		expect(win:Front()):toContain("my-weather reloaded")
	end)

	it("shows the keys on ?", function()
		local _, win = open()
		win:Press("?")
		local front = win:Front()
		expect(front):toContain("tab/shift+tab or 1-5  switch tabs")
		win:Press("?")
		expect(win:Front()).never:toContain("switch tabs")
	end)
end)
