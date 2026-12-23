--!strict
-- /dispatch status: the recent dispatches in a table, newest first, after
-- cleaning up finished ones. Enter on a running one opens its agent's
-- thread.

local UI = h7:GetService("UI")
local Sessions = h7:GetService("Sessions")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

type Props = { rows: { TableRow }, cleanup: string? }

-- What a dispatch is doing, in a few words.
local function state(record: Shared.Record): string
	if record.state == "running" then
		local session = if record.session then Sessions:Get(record.session) else nil
		if not session then
			return "running"
		end
		local action = session.Action:Get()
		return "running" .. (if action then ", " .. Prompt.one_line(action, 50) else "")
	elseif record.state == "done" then
		return "done: " .. (record.pr or "?")
	elseif record.state == "failed" then
		return "failed: " .. (record.error or "?")
	end
	return record.state
end

--- The rows: one per kept dispatch, newest first.
function M.rows(): { TableRow }
	local rows: { TableRow } = {}
	for _, record in Shared.records() do
		table.insert(rows, {
			Id = tostring(record.number),
			Cells = {
				n = "#" .. record.number,
				title = Prompt.one_line(record.title, 50),
				state = state(record),
			},
		})
	end
	return rows
end

local float = UI:Float({
	Id = "status",
	Title = "dispatch",
	Width = 100,
	Render = function(scope: Scope, win: Window, props: any): Rendered
		local p: Props = props
		local selected = scope:Value(if #p.rows > 0 then p.rows[1].Id else nil)
		local children: { Node } = {
			UI.Table({
				Columns = {
					{ Key = "n", Title = "#", Min = 4 },
					{ Key = "title", Title = "Title", Flex = true, Drop = 0 },
					{ Key = "state", Title = "State", Flex = true },
				},
				Rows = p.rows,
				Selected = selected,
				Header = true,
				OnActivate = function(id: string)
					local record = Shared.record(tonumber(id) :: number)
					local session = if record and record.session then Sessions:Get(record.session) else nil
					if session then
						win:OpenSession(session)
					end
				end,
			}),
		}
		if #p.rows == 0 then
			table.insert(children, UI.Text({ Text = "No dispatches yet.", Color = "t3" }))
		end
		if p.cleanup then
			table.insert(children, UI.Text({ Text = "Cleanup: " .. p.cleanup, Color = "t2" }))
		end
		return UI.Column({ Children = children })
	end,
})

--- Opens the table in `win`, with what the cleanup did.
function M.open(win: Window, cleanup: string?)
	float:Open(win, { rows = M.rows(), cleanup = cleanup } :: Props)
end

return M
