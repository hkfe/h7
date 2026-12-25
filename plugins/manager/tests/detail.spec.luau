--!strict
-- The detail page (spec 15.3): enter on a list opens it. README and text
-- captures, settings, keys, permissions with their diff, install grants,
-- health and the last log lines; s, u, d, r, c, l and i act on its plugin.
-- Parity rows: the c, l and s half of P-MANAGER-02, and the permission
-- diff of P-MANAGER-04 as the page shows it.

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

local function perm(service: string, scopes: { string }, text: string): Permission
	return {
		Service = service,
		Scopes = scopes,
		Text = text,
		Sensitivity = if service == "basic" then "basic" else "sensitive",
	}
end

local BASIC = perm("basic", {}, "draws UI, reads its own settings")
local GIT_READ = perm("git", { "read" }, "Reads the git status of your threads' folders")
local FS_READ = perm("fs", { "read" }, "Reads files")
local NET = perm("net", { "api.example.com" }, "Talks to api.example.com")

local INSTALLED = {
	info("git", { Description = "branch, changes, ahead/behind" }),
	info("agents", { Description = "threads list, plan, subagent cards", LoadMs = 4.1 }),
	info("my-weather", { Version = "0.2.1", Tier = "community", State = "off", Why = "repeated errors", LoadMs = nil }),
}

local REGISTRY = {
	entry("git", { Tier = "official", Installed = "0.5.0" }),
	entry("agents", { Tier = "official", Installed = "0.5.0", Version = "0.5.1", Note = "fix: cards flicker" }),
	entry("lazygit-pane", { Version = "1.3.0", Tier = "verified", Description = "lazygit-style status split" }),
}

local GIT_DETAIL: PluginDetail = {
	Name = "git",
	Version = "0.5.0",
	Installed = "0.5.0",
	Readme = "# git\n\nThe folder's git branch at the right of the top line.",
	Captures = { { Name = "dirty.txt", Text = "feature/login ●3 ↑2" } },
	Permissions = { BASIC, GIT_READ },
	Previous = "0.4.0",
	PreviousDiff = {
		{ Change = "added", Permission = GIT_READ },
		{ Change = "removed", Permission = FS_READ },
	},
}

local function field(key: string, over: { [string]: any }): SettingField
	local f: { [string]: any } = {
		Key = key,
		Type = "bool",
		Title = key,
		Advanced = false,
		IsSet = false,
		Optional = false,
		Folder = false,
	}
	for k, v in over do
		f[k] = v
	end
	return (f :: any) :: SettingField
end

local GIT_SETTINGS: SettingsForm = {
	Rev = "r1",
	Fields = {
		field("count", { Title = "Count changed files", Default = true }),
		field("remote", { Type = "string", Title = "Remote", Default = "origin" }),
	},
}

local GIT_KEYS: { Binding } = {
	{
		Action = "git.panel",
		Keys = { "ctrl+g" },
		Mode = "composer",
		Desc = "git panel",
		Source = "default",
		Conflicts = { "lazygit.open" },
	},
}

local function harness(): H7TestHarness
	local h = H7Test.new()
	h.Plugins:Set(INSTALLED)
	h.Plugins:SetRegistry(REGISTRY)
	h.Plugins:SetDetail("git", GIT_DETAIL)
	h.Plugins:SetHealth("git", { { Text = "git found on PATH (2.47)" } } :: { HealthCheck })
	h.Plugins:SetSettings("git", GIT_SETTINGS)
	h.Plugins:SetKeys("git", GIT_KEYS)
	h.Plugins:SetLog({
		{ AtMs = 43260000, Seq = 1, Level = "info", Plugin = "git", Text = "watching /work/h7 (main)" },
		{ AtMs = 43320000, Seq = 2, Level = "warn", Plugin = "git", Text = "slow status" },
		{ AtMs = 43330000, Seq = 3, Level = "info", Plugin = "agents", Text = "not this one" },
	})
	return h
end

