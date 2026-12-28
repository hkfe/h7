--!strict
-- The card itself; the small formatting it needs is src/format.luau (pure,
-- so tests can check it without a window).

local UI = h7:GetService("UI")

local M = {}

local GLYPH: { [SubagentState]: string } = { running = "⠋", waiting = "◆", done = "✓", failed = "×" }
local COLOR: { [SubagentState]: Token } = { running = "agent", waiting = "accent", done = "ok", failed = "err" }

local Format = require("./format")
M.short = Format.short
M.counts = Format.counts
M.progress = Format.progress
M.clock = Format.clock

local function liveCard(scope: Scope, agent: Subagent, state: SubagentState): Node
	local waiting = state == "waiting"
	local todos = scope:Computed(function(use: Use): string
		local done, all = M.progress(use(agent.Todos))
		return string.format("%d/%d", done, all)
	end)
	return UI.Box({
		Border = "round",
		BorderColor = if waiting then "accent" else "agent_rail",
		Title = "Task · " .. agent.Name,
		Right = "agent " .. agent.N,
		Footer = "enter open",
		Children = {
			UI.Row({
				Gap = 1,
				Children = {
					if waiting
						then UI.Text({ Text = GLYPH.waiting, Color = "accent", Bold = true, Anim = "pulse" })
						else UI.Spinner({ Preset = "spinner", Color = "agent" }),
					UI.Text({ Text = if waiting then "waiting for you" else "running", Color = COLOR[state] }),
					UI.Time({ AtMs = agent.StartedAtMs, Format = "elapsed", Color = "t2" }),
					UI.Text({ Text = "·", Color = "t4" }),
					UI.Text({
						Text = scope:Computed(function(use: Use): string
							return use(agent.Action) or "starting"
						end),
						Color = "t2",
						Grow = 1,
					}),
				},
			}),
			UI.Row({
				Gap = 3,
				Children = {
					UI.Text({
						Text = scope:Computed(function(use: Use): string
							return M.counts(use(agent.Tools), use(agent.Tokens))
						end),
						Color = "t3",
					}),
					UI.Row({
						Gap = 1,
						Visible = scope:Computed(function(use: Use): boolean
							return #use(agent.Todos) > 0
						end),
						Children = {
							UI.Text({ Text = "todos", Color = "t3" }),
							UI.Progress({
								Width = 5,
								Color = "meter_on",
								Track = "meter_off",
								Progress = scope:Computed(function(use: Use): number
									local done, all = M.progress(use(agent.Todos))
									return if all > 0 then done / all else 0
								end),
							}),
							UI.Text({ Text = todos, Color = "t2" }),
						},
					}),
				},
			}),
		},
	})
end

local function doneLine(scope: Scope, agent: Subagent, state: SubagentState): Node
	local summary = scope:Computed(function(use: Use): string
		local took = (use(agent.EndedAtMs) or agent.StartedAtMs) - agent.StartedAtMs
		local parts = { M.clock(took), M.counts(use(agent.Tools), use(agent.Tokens)) }
		local result = use(agent.Result)
		if result and result ~= "" then
			table.insert(parts, result)
		end
		return table.concat(parts, " · ")
	end)
	return UI.Row({
		Gap = 1,
		Children = {
			UI.Text({ Text = GLYPH[state], Color = COLOR[state] }),
			UI.Text({ Text = "Task", Color = "agent", Bold = true }),
			UI.Text({ Text = agent.Name, Color = "t2" }),
			UI.Text({ Text = "·", Color = "t4" }),
			UI.Text({ Text = summary, Color = if state == "failed" then "err" else "t3", Grow = 1 }),
		},
	})
end

--- The card for one subagent: a box while it runs or waits, a line after.
function M.render(scope: Scope, agent: Subagent): ReadValue<Node>
	return scope:Computed(function(use: Use, inner: Scope): Node
		local state = use(agent.State)
		if state == "running" or state == "waiting" then
			return liveCard(inner, agent, state)
		end
		return doneLine(inner, agent, state)
	end)
end

return M
