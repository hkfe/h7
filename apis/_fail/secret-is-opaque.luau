--!strict
-- expect: Expected this to be 'Secret'
-- Only Secrets:Get makes a Secret: a table with a Format function is not one.
local fake = {}
function fake.Format(self: any, _pattern: string): any
	return self
end
local _s: Secret = fake
