--!strict
-- fork: /fork [name] branches this thread into a new thread.
--
-- The new thread has this thread's conversation; its first message forks
-- the agent's session, and this one is left as it was. It is named `name`,
-- or "fork: <this chat's name>".

local Input = h7:GetService("Input")
local Thread = h7:GetService("Thread")

local Title = require("./title")

-- The return value is the reply, in the window that ran it.
Input:Command("fork", function(inv)
	local thread = inv.Thread
	if not thread or thread == "" then
		return { Text = "fork: open a thread first", Tone = "warn" }
	end
	local new, err = Thread:At(thread):Fork(nil, Title.of(inv.Args)):Await()
	if err or not new then
		return {
			Text = "fork: " .. (if err and err.message then err.message else "the thread was not copied"),
			Tone = "warn",
		}
	end
	return { Text = "forked into a new thread: pick it in the chat list", Tone = "normal" }
end)
