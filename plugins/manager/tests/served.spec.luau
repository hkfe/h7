--!strict
-- /plugins on what H7 0.5.0 serves: Plugins.All, Costs, Log, Health and
-- the writes, while Registry, Detail, SettingsOf, SaveSettings, KeysOf,
-- Rebind, Grants and Revoke throw h7/unavailable. The manager shows what
-- it can and says what is missing; no key fails.

local PREVIEW = { "Registry", "Detail", "SettingsOf", "SaveSettings", "KeysOf", "Rebind", "Grants", "Revoke" }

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
	return (p :: any) :: PluginInfo
end

local INSTALLED = {
	info("git", { Description = "branch, changes, ahead/behind" }),
	info("agents", { Description = "threads list, plan, subagent cards" }),
	info("discord", { State = "disabled", LoadMs = nil }),
}

-- A started manager on H7 0.5.0's Plugins, at /plugins args.
local function open(args: string?): (H7TestHarness, FakeWindow)
	local h = H7Test.new()
	h.Plugins:Set(INSTALLED)
	h.Plugins:Unavailable(PREVIEW)
	h.Plugins:SetHealth("git", { { Text = "git found on PATH (2.47)" } } :: { HealthCheck })
	h.Plugins:SetLog({
		{ AtMs = 43260000, Seq = 1, Level = "info", Plugin = "git", Text = "watching /work/h7 (main)" },
	})
	local win = h:Window({ Columns = 100 })
	h:Start()
	win:Command("/plugins" .. (if args then " " .. args else ""))
	return h, win
end

describe("/plugins on H7 0.5.0", function()
	-- parity: P-MANAGER-01
	it("lists the installed plugins from Plugins.All", function()
		local _, win = open()
		local front = win:Front()
		expect(front):toContain("[Installed 3] Browse ?  Updates  Profile  Logs")
		expect(front):toContain("git")
		expect(front):toContain("– discord")
	end)

	it("says Browse and Updates are not served here, and what works instead", function()
		local _, win = open("browse")
		expect(win:Front()):toContain("Browsing the registry here is not available in this H7 yet.")
		expect(win:Front()):toContain("h7 plugin search <words>")
		win:Press("tab")
		expect(win:Front()):toContain("Listing updates here is not available in this H7 yet.")
		expect(win:Front()).never:toContain("could not be read")
	end)

	it("updates from Installed with u, leaving it to H7 to find the update", function()
		local h, win = open("agents")
		win:Press("u")
		expect(h.Plugins.Calls):toEqual({ "Update agents" })
		expect(win:Front()):toContain("updating agents")
		h.Plugins:Step("agents", "failed", "agents has no update")
		expect(win:Front()):toContain("agents not updated: agents has no update")
	end)

	it("updates every plugin with U", function()
		local h, win = open("updates")
		win:Press("U")
		expect(h.Plugins.Calls):toEqual({ "Update" })
		expect(win:Front()):toContain("Every plugin is up to date.")
	end)

	it("turns a plugin on or off and reloads it", function()
		local h, win = open("git")
		win:Press("d")
		expect(win:Front()):toContain("git turned off")
		win:Press("r")
		expect(h.Plugins.Calls):toEqual({ "Enable git false", "Reload git" })
		expect(win:Front()):toContain("git reloaded")
	end)

	it("opens a page with health and log, saying what is not served", function()
		local h, win = open("git")
		win:Press("enter")
		local front = win:Front()
		expect(front):toContain("h7 plugins › git 0.5.0  ◆ official")
		expect(front):toContain("The README and permissions are not available in this H7 yet.")
		expect(front):toContain("Settings")
		expect(front):toContain("not available in this H7 yet; config.toml [plugins.git] holds them")
		expect(front):toContain("git found on PATH (2.47)")
		expect(front):toContain("watching /work/h7 (main)")
		expect(front).never:toContain("could not be read")
		expect(h.Plugins.Calls):toEqual({ "Health git" })
	end)

	it("says settings and keys cannot be changed here", function()
		local _, win = open("git")
		win:Press("enter")
		win:Press("s")
		expect(win:Front()):toContain("Settings here are not available in this H7 yet")
		win:Press("enter")
		expect(win:Front()):toContain("Rebinding keys here is not available in this H7 yet")
	end)

	it("says so in the note when H7 refuses a write, instead of failing the key", function()
		local h, win = open("git")
		h.Plugins:Unavailable({ "Reload", "Update", "Enable" })
		win:Press("r")
		expect(win:Front()):toContain("git did not reload: not available in this H7 yet")
		win:Press("u")
		expect(win:Front()):toContain("git not updated: not available in this H7 yet")
		win:Press("d")
		expect(win:Front()):toContain("git not turned off: not available in this H7 yet")
	end)
end)
