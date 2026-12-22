--!strict
local Probe = require("../src/probe")

local function getter(fails: { [string]: any }): (string) -> any
	return function(name: string): any
		local err = fails[name]
		if err then
			error(err, 0)
		end
		return {}
	end
end

describe("probe", function()
	it("names the first service H7 does not host", function()
		local get = getter({ Git = "h7/unavailable: Git is not available in this build of H7" })
		expect(Probe.missing(get, { "UI", "Git", "Settings" })):toBe("Git")
		expect(Probe.missing(get, { "UI", "Settings" })):toBeNil()
		local coded = getter({ Settings = { code = "h7/unavailable", message = "no" } })
		expect(Probe.missing(coded, { "Settings" })):toBe("Settings")
		-- As H7 raises it: an error value whose text has the code.
		local value = setmetatable({}, {
			__tostring = function(): string
				return "runtime error: h7/unavailable: Approvals is not available in this build of H7"
			end,
		})
		expect(Probe.missing(getter({ Approvals = value }), { "Approvals" })):toBe("Approvals")
	end)

	it("raises any other error", function()
		local get = getter({ UI = "h7/undeclared: UI is not in plugin.toml" })
		expect(function()
			Probe.missing(get, { "UI" })
		end):toThrow("h7/undeclared")
	end)

	it("finds every service the harness hosts", function()
		local h = H7Test.new()
		h:Start()
		expect(Probe.hosts({ "Settings", "Log" }, "nothing")):toBe(true)
		expect(#h.Logs):toBe(0)
	end)
end)
