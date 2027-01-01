--!strict
-- /dispatch status: the recent dispatches in a table, newest first, after
-- cleaning up finished ones.

local UI = h7:GetService("UI")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

local ID = "status"

-- What a dispatch is doing, in a few words.
function M.state(record: Shared.Record): string
	if record.state == "done" then
		return "done: " .. (record.pr or "?")
	elseif record.state == "failed" then
		return "failed: " .. Prompt.one_line(record.error or "?", 80)
	end
	return record.state
end

--- The rows: one per kept dispatch, newest first.
function M.rows(records: { Shared.Record }): { { string } }
	local rows: { { string } } = {}
	for _, record in records do
		table.insert(rows, {
			"#" .. record.number,
			Prompt.one_line(record.title, 50),
			M.state(record),
			record.session or "",
		})
	end
	return rows
end

--- The table, over the chat until it is closed, with what the cleanup
--- did. `inv` is the /dispatch status run: its window opens the table,
--- again each time, also when the person closed it before.
function M.open(inv: any, cleanup: string?)
	local rows = M.rows(Shared.records())
	UI:Mount({
		Id = ID,
		Slot = "screen",
		Show = "now",
		Title = "dispatch",
		OnClose = function()
			UI:Unmount(ID)
		end,
		Render = function()
			local children = {}
			if #rows == 0 then
				table.insert(children, UI.Text({ Text = "No dispatches yet.", Tone = "dim" }))
			else
				table.insert(children, UI.Table({ Columns = { "#", "title", "state", "thread" }, Rows = rows }))
			end
			if cleanup then
				table.insert(children, UI.Text({ Text = "Cleanup: " .. cleanup, Tone = "dim" }))
			end
			table.insert(
				children,
				UI.Button({
					Text = "Close",
					OnPress = function()
						UI:Unmount(ID)
					end,
				})
			)
			return UI.Stack({ Children = children })
		end,
	})
	inv:Open(ID)
end

return M