-- /plugins with args, then enter on the first row: the page.
local function page(args: string, h: H7TestHarness?): (H7TestHarness, FakeWindow)
	local hh = h or harness()
	local win = hh:Window({ Columns = 100 })
	hh:Start()
	win:Command("/plugins " .. args)
	win:Press("enter")
	return hh, win
end

describe("the detail page", function()
	it("opens on enter with the README, a capture and the plugin's header", function()
		local _, win = page("git")
		local front = win:Front()
		expect(front):toContain("h7 plugins › git 0.5.0  ◆ official")
		expect(front):toContain("README")
		expect(front):toContain("The folder's git branch at the right of the top line.")
		expect(front):toContain("screenshot assets/dirty.txt")
		expect(front):toContain("feature/login ●3 ↑2")
		expect(front):toContain("s settings  u update  d on/off  r reload  c check  l log  tab next pane  esc back")
	end)

	it("shows the permissions and what changed since the previous version", function()
		local _, win = page("git")
		local front = win:Front()
		expect(front):toContain("Permissions")
		expect(front):toContain("Basic  draws UI, reads its own settings")
		expect(front):toContain("Git (read)  Reads the git status of your threads' folders")
		expect(front):toContain("since 0.4.0: + Git (read)  − Fs (read)")
	end)

	it("shows the health checks and the cost counters", function()
		local h = harness()
		h.Plugins:SetCosts({
			git = {
				LoadMs = 1.2,
				Calls = 10,
				TotalMs = 5,
				RecomputesPerSec = 0.05,
				MemoryBytes = 629146,
				MemoryLimit = 67108864,
				Entries = {
					{ Kind = "event", Name = "Sessions.Opened", Count = 14, MaxMs = 1, TotalMs = 3 },
					{ Kind = "key", Name = "git.panel", Count = 20, MaxMs = 1, TotalMs = 2 },
				},
				Errors = 0,
				Overruns = 0,
			},
		})
		local _, win = page("git", h)
		local front = win:Front()
		expect(front):toContain("Health  c to re-run")
		expect(front):toContain("✓ loaded in 1.2 ms")
		expect(front):toContain("✓ git found on PATH (2.47)")
		expect(front):toContain("✓ 0 errors, 0 overruns since start")
		expect(front):toContain("heap 0.6 / 64 MiB · 3 recomputes/min")
		expect(front):toContain("events: Sessions.Opened 14")
		expect(front).never:toContain("git.panel 20")
		expect(h.Plugins.Calls):toEqual({ "Detail git 0.5.0", "Health git" })
	end)

	it("shows the cost counters H7 0.5.0 gives, without recomputes", function()
		local h = harness()
		h.Plugins:SetCosts({
			git = ({
				LoadMs = 1.2,
				MemoryBytes = 629146,
				MemoryLimit = 67108864,
				Entries = { { Kind = "event", Name = "Sessions.Opened", Count = 14, MaxMs = 1 } },
				Errors = 0,
				Overruns = 0,
			} :: any) :: PluginCost,
		})
		local _, win = page("git", h)
		local front = win:Front()
		expect(front):toContain("✓ 0 errors, 0 overruns since start")
		expect(front):toContain("heap 0.6 / 64 MiB")
		expect(front).never:toContain("recomputes/min")
		expect(front):toContain("events: Sessions.Opened 14")
	end)

	it("says why a plugin is off, and marks failed checks", function()
		local h = harness()
		h.Plugins:SetDetail(
			"my-weather",
			{ Name = "my-weather", Version = "0.2.1", Captures = {}, Permissions = {} } :: PluginDetail
		)
		h.Plugins:SetHealth(
			"my-weather",
			{
				{ Level = "warn", Text = "no API key" },
				{ Level = "error", Text = "the forecast host is down", Code = "net" },
			} :: { HealthCheck }
		)
		local _, win = page("my-weather", h)
		local front = win:Front()
		expect(front):toContain("✗ off: repeated errors")
		expect(front):toContain("! no API key")
		expect(front):toContain("✗ the forecast host is down")
		expect(front):toContain("No README.")
	end)

	-- parity: P-MANAGER-02
	it("re-runs the checks on c", function()
		local h, win = page("git")
		h.Plugins:SetHealth("git", { { Level = "error", Text = "git not found" } } :: { HealthCheck })
		win:Press("c")
		expect(h.Plugins.Calls):toEqual({ "Detail git 0.5.0", "Health git", "Health git" })
		expect(win:Front()):toContain("✗ git not found")
	end)

	-- parity: P-MANAGER-02
	it("shows the last log lines, and all of them on l", function()
		local _, win = page("git")
		local front = win:Front()
		expect(front):toContain("Log (last 5)  l for all")
		expect(front):toContain("12:02 warn: slow status")
		expect(front):toContain("12:01 watching /work/h7 (main)")
		expect(front).never:toContain("not this one")
		win:Press("l")
		expect(win:Front()):toContain("Log  l for the last 5")
	end)

	it("opens at the log on l from the list", function()
		local h = harness()
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins git")
		win:Press("l")
		expect(win:Front()):toContain("Log  l for the last 5")
	end)

	it("opens the page and runs the checks on c from the list", function()
		local h = harness()
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins git")
		win:Press("c")
		local front = win:Front()
		expect(front):toContain("h7 plugins › git 0.5.0  ◆ official")
		expect(front):toContain("✓ git found on PATH (2.47)")
		expect(h.Plugins.Calls):toEqual({ "Detail git 0.5.0", "Health git" })
	end)

	it("opens at the log on l from Updates, but not on s", function()
		local h = harness()
		local win = h:Window({ Columns = 100 })
		h:Start()
		win:Command("/plugins updates")
		win:Press("s")
		expect(win:Front()).never:toContain("Settings  ctrl+s saves")
		win:Press("l")
		expect(win:Front()):toContain("Log  l for the last 5")
	end)

	it("lists the plugin's keys with their conflicts, and its settings", function()
		local _, win = page("git")
		local front = win:Front()
		expect(front):toContain("Keys  enter to rebind")
		expect(front):toContain("ctrl+g  git panel  conflicts with lazygit.open")
		expect(front):toContain("Settings  s to change")
		expect(front):toContain("Count changed files  [x]")
		expect(front):toContain("Remote  origin")
	end)

	it("goes back to the list on esc", function()
		local _, win = page("git")
		win:Press("esc")
		expect(win:Front()):toContain("[Installed 3]")
	end)

	it("says when the details cannot be read", function()
		local h = harness()
		h.Plugins:SetDetail("git", h7:Error("detail_failed", { why = "gone" }))
		local _, win = page("git", h)
		expect(win:Front()):toContain("The details could not be read: detail_failed.")
	end)
end)

