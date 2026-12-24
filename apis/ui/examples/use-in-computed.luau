--!strict
-- use() unwraps a live value to its inner type inside a Computed, so
-- arithmetic and string methods type-check on the result.
local count: ReadValue<number> = h7.Root:Value(1)
local name: Value<string> = h7.Root:Value("h7")

local label: ReadValue<string> = h7.Root:Computed(function(use, _scope)
	local n: number = use(count) + 1
	return use(name):upper() .. " " .. tostring(n)
end)

local _items: ReadValue<{ number }> = h7.Root:ForValues({ 1, 2 }, function(use, _scope, item: number)
	return item + use(count)
end)

local _now: string = label:Get()
name:Set("H7")
