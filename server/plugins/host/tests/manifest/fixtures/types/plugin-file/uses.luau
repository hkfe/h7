--!strict
-- Uses every part of the generated types/plugin.d.luau against the real
-- plugin API 3 types (CI, luau job). wrong.luau must fail.
local values: SettingValues? = nil
local key: NumberSettingKey = "limit"
local run: Store_runs? = nil
local groups: Exports_groups? = nil
local point: PluginHookPoint = "tool.check"
local check: Hook_tool_check = function(input: ThreadToolCheck): ThreadToolCheckVerdict
	return "pass"
end
local code: PluginErrorCode = "plugin-file/busy"
local err = h7:Error("not_ready", { what = "the list" })
return { values, key, run, groups, point, check, code, err }
