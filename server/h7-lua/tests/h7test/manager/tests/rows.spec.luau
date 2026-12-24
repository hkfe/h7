--!strict
local Rows = require("../src/rows")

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

local function names(list: { any }): string
	local out = {}
	for _, item in list do
		table.insert(out, item.Name)
	end
	return table.concat(out, " ")
end

describe("installed order", function()
	it("puts problems first, then loaded, lazy, disabled and dev", function()
		local list = Rows.installed({
			info("zeta", { State = "lazy" }),
			info("hello", { Dev = true, Tier = "unverified" }),
			info("discord", { State = "disabled" }),
			info("weather", { State = "off", Why = "repeated errors" }),
			info("git"),
			info("agents"),
			info("broken", { State = "failed", Why = "init.luau:3: boom" }),
		})
		expect(names(list)):toBe("broken weather agents git zeta discord hello")
	end)

	it("keeps a dev plugin with a problem among the problems", function()
		local list = Rows.installed({ info("git"), info("hello", { Dev = true, State = "failed" }) })
		expect(names(list)):toBe("hello git")
	end)
end)

describe("filter", function()
	it("matches the name or what it does, in any case", function()
		local list = { info("git"), info("agents", { Description = "Threads list and GIT-free cards" }), info("usage") }
		expect(names(Rows.filter(list, "git"))):toBe("git agents")
		expect(names(Rows.filter(list, "  USA "))):toBe("usage")
		expect(#Rows.filter(list, "")):toBe(3)
	end)

	it("takes the words as plain text", function()
		expect(#Rows.filter({ info("a.b") }, "%.")):toBe(0)
		expect(#Rows.filter({ info("a.b") }, ".")):toBe(1)
	end)
end)

describe("updates", function()
	it("lists installed plugins with another version, by name", function()
		local list = Rows.updates({
			entry("git", { Installed = "0.5.0" }),
			entry("discord", { Installed = "0.5.0", Version = "0.6.0", Note = "+ Net" }),
			entry("agents", { Installed = "0.5.0", Version = "0.5.1" }),
			entry("lazygit-pane", { Version = "1.3.0" }),
		})
		expect(names(list)):toBe("agents discord")
	end)

	it("leaves out a registry version older than the installed one", function()
		local list = Rows.updates({
			entry("git", { Installed = "0.6.0", Version = "0.5.0" }),
			entry("agents", { Installed = "0.10.0", Version = "0.9.0" }),
			entry("usage", { Installed = "1.0.0-rc.1", Version = "1.0.0" }),
		})
		expect(names(list)):toBe("usage")
	end)

	it("compares versions as semver", function()
		expect(Rows.newer("0.10.0", "0.9.0")):toBe(true)
		expect(Rows.newer("0.9.0", "0.10.0")):toBe(false)
		expect(Rows.newer("1.0.0", "1.0.0")):toBe(false)
		expect(Rows.newer("1.0.0", "1.0.0-rc.1")):toBe(true)
		expect(Rows.newer("1.0.0-rc.1", "1.0.0")):toBe(false)
	end)

	it("compares pre-release identifiers one by one", function()
		expect(Rows.newer("1.0.0-rc.10", "1.0.0-rc.9")):toBe(true)
		expect(Rows.newer("1.0.0-rc.9", "1.0.0-rc.10")):toBe(false)
		expect(Rows.newer("1.0.0-rc", "1.0.0-beta.2")):toBe(true)
		expect(Rows.newer("1.0.0-rc.1", "1.0.0-rc")):toBe(true)
		expect(Rows.newer("1.0.0-rc.a", "1.0.0-rc.1")):toBe(true)
		expect(Rows.newer("1.0.0-rc.1", "1.0.0-rc.1")):toBe(false)
	end)
end)

describe("cells", function()
	it("writes load times as the list shows them", function()
		expect(Rows.ms(nil)):toBe("—")
		expect(Rows.ms(0.42)):toBe("0.4 ms")
		expect(Rows.ms(4.1)):toBe("4.1 ms")
		expect(Rows.ms(38.4)):toBe("38 ms")
		expect(Rows.ms(1260)):toBe("1.3 s")
	end)

	it("names the tier with its mark", function()
		expect(Rows.tier("official")):toBe("◆ official")
		expect(Rows.tier("verified")):toBe("✓ verified")
		expect(Rows.tier("community")):toBe("community")
	end)

	it("says why a plugin is not loaded", function()
		local row = Rows.installedRow(info("weather", { State = "off", Why = "repeated errors" }))
		expect(row.Glyph):toBe("✗")
		expect(row.About):toBe("repeated errors")
		local lazy = Rows.installedRow(info("usage", { State = "lazy" }))
		expect(lazy.Glyph):toBe("○")
		expect(lazy.Load):toBe("—")
		expect(Rows.installedRow(info("hello", { Dev = true })).Version):toBe("dev")
	end)

	it("marks a dev plugin unverified, with hot reload", function()
		local row = Rows.installedRow(info("hello", { Dev = true, Tier = "community" }))
		expect(row.Tier):toBe("unverified")
		expect(row.About):toBe("hello does things · hot reload")
		local broken = Rows.installedRow(info("hello", { Dev = true, State = "failed", Why = "check failed" }))
		expect(broken.About):toBe("check failed")
	end)
end)