describe("detail page keys", function()
	it("turns the plugin off and reloads it", function()
		local h, win = page("git")
		win:Press("d")
		win:Press("r")
		expect(h.Plugins.Calls):toEqual({ "Detail git 0.5.0", "Health git", "Enable git false", "Reload git" })
		expect(win:Front()):toContain("git reloaded")
	end)

	it("updates from the page and shows the job", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{
				Name = "agents",
				Version = "0.5.0",
				Installed = "0.5.0",
				Captures = {},
				Permissions = { BASIC },
			} :: PluginDetail
		)
		local _, win = page("agents", h)
		win:Press("u")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Update agents")
		expect(win:Front()):toContain("updating agents")
	end)

	-- parity: P-MANAGER-02
	it("saves the settings form with s", function()
		local h, win = page("git")
		win:Press("s")
		win:Fill("Count changed files", false)
		win:Fill("Remote", "upstream")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git count=false remote=upstream r1")
		local front = win:Front()
		expect(front):toContain("git settings saved")
		expect(front):toContain("Count changed files  [ ]")
		expect(front):toContain("Remote  upstream")
	end)

	it("sends only the changed settings", function()
		local h, win = page("git")
		win:Press("s")
		win:Fill("Remote", "upstream")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git remote=upstream r1")
	end)

	it("shows the new values when config.toml changed while editing", function()
		local h, win = page("git")
		win:Press("s")
		win:Fill("Remote", "upstream")
		h.Plugins:SetSettings("git", {
			Rev = "r2",
			Fields = {
				field("count", { Title = "Count changed files", Default = true, Value = false, IsSet = true }),
				field("remote", { Type = "string", Title = "Remote", Default = "origin" }),
			},
		})
		win:Submit()
		local front = win:Front()
		expect(front):toContain(
			"config.toml changed while you edited; the form shows it now, with your changes. Save again."
		)
		expect(front):toContain("[ ] Count changed files")
		expect(front):toContain("Remote upstream")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git remote=upstream r2")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("says when config.toml replaced an edit", function()
		local h, win = page("git")
		win:Press("s")
		win:Fill("Remote", "upstream")
		h.Plugins:SetSettings("git", {
			Rev = "r2",
			Fields = {
				field("count", { Title = "Count changed files", Default = true }),
				field(
					"remote",
					{ Type = "string", Title = "Remote", Default = "origin", Value = "fork", IsSet = true }
				),
			},
		})
		win:Submit()
		local front = win:Front()
		expect(front):toContain("Remote now holds config.toml's value, not yours. Save again.")
		expect(front):toContain("Remote fork")
	end)

	it("saves a list of numbers as numbers", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("widths", { Type = "list", Title = "Widths", Item = { Type = "int" }, Default = { 1, 2 } }),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		win:Fill("Widths", "3, x")
		win:Submit()
		expect(win:Front()):toContain("Widths: \"x\" is not a whole number")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Health git")
		win:Fill("Widths", "3, 40")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git widths=3,40 r1")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("shows a list read-only when an item holds a comma", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("ignore", { Type = "list", Title = "Ignore", Value = { "*.{rs,toml}" }, IsSet = true }),
				field("remote", { Type = "string", Title = "Remote", Default = "origin" }),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		expect(win:Front()):toContain("Ignore  *.{rs,toml}  an item holds a comma; change it in config.toml")
		win:Fill("Remote", "fork")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git remote=fork r1")
	end)

	it("edits a list that has no value and no default", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = { field("ignore", { Type = "list", Title = "Ignore" }) },
		})
		local _, win = page("git", h)
		win:Press("s")
		expect(win:Front()).never:toContain("an item holds a comma")
		win:Fill("Ignore", "target, *.log")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git ignore=target,*.log r1")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("picks a list of enum items with a box per choice", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("show", {
					Type = "list",
					Title = "Show",
					Item = {
						Type = "enum",
						Choices = { { Value = "ahead", Label = "Ahead" }, { Value = "behind", Label = "Behind" } },
					},
					Default = { "ahead" },
				}),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		local front = win:Front()
		expect(front):toContain("[x] Show: Ahead")
		expect(front):toContain("[ ] Show: Behind")
		win:Fill("Show: Behind", true)
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git show=ahead,behind r1")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("puts settings under their group and hides advanced ones", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("count", { Title = "Count changed files", Group = "Status line" }),
				field("remote", { Type = "string", Title = "Remote", Default = "origin" }),
				field("poll", { Type = "int", Title = "Poll seconds", Default = 5, Advanced = true }),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		local front = win:Front()
		expect(front):toContain("Status line")
		expect(front):toContain("[ ] Show advanced settings")
		expect(front).never:toContain("Poll seconds")
		local remoteAt = string.find(front, "Remote origin", 1, true) or 0
		local groupAt = string.find(front, "Status line", 1, true) or 0
		expect(remoteAt < groupAt):toBe(true)
		win:Fill("Show advanced settings", true)
		expect(win:Front()):toContain("Poll seconds 5")
		win:Fill("Poll seconds", 9)
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git poll=9 r1")
	end)

	it("clears an optional setting to unset", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("remote", { Type = "string", Title = "Remote", Optional = true, Value = "fork", IsSet = true }),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		win:Fill("Remote", "")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git remote=null r1")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("saves 0 and the first choice for settings that start unset", function()
		local h = harness()
		h.Plugins:SetSettings("git", {
			Rev = "r1",
			Fields = {
				field("poll", { Type = "int", Title = "Poll seconds", Optional = true }),
				field("mode", {
					Type = "enum",
					Title = "Mode",
					Optional = true,
					Choices = { { Value = "fast", Label = "Fast" }, { Value = "full", Label = "Full" } },
				}),
			},
		})
		local _, win = page("git", h)
		win:Press("s")
		expect(win:Front()):toContain("Mode (not set)")
		win:Submit()
		expect(win:Front()):toContain("No setting changed")
		win:Press("s")
		win:Fill("Poll seconds", "1.5")
		win:Submit()
		expect(win:Front()):toContain("Poll seconds: \"1.5\" is not a whole number")
		win:Fill("Poll seconds", "0")
		win:Fill("Mode", "fast")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("SaveSettings git mode=fast poll=0 r1")
		expect(win:Front()):toContain("git settings saved")
	end)

	it("says when a plugin has no settings", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.0", Captures = {}, Permissions = {} } :: PluginDetail
		)
		local _, win = page("agents", h)
		win:Press("s")
		expect(win:Front()):toContain("agents has no settings")
	end)

	it("rebinds the selected action on enter", function()
		local h, win = page("git")
		win:Press("enter")
		expect(win:Front()):toContain("keys for git panel")
		win:Type("ctrl+shift+g")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Rebind git.panel ctrl+shift+g")
		expect(win:Front()):toContain("ctrl+shift+g  git panel")
	end)

	it("unbinds on none and goes back to the default on default", function()
		local h, win = page("git")
		win:Press("enter")
		win:Type("none")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Rebind git.panel none")
		win:Press("enter")
		win:Type("default")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Rebind git.panel default")
	end)

	it("lists install grants and revokes one after a second x", function()
		local h = harness()
		h.Plugins:SetGrants("git", {
			{ Rule = "mcp__h7__git_status", Tool = "status", Scope = "global" },
		})
		local _, win = page("git", h)
		expect(win:Front()):toContain("Allowed without asking  x to revoke")
		expect(win:Front()):toContain("status  mcp__h7__git_status")
		win:Press("x")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Health git")
		win:Press("tab")
		win:Press("x")
		expect(win:Front()):toContain("x again revokes status")
		win:Press("x")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Revoke git mcp__h7__git_status")
		expect(win:Front()).never:toContain("mcp__h7__git_status")
	end)

	it("moves in the grants with the arrows after tab and revokes the one picked", function()
		local h = harness()
		h.Plugins:SetGrants("git", {
			{ Rule = "mcp__h7__git_status", Tool = "status", Scope = "global" },
			{ Rule = "mcp__h7__git_log", Tool = "log", Scope = "global" },
			{ Rule = "mcp__h7__git_diff", Tool = "diff", Scope = "global" },
		})
		local _, win = page("git", h)
		win:Press("tab")
		win:Press("down")
		win:Press("x")
		expect(win:Front()):toContain("x again revokes log")
		win:Press("x")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Revoke git mcp__h7__git_log")
		local front = win:Front()
		expect(front).never:toContain("mcp__h7__git_log")
		expect(front):toContain("mcp__h7__git_status")
		expect(front):toContain("mcp__h7__git_diff")
		-- Back on the keys, the arrows leave the grants alone.
		win:Press("tab")
		win:Press("down")
		win:Press("tab")
		win:Press("down")
		win:Press("x")
		expect(win:Front()):toContain("x again revokes diff")
	end)

	it("says when a revoke fails and keeps the grant", function()
		local h = harness()
		h.Plugins:SetGrants("git", {
			{ Rule = "mcp__h7__git_status", Tool = "status", Scope = "global" },
		})
		h.Plugins:Fail(
			"Revoke",
			({ code = "h7/revoke_failed", message = "settings.json is read-only" } :: any) :: H7Error
		)
		local _, win = page("git", h)
		win:Press("tab")
		win:Press("x")
		win:Press("x")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Revoke git mcp__h7__git_status")
		local front = win:Front()
		expect(front):toContain("status not revoked: settings.json is read-only")
		expect(front):toContain("status  mcp__h7__git_status")
	end)

	it("says when H7 keeps a key for itself", function()
		local h = harness()
		h.Plugins:Fail("Rebind", ({ code = "h7/key_reserved", message = "ctrl+c is H7's" } :: any) :: H7Error)
		local _, win = page("git", h)
		win:Press("enter")
		win:Type("ctrl+c")
		win:Submit()
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Rebind git.panel ctrl+c")
		local front = win:Front()
		expect(front):toContain("H7 keeps that key for itself: ctrl+c is H7's")
		expect(front):toContain("ctrl+g  git panel")
	end)

	it("shows the plugin's own keys again after default", function()
		local _, win = page("git")
		win:Press("enter")
		win:Type("ctrl+shift+g")
		win:Submit()
		expect(win:Front()):toContain("ctrl+shift+g  git panel")
		win:Press("enter")
		win:Type("default")
		win:Submit()
		local front = win:Front()
		expect(front):toContain("git panel back to its own keys")
		expect(front):toContain("ctrl+g  git panel")
		expect(front).never:toContain("ctrl+shift+g")
	end)
