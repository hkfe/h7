--!strict
-- expect: 'ReadValue<number?>'
-- Covariant only: a maybe-nil value is not a ReadValue<number>.
local maybe: ReadValue<number?> = nil :: any
local _n: ReadValue<number> = maybe
