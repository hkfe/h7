--!strict
-- The Plugins panel's rows.
local Rows = require("../src/rows")

local function plugin(name: string, status: string, code: string?): PluginsPluginInfo
	return {
		Name = name,
		Version = "1.0.0",
		Status = status,
		Runs = "",
		Origin = "registry",
		Restarts = if code then 3 else 0,
		Code = code or "",
		Message = if code then "repeated errors" else "",
		Next = if code then "/plugin reload " .. name else "",
		RetryMs = nil,
		Refusals = {},
		Conflicts = {},
		Health = {},
	}
end

describe("the Plugins panel", function()
	it("lays out a plugin's trust card in the host's words", function()
		local p = plugin("notes", "running")
		expect(#Rows.card(p)):toBe(0)
		p.Card = {
			Name = "notes",
			Version = "1.0.0",
			CanDo = { "Send HTTP requests to the hosts it lists." },
			Network = { "api.example.com" },
			Programs = {},
			OutsideSandbox = {},
			Hooks = { { Label = "tool_check", Detail = "Stops pushes to main." } },
			Tools = {},
			Jobs = {},
			Since = "",
			Adds = {},
			Drops = {},
			Authors = { "Ann" },
			Verified = true,
			Scan = "passed",
			Quality = "gold",
			WorksWith = { "0.6.0" },
			Commit = "0123456789abcdef",
			Attestation = "42",
			Labels = { "sandboxed" },
		}
		local lines = Rows.card(p)
		local got = {}
		for _, line in lines do
			table.insert(got, line.Label .. ": " .. line.Detail)
		end
		expect(table.concat(got, "\n")):toBe(table.concat({
			"What it can do: Send HTTP requests to the hosts it lists.",
			"Network: api.example.com",
			"Hooks: tool_check (Stops pushes to main.)",
			"Author: Ann, verified",
			"Checks: scan passed; gold; works with H7 0.6.0; built by H7 CI from 0123456789ab",
			"Labels: sandboxed",
		}, "\n"))
	end)

	it("puts problems first, then the rest by name", function()
		local list = Rows.sorted({
			plugin("b", "running"),
			plugin("lazy", "waiting"),
			plugin("a", "running"),
			plugin("bad", "broken", "h7/plugin_error"),
		})
		expect(list[1].Name):toBe("bad")
		expect(list[2].Name):toBe("a")
		expect(list[3].Name):toBe("b")
		expect(list[4].Name):toBe("lazy")
	end)

	it("says what is wrong and what to do", function()
		local bad = plugin("bad", "broken", "h7/plugin_error")
		expect(Rows.isProblem(bad)):toBe(true)
		expect(Rows.isProblem(plugin("ok", "running"))):toBe(false)
		expect(Rows.problem(bad)):toBe("bad: repeated errors (h7/plugin_error) · /plugin reload bad")
		expect(Rows.row(bad)[3]):toBe("broken")
		expect(Rows.row(bad)[5]):toBe("3")
	end)

	it("lists what the Warden refused a running plugin, with the author's fix", function()
		local git = plugin("git", "running")
		expect(Rows.problem(git)):toBe(nil)
		git.Refusals = {
			{
				Tool = "git:write",
				Code = "h7/tool_not_granted",
				Count = 312,
				ScopeHint = 'declare scopes = ["write"] for git in [services] in plugin.toml',
				FirstMs = 1,
				LastMs = 2,
			},
		}
		expect(Rows.isProblem(git)):toBe(true)
		expect(Rows.hasLog(git)):toBe(true)
		-- Running is no problem in itself: only the refusal lines show.
		expect(Rows.problem(git)):toBe(nil)
		local lines = Rows.refusals(git)
		expect(#lines):toBe(1)
		expect(lines[1]):toBe('git: refused git:write x312: declare scopes = ["write"] for git in [services] in plugin.toml')
		expect(#Rows.refusals(plugin("ok", "running"))):toBe(0)
	end)

	it("lists the names a plugin shares with another source", function()
		local zed = plugin("zed", "running")
		zed.Conflicts = {
			{ Name = "deploy", Kind = "command", Winner = "plugin:alpha", Losers = { "plugin:zed" } },
			{ Name = "ctrl+b", Kind = "key", Winner = "actions.threads", Losers = { "zed.open", "todo.open" } },
		}
		local lines = Rows.conflicts(zed)
		expect(#lines):toBe(2)
		expect(lines[1]):toBe("zed: name collision (command /deploy): plugin:alpha keeps it, not plugin:zed")
		expect(lines[2]):toBe("zed: name collision (key ctrl+b): actions.threads keeps it, not zed.open, todo.open")
		-- A collision alone is no problem of the plugin: no log button.
		expect(Rows.isProblem(zed)):toBe(false)
		expect(#Rows.conflicts(plugin("ok", "running"))):toBe(0)
	end)

	it("shows a plugin that does not start on this H7 with the registry's reason and no start", function()
		local old = plugin("status", "broken", "h7/plugin_incompatible")
		old.Message = "status does not start on this H7: uses the 0.5 sessions API"
		old.Next = "/plugin reload status"
		expect(Rows.incompatible(old)):toBe(true)
		expect(Rows.isProblem(old)):toBe(true)
		expect(Rows.row(old)[3]):toBe("does not start on this H7")
		expect(Rows.problem(old)):toBe(
			"status: does not start on this H7: uses the 0.5 sessions API · /plugin remove status"
		)
		local bad = plugin("bad", "broken", "h7/plugin_error")
		expect(Rows.incompatible(bad)):toBe(false)
		-- Reading the log would start it: no log button.
		expect(Rows.hasLog(old)):toBe(false)
		expect(Rows.hasLog(bad)):toBe(true)
		expect(Rows.hasLog(plugin("ok", "running"))):toBe(false)
		-- The reason alone, as the host may give it.
		old.Message = "replaced by the threads list in clients"
		expect(Rows.problem(old)):toBe(
			"status: does not start on this H7: replaced by the threads list in clients · /plugin remove status"
		)
	end)

	it("lists the warn and error items of a plugin's health", function()
		local git = plugin("git", "running")
		git.Health = {
			{ Level = "ok", Text = "repo found" },
			{ Level = "error", Text = "not logged in", Next = "run git login", Code = "git/no_login", Class = "setup" },
			{ Level = "warn", Text = "slow remote" },
		}
		local lines = Rows.health(git)
		expect(#lines):toBe(2)
		expect(lines[1]):toBe("git: health error: not logged in (git/no_login) · run git login")
		expect(lines[2]):toBe("git: health warn: slow remote")
		expect(Rows.isProblem(git)):toBe(true)
		expect(Rows.hasLog(git)):toBe(true)
		-- Green health is no problem.
		local ok = plugin("ok", "running")
		ok.Health = { { Level = "info", Text = "3 repos" } }
		expect(Rows.isProblem(ok)):toBe(false)
		expect(#Rows.health(ok)):toBe(0)
	end)

	it("counts each status", function()
		local list = { plugin("a", "running"), plugin("b", "running"), plugin("c", "waiting") }
		expect(Rows.summary(list)):toBe("running 2 · lazy 1")
	end)
end)
