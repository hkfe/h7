--!strict
-- expect: is not a supertype of `Scope`
-- A Computed callback gets use and one scope: a parameter of another type
-- is refused.
local _bad = h7.Root:Computed(function(_use, _scope: Scope, _n: number)
	return 1
end)
