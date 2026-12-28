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
	}
end

describe("the Plugins panel", function()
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

	it("counts each status", function()
		local list = { plugin("a", "running"), plugin("b", "running"), plugin("c", "waiting") }
		expect(Rows.summary(list)):toBe("running 2 · lazy 1")
	end)
end)
