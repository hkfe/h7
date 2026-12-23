--!strict
-- git: the window's folder's branch at the right of the top line,
--
--   h7.dev  fix the login button                      feature/login ●3 ↑2
--
-- one segment per window, so two windows on two repositories each show their
-- own. Git does the reading: one watcher per repository, shared by every
-- plugin, updated when git's files change and after each turn.
--
-- With follow_pr on, it also follows the branch's pull request
-- (src/follower.luau).

local Probe = require("./probe")
if not Probe.hosts({ "UI", "Git", "Settings", "Sessions" }, "no branch at the top right") then
	return
end

local UI = h7:GetService("UI")
local Git = h7:GetService("Git")
local Settings = h7:GetService("Settings")
local Segment = require("./segment")

UI:Segment({
	Id = "branch",
	Bar = "top",
	Order = 100,
	Render = function(scope: Scope, win: Window): Rendered
		-- Switching the window to another thread switches the folder.
		local status = scope:Computed(function(use: Use): GitStatus?
			local session = use(win.Session)
			if not session then
				return nil
			end
			-- Watch returns the same live value for every folder of one repository.
			return use(Git:Watch(session.Cwd))
		end)
		local parts = scope:Computed(function(use: Use): { Segment.Part }
			local session = use(win.Session)
			if not session then
				return {}
			end
			-- A repository's .h7/config.toml may turn the counts off for its folder.
			local here = Settings:For(session.Cwd)
			return Segment.parts(use(status), {
				Counts = use(here:Bool("show_counts")),
				AheadBehind = use(here:Bool("show_ahead_behind")),
			})
		end)
		-- Nothing to show draws no segment at all (nil), not an empty one.
		return scope:Computed(function(use: Use): Node?
			local shown = use(parts)
			if #shown == 0 then
				return nil
			end
			local children: { Node } = {}
			for _, part in shown do
				table.insert(children, UI.Text({ Text = part.Text, Color = part.Color, Bold = part.Bold }))
			end
			return UI.Row({ Gap = 1, Children = children })
		end)
	end,
})

-- The PR follower: it does nothing until follow_pr is on.
if Probe.hosts({ "Exec", "Prompt", "Notify", "Storage" }, "no PR follower") then
	require("./follower").start()
end
