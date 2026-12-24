--!strict
-- What this H7 serves of Plugins. H7 0.5.0 serves All, Costs, Log,
-- Health, Install, Update, Remove, Enable and Reload; its preview members
-- (Registry, Detail, SettingsOf, SaveSettings, KeysOf, Rebind, Grants and
-- Revoke) throw h7/unavailable. The manager calls the members that may
-- throw through here, and shows what it can without them.

local M = {}

M.UNAVAILABLE = "not available in this H7 yet"

-- The code of an error, thrown ("file:1: h7/busy: ...") or an H7Error.
function M.code(err: any): string
	if type(err) == "table" then
		return tostring(err.code or "h7/failed")
	end
	return string.match(tostring(err), "(h7/[%w_%-]+)") or "h7/failed"
end

function M.unavailable(err: any): boolean
	return M.code(err) == "h7/unavailable"
end

-- What to say of an error: "not available in this H7 yet" for a member
-- this H7 does not serve, else its message without the thrower's place.
function M.text(err: any): string
	if err == nil then
		return "no answer"
	elseif M.unavailable(err) then
		return M.UNAVAILABLE
	elseif type(err) == "table" then
		return tostring(err.message or err.code or "it failed")
	end
	local text = tostring(err)
	return string.match(text, "(h7/.*)$") or text
end

-- Calls call, which returns a Future, and gives done what it settles
-- with. A throw (a member this H7 does not serve, a refused argument)
-- reaches done as the Future's error, { code, message }.
function M.after(call: () -> any, done: (any, any) -> ())
	local ok, future = pcall(call)
	if not ok then
		done(nil, { code = M.code(future), message = M.text(future) })
		return
	end
	future:Then(done)
end

-- Calls call, which returns a value: the value, or nil and what to say.
function M.try<T>(call: () -> T): (T?, string?)
	local ok, value = pcall(call)
	if not ok then
		return nil, M.text(value)
	end
	return value, nil
end

return M
