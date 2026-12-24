--!strict
-- The plan's rows: the thread's todos, each subagent under the todo it took
-- (the one in progress when it started), the others under "other agents".
-- Todos are headings, so only agents can be picked.
--
--   ✓ Read the parser
--   ◆ Fixing the lexer
--       ⠋ fix flaky lexer test                 1m ago
--   ○ Write the changelog
--   other agents
--       ✓ audit hub.rs           done

local UI = h7:GetService("UI")
local Agents = h7:GetService("Agents")
local Threads = require("./threads")

local M = {}

local TODO: { [string]: { Glyph: string, Color: Token, Text: Token } } = {
	completed = { Glyph = "✓", Color = "ok", Text = "t3" },
	in_progress = { Glyph = "◆", Color = "accent", Text = "t0" },
	pending = { Glyph = "○", Color = "t3", Text = "t2" },
}

local function agentRow(use: Use, agent: Subagent): TableRow
	local state = use(agent.State)
	local live = state == "running" or state == "waiting"
	local word: Node? = if state == "waiting"
		then UI.Text({ Text = "asks", Color = "accent" })
		elseif state == "done" then UI.Text({ Text = "done", Color = "t3" })
		elseif state == "failed" then UI.Text({ Text = "failed", Color = "err" })
		else nil
	return {
		Id = "a:" .. agent.Id,
		Depth = 1,
		Glyph = Threads.agentGlyph(state),
		Cells = {
			name = UI.Text({ Text = agent.Name, Color = if live then "t1" else "t2" }),
			state = word or "",
			time = if live then UI.Time({ AtMs = agent.StartedAtMs, Format = "ago", Color = "t3" }) else "",
		},
	}
end

--- The rows, and "done/all" for the todos.
function M.rows(use: Use, session: Session): ({ TableRow }, string)
	local todos = use(session.Todos)
	local agents = use(Agents:For(session))
	local rows: { TableRow } = {}
	local placed: { [string]: boolean } = {}
	local done = 0
	for i, todo in todos do
		local look = TODO[todo.Status] or TODO.pending
		if todo.Status == "completed" then
			done += 1
		end
		local words = if todo.Status == "in_progress" and todo.ActiveForm then todo.ActiveForm else todo.Content
		table.insert(rows, {
			Id = "todo:" .. i,
			Heading = true,
			Glyph = UI.Text({ Text = look.Glyph, Color = look.Color }),
			Cells = { name = UI.Text({ Text = words, Color = look.Text }) },
		})
		for _, agent in agents do
			if agent.Todo == todo.Content and not placed[agent.Id] then
				placed[agent.Id] = true
				table.insert(rows, agentRow(use, agent))
			end
		end
	end
	local others = {}
	for _, agent in agents do
		if not placed[agent.Id] then
			table.insert(others, agent)
		end
	end
	if #others > 0 then
		table.insert(rows, {
			Id = "others",
			Heading = true,
			Cells = { name = UI.Text({ Text = "other agents", Color = "t3" }) },
		})
		for _, agent in others do
			table.insert(rows, agentRow(use, agent))
		end
	end
	return rows, done .. "/" .. #todos
end

return M
