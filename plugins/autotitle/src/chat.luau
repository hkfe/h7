--!strict
-- What autotitle knows of one chat, from its thread's log (pure): your
-- messages, the agent's text, the title, and whether you named it.
--
-- H7 0.6 logs every rename the same way, whoever asked. A rename to a
-- title autotitle did not give is yours: it stops naming that chat.

local Title = require("./title")

local M = {}

-- The newest lines kept per chat: enough for a title, small for many chats.
local KEPT = 60

export type Chat = {
	state: Title.State,
	--- The newest lines, oldest first.
	entries: { Title.Entry },
	--- The title autotitle last gave, if any (kept across restarts).
	given: string?,
	busy: boolean,
	closed: boolean,
}

function M.new(): Chat
	return { state = Title.fresh(), entries = {}, busy = false, closed = false }
end

local function push(c: Chat, entry: Title.Entry)
	table.insert(c.entries, entry)
	-- The first exchange is kept apart once there are two lines of it.
	if (c.state.first or "") == "" and #c.entries >= 2 then
		c.state.first = Title.first(c.entries)
	end
	while #c.entries > KEPT do
		table.remove(c.entries, 1)
	end
end

local function str(v: any): string
	return if type(v) == "string" then v else ""
end

--- One log entry of the chat's thread, in order.
function M.apply(c: Chat, kind: string, d: { [string]: any })
	if kind == "thread.user_message" then
		c.state.prompts += 1
		push(c, { Type = "user", Text = str(d.text) })
	elseif kind == "thread.text" then
		push(c, { Type = "text", Text = str(d.text) })
	elseif kind == "thread.renamed" then
		local title = str(d.title)
		c.state.title = title
		if title ~= c.given then
			c.state.off = true
		end
	elseif kind == "thread.titled" then
		if c.state.title == "" then
			c.state.title = str(d.title)
		end
	elseif kind == "thread.turn_started" then
		c.busy = true
	elseif kind == "thread.turn_ended" then
		c.busy = false
	elseif kind == "thread.closed" then
		c.closed = true
		c.busy = false
	end
end

--- The record kept across restarts: the check's prompt count and time, and
--- the title given.
function M.encode(c: Chat): string
	return string.format("v1\n%d\n%d\n%s", c.state.by_prompt, c.state.at_ms, c.given or "")
end

--- Reads M.encode's record into c (before its log is read).
function M.decode(c: Chat, text: string)
	local by, at, given = string.match(text, "^v1\n(%d+)\n(%d+)\n(.*)$")
	if by == nil then
		return
	end
	c.state.by_prompt = tonumber(by) or 0
	c.state.at_ms = tonumber(at) or 0
	c.given = if given ~= "" then given else nil
end

return M