end)

describe("pages from the registry", function()
	it("shows an uninstalled plugin with i to install", function()
		local h = harness()
		h.Plugins:SetDetail(
			"lazygit-pane",
			{
				Name = "lazygit-pane",
				Version = "1.3.0",
				Readme = "lazygit in a split",
				Captures = {},
				Permissions = { BASIC, NET },
			} :: PluginDetail
		)
		local _, win = page("browse lazygit", h)
		local front = win:Front()
		expect(front):toContain("h7 plugins › lazygit-pane 1.3.0  ✓ verified")
		expect(front):toContain("lazygit in a split")
		expect(front):toContain("Net (api.example.com)  Talks to api.example.com")
		expect(front):toContain("Not installed.")
		expect(front):toContain("i install  esc back")
		expect(front).never:toContain("Health")
		win:Press("i")
		expect(h.Plugins.Calls):toEqual({ "Detail lazygit-pane", "Install lazygit-pane" })
		expect(win:Front()):toContain("installing lazygit-pane")
	end)

	it("runs the checks once an install from the page ends", function()
		local h = harness()
		h.Plugins:SetDetail(
			"lazygit-pane",
			{
				Name = "lazygit-pane",
				Version = "1.3.0",
				Captures = {},
				Permissions = { BASIC },
			} :: PluginDetail
		)
		h.Plugins:SetHealth("lazygit-pane", { { Text = "lazygit found on PATH" } } :: { HealthCheck })
		local _, win = page("browse lazygit", h)
		win:Press("i")
		local list = table.clone(INSTALLED)
		table.insert(list, info("lazygit-pane", { Version = "1.3.0", Tier = "verified" }))
		h.Plugins:Set(list)
		h.Plugins:Step("lazygit-pane", "done")
		-- Once when the list shows it, again when the job ends.
		expect(h.Plugins.Calls):toEqual({
			"Detail lazygit-pane",
			"Install lazygit-pane",
			"Detail lazygit-pane",
			"Health lazygit-pane",
			"Detail lazygit-pane",
			"Health lazygit-pane",
		})
		local front = win:Front()
		expect(front):toContain("✓ lazygit found on PATH")
		expect(front).never:toContain("checking…")
	end)

	it("follows a plugin another client installs", function()
		local h = harness()
		h.Plugins:SetDetail(
			"lazygit-pane",
			{
				Name = "lazygit-pane",
				Version = "1.3.0",
				Captures = {},
				Permissions = { BASIC },
			} :: PluginDetail
		)
		h.Plugins:SetHealth("lazygit-pane", { { Text = "lazygit found on PATH" } } :: { HealthCheck })
		local _, win = page("browse lazygit", h)
		expect(win:Front()):toContain("Not installed.")
		local list = table.clone(INSTALLED)
		table.insert(list, info("lazygit-pane", { Version = "1.3.0", Tier = "verified" }))
		h.Plugins:Set(list)
		expect(h.Plugins.Calls):toEqual({ "Detail lazygit-pane", "Detail lazygit-pane", "Health lazygit-pane" })
		local front = win:Front()
		expect(front).never:toContain("Not installed.")
		expect(front):toContain("✓ lazygit found on PATH")
		expect(front):toContain("s settings  u update")
	end)

	it("runs the checks again once an update ends", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.0", Installed = "0.5.0", Captures = {}, Permissions = {} } :: PluginDetail
		)
		h.Plugins:SetHealth("agents", { { Text = "old check" } } :: { HealthCheck })
		local _, win = page("agents", h)
		win:Press("u")
		h.Plugins:SetHealth("agents", { { Text = "new check" } } :: { HealthCheck })
		h.Plugins:Step("agents", "done")
		expect(h.Plugins.Calls[#h.Plugins.Calls]):toBe("Health agents")
		local front = win:Front()
		expect(front):toContain("✓ new check")
		expect(front).never:toContain("old check")
	end)

	it("describes the new version once the list shows the update", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.0", Installed = "0.5.0", Captures = {}, Permissions = {} } :: PluginDetail
		)
		local _, win = page("agents", h)
		win:Press("u")
		-- The job ends before the list moves: 0.5.0 is now the older one.
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.0", Installed = "0.5.1", Captures = {}, Permissions = {} } :: PluginDetail
		)
		h.Plugins:Step("agents", "done")
		expect(h.Plugins.Calls[#h.Plugins.Calls - 1]):toBe("Detail agents 0.5.0")
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.1", Installed = "0.5.1", Captures = {}, Permissions = {} } :: PluginDetail
		)
		local list = table.clone(INSTALLED)
		list[2] = info("agents", { Version = "0.5.1" })
		h.Plugins:Set(list)
		expect(table.find(h.Plugins.Calls, "Detail agents 0.5.1")).never:toBeNil()
		local front = win:Front()
		expect(front):toContain("h7 plugins › agents 0.5.1  ◆ official")
		expect(front).never:toContain("0.5.1 → 0.5.0")
	end)

	it("follows an update another client makes", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.0", Installed = "0.5.0", Captures = {}, Permissions = {} } :: PluginDetail
		)
		local _, win = page("agents", h)
		h.Plugins:SetDetail(
			"agents",
			{ Name = "agents", Version = "0.5.1", Installed = "0.5.1", Captures = {}, Permissions = {} } :: PluginDetail
		)
		local list = table.clone(INSTALLED)
		list[2] = info("agents", { Version = "0.5.1" })
		h.Plugins:Set(list)
		expect(h.Plugins.Calls):toEqual({
			"Detail agents 0.5.0",
			"Health agents",
			"Detail agents 0.5.1",
			"Health agents",
		})
		expect(win:Front()):toContain("h7 plugins › agents 0.5.1  ◆ official")
	end)

	-- parity: P-MANAGER-04
	it("shows an update's notes and its new permissions", function()
		local h = harness()
		h.Plugins:SetDetail(
			"agents",
			{
				Name = "agents",
				Version = "0.5.1",
				Installed = "0.5.0",
				Captures = {},
				Permissions = { BASIC, NET },
				PermissionDiff = { { Change = "added", Permission = NET } },
				Notes = "## 0.5.1\n\n- fix: cards flicker on resize",
			} :: PluginDetail
		)
		local _, win = page("updates", h)
		local front = win:Front()
		expect(front):toContain("h7 plugins › agents 0.5.0 → 0.5.1  ◆ official")
		expect(front):toContain("What's new")
		expect(front):toContain("- fix: cards flicker on resize")
		expect(front):toContain("in 0.5.1: + Net (api.example.com)  new permissions: H7 asks before it updates")
	end)
end)
