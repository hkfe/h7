--!strict
-- The detail page: README, text captures, permissions with their diffs
-- (since the previous installed version, and for an update), update notes,
-- and the install grants the user can revoke.
local Plugins = h7:GetService("Plugins")

-- Futures are awaited inside a task, not at module load: Then runs the
-- callback as a task of its own once the detail is read.
local _detail = Plugins:Detail("git"):Then(function(detail: PluginDetail?, err: H7Error?)
	if detail then
		local _readme: string = detail.Readme or "(no README)"
		for _, capture in detail.Captures do
			local _shot: string = capture.Text
		end
		for _, permission in detail.Permissions do
			local _line: string = permission.Text
		end
		-- "since 0.4.0: + Git (read)   - fs (read files)"
		if detail.Previous then
			local _since: string = detail.Previous
			for _, change in detail.PreviousDiff or {} do
				local _added: boolean = change.Change == "added"
			end
		end
		for _, change in detail.PermissionDiff or {} do
			local _added: boolean = change.Change == "added"
			local _what: string = change.Permission.Service
		end
		local _notes: string? = detail.Notes
	elseif err then
		local _code: string = err.code
	end
end)

-- Permissions pane: one "Allow without asking: status [x]" line per grant.
for _, grant in Plugins:Grants("git"):Get() do
	local _tool: string = grant.Tool
end

-- Unticking a line revokes that grant only.
local function onUntick(grant: InstallGrant): Future<boolean>
	return Plugins:Revoke("git", grant.Rule)
end
local _ = onUntick
