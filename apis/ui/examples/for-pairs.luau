--!strict
-- ForPairs and ForValues: annotate the key, value or item parameters (or the
-- result local), so the result keeps its types.
local counts = h7.Root:Value({ a = 1, b = 2 } :: { [string]: number })

local same = h7.Root:ForPairs(counts, function(_use: Use, _scope: Scope, k: string, v: number)
	return k, v
end)
local _a: number? = same:Get().a

local copy: ReadValue<{ [string]: number }> = h7.Root:ForPairs(counts, function(_use, _scope, k, v)
	return k, v
end)
local _b: number? = copy:Get().b

local names = h7.Root:Value({ "a", "b" })
local upper = h7.Root:ForValues(names, function(_use: Use, _scope: Scope, name: string)
	return string.upper(name)
end)
local _first: string? = upper:Get()[1]
