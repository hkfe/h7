--!strict
-- fork: /fork [name] branches this thread into a new chat and opens it.
--
-- The new thread has this thread's transcript; its first message starts a
-- chat of its own, and this one is left as it was. It is named `name`, or
-- "fork: <this chat's name>". In transcript mode, the fork ends at the
-- focused row.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Chat = h7:GetService("Chat")
local Tasks = h7:GetService("Tasks")

-- The entry a transcript row stands for: a folded batch's row is
-- "batch:<first tool call id>".
local function entryOf(row: ChatRow?): string?
	if not row then
		return nil
	end
	return string.match(row.Id, "^batch:(.+)$") or row.Id
end

Input:Command({
	Name = "fork",
	Description = "Branch this thread into a new chat: /fork [name]",
	Args = "[name]",
	Run = function(inv: Invocation)
		local session = inv.Session
		if not session then
			UI:Toast(inv.Window, "fork: open a thread first", "warn")
			return
		end
		local name = inv.Args
		-- A command's Run cannot wait: the copy is awaited in a task.
		Tasks:Spawn(function()
			local new, err = Chat:Fork(session, {
				Name = if name ~= "" then name else nil,
				AtEntry = entryOf(inv.Row),
			}):Await()
			if not new then
				UI:Toast(inv.Window, "fork: " .. (if err then err.message else "the chat was not copied"), "warn")
				return
			end
			inv.Window:OpenSession(new)
		end)
	end,
})
