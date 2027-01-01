--!strict
-- Each line marked "want an error" must fail the type check (CI, luau
-- job): a wrong argument to a dependency export, an undeclared error code
-- and a verdict the hook point does not take.
local groups: Exports_groups = (nil :: any)
local label = groups.Label(42) -- want an error
local err = h7:Error("missing") -- want an error
local stop: Hook_on_stop = function(input: ThreadOnStop): ThreadOnStopVerdict
	return "ask" -- want an error
end
return { label, err, stop }
