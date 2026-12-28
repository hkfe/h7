--!strict
-- fork: /fork [name] branches this thread into a new thread.
--
-- The new thread has this thread's conversation; its first message forks
-- the agent's session, and this one is left as it was. It is named `name`,
-- or "fork: <this chat's name>".

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
-- Typed as any: the generated types do not know Thread:At yet.
local Thread = h7:GetService("Thread") :: any

local Title = require("./title")

local notes = 0

-- A short note; the client hides it after a few seconds.
local function toast(text: string, tone: string?)
	notes += 1
	local id = "note-" .. notes
	UI:Mount({
		Id = id,
		Slot = "toast",
		Render = function()
			return UI.Text({ Text = text, Tone = tone or "normal" })
		end,
	})
	Tasks:Delay(10000, function()
		UI:Unmount(id)
	end)
end

Input:Command("fork", function(inv)
	local thread = inv.Thread
	if not thread or thread == "" then
		toast("fork: open a thread first", "warn")
		return
	end
	local title = Title.of(inv.Args)
	Tasks:Spawn(function()
		local new, err = Thread:At(thread):Fork(nil, title):Await()
		if err or not new then
			toast("fork: " .. (if err and err.message then err.message else "the thread was not copied"), "warn")
			return
		end
		toast("forked into a new thread: pick it in the chat list")
	end)
end)
