--!strict
-- The detail page: README, text captures, permissions with their diff
-- against the installed version, and update notes.
local Plugins = h7:GetService("Plugins")

local detail, err = Plugins:Detail("git"):Await()
if detail then
	local _readme: string = detail.Readme or "(no README)"
	for _, capture in detail.Captures do
		local _shot: string = capture.Text
	end
	for _, permission in detail.Permissions do
		local _line: string = permission.Text
	end
	for _, change in detail.PermissionDiff or {} do
		local _added: boolean = change.Change == "added"
		local _what: string = change.Permission.Service
	end
	local _notes: string? = detail.Notes
elseif err then
	local _code: string = err.code
end
